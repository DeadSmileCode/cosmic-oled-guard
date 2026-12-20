// SPDX-License-Identifier: MIT
//! cosmic-oled-guard daemon — per-output screensaver against OLED burn-in on COSMIC.
//!
//! COSMIC has no GNOME-style extension API: native desktop components are ordinary
//! Wayland clients written in Rust (like `cosmic-idle`, `cosmic-panel`, `cosmic-osd`).
//! This daemon follows the same model:
//!
//! * per-output pointer activity comes from `ext-image-copy-capture` cursor sessions
//!   (enter/leave/position events for every `wl_output`),
//! * keyboard and click activity is attributed to the focused output using
//!   `zcosmic_toplevel_info_v1` (activated toplevel -> outputs it is visible on),
//! * global input activity comes from `ext-idle-notify-v1` (input idle notifications,
//!   they ignore idle inhibitors, which is what we want for burn-in protection),
//! * when an output has been inactive for its timeout, a fullscreen overlay is mapped
//!   on that output only via `wlr-layer-shell` (overlay layer), the pointer cursor is
//!   hidden over it, and any input wakes the output up again.
//!
//! On the first start after installation the daemon also puts the panel applet
//! at the leftmost position of the top panel's right wing (once per user; see
//! `integrate_into_panel`), so nothing has to be configured by hand.
//!
//! Settings come from cosmic-config (written live by the `cosmic-oled-guard-applet`
//! panel applet); command line flags can override them for testing.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::os::fd::AsFd;
use std::os::unix::fs::FileExt;
use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, LoopHandle, RegistrationToken};
use calloop_wayland_source::WaylandSource;
use cosmic_config::{ConfigGet, ConfigSet, CosmicConfigEntry};
use cosmic_oled_guard::config::{self, GuardConfig, ScreenMode};
use cosmic_protocols::toplevel_info::v1::client::{
    zcosmic_toplevel_handle_v1::{self, ZcosmicToplevelHandleV1},
    zcosmic_toplevel_info_v1::{self, ZcosmicToplevelInfoV1},
};
use rustix::fs::{MemfdFlags, memfd_create};
use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop, event_created_child,
};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_cursor_session_v1::{self, ExtImageCopyCaptureCursorSessionV1},
    ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
};
use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1;
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{self, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1},
};

/// Namespace (app-id) of the overlay layer-shell surfaces.
const OVERLAY_NAMESPACE: &str = "cosmic-oled-guard";
/// How often expired timeouts are checked.
const TICK_INTERVAL: Duration = Duration::from_millis(250);
/// Delay before attributing a global input event to an output, so that focus
/// changes caused by that input (activated toplevel events) are already processed.
const INPUT_ATTRIBUTION_DELAY: Duration = Duration::from_millis(100);
/// If the pointer moved within this window around a global input event, the
/// event is considered pointer activity (already attributed via cursor session).
const POINTER_MOTION_WINDOW: Duration = Duration::from_millis(150);
/// How often the outputs file is re-published so the applet knows the daemon is alive.
const PUBLISH_INTERVAL: Duration = Duration::from_secs(10);
/// Frame interval of the animated screensaver modes (~30 fps).
const ANIMATION_INTERVAL: Duration = Duration::from_millis(33);
/// Height in lines of the generated patterns; the width follows the output's
/// aspect ratio. The buffer is stretched to the output by the viewporter.
const PATTERN_LINES: u32 = 180;
const PATTERN_MIN_WIDTH: u32 = 64;
const PATTERN_MAX_WIDTH: u32 = 640;

/// `zcosmic_toplevel_handle_v1::state` value for `activated`.
const TOPLEVEL_STATE_ACTIVATED: u32 = 2;

const USAGE: &str = "\
cosmic-oled-guard — per-output screensaver (OLED burn-in protection) for COSMIC

USAGE:
    cosmic-oled-guard [OPTIONS]

Settings live in cosmic-config and are edited with the cosmic-oled-guard-applet
panel applet. The flags below override them for testing.

OPTIONS:
        --timeout <DUR>     Override the idle timeout for all outputs (e.g. 300, 90s, 5m, 0)
        --mode <MODE>       Override the screensaver mode: black, refresh or calm
        --fade <DUR>        Override the fade-in duration (e.g. 2s, 0 to disable)
        --dry-run           Only log what would happen; never map overlays
    -v, --verbose           Verbose logging (debug level)
    -h, --help              Show this help
    -V, --version           Show version";

#[derive(Debug, Default)]
struct Cli {
    timeout: Option<Duration>,
    mode: Option<ScreenMode>,
    fade: Option<Duration>,
    verbose: bool,
    dry_run: bool,
}

fn parse_args() -> Result<Cli, String> {
    let mut cli = Cli::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("cosmic-oled-guard {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "-v" | "--verbose" => cli.verbose = true,
            "--dry-run" => cli.dry_run = true,
            "--timeout" => {
                let value = args.next().ok_or("--timeout needs a duration")?;
                cli.timeout = Some(config::parse_duration(&value)?);
            }
            "--mode" => {
                let value = args.next().ok_or("--mode needs black, refresh or calm")?;
                cli.mode = Some(ScreenMode::parse(&value).ok_or_else(|| {
                    format!("unknown mode {value:?} (use black, refresh or calm)")
                })?);
            }
            "--fade" => {
                let value = args.next().ok_or("--fade needs a duration")?;
                cli.fade = Some(config::parse_duration(&value)?);
            }
            other => return Err(format!("unknown argument {other:?} (see --help)")),
        }
    }
    Ok(cli)
}

/// Stable internal identifier of an output (survives map reordering and hotplug).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct OutputKey(u64);

// ---------------------------------------------------------------------------
// Procedural patterns (pixel refresh / calm gradient)
// ---------------------------------------------------------------------------

/// Number of entries in the hue lookup table of the pixel-refresh pattern.
const HUE_STEPS: usize = 256;
/// Saturation of the pixel-refresh pattern.
const REFRESH_SATURATION: f64 = 0.85;
/// Periods (seconds) of the two brightness waves of the calm pattern. They are
/// deliberately different (16 s and 20 s): the combined field repeats only every
/// LCM(16, 20) = 80 s, over which every pixel has exactly the same average
/// brightness — no permanently bright or dark area can form.
const CALM_WAVE1_PERIOD: f64 = 16.0;
const CALM_WAVE2_PERIOD: f64 = 20.0;
/// Full hue rotation period at a fixed point of the calm pattern.
const CALM_HUE_PERIOD: f64 = 45.0;
/// Brightness range of the calm pattern before the fade-in multiplier: never
/// fully black and never bright, so it is easy on the eyes.
const CALM_MIN_LEVEL: f64 = 0.12;
const CALM_MAX_LEVEL: f64 = 0.52;
/// Saturation range of the calm pattern (pastel colours).
const CALM_MIN_SAT: f64 = 0.40;
const CALM_MAX_SAT: f64 = 0.60;

