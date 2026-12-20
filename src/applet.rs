// SPDX-License-Identifier: MIT
//! COSMIC panel applet for cosmic-oled-guard: every setting in one popup.
//!
//! The applet only edits cosmic-config; the daemon (`cosmic-oled-guard`) watches
//! the same keys and applies changes immediately.

use std::collections::HashMap;
use std::time::Duration;

use cosmic::cosmic_config;
use cosmic::iced::platform_specific::shell::wayland::commands::popup::{destroy_popup, get_popup};
use cosmic::iced::{Alignment, Limits, Subscription, window::Id};
use cosmic::prelude::*;
use cosmic::widget;
use cosmic_oled_guard::config::{
    self, FADE_CHOICES, GuardConfig, OutputSettings, ScreenMode, TIMEOUT_CHOICES,
};

const ICON_NAME: &str = "io.github.cosmic_oled_guard-symbolic";

/// How often the open popup re-reads the list of displays published by the daemon.
const OUTPUTS_REFRESH_INTERVAL: Duration = Duration::from_secs(2);

/// Per-output dropdown entry (displayed as `Default (...)`, a timeout, or `Disabled`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputChoice {
    /// Use the global timeout.
    Inherit,
    /// Fixed timeout for this display.
    Timeout(u32),
    /// Never show the screensaver on this display.
    Disabled,
}

#[derive(Debug, Clone)]
pub enum Message {
    TogglePopup,
    PopupClosed(Id),
    ConfigUpdated(GuardConfig),
    RefreshOutputs,
    SetEnabled(bool),
    SetMode(ScreenMode),
    SetTimeout(u32),
    SetFade(u32),
    SetOutputChoice {
        output: String,
        choice: OutputChoice,
    },
}

pub struct AppModel {
    core: cosmic::Core,
    popup: Option<Id>,
    config: GuardConfig,
    config_handle: Option<cosmic_config::Config>,
    /// Displays reported by the running daemon.
    outputs: Vec<String>,
    daemon_alive: bool,
}

impl AppModel {
    /// Run a config write on the current config and persist the changed field.
    fn apply(
        &mut self,
        write: impl FnOnce(
            &mut GuardConfig,
            &cosmic_config::Config,
        ) -> Result<bool, cosmic_config::Error>,
    ) {
        let Some(handle) = self.config_handle.clone() else {
            log::warn!("cosmic-config is unavailable; setting not saved");
            return;
        };
        if let Err(err) = write(&mut self.config, &handle) {
            log::warn!("cannot save setting: {err}");
        }
    }
}

impl cosmic::Application for AppModel {
    type Executor = cosmic::executor::Default;
    type Flags = ();
    type Message = Message;

    const APP_ID: &'static str = config::APP_ID;

    fn core(&self) -> &cosmic::Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut cosmic::Core {
        &mut self.core
    }

    fn init(core: cosmic::Core, _flags: ()) -> (Self, Task<cosmic::Action<Message>>) {
        let config_handle = config::config_handle().ok();
        let config = config_handle.as_ref().map(config::load).unwrap_or_default();
        let (outputs, daemon_alive) = config::read_live_outputs();
        (
            Self {
                core,
                popup: None,
                config,
                config_handle,
                outputs,
                daemon_alive,
            },
            Task::none(),
        )
    }

    fn on_close_requested(&self, id: Id) -> Option<Message> {
        Some(Message::PopupClosed(id))
    }

