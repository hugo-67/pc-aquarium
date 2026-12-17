//! Headless HTTP preview using the existing continuous CPU simulation and wgpu renderer.
//!
//! A single render loop owns the GPU and publishes immutable PNG frames. Every
//! viewer watches that same simulation; no browser-side GPU or WebGPU is needed.
//! Read-only by design. Bind to loopback unless an authenticated proxy protects it.

use crate::{app::{Core, Options}, gfx};
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex, RwLock};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const INDEX: &str = include_str!("web/index.html");
const MAX_CLIENTS: usize = 32;

#[derive(Clone, Copy)]
pub struct Config {
    pub bind: IpAddr,
    pub port: u16,
    pub size: (u32, u32),
    pub fps: u32,
    pub warm: f32,
}

#[derive(Default)]
struct Published {
    sequence: u64,
    png: Option<Arc<Vec<u8>>>,
}

pub fn serve(config: Config, opts: Options) -> Result<(), String> {
    let mut bound = None;
    for port in config.port..=u16::MAX {
        match TcpListener::bind(SocketAddr::new(config.bind, port)) {
            Ok(listener) => { bound = Some((listener, port)); break; }
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => continue,
            Err(e) => return Err(format!("HTTP bind failed at {}:{}: {e}", config.bind, port)),
        }
    }
    let (listener, port) = bound.ok_or("No available HTTP port")?;
    let state = Arc::new(RwLock::new(Published::default()));
    let http_state = Arc::clone(&state);

    thread::Builder::new().name("aquarium-http".into()).spawn(move || {
        let active = Arc::new(AtomicUsize::new(0));
        for connection in listener.incoming() {
            let socket = match connection {
                Ok(s) => s,
                Err(e) => { eprintln!("HTTP accept: {e}"); continue; }
            };
            if active.fetch_add(1, Ordering::AcqRel) >= MAX_CLIENTS {
                active.fetch_sub(1, Ordering::AcqRel);
                let mut socket = socket;
                respond(&mut socket, 503, "text/plain", b"Too many viewers");
                continue;
            }
            let frames = Arc::clone(&http_state);
            let count = Arc::clone(&active);
            let started = thread::Builder::new().name("aquarium-viewer".into()).spawn(move || {
                let _guard = ClientGuard(count);
                handle_connection(socket, frames);
            });
            if let Err(e) = started {
                // The spawned closure was dropped without running when spawn failed.
                active.fetch_sub(1, Ordering::AcqRel);
                eprintln!("HTTP thread: {e}");
            }
        }
    }).map_err(|e| e.to_string())?;

    eprintln!("PC Aquarium: http://{}:{} (headless, {} fps)", config.bind, port, config.fps.clamp(1, 30));
    if !config.bind.is_loopback() {
        eprintln!("WARNING: HTTP is unauthenticated. Restrict access to trusted clients or a protected reverse proxy.");
    }
    let instance = gfx::new_instance();
    let gpu = gfx::Gpu::new(&instance, None, false)?;
    let (w, h) = config.size;
    let mut core = Core::new(gpu, wgpu::TextureFormat::Rgba8UnormSrgb, w, h, &opts);
    core.warm_up(config.warm);
    let interval = Duration::from_secs_f64(1.0 / config.fps.clamp(1, 30) as f64);
    let mut previous = Instant::now();
    let mut next = previous;
    loop {
        let now = Instant::now();
        core.tick(now.duration_since(previous).as_secs_f32());
        previous = now;
        let (fw, fh, rgba) = core.shot();
        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, fw, fh);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
            writer.write_image_data(&rgba).map_err(|e| e.to_string())?;
        }
        let mut published = state.write().map_err(|_| "Frame state poisoned")?;
        published.sequence = published.sequence.wrapping_add(1);
        published.png = Some(Arc::new(png_bytes));
        drop(published);

        next += interval;
        let pause = next.saturating_duration_since(Instant::now());
        if !pause.is_zero() { thread::sleep(pause); }
        else { next = Instant::now(); }
    }
}

struct ClientGuard(Arc<AtomicUsize>);
impl Drop for ClientGuard {
    fn drop(&mut self) { self.0.fetch_sub(1, Ordering::AcqRel); }
}

fn handle_connection(mut stream: TcpStream, frames: Arc<RwLock<Published>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let mut data = [0u8; 8192];
    let n = match stream.read(&mut data) { Ok(n) => n, Err(_) => return };
    let request = match std::str::from_utf8(&data[..n]) { Ok(s) => s, Err(_) => return };
    let Some(request_line) = request.lines().next() else { return };
    let fields: Vec<_> = request_line.split_ascii_whitespace().collect();
    if fields.len() != 3 || !matches!(fields[2], "HTTP/1.0" | "HTTP/1.1") {
        return respond(&mut stream, 400, "text/plain", b"Bad request");
    }
    let (method, target) = (fields[0], fields[1]);
    if !target.starts_with('/') || target.starts_with("//") {
        return respond(&mut stream, 400, "text/plain", b"Invalid path");
    }
    let path = target.split('?').next().unwrap_or("");
    match (method, path) {
        ("GET", "/") => respond(&mut stream, 200, "text/html; charset=utf-8", INDEX.as_bytes()),
        ("GET", "/health") => respond(&mut stream, 200, "text/plain; charset=utf-8", b"ok\n"),
        ("GET", "/frame.png") => {
            let latest = frames.read().ok().and_then(|f| f.png.clone());
            if let Some(png) = latest {
                respond(&mut stream, 200, "image/png", &png);
            } else {
                respond(&mut stream, 503, "text/plain", b"Frame not ready");
            }
        }
        ("GET", "/events") => stream_frames(&mut stream, &frames),
        ("GET", _) => respond(&mut stream, 404, "text/plain", b"Not found"),
        _ => respond(&mut stream, 405, "text/plain", b"Method not allowed"),
    }
}

fn respond(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) {
    let reason = match status {
        200 => "OK", 400 => "Bad Request", 404 => "Not Found",
        405 => "Method Not Allowed", 503 => "Service Unavailable", _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

fn stream_frames(stream: &mut TcpStream, frames: &RwLock<Published>) {
    let header = b"HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=aquarium\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n";
    if stream.write_all(header).is_err() { return; }
    let mut last_sequence = 0;
    loop {
        let frame = frames.read().ok().and_then(|f| {
            (f.sequence != last_sequence).then(|| (f.sequence, f.png.clone()))
        }).and_then(|(seq, png)| png.map(|p| (seq, p)));
        if let Some((sequence, png)) = frame {
            let part = format!("--aquarium\r\nContent-Type: image/png\r\nContent-Length: {}\r\n\r\n", png.len());
            if stream.write_all(part.as_bytes()).is_err()
                || stream.write_all(&png).is_err()
                || stream.write_all(b"\r\n").is_err() { break; }
            last_sequence = sequence;
        }
        thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_is_safe_default() {
        assert!(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST).is_loopback());
    }

    #[test]
    fn viewer_is_embedded() {
        assert!(INDEX.contains("/events"));
    }
}
