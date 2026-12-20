// SPDX-License-Identifier: MIT
//! Configuration shared by the daemon and the panel applet.
//!
//! Settings live in cosmic-config: one RON file per field under
//! `~/.config/cosmic/io.github.cosmic_oled_guard/v1/`. The applet writes them,
//! the daemon watches the directory and applies changes live.

use std::collections::HashMap;
use std::env;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use cosmic_config::CosmicConfigEntry;
use cosmic_config::cosmic_config_derive::CosmicConfigEntry;
use serde::{Deserialize, Serialize};

/// App id (RDNN): the cosmic-config namespace and the applet's desktop-entry stem.
pub const APP_ID: &str = "io.github.cosmic_oled_guard";
/// cosmic-config schema version (directory `~/.config/cosmic/<APP_ID>/v1/`).
pub const CONFIG_VERSION: u64 = 1;

/// Default idle timeout: 5 minutes.
pub const DEFAULT_TIMEOUT_SECS: u32 = 300;
/// Default fade-in duration: 2 seconds.
pub const DEFAULT_FADE_SECS: u32 = 2;

/// Idle-timeout presets (seconds) offered in the applet.
pub const TIMEOUT_CHOICES: &[u32] = &[60, 180, 300, 600, 900, 1800, 3600];
/// Fade-in presets (seconds) offered in the applet; `0` means no fade.
pub const FADE_CHOICES: &[u32] = &[0, 1, 2, 5];

/// How long the daemon's outputs file stays "live" for the applet. The daemon
/// re-publishes it every few seconds while it runs.
pub const OUTPUTS_LIVE_SECS: u64 = 45;

/// Parse a human-friendly duration: plain seconds (`"300"`, `"90.5"`) or a
/// concatenation of `<number><unit>` with units `ms`, `s`, `m`, `h`, `d`
/// (`"1h30m"`, `"90s"`, `"500ms"`).
pub fn parse_duration(input: &str) -> Result<Duration, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("empty duration".to_string());
    }
    if let Ok(secs) = s.parse::<f64>() {
        if !secs.is_finite() || secs < 0.0 {
            return Err(format!("invalid duration {s:?}"));
        }
        return Ok(Duration::from_secs_f64(secs));
    }

    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut total = Duration::ZERO;
    let mut parsed_any = false;

    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let start = i;
        while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
            i += 1;
        }
        if start == i {
            return Err(format!(
                "expected a number at position {} in {s:?}",
                start + 1
            ));
        }
        let num_str: String = chars[start..i].iter().collect();
        let value: f64 = num_str
            .parse()
            .map_err(|_| format!("invalid number {num_str:?} in {s:?}"))?;

        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            return Err(format!(
                "missing unit after {num_str:?} in {s:?} (use ms, s, m, h, d)"
            ));
        }

        let is_ms = i + 1 < chars.len()
            && matches!(chars[i], 'm' | 'M')
            && matches!(chars[i + 1], 's' | 'S');
        if is_ms {
            total += Duration::from_secs_f64(value / 1000.0);
            i += 2;
        } else {
            let factor = match chars[i] {
                's' | 'S' => 1.0,
                'm' | 'M' => 60.0,
                'h' | 'H' => 3600.0,
                'd' | 'D' => 86400.0,
                other => {
                    return Err(format!(
                        "unknown unit {other:?} in {s:?} (use ms, s, m, h, d)"
                    ));
                }
            };
            total += Duration::from_secs_f64(value * factor);
            i += 1;
        }
        parsed_any = true;
    }

    if !parsed_any {
        return Err(format!("invalid duration {s:?}"));
    }
    Ok(total)
}

/// Compact human-readable duration for the UI: `45s`, `5 min`, `1 h 30 min`.
pub fn format_secs(secs: u32) -> String {
    if secs < 60 {
        return format!("{secs}s");
    }
    let (hours, minutes) = (secs / 3600, (secs % 3600) / 60);
    match (hours, minutes) {
        (0, 0) => format!("{secs}s"),
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

/// What an idle output shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenMode {
    /// Fullscreen black surface: every OLED pixel is turned off.
    #[default]
    Black,
    /// Animated pixel-refresh pattern that keeps changing every pixel (with noise).
    Refresh,
    /// Slow, soft colour drift without noise: every pixel still changes colour
    /// and brightness, but gently, so it is easy on the eyes.
    Calm,
}

impl ScreenMode {
    /// CLI value (`--mode black|refresh|calm`).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "black" | "Black" => Some(Self::Black),
            "refresh" | "Refresh" => Some(Self::Refresh),
            "calm" | "Calm" => Some(Self::Calm),
            _ => None,
        }
    }
}

