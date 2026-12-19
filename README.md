# Cozi

A pure Rust OTT (Over-The-Top) media streaming application powered by **Slint** with the Winit backend and FemtoVG renderer.

## Workspace Architecture

Cozi is organized as a modular Cargo workspace with strict separation between domain logic, networking, playback, persistence, theming, and Slint presentation:

- `crates/cozi-core` — Domain models (`MediaItem`, `Channel`, `PlaybackState`, `UserProfile`), error types, and core service traits.
- `crates/cozi-network` — Async HTTP/API client, HLS/DASH manifest & catalog fetching, and caching.
- `crates/cozi-player` — Pure-Rust media playback controller, track selection, and `PlayerBackend` abstraction.
- `crates/cozi-storage` — Local persistence for watch history, favorites, continue-watching progress, and preferences.
- `crates/cozi-theme` — Shared Slint design tokens and cinema palette.
- `crates/cozi-ui` — Reusable Slint components and views (navigation, hero banner, media rails, and media cards).
- `crates/cozi-app` — Main application binary, frameless Winit window, state orchestration, and routing.

## Running

```bash
cargo run -p cozi-app
```

## Build a Linux Mint installer

On Linux Mint, install the native build dependencies listed in the Linux job in
`.github/workflows/ci.yml`, then build a Debian package:

```bash
cargo install cargo-deb --locked
cargo deb -p cozi-app
sudo apt install ./target/debian/cozi_*.deb
```

The package installs the `cozi` launcher, desktop menu entry, and icon. Remove
it with `sudo apt remove cozi`. Build the package on the oldest Mint/Ubuntu
release you intend to support so its system-library requirements remain
compatible with that release.

## Checking & Testing

```bash
cargo check --workspace
cargo test --workspace
```

## Memory profiling

Compare optimized runs with `cargo run --release -p cozi-app`. On Windows, use
Task Manager's **Memory (private working set)** column for the process; PowerShell's
`Get-Process cozi` reports private bytes and working set separately. On Linux,
inspect `grep -E 'VmRSS|VmHWM' /proc/$PID/status`. Process memory includes more than
the Rust heap, and GPU textures/driver allocations may be accounted separately.
