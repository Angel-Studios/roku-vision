//! Keyboard event map and input state for the viewer window.

use eframe::egui::{Event, Key};
use rv_engine::{RemoteKey, parse_key};

const DEFAULT_HELD: &[(Key, &str)] = &[
    (Key::ArrowUp, "Up"),
    (Key::ArrowDown, "Down"),
    (Key::ArrowLeft, "Left"),
    (Key::ArrowRight, "Right"),
    (Key::Enter, "Select"),
    (Key::Escape, "Back"),
    (Key::Home, "Home"),
    (Key::Backspace, "Backspace"),
];

const DEFAULT_SHORTCUTS: &[(Key, &str)] = &[
    (Key::ArrowLeft, "Rev"),
    (Key::ArrowRight, "Fwd"),
    (Key::P, "Play"),
    (Key::R, "InstantReplay"),
    (Key::I, "Info"),
    (Key::F, "Search"),
    (Key::ArrowUp, "VolumeUp"),
    (Key::ArrowDown, "VolumeDown"),
    (Key::M, "VolumeMute"),
];

/// Parse a constant canonical remote key name.
pub(crate) fn known_key(name: &str) -> RemoteKey {
    parse_key(name).expect("canonical remote key name must parse")
}

/// One input command that the viewer sends to the input worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputCommand {
    /// Press and hold a remote key.
    Down(RemoteKey),
    /// Release a held remote key.
    Up(RemoteKey),
    /// Send one press of a remote key.
    Press(RemoteKey),
    /// Send text characters to the device.
    Text(String),
    /// Release each remote key that the session holds down.
    ReleaseAll,
}

/// Map from keyboard keys to remote keys.
#[derive(Debug, Clone)]
pub struct KeyMap {
    /// Keys that send keydown at a press and keyup at a release with no modifier.
    pub held: Vec<(Key, RemoteKey)>,
    /// Keys that send one press with the command modifier (Cmd on macOS, Ctrl else).
    pub shortcuts: Vec<(Key, RemoteKey)>,
}

impl Default for KeyMap {
    fn default() -> Self {
        Self {
            held: DEFAULT_HELD
                .iter()
                .map(|&(key, name)| (key, known_key(name)))
                .collect(),
            shortcuts: DEFAULT_SHORTCUTS
                .iter()
                .map(|&(key, name)| (key, known_key(name)))
                .collect(),
        }
    }
}

/// Stateful translator from `egui` frame events to [`InputCommand`] values.
#[derive(Debug)]
pub struct InputTranslator {
    map: KeyMap,
    held: Vec<(Key, RemoteKey)>,
}

impl InputTranslator {
    /// Create a translator that uses `map`.
    pub fn new(map: KeyMap) -> Self {
        Self {
            map,
            held: Vec::new(),
        }
    }

    /// Translate the events of one frame.
    ///
    /// Pass `keyboard_free` as `false` when a text field has the keyboard focus, or a
    /// dialog is open, or the screen is not the viewer.
    pub fn translate(&mut self, events: &[Event], keyboard_free: bool) -> Vec<InputCommand> {
        let mut commands = Vec::new();
        if !keyboard_free {
            if !self.held.is_empty() {
                self.held.clear();
                commands.push(InputCommand::ReleaseAll);
            }
            return commands;
        }

        let mut text_buffer: Option<String> = None;
        for event in events {
            if let Event::Text(text) = event {
                match &mut text_buffer {
                    Some(joined) => joined.push_str(text),
                    None => text_buffer = Some(text.clone()),
                }
                continue;
            }

            if let Some(joined) = text_buffer.take() {
                commands.push(InputCommand::Text(joined));
            }

            match event {
                Event::WindowFocused(false) => {
                    if !self.held.is_empty() {
                        self.held.clear();
                        commands.push(InputCommand::ReleaseAll);
                    }
                }
                Event::Key {
                    pressed: true,
                    repeat: true,
                    ..
                } => {}
                Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } => {
                    if !modifiers.command && !modifiers.alt {
                        let already_held = self.held.iter().any(|(held_key, _)| held_key == key);
                        if !already_held && let Some(remote) = find_key(&self.map.held, *key) {
                            self.held.push((*key, remote.clone()));
                            commands.push(InputCommand::Down(remote));
                        }
                    } else if modifiers.command
                        && let Some(remote) = find_key(&self.map.shortcuts, *key)
                    {
                        commands.push(InputCommand::Press(remote));
                    }
                }
                Event::Key {
                    key,
                    pressed: false,
                    ..
                } => {
                    if let Some(index) = self.held.iter().position(|(held_key, _)| held_key == key)
                    {
                        let (_, remote) = self.held.remove(index);
                        commands.push(InputCommand::Up(remote));
                    }
                }
                Event::Paste(text) => {
                    let cleaned = text.replace('\r', "");
                    if !cleaned.is_empty() {
                        commands.push(InputCommand::Text(cleaned));
                    }
                }
                _ => {}
            }
        }

