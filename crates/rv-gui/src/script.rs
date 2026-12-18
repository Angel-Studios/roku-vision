//! Parser and runner for the hidden window script used by the live check.

use std::fmt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui;
use rv_engine::time::{parse_delay, parse_span};
use rv_engine::{SessionState, SessionView, VideoState};
use serde::Serialize;

use crate::panel::RemoteButton;

const DEFAULT_HOLD: Duration = Duration::from_millis(100);
const DEFAULT_EXPECT_HELD_LIMIT: Duration = Duration::from_secs(5);

/// One step of a parsed window script.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptStep {
    /// Wait until the session state is `Ready`.
    WaitReady(Duration),
    /// Wait until the video state is `Live`.
    WaitVideo(Duration),
    /// Wait until the window presented at least `count` frames in total.
    WaitFrames {
        /// Target total count of presented frames.
        count: u64,
        /// Maximum time to wait for `count`.
        limit: Duration,
    },
    /// Wait for the given duration.
    Sleep(Duration),
    /// Press `key`, wait for `hold`, and release `key`.
    Key {
        /// Keyboard key to press and release.
        key: egui::Key,
        /// Duration between the press and the release.
        hold: Duration,
    },
    /// Press `key` with no release.
    KeyDown(egui::Key),
    /// Release `key`.
    KeyUp(egui::Key),
    /// Press and release `key` with the command modifier in one poll.
    Shortcut(egui::Key),
    /// Send `Event::Text` with the given string.
    Text(String),
    /// Send `Event::Paste` with the given string.
    Paste(String),
    /// Change the window focus state.
    Focus(bool),
    /// Press a panel button, wait for `hold`, and release it.
    Button {
        /// Remote panel button to press and release.
        button: RemoteButton,
        /// Duration between the press and the release.
        hold: Duration,
    },
    /// Wait until the input queue is empty and `held_keys` matches `count`.
    ExpectHeld {
        /// Expected count of held remote keys.
        count: usize,
        /// Maximum time to wait for the match.
        limit: Duration,
    },
    /// Save a still PNG to the given path.
    Still(PathBuf),
    /// Save a window screenshot PNG to the given path.
    WindowShot(PathBuf),
    /// Write a mark line to stderr.
    Mark(String),
    /// Set the local window sound on (`true`) or off (`false`).
    Sound(bool),
    /// Set the local window volume from 0 to 100 percent.
    Volume(u8),
    /// Close the window.
    Close,
}

/// Parsed window script with the one-based line number of each step.
#[derive(Debug, Clone, PartialEq)]
pub struct Script {
    /// Ordered pairs of `(line_number, step)`.
    pub steps: Vec<(usize, ScriptStep)>,
}

/// Parse error for a window script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptError {
    /// One-based line number of the invalid line.
    pub line: usize,
    /// Explanation of the parse failure.
    pub message: String,
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ScriptError {}

/// Parse the text of a window script into a [`Script`].
pub fn parse_script(text: &str) -> Result<Script, ScriptError> {
    let mut steps = Vec::new();
    for (index, raw_line) in text.lines().enumerate() {
        let line = index + 1;
        let trimmed_start = raw_line.trim_start();
        if trimmed_start.is_empty() || trimmed_start.starts_with('#') {
            continue;
        }
        let step = parse_line(trimmed_start).map_err(|message| ScriptError { line, message })?;
        steps.push((line, step));
    }
    Ok(Script { steps })
}

