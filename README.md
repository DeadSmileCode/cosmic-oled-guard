# cosmic-oled-guard

English | [Русский](README_RU.md)

An OLED burn-in screensaver for **COSMIC**: when a particular monitor has had no
cursor/input activity for a configured time, a fullscreen overlay is shown **on
that monitor only**, the pointer cursor is hidden over it, and any activity on
that screen (pointer motion, a click, typing in a window located on it) brings
it back immediately.

Three modes (switchable on the fly in the applet):

* **Black screen** — a black overlay: every OLED pixel is turned off.
* **Pixel refresh** — a procedurally generated animation (a drifting hue
  gradient, two travelling brightness bands and per-pixel noise) that keeps
  cycling every pixel of the panel through different colours and brightness
  levels — the same idea as "pixel refresher" videos, but with no files and no
  decoding.
* **Calm gradient** *(new in 0.3.0, `beta` branch)* — soft pastel clouds
  drifting across the screen: two travelling diagonal waves (periods 16 s and
  20 s) whose interference pattern visibly moves and morphs over a hue field
  rotating every 45 s. No per-pixel noise, no sharp edges, no flicker:
  brightness stays within 12–52 % and changes by under 1 % (less than one
  8-bit step) per frame. Every pixel passes through its own bright and dark
  phases and has the same 80 s time-averaged brightness, so no permanently
  bright or dark spot (uneven wear) can form.

Settings live in cosmic-config and are edited from a **COSMIC panel applet**
(all settings in one popover). Tested on Fedora 44, `cosmic-comp` /
`cosmic-session` 1.11.0, with two outputs (`eDP-1` — the laptop OLED,
`HDMI-A-1`).

## Installation

### RPM / DEB packages (recommended)

```bash
packaging/package.sh          # builds dist/cosmic-oled-guard-0.3.0-0.1.beta.2.fc44.x86_64.rpm and dist/cosmic-oled-guard_0.3.0~beta.2_amd64.deb
sudo dnf install ./dist/cosmic-oled-guard-0.3.0-0.1.beta.2.fc44.x86_64.rpm   # Fedora
sudo apt install ./dist/cosmic-oled-guard_0.3.0~beta.2_amd64.deb               # Debian/Ubuntu
sudo dnf remove cosmic-oled-guard                                   # uninstall
sudo apt remove cosmic-oled-guard
```

The package installs:

```
/usr/bin/cosmic-oled-guard              the daemon
/usr/bin/cosmic-oled-guard-applet       the panel applet
/etc/xdg/autostart/cosmic-oled-guard.desktop   autostart for every user of a COSMIC session
/usr/share/applications/io.github.cosmic_oled_guard.desktop   applet registration
/usr/share/icons/hicolor/scalable/apps/io.github.cosmic_oled_guard{,-symbolic}.svg
/usr/share/{doc,licenses}/cosmic-oled-guard/…
```

The DEB is built on Fedora 44, so it requires glibc no older than what the
binaries actually need (currently `libc6 (>= 2.43)` — derived automatically
from the `GLIBC_*` symbols). On older Debian/Ubuntu, rebuild the package in
place: `packaging/package.sh deb`.

### Autostart

Nothing has to be enabled by hand. On Fedora, `cosmic-session` is built without
the built-in autostart feature, but `cosmic-session.target` pulls in
`xdg-desktop-autostart.target`, and `systemd-xdg-autostart-generator` turns
`/etc/xdg/autostart/cosmic-oled-guard.desktop` (or `~/.config/autostart/…`)
into the unit `app-cosmic\x2doled\x2dguard@autostart.service`. The daemon
starts at login for every user.

After the first install, the unit appears in the current session after a
re-login, or immediately with:

```bash
systemctl --user daemon-reload
systemctl --user start 'app-cosmic\x2doled\x2dguard@autostart.service'
systemctl --user status 'app-cosmic\x2doled\x2dguard@autostart.service'
journalctl --user -u 'app-cosmic\x2doled\x2dguard@autostart.service' -f
```

After removing the package / the autostart file, `systemctl --user daemon-reload`
is enough.

### The applet in the panel

