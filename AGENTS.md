# AGENTS.md

cosmic-oled-guard is a single Rust crate building two COSMIC (Wayland) binaries: `cosmic-oled-guard` (the daemon that maps a fullscreen overlay on idle outputs — OLED burn-in protection — and on first run puts the applet into the top panel) and `cosmic-oled-guard-applet` (a libcosmic panel applet with all settings). Settings travel only through cosmic-config; the daemon also publishes the present outputs in a runtime JSON file for the applet.

## Commands

| Task | Command |
|---|---|
| Build daemon only (no libcosmic, fast) | `cargo build --no-default-features --bin cosmic-oled-guard` |
| Build both release binaries | `cargo build --release` (`libcosmic` comes from git with the `iced` submodule; first build is slow and needs network) |
| Unit tests | `cargo test --no-default-features` |
| Lint | `cargo clippy --no-default-features --all-targets && cargo clippy --bin cosmic-oled-guard-applet` |
| Format | `cargo fmt` |
| Live check, no overlay | `./target/debug/cosmic-oled-guard --dry-run --timeout 5s -v` |
| Live overlay (COVERS THE SCREEN) | `./target/release/cosmic-oled-guard --timeout 3s --mode refresh --fade 0s -v` (or `--mode calm`) |
| Build RPM + DEB into `dist/` | `packaging/package.sh` (`rpm`, `deb`, `clean` subcommands; also packages both READMEs) |
| User-level dev install / remove | `./install.sh` / `./install.sh --uninstall` |

## Layout

- `src/lib.rs`, `src/config.rs` — shared: `APP_ID = io.github.cosmic_oled_guard`, `GuardConfig` (cosmic-config derive, `#[version = 1]`), `ScreenMode`, `parse_duration`, `format_secs`, `outputs.json` helpers.
- `src/main.rs` — daemon in one file: first-run panel integration, Wayland client (layer-shell, cursor sessions, idle-notify, toplevel-info), `Overlay` (black / animated patterns: `Refresh`, `Calm`), pattern renderers (`render_refresh_frame`, `render_calm_frame`), hotplug re-bind, config watch, CLI.
- `src/applet.rs` — libcosmic applet: popup with enable/mode (three radios: Black screen / Pixel refresh / Calm gradient), timeout/fade + per-display dropdowns. Only writes cosmic-config.
- `resources/` — applet + autostart `.desktop` files and icons; `packaging/` — `package.sh` and the rpmbuild spec; `install.sh` — user-level dev install.
- `README.md` (English) and `README_RU.md` (Russian) both start with a language switcher line under the H1; keep the two in sync and both installed by the packages (`%doc` entries in the spec and the staging lines in `package.sh`).

## Invariants

- Settings have one source of truth: cosmic-config (`~/.config/cosmic/io.github.cosmic_oled_guard/v1/<field>`, RON, one file per field; defaults: enabled, black, 300 s, fade 2 s). Daemon watches via `cosmic_config::calloop::ConfigWatchSource`, applet via `core.watch_config::<GuardConfig>()`. Do not reintroduce a TOML config. `ScreenMode` serializes as `Black` / `Refresh` / `Calm`; CLI `--mode black|refresh|calm`.
- Daemon and applet never talk directly; the daemon writes present outputs to `$XDG_RUNTIME_DIR/cosmic-oled-guard/outputs.json` every 10 s, the applet treats it as live if mtime < 45 s.
- The applet desktop-file stem must equal `APP_ID`; cosmic-panel finds applets by desktop stem and matches windows by that id.
- Overlay layer surface: `Overlay` layer, `exclusive_zone = -1`, `KeyboardInteractivity::None` (it must never take keyboard focus; input wakes the output via idle-notify).
- Black mode = 1×1 `wp_single_pixel_buffer_manager` buffer + viewporter + frame-callback fade. Animated modes (`Refresh`, `Calm`; `Animation` enum, `PatternState`) = 2 shm buffers in one memfd (`Xrgb8888`, 180 lines, width from aspect, ~30 fps) driven by a calloop timer (`ANIMATION_INTERVAL`) that drops itself when no animated overlay exists. `render_refresh_frame` = high-contrast waves + per-pixel hash noise (the original, harsh mode). `render_calm_frame` = two *travelling* diagonal plane waves (`CALM_WAVE1_PERIOD` 16 s, `CALM_WAVE2_PERIOD` 20 s) summed into soft pastel clouds plus a hue field rotating every `CALM_HUE_PERIOD` 45 s, no noise, brightness 12–52 % (`CALM_MIN_LEVEL..CALM_MAX_LEVEL`). Invariants enforced by tests: per-frame change <= 2 8-bit steps; over the lcm(16, 20) = 80 s common period every pixel has the same time-averaged brightness (no fixed bright/dark spot — do not reintroduce standing waves, i.e. time-dependent terms inside `sin(v…)`/`sin(u…)` modulations); visible movement within seconds (max channel delta >= 20/255 over 4 s).
- CLI flags (`--timeout`, `--mode`, `--fade`) override config for testing only.
- First-run panel integration (`integrate_into_panel`, called at startup before the Wayland connection): puts `APP_ID` at index 0 of `plugins_wings.1` (right wing, leftmost) of every top-anchored panel, using cosmic-panel's cosmic-config schema — container `com.system76.CosmicPanel` key `entries: Vec<String>`, panel `com.system76.CosmicPanel.<name>` keys `anchor` (`Top`), `plugins_wings: Option<(Vec<String>, Vec<String>)>`, `plugins_center: Option<Vec<String>>` (v1, written through cosmic-config `Config::set`). If no panel is top-anchored the panel named `Panel` is used. The applet is not moved or duplicated when it already sits in another panel, a left wing or the center. The outcome is recorded in `GuardConfig::panel_applet_added` (cosmic-config key of this app) and never redone, so a user who removes the applet keeps it removed.
- Panel integration must not require Wayland: it runs before the compositor connection, which makes it testable with `XDG_CONFIG_HOME=$(mktemp -d)` and `--dry-run` (the run then exits with "cannot connect to Wayland" after the integration).