fn smoothstep(progress: f64) -> f64 {
    let t = progress.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// HSV (`h` in 0..1, `s` in 0..1, `v` in 0..1) to RGB, each channel in 0..1.
fn hsv_to_rgb(h: f64, s: f64, v: f64) -> [f64; 3] {
    let h6 = h.rem_euclid(1.0) * 6.0;
    let sector = h6.floor();
    let f = h6 - sector;
    let p = v * (1.0 - s);
    let q = v * (1.0 - s * f);
    let t = v * (1.0 - s * (1.0 - f));
    match sector as i32 % 6 {
        0 => [v, t, p],
        1 => [q, v, p],
        2 => [p, v, t],
        3 => [p, q, v],
        4 => [t, p, v],
        _ => [v, p, q],
    }
}

/// Resolution of the generated pattern for an output of `width` x `height` pixels.
fn pattern_dimensions(width: u32, height: u32) -> (u32, u32) {
    let aspect = width.max(1) as f64 / height.max(1) as f64;
    let pattern_width = (aspect * PATTERN_LINES as f64).round() as u32;
    (
        pattern_width.clamp(PATTERN_MIN_WIDTH, PATTERN_MAX_WIDTH),
        PATTERN_LINES,
    )
}

/// Render one frame of the animated pixel-refresh pattern into `pixels`
/// (XRGB8888 words in native byte order).
///
/// Every pixel changes from frame to frame: a drifting hue gradient, two moving
/// brightness bands and per-pixel hash noise, so the panel cycles through colours,
/// brightness and positions instead of showing any static content — the same idea
/// as the "pixel refresher" videos, generated procedurally instead of decoded.
fn render_refresh_frame(
    pixels: &mut [u8],
    width: u32,
    height: u32,
    time: f64,
    brightness: f64,
    frame: u64,
) {
    let w = width.max(1) as usize;
    let h = height.max(1) as usize;
    debug_assert!(pixels.len() >= w * h * 4);
    let brightness = brightness.clamp(0.0, 1.0);

    // Hue -> RGB does not depend on time; only the hue offset moves.
    let mut hue_lut = [[0.0f32; 3]; HUE_STEPS];
    for (index, entry) in hue_lut.iter_mut().enumerate() {
        let [r, g, b] = hsv_to_rgb(index as f64 / HUE_STEPS as f64, REFRESH_SATURATION, 1.0);
        *entry = [r as f32, g as f32, b as f32];
    }

    let tau = std::f64::consts::TAU;
    let inv_w = 1.0 / w as f64;
    let inv_h = 1.0 / h as f64;

    // Two travelling waves:
    //   wave1 = 0.5 + 0.5 * sin(TAU * (u * 1.7 - v * 0.9 - t * 0.22))
    //   wave2 = 0.5 + 0.5 * sin(TAU * (u * 0.6 + v * 1.4 + t * 0.17))
    // sin(A + B) is expanded so trig is only evaluated per column and per row.
    // Each column stores (u, sin A1, cos A1, sin A2, cos A2).
    let mut columns = vec![(0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64); w];
    for (x, column) in columns.iter_mut().enumerate() {
        let u = x as f64 * inv_w;
        let a1 = tau * u * 1.7;
        let a2 = tau * u * 0.6;
        *column = (u, a1.sin(), a1.cos(), a2.sin(), a2.cos());
    }

    let frame_seed = (frame as u32).wrapping_mul(0x9E37_79B9);
    for y in 0..h {
        let v = y as f64 * inv_h;
        let b1 = tau * (-v * 0.9 - time * 0.22);
        let b2 = tau * (v * 1.4 + time * 0.17);
        let (sin_b1, cos_b1, sin_b2, cos_b2) = (b1.sin(), b1.cos(), b2.sin(), b2.cos());
        let hue_row = time * 0.09 + v * 0.45;
        let row_seed = frame_seed ^ (y as u32).wrapping_mul(0x85EB_CA6B);
        let row_offset = y * w * 4;
        for (x, &(u, sin_a1, cos_a1, sin_a2, cos_a2)) in columns.iter().enumerate() {
            let wave1 = 0.5 + 0.5 * (sin_a1 * cos_b1 + cos_a1 * sin_b1);
            let wave2 = 0.5 + 0.5 * (sin_a2 * cos_b2 + cos_a2 * sin_b2);

            let mut hash = row_seed ^ (x as u32).wrapping_mul(0xC2B2_AE35);
            hash ^= hash >> 15;
            hash = hash.wrapping_mul(0x2C1B_3C6D);
            hash ^= hash >> 12;
            let noise = (hash & 0xFFFF) as f64 / 65535.0;

            let level = brightness
                * (0.34
                    + 0.66 * (0.62 * wave1 * wave1 + 0.38 * wave2 * wave2)
                    + 0.16 * (noise - 0.5));
            let level = level.clamp(0.0, 1.0) as f32;
            let hue_index =
                (((hue_row + u * 0.65).rem_euclid(1.0)) * HUE_STEPS as f64) as usize % HUE_STEPS;
            let [r, g, b] = hue_lut[hue_index];
            // XRGB8888: alpha is ignored, set to 0xFF anyway.
            let word = 0xFF00_0000
                | ((r * level * 255.0) as u32) << 16
                | ((g * level * 255.0) as u32) << 8
                | (b * level * 255.0) as u32;
            let offset = row_offset + x * 4;
            pixels[offset..offset + 4].copy_from_slice(&word.to_ne_bytes());
        }
    }
}

/// Render one frame of the calm gradient into `pixels` (XRGB8888 words in
/// native byte order).
///
/// Two soft diagonal plane waves travel across the screen in different
/// directions (periods 16 s and 20 s), producing an interference pattern of
/// pastel clouds that visibly drifts and morphs, while a slowly rotating hue
/// field shifts colours on a 45 s cycle. There is no per-pixel noise, no sharp
/// edges and no rapid flicker: brightness stays in the 12-52 % range and changes
/// by well under 1 % (under one 8-bit step) per frame.
///
/// Both waves are *travelling*, never standing: every pixel goes through its own
/// bright and dark phase, and over the 80 s common period the time-averaged
/// brightness is identical for every pixel, so no permanently bright or dark
/// spot (which would wear the OLED unevenly) can appear.
fn render_calm_frame(pixels: &mut [u8], width: u32, height: u32, time: f64, brightness: f64) {
    let w = width.max(1) as usize;
    let h = height.max(1) as usize;
    debug_assert!(pixels.len() >= w * h * 4);
    let brightness = brightness.clamp(0.0, 1.0);
    let tau = std::f64::consts::TAU;
    let inv_w = 1.0 / w as f64;
    let inv_h = 1.0 / h as f64;

    // Phase of the two waves, in turns:
    //   wave1: 0.85*u - 0.45*v - t/16   (travels right and up)
    //   wave2: 0.50*u + 0.90*v + t/20   (travels left and down)
    // `sin(A + B)` is expanded so trig runs once per column and per row.
    // Each column stores (u, sin A1, cos A1, sin A2, cos A2).
    let mut columns = vec![(0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64); w];
    for (x, column) in columns.iter_mut().enumerate() {
        let u = x as f64 * inv_w;
        let a1 = tau * (0.85 * u - time / CALM_WAVE1_PERIOD);
        let a2 = tau * (0.50 * u + time / CALM_WAVE2_PERIOD);
        *column = (u, a1.sin(), a1.cos(), a2.sin(), a2.cos());
    }

    for y in 0..h {
        let v = y as f64 * inv_h;
        // The v-dependent part of the phases does not change over time: that is
        // what makes the waves travel instead of standing in place.
        let b1 = tau * (-0.45 * v);
        let b2 = tau * (0.90 * v);
        let (sin_b1, cos_b1, sin_b2, cos_b2) = (b1.sin(), b1.cos(), b2.sin(), b2.cos());
        let hue_row = time / CALM_HUE_PERIOD + v * 0.10;
        let row_offset = y * w * 4;
        for (x, &(u, sin_a1, cos_a1, sin_a2, cos_a2)) in columns.iter().enumerate() {
            let sum = 0.55 * (sin_a1 * cos_b1 + cos_a1 * sin_b1)
                + 0.45 * (sin_a2 * cos_b2 + cos_a2 * sin_b2);
            let glow = 0.5 + 0.5 * sum;

            let hue = (hue_row + u * 0.22).rem_euclid(1.0);
            let sat = CALM_MIN_SAT + (CALM_MAX_SAT - CALM_MIN_SAT) * (1.0 - glow);
            let level = brightness * (CALM_MIN_LEVEL + (CALM_MAX_LEVEL - CALM_MIN_LEVEL) * glow);
            let [r, g, b] = hsv_to_rgb(hue, sat, level);
            // XRGB8888: alpha is ignored, set to 0xFF anyway.
            let word = 0xFF00_0000
                | ((r * 255.0) as u32) << 16
                | ((g * 255.0) as u32) << 8
                | (b * 255.0) as u32;
            let offset = row_offset + x * 4;
            pixels[offset..offset + 4].copy_from_slice(&word.to_ne_bytes());
        }
    }
}

/// Identifies which pattern buffer was released by the compositor.
#[derive(Debug, Clone, Copy)]
struct BufferToken {
    key: OutputKey,
    slot: u8,
}

/// Which animated pattern an animated overlay plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Animation {
    /// Fast-changing pixel refresh with per-pixel noise (`ScreenMode::Refresh`).
    Refresh,
    /// Soft pastel waves drifting across the screen (`ScreenMode::Calm`).
    Calm,
}

impl Animation {
    /// Animation for a screensaver mode; `None` for the black screen.
    fn for_mode(mode: ScreenMode) -> Option<Self> {
        match mode {
            ScreenMode::Black => None,
            ScreenMode::Refresh => Some(Self::Refresh),
            ScreenMode::Calm => Some(Self::Calm),
        }
    }
}

/// State of an animated overlay (pixel refresh or calm gradient) of one output.
struct PatternState {
    /// memfd backing the shm pool; also used to write new frames.
    file: File,
    pool: wl_shm_pool::WlShmPool,
    buffers: [wl_buffer::WlBuffer; 2],
    /// A buffer is busy from attach until the compositor sends `wl_buffer.release`.
    busy: [bool; 2],
    /// Buffer currently on screen.
    front: usize,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    started: Instant,
    fade: Duration,
    frame: u64,
    animation: Animation,
}