On the first start after installing the package, the daemon puts the applet
into the **top panel** automatically: the leftmost position of the right wing
(next to the system tray, before the input-source indicator). Nothing has to be
configured by hand.

This placement happens once per user (recorded in the cosmic-config key
`panel_applet_added`): if you remove the applet from the panel, it stays
removed on the next login. It can always be added back via COSMIC Settings →
**Desktop → Panel → Configure panel applets → Add → OLED Guard**, and dragging
it in that list works as usual. Layouts without a top panel get the applet in
the panel named `Panel` instead.

Clicking the icon (a monitor with a crescent moon) opens all settings.

The applet is the extension point because COSMIC has no GNOME-style extension
API: native panel applets are ordinary Rust/libcosmic Wayland clients.

### Development: per-user install without root

```bash
./install.sh              # build + ~/.local/bin, ~/.local/share/{applications,icons}, ~/.config/autostart
./install.sh --uninstall  # remove everything except settings
```

## Settings (applet)

| Setting | What it does |
|---|---|
| **Enable screensaver** | master switch |
| **Idle timeout** | global idle timeout: 1, 3, 5, 10, 15, 30 min, 1 h (default **5 min**) |
| **Fade in** | overlay fade-in: Off, 1, 2, 5 s (default **2 s**) |
| **When a display is idle** | mode: **Black screen**, **Pixel refresh** or **Calm gradient** |
| **Displays** | per detected monitor (`eDP-1`, `HDMI-A-1`, …): `Default (…)`, a fixed timeout or `Disabled` |

Everything applies immediately, without restarting the daemon. Settings are
stored in cosmic-config: `~/.config/cosmic/io.github.cosmic_oled_guard/v1/<field>`
(RON, one file per field): `enabled`, `mode` (`Black` / `Refresh` / `Calm`),
`timeout_secs`, `fade_secs`, `outputs`
(`{"eDP-1": (enabled: None, timeout_secs: Some(120))}`), `panel_applet_added`
(bookkeeping for the one-time panel placement). No config file has to be
created — missing fields fall back to their defaults (enabled, black, 5 min,
fade 2 s).

The daemon watches the cosmic-config directory and applies changes live; when
settings change, current overlays are dismissed and timeouts restart from
zero. The daemon publishes the detected monitors to
`$XDG_RUNTIME_DIR/cosmic-oled-guard/outputs.json` (rewritten every 10 s; the
applet treats it as live while the file is younger than 45 s, otherwise it
shows a hint that the daemon is not running).

### Command line flags (debugging; override settings)

```
--timeout <DUR>   override the timeout for all outputs (300, 90s, 5m, 1h30m, 0 — off)
--mode <MODE>     black | refresh | calm
--fade <DUR>      fade-in duration (0 — instant)
--dry-run         only log what would happen, never map overlays
-v                debug logging
-h / -V           help / version
```

## How it works

| What | Protocol |
|---|---|
| Fullscreen layer above the panel without taking keyboard focus | `zwlr_layer_shell_v1` (layer `overlay`, `exclusive_zone = -1`, `keyboard_interactivity = none`) + `wp_viewporter` |
| Black screen | `wp_single_pixel_buffer_manager_v1`: a 1×1 black buffer stretched over the output; alpha fade via `wl_surface.frame` |
| Pixel refresh | `wl_shm` (memfd, `XRGB8888`): two 180p buffers matching the output aspect, one frame every ~33 ms (30 fps), `wl_buffer.release` for buffer reuse; the animation timer stops itself when no overlays remain |
| Calm gradient | the same shm buffer pair and timer, filled with two travelling low-frequency sine waves (16 s / 20 s periods) and a pastel hue rotation (45 s), no noise; brightness 12–52 %, per-frame change < 1/255, identical per-pixel time-averaged brightness over the 80 s common period (no fixed bright/dark areas) |
| Which output has the cursor and whether it moves | `ext-image-copy-capture`: a cursor session per `wl_output` (`enter` / `leave` / `position`); no frames are requested |
| Global input activity (including the keyboard) | `ext-idle-notify-v1` v2: `get_input_idle_notification(0)` — ignores idle inhibitors, which is exactly what OLED protection wants |
| Which output has keyboard focus | `zcosmic_toplevel_info_v1` (v1): a toplevel's `state.activated` → its `output_enter` / `output_leave` |
| Click on the overlay | `wl_pointer.button` on our layer surface + `wl_pointer.enter` (cursor hidden via `set_cursor(None)`) |

