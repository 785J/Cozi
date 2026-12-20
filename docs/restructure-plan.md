# Cozi Workspace Restructure Plan

## Step 0 status

This is analysis only; no source code or build files have been changed for the refactor. `.env` and secret files were not read.

### Existing worktree changes to preserve

Before starting, the worktree already contained uncommitted changes in:

- `Cargo.toml` and `Cargo.lock`: add Slint `renderer-software` and `renderer-skia-opengl` features for the renderer memory A/B.
- `crates/cozi-app/src/app/shell.rs`: select/log the configured renderer and request/display the hero's `w780` backdrop before upgrading to `original`.

These edits overlap the later Cargo/build and shell extraction steps. Keep them intact and decide whether to commit them separately before the structure-only commits or carry them explicitly in a refactor commit. They must not be discarded or accidentally represented as behavior-neutral moves.

## Current workspace shape

The workspace has 13 packages (14 manifests including the workspace root): `cozi-core`, `cozi-secrets`, `cozi-storage`, `cozi-network`, `cozi-tmdb`, `cozi-enrichers`, `cozi-images`, `cozi-player`, `cozi-engine`, `cozi-cli`, `cozi-theme`, `cozi-ui`, and `cozi-app`.

Only `crates/cozi-app/build.rs` compiles Slint today. `cozi-app` has `slint-build` as a build dependency and `slint` as a runtime dependency. `cozi-ui` has a runtime `slint` dependency but no build script. The current root workspace pins Slint `1.19.1`.

### Current Slint source files

```text
crates/
├── cozi-app/ui/
│   ├── app.slint
│   └── pages/
│       ├── empty_state.slint
│       ├── search_page.slint
│       └── settings_page.slint
├── cozi-theme/ui/
│   └── theme.slint
└── cozi-ui/ui/
    ├── models.slint
    ├── components/
    │   ├── continue_card.slint
    │   ├── continue_wheel.slint
    │   ├── hero_banner.slint
    │   ├── media_card.slint
    │   ├── media_rail.slint
    │   ├── sidebar.slint
    │   ├── skeleton_block.slint
    │   ├── skeleton_media_card.slint
    │   └── top_bar.slint
    └── pages/
        └── onboarding_page.slint
```

`cozi-ui/assets/icons/*.svg` already holds the shared icon assets and stays there. There are no `.slint` sources in any other current package.

## `shell.rs` logical groups and line ranges

Ranges below refer to the current 3,763-line file (including the pre-existing uncommitted changes noted above).

| Lines | Group | Current responsibility / likely destination |
|---|---|---|
| 1–21 | Imports and generated UI | Rust/UI boundary; remove `include_modules!` from app when generated bindings move to `cozi-ui/src/lib.rs`. |
| 23–30 | Constants | App-level capacities and timer intervals; keep with app orchestration or move to focused owner modules. |
| 32–159 | `run` | Backend/window startup, preferences, engine/controller initialization, timers, event loop; thin `shell.rs`/`window.rs` orchestration. Contains the pending renderer A/B selection/logging changes. |
| 161–676 | `connect_callbacks` | Page/provider/genre/search/details/settings/preferences/cache/profile/import/export/window callbacks; split common wiring and move page-owned callback registration into corresponding `src/app/pages/*.rs`. |
| 678–799 | `connect_onboarding_callbacks` | Onboarding callbacks; destination `src/app/pages/onboarding.rs`. |
| 801–845 | `connect_window_events` | Native theme/resize/move events; destination `window.rs`. |
| 847–884 | Appearance/native window helpers | System-appearance and native-window helpers; destination `window.rs` or theme integration. |
| 887–1249 | `native_shell` (Windows-only) | Windows subclassing, frame, hit testing, maximize behavior; move intact to `window.rs` or a private `window/native_shell.rs`. |
| 1251–1322 | `AppState` fields | Shared app/controller state for catalogs, onboarding, search, details, preferences, images, requests and hero. Move to a state owner while keeping state visibility minimal. |
| 1324–1444 | State utility operations | Recent search, diagnostics, secrets, cache/data, preferences; split into owner modules without changing behavior. |
| 1446–1531 | `AppState::new` | State initialization; destination state module. |
| 1533–2002 | `AppState::apply_event` | Engine event dispatch for home/catalog, details, images, onboarding, search, recent search, and errors; split only where ownership is clear. |
| 2004–2522 | `AppState::sync` | Large state-to-Slint projection: catalog/hero, search, details, onboarding, settings, loading/status; destination `sync.rs` plus page-specific sync helpers. Contains the pending progressive hero-backdrop change. |
| 2524–2631 | Page/model projection | Page properties, image sizing, `media_model`; split into `sync.rs`, `images.rs`, and page model helpers as appropriate. |
| 2633–2731 | Hero and shelf selection | Home/provider/page/genre shelf selection and hero slide construction; `home.rs`/catalog page modules or shared state helpers. |
| 2733–3003 | TMDB and onboarding operations | API token and onboarding profile/edit/search/prefetch operations; settings and onboarding page modules. |
| 3005–3054 | Watch-provider operations | Provider requests/selection; Home/navigation or `home.rs`. |
| 3056–3184 | Genre and anime catalog operations | Genre loading/filtering and Anime catalogs; matching page modules. |
| 3186–3250 | Details operations | Open/find/request details; `details.rs`. |
| 3252–3287 | Search, refresh and image requests | Search requests/refresh plus image request dispatch; `search.rs`, `home.rs`, and `images.rs`. |
| 3289–3367 | Hero transition/request retention | Hero advancement, image retention, request IDs; `home.rs`/`images.rs`/state module. |
| 3371–3429 | `ImageCache` | Slint-image RAM cache; `images.rs`. |
| 3431–3610 | Onboarding choices and image keys | Static onboarding options, locale parsing, image-key derivation; onboarding and image modules. |
| 3612–3763 | Image/metadata presentation helpers | Image keys, details/hero metadata, ratings, overview and truncation; `images.rs` or page presentation helpers. |

