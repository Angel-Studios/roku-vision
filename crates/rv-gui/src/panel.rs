//! Remote panel buttons, layout rows, panel actions, and pointer button state.

use eframe::egui::Key;
use rv_engine::RemoteKey;

use crate::keymap::{InputCommand, KeyMap, known_key};

/// One button on the on-screen remote panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemoteButton {
    /// Power button (`PowerOff`).
    Power,
    /// Back button (`Back`).
    Back,
    /// Home button (`Home`).
    Home,
    /// Up navigation button (`Up`).
    Up,
    /// Left navigation button (`Left`).
    Left,
    /// Select button (`Select`).
    Select,
    /// Right navigation button (`Right`).
    Right,
    /// Down navigation button (`Down`).
    Down,
    /// Instant replay button (`InstantReplay`).
    InstantReplay,
    /// Info button (`Info`).
    Info,
    /// Rewind button (`Rev`).
    Rev,
    /// Play and pause button (`Play`).
    Play,
    /// Fast forward button (`Fwd`).
    Fwd,
    /// Volume down button (`VolumeDown`).
    VolumeDown,
    /// Volume mute button (`VolumeMute`).
    VolumeMute,
    /// Volume up button (`VolumeUp`).
    VolumeUp,
}

impl RemoteButton {
    /// Return the canonical Roku key name that this button sends.
    pub const fn key_name(self) -> &'static str {
        match self {
            Self::Power => "PowerOff",
            Self::Back => "Back",
            Self::Home => "Home",
            Self::Up => "Up",
            Self::Left => "Left",
            Self::Select => "Select",
            Self::Right => "Right",
            Self::Down => "Down",
            Self::InstantReplay => "InstantReplay",
            Self::Info => "Info",
            Self::Rev => "Rev",
            Self::Play => "Play",
            Self::Fwd => "Fwd",
            Self::VolumeDown => "VolumeDown",
            Self::VolumeMute => "VolumeMute",
            Self::VolumeUp => "VolumeUp",
        }
    }

    /// Return the remote key that this button sends.
    pub fn key(self) -> RemoteKey {
        known_key(self.key_name())
    }

    /// Return the short button label shown in the panel.
    pub fn label(self) -> &'static str {
        match self {
            Self::Power => "Power",
            Self::Back => "Back",
            Self::Home => "Home",
            Self::Up => "^",
            Self::Left => "<",
            Self::Select => "OK",
            Self::Right => ">",
            Self::Down => "v",
            Self::InstantReplay => "Replay",
            Self::Info => "*",
            Self::Rev => "<<",
            Self::Play => ">||",
            Self::Fwd => ">>",
            Self::VolumeDown => "V-",
            Self::VolumeMute => "Mute",
            Self::VolumeUp => "V+",
        }
    }

    /// Return the stable script name of this button.
    pub fn name(self) -> &'static str {
        match self {
            Self::Power => "power",
            Self::Back => "back",
            Self::Home => "home",
            Self::Up => "up",
            Self::Left => "left",
            Self::Select => "select",
            Self::Right => "right",
            Self::Down => "down",
            Self::InstantReplay => "replay",
            Self::Info => "info",
            Self::Rev => "rev",
            Self::Play => "play",
            Self::Fwd => "fwd",
            Self::VolumeDown => "volume-down",
            Self::VolumeMute => "mute",
            Self::VolumeUp => "volume-up",
        }
    }

    /// Look up a button from its script name.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "power" => Some(Self::Power),
            "back" => Some(Self::Back),
            "home" => Some(Self::Home),
            "up" => Some(Self::Up),
            "left" => Some(Self::Left),
            "select" => Some(Self::Select),
            "right" => Some(Self::Right),
            "down" => Some(Self::Down),
            "replay" => Some(Self::InstantReplay),
            "info" => Some(Self::Info),
            "rev" => Some(Self::Rev),
            "play" => Some(Self::Play),
            "fwd" => Some(Self::Fwd),
            "volume-down" => Some(Self::VolumeDown),
            "mute" => Some(Self::VolumeMute),
            "volume-up" => Some(Self::VolumeUp),
            _ => None,
        }
    }

    /// Return the tooltip text with the Roku key name and the keyboard shortcut.
    ///
    /// Pass `mac` as `true` to use `Cmd`, or `false` to use `Ctrl`.
    pub fn hint(self, mac: bool) -> String {
        let remote = self.key();
        let map = KeyMap::default();
        if let Some((key, _)) = map.held.iter().find(|(_, mapped)| *mapped == remote) {
            return format!("{remote} ({})", key_label(*key));
        }
        if let Some((key, _)) = map.shortcuts.iter().find(|(_, mapped)| *mapped == remote) {
            let modifier = if mac { "Cmd" } else { "Ctrl" };
            return format!("{remote} ({modifier}+{})", key_label(*key));
        }
        format!("{remote} (no key)")
    }
}