    /// Panel button: symbolic icon, opens the settings popup.
    fn view(&self) -> Element<'_, Message> {
        self.core
            .applet
            .icon_button(ICON_NAME)
            .on_press(Message::TogglePopup)
            .into()
    }

    fn view_window(&self, _id: Id) -> Element<'_, Message> {
        let mut content = widget::list_column();

        // Header.
        let header = widget::row::with_capacity(2)
            .spacing(12)
            .align_y(Alignment::Center)
            .push(widget::icon::from_name(ICON_NAME).icon().size(36))
            .push(
                widget::column::with_capacity(2)
                    .spacing(2)
                    .push(widget::text::title4("OLED Guard"))
                    .push(widget::text::caption("Screensaver for idle displays")),
            );
        content = content.add(widget::container(header).padding([4, 4]));

        // General settings.
        let enabled_row = widget::settings::item(
            "Enable screensaver",
            widget::toggler(self.config.enabled).on_toggle(Message::SetEnabled),
        );

        let (timeout_labels, timeout_values, timeout_selected) =
            timeout_choices(self.config.timeout_secs);
        let timeout_row = widget::settings::item(
            "Idle timeout",
            widget::dropdown(timeout_labels, Some(timeout_selected), move |index| {
                Message::SetTimeout(timeout_values[index])
            }),
        );

        let (fade_labels, fade_values, fade_selected) = fade_choices(self.config.fade_secs);
        let fade_row = widget::settings::item(
            "Fade in",
            widget::dropdown(fade_labels, Some(fade_selected), move |index| {
                Message::SetFade(fade_values[index])
            }),
        );

        content = content.add(
            widget::settings::section()
                .title("Screensaver")
                .add(enabled_row)
                .add(timeout_row)
                .add(fade_row),
        );

        // Mode.
        content = content.add(
            widget::settings::section()
                .title("When a display is idle")
                .add(mode_radio(
                    "Black screen",
                    "Every pixel is turned off. Lowest power, best for OLED.",
                    ScreenMode::Black,
                    self.config.mode,
                ))
                .add(mode_radio(
                    "Pixel refresh",
                    "Animated colour pattern that keeps cycling every pixel.",
                    ScreenMode::Refresh,
                    self.config.mode,
                ))
                .add(mode_radio(
                    "Calm gradient",
                    "Slow, soft colour drift without noise or flicker — easy on the eyes.",
                    ScreenMode::Calm,
                    self.config.mode,
                )),
        );

        // Per-display overrides.
        let mut displays = widget::settings::section().title("Displays");
        if self.outputs.is_empty() {
            displays = displays.add(widget::text::caption(if self.daemon_alive {
                "No displays reported yet."
            } else {
                "Background daemon is not running. Start cosmic-oled-guard or log in again."
            }));
        } else {
            for name in &self.outputs {
                let settings = self.config.outputs.get(name).cloned().unwrap_or_default();
                let (labels, choices, selected) =
                    output_choices(self.config.timeout_secs, &settings);
                let output_name = name.clone();
                let dropdown = widget::dropdown(labels, Some(selected), move |index| {
                    Message::SetOutputChoice {
                        output: output_name.clone(),
                        choice: choices[index],
                    }
                });
                displays = displays.add(widget::settings::item(name.clone(), dropdown));
            }
        }
        content = content.add(displays);

        content = content.add(widget::text::caption(
            "Changes apply immediately. Settings live in cosmic-config.",
        ));

        self.core.applet.popup_container(content).into()
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = vec![
            self.core
                .watch_config::<GuardConfig>(Self::APP_ID)
                .map(|update| Message::ConfigUpdated(update.config)),
        ];
        if self.popup.is_some() {
            // Keep the display list and daemon state fresh while the popup is open.
            subscriptions.push(
                cosmic::iced::time::every(OUTPUTS_REFRESH_INTERVAL)
                    .map(|_| Message::RefreshOutputs),
            );
        }
        Subscription::batch(subscriptions)
    }

    fn update(&mut self, message: Message) -> Task<cosmic::Action<Message>> {
        match message {
            Message::ConfigUpdated(config) => {
                self.config = config;
            }
            Message::RefreshOutputs => {
                let (outputs, daemon_alive) = config::read_live_outputs();
                self.outputs = outputs;
                self.daemon_alive = daemon_alive;
            }
            Message::SetEnabled(enabled) => {
                self.apply(|config, handle| config.set_enabled(handle, enabled));
            }
            Message::SetMode(mode) => {
                self.apply(|config, handle| config.set_mode(handle, mode));
            }
            Message::SetTimeout(secs) => {
                self.apply(|config, handle| config.set_timeout_secs(handle, secs));
            }
            Message::SetFade(secs) => {
                self.apply(|config, handle| config.set_fade_secs(handle, secs));
            }
            Message::SetOutputChoice { output, choice } => {
                let mut outputs: HashMap<String, OutputSettings> = self.config.outputs.clone();
                match choice {
                    OutputChoice::Inherit => {
                        outputs.remove(&output);
                    }
                    OutputChoice::Disabled => {
                        outputs.insert(
                            output,
                            OutputSettings {
                                enabled: Some(false),
                                timeout_secs: None,
                            },
                        );
                    }
                    OutputChoice::Timeout(secs) => {
                        outputs.insert(
                            output,
                            OutputSettings {
                                enabled: None,
                                timeout_secs: Some(secs),
                            },
                        );
                    }
                }
                self.apply(|config, handle| config.set_outputs(handle, outputs));
            }
            Message::TogglePopup => {
                if let Some(popup) = self.popup.take() {
                    return destroy_popup(popup);
                }
                // Fresh data each time the popup opens.
                let (outputs, daemon_alive) = config::read_live_outputs();
                self.outputs = outputs;
                self.daemon_alive = daemon_alive;
                if let Some(handle) = &self.config_handle {
                    self.config = config::load(handle);
                }
                let new_id = Id::unique();
                self.popup = Some(new_id);
                let mut popup_settings = self.core.applet.get_popup_settings(
                    self.core.main_window_id().unwrap(),
                    new_id,
                    None,
                    None,
                    None,
                );
                popup_settings.positioner.size_limits = Limits::NONE
                    .max_width(372.0)
                    .min_width(320.0)
                    .min_height(200.0)
                    .max_height(1080.0);
                return get_popup(popup_settings);
            }
            Message::PopupClosed(id) => {
                if self.popup.as_ref() == Some(&id) {
                    self.popup = None;
                }
            }
        }
        Task::none()
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::applet::style())
    }
}