impl PatternState {
    fn new(
        key: OutputKey,
        shm: &wl_shm::WlShm,
        qh: &QueueHandle<State>,
        output_width: u32,
        output_height: u32,
        fade: Duration,
        animation: Animation,
    ) -> Result<Self, String> {
        let (width, height) = pattern_dimensions(output_width, output_height);
        let stride = width * 4;
        let frame_len = stride * height;
        let pool_len = frame_len * 2;
        let file = memfd_create("cosmic-oled-guard-pattern", MemfdFlags::CLOEXEC)
            .map(File::from)
            .map_err(|err| format!("memfd_create: {err}"))?;
        file.set_len(pool_len as u64)
            .map_err(|err| format!("memfd set_len: {err}"))?;
        let pool = shm.create_pool(file.as_fd(), pool_len as i32, qh, ());
        let create_buffer = |slot: u32| {
            pool.create_buffer(
                (slot * frame_len) as i32,
                width as i32,
                height as i32,
                stride as i32,
                wl_shm::Format::Xrgb8888,
                qh,
                BufferToken {
                    key,
                    slot: slot as u8,
                },
            )
        };
        let buffers = [create_buffer(0), create_buffer(1)];
        Ok(Self {
            file,
            pool,
            buffers,
            busy: [false, false],
            front: 1, // so the first frame goes to slot 0
            width,
            height,
            pixels: vec![0; frame_len as usize],
            started: Instant::now(),
            fade,
            frame: 0,
            animation,
        })
    }

    /// Render and attach the next frame, unless the other buffer is still busy.
    fn tick(&mut self, surface: &wl_surface::WlSurface, now: Instant) {
        let next = 1 - self.front;
        if self.busy[next] {
            return;
        }
        let elapsed = now.saturating_duration_since(self.started).as_secs_f64();
        let brightness = if self.fade.is_zero() {
            1.0
        } else {
            smoothstep(elapsed / self.fade.as_secs_f64())
        };
        match self.animation {
            Animation::Refresh => render_refresh_frame(
                &mut self.pixels,
                self.width,
                self.height,
                elapsed,
                brightness,
                self.frame,
            ),
            Animation::Calm => render_calm_frame(
                &mut self.pixels,
                self.width,
                self.height,
                elapsed,
                brightness,
            ),
        }
        self.frame += 1;
        let frame_len = self.pixels.len() as u64;
        if let Err(err) = self
            .file
            .write_all_at(&self.pixels, next as u64 * frame_len)
        {
            log::warn!("pattern: cannot write shm buffer: {err}");
            return;
        }
        surface.attach(Some(&self.buffers[next]), 0, 0);
        surface.damage_buffer(0, 0, self.width as i32, self.height as i32);
        surface.commit();
        self.busy[next] = true;
        self.front = next;
    }

    /// `wl_buffer.release`: the compositor is done with this slot.
    fn release(&mut self, slot: u8) {
        if let Some(busy) = self.busy.get_mut(slot as usize) {
            *busy = false;
        }
    }
}

impl Drop for PatternState {
    fn drop(&mut self) {
        for buffer in &self.buffers {
            buffer.destroy();
        }
        self.pool.destroy();
    }
}

// ---------------------------------------------------------------------------
// Overlay (one per idle output)
// ---------------------------------------------------------------------------

/// Wayland objects every overlay needs (cheap to clone; proxies are refcounted).
#[derive(Clone)]
struct OverlayResources {
    compositor: wl_compositor::WlCompositor,
    layer_shell: ZwlrLayerShellV1,
    viewporter: WpViewporter,
    single_pixel: WpSinglePixelBufferManagerV1,
    shm: wl_shm::WlShm,
    qh: QueueHandle<State>,
}

/// Fullscreen overlay shown on one idle output.
struct Overlay {
    key: OutputKey,
    surface: wl_surface::WlSurface,
    layer_surface: ZwlrLayerSurfaceV1,
    viewport: WpViewport,
    mode: ScreenMode,
    configured: bool,
    width: u32,
    height: u32,
    fade: Duration,
    fade_start: Instant,
    fade_done: bool,
    /// Set for the animated modes (`Refresh`, `Calm`) once the output size is known.
    pattern: Option<PatternState>,
}

impl Overlay {
    fn new(
        res: &OverlayResources,
        output: &wl_output::WlOutput,
        key: OutputKey,
        mode: ScreenMode,
        fade: Duration,
    ) -> Self {
        let surface = res.compositor.create_surface(&res.qh, ());
        let layer_surface = res.layer_shell.get_layer_surface(
            &surface,
            Some(output),
            zwlr_layer_shell_v1::Layer::Overlay,
            OVERLAY_NAMESPACE.to_string(),
            &res.qh,
            key,
        );
        layer_surface.set_anchor(zwlr_layer_surface_v1::Anchor::all());
        // Cover the whole output including panels/docks.
        layer_surface.set_exclusive_zone(-1);
        // Never take keyboard focus — keyboard input wakes the output via the idle notifier.
        layer_surface
            .set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::None);
        let viewport = res.viewporter.get_viewport(&surface, &res.qh, ());
        surface.commit();

        Self {
            key,
            surface,
            layer_surface,
            viewport,
            mode,
            configured: false,
            width: 0,
            height: 0,
            fade,
            fade_start: Instant::now(),
            fade_done: false,
            pattern: None,
        }
    }

    /// Apply a layer-surface configure event of `width` x `height` logical pixels.
    fn configure(&mut self, res: &OverlayResources, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        if self.configured && self.width == width && self.height == height {
            return;
        }
        let first = !self.configured;
        self.configured = true;
        self.width = width;
        self.height = height;
        // Both modes render a small buffer or a single pixel; the viewporter
        // stretches it over the whole output.
        self.viewport.set_destination(width as i32, height as i32);
        if first {
            self.fade_start = Instant::now();
            self.fade_done = false;
        }
        match Animation::for_mode(self.mode) {
            None => self.advance_black(res),
            Some(animation) => {
                // (Re)create the buffers for the current output size.
                self.pattern = None;
                match PatternState::new(
                    self.key, &res.shm, &res.qh, width, height, self.fade, animation,
                ) {
                    Ok(mut pattern) => {
                        pattern.tick(&self.surface, Instant::now());
                        self.pattern = Some(pattern);
                    }
                    Err(err) => {
                        log::warn!(
                            "animated screensaver unavailable ({err}); showing black instead"
                        );
                        self.mode = ScreenMode::Black;
                        self.advance_black(res);
                    }
                }
            }
        }
    }

    /// Next step of the black fade-in (driven by `wl_surface.frame` callbacks).
    fn advance_black(&mut self, res: &OverlayResources) {
        if self.fade_done {
            return;
        }
        let progress = if self.fade.is_zero() {
            1.0
        } else {
            (self.fade_start.elapsed().as_secs_f64() / self.fade.as_secs_f64()).min(1.0)
        };
        let alpha = (smoothstep(progress) * u32::MAX as f64) as u32;
        // Pure black 1x1 buffer stretched over the whole output: on OLED every
        // pixel is turned off.
        let buffer = res
            .single_pixel
            .create_u32_rgba_buffer(0, 0, 0, alpha, &res.qh, ());
        self.surface.attach(Some(&buffer), 0, 0);
        self.surface.damage(0, 0, i32::MAX, i32::MAX);
        self.surface.frame(&res.qh, self.key);
        self.surface.commit();
        buffer.destroy();
        if progress >= 1.0 {
            self.fade_done = true;
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.viewport.destroy();
        self.layer_surface.destroy();
        self.surface.destroy();
        // `self.pattern` is dropped afterwards, destroying its buffers and pool.
    }
}

// ---------------------------------------------------------------------------
// Daemon state
// ---------------------------------------------------------------------------

struct OutputState {
    key: OutputKey,
    global_name: u32,
    wl_output: wl_output::WlOutput,
    name: Option<String>,
    source: Option<ExtImageCaptureSourceV1>,
    cursor_session: Option<ExtImageCopyCaptureCursorSessionV1>,
    overlay: Option<Overlay>,
    /// `--dry-run` state: a screensaver would be shown, but nothing is mapped.
    dry_run_active: bool,
    last_activity: Instant,
}

struct Toplevel {
    handle: ZcosmicToplevelHandleV1,
    outputs: HashSet<ObjectId>,
    activated: bool,
}

struct State {
    res: OverlayResources,
    registry: wl_registry::WlRegistry,
    pointer: wl_pointer::WlPointer,
    idle_notifier: Option<ExtIdleNotifierV1>,
    /// Kept alive so the input-idle notification stays registered.
    #[allow(dead_code)]
    idle_notification: Option<ExtIdleNotificationV1>,
    capture_source_manager: Option<ExtOutputImageCaptureSourceManagerV1>,
    capture_manager: Option<ExtImageCopyCaptureManagerV1>,
    capture_available: bool,
    toplevel_info: Option<ZcosmicToplevelInfoV1>,
    /// Registry name of `zcosmic_toplevel_info_v1`; re-bound on every hotplug so
    /// that the compositor sends `output_enter` for the freshly bound `wl_output`.
    toplevel_info_global: Option<u32>,
    toplevels: HashMap<ObjectId, Toplevel>,
    outputs: HashMap<OutputKey, OutputState>,
    output_by_wl: HashMap<ObjectId, OutputKey>,
    config: GuardConfig,
    config_handle: cosmic_config::Config,
    cli_timeout: Option<Duration>,
    cli_mode: Option<ScreenMode>,
    cli_fade: Option<Duration>,
    dry_run: bool,
    /// Output the pointer is currently on (from cursor sessions).
    pointer_output: Option<OutputKey>,
    /// Surface that currently has pointer focus (used for clicks on our overlays).
    pointer_focus: Option<wl_surface::WlSurface>,
    last_pointer_motion: Option<Instant>,
    /// Outputs of currently activated toplevels (keyboard focus).
    focused_outputs: HashSet<OutputKey>,
    input_attribution_token: Option<RegistrationToken>,
    /// Token of the running pattern animation timer, if any.
    pattern_timer: Option<RegistrationToken>,
    last_publish: Instant,
    next_output_id: u64,
    loop_handle: LoopHandle<'static, State>,
}

