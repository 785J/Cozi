# Linux-First Cross-Platform Portability Audit

**Reviewed:** 2026-12-19  
**Scope:** Desktop app portability, with Linux as the first non-Windows target and macOS kept viable.  
**Review type:** Static source/configuration review; no source changes are proposed by this audit.

## Executive summary

Cozi has a reasonable cross-platform foundation: it is a Rust workspace, the desktop UI uses Slint with Winit, and the explicit Win32 window customization is behind Windows-only configuration. Storage and secret-file locations use the `directories` crate rather than hard-coded OS paths. The networking and SQLite dependencies are also configured in ways that should avoid common platform-specific system-library requirements.

**Linux and macOS are plausible targets, but neither is currently demonstrated as a working target.** There is no Linux/macOS CI or packaging setup in the repository, and the only build helper is Windows-specific. This review found no unconditional Win32 API use outside the Windows-gated shell code, but a successful native Linux build and runtime smoke test are still required before claiming support. macOS should be checked soon after Linux so platform-neutral choices do not become Linux-only assumptions.

The repository appears to be an early desktop application, so the recommendation is to add portability checks and platform boundaries now—not to build a full installer/update system or prematurely implement platform-specific features.

## Current portability inventory

| Area | What is present | Assessment |
|---|---|---|
| UI/window backend | Slint 1.19.1 with `backend-winit`, `renderer-femtovg`, and Winit 0.30 integration | Cross-platform desktop architecture; Linux windowing and graphics still need runtime validation. |
| Windows window chrome | `windows-sys` is a Windows-target dependency; Win32 shell code is behind `#[cfg(target_os = "windows")]`; custom titlebar is enabled only on Windows | Good platform isolation. Linux/macOS use normal window decorations. |
| Persistent paths | Storage and secrets use `directories::ProjectDirs`; callers can override data/cache paths | Portable path strategy. Verify effective XDG locations and permissions on Linux. |
| HTTP/TLS | `reqwest` is configured with Rustls rather than an OpenSSL feature | Avoids a common system OpenSSL dependency, though the selected TLS crypto backend still needs a native build check per target. |
| Database | `rusqlite` uses the `bundled` feature | Avoids requiring a system SQLite installation for ordinary builds; native compiler/toolchain requirements remain. |
| UI assets/build | Slint source is compiled from a Cargo build script using manifest-relative paths | No observed OS-specific asset paths. A non-Windows build has not verified this path end-to-end. |
| Build automation | `build.ps1` locates Visual Studio/MSVC and the Windows SDK before invoking Cargo | Windows convenience script only. README commands are generic Cargo commands, but Linux/macOS setup requirements are undocumented. |
| CI and delivery | `.github/workflows/ci.yml` defines format and workspace build/test jobs for Linux, Windows, and macOS, and a Linux `.deb` artifact job | WSL `Ubuntu-26.04` successfully built a `.deb`; it requires `libc6 >= 2.43`. Mint compatibility depends on the Mint release, so build/test on the target Mint version before distributing. No macOS `.dmg` or release signing is established. |
| Playback | `cozi-player` currently has a small platform-neutral dependency surface and an abstraction-oriented design | A useful starting boundary; real playback/device integration is future work and should remain behind backend interfaces. |

## Findings and gaps

### 1. Cross-platform build gate introduced; first run pending — high priority

An initial `.github/workflows/ci.yml` has format, workspace check/test/app-build jobs for Ubuntu, Windows, and macOS, plus a Linux `.deb` artifact job. WSL `Ubuntu-26.04` has Rust/Cargo 1.100.1; `cargo check --workspace` passed after installing `libfontconfig1-dev`. A release `.deb` was also built successfully in WSL. Its generated dependency requires `libc6 >= 2.43`, so that artifact may not install on older Mint releases. No Mint VM install/runtime test or macOS build has been completed.

**Next:** Build/install the `.deb` inside the target Mint release (or use the Ubuntu 24.04 CI artifact for a Mint release based on Ubuntu 24.04), run workspace tests, and use the first CI run to catch remaining package or platform issues. Keep at least one Linux desktop runtime smoke test in VirtualBox; compile-only CI is not a substitute.

### 2. Windows-only build helper and missing Linux developer setup — high priority

`build.ps1` deliberately configures MSVC and the Windows SDK. There is no equivalent Linux script or documented system-package/toolchain setup. The root README currently gives generic Cargo commands, which is a useful base but does not tell a Linux contributor how to satisfy native GUI/build prerequisites or diagnose X11/Wayland/graphics issues.

**Recommendation:** Keep the Windows helper, but first validate the ordinary Cargo workflow in WSL2. Document exact Linux distribution packages based on actual build errors and results rather than guessing them. Prefer ordinary Cargo commands where they work; avoid adding a Linux-only wrapper unless it solves a reproducibility problem.

### 3. Linux window-system and renderer behavior is unverified — high priority

The app explicitly selects Winit and FemtoVG. Those are cross-platform choices, but the repository has no evidence for startup, resize/minimize/maximize behavior, scaling, or rendering under Linux window managers. Linux users may run X11 or Wayland, and GPU/driver availability varies. The app has a minimum window size of 720x480 and uses logical dimensions, which are sensible defaults but should be exercised at different scale factors.

**Recommendation:** Smoke-test on at least one X11 and one Wayland session, including resize, maximize/restore, dark/light appearance, scrolling, image loading, and close. Test a software/low-capability graphics environment if supported by the selected Slint build. Treat renderer fallback as a product decision; do not add complexity until a real failure is observed.

### 4. System appearance is best-effort — medium priority