fn key_label(key: Key) -> &'static str {
    match key {
        Key::ArrowUp => "Arrow Up",
        Key::ArrowDown => "Arrow Down",
        Key::ArrowLeft => "Arrow Left",
        Key::ArrowRight => "Arrow Right",
        other => other.name(),
    }
}

/// One action button shown below the remote buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelAction {
    /// Open the sideload dialog.
    Sideload,
    /// Open the snapshot dialog.
    Snapshot,
    /// Save a still image from the session.
    Still,
    /// Open the stop confirm dialog.
    Stop,
}

/// The rows of plan 5.1, from top to bottom.
pub const PANEL_ROWS: &[&[RemoteButton]] = &[
    &[RemoteButton::Power],
    &[RemoteButton::Back, RemoteButton::Home],
    &[RemoteButton::Up],
    &[
        RemoteButton::Left,
        RemoteButton::Select,
        RemoteButton::Right,
    ],
    &[RemoteButton::Down],
    &[RemoteButton::InstantReplay, RemoteButton::Info],
    &[RemoteButton::Rev, RemoteButton::Play, RemoteButton::Fwd],
    &[
        RemoteButton::VolumeDown,
        RemoteButton::VolumeMute,
        RemoteButton::VolumeUp,
    ],
];

/// The action buttons shown below the remote rows, from top to bottom.
pub const PANEL_ACTIONS: &[PanelAction] = &[
    PanelAction::Sideload,
    PanelAction::Snapshot,
    PanelAction::Still,
    PanelAction::Stop,
];

/// The pointer state of the remote buttons.
#[derive(Debug, Default)]
pub struct ButtonTracker {
    down: Option<RemoteButton>,
}

impl ButtonTracker {
    /// Update the active button for this frame and return the input commands.
    ///
    /// `down_now` is the button under a pressed primary pointer button in this frame.
    pub fn update(&mut self, down_now: Option<RemoteButton>) -> Vec<InputCommand> {
        let commands = match (self.down, down_now) {
            (None, Some(button)) => vec![InputCommand::Down(button.key())],
            (Some(previous), None) => vec![InputCommand::Up(previous.key())],
            (Some(previous), Some(button)) if button != previous => vec![
                InputCommand::Up(previous.key()),
                InputCommand::Down(button.key()),
            ],
            _ => Vec::new(),
        };
        self.down = down_now;
        commands
    }

    /// Clear the active button with no command after the session ends.
    pub fn reset(&mut self) {
        self.down = None;
    }
}

#[cfg(test)]
mod tests {
    use rv_engine::parse_key;

    use super::*;

    fn all_buttons() -> Vec<RemoteButton> {
        PANEL_ROWS
            .iter()
            .flat_map(|row| row.iter().copied())
            .collect()
    }

    #[test]
    fn rows_match_plan() {
        let expected: &[&[RemoteButton]] = &[
            &[RemoteButton::Power],
            &[RemoteButton::Back, RemoteButton::Home],
            &[RemoteButton::Up],
            &[
                RemoteButton::Left,
                RemoteButton::Select,
                RemoteButton::Right,
            ],
            &[RemoteButton::Down],
            &[RemoteButton::InstantReplay, RemoteButton::Info],
            &[RemoteButton::Rev, RemoteButton::Play, RemoteButton::Fwd],
            &[
                RemoteButton::VolumeDown,
                RemoteButton::VolumeMute,
                RemoteButton::VolumeUp,
            ],
        ];
        assert_eq!(PANEL_ROWS, expected);
        assert_eq!(
            PANEL_ACTIONS,
            &[
                PanelAction::Sideload,
                PanelAction::Snapshot,
                PanelAction::Still,
                PanelAction::Stop,
            ]
        );
    }