impl fmt::Display for ScreenMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Black => "black",
            Self::Refresh => "refresh",
            Self::Calm => "calm",
        })
    }
}

/// Per-output overrides, keyed by `wl_output` name (`eDP-1`, `HDMI-A-1`, ...).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OutputSettings {
    /// `Some(false)` disables the screensaver on this output.
    pub enabled: Option<bool>,
    /// Per-output idle timeout in seconds; `Some(0)` disables this output.
    pub timeout_secs: Option<u32>,
}

/// The whole settings tree. Field order/names are the cosmic-config keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, CosmicConfigEntry)]
#[version = 1]
pub struct GuardConfig {
    /// Master switch: `false` disables the screensaver everywhere.
    pub enabled: bool,
    /// What an idle output shows: a black screen, the pixel refresh or the calm drift.
    pub mode: ScreenMode,
    /// Global idle timeout in seconds; `0` disables the screensaver everywhere.
    pub timeout_secs: u32,
    /// Overlay fade-in duration in seconds; `0` shows it instantly.
    pub fade_secs: u32,
    /// Per-output overrides.
    pub outputs: HashMap<String, OutputSettings>,
    /// Set once by the daemon after it has put the applet into the top panel
    /// (first run after install), so a user who removes the applet from the
    /// panel does not get it back on the next login.
    pub panel_applet_added: bool,
}

impl Default for GuardConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: ScreenMode::default(),
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            fade_secs: DEFAULT_FADE_SECS,
            outputs: HashMap::new(),
            panel_applet_added: false,
        }
    }
}

impl GuardConfig {
    /// Timeout actually in effect for an output, in seconds. `None` means the
    /// screensaver is disabled for it (master switch, `enabled = false`, or 0).
    pub fn effective_timeout_secs(&self, output: &str) -> Option<u32> {
        if !self.enabled {
            return None;
        }
        let per_output = self.outputs.get(output);
        if per_output.and_then(|settings| settings.enabled) == Some(false) {
            return None;
        }
        let secs = per_output
            .and_then(|settings| settings.timeout_secs)
            .unwrap_or(self.timeout_secs);
        (secs > 0).then_some(secs)
    }

    /// Idle timeout for an output, or `None` when the screensaver is disabled.
    pub fn timeout_for(&self, output: &str) -> Option<Duration> {
        self.effective_timeout_secs(output)
            .map(|secs| Duration::from_secs(secs as u64))
    }

    /// Fade-in duration for overlays.
    pub fn fade(&self) -> Duration {
        Duration::from_secs(self.fade_secs as u64)
    }
}

/// Open the cosmic-config handle for this app.
pub fn config_handle() -> Result<cosmic_config::Config, cosmic_config::Error> {
    cosmic_config::Config::new(APP_ID, CONFIG_VERSION)
}

/// Load the config; fields that were never written fall back to their defaults.
pub fn load(handle: &cosmic_config::Config) -> GuardConfig {
    match GuardConfig::get_entry(handle) {
        Ok(config) => config,
        Err((errors, config)) => {
            for err in errors {
                if err.is_err() {
                    log::warn!("config: {err}");
                }
            }
            config
        }
    }
}

// ---------------------------------------------------------------------------
// Runtime state: outputs currently present, published by the daemon for the applet
// ---------------------------------------------------------------------------

/// Runtime directory: `$XDG_RUNTIME_DIR/cosmic-oled-guard` (created on demand).
pub fn runtime_dir() -> PathBuf {
    if let Some(dir) = env::var_os("XDG_RUNTIME_DIR") {
        PathBuf::from(dir).join("cosmic-oled-guard")
    } else {
        let user = env::var("USER").unwrap_or_else(|_| "user".to_string());
        env::temp_dir().join(format!("cosmic-oled-guard-{user}"))
    }
}

/// Path of the JSON file where the daemon publishes the outputs it currently sees.
pub fn outputs_state_path() -> PathBuf {
    runtime_dir().join("outputs.json")
}

/// Payload of `outputs.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedOutputs {
    pub outputs: Vec<String>,
}