## Gotchas

- Hotplug: cosmic-comp sends `output_enter` only for `wl_output`s the client had bound when `zcosmic_toplevel_info_v1` was bound, and only when a toplevel is announced. After a new `wl_output` global `rebind_toplevel_info` calls `stop()` on the old info object and binds a fresh v1. Never send `destroy()` on a stopped info object (protocol forbids further requests).
- Fedora COSMIC autostart: cosmic-session lacks the `autostart` feature; `/etc/xdg/autostart/cosmic-oled-guard.desktop` becomes `app-cosmic\x2doled\x2dguard@autostart.service` via systemd-xdg-autostart-generator (cosmic-session.target → xdg-desktop-autostart.target). After removing the desktop file run `systemctl --user daemon-reload`.
- Applet entry needs `X-CosmicApplet=true`, `X-CosmicHoverPopup=Auto`, `NoDisplay=true`, `Exec=cosmic-oled-guard-applet %F`; panel membership lives in `~/.config/cosmic/com.system76.CosmicPanel.Panel/v1/plugins_{wings,center}`.
- Testing the applet in the live panel: edit `plugins_wings` via replace with a temp name starting `.atomicwrite` (cosmic-config's watcher skips those). Any other temp name causes a second config reload while the applet has not connected yet → cosmic-panel spawns a duplicate. Always restore the user's panel config afterwards; do not leave the applet in their panel. To test first-run integration without touching the live panel, point `XDG_CONFIG_HOME` at a copy of `~/.config/cosmic/com.system76.CosmicPanel*` (or an empty dir — cosmic-config falls back to the `/usr/share/cosmic` defaults) and run the daemon there.
- Do not toggle panel `autohide` in a live session for screenshots: showing the panel resized client windows and crashed cosmic-files 1.11.0 (panic in iced_tiny_skia compositor).
- `Message` and `OutputChoice` in `applet.rs` must be `pub` (E0446 on `Application::Message`); `cosmic::iced::time::every` needs the `tokio` libcosmic feature.
- `wl_shm::create_pool` takes `BorrowedFd` (`file.as_fd()`); `wl_shm_pool.create_buffer` takes `wl_shm::Format::{Xrgb8888,...}` directly. `wl_buffer` needs a custom `Dispatch<WlBuffer, BufferToken>` next to `delegate_noop!(... wl_buffer::WlBuffer)` for the single-pixel buffers.
- `packaging/package.sh deb` runs on any distro with `dpkg-deb`; it derives `libc6 (>= …)` from `objdump -T` (currently 2.43 because it is built on Fedora 44) and adds `libxkbcommon0` (the applet links `libxkbcommon.so.0`). The RPM auto-requires come from rpmbuild.
- Prerelease Cargo versions (e.g. `0.2.3-beta.1`) cannot be used verbatim by RPM (no `-` in `Version`): `package.sh` splits them into RPM `--define version 0.2.3 --define release 0.1.beta.1` (spec uses `Release: %{release}%{?dist}`) and a DEB version with `~` (`0.2.3~beta.1`, sorts before 0.2.3). Final releases use `release=1` (`0.2.2` → `0.2.2-1`).
- `cosmic-oled-guard` prints `ready: …` with protocol availability at startup; `--dry-run -v` is the fastest way to verify cursor sessions, toplevel info and the config watch without blanking the screen. Running a daemon binary from the repo in a shell with the real environment also runs the first-run panel integration (edits the live panel config if `panel_applet_added` is unset); for experiments, point `XDG_CONFIG_HOME` at a temp dir.