Activity attribution:

* cursor session `position` / `enter` events → activity on that output;
* `ext-idle-notify` `resumed` without recent cursor motion → this is keyboard
  or a click → activity on the focused output(s), or, with no focus, on the
  output under the cursor;
* an output whose `last_activity` is older than its timeout gets an overlay;
  any activity on it destroys the overlay.

### Hotplug

`cosmic-comp` has a quirk: `output_enter` is only sent for `wl_output`s the
client had already bound when it bound `zcosmic_toplevel_info_v1`, and only
when a toplevel is first announced (or its outputs change). Previously this
broke keyboard attribution on a newly plugged monitor until the daemon was
restarted. Now, on every new `wl_output`, the daemon calls `stop()` on the old
`zcosmic_toplevel_info_v1` object and binds v1 anew (the compositor then
re-announces all toplevels with `output_enter` for the new `wl_output`).
Cursor activity on the new output works immediately, and the applet's monitor
list updates live.

### Degradation on other compositors

* no `ext-image-copy-capture` → we cannot tell where the cursor is: any global
  activity extends all screens;
* no `zcosmic_toplevel_info_v1` → input is attributed to the output with the
  cursor;
* no `ext-idle-notify` → the keyboard is not tracked.

## Building and testing

Requires Rust ≥ 1.93 (edition 2024) and a COSMIC Wayland session.

```bash
# daemon only, without libcosmic (fast):
cargo build --no-default-features --bin cosmic-oled-guard

# everything (daemon + applet; libcosmic comes from git with the iced submodule — the first build is slow):
cargo build --release

cargo test --no-default-features
cargo clippy --no-default-features --all-targets
cargo clippy --bin cosmic-oled-guard-applet
cargo fmt
```

Live checks:

```bash
# see what would happen without blanking anything:
./target/release/cosmic-oled-guard --dry-run --timeout 5s -v

# a real overlay after 3 s of inactivity, pixel-refresh mode, no fade:
./target/release/cosmic-oled-guard --timeout 3s --mode refresh --fade 0s -v

# the calm gradient instead of the noisy pixel refresh:
./target/release/cosmic-oled-guard --timeout 3s --mode calm --fade 0s -v
# (any pointer motion/key press dismisses the overlay; Ctrl+C quits)
```

## Limitations and notes

* **Not a replacement for screen locking** — it only "blanks an unused screen".
  `cosmic-idle` keeps working independently (DPMS off after its own timeout).
* **Idle inhibitors are ignored** (on purpose): a video with no input on a
  screen without cursor/focus will also go under the overlay. For OLED that is
  the desired behaviour.
* **Pixel refresh** — 30 fps, a 180-line buffer matching the output aspect
  (stretched by the viewporter): about 3 % of one core for two screens; the
  animation timer only runs while an overlay is active.
* **Flatpak sandbox** will not work: `zwlr_layer_shell_v1`,
  `ext-image-copy-capture` and `zcosmic_toplevel_info_v1` are filtered for
  sandboxed clients. Install natively (package or `install.sh`).
* **DEB** is built on Fedora 44 (glibc 2.43); on Debian/Ubuntu rebuild it with
  `packaging/package.sh deb` in the target environment.
* Settings from the old 0.1 version (`~/.config/cosmic-oled-guard/config.toml`)
  are not migrated — read the values and set them in the applet.

## Layout

```
src/lib.rs, src/config.rs   shared: GuardConfig (cosmic-config), ScreenMode, parsers, outputs.json
src/main.rs                 daemon: first-run panel placement, Wayland client, overlays, pixel refresh, hotplug, config watch
src/applet.rs               libcosmic panel applet: all settings in one popover
resources/                  desktop entries (applet, autostart) and SVG icons
packaging/package.sh        builds release + RPM + DEB into dist/
packaging/cosmic-oled-guard.spec   rpmbuild spec (packages the prepared staging tree)
install.sh                  build and install/uninstall for the current user
```