The existing `src/app/pages/{home,movies,tv,anime,details,settings}.rs` files currently contain page specs and shelf filtering, not UI callbacks. `pages/mod.rs` also handles `Trending` inline. `src/app/state.rs` currently contains only the separate `HomeState`; it is not the large `AppState` above.

## `app.slint`: shell versus page-owned markup

`crates/cozi-app/ui/app.slint` is 1,112 lines.

| Lines | Current content | Destination |
|---|---|---|
| 1–14 | Imports from theme, cozi-ui components/models, and app page components | Rewire to local `cozi-ui/ui` imports. |
| 16–308 | `GenreChip`, `HeroLoadingSkeleton`, `ContinueHistoryRail`, `WatchProviderRail` and `GenreOption` | Reusable `cozi-ui/ui/components/` components; preserve component names and bindings. |
| 310–449 | `MainWindow` properties/callback contract | Shell boundary/globals, keeping public property and callback names. |
| 450–567 | FocusScope, canvas, context menu and shortcuts | `ui/app.slint` shell. |
| 568–770 | Shared catalog feed: hero, heading/status, Home provider rail, genres, loading rows, Home continue rail and shelves | Split into Home/Movies/TV/Anime page components and shared catalog components. Home-only pieces are the provider rail and continue history; card/shelf/hero pieces remain reusable. |
| 773–849 | Inline Details content/skeleton | `ui/pages/details.slint`. |
| 856–929 | SettingsPage instance, properties and callback forwarding | `ui/pages/settings.slint` plus shell page-switch wiring. |
| 931–949 | Sidebar instance/navigation callback | `ui/app.slint` shell. |
| 951–996 | TopBar, search callbacks, window buttons and event forwarding | `ui/app.slint` shell. |
| 998–1024 | OnboardingPage instance and callback forwarding | `ui/pages/onboarding.slint` plus shell page-switch wiring. |
| 1026–1040 | EmptyState instance | `ui/pages/empty_state.slint` plus shell page-switch wiring. |
| 1042–1046 | Toast timer | Shell. |
| 1049–1077 | SearchPage instance and callback forwarding | `ui/pages/search.slint` plus shell page-switch wiring. |
| 1079–1112 | Toast presentation and enclosing layout/window close | Toast to a shared component; window/container remains shell. |

The persistent shell should ultimately own only window/frame, sidebar, top bar, shared callbacks/globals and page switching. Page components should own their page-specific visual trees. All values, sizes, spacing and interaction callbacks must be carried across unchanged.

## `settings_page.slint`: current sections and repeated patterns

The file is 1,029 lines. It currently defines local components before `SettingsPage`:

- `SettingsNavItem`: lines 3–100.
- `SettingChoice`: lines 102–132.
- `SettingsActionButton`: lines 134–163.
- `ServiceKeyRow`: lines 165–260.
- `SettingsPage` contract/layout/navigation/search: lines 262–556.

Current section bodies map to the requested files as follows (retain current UI labels and internal selected-section values):

| Requested file/section | Existing selected-section | Lines |
|---|---|---:|
| `themes.slint` | `Appearance` (nav label “Themes”) | 615–670 |
| `artwork.slint` | `Catalog` (nav label “Artwork”) | 672–767 |
| `services.slint` | `Services` | 769–829 |
| `discovery_profile.slint` | `Personalization` (nav label “Discovery profile”) | 831–878 |
| `general.slint` | `General` | 557–613 |
| `data_storage.slint` | `Data` (nav label “Data & Storage”) | 880–941 |
| `performance.slint` | `Performance` | 943–993 |
| `about.slint` | `About` | 995–1026 |

Repeated patterns include left-label/right-control rows separated by a 1px border, repeated `SettingChoice` controls (mode/layout/quality/worker/RAM), repeated `SettingsActionButton` actions, and eight `ServiceKeyRow` instances. The requested shared components are `SettingRow`, `SettingToggle`, `SettingSegmented`, and `SettingSectionHeader`; `SettingsNavItem`, the action button, and service-key editor also need to remain available where used. Extracting these is structural only; preserve current labels, values, control widths, spacing, callbacks and visual states.