/// Publish the present outputs (sorted, de-duplicated) for the applet.
/// The file is replaced atomically so the applet never reads a partial write.
pub fn write_outputs_state(outputs: &[String]) -> std::io::Result<()> {
    let mut outputs = outputs.to_vec();
    outputs.sort();
    outputs.dedup();
    let json = serde_json::to_vec(&ObservedOutputs { outputs }).map_err(std::io::Error::other)?;
    let path = outputs_state_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, &path)
}

/// Outputs published by a running daemon: `(outputs, daemon_alive)`.
/// `outputs` is empty and `daemon_alive` is `false` when nothing was published
/// recently (the daemon refreshes the file every few seconds while running).
pub fn read_live_outputs() -> (Vec<String>, bool) {
    let path = outputs_state_path();
    let Ok(meta) = std::fs::metadata(&path) else {
        return (Vec::new(), false);
    };
    let fresh = meta
        .modified()
        .map(|mtime| {
            mtime
                .elapsed()
                .map(|age| age.as_secs() <= OUTPUTS_LIVE_SECS)
                .unwrap_or(true)
        })
        .unwrap_or(true);
    if !fresh {
        return (Vec::new(), false);
    }
    let outputs = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ObservedOutputs>(&bytes).ok())
        .map(|state| state.outputs)
        .unwrap_or_default();
    (outputs, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plain_and_unit_durations() {
        assert_eq!(parse_duration("90").unwrap(), Duration::from_secs(90));
        assert_eq!(parse_duration("90s").unwrap(), Duration::from_secs(90));
        assert_eq!(parse_duration("5m").unwrap(), Duration::from_secs(300));
        assert_eq!(parse_duration("1h30m").unwrap(), Duration::from_secs(5400));
        assert_eq!(parse_duration("500ms").unwrap(), Duration::from_millis(500));
        assert_eq!(parse_duration("1.5m").unwrap(), Duration::from_secs(90));
        assert!(parse_duration("").is_err());
        assert!(parse_duration("5x").is_err());
        assert!(parse_duration("5").is_ok());
    }

    #[test]
    fn formats_durations() {
        assert_eq!(format_secs(45), "45s");
        assert_eq!(format_secs(60), "1 min");
        assert_eq!(format_secs(300), "5 min");
        assert_eq!(format_secs(3600), "1 h");
        assert_eq!(format_secs(5400), "1 h 30 min");
    }

    #[test]
    fn timeout_resolution() {
        let mut config = GuardConfig::default();
        assert_eq!(config.effective_timeout_secs("eDP-1"), Some(300));
        assert_eq!(config.timeout_for("eDP-1"), Some(Duration::from_secs(300)));
        assert_eq!(config.fade(), Duration::from_secs(2));

        config.timeout_secs = 600;
        config.outputs.insert(
            "eDP-1".to_string(),
            OutputSettings {
                enabled: None,
                timeout_secs: Some(120),
            },
        );
        config.outputs.insert(
            "HDMI-A-1".to_string(),
            OutputSettings {
                enabled: Some(false),
                timeout_secs: None,
            },
        );
        assert_eq!(config.timeout_for("eDP-1"), Some(Duration::from_secs(120)));
        assert_eq!(config.timeout_for("HDMI-A-1"), None);
        assert_eq!(config.timeout_for("DP-1"), Some(Duration::from_secs(600)));

        // Zero per-output timeout disables just that output.
        config.outputs.insert(
            "DP-1".to_string(),
            OutputSettings {
                enabled: None,
                timeout_secs: Some(0),
            },
        );
        assert_eq!(config.timeout_for("DP-1"), None);

        // Master switch beats everything.
        config.enabled = false;
        assert_eq!(config.timeout_for("eDP-1"), None);
    }

    #[test]
    fn mode_roundtrip() {
        assert_eq!(ScreenMode::parse("black"), Some(ScreenMode::Black));
        assert_eq!(ScreenMode::parse("refresh"), Some(ScreenMode::Refresh));
        assert_eq!(ScreenMode::parse("calm"), Some(ScreenMode::Calm));
        assert_eq!(ScreenMode::parse("Calm"), Some(ScreenMode::Calm));
        assert_eq!(ScreenMode::Calm.to_string(), "calm");
        assert_eq!(ScreenMode::parse("other"), None);
        assert_eq!(ScreenMode::default(), ScreenMode::Black);
    }
}