fn parse_line(trimmed_start: &str) -> Result<ScriptStep, String> {
    if let Some(rest) = trimmed_start.strip_prefix("text ") {
        if rest.is_empty() {
            return Err(String::from("text needs a text value"));
        }
        return Ok(ScriptStep::Text(rest.to_owned()));
    }
    if let Some(rest) = trimmed_start.strip_prefix("paste ") {
        if rest.is_empty() {
            return Err(String::from("paste needs a text value"));
        }
        return Ok(ScriptStep::Paste(rest.to_owned()));
    }

    let trimmed = trimmed_start.trim_end();
    if let Some(rest) = trimmed.strip_prefix("still")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return parse_path_arg("still", rest).map(ScriptStep::Still);
    }
    if let Some(rest) = trimmed.strip_prefix("window-shot")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        return parse_path_arg("window-shot", rest).map(ScriptStep::WindowShot);
    }

    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    match parts.as_slice() {
        ["wait", "ready", span] => Ok(ScriptStep::WaitReady(parse_script_span(span)?)),
        ["wait", "video", span] => Ok(ScriptStep::WaitVideo(parse_script_span(span)?)),
        ["wait", "frames", count, span] => Ok(ScriptStep::WaitFrames {
            count: parse_count(count, "frame count")?,
            limit: parse_script_span(span)?,
        }),
        ["wait", ..] => Err(String::from(
            "wait expects 'ready <span>', 'video <span>', or 'frames <n> <span>'",
        )),
        ["sleep", span] => Ok(ScriptStep::Sleep(parse_script_span(span)?)),
        ["sleep", ..] => Err(String::from("sleep expects '<span>'")),
        ["key", name] => Ok(ScriptStep::Key {
            key: parse_egui_key(name)?,
            hold: DEFAULT_HOLD,
        }),
        ["key", name, span] => Ok(ScriptStep::Key {
            key: parse_egui_key(name)?,
            hold: parse_script_span(span)?,
        }),
        ["key", ..] => Err(String::from("key expects '<key> [<span>]'")),
        ["keydown", name] => Ok(ScriptStep::KeyDown(parse_egui_key(name)?)),
        ["keydown", ..] => Err(String::from("keydown expects '<key>'")),
        ["keyup", name] => Ok(ScriptStep::KeyUp(parse_egui_key(name)?)),
        ["keyup", ..] => Err(String::from("keyup expects '<key>'")),
        ["shortcut", name] => Ok(ScriptStep::Shortcut(parse_egui_key(name)?)),
        ["shortcut", ..] => Err(String::from("shortcut expects '<key>'")),
        ["text"] => Err(String::from("text needs a text value")),
        ["paste"] => Err(String::from("paste needs a text value")),
        ["focus", "on"] => Ok(ScriptStep::Focus(true)),
        ["focus", "off"] => Ok(ScriptStep::Focus(false)),
        ["focus", ..] => Err(String::from("focus expects 'on' or 'off'")),
        ["button", name] => Ok(ScriptStep::Button {
            button: parse_button(name)?,
            hold: DEFAULT_HOLD,
        }),
        ["button", name, span] => Ok(ScriptStep::Button {
            button: parse_button(name)?,
            hold: parse_script_span(span)?,
        }),
        ["button", ..] => Err(String::from("button expects '<name> [<span>]'")),
        ["expect-held", count] => Ok(ScriptStep::ExpectHeld {
            count: parse_count(count, "held key count")?,
            limit: DEFAULT_EXPECT_HELD_LIMIT,
        }),
        ["expect-held", count, span] => Ok(ScriptStep::ExpectHeld {
            count: parse_count(count, "held key count")?,
            limit: parse_script_span(span)?,
        }),
        ["expect-held", ..] => Err(String::from("expect-held expects '<n> [<span>]'")),
        ["mark", name] => Ok(ScriptStep::Mark((*name).to_owned())),
        ["mark", ..] => Err(String::from("mark expects '<name>'")),
        ["sound", "on"] => Ok(ScriptStep::Sound(true)),
        ["sound", "off"] => Ok(ScriptStep::Sound(false)),
        ["sound", ..] => Err(String::from("sound expects 'on' or 'off'")),
        ["volume", value] => match value.parse::<u8>() {
            Ok(percent) if percent <= 100 => Ok(ScriptStep::Volume(percent)),
            _ => Err(String::from("volume expects a number from 0 to 100")),
        },
        ["volume", ..] => Err(String::from("volume expects a number from 0 to 100")),
        ["close"] => Ok(ScriptStep::Close),
        ["close", ..] => Err(String::from("close accepts no arguments")),
        [unknown, ..] => Err(format!("unknown step '{unknown}'")),
        [] => Err(String::from("empty line")),
    }
}

fn parse_path_arg(step: &str, rest: &str) -> Result<PathBuf, String> {
    let path = rest.trim();
    if path.is_empty() {
        return Err(format!("{step} needs a path"));
    }
    Ok(PathBuf::from(path))
}

fn parse_script_span(text: &str) -> Result<Duration, String> {
    if let Ok(span) = parse_delay(text) {
        return Ok(span);
    }
    parse_span(text).map_err(|err| err.message().to_owned())
}

fn parse_egui_key(name: &str) -> Result<egui::Key, String> {
    egui::Key::from_name(name).ok_or_else(|| format!("unknown key '{name}'"))
}

fn parse_button(name: &str) -> Result<RemoteButton, String> {
    RemoteButton::from_name(name).ok_or_else(|| format!("unknown button '{name}'"))
}

fn parse_count<T: std::str::FromStr>(text: &str, label: &str) -> Result<T, String> {
    text.parse::<T>()
        .map_err(|_| format!("invalid {label} '{text}'"))
}

/// Inputs that the window supplies to [`ScriptRunner::poll`] for one frame.
#[derive(Debug)]
pub struct ScriptInputs<'a> {
    /// Current monotonic clock time.
    pub now: Instant,
    /// Current session snapshot, or `None` before the session opens.
    pub view: Option<&'a SessionView>,
    /// Total count of frames presented by the window.
    pub frames_presented: u64,
    /// Count of input commands sent to the worker and not yet done.
    pub input_pending: usize,
    /// The result of the last `still` or `window-shot` write, once.
    pub file_done: Option<Result<(), String>>,
}

/// One action that [`ScriptRunner::poll`] asks the window to perform.
#[derive(Debug, Clone, PartialEq)]
pub enum ScriptAction {
    /// Inject `egui` events into the raw input of the frame.
    Events(Vec<egui::Event>),
    /// Set `RawInput::focused` to the given value.
    FocusFlag(bool),
    /// Press and hold a remote panel button.
    ButtonDown(RemoteButton),
    /// Release the held remote panel button.
    ButtonUp,
    /// Save a still PNG to the given path.
    SaveStill(PathBuf),
    /// Save a window screenshot PNG to the given path.
    WindowShot(PathBuf),
    /// Write `script: mark <name>` to stderr.
    Mark(String),
    /// Set the local window sound on (`true`) or off (`false`).
    Sound(bool),
    /// Set the local window volume from 0 to 100 percent.
    Volume(u8),
    /// Close the window.
    Close,
}