/// One radio row of the screensaver mode section.
fn mode_radio(
    title: &'static str,
    hint: &'static str,
    value: ScreenMode,
    current: ScreenMode,
) -> Element<'static, Message> {
    widget::radio(
        widget::column::with_capacity(2)
            .spacing(2)
            .push(widget::text::body(title))
            .push(widget::text::caption(hint)),
        value,
        Some(current),
        Message::SetMode,
    )
    .into()
}

/// Options for the global idle-timeout dropdown: `(labels, seconds, selected)`.
fn timeout_choices(current: u32) -> (Vec<String>, Vec<u32>, usize) {
    let mut values = TIMEOUT_CHOICES.to_vec();
    if !values.contains(&current) {
        values.push(current);
        values.sort_unstable();
    }
    let labels = values
        .iter()
        .map(|&secs| {
            if secs == 0 {
                "Disabled".to_string()
            } else {
                config::format_secs(secs)
            }
        })
        .collect();
    let selected = values
        .iter()
        .position(|&value| value == current)
        .unwrap_or(0);
    (labels, values, selected)
}

/// Options for the fade-in dropdown: `(labels, seconds, selected)`.
fn fade_choices(current: u32) -> (Vec<String>, Vec<u32>, usize) {
    let mut values = FADE_CHOICES.to_vec();
    if !values.contains(&current) {
        values.push(current);
        values.sort_unstable();
    }
    let labels = values
        .iter()
        .map(|&secs| {
            if secs == 0 {
                "Off".to_string()
            } else {
                config::format_secs(secs)
            }
        })
        .collect();
    let selected = values
        .iter()
        .position(|&value| value == current)
        .unwrap_or(0);
    (labels, values, selected)
}

/// Options for a per-display dropdown: `(labels, choices, selected)`.
fn output_choices(
    global_secs: u32,
    settings: &OutputSettings,
) -> (Vec<String>, Vec<OutputChoice>, usize) {
    let default_label = if global_secs == 0 {
        "Default (off)".to_string()
    } else {
        format!("Default ({})", config::format_secs(global_secs))
    };
    let mut labels = vec![default_label];
    let mut choices = vec![OutputChoice::Inherit];
    for &secs in TIMEOUT_CHOICES {
        labels.push(config::format_secs(secs));
        choices.push(OutputChoice::Timeout(secs));
    }
    // A custom per-display timeout (not a preset) gets its own entry.
    if let Some(secs) = settings.timeout_secs
        && secs > 0
        && !TIMEOUT_CHOICES.contains(&secs)
    {
        labels.push(config::format_secs(secs));
        choices.push(OutputChoice::Timeout(secs));
    }
    labels.push("Disabled".to_string());
    choices.push(OutputChoice::Disabled);

    let selected_choice = if settings.enabled == Some(false) {
        OutputChoice::Disabled
    } else {
        match settings.timeout_secs {
            None => OutputChoice::Inherit,
            Some(0) => OutputChoice::Disabled,
            Some(secs) => OutputChoice::Timeout(secs),
        }
    };
    let selected = choices
        .iter()
        .position(|&choice| choice == selected_choice)
        .unwrap_or(0);
    (labels, choices, selected)
}

fn main() -> cosmic::iced::Result {
    cosmic::applet::run::<AppModel>(())
}
