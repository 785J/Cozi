# Cozi Architecture

## Dependency Direction

```text
cozi-app
 ├── cozi-ui
 │    ├── cozi-core
 │    └── cozi-player
 ├── cozi-theme (Slint sources included at build time)
 ├── cozi-network
 │    └── cozi-core
 ├── cozi-storage
 │    └── cozi-core
 └── cozi-player
      └── cozi-core
```

## Design Principles

1. **Pure Domain Core (`cozi-core`)**: No UI or transport dependencies. Defines canonical OTT types, errors, and async traits.
2. **Decoupled Playback (`cozi-player`)**: Media decoding, buffering, and stream state live behind `PlayerBackend` so playback can be tested without a window and extended with pure-Rust decoders/demuxers.
3. **Design System First (`cozi-theme`)**: Shared Slint color tokens keep views consistent and themeable.
4. **Composable Slint Views (`cozi-ui`)**: Reusable views communicate through callbacks and core models.
5. **Thin App Shell (`cozi-app`)**: Wires platform windowing, global state, navigation, and background async tasks.

The app's Slint build includes the theme and UI source trees directly; this source-level relationship is separate from Cargo dependencies. The window uses Winit with Slint's FemtoVG renderer.