/// Final or current summary report of a [`ScriptRunner`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScriptReport {
    /// `true` when every step completed with no error.
    pub ok: bool,
    /// Count of completed steps.
    pub steps_done: usize,
    /// Total count of steps in the script.
    pub steps: usize,
    /// One-based line number of the failed step, if any.
    pub failed_line: Option<usize>,
    /// Failure message, if any.
    pub message: Option<String>,
}

/// Stateful runner that advances a [`Script`] one frame at a time.
#[derive(Debug)]
pub struct ScriptRunner {
    steps: Vec<(usize, ScriptStep)>,
    index: usize,
    started_at: Option<Instant>,
    failure: Option<(usize, String)>,
}

impl ScriptRunner {
    /// Create a new runner at the first step of `script`.
    pub fn new(script: Script) -> Self {
        Self {
            steps: script.steps,
            index: 0,
            started_at: None,
            failure: None,
        }
    }

    /// Give the actions for this frame. Call this method one time for each frame.
    pub fn poll(&mut self, inputs: &ScriptInputs<'_>) -> Vec<ScriptAction> {
        if self.finished() {
            return Vec::new();
        }

        let (line, step) = self.steps[self.index].clone();
        let started_now = self.started_at.is_none();
        let start = *self.started_at.get_or_insert(inputs.now);
        let elapsed = inputs.now.saturating_duration_since(start);

        match step {
            ScriptStep::WaitReady(limit) => self.poll_wait_ready(line, limit, elapsed, inputs),
            ScriptStep::WaitVideo(limit) => self.poll_wait_video(line, limit, elapsed, inputs),
            ScriptStep::WaitFrames { count, limit } => {
                self.poll_wait_frames(line, count, limit, elapsed, inputs)
            }
            ScriptStep::Sleep(duration) => {
                if elapsed >= duration {
                    self.advance();
                }
                Vec::new()
            }
            ScriptStep::Key { key, hold } => {
                if started_now {
                    vec![ScriptAction::Events(vec![key_event(
                        key,
                        true,
                        egui::Modifiers::NONE,
                    )])]
                } else if elapsed >= hold {
                    self.advance();
                    vec![ScriptAction::Events(vec![key_event(
                        key,
                        false,
                        egui::Modifiers::NONE,
                    )])]
                } else {
                    Vec::new()
                }
            }
            ScriptStep::KeyDown(key) => {
                self.advance();
                vec![ScriptAction::Events(vec![key_event(
                    key,
                    true,
                    egui::Modifiers::NONE,
                )])]
            }
            ScriptStep::KeyUp(key) => {
                self.advance();
                vec![ScriptAction::Events(vec![key_event(
                    key,
                    false,
                    egui::Modifiers::NONE,
                )])]
            }
            ScriptStep::Shortcut(key) => {
                self.advance();
                vec![ScriptAction::Events(vec![
                    key_event(key, true, egui::Modifiers::COMMAND),
                    key_event(key, false, egui::Modifiers::COMMAND),
                ])]
            }
            ScriptStep::Text(text) => {
                self.advance();
                vec![ScriptAction::Events(vec![egui::Event::Text(text)])]
            }
            ScriptStep::Paste(text) => {
                self.advance();
                vec![ScriptAction::Events(vec![egui::Event::Paste(text)])]
            }
            ScriptStep::Focus(focused) => {
                self.advance();
                vec![
                    ScriptAction::Events(vec![egui::Event::WindowFocused(focused)]),
                    ScriptAction::FocusFlag(focused),
                ]
            }
            ScriptStep::Button { button, hold } => {
                if started_now {
                    vec![ScriptAction::ButtonDown(button)]
                } else if elapsed >= hold {
                    self.advance();
                    vec![ScriptAction::ButtonUp]
                } else {
                    Vec::new()
                }
            }
            ScriptStep::ExpectHeld { count, limit } => {
                self.poll_expect_held(line, count, limit, elapsed, inputs)
            }
            ScriptStep::Still(path) => self.poll_file_step(
                line,
                "still",
                started_now,
                ScriptAction::SaveStill(path),
                inputs,
            ),
            ScriptStep::WindowShot(path) => self.poll_file_step(
                line,
                "window-shot",
                started_now,
                ScriptAction::WindowShot(path),
                inputs,
            ),
            ScriptStep::Mark(name) => {
                self.advance();
                vec![ScriptAction::Mark(name)]
            }
            ScriptStep::Sound(on) => {
                self.advance();
                vec![ScriptAction::Sound(on)]
            }
            ScriptStep::Volume(percent) => {
                self.advance();
                vec![ScriptAction::Volume(percent)]
            }
            ScriptStep::Close => {
                self.advance();
                vec![ScriptAction::Close]
            }
        }
    }

    /// Return the current report for this runner.
    pub fn report(&self) -> ScriptReport {
        match &self.failure {
            Some((line, message)) => ScriptReport {
                ok: false,
                steps_done: self.index,
                steps: self.steps.len(),
                failed_line: Some(*line),
                message: Some(message.clone()),
            },
            None => ScriptReport {
                ok: self.index >= self.steps.len(),
                steps_done: self.index,
                steps: self.steps.len(),
                failed_line: None,
                message: None,
            },
        }
    }