impl State {
    fn effective_timeout(&self, output_name: &str) -> Option<Duration> {
        match self.cli_timeout {
            Some(timeout) if timeout.is_zero() => None,
            Some(timeout) => Some(timeout),
            None => self.config.timeout_for(output_name),
        }
    }

    fn effective_mode(&self) -> ScreenMode {
        self.cli_mode.unwrap_or(self.config.mode)
    }

    fn effective_fade(&self) -> Duration {
        self.cli_fade.unwrap_or_else(|| self.config.fade())
    }

    fn add_output(&mut self, global_name: u32, version: u32) {
        let key = OutputKey(self.next_output_id);
        self.next_output_id += 1;

        // OutputKey is the user data of all per-output Wayland objects
        // (wl_output, layer surface, cursor session, frame callback).
        let wl_output: wl_output::WlOutput =
            self.registry
                .bind(global_name, version.min(4), &self.res.qh, key);

        let (source, cursor_session) = match (&self.capture_source_manager, &self.capture_manager) {
            (Some(source_manager), Some(capture_manager)) => {
                let source = source_manager.create_source(&wl_output, &self.res.qh, ());
                let session = capture_manager.create_pointer_cursor_session(
                    &source,
                    &self.pointer,
                    &self.res.qh,
                    key,
                );
                (Some(source), Some(session))
            }
            _ => (None, None),
        };

        self.output_by_wl.insert(wl_output.id(), key);
        self.outputs.insert(
            key,
            OutputState {
                key,
                global_name,
                wl_output,
                name: None,
                source,
                cursor_session,
                overlay: None,
                dry_run_active: false,
                last_activity: Instant::now(),
            },
        );
        log::debug!("output added: global #{global_name}");
    }

    fn remove_output(&mut self, global_name: u32) {
        let Some(key) = self
            .outputs
            .values()
            .find(|output| output.global_name == global_name)
            .map(|output| output.key)
        else {
            return;
        };
        let Some(output) = self.outputs.remove(&key) else {
            return;
        };

        log::info!(
            "output removed: {}",
            output.name.as_deref().unwrap_or("(unnamed)")
        );

        self.output_by_wl.remove(&output.wl_output.id());
        if self.pointer_output == Some(key) {
            self.pointer_output = None;
        }
        let wl_id = output.wl_output.id();
        for toplevel in self.toplevels.values_mut() {
            toplevel.outputs.remove(&wl_id);
        }
        self.recompute_focused();

        if let Some(session) = output.cursor_session {
            session.destroy();
        }
        if let Some(source) = output.source {
            source.destroy();
        }
        if output.wl_output.version() >= 3 {
            output.wl_output.release();
        }
        // `output.overlay` is dropped here, which destroys its layer surface.
    }

    /// Publish the outputs currently present for the applet (`outputs.json`).
    fn publish_outputs(&mut self) {
        let names: Vec<String> = self
            .outputs
            .values()
            .filter_map(|output| output.name.clone())
            .collect();
        if let Err(err) = config::write_outputs_state(&names) {
            log::warn!("cannot publish outputs: {err}");
        }
        self.last_publish = Instant::now();
    }

    /// Re-bind `zcosmic_toplevel_info_v1` (v1) after a `wl_output` appeared.
    ///
    /// cosmic-comp only sends `output_enter` for outputs the client has already
    /// bound, and only when a toplevel is first announced (or its outputs change).
    /// A freshly bound `wl_output` would never learn which toplevels are on it, so
    /// after plugging a monitor we stop the old instance (the protocol forbids
    /// further requests on it), drop the old handles and bind a fresh v1 instance,
    /// which re-announces every toplevel including its outputs.
    fn rebind_toplevel_info(&mut self) {
        let Some(global_name) = self.toplevel_info_global else {
            return;
        };
        if self.toplevel_info.is_none() {
            // Protocol not available on this compositor; nothing to re-bind.
            return;
        }
        if let Some(old) = self.toplevel_info.take() {
            old.stop();
        }
        for (_, toplevel) in self.toplevels.drain() {
            toplevel.handle.destroy();
        }
        self.focused_outputs.clear();
        let info: ZcosmicToplevelInfoV1 = self.registry.bind(global_name, 1, &self.res.qh, ());
        self.toplevel_info = Some(info);
        log::debug!("zcosmic_toplevel_info_v1 re-bound after hotplug");
    }

    fn recompute_focused(&mut self) {
        let mut focused = HashSet::new();
        for toplevel in self.toplevels.values() {
            if !toplevel.activated {
                continue;
            }
            for wl_id in &toplevel.outputs {
                if let Some(key) = self.output_by_wl.get(wl_id) {
                    focused.insert(*key);
                }
            }
        }
        if self.focused_outputs != focused {
            log::debug!("focused outputs: {focused:?}");
            self.focused_outputs = focused;
        }
    }

    /// Record user activity on an output and dismiss its screensaver, if any.
    fn mark_activity(&mut self, key: OutputKey, reason: &str) {
        let Some(output) = self.outputs.get_mut(&key) else {
            return;
        };
        output.last_activity = Instant::now();
        let was_active =
            output.overlay.take().is_some() | std::mem::take(&mut output.dry_run_active);
        if was_active {
            let name = output
                .name
                .clone()
                .unwrap_or_else(|| format!("output#{}", key.0));
            log::info!("screensaver off: {name} ({reason})");
        }
    }

    fn overlay_key_for_surface(&self, surface: &wl_surface::WlSurface) -> Option<OutputKey> {
        self.outputs
            .values()
            .find(|output| {
                output
                    .overlay
                    .as_ref()
                    .is_some_and(|overlay| overlay.surface == *surface)
            })
            .map(|output| output.key)
    }

    /// Called when ext-idle-notify reports user input (keyboard, pointer, ...).
    fn on_input_resumed(&mut self) {
        // Attribute the input after a short delay: the compositor may update keyboard
        // focus (activated toplevel) as part of the same input event.
        if let Some(token) = self.input_attribution_token.take() {
            self.loop_handle.remove(token);
        }
        let timer = Timer::from_duration(INPUT_ATTRIBUTION_DELAY);
        let token = self
            .loop_handle
            .insert_source(timer, |_, _, state: &mut State| {
                state.input_attribution_token = None;
                state.attribute_pending_input();
                TimeoutAction::Drop
            })
            .ok();
        self.input_attribution_token = token;
    }

