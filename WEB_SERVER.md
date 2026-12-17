# Live web server (experimental)

PC Aquarium can run headlessly as an HTTP server, with **one persistent aquarium simulation** on the monitored computer and its existing **wgpu GPU renderer**. Multiple web browsers can watch the same aquarium, including browsers that do not support WebGPU.

This mode is a **stream of server-rendered PNG frames** (not WebAssembly, WebRTC, MJPEG, or native client-side WebGPU). It preserves the original fish models, shaders, and system-monitoring visuals. It currently provides read-only remote viewing.

## Build and run

Install Rust and the platform-specific dependencies listed in the main [README](README.md), then:

~~~bash
cargo run --release -- --serve --bind 127.0.0.1 --port 5555 --size 1280x720 --fps 10 --warm 3
~~~

Open **http://127.0.0.1:5555/** on the host.

For a **trusted LAN only**:

~~~bash
cargo run --release -- --serve --bind 0.0.0.0 --port 5555 --size 1280x720 --fps 10 --warm 3
~~~

Open **http://HOST_LAN_IP:5555/** from another computer. The server tries the next port if 5555 is occupied, and prints the actual chosen port in the terminal.

You can use existing rendering flags: \`--demo\`, \`--no-panel\`, \`--labels all|big|off\`, \`--hour\`, \`--scale\`, \`--lang\`, and \`--size\`. The web mode defaults to 10 FPS (clamped to 1–30 FPS); desktop behavior is unchanged.

## Routes

| Path | Meaning |
| --- | --- |
| \`/\` | Fullscreen responsive viewer |
| \`/events\` | Live HTTP multipart stream of PNG images (one shared simulation) |
| \`/frame.png\` | Latest PNG snapshot |
| \`/health\` | Lightweight liveness probe |

The server does **not** implement mouse actions, remote process control, camera access, or any browser-side system monitoring.

## Performance

The renderer performs an off-screen GPU readback and PNG encode per published frame. Start with 1280×720 at 5–10 FPS; smaller dimensions and lower FPS conserve CPU/GPU and bandwidth. Continuous stream latency varies by platform/browser/network; this is not a low-latency video codec. Each connected browser holds one streaming connection.

## Security and remote access

**There is no built-in authentication, TLS, or authorization.** The default \`127.0.0.1\` binding is intentional. A browser can display program names, CPU/memory-associated visuals, and network-location indicators from the host. Never expose this server directly to the public Internet.

For remote access, prefer an authenticated, TLS-enabled reverse proxy or a private network such as Tailscale with appropriate ACLs. Configure Caddy, nginx, or your existing reverse proxy to connect to the *loopback-bound* service; protect it before giving others access.

The viewer is read-only; no remote commands are accepted.

## Tests

\`\`\`bash
cargo fmt --check
cargo build --locked
cargo test --locked
\`\`\`

The project CI already builds and tests on Ubuntu, macOS, and Windows for pull requests. A GPU-backed smoke test can be performed locally with:

\`\`\`bash
cargo run --release -- --serve --demo --warm 1 --fps 5 --size 640x360 &
curl -i http://127.0.0.1:5555/health
curl -o /tmp/pc-aquarium-frame.png http://127.0.0.1:5555/frame.png
\`\`\`

If the frame request happens during initialization, it may return HTTP 503; retry when initialization finishes. Stop the background process afterward.

## Known limitations and future direction

- Browser support for multipart PNG image streams varies; a snapshot-refresh fallback and H.264/WebRTC are possible follow-ups.
- Rendering continues even when no browser is connected.
- HTTP requests use a small built-in synchronous server and a maximum of 32 connected viewers. It is not designed as an Internet-scale media server.
- True client-side WebGPU/WASM would require porting the application renderer, UI, and process-data model to the browser; it is **not** part of this first implementation.