        if let Some(joined) = text_buffer.take() {
            commands.push(InputCommand::Text(joined));
        }

        commands
    }

    /// Return the keys that this translator holds down now, in the order of the downs.
    pub fn held(&self) -> Vec<RemoteKey> {
        self.held.iter().map(|(_, remote)| remote.clone()).collect()
    }

    /// Forget the held keys with no command after the session ends.
    pub fn reset(&mut self) {
        self.held.clear();
    }
}

fn find_key(entries: &[(Key, RemoteKey)], key: Key) -> Option<RemoteKey> {
    entries
        .iter()
        .find(|(entry_key, _)| *entry_key == key)
        .map(|(_, remote)| remote.clone())
}

#[cfg(test)]
mod tests {
    use eframe::egui::Modifiers;

    use super::*;

    fn key_event(key: Key, pressed: bool, repeat: bool, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat,
            modifiers,
        }
    }

    fn key(name: &str) -> RemoteKey {
        parse_key(name).expect("test key must parse")
    }

    #[test]
    fn default_key_names_parse_with_parse_key() {
        for &(_, name) in DEFAULT_HELD.iter().chain(DEFAULT_SHORTCUTS.iter()) {
            let parsed = parse_key(name).expect("default key name must parse");
            assert_eq!(parsed.to_string(), name);
        }

        let map = KeyMap::default();
        assert_eq!(map.held.len(), DEFAULT_HELD.len());
        assert_eq!(map.shortcuts.len(), DEFAULT_SHORTCUTS.len());
        for (_, remote) in map.held.iter().chain(map.shortcuts.iter()) {
            let parsed = parse_key(&remote.to_string()).expect("mapped key name must parse");
            assert_eq!(&parsed, remote);
        }
    }

    #[test]
    fn arrow_press_and_release_give_down_and_up() {
        let mut translator = InputTranslator::new(KeyMap::default());
        for (input, name) in [
            (Key::ArrowUp, "Up"),
            (Key::ArrowDown, "Down"),
            (Key::ArrowLeft, "Left"),
            (Key::ArrowRight, "Right"),
        ] {
            let down =
                translator.translate(&[key_event(input, true, false, Modifiers::NONE)], true);
            assert_eq!(down, vec![InputCommand::Down(key(name))]);
            assert_eq!(translator.held(), vec![key(name)]);

            let up = translator.translate(&[key_event(input, false, false, Modifiers::NONE)], true);
            assert_eq!(up, vec![InputCommand::Up(key(name))]);
            assert!(translator.held().is_empty());
        }
    }

    #[test]
    fn enter_escape_home_backspace_map() {
        let mut translator = InputTranslator::new(KeyMap::default());
        for (input, name) in [
            (Key::Enter, "Select"),
            (Key::Escape, "Back"),
            (Key::Home, "Home"),
            (Key::Backspace, "Backspace"),
        ] {
            let commands = translator.translate(
                &[
                    key_event(input, true, false, Modifiers::NONE),
                    key_event(input, false, false, Modifiers::NONE),
                ],
                true,
            );
            assert_eq!(
                commands,
                vec![InputCommand::Down(key(name)), InputCommand::Up(key(name))]
            );
        }
    }

    #[test]
    fn repeat_gives_nothing() {
        let mut translator = InputTranslator::new(KeyMap::default());
        let commands = translator.translate(
            &[
                key_event(Key::ArrowRight, true, false, Modifiers::NONE),
                key_event(Key::ArrowRight, true, true, Modifiers::NONE),
                key_event(Key::ArrowRight, true, true, Modifiers::NONE),
                key_event(Key::ArrowRight, true, true, Modifiers::NONE),
                key_event(Key::ArrowRight, false, false, Modifiers::NONE),
            ],
            true,
        );
        assert_eq!(
            commands,
            vec![
                InputCommand::Down(key("Right")),
                InputCommand::Up(key("Right")),
            ]
        );
    }

    #[test]
    fn second_press_of_held_key_gives_nothing() {
        let mut translator = InputTranslator::new(KeyMap::default());
        let first = translator.translate(
            &[key_event(Key::ArrowUp, true, false, Modifiers::NONE)],
            true,
        );
        let second = translator.translate(
            &[key_event(Key::ArrowUp, true, false, Modifiers::NONE)],
            true,
        );
        assert_eq!(first, vec![InputCommand::Down(key("Up"))]);
        assert!(second.is_empty());
        assert_eq!(translator.held(), vec![key("Up")]);
    }

    #[test]
    fn release_with_modifier_still_gives_up() {
        let mut translator = InputTranslator::new(KeyMap::default());
        let _ = translator.translate(
            &[key_event(Key::ArrowDown, true, false, Modifiers::NONE)],
            true,
        );
        let commands = translator.translate(
            &[key_event(Key::ArrowDown, false, false, Modifiers::SHIFT)],
            true,
        );
        assert_eq!(commands, vec![InputCommand::Up(key("Down"))]);
        assert!(translator.held().is_empty());

        let shift_down = translator.translate(
            &[key_event(Key::ArrowLeft, true, false, Modifiers::SHIFT)],
            true,
        );
        assert_eq!(shift_down, vec![InputCommand::Down(key("Left"))]);
    }

    #[test]
    fn focus_loss_releases_held_keys() {
        let mut translator = InputTranslator::new(KeyMap::default());
        let _ = translator.translate(
            &[
                key_event(Key::ArrowLeft, true, false, Modifiers::NONE),
                key_event(Key::ArrowRight, true, false, Modifiers::NONE),
            ],
            true,
        );
        assert_eq!(translator.held(), vec![key("Left"), key("Right")]);

        let commands = translator.translate(&[Event::WindowFocused(false)], true);
        assert_eq!(commands, vec![InputCommand::ReleaseAll]);
        assert!(translator.held().is_empty());
    }

    #[test]
    fn focus_loss_with_no_held_key_gives_nothing() {
        let mut translator = InputTranslator::new(KeyMap::default());
        let commands = translator.translate(&[Event::WindowFocused(false)], true);
        assert!(commands.is_empty());
    }

    #[test]
    fn keyboard_taken_releases_and_ignores() {
        let mut translator = InputTranslator::new(KeyMap::default());
        let _ = translator.translate(
            &[key_event(Key::ArrowUp, true, false, Modifiers::NONE)],
            true,
        );

        let commands = translator.translate(
            &[
                key_event(Key::ArrowDown, true, false, Modifiers::NONE),
                Event::Text("x".to_owned()),
            ],
            false,
        );
        assert_eq!(commands, vec![InputCommand::ReleaseAll]);
        assert!(translator.held().is_empty());

        let next = translator.translate(
            &[key_event(Key::ArrowDown, true, false, Modifiers::NONE)],
            false,
        );
        assert!(next.is_empty());
    }

    #[test]
    fn text_events_join() {
        let mut translator = InputTranslator::new(KeyMap::default());
        let joined = translator.translate(
            &[Event::Text("a".to_owned()), Event::Text("b".to_owned())],
            true,
        );
        assert_eq!(joined, vec![InputCommand::Text("ab".to_owned())]);

        let split = translator.translate(
            &[
                Event::Text("a".to_owned()),
                Event::Copy,
                Event::Text("b".to_owned()),
            ],
            true,
        );
        assert_eq!(
            split,
            vec![
                InputCommand::Text("a".to_owned()),
                InputCommand::Text("b".to_owned()),
            ]
        );
    }

    #[test]
    fn character_key_event_gives_no_key() {
        let mut translator = InputTranslator::new(KeyMap::default());
        let commands =
            translator.translate(&[key_event(Key::A, true, false, Modifiers::NONE)], true);
        assert!(commands.is_empty());
        assert!(translator.held().is_empty());
    }

    #[test]
    fn paste_gives_text_without_cr() {
        let mut translator = InputTranslator::new(KeyMap::default());
        let commands = translator.translate(
            &[
                Event::Paste("ab\r\ncd".to_owned()),
                Event::Paste(String::new()),
                Event::Paste("\r\r".to_owned()),
            ],
            true,
        );
        assert_eq!(commands, vec![InputCommand::Text("ab\ncd".to_owned())]);
    }

    #[test]
    fn command_shortcuts() {
        let mut translator = InputTranslator::new(KeyMap::default());
        for (input, name) in [
            (Key::R, "InstantReplay"),
            (Key::ArrowLeft, "Rev"),
            (Key::ArrowRight, "Fwd"),
            (Key::ArrowUp, "VolumeUp"),
            (Key::ArrowDown, "VolumeDown"),
            (Key::M, "VolumeMute"),
            (Key::P, "Play"),
            (Key::I, "Info"),
            (Key::F, "Search"),
        ] {
            let commands =
                translator.translate(&[key_event(input, true, false, Modifiers::COMMAND)], true);
            assert_eq!(commands, vec![InputCommand::Press(key(name))]);
        }
    }

    #[test]
    fn command_arrow_is_not_held() {
        let mut translator = InputTranslator::new(KeyMap::default());
        let commands = translator.translate(
            &[key_event(Key::ArrowLeft, true, false, Modifiers::COMMAND)],
            true,
        );
        assert_eq!(commands, vec![InputCommand::Press(key("Rev"))]);
        assert!(translator.held().is_empty());

        let alt_commands = translator.translate(
            &[key_event(Key::ArrowLeft, true, false, Modifiers::ALT)],
            true,
        );
        assert!(alt_commands.is_empty());
        assert!(translator.held().is_empty());
    }

    #[test]
    fn copy_and_cut_give_nothing() {
        let mut translator = InputTranslator::new(KeyMap::default());
        let commands = translator.translate(&[Event::Copy, Event::Cut], true);
        assert!(commands.is_empty());
    }

    #[test]
    fn order_is_kept() {
        let mut translator = InputTranslator::new(KeyMap::default());
        let commands = translator.translate(
            &[
                key_event(Key::ArrowUp, true, false, Modifiers::NONE),
                Event::Text("h".to_owned()),
                Event::Text("i".to_owned()),
                key_event(Key::P, true, false, Modifiers::COMMAND),
                Event::Paste("!\r\n".to_owned()),
                key_event(Key::ArrowUp, false, false, Modifiers::NONE),
            ],
            true,
        );
        assert_eq!(
            commands,
            vec![
                InputCommand::Down(key("Up")),
                InputCommand::Text("hi".to_owned()),
                InputCommand::Press(key("Play")),
                InputCommand::Text("!\n".to_owned()),
                InputCommand::Up(key("Up")),
            ]
        );
    }

    #[test]
    fn reset_forgets_held_keys() {
        let mut translator = InputTranslator::new(KeyMap::default());
        let _ = translator.translate(
            &[
                key_event(Key::ArrowLeft, true, false, Modifiers::NONE),
                key_event(Key::Enter, true, false, Modifiers::NONE),
            ],
            true,
        );
        assert_eq!(translator.held(), vec![key("Left"), key("Select")]);

        translator.reset();
        assert!(translator.held().is_empty());

        let after = translator.translate(&[Event::WindowFocused(false)], true);
        assert!(after.is_empty());
    }
}