    /// Return `true` when all steps completed or the script failed.
    pub fn finished(&self) -> bool {
        self.failure.is_some() || self.index >= self.steps.len()
    }

    fn advance(&mut self) {
        self.index += 1;
        self.started_at = None;
    }

    fn fail(&mut self, line: usize, message: String) -> Vec<ScriptAction> {
        self.failure = Some((line, message));
        self.started_at = None;
        vec![ScriptAction::Close]
    }

    fn poll_wait_ready(
        &mut self,
        line: usize,
        limit: Duration,
        elapsed: Duration,
        inputs: &ScriptInputs<'_>,
    ) -> Vec<ScriptAction> {
        if let Some(view) = inputs.view {
            if matches!(view.state, SessionState::Ready) {
                self.advance();
                return Vec::new();
            }
            if view.state.is_end() {
                let name = view.state.name().as_str();
                return self.fail(
                    line,
                    format!("wait ready: the session ended (state: {name})"),
                );
            }
        }
        if elapsed >= limit {
            let state = inputs
                .view
                .map_or("none", |view| view.state.name().as_str());
            let limit_text = format_limit(limit);
            return self.fail(
                line,
                format!("wait ready: the time limit of {limit_text} ended (state: {state})"),
            );
        }
        Vec::new()
    }

    fn poll_wait_video(
        &mut self,
        line: usize,
        limit: Duration,
        elapsed: Duration,
        inputs: &ScriptInputs<'_>,
    ) -> Vec<ScriptAction> {
        if let Some(view) = inputs.view
            && matches!(view.video, VideoState::Live { .. })
        {
            self.advance();
            return Vec::new();
        }
        if elapsed >= limit {
            let video = inputs
                .view
                .map_or("none", |view| video_state_name(&view.video));
            let limit_text = format_limit(limit);
            return self.fail(
                line,
                format!("wait video: the time limit of {limit_text} ended (video: {video})"),
            );
        }
        Vec::new()
    }

    fn poll_wait_frames(
        &mut self,
        line: usize,
        count: u64,
        limit: Duration,
        elapsed: Duration,
        inputs: &ScriptInputs<'_>,
    ) -> Vec<ScriptAction> {
        if inputs.frames_presented >= count {
            self.advance();
            return Vec::new();
        }
        if elapsed >= limit {
            let limit_text = format_limit(limit);
            return self.fail(
                line,
                format!(
                    "wait frames: the time limit of {limit_text} ended (frames: {} of {count})",
                    inputs.frames_presented
                ),
            );
        }
        Vec::new()
    }

    fn poll_expect_held(
        &mut self,
        line: usize,
        count: usize,
        limit: Duration,
        elapsed: Duration,
        inputs: &ScriptInputs<'_>,
    ) -> Vec<ScriptAction> {
        if inputs.input_pending == 0
            && let Some(view) = inputs.view
            && view.held_keys.len() == count
        {
            self.advance();
            return Vec::new();
        }
        if elapsed >= limit {
            let limit_text = format_limit(limit);
            if inputs.input_pending > 0 {
                return self.fail(
                    line,
                    format!(
                        "expect-held: the time limit of {limit_text} ended ({} input commands in queue)",
                        inputs.input_pending
                    ),
                );
            }
            if let Some(view) = inputs.view {
                return self.fail(
                    line,
                    format!(
                        "expect-held: {} held keys, expected {count} (limit {limit_text})",
                        view.held_keys.len()
                    ),
                );
            }
            return self.fail(
                line,
                format!("expect-held: the time limit of {limit_text} ended (state: none)"),
            );
        }
        Vec::new()
    }

    fn poll_file_step(
        &mut self,
        line: usize,
        step_name: &str,
        started_now: bool,
        action: ScriptAction,
        inputs: &ScriptInputs<'_>,
    ) -> Vec<ScriptAction> {
        if started_now {
            return vec![action];
        }
        match &inputs.file_done {
            None => Vec::new(),
            Some(Ok(())) => {
                self.advance();
                Vec::new()
            }
            Some(Err(err)) => self.fail(line, format!("{step_name}: {err}")),
        }
    }
}

fn key_event(key: egui::Key, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    }
}

fn video_state_name(video: &VideoState) -> &'static str {
    match video {
        VideoState::Off => "off",
        VideoState::Connecting { .. } => "connecting",
        VideoState::Live { .. } => "live",
        VideoState::Retry { .. } => "retry",
        VideoState::Failed { .. } => "failed",
    }
}

fn format_limit(limit: Duration) -> String {
    if limit.subsec_nanos() == 0 {
        format!("{} s", limit.as_secs())
    } else {
        let formatted = format!("{:.3}", limit.as_secs_f64());
        let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
        format!("{trimmed} s")
    }
}

#[cfg(test)]
mod tests {
    use rv_engine::RunClassView;

    use super::*;

    fn sample_view(state: SessionState, video: VideoState, held_keys: Vec<&str>) -> SessionView {
        SessionView {
            device_id: 1,
            device_name: String::from("player"),
            run_id: Some(7),
            class: Some(RunClassView::Owned),
            attached: false,
            keep_running: false,
            state,
            video,
            max_runtime_secs: Some(600),
            runtime_secs: Some(10),
            remaining_secs: Some(590),
            cost_usd: Some(0.01),
            idle_stop_secs: None,
            idle_secs: 0,
            held_keys: held_keys.into_iter().map(String::from).collect(),
            first_actions: Vec::new(),
            notices: Vec::new(),
        }
    }