## Current Slint build/import behavior

`crates/cozi-app/build.rs`:

1. Emits rerun directives for `cozi-app/ui/app.slint`, app Search/Settings pages, `cozi-theme/ui/theme.slint`, cozi-ui models/components/Onboarding and two icons (`build.rs:3–21`).
2. Adds `../cozi-theme/ui` and `../cozi-ui/ui` as include paths (`:23–30`).
3. Compiles `ui/app.slint` with Slint edition 1.19 (`:28–33`).

`crates/cozi-app/Cargo.toml` has `slint-build.workspace = true` in build dependencies; `crates/cozi-ui/Cargo.toml` currently has no build dependency or build script. Imports in app/page files reach across crate-relative paths to theme and cozi-ui sources; Onboarding also imports Theme from `cozi-theme`.

Target build plan: move compilation into a new `crates/cozi-ui/build.rs`, compile `ui/app.slint` there with local import roots, move `slint-build` build-dependency to cozi-ui, and expose generated `MainWindow` and Theme global from `cozi-ui/src/lib.rs`. Keep cozi-app's runtime Slint dependency only if still needed by the Rust shell/window/event APIs. Move `theme.slint` into `cozi-ui/ui/theme.slint`; remove its compilation path from cozi-theme.

## Proposed final affected-file layout

```text
crates/
├── cozi-app/
│   ├── Cargo.toml
│   └── src/
│       ├── main.rs
│       └── app/
│           ├── mod.rs
│           ├── shell.rs                 # thin app orchestration
│           ├── window.rs                # Winit events + native Windows shell
│           ├── navigation.rs
│           ├── shortcuts.rs
│           ├── images.rs
│           ├── sync.rs                  # state-to-Slint projection
│           ├── preferences.rs
│           ├── state.rs                 # controller/AppState ownership
│           └── pages/
│               ├── mod.rs
│               ├── home.rs
│               ├── movies.rs
│               ├── tv.rs
│               ├── anime.rs
│               ├── details.rs
│               ├── search.rs
│               ├── settings.rs
│               ├── onboarding.rs
│               └── empty_state.rs
├── cozi-theme/
│   ├── Cargo.toml                       # no Slint dependency
│   └── src/lib.rs                       # pure Rust palettes/presets/helpers
└── cozi-ui/
    ├── Cargo.toml
    ├── build.rs                         # sole Slint compilation entry point
    ├── src/lib.rs                       # generated window/globals + image adapter
    ├── assets/icons/*.svg               # existing assets remain
    └── ui/
        ├── app.slint                     # shell only, target under 300 lines
        ├── theme.slint
        ├── models.slint
        ├── components/
        │   ├── continue_card.slint
        │   ├── continue_wheel.slint
        │   ├── hero_banner.slint
        │   ├── media_card.slint
        │   ├── media_rail.slint
        │   ├── sidebar.slint
        │   ├── skeleton_block.slint
        │   ├── skeleton_media_card.slint
        │   ├── top_bar.slint
        │   ├── genre_chip.slint
        │   ├── hero_loading_skeleton.slint
        │   ├── continue_history_rail.slint
        │   ├── watch_provider_rail.slint
        │   └── settings/
        │       ├── setting_row.slint
        │       ├── setting_toggle.slint
        │       ├── setting_segmented.slint
        │       ├── setting_section_header.slint
        │       ├── settings_nav_item.slint
        │       ├── settings_action_button.slint
        │       └── service_key_row.slint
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
            └── settings/
                ├── themes.slint
                ├── artwork.slint
                ├── services.slint
                ├── discovery_profile.slint
                ├── general.slint
                ├── data_storage.slint
                ├── performance.slint
                └── about.slint
```

Backend crates (`cozi-engine`, `cozi-storage`, `cozi-providers/enrichers`, `cozi-providers/tmdb`, `cozi-network`) are outside the change set. `cozi-core` remains free of Slint. `cozi-ui` must remain free of engine/provider/storage/network dependencies. The existing Rust theme crate already has a no-dependency `ThemeTokens::for_mode` palette with values matching `theme.slint`; preserve those numeric values and use cozi-app as the adapter that writes them into the generated Slint Theme global.

## Ambiguities to resolve before Step 1

1. **Pure moves versus import edits:** Step 1 says to move the `.slint` files and “fix … import paths,” but also says “Pure moves, no edits to contents.” Moving app/page sources across crate directories makes their current relative imports invalid, and Onboarding imports Theme from the old crate path. Should Step 1 permit import-path-only edits (plus build configuration) in the move commit, or should the move and path-fix be split into two commits?
2. **Pre-existing behavior changes:** The worktree already has renderer A/B and hero-loading behavior changes in `Cargo.toml`, `Cargo.lock`, and `shell.rs`. To keep every refactor commit structure-only and avoid burying these, should I commit the existing changes separately before Step 1, or preserve them locally and exclude them from each step's commit? Step 4 touches the same `shell.rs` content, so a clean commit boundary is otherwise ambiguous.

Per the requested process, stop here until these are answered. No Step 1 move/refactor or build/test commands have been run.