    #[test]
    fn each_button_maps_to_known_key() {
        assert_eq!(
            RemoteButton::Power.key(),
            parse_key("PowerOff").expect("PowerOff must parse")
        );
        for button in all_buttons() {
            let key = button.key();
            let parsed = parse_key(&key.to_string()).expect("button key must parse");
            assert_eq!(parsed, key);
        }
    }

    #[test]
    fn names_round_trip() {
        let expected_labels_and_names = [
            (RemoteButton::Power, "Power", "power"),
            (RemoteButton::Back, "Back", "back"),
            (RemoteButton::Home, "Home", "home"),
            (RemoteButton::Up, "^", "up"),
            (RemoteButton::Left, "<", "left"),
            (RemoteButton::Select, "OK", "select"),
            (RemoteButton::Right, ">", "right"),
            (RemoteButton::Down, "v", "down"),
            (RemoteButton::InstantReplay, "Replay", "replay"),
            (RemoteButton::Info, "*", "info"),
            (RemoteButton::Rev, "<<", "rev"),
            (RemoteButton::Play, ">||", "play"),
            (RemoteButton::Fwd, ">>", "fwd"),
            (RemoteButton::VolumeDown, "V-", "volume-down"),
            (RemoteButton::VolumeMute, "Mute", "mute"),
            (RemoteButton::VolumeUp, "V+", "volume-up"),
        ];
        for (button, label, name) in expected_labels_and_names {
            assert_eq!(button.label(), label);
            assert_eq!(button.name(), name);
            assert_eq!(RemoteButton::from_name(name), Some(button));
        }
        assert_eq!(RemoteButton::from_name("unknown"), None);
        assert_eq!(RemoteButton::from_name(""), None);
        assert_eq!(RemoteButton::from_name("Power"), None);
    }

    #[test]
    fn hint_names_modifier() {
        assert_eq!(RemoteButton::Up.hint(true), "Up (Arrow Up)");
        assert_eq!(RemoteButton::Up.hint(false), "Up (Arrow Up)");
        assert_eq!(RemoteButton::Select.hint(false), "Select (Enter)");
        assert_eq!(RemoteButton::Power.hint(true), "PowerOff (no key)");
        assert_eq!(RemoteButton::Power.hint(false), "PowerOff (no key)");
        assert_eq!(
            RemoteButton::InstantReplay.hint(true),
            "InstantReplay (Cmd+R)"
        );
        assert_eq!(
            RemoteButton::InstantReplay.hint(false),
            "InstantReplay (Ctrl+R)"
        );
        assert_eq!(RemoteButton::Rev.hint(true), "Rev (Cmd+Arrow Left)");
        assert_eq!(RemoteButton::Rev.hint(false), "Rev (Ctrl+Arrow Left)");
    }

    #[test]
    fn tracker_transitions() {
        let mut tracker = ButtonTracker::default();
        assert!(tracker.update(None).is_empty());

        assert_eq!(
            tracker.update(Some(RemoteButton::Up)),
            vec![InputCommand::Down(RemoteButton::Up.key())]
        );
        assert!(tracker.update(Some(RemoteButton::Up)).is_empty());

        assert_eq!(
            tracker.update(Some(RemoteButton::Down)),
            vec![
                InputCommand::Up(RemoteButton::Up.key()),
                InputCommand::Down(RemoteButton::Down.key()),
            ]
        );
        assert_eq!(
            tracker.update(None),
            vec![InputCommand::Up(RemoteButton::Down.key())]
        );

        let _ = tracker.update(Some(RemoteButton::Select));
        tracker.reset();
        assert!(tracker.update(None).is_empty());
    }
}
