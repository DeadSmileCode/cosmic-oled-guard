// SPDX-License-Identifier: MIT
//! Shared pieces of cosmic-oled-guard.
//!
//! The crate builds two binaries: the daemon (`cosmic-oled-guard`) and the COSMIC
//! panel applet (`cosmic-oled-guard-applet`). They talk to each other only through
//! cosmic-config (settings) and a tiny runtime file publishing the present outputs.

pub mod config;
