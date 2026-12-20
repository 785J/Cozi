# Cozi Architecture

## Dependency Direction

```text
cozi-app
├── cozi-core
├── cozi-engine ──> cozi-network / cozi-storage / cozi-providers
├── cozi-theme
├── cozi-ui ──> cozi-core / image / Slint
└── Slint (native window and event-loop APIs)

cozi-ui ──build──> slint-build
cozi-theme ──> no external dependencies
cozi-core ──> no Slint dependency
```

`cozi-app` is the composition root: it owns application state, connects the UI
callbacks, applies Rust theme tokens to the Slint `Theme` global, and sends
commands through `cozi-engine`. `cozi-ui` owns all Slint compilation and visual
components. It must not depend on engine, provider, storage, or network crates.
`cozi-core` remains independent of Slint. `cozi-theme` contains only Rust theme
values and helpers.

## Workspace Layout

```text
crates/
├── cozi-app/
│   └── src/
│       ├── main.rs
│       └── app/
│           ├── mod.rs
│           ├── shell.rs          # backend/window startup and event loop
│           ├── controller.rs     # AppState, engine events, app operations
│           ├── sync.rs           # state-to-Slint projection and theme global
│           ├── window.rs         # Winit events and Windows native frame
│           ├── images.rs         # Slint image cache
│           ├── preferences.rs    # persisted app preferences
│           ├── state.rs          # HomeState
│           └── pages/
│               ├── mod.rs        # shared page specs and shelf routing
│               ├── home.rs
│               ├── movies.rs
│               ├── tv.rs
│               ├── anime.rs
│               ├── details.rs    # details callbacks and page spec
│               ├── search.rs     # search callbacks
│               ├── settings.rs   # settings callbacks
│               └── onboarding.rs # onboarding callbacks
├── cozi-core/                     # shared domain types and contracts
├── cozi-engine/                   # application service orchestration
├── cozi-images/                   # image decoding and sizing
├── cozi-network/                  # HTTP transport
├── cozi-player/                   # playback contracts/adapters
├── cozi-providers/
│   ├── tmdb/
│   └── enrichers/
├── cozi-secrets/                  # credential access
├── cozi-storage/                  # SQLite persistence
├── cozi-theme/                    # pure Rust ThemeTokens palettes/helpers
└── cozi-ui/
    ├── build.rs                   # workspace's only Slint compiler entry
    ├── src/lib.rs                 # generated window, globals, image adapter
    ├── assets/icons/
    └── ui/
        ├── app.slint              # window shell, sidebar, top bar, page switch
        ├── models.slint
        ├── theme.slint
        ├── components/
        │   ├── app_chrome.slint
        │   ├── catalog_page.slint
        │   ├── continue_*.slint
        │   ├── hero_*.slint
        │   ├── media_*.slint
        │   ├── setting_row.slint
        │   ├── setting_section_header.slint
        │   ├── setting_segmented.slint
        │   ├── setting_toggle.slint
        │   ├── service_key_row.slint
        │   ├── sidebar.slint
        │   ├── top_bar.slint
        │   └── other shared components
        └── pages/
            ├── home.slint
            ├── movies.slint
            ├── tv.slint
            ├── anime.slint
            ├── details.slint
            ├── search.slint
            ├── settings.slint
            ├── onboarding.slint
            ├── empty_state.slint
            └── settings_<section>.slint
```

`home.rs`, `movies.rs`, `tv.rs`, and `anime.rs` provide page specs and catalog
shelf selection. Search, Details, Settings, and Onboarding own their callback
registration in matching Rust page modules. Shared navigation, catalog, and
application operations remain in `controller.rs`; `AppState` is still defined
there, while `state.rs` currently owns the separate `HomeState`.

## Slint Compilation and Page Ownership

`crates/cozi-ui/build.rs` compiles `ui/app.slint` with Slint 1.19 and declares
all UI sources and icon assets as build rerun inputs. Imported pages and
components are compiled through that root. `cozi-app` consumes the generated
`MainWindow` and globals from `cozi-ui`; it does not compile Slint sources.

`ui/app.slint` is the shell: it contains the window frame, sidebar, top bar,
shared shortcuts/callback forwarding, page selection, and toast presentation.
Page visuals live under `ui/pages/`, while reusable views live under
`ui/components/`. `app.slint` is kept below 300 lines.

Settings navigation and its internal selected-section values remain unchanged:

| Section file | Existing selected-section value | Navigation label |
|---|---|---|
| `settings_themes.slint` | `Appearance` | Themes |
| `settings_artwork.slint` | `Catalog` | Artwork |
| `settings_services.slint` | `Services` | Services |
| `settings_discovery_profile.slint` | `Personalization` | Discovery profile |
| `settings_general.slint` | `General` | General |
| `settings_data_storage.slint` | `Data` | Data & Storage |
| `settings_performance.slint` | `Performance` | Performance |
| `settings_about.slint` | `About` | About |

The Settings page shell owns its search and navigation, section selection,
shared section header, and callback/property contract. Section components
receive the existing values and forward the existing callbacks. Shared
`SettingRow`, `SettingToggle`, `SettingSegmented`, and `SettingSectionHeader`
components provide the repeated controls/layouts without changing their
labels, dimensions, spacing, colors, or callback behavior.

## Theme and Runtime

`cozi-theme` exposes Rust `ThemeTokens` palettes and has no Slint dependency.
`cozi-app` applies those unchanged values to the generated Slint `Theme` global
from `sync.rs`. The app selects the configured Slint Winit renderer and handles
platform-specific window behavior in `shell.rs` and `window.rs`.

## Boundaries and Follow-ups

- Keep backend orchestration in `cozi-app`/`cozi-engine`; never add backend
  crate dependencies to `cozi-ui`.
- Keep `cozi-core` free of Slint types and macros.
- `controller.rs` remains the largest app Rust module. Further extraction of
  its catalog/navigation operations and moving `AppState` into a dedicated
  state module are possible follow-ups; backend crate `lib.rs` files were
  intentionally left unchanged.
- A successful build verifies compilation, not visual parity. Check Home,
  Movies, TV Shows, Anime, Details, Search, Settings, and Onboarding in the
  running Windows and Linux applications when available.