    fn attribute_pending_input(&mut self) {
        if !self.capture_available {
            // We cannot tell which output the pointer is on: refresh all outputs.
            let keys: Vec<OutputKey> = self.outputs.keys().copied().collect();
            for key in keys {
                self.mark_activity(key, "input");
            }
            return;
        }

        // Pointer movement is already attributed via cursor session position events.
        let pointer_moved_recently = self
            .last_pointer_motion
            .is_some_and(|at| at.elapsed() < POINTER_MOTION_WINDOW);
        if pointer_moved_recently {
            return;
        }

        // Otherwise this is keyboard input or a click: attribute it to the focused toplevel(s).
        if !self.focused_outputs.is_empty() {
            let keys: Vec<OutputKey> = self.focused_outputs.iter().copied().collect();
            log::debug!("input attributed to focused outputs: {keys:?}");
            for key in keys {
                self.mark_activity(key, "keyboard");
            }
        } else if let Some(key) = self.pointer_output {
            log::debug!("input attributed to pointer output #{}", key.0);
            self.mark_activity(key, "input");
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        if now.saturating_duration_since(self.last_publish) >= PUBLISH_INTERVAL {
            self.publish_outputs();
        }

        let mut to_show: Vec<OutputKey> = Vec::new();
        for output in self.outputs.values() {
            if output.overlay.is_some() || output.dry_run_active {
                continue;
            }
            let Some(name) = output.name.as_deref() else {
                continue;
            };
            let Some(timeout) = self.effective_timeout(name) else {
                continue;
            };
            if now.saturating_duration_since(output.last_activity) >= timeout {
                to_show.push(output.key);
            }
        }

        for key in to_show {
            self.show_screensaver(key);
        }
    }

    fn show_screensaver(&mut self, key: OutputKey) {
        let mode = self.effective_mode();
        let fade = self.effective_fade();
        let State {
            res,
            outputs,
            dry_run,
            ..
        } = self;
        let Some(output) = outputs.get_mut(&key) else {
            return;
        };
        let name = output
            .name
            .clone()
            .unwrap_or_else(|| format!("output#{}", key.0));
        if *dry_run {
            output.dry_run_active = true;
            log::info!("[dry-run] screensaver on: {name} ({mode}, fade {fade:?})");
            return;
        }
        let overlay = Overlay::new(res, &output.wl_output, key, mode, fade);
        output.overlay = Some(overlay);
        log::info!("screensaver on: {name} ({mode})");
    }

    fn has_pattern_overlay(&self) -> bool {
        self.outputs
            .values()
            .any(|output| output.overlay.as_ref().is_some_and(|o| o.pattern.is_some()))
    }

    /// Start the animation timer if it is not running yet. The timer re-schedules
    /// itself only while at least one animated overlay exists, then drops itself so
    /// the process goes fully idle again.
    fn ensure_animation_timer(&mut self) {
        if self.pattern_timer.is_some() {
            return;
        }
        let timer = Timer::from_duration(ANIMATION_INTERVAL);
        match self
            .loop_handle
            .insert_source(timer, |_, _, state: &mut State| {
                state.animate_patterns();
                if state.has_pattern_overlay() {
                    TimeoutAction::ToDuration(ANIMATION_INTERVAL)
                } else {
                    state.pattern_timer = None;
                    TimeoutAction::Drop
                }
            }) {
            Ok(token) => self.pattern_timer = Some(token),
            Err(err) => log::warn!("pattern animation timer: {err}"),
        }
    }

    fn animate_patterns(&mut self) {
        let now = Instant::now();
        let State { outputs, .. } = self;
        for output in outputs.values_mut() {
            if let Some(Overlay {
                surface,
                pattern: Some(pattern),
                ..
            }) = output.overlay.as_mut()
            {
                pattern.tick(surface, now);
            }
        }
    }

    /// Settings changed on disk: drop every overlay and restart all timers.
    fn on_config_changed(&mut self) {
        let now = Instant::now();
        for output in self.outputs.values_mut() {
            output.overlay = None;
            output.dry_run_active = false;
            output.last_activity = now;
        }
        log::info!(
            "settings updated: enabled={} mode={} timeout={}s fade={}s overrides={}",
            self.config.enabled,
            self.effective_mode(),
            self.config.timeout_secs,
            self.config.fade_secs,
            self.config.outputs.len(),
        );
    }
}

// ---------------------------------------------------------------------------
// Wayland dispatch
// ---------------------------------------------------------------------------

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        _registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => {
                if interface == wl_output::WlOutput::interface().name {
                    state.add_output(name, version);
                    state.publish_outputs();
                    // The freshly bound wl_output must be visible to the toplevel
                    // info bind that follows (see `rebind_toplevel_info`).
                    state.rebind_toplevel_info();
                }
            }
            wl_registry::Event::GlobalRemove { name } => {
                state.remove_output(name);
                state.publish_outputs();
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, OutputKey> for State {
    fn event(
        state: &mut Self,
        output: &wl_output::WlOutput,
        event: wl_output::Event,
        data: &OutputKey,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let key = *data;
        match event {
            wl_output::Event::Name { name } => {
                let updated = match state.outputs.get_mut(&key) {
                    Some(out) if out.wl_output.id() == output.id() => {
                        out.name = Some(name.clone());
                        true
                    }
                    _ => false,
                };
                if updated {
                    match state.effective_timeout(&name) {
                        Some(timeout) => {
                            log::info!(
                                "output {name}: screensaver after {timeout:?} without activity"
                            )
                        }
                        None => log::info!("output {name}: screensaver disabled"),
                    }
                    state.publish_outputs();
                }
            }
            wl_output::Event::Done => {
                let fallback_name = match state.outputs.get(&key) {
                    Some(out) if out.wl_output.id() == output.id() && out.name.is_none() => {
                        // wl_output < 4 has no `name` event; keep the output usable.
                        Some(format!("output-{}", out.global_name))
                    }
                    _ => None,
                };
                if let Some(name) = fallback_name {
                    if let Some(out) = state.outputs.get_mut(&key) {
                        out.name = Some(name.clone());
                    }
                    match state.effective_timeout(&name) {
                        Some(timeout) => {
                            log::info!(
                                "output {name} (no wl_output v4 name): screensaver after {timeout:?}"
                            )
                        }
                        None => log::info!("output {name}: screensaver disabled"),
                    }
                    state.publish_outputs();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        pointer: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial, surface, ..
            } => {
                // Hide the cursor on our screensaver surfaces.
                if state.overlay_key_for_surface(&surface).is_some() {
                    pointer.set_cursor(serial, None, 0, 0);
                }
                state.pointer_focus = Some(surface);
            }
            wl_pointer::Event::Leave { .. } => {
                state.pointer_focus = None;
            }
            wl_pointer::Event::Button { .. } => {
                // A click on a screensaver surface wakes that output. Clicks on regular
                // windows are attributed by the idle-notify path (focused output).
                let clicked_overlay = state
                    .pointer_focus
                    .clone()
                    .and_then(|surface| state.overlay_key_for_surface(&surface));
                if let Some(key) = clicked_overlay {
                    state.mark_activity(key, "click");
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, OutputKey> for State {
    fn event(
        state: &mut Self,
        _layer_surface: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        data: &OutputKey,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let key = *data;
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                let needs_timer = {
                    let State { outputs, res, .. } = state;
                    match outputs
                        .get_mut(&key)
                        .and_then(|output| output.overlay.as_mut())
                    {
                        Some(overlay) => {
                            // Ack via the stored proxy (the event gives us only the serial).
                            overlay.layer_surface.ack_configure(serial);
                            overlay.configure(res, width, height);
                            overlay.pattern.is_some()
                        }
                        None => false,
                    }
                };
                if needs_timer {
                    state.ensure_animation_timer();
                }
            }
            zwlr_layer_surface_v1::Event::Closed => {
                if let Some(output) = state.outputs.get_mut(&key) {
                    output.overlay = None;
                    // Do not immediately re-create it; wait one full timeout.
                    output.last_activity = Instant::now();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, OutputKey> for State {
    fn event(
        state: &mut Self,
        _callback: &wl_callback::WlCallback,
        event: wl_callback::Event,
        data: &OutputKey,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            let key = *data;
            let State { outputs, res, .. } = state;
            if let Some(overlay) = outputs
                .get_mut(&key)
                .and_then(|output| output.overlay.as_mut())
            {
                overlay.advance_black(res);
            }
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, BufferToken> for State {
    fn event(
        state: &mut Self,
        _buffer: &wl_buffer::WlBuffer,
        event: wl_buffer::Event,
        data: &BufferToken,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event
            && let Some(pattern) = state
                .outputs
                .get_mut(&data.key)
                .and_then(|output| output.overlay.as_mut())
                .and_then(|overlay| overlay.pattern.as_mut())
        {
            pattern.release(data.slot);
        }
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for State {
    fn event(
        state: &mut Self,
        _notification: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Resumed => state.on_input_resumed(),
            ext_idle_notification_v1::Event::Idled => {}
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureCursorSessionV1, OutputKey> for State {
    fn event(
        state: &mut Self,
        _session: &ExtImageCopyCaptureCursorSessionV1,
        event: ext_image_copy_capture_cursor_session_v1::Event,
        data: &OutputKey,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let key = *data;
        match event {
            ext_image_copy_capture_cursor_session_v1::Event::Enter => {
                log::debug!("cursor entered output #{}", key.0);
                state.pointer_output = Some(key);
                state.last_pointer_motion = Some(Instant::now());
                state.mark_activity(key, "cursor");
            }
            ext_image_copy_capture_cursor_session_v1::Event::Leave => {
                log::debug!("cursor left output #{}", key.0);
                if state.pointer_output == Some(key) {
                    state.pointer_output = None;
                }
            }
            ext_image_copy_capture_cursor_session_v1::Event::Position { x, y } => {
                log::trace!("cursor on output #{}: ({x}, {y})", key.0);
                state.pointer_output = Some(key);
                state.last_pointer_motion = Some(Instant::now());
                state.mark_activity(key, "cursor");
            }
            ext_image_copy_capture_cursor_session_v1::Event::Hotspot { .. } => {}
            _ => {}
        }
    }
}

impl Dispatch<ZcosmicToplevelInfoV1, ()> for State {
    fn event(
        state: &mut Self,
        _info: &ZcosmicToplevelInfoV1,
        event: zcosmic_toplevel_info_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let zcosmic_toplevel_info_v1::Event::Toplevel { toplevel } = event {
            let id = toplevel.id();
            log::debug!("toplevel appeared: {id:?}");
            state.toplevels.insert(
                id,
                Toplevel {
                    handle: toplevel,
                    outputs: HashSet::new(),
                    activated: false,
                },
            );
            state.recompute_focused();
        }
    }

    event_created_child!(State, ZcosmicToplevelInfoV1, [
        zcosmic_toplevel_info_v1::EVT_TOPLEVEL_OPCODE => (ZcosmicToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZcosmicToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ZcosmicToplevelHandleV1,
        event: zcosmic_toplevel_handle_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let id = handle.id();
        match event {
            zcosmic_toplevel_handle_v1::Event::Closed => {
                state.toplevels.remove(&id);
                state.recompute_focused();
            }
            zcosmic_toplevel_handle_v1::Event::OutputEnter { output } => {
                log::debug!("toplevel entered output {}", output.id().protocol_id());
                if let Some(toplevel) = state.toplevels.get_mut(&id) {
                    toplevel.outputs.insert(output.id());
                }
                state.recompute_focused();
            }
            zcosmic_toplevel_handle_v1::Event::OutputLeave { output } => {
                log::debug!("toplevel left output {}", output.id().protocol_id());
                if let Some(toplevel) = state.toplevels.get_mut(&id) {
                    toplevel.outputs.remove(&output.id());
                }
                state.recompute_focused();
            }
            zcosmic_toplevel_handle_v1::Event::State { state: states } => {
                // The state array is a list of native-endian u32 values.
                let activated = states.as_chunks::<4>().0.iter().any(|[a, b, c, d]| {
                    u32::from_ne_bytes([*a, *b, *c, *d]) == TOPLEVEL_STATE_ACTIVATED
                });
                let mut changed = false;
                if let Some(toplevel) = state.toplevels.get_mut(&id)
                    && toplevel.activated != activated
                {
                    log::debug!("toplevel activated={activated}");
                    toplevel.activated = activated;
                    changed = true;
                }
                if changed {
                    state.recompute_focused();
                }
            }
            _ => {}
        }
    }
}

// Interfaces whose events we do not need.
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
delegate_noop!(State: ExtIdleNotifierV1);
delegate_noop!(State: ZwlrLayerShellV1);
delegate_noop!(State: WpViewporter);
delegate_noop!(State: ignore WpViewport);
delegate_noop!(State: WpSinglePixelBufferManagerV1);
delegate_noop!(State: ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: ExtImageCopyCaptureManagerV1);
delegate_noop!(State: ignore ExtImageCaptureSourceV1);

// ---------------------------------------------------------------------------
// Panel integration: put the applet into the top panel on first run
// ---------------------------------------------------------------------------

/// cosmic-panel's cosmic-config ids: `com.system76.CosmicPanel` holds the list
/// of panel names (`entries`), each panel lives in
/// `com.system76.CosmicPanel.<name>` (same schema as cosmic-panel's
/// `CosmicPanelConfig::cosmic_config`).
const PANEL_CONFIG_ID: &str = "com.system76.CosmicPanel";
const PANEL_CONFIG_VERSION: u64 = 1;

/// `plugins_wings` as stored by cosmic-panel: `(left/top wing, right/bottom wing)`.
type PanelWings = (Vec<String>, Vec<String>);

/// Edge a panel is anchored to (only `Top` matters here).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
enum PanelAnchor {
    Left,
    Right,
    #[default]
    Top,
    Bottom,
}

/// One configured COSMIC panel as read from cosmic-config.
struct PanelEntry {
    name: String,
    handle: cosmic_config::Config,
    anchor: PanelAnchor,
    wings: Option<PanelWings>,
    center: Option<Vec<String>>,
}

impl PanelEntry {
    fn in_left_or_center(&self) -> bool {
        self.wings
            .as_ref()
            .is_some_and(|(left, _)| left.iter().any(|plugin| plugin == config::APP_ID))
            || self
                .center
                .as_ref()
                .is_some_and(|center| center.iter().any(|plugin| plugin == config::APP_ID))
    }

    fn in_right(&self) -> bool {
        self.wings
            .as_ref()
            .is_some_and(|(_, right)| right.iter().any(|plugin| plugin == config::APP_ID))
    }

    fn contains_applet(&self) -> bool {
        self.in_left_or_center() || self.in_right()
    }
}

/// Wings with the applet at the leftmost position of the right wing, or `None`
/// when the layout should be left alone: the applet is already first there, or
/// the user placed it in the left wing / center.
fn place_in_right_wing(wings: Option<PanelWings>, center: Option<&[String]>) -> Option<PanelWings> {
    let (left, mut right) = wings.unwrap_or_default();
    if left.iter().any(|plugin| plugin == config::APP_ID)
        || center.is_some_and(|plugins| plugins.iter().any(|plugin| plugin == config::APP_ID))
    {
        return None;
    }
    let occurrences = right
        .iter()
        .filter(|plugin| *plugin == config::APP_ID)
        .count();
    if right.first().map(String::as_str) == Some(config::APP_ID) && occurrences == 1 {
        return None;
    }
    right.retain(|plugin| plugin != config::APP_ID);
    right.insert(0, config::APP_ID.to_string());
    Some((left, right))
}

fn panel_names() -> Result<Vec<String>, String> {
    let handle = cosmic_config::Config::new(PANEL_CONFIG_ID, PANEL_CONFIG_VERSION)
        .map_err(|err| format!("{PANEL_CONFIG_ID}: {err}"))?;
    handle
        .get::<Vec<String>>("entries")
        .map_err(|err| format!("{PANEL_CONFIG_ID} entries: {err}"))
}

/// Read a panel-config key, falling back to the default when the key is not
/// set yet (cosmic-config itself falls back to `/usr/share/cosmic` defaults).
fn panel_key<T: Default + serde::de::DeserializeOwned>(
    handle: &cosmic_config::Config,
    panel: &str,
    key: &str,
) -> T {
    match handle.get::<T>(key) {
        Ok(value) => value,
        Err(cosmic_config::Error::NotFound) => T::default(),
        Err(err) => {
            log::warn!("panel {panel:?}: cannot read {key}: {err}");
            T::default()
        }
    }
}

fn panel_entry(name: &str) -> Result<PanelEntry, String> {
    let id = format!("{PANEL_CONFIG_ID}.{name}");
    let handle = cosmic_config::Config::new(&id, PANEL_CONFIG_VERSION)
        .map_err(|err| format!("{id}: {err}"))?;
    let anchor = panel_key::<PanelAnchor>(&handle, name, "anchor");
    let wings = panel_key::<Option<PanelWings>>(&handle, name, "plugins_wings");
    let center = panel_key::<Option<Vec<String>>>(&handle, name, "plugins_center");
    Ok(PanelEntry {
        name: name.to_string(),
        handle,
        anchor,
        wings,
        center,
    })
}

fn mark_panel_integrated(app_handle: &cosmic_config::Config) {
    if let Err(err) = app_handle.set("panel_applet_added", true) {
        log::warn!("panel: cannot save the integration flag: {err}");
    }
}

/// First-run integration: put the applet at the leftmost position of the right
/// wing of the top panel, so that after installing the package a user finds the
/// applet in the panel without configuring anything.
///
/// Runs once per user: the outcome is recorded in
/// `GuardConfig::panel_applet_added`, so removing the applet from the panel
/// later is respected and it is not added back on the next login.
fn integrate_into_panel(app_handle: &cosmic_config::Config) {
    match app_handle.get_local::<bool>("panel_applet_added") {
        Ok(true) => return,
        Ok(false) | Err(cosmic_config::Error::NotFound) => {}
        Err(err) => {
            log::warn!("panel: cannot read the integration flag: {err}");
            return;
        }
    }

    let names = match panel_names() {
        Ok(names) => names,
        Err(err) => {
            log::debug!("panel: {err}; skipping applet placement");
            return;
        }
    };
    if names.is_empty() {
        log::debug!("panel: no COSMIC panels configured; skipping applet placement");
        return;
    }

    let mut panels = Vec::new();
    for name in &names {
        match panel_entry(name) {
            Ok(panel) => panels.push(panel),
            Err(err) => log::warn!("panel: {err}"),
        }
    }
    if panels.is_empty() {
        return;
    }

    // Top panels are the target. Without one (custom layout), use the primary
    // panel named "Panel".
    let mut targets: Vec<usize> = panels
        .iter()
        .enumerate()
        .filter(|(_, panel)| panel.anchor == PanelAnchor::Top)
        .map(|(index, _)| index)
        .collect();
    if targets.is_empty() {
        targets = panels
            .iter()
            .enumerate()
            .filter(|(_, panel)| panel.name == "Panel")
            .map(|(index, _)| index)
            .collect();
    }
    if targets.is_empty() {
        log::warn!("panel: no top panel found to add the OLED Guard applet to");
        return;
    }

    // The applet is already somewhere we should not touch (a dock/side panel,
    // or the left wing / center of a target panel): keep the user's layout.
    for (index, panel) in panels.iter().enumerate() {
        let in_target = targets.contains(&index);
        if (!in_target && panel.contains_applet()) || (in_target && panel.in_left_or_center()) {
            log::debug!(
                "panel: applet already placed in panel {:?}; leaving the layout as is",
                panel.name
            );
            mark_panel_integrated(app_handle);
            return;
        }
    }

    let mut placed = false;
    for &index in &targets {
        let panel = &mut panels[index];
        let Some(wings) = place_in_right_wing(panel.wings.take(), panel.center.as_deref()) else {
            // Already the first item of the right wing.
            placed = true;
            continue;
        };
        match panel.handle.set("plugins_wings", Some(wings)) {
            Ok(()) => {
                log::info!(
                    "panel: added the OLED Guard applet to the right wing of panel {:?}",
                    panel.name
                );
                placed = true;
            }
            Err(err) => log::warn!(
                "panel: cannot write plugins_wings of panel {:?}: {err}",
                panel.name
            ),
        }
    }
    if placed {
        mark_panel_integrated(app_handle);
    }
}

// ---------------------------------------------------------------------------
// Startup
// ---------------------------------------------------------------------------

fn main() {
    let cli = match parse_args() {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("error: {err}\n\n{USAGE}");
            std::process::exit(2);
        }
    };

    let default_filter = if cli.verbose { "debug" } else { "info" };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(default_filter))
        .init();

    if let Err(err) = run(cli) {
        log::error!("{err}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<(), String> {
    let config_handle = config::config_handle().map_err(|err| {
        format!(
            "cannot open cosmic-config ({APP_ID}): {err}",
            APP_ID = config::APP_ID
        )
    })?;
    // First run after install: put the applet into the top panel before the
    // settings are read (the flag is stored in the same config).
    integrate_into_panel(&config_handle);
    let config = config::load(&config_handle);
    log::info!(
        "settings: enabled={} mode={} timeout={}s fade={}s overrides={}",
        config.enabled,
        config.mode,
        config.timeout_secs,
        config.fade_secs,
        config.outputs.len(),
    );

    let connection =
        Connection::connect_to_env().map_err(|err| format!("cannot connect to Wayland: {err}"))?;
    let (globals, mut event_queue) =
        registry_queue_init::<State>(&connection).map_err(|err| format!("wl_registry: {err}"))?;
    let qh = event_queue.handle();

    let compositor = globals
        .bind::<wl_compositor::WlCompositor, _, _>(&qh, 4..=6, ())
        .map_err(|err| format!("wl_compositor unavailable: {err}"))?;
    let layer_shell = globals
        .bind::<ZwlrLayerShellV1, _, _>(&qh, 1..=4, ())
        .map_err(|err| format!("zwlr_layer_shell_v1 unavailable: {err}"))?;
    let viewporter = globals
        .bind::<WpViewporter, _, _>(&qh, 1..=1, ())
        .map_err(|err| format!("wp_viewporter unavailable: {err}"))?;
    let single_pixel = globals
        .bind::<WpSinglePixelBufferManagerV1, _, _>(&qh, 1..=1, ())
        .map_err(|err| format!("wp_single_pixel_buffer_manager_v1 unavailable: {err}"))?;
    let shm = globals
        .bind::<wl_shm::WlShm, _, _>(&qh, 1..=1, ())
        .map_err(|err| format!("wl_shm unavailable: {err}"))?;
    let seat = globals
        .bind::<wl_seat::WlSeat, _, _>(&qh, 1..=1, ())
        .map_err(|err| format!("wl_seat unavailable: {err}"))?;
    let pointer = seat.get_pointer(&qh, ());

    // Global input activity. Version 2 has get_input_idle_notification(), which
    // ignores idle inhibitors (video players etc.) — right for burn-in protection.
    let (idle_notifier, idle_notification) =
        match globals.bind::<ExtIdleNotifierV1, _, _>(&qh, 1..=2, ()) {
            Ok(notifier) => {
                let notification = if notifier.version() >= 2 {
                    notifier.get_input_idle_notification(0, &seat, &qh, ())
                } else {
                    notifier.get_idle_notification(0, &seat, &qh, ())
                };
                (Some(notifier), Some(notification))
            }
            Err(err) => {
                log::warn!(
                    "ext_idle_notifier_v1 unavailable ({err}); keyboard activity is not tracked"
                );
                (None, None)
            }
        };

    // Per-output cursor tracking through ext-image-copy-capture cursor sessions.
    let capture_source_manager = globals
        .bind::<ExtOutputImageCaptureSourceManagerV1, _, _>(&qh, 1..=1, ())
        .ok();
    let capture_manager = globals
        .bind::<ExtImageCopyCaptureManagerV1, _, _>(&qh, 1..=1, ())
        .ok();
    let capture_available = capture_source_manager.is_some() && capture_manager.is_some();

    let mut event_loop: EventLoop<State> =
        EventLoop::try_new().map_err(|err| format!("calloop: {err}"))?;

    let output_globals: Vec<(u32, u32)> = globals.contents().with_list(|list| {
        list.iter()
            .filter(|global| global.interface == wl_output::WlOutput::interface().name)
            .map(|global| (global.name, global.version))
            .collect()
    });
    let toplevel_info_global: Option<u32> = globals.contents().with_list(|list| {
        list.iter()
            .find(|global| global.interface == ZcosmicToplevelInfoV1::interface().name)
            .map(|global| global.name)
    });

    let mut state = State {
        res: OverlayResources {
            compositor,
            layer_shell,
            viewporter,
            single_pixel,
            shm,
            qh: qh.clone(),
        },
        registry: globals.registry().clone(),
        pointer,
        idle_notifier,
        idle_notification,
        capture_source_manager,
        capture_manager,
        capture_available,
        // Bound below, after the wl_output objects exist (see comment there).
        toplevel_info: None,
        toplevel_info_global,
        toplevels: HashMap::new(),
        outputs: HashMap::new(),
        output_by_wl: HashMap::new(),
        config,
        config_handle,
        cli_timeout: cli.timeout,
        cli_mode: cli.mode,
        cli_fade: cli.fade,
        dry_run: cli.dry_run,
        pointer_output: None,
        pointer_focus: None,
        last_pointer_motion: None,
        focused_outputs: HashSet::new(),
        input_attribution_token: None,
        pattern_timer: None,
        last_publish: Instant::now(),
        next_output_id: 0,
        loop_handle: event_loop.handle(),
    };

    for (name, version) in output_globals {
        state.add_output(name, version);
    }

    // First roundtrip: the compositor processes our wl_output binds and cursor
    // session requests, so wl_output names and cursor positions arrive.
    event_queue
        .roundtrip(&mut state)
        .map_err(|err| format!("initial Wayland roundtrip: {err}"))?;

    // Keyboard focus tracking. Bind only now: cosmic-comp only sends
    // zcosmic_toplevel_handle_v1.output_enter for wl_outputs the client has already
    // bound, and the initial toplevel events are sent right when the global is bound.
    // We bind version 1 of the protocol: in v1 the compositor sends a `toplevel`
    // event for every window (including existing ones), so no
    // ext_foreign_toplevel_list plumbing is needed.
    if let Some(global_name) = state.toplevel_info_global {
        let info: ZcosmicToplevelInfoV1 = state.registry.bind(global_name, 1, &state.res.qh, ());
        state.toplevel_info = Some(info);
        event_queue
            .roundtrip(&mut state)
            .map_err(|err| format!("toplevel info roundtrip: {err}"))?;
    } else {
        log::warn!(
            "zcosmic_toplevel_info_v1 unavailable; keyboard input is attributed to the output under the cursor"
        );
    }

    state.publish_outputs();
    log::info!(
        "ready: {} output(s); cursor tracking: {}; keyboard focus: {}; global input: {}",
        state.outputs.len(),
        if state.capture_available {
            "ext-image-copy-capture cursor sessions"
        } else {
            "unavailable (input refreshes all outputs)"
        },
        if state.toplevel_info.is_some() {
            "zcosmic_toplevel_info_v1"
        } else {
            "unavailable"
        },
        match &state.idle_notifier {
            Some(notifier) => format!("ext-idle-notify v{}", notifier.version()),
            None => "unavailable".to_string(),
        },
    );
    if state.dry_run {
        log::info!("dry-run mode: overlays are logged but not mapped");
    }

    WaylandSource::new(connection, event_queue)
        .insert(event_loop.handle())
        .map_err(|err| format!("Wayland source: {err}"))?;

    // Settings changed by the applet (or any tool writing cosmic-config).
    match cosmic_config::calloop::ConfigWatchSource::new(&state.config_handle) {
        Ok(source) => {
            event_loop
                .handle()
                .insert_source(source, |(new_config, keys), _, state: &mut State| {
                    let (errors, changed) = state.config.update_keys(&new_config, &keys);
                    for err in errors {
                        if err.is_err() {
                            log::warn!("cannot reload setting: {err}");
                        }
                    }
                    log::debug!("settings changed: {changed:?}");
                    if !changed.is_empty() {
                        state.on_config_changed();
                    }
                })
                .map_err(|err| format!("config watch: {err}"))?;
        }
        Err(err) => log::warn!(
            "settings file watch unavailable ({err}); settings are loaded only at startup"
        ),
    }

    let ticker = Timer::from_duration(TICK_INTERVAL);
    event_loop
        .handle()
        .insert_source(ticker, |_, _, state: &mut State| {
            state.tick();
            TimeoutAction::ToDuration(TICK_INTERVAL)
        })
        .map_err(|err| format!("timer: {err}"))?;

    event_loop
        .run(None, &mut state, |_| {})
        .map_err(|err| format!("event loop: {err}"))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_applet_goes_to_the_leftmost_slot_of_the_right_wing() {
        let applet = config::APP_ID;
        let strings = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        // Default wings: the applet is inserted before the existing right wing.
        let wings = Some((
            strings(&["com.system76.CosmicAppletWorkspaces"]),
            strings(&[
                "com.system76.CosmicAppletInputSources",
                "com.system76.CosmicAppletAudio",
            ]),
        ));
        let (left, right) = place_in_right_wing(wings, None).unwrap();
        assert_eq!(left, strings(&["com.system76.CosmicAppletWorkspaces"]));
        assert_eq!(
            right,
            strings(&[
                applet,
                "com.system76.CosmicAppletInputSources",
                "com.system76.CosmicAppletAudio"
            ])
        );

        // No wings at all.
        let (left, right) = place_in_right_wing(None, None).unwrap();
        assert!(left.is_empty());
        assert_eq!(right, strings(&[applet]));

        // Already the first item of the right wing: nothing to write.
        let wings = Some((vec![], strings(&[applet, "com.system76.CosmicAppletAudio"])));
        assert_eq!(place_in_right_wing(wings, None), None);

        // Present further right: moved to the front instead of duplicated.
        let wings = Some((
            vec![],
            strings(&["com.system76.CosmicAppletTiling", applet]),
        ));
        let (_, right) = place_in_right_wing(wings, None).unwrap();
        assert_eq!(right, strings(&[applet, "com.system76.CosmicAppletTiling"]));

        // Placed by the user in the left wing or center: layout is left alone.
        let wings = Some((
            strings(&[applet]),
            strings(&["com.system76.CosmicAppletAudio"]),
        ));
        assert_eq!(place_in_right_wing(wings, None), None);
        let wings = Some((vec![], strings(&["com.system76.CosmicAppletAudio"])));
        let center = strings(&[applet]);
        assert_eq!(place_in_right_wing(wings, Some(&center)), None);
    }

    #[test]
    fn calm_pattern_is_soft_and_keeps_changing() {
        let (width, height) = (64u32, 36u32);
        let len = (width * height * 4) as usize;
        let per_frame = 1.0 / 30.0;
        let mut first = vec![0u8; len];
        let mut second = vec![0u8; len];
        render_calm_frame(&mut first, width, height, 0.0, 1.0);
        render_calm_frame(&mut second, width, height, per_frame, 1.0);
        assert_ne!(first, second);

        let (first_px, _) = first.as_chunks::<4>();
        let (second_px, _) = second.as_chunks::<4>();
        // Opaque, never fully black and never brighter than the calm ceiling.
        assert!(first_px.iter().all(|px| px[3] == 0xFF));
        assert!(first_px.iter().all(|px| px[..3].iter().any(|&c| c > 0)));
        let ceiling = (CALM_MAX_LEVEL * 255.0) as u8 + 1;
        assert!(
            first_px
                .iter()
                .all(|px| px[..3].iter().all(|&c| c <= ceiling))
        );

        // Soft: no channel changes by more than a couple of 8-bit steps per frame.
        let max_step = first_px
            .iter()
            .zip(second_px)
            .flat_map(|(a, b)| (0..3).map(move |i| a[i].abs_diff(b[i])))
            .max()
            .unwrap_or(0);
        assert!(max_step <= 2, "calm frame step {max_step} is too harsh");

        // Over 30 seconds the picture changes noticeably (every pixel is refreshed).
        let mut later = vec![0u8; len];
        render_calm_frame(&mut later, width, height, 30.0, 1.0);
        let (later_px, _) = later.as_chunks::<4>();
        let total_diff: u32 = first_px
            .iter()
            .zip(later_px)
            .map(|(a, b)| {
                a[..3]
                    .iter()
                    .zip(&b[..3])
                    .map(|(x, y)| x.abs_diff(*y) as u32)
                    .sum::<u32>()
            })
            .sum();
        let mean_diff = total_diff / first_px.len() as u32;
        assert!(mean_diff > 10, "calm pattern barely moves: {mean_diff}");

        // Zero brightness (start of the fade-in) is completely black.
        let mut black = vec![0xFFu8; len];
        render_calm_frame(&mut black, width, height, 0.0, 0.0);
        let (black_px, _) = black.as_chunks::<4>();
        assert!(black_px.iter().all(|px| px[..3] == [0, 0, 0]));
    }

    #[test]
    fn calm_pattern_travels_and_has_no_fixed_spots() {
        let (width, height) = (16u32, 9u32);
        let len = (width * height * 4) as usize;
        let mut frame = vec![0u8; len];

        // Common period of the two waves: lcm(16 s, 20 s) = 80 s. Sample it evenly
        // and accumulate each pixel's brightness (max RGB channel = HSV value).
        let samples = 80u32;
        let mut sums = vec![0u32; (width * height) as usize];
        for step in 0..samples {
            let time = step as f64 * (80.0 / samples as f64);
            render_calm_frame(&mut frame, width, height, time, 1.0);
            for (index, px) in frame.as_chunks::<4>().0.iter().enumerate() {
                sums[index] += px[..3].iter().copied().max().unwrap_or(0) as u32;
            }
        }
        // Time-averaged brightness is the same everywhere (mean brightness
        // 12 % + 40 % * 0.5 = 32 %, i.e. ~82/255 per sample): no permanently
        // bright or dark area that could wear the panel unevenly.
        let min_avg = *sums.iter().min().unwrap();
        let max_avg = *sums.iter().max().unwrap();
        assert!(
            max_avg - min_avg <= samples,
            "fixed bright/dark spots: {min_avg}..{max_avg}"
        );
        let mean = sums.iter().sum::<u32>() as f64 / sums.len() as f64 / samples as f64;
        assert!(
            (mean - 82.0).abs() <= 2.0,
            "unexpected mean brightness {mean}"
        );

        // Visibly moving within a few seconds (not a static screensaver).
        let mut now = vec![0u8; len];
        let mut later = vec![0u8; len];
        render_calm_frame(&mut now, width, height, 0.0, 1.0);
        render_calm_frame(&mut later, width, height, 4.0, 1.0);
        let max_diff = now
            .as_chunks::<4>()
            .0
            .iter()
            .zip(later.as_chunks::<4>().0.iter())
            .flat_map(|(a, b)| (0..3).map(move |i| a[i].abs_diff(b[i])))
            .max()
            .unwrap_or(0);
        assert!(
            max_diff >= 20,
            "calm pattern barely moves: {max_diff}/255 in 4 s"
        );
    }

    #[test]
    fn hsv_primaries() {
        assert_eq!(hsv_to_rgb(0.0, 1.0, 1.0), [1.0, 0.0, 0.0]);
        assert_eq!(hsv_to_rgb(1.0 / 3.0, 1.0, 1.0), [0.0, 1.0, 0.0]);
        assert_eq!(hsv_to_rgb(2.0 / 3.0, 1.0, 1.0), [0.0, 0.0, 1.0]);
        assert_eq!(hsv_to_rgb(0.25, 0.0, 0.5), [0.5, 0.5, 0.5]);
    }

    #[test]
    fn pattern_dimensions_follow_aspect() {
        assert_eq!(pattern_dimensions(2560, 1600), (288, 180));
        assert_eq!(pattern_dimensions(1920, 1080), (320, 180));
        assert_eq!(pattern_dimensions(100, 1000), (PATTERN_MIN_WIDTH, 180));
    }

    #[test]
    fn refresh_pattern_fills_and_animates() {
        let (width, height) = (64u32, 36u32);
        let len = (width * height * 4) as usize;
        let mut first = vec![0u8; len];
        let mut second = vec![0u8; len];
        render_refresh_frame(&mut first, width, height, 0.0, 1.0, 0);
        render_refresh_frame(&mut second, width, height, 0.1, 1.0, 1);
        // Every frame differs from the previous one.
        assert_ne!(first, second);
        // Opaque XRGB8888 pixels and not all black.
        let (first_pixels, _) = first.as_chunks::<4>();
        assert!(first_pixels.iter().all(|px| px[3] == 0xFF));
        assert!(first_pixels.iter().any(|px| px[..3] != [0, 0, 0]));
        // A zero-brightness frame (start of the fade-in) is completely black.
        let mut black = vec![0xFFu8; len];
        render_refresh_frame(&mut black, width, height, 0.0, 0.0, 0);
        let (black_pixels, _) = black.as_chunks::<4>();
        assert!(black_pixels.iter().all(|px| px[..3] == [0, 0, 0]));
    }
}