The app reads the native Winit window theme and listens for `ThemeChanged`. The initial state remains the app's default if the platform does not provide a theme value. That is a reasonable fallback, but theme detection and live updates vary by desktop environment/window-system integration and are not tested outside Windows.

**Recommendation:** Preserve an explicit app theme choice and ensure “follow system” degrades cleanly when the native theme is unavailable. Verify behavior on GNOME and KDE (or equivalent) and on macOS before promising system-theme synchronization there.

### 5. Initial Linux Mint `.deb` packaging added; target compatibility pending

`cozi-app` now has `cargo-deb` metadata, a desktop entry, and a scalable icon. The Linux CI job builds and uploads a `.deb` artifact. A local package built under WSL `Ubuntu-26.04` advertises `libc6 >= 2.43`; that is too new for Mint releases based on older Ubuntu versions. Building on the target Mint release or on Ubuntu 24.04 is required for the corresponding glibc baseline. No macOS `.app`/`.dmg` bundle or code-signing setup exists yet.

**Recommendation:** Test the `.deb` in the intended Mint version before distributing it, and keep building packages on the oldest release we intend to support. Add macOS bundle/signing only when macOS distribution is in scope.

### 6. No unconditional platform-specific source blocker found — positive

The Win32 imports and native shell integration are constrained to Windows. Shared app setup uses Winit APIs, and persistent storage paths are obtained through an OS-aware crate. The audit did not find hard-coded Windows filesystem paths or subprocess invocations in the application crates.

This is evidence of good separation, **not proof that every dependency or build script works on Linux/macOS**. The app build and runtime still need native checks.

### 7. Windows build baseline needs a successful rerun — follow-up

The reported Windows `./build` reached compilation and failed because `Shelf` was not imported in `cozi-app/src/app/shell.rs`. That import was restored in commit `0662e45`, but no successful app build after that correction was observed during this review. Linux validation should begin from a known-good Windows baseline where practical.

## Linux-first implementation and validation plan

### Phase A — establish a repeatable Linux baseline

1. Use WSL2 as the fast Linux build/check environment. The available distro is `Ubuntu-26.04` with Rust/Cargo 1.100.1. The repository is currently accessed through `/mnt/c/Code/Cozi`; for representative Linux filesystem behavior and better build performance, keep or clone the working tree inside WSL (for example, under `~/src/Cozi`) rather than relying on `/mnt/c` for all development. Install `libfontconfig1-dev` before retrying the current build.
2. Run `cargo fmt --all -- --check`, `cargo check --workspace`, `cargo test --workspace`, and `cargo build -p cozi-app`. Record any further native package prerequisites revealed by the build; the Linux package list in CI should be adjusted as needed.
3. Use a Linux VirtualBox VM as the primary desktop-runtime test. Install a current supported Linux desktop distribution, build and run Cozi inside the guest, and record its desktop session, graphics settings, and package prerequisites. This checks the Linux binary and runtime environment independently of WSLg.
4. In the VM, test normal window decorations, startup/shutdown, resize/maximize/restore, keyboard and pointer input, display scaling, system theme fallback, scrolling, images/network, and data/cache paths. If available, test both Wayland and X11 sessions. Take a VM snapshot before changing graphics/guest-additions settings.
5. Treat VirtualBox graphics as a useful compatibility check, not proof of behavior on physical GPUs or every Linux driver. WSLg can be used for an additional quick UI smoke test when available, but it is not a substitute for the VM desktop test.
6. Run the new cross-platform workflow and fix failures. Keep tests that do not need a display separate from graphical smoke tests; CI currently validates compilation/tests but does not launch the UI.
7. Update `README.md` with the tested Linux/WSL setup and verified native prerequisites.

### Phase B — preserve macOS compatibility

1. Add a macOS compile/check job after the shared code passes on Linux.
2. Run a macOS runtime smoke test for native decorations, scaling, keyboard input, theme behavior, and network/storage startup.
3. Add macOS packaging/signing only when distributing builds is in scope.

### Ongoing rules for new features

- Keep OS APIs and dependencies behind narrowly scoped `cfg(target_os = ...)` modules or small platform interfaces.
- Put domain logic, network APIs, and catalog behavior in platform-neutral crates.
- Use `directories` or explicit config for user-data/cache paths; do not infer paths by concatenating OS-specific strings.
- Avoid shelling out to desktop utilities for core behavior. If integration requires an OS tool, make it optional and report a useful fallback.
- Test filesystem permissions, case sensitivity, path separators, and process shutdown behavior on Linux/macOS when touching storage or lifecycle code.
- Keep media playback behind the existing backend abstraction. Introduce platform playback dependencies only with target-specific declarations and at least one CI/build check per supported target.
- Do not treat successful cross-compilation as runtime support; graphics, audio, window managers, and packaging need native validation.

## Suggested support statement for now

> Cozi is being developed as a cross-platform desktop app. Windows is the current development platform. Linux is the next validation target; macOS compatibility is a design goal. Linux/macOS support is not yet confirmed until native builds and runtime checks pass.

## Audit limitations

This is a source/configuration review, not a completed Linux or macOS port. WSL has an `Ubuntu-26.04` distro and Rust/Cargo 1.100.1; a workspace check began but stopped at the missing `libfontconfig1-dev` package, so no complete WSL build was run. No VirtualBox runtime or macOS test was run. The remaining native package list, supported X11/Wayland combinations, GPU fallback behavior, and release packaging requirements remain to be established through WSL, VirtualBox, CI, and macOS builds/tests. A successful WSL build is the first Linux build baseline; a VirtualBox desktop run adds Linux runtime validation but does not prove compatibility with all physical GPU drivers or distributions.