    fn inputs<'a>(now: Instant, view: Option<&'a SessionView>) -> ScriptInputs<'a> {
        ScriptInputs {
            now,
            view,
            frames_presented: 0,
            input_pending: 0,
            file_done: None,
        }
    }

    fn assert_serialize<T: Serialize>() {}

    #[test]
    fn parse_each_step() {
        let text = "\
wait ready 180s
wait video 60s
wait frames 60 30s
sleep 300ms
sleep 2m
key ArrowDown
key Enter 250ms
keydown ArrowRight
keyup ArrowRight
shortcut P
text   hello #world  
paste line one 
focus off
focus on
button home
button select 500ms
expect-held 0
expect-held 2 10s
still /tmp/still 1.png
window-shot /tmp/window-1.png
mark screen
close
";
        let script = parse_script(text).expect("valid script must parse");
        let expected = vec![
            (1, ScriptStep::WaitReady(Duration::from_secs(180))),
            (2, ScriptStep::WaitVideo(Duration::from_secs(60))),
            (
                3,
                ScriptStep::WaitFrames {
                    count: 60,
                    limit: Duration::from_secs(30),
                },
            ),
            (4, ScriptStep::Sleep(Duration::from_millis(300))),
            (5, ScriptStep::Sleep(Duration::from_secs(120))),
            (
                6,
                ScriptStep::Key {
                    key: egui::Key::ArrowDown,
                    hold: Duration::from_millis(100),
                },
            ),
            (
                7,
                ScriptStep::Key {
                    key: egui::Key::Enter,
                    hold: Duration::from_millis(250),
                },
            ),
            (8, ScriptStep::KeyDown(egui::Key::ArrowRight)),
            (9, ScriptStep::KeyUp(egui::Key::ArrowRight)),
            (10, ScriptStep::Shortcut(egui::Key::P)),
            (11, ScriptStep::Text(String::from("  hello #world  "))),
            (12, ScriptStep::Paste(String::from("line one "))),
            (13, ScriptStep::Focus(false)),
            (14, ScriptStep::Focus(true)),
            (
                15,
                ScriptStep::Button {
                    button: RemoteButton::Home,
                    hold: Duration::from_millis(100),
                },
            ),
            (
                16,
                ScriptStep::Button {
                    button: RemoteButton::Select,
                    hold: Duration::from_millis(500),
                },
            ),
            (
                17,
                ScriptStep::ExpectHeld {
                    count: 0,
                    limit: Duration::from_secs(5),
                },
            ),
            (
                18,
                ScriptStep::ExpectHeld {
                    count: 2,
                    limit: Duration::from_secs(10),
                },
            ),
            (19, ScriptStep::Still(PathBuf::from("/tmp/still 1.png"))),
            (
                20,
                ScriptStep::WindowShot(PathBuf::from("/tmp/window-1.png")),
            ),
            (21, ScriptStep::Mark(String::from("screen"))),
            (22, ScriptStep::Close),
        ];
        assert_eq!(script.steps, expected);
    }

    #[test]
    fn parse_errors_name_line() {
        let cases = [
            ("unknown-cmd", 1),
            ("close\nsleep bad", 2),
            ("close\nclose\nkey NotAKey", 3),
            ("button nope", 1),
            ("still", 1),
            ("still   ", 1),
            ("window-shot", 1),
            ("focus maybe", 1),
            ("text", 1),
            ("text ", 1),
            ("paste", 1),
            ("paste ", 1),
            ("wait other 5s", 1),
            ("wait frames abc 5s", 1),
            ("expect-held abc", 1),
            ("mark", 1),
            ("mark a b", 1),
            ("close now", 1),
            ("keydown A B", 1),
            ("keyup A B", 1),
            ("shortcut A B", 1),
            ("key A 1s extra", 1),
            ("button home 1s extra", 1),
            ("expect-held 0 1s extra", 1),
            ("sleep 1s 2s", 1),
        ];
        for (input, expected_line) in cases {
            let err = parse_script(input).expect_err(input);
            assert_eq!(err.line, expected_line, "input: {input}");
            let rendered = err.to_string();
            assert!(
                rendered.contains(&format!("line {expected_line}:")),
                "rendered: {rendered}"
            );
            assert!(!err.message.is_empty());
        }
    }

    #[test]
    fn comments_and_empty_lines() {
        let text =
            "\r\n# first comment\r\n   \r\n  # indented comment\r\nsleep 1s\r\n\r\nclose\r\n";
        let script = parse_script(text).expect("comments and empty lines must parse");
        assert_eq!(
            script.steps,
            vec![
                (5, ScriptStep::Sleep(Duration::from_secs(1))),
                (7, ScriptStep::Close),
            ]
        );
    }

    #[test]
    fn wait_ready_passes_and_fails() {
        let t0 = Instant::now();
        let ready = sample_view(SessionState::Ready, VideoState::Off, vec![]);
        let booting = sample_view(SessionState::Booting, VideoState::Off, vec![]);
        let stopped = sample_view(
            SessionState::Stopped { proof: None },
            VideoState::Off,
            vec![],
        );
        let closed = sample_view(SessionState::Closed, VideoState::Off, vec![]);
        let failed = sample_view(
            SessionState::Failed {
                kind: String::from("time_limit"),
                message: String::from("slow"),
            },
            VideoState::Off,
            vec![],
        );

        let mut immediate = ScriptRunner::new(parse_script("wait ready 10s").unwrap());
        assert!(immediate.poll(&inputs(t0, Some(&ready))).is_empty());
        assert!(immediate.finished());
        assert!(immediate.report().ok);

        let mut timed_out = ScriptRunner::new(parse_script("# comment\nwait ready 180s").unwrap());
        assert!(timed_out.poll(&inputs(t0, None)).is_empty());
        assert!(
            timed_out
                .poll(&inputs(t0 + Duration::from_secs(179), Some(&booting)))
                .is_empty()
        );
        assert_eq!(
            timed_out.poll(&inputs(t0 + Duration::from_secs(180), Some(&booting))),
            vec![ScriptAction::Close]
        );
        let report = timed_out.report();
        assert!(!report.ok);
        assert_eq!(report.failed_line, Some(2));
        assert_eq!(
            report.message.as_deref(),
            Some("wait ready: the time limit of 180 s ended (state: booting)")
        );

        for (end_view, name) in [
            (&stopped, "stopped"),
            (&closed, "closed"),
            (&failed, "failed"),
        ] {
            let mut runner = ScriptRunner::new(parse_script("wait ready 180s").unwrap());
            assert_eq!(
                runner.poll(&inputs(t0, Some(end_view))),
                vec![ScriptAction::Close]
            );
            let report = runner.report();
            assert!(!report.ok);
            assert_eq!(report.failed_line, Some(1));
            assert!(
                report.message.as_deref().unwrap_or("").contains(name),
                "message: {:?}",
                report.message
            );
        }
    }

    #[test]
    fn wait_video_passes_and_fails() {
        let t0 = Instant::now();
        let connecting = sample_view(
            SessionState::Ready,
            VideoState::Connecting { attempt: 1 },
            vec![],
        );
        let live = sample_view(
            SessionState::Ready,
            VideoState::Live {
                transport: String::from("udp"),
            },
            vec![],
        );

        let mut runner = ScriptRunner::new(parse_script("wait video 60s").unwrap());
        assert!(runner.poll(&inputs(t0, Some(&connecting))).is_empty());
        assert!(
            runner
                .poll(&inputs(t0 + Duration::from_secs(5), Some(&live)))
                .is_empty()
        );
        assert!(runner.finished());
        assert!(runner.report().ok);

        let mut timed_out = ScriptRunner::new(parse_script("wait video 60s").unwrap());
        assert!(timed_out.poll(&inputs(t0, Some(&connecting))).is_empty());
        assert_eq!(
            timed_out.poll(&inputs(t0 + Duration::from_secs(60), Some(&connecting))),
            vec![ScriptAction::Close]
        );
        assert_eq!(
            timed_out.report().message.as_deref(),
            Some("wait video: the time limit of 60 s ended (video: connecting)")
        );
    }

    #[test]
    fn wait_frames_counts() {
        let t0 = Instant::now();
        let mut runner = ScriptRunner::new(parse_script("wait frames 60 30s").unwrap());
        let mut frame_inputs = inputs(t0, None);
        frame_inputs.frames_presented = 12;
        assert!(runner.poll(&frame_inputs).is_empty());
        frame_inputs.now = t0 + Duration::from_secs(10);
        frame_inputs.frames_presented = 60;
        assert!(runner.poll(&frame_inputs).is_empty());
        assert!(runner.finished());
        assert!(runner.report().ok);

        let mut timed_out = ScriptRunner::new(parse_script("wait frames 60 30s").unwrap());
        let mut low = inputs(t0, None);
        low.frames_presented = 12;
        assert!(timed_out.poll(&low).is_empty());
        low.now = t0 + Duration::from_secs(30);
        assert_eq!(timed_out.poll(&low), vec![ScriptAction::Close]);
        assert_eq!(
            timed_out.report().message.as_deref(),
            Some("wait frames: the time limit of 30 s ended (frames: 12 of 60)")
        );
    }

    #[test]
    fn key_gives_press_then_release_after_hold() {
        let t0 = Instant::now();
        let script = parse_script(
            "\
key ArrowDown 150ms
keydown ArrowLeft
keyup ArrowLeft
shortcut P
text hi
paste clip
sleep 50ms
mark done
close
",
        )
        .unwrap();
        let mut runner = ScriptRunner::new(script);

        assert_eq!(
            runner.poll(&inputs(t0, None)),
            vec![ScriptAction::Events(vec![key_event(
                egui::Key::ArrowDown,
                true,
                egui::Modifiers::NONE,
            )])]
        );
        assert!(
            runner
                .poll(&inputs(t0 + Duration::from_millis(149), None))
                .is_empty()
        );
        assert_eq!(
            runner.poll(&inputs(t0 + Duration::from_millis(150), None)),
            vec![ScriptAction::Events(vec![key_event(
                egui::Key::ArrowDown,
                false,
                egui::Modifiers::NONE,
            )])]
        );
        assert_eq!(
            runner.poll(&inputs(t0 + Duration::from_millis(160), None)),
            vec![ScriptAction::Events(vec![key_event(
                egui::Key::ArrowLeft,
                true,
                egui::Modifiers::NONE,
            )])]
        );
        assert_eq!(
            runner.poll(&inputs(t0 + Duration::from_millis(170), None)),
            vec![ScriptAction::Events(vec![key_event(
                egui::Key::ArrowLeft,
                false,
                egui::Modifiers::NONE,
            )])]
        );
        assert_eq!(
            runner.poll(&inputs(t0 + Duration::from_millis(180), None)),
            vec![ScriptAction::Events(vec![
                key_event(egui::Key::P, true, egui::Modifiers::COMMAND),
                key_event(egui::Key::P, false, egui::Modifiers::COMMAND),
            ])]
        );
        assert_eq!(
            runner.poll(&inputs(t0 + Duration::from_millis(190), None)),
            vec![ScriptAction::Events(vec![egui::Event::Text(String::from(
                "hi"
            ))])]
        );
        assert_eq!(
            runner.poll(&inputs(t0 + Duration::from_millis(200), None)),
            vec![ScriptAction::Events(vec![egui::Event::Paste(
                String::from("clip")
            )])]
        );
        assert!(
            runner
                .poll(&inputs(t0 + Duration::from_millis(210), None))
                .is_empty()
        );
        assert!(
            runner
                .poll(&inputs(t0 + Duration::from_millis(259), None))
                .is_empty()
        );
        assert!(
            runner
                .poll(&inputs(t0 + Duration::from_millis(260), None))
                .is_empty()
        );
        assert_eq!(
            runner.poll(&inputs(t0 + Duration::from_millis(270), None)),
            vec![ScriptAction::Mark(String::from("done"))]
        );
        assert_eq!(
            runner.poll(&inputs(t0 + Duration::from_millis(280), None)),
            vec![ScriptAction::Close]
        );
        assert!(runner.finished());
        assert!(runner.report().ok);
    }

    #[test]
    fn focus_off_gives_event_and_flag() {
        let t0 = Instant::now();
        let mut runner = ScriptRunner::new(parse_script("focus off\nfocus on").unwrap());
        assert_eq!(
            runner.poll(&inputs(t0, None)),
            vec![
                ScriptAction::Events(vec![egui::Event::WindowFocused(false)]),
                ScriptAction::FocusFlag(false),
            ]
        );
        assert_eq!(
            runner.poll(&inputs(t0 + Duration::from_millis(16), None)),
            vec![
                ScriptAction::Events(vec![egui::Event::WindowFocused(true)]),
                ScriptAction::FocusFlag(true),
            ]
        );
        assert!(runner.finished());
    }

    #[test]
    fn button_down_and_up() {
        let t0 = Instant::now();
        let mut runner = ScriptRunner::new(parse_script("button home").unwrap());
        assert_eq!(
            runner.poll(&inputs(t0, None)),
            vec![ScriptAction::ButtonDown(RemoteButton::Home)]
        );
        assert!(
            runner
                .poll(&inputs(t0 + Duration::from_millis(50), None))
                .is_empty()
        );
        assert_eq!(
            runner.poll(&inputs(t0 + Duration::from_millis(100), None)),
            vec![ScriptAction::ButtonUp]
        );
        assert!(runner.finished());
        assert!(
            runner
                .poll(&inputs(t0 + Duration::from_millis(120), None))
                .is_empty()
        );
    }

    #[test]
    fn expect_held_waits_for_idle_input() {
        let t0 = Instant::now();
        let empty = sample_view(SessionState::Ready, VideoState::Off, vec![]);
        let one_held = sample_view(SessionState::Ready, VideoState::Off, vec!["Right"]);

        let mut fail_runner = ScriptRunner::new(parse_script("expect-held 0 5s").unwrap());
        let mut pending = inputs(t0, Some(&empty));
        pending.input_pending = 1;
        assert!(fail_runner.poll(&pending).is_empty());
        assert!(!fail_runner.finished());

        let mut idle_one = inputs(t0 + Duration::from_secs(1), Some(&one_held));
        idle_one.input_pending = 0;
        assert!(fail_runner.poll(&idle_one).is_empty());
        assert!(!fail_runner.finished());

        idle_one.now = t0 + Duration::from_secs(5);
        assert_eq!(fail_runner.poll(&idle_one), vec![ScriptAction::Close]);
        let report = fail_runner.report();
        assert!(!report.ok);
        let msg = report.message.as_deref().unwrap_or("");
        assert!(msg.contains("expect-held"), "msg: {msg}");
        assert!(msg.contains("1 held keys, expected 0"), "msg: {msg}");
        assert!(msg.contains("5 s"), "msg: {msg}");

        let mut pass_runner = ScriptRunner::new(parse_script("expect-held 0").unwrap());
        let mut pending_pass = inputs(t0, Some(&one_held));
        pending_pass.input_pending = 1;
        assert!(pass_runner.poll(&pending_pass).is_empty());
        let idle_empty = inputs(t0 + Duration::from_millis(200), Some(&empty));
        assert!(pass_runner.poll(&idle_empty).is_empty());
        assert!(pass_runner.finished());
        assert!(pass_runner.report().ok);
    }

    #[test]
    fn still_waits_for_file_done() {
        let t0 = Instant::now();
        let mut runner = ScriptRunner::new(
            parse_script("still /tmp/a.png\nwindow-shot /tmp/b.png\nmark after").unwrap(),
        );

        assert_eq!(
            runner.poll(&inputs(t0, None)),
            vec![ScriptAction::SaveStill(PathBuf::from("/tmp/a.png"))]
        );
        assert!(
            runner
                .poll(&inputs(t0 + Duration::from_secs(10), None))
                .is_empty()
        );
        let mut done_ok = inputs(t0 + Duration::from_secs(11), None);
        done_ok.file_done = Some(Ok(()));
        assert!(runner.poll(&done_ok).is_empty());

        assert_eq!(
            runner.poll(&inputs(t0 + Duration::from_secs(12), None)),
            vec![ScriptAction::WindowShot(PathBuf::from("/tmp/b.png"))]
        );
        let mut done_err = inputs(t0 + Duration::from_secs(13), None);
        done_err.file_done = Some(Err(String::from("disk full")));
        assert_eq!(runner.poll(&done_err), vec![ScriptAction::Close]);
        let report = runner.report();
        assert!(!report.ok);
        assert_eq!(report.steps_done, 1);
        assert_eq!(report.steps, 3);
        assert_eq!(report.failed_line, Some(2));
        assert_eq!(report.message.as_deref(), Some("window-shot: disk full"));
    }

    #[test]
    fn report_after_success() {
        assert_serialize::<ScriptReport>();

        let t0 = Instant::now();
        let empty_runner = ScriptRunner::new(parse_script("").unwrap());
        assert!(empty_runner.finished());
        assert_eq!(
            empty_runner.report(),
            ScriptReport {
                ok: true,
                steps_done: 0,
                steps: 0,
                failed_line: None,
                message: None,
            }
        );

        let mut runner = ScriptRunner::new(parse_script("mark a\nmark b").unwrap());
        assert!(!runner.finished());
        assert!(!runner.report().ok);
        assert_eq!(
            runner.poll(&inputs(t0, None)),
            vec![ScriptAction::Mark(String::from("a"))]
        );
        assert_eq!(runner.report().steps_done, 1);
        assert_eq!(
            runner.poll(&inputs(t0 + Duration::from_millis(10), None)),
            vec![ScriptAction::Mark(String::from("b"))]
        );
        assert!(runner.finished());
        assert_eq!(
            runner.report(),
            ScriptReport {
                ok: true,
                steps_done: 2,
                steps: 2,
                failed_line: None,
                message: None,
            }
        );
        assert!(
            runner
                .poll(&inputs(t0 + Duration::from_millis(20), None))
                .is_empty()
        );
    }

    #[test]
    fn no_action_after_failure() {
        let t0 = Instant::now();
        let stopped = sample_view(
            SessionState::Stopped { proof: None },
            VideoState::Off,
            vec![],
        );
        let mut runner = ScriptRunner::new(parse_script("wait ready 10s\nmark never").unwrap());

        assert_eq!(
            runner.poll(&inputs(t0, Some(&stopped))),
            vec![ScriptAction::Close]
        );
        assert!(runner.finished());
        let first_report = runner.report();
        assert!(
            runner
                .poll(&inputs(t0 + Duration::from_secs(1), Some(&stopped)))
                .is_empty()
        );
        assert!(
            runner
                .poll(&inputs(t0 + Duration::from_secs(20), Some(&stopped)))
                .is_empty()
        );
        assert_eq!(runner.report(), first_report);
    }

    #[test]
    fn parse_and_run_sound_and_volume_steps() {
        let script = parse_script("sound off\nvolume 0\nvolume 50\nvolume 100\nsound on\n")
            .expect("valid sound script");
        assert_eq!(
            script.steps,
            vec![
                (1, ScriptStep::Sound(false)),
                (2, ScriptStep::Volume(0)),
                (3, ScriptStep::Volume(50)),
                (4, ScriptStep::Volume(100)),
                (5, ScriptStep::Sound(true)),
            ]
        );

        let t0 = Instant::now();
        let mut runner = ScriptRunner::new(script);
        assert_eq!(
            runner.poll(&inputs(t0, None)),
            vec![ScriptAction::Sound(false)]
        );
        assert_eq!(
            runner.poll(&inputs(t0, None)),
            vec![ScriptAction::Volume(0)]
        );
        assert_eq!(
            runner.poll(&inputs(t0, None)),
            vec![ScriptAction::Volume(50)]
        );
        assert_eq!(
            runner.poll(&inputs(t0, None)),
            vec![ScriptAction::Volume(100)]
        );
        assert_eq!(
            runner.poll(&inputs(t0, None)),
            vec![ScriptAction::Sound(true)]
        );
        assert!(runner.finished());
        assert!(runner.report().ok);

        for bad in ["sound", "sound maybe", "sound on extra"] {
            let err = parse_script(bad).expect_err(bad);
            assert_eq!(err.message, "sound expects 'on' or 'off'", "input: {bad}");
        }
        for bad in [
            "volume",
            "volume -1",
            "volume 101",
            "volume abc",
            "volume 1 2",
        ] {
            let err = parse_script(bad).expect_err(bad);
            assert_eq!(
                err.message, "volume expects a number from 0 to 100",
                "input: {bad}"
            );
        }
    }
}
