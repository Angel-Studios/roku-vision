//! Zero-dependency HiDPI vector icons that `egui::Painter` draws at `1.5 px`.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use eframe::egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, pos2};

use crate::panel::{PanelAction, RemoteButton};
use crate::theme::{Palette, RADIUS_CARD, ThemePreference};

/// Uniform vector stroke width in logical points for all icons.
pub const STROKE_WIDTH: f32 = 1.5;

/// Default square icon side in logical points.
pub const DEFAULT_ICON_SIZE: f32 = 16.0;

/// Default radius in logical points for semantic status dots.
pub const STATUS_DOT_RADIUS: f32 = 3.0;

/// Single-color vector icons that [`paint_icon`] draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Icon {
    /// Remote `Power` icon.
    Power,
    /// Left arrow icon for the remote `Back` key.
    Back,
    /// House icon for the remote `Home` key.
    Home,
    /// Remote `Up` directional chevron.
    Up,
    /// Remote `Down` directional chevron.
    Down,
    /// Remote `Left` directional chevron.
    Left,
    /// Center target icon for the remote `Select` key.
    Select,
    /// Remote `Right` directional chevron.
    Right,
    /// Counter-clockwise loop arrow for the remote `InstantReplay` key.
    InstantReplay,
    /// Remote `Info` (`*`) six-spoke asterisk.
    Info,
    /// Remote `Rev` double left triangles.
    Rev,
    /// Remote `Play` play-and-pause mark.
    Play,
    /// Remote `Fwd` double right triangles.
    Fwd,
    /// Speaker and minus icon for `VolumeDown`.
    VolumeDown,
    /// Speaker and cross icon for `VolumeMute`.
    VolumeMute,
    /// Speaker and plus icon for `VolumeUp`.
    VolumeUp,
    /// Speaker icon with sound waves for `Sound on`.
    SoundOn,
    /// Speaker icon with a slash for `Sound off`.
    SoundOff,
    /// Keyboard icon for the shortcut hint.
    Keyboard,
    /// Upload tray and arrow icon for `Sideload`.
    Sideload,
    /// Three-layer icon for `Snapshot`.
    Snapshot,
    /// Camera icon for `Still`.
    Still,
    /// Square icon for `Stop`.
    Stop,
    /// Circular arrow icon for `Refresh`.
    Refresh,
    /// `Plus` icon for `+ New device`.
    Plus,
    /// `Eye` icon that shows a password.
    Eye,
    /// `EyeOff` icon that hides a password.
    EyeOff,
    /// Light theme `Sun` icon.
    Sun,
    /// Dark theme `Moon` icon.
    Moon,
    /// Split circle icon for the system theme.
    System,
    /// Window icon with a panel at the right side, for the remote panel toggle.
    PanelRight,
    /// Window icon with a panel at the left side, for the remote panel toggle.
    PanelLeft,
}

impl Icon {
    /// Complete list of all [`Icon`] variants for iteration and tests.
    pub const ALL: &'static [Self] = &[
        Self::Power,
        Self::Back,
        Self::Home,
        Self::Up,
        Self::Down,
        Self::Left,
        Self::Select,
        Self::Right,
        Self::InstantReplay,
        Self::Info,
        Self::Rev,
        Self::Play,
        Self::Fwd,
        Self::VolumeDown,
        Self::VolumeMute,
        Self::VolumeUp,
        Self::SoundOn,
        Self::SoundOff,
        Self::Keyboard,
        Self::Sideload,
        Self::Snapshot,
        Self::Still,
        Self::Stop,
        Self::Refresh,
        Self::Plus,
        Self::Eye,
        Self::EyeOff,
        Self::Sun,
        Self::Moon,
        Self::System,
        Self::PanelRight,
        Self::PanelLeft,
    ];

    /// Return the vector [`Icon`] for `button`.
    pub const fn from_remote_button(button: RemoteButton) -> Self {
        match button {
            RemoteButton::Power => Self::Power,
            RemoteButton::Back => Self::Back,
            RemoteButton::Home => Self::Home,
            RemoteButton::Up => Self::Up,
            RemoteButton::Left => Self::Left,
            RemoteButton::Select => Self::Select,
            RemoteButton::Right => Self::Right,
            RemoteButton::Down => Self::Down,
            RemoteButton::InstantReplay => Self::InstantReplay,
            RemoteButton::Info => Self::Info,
            RemoteButton::Rev => Self::Rev,
            RemoteButton::Play => Self::Play,
            RemoteButton::Fwd => Self::Fwd,
            RemoteButton::VolumeDown => Self::VolumeDown,
            RemoteButton::VolumeMute => Self::VolumeMute,
            RemoteButton::VolumeUp => Self::VolumeUp,
        }
    }

    /// Return the vector [`Icon`] for `action`.
    pub const fn from_panel_action(action: PanelAction) -> Self {
        match action {
            PanelAction::Sideload => Self::Sideload,
            PanelAction::Snapshot => Self::Snapshot,
            PanelAction::Still => Self::Still,
            PanelAction::Stop => Self::Stop,
        }
    }

    /// Return the vector [`Icon`] for `preference`.
    pub const fn from_theme_preference(preference: ThemePreference) -> Self {
        match preference {
            ThemePreference::System => Self::System,
            ThemePreference::Dark => Self::Moon,
            ThemePreference::Light => Self::Sun,
        }
    }
}

/// Paint `icon` inside `rect` with `color` at the uniform `1.5 px` stroke width.
///
/// A non-positive or non-finite `rect` paints no shape.
pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let Some(c) = Canvas::from_rect(rect) else {
        return;
    };
    let stroke = Stroke::new(STROKE_WIDTH, color);

    match icon {
        Icon::Power => paint_power(&c, painter, stroke),
        Icon::Back => paint_back(&c, painter, stroke),
        Icon::Home => paint_home(&c, painter, stroke),
        Icon::Up => paint_chevron(&c, painter, stroke, Direction::Up),
        Icon::Down => paint_chevron(&c, painter, stroke, Direction::Down),
        Icon::Left => paint_chevron(&c, painter, stroke, Direction::Left),
        Icon::Right => paint_chevron(&c, painter, stroke, Direction::Right),
        Icon::Select => paint_select(&c, painter, color, stroke),
        Icon::InstantReplay => paint_replay(&c, painter, stroke),
        Icon::Info => paint_info(&c, painter, stroke),
        Icon::Rev => paint_rev(&c, painter, color),
        Icon::Play => paint_play_pause(&c, painter, color),
        Icon::Fwd => paint_fwd(&c, painter, color),
        Icon::VolumeDown => paint_volume_down(&c, painter, color, stroke),
        Icon::VolumeMute => paint_volume_mute(&c, painter, color, stroke),
        Icon::VolumeUp => paint_volume_up(&c, painter, color, stroke),
        Icon::SoundOn => paint_sound_on(&c, painter, color, stroke),
        Icon::SoundOff => paint_sound_off(&c, painter, color, stroke),
        Icon::Keyboard => paint_keyboard(&c, painter, stroke),
        Icon::Sideload => paint_sideload(&c, painter, stroke),
        Icon::Snapshot => paint_snapshot(&c, painter, stroke),
        Icon::Still => paint_still(&c, painter, stroke),
        Icon::Stop => paint_stop(&c, painter, color),
        Icon::Refresh => paint_refresh(&c, painter, stroke),
        Icon::Plus => paint_plus(&c, painter, stroke),
        Icon::Eye => paint_eye(&c, painter, stroke, false),
        Icon::EyeOff => paint_eye(&c, painter, stroke, true),
        Icon::Sun => paint_sun(&c, painter, stroke),
        Icon::Moon => paint_moon(&c, painter, stroke),
        Icon::System => paint_system(&c, painter, color, stroke),
        Icon::PanelRight => paint_panel(&c, painter, stroke, 0.64),
        Icon::PanelLeft => paint_panel(&c, painter, stroke, 0.36),
    }
}

/// Paint the vector icon for `button` inside `rect`.
pub fn paint_remote_button(painter: &Painter, rect: Rect, button: RemoteButton, color: Color32) {
    paint_icon(painter, rect, Icon::from_remote_button(button), color);
}

/// Paint a filled status dot with its center at `center`.
///
/// A non-positive `radius`, or a non-finite `radius` or `center`, paints no shape.
pub fn paint_status_dot(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    if !radius.is_finite() || radius <= 0.0 || !center.x.is_finite() || !center.y.is_finite() {
        return;
    }
    painter.circle_filled(center, radius, color);
}

/// Paint the antenna-free monitor-and-play vector mark inside `rect`.
pub fn paint_monitor_play_mark(
    painter: &Painter,
    rect: Rect,
    stroke_color: Color32,
    play_color: Color32,
) {
    let Some(c) = Canvas::from_rect(rect) else {
        return;
    };
    let stroke = Stroke::new(STROKE_WIDTH, stroke_color);
    let screen_rect = c.rect(0.08, 0.14, 0.92, 0.68);
    let radius = (c.size * 0.10).round().clamp(1.0, 6.0) as u8;
    painter.rect_stroke(
        screen_rect,
        CornerRadius::same(radius),
        stroke,
        StrokeKind::Middle,
    );
    painter.line_segment([c.pt(0.50, 0.68), c.pt(0.50, 0.84)], stroke);
    painter.line_segment([c.pt(0.30, 0.84), c.pt(0.70, 0.84)], stroke);

    let triangle = vec![c.pt(0.42, 0.29), c.pt(0.64, 0.41), c.pt(0.42, 0.53)];
    painter.add(Shape::convex_polygon(triangle, play_color, Stroke::NONE));
}

/// Paint the monitor-and-play emblem inside a box for the token and devices headers.
pub fn paint_app_emblem(painter: &Painter, rect: Rect, palette: &Palette) {
    if !is_valid_rect(rect) {
        return;
    }
    let side = rect.width().min(rect.height());
    let box_rect = Rect::from_center_size(rect.center(), eframe::egui::Vec2::splat(side));
    let corner = (side * 0.22).round().clamp(4.0, 12.0) as u8;
    painter.rect(
        box_rect,
        CornerRadius::same(corner),
        palette.accent_fill,
        Stroke::new(1.0, palette.accent_border),
        StrokeKind::Inside,
    );
    let inner = box_rect.shrink(side * 0.18);
    paint_monitor_play_mark(painter, inner, palette.accent_text, palette.accent_text);
}

/// Paint the empty-state monitor-and-play graphic for the devices screen.
pub fn paint_empty_devices_graphic(painter: &Painter, rect: Rect, palette: &Palette) {
    if !is_valid_rect(rect) {
        return;
    }
    let side = rect.width().min(rect.height());
    let Some(c) = Canvas::from_rect(rect.shrink(side * 0.14)) else {
        return;
    };

    painter.rect(
        rect,
        CornerRadius::same(RADIUS_CARD),
        palette.accent_fill,
        Stroke::new(1.0, palette.hairline_solid),
        StrokeKind::Inside,
    );
    let frame_stroke = Stroke::new(STROKE_WIDTH, palette.text_secondary);
    let screen = c.rect(0.06, 0.14, 0.94, 0.68);
    let radius = (c.size * 0.08).round().clamp(2.0, 6.0) as u8;
    painter.rect(
        screen,
        CornerRadius::same(radius),
        palette.card_bg,
        frame_stroke,
        StrokeKind::Middle,
    );
    painter.line_segment([c.pt(0.50, 0.68), c.pt(0.50, 0.84)], frame_stroke);
    painter.line_segment([c.pt(0.28, 0.84), c.pt(0.72, 0.84)], frame_stroke);

    let play = vec![c.pt(0.43, 0.30), c.pt(0.62, 0.41), c.pt(0.43, 0.52)];
    painter.add(Shape::convex_polygon(
        play,
        palette.accent_text,
        Stroke::NONE,
    ));
}

#[derive(Clone, Copy)]
enum Direction {
    Up,
    Down,
    Left,
    Right,
}

struct Canvas {
    origin: Pos2,
    size: f32,
}

fn is_valid_rect(rect: Rect) -> bool {
    rect.min.x.is_finite()
        && rect.min.y.is_finite()
        && rect.max.x.is_finite()
        && rect.max.y.is_finite()
        && rect.width() > 0.0
        && rect.height() > 0.0
}

impl Canvas {
    fn from_rect(rect: Rect) -> Option<Self> {
        if !is_valid_rect(rect) {
            return None;
        }
        let side = rect.width().min(rect.height());
        let inset = (STROKE_WIDTH * 0.5).min(side * 0.12);
        let inner = side - inset * 2.0;
        if inner <= 0.0 {
            return None;
        }
        let center = rect.center();
        let origin = pos2(center.x - inner * 0.5, center.y - inner * 0.5);
        Some(Self {
            origin,
            size: inner,
        })
    }

    fn pt(&self, u: f32, v: f32) -> Pos2 {
        pos2(self.origin.x + u * self.size, self.origin.y + v * self.size)
    }

    fn rect(&self, u0: f32, v0: f32, u1: f32, v1: f32) -> Rect {
        Rect::from_min_max(self.pt(u0, v0), self.pt(u1, v1))
    }

    fn len(&self, factor: f32) -> f32 {
        factor * self.size
    }

    fn arc_points(
        &self,
        cu: f32,
        cv: f32,
        radius: f32,
        start_rad: f32,
        end_rad: f32,
        steps: usize,
    ) -> Vec<Pos2> {
        let count = steps.max(2);
        let mut points = Vec::with_capacity(count + 1);
        for index in 0..=count {
            let t = index as f32 / count as f32;
            let angle = start_rad + (end_rad - start_rad) * t;
            points.push(self.pt(cu + radius * angle.cos(), cv + radius * angle.sin()));
        }
        points
    }
}

fn paint_power(c: &Canvas, painter: &Painter, stroke: Stroke) {
    let start = -52.0_f32.to_radians();
    let end = 232.0_f32.to_radians();
    painter.line(c.arc_points(0.50, 0.54, 0.36, start, end, 24), stroke);
    painter.line_segment([c.pt(0.50, 0.10), c.pt(0.50, 0.46)], stroke);
}

fn paint_back(c: &Canvas, painter: &Painter, stroke: Stroke) {
    painter.line_segment([c.pt(0.84, 0.50), c.pt(0.18, 0.50)], stroke);
    painter.line(
        vec![c.pt(0.44, 0.24), c.pt(0.18, 0.50), c.pt(0.44, 0.76)],
        stroke,
    );
}

fn paint_home(c: &Canvas, painter: &Painter, stroke: Stroke) {
    painter.line(
        vec![c.pt(0.12, 0.48), c.pt(0.50, 0.14), c.pt(0.88, 0.48)],
        stroke,
    );
    painter.line(
        vec![
            c.pt(0.22, 0.39),
            c.pt(0.22, 0.86),
            c.pt(0.78, 0.86),
            c.pt(0.78, 0.39),
        ],
        stroke,
    );
    painter.line(
        vec![
            c.pt(0.41, 0.86),
            c.pt(0.41, 0.58),
            c.pt(0.59, 0.58),
            c.pt(0.59, 0.86),
        ],
        stroke,
    );
}

fn paint_chevron(c: &Canvas, painter: &Painter, stroke: Stroke, dir: Direction) {
    let points = match dir {
        Direction::Up => vec![c.pt(0.22, 0.64), c.pt(0.50, 0.34), c.pt(0.78, 0.64)],
        Direction::Down => vec![c.pt(0.22, 0.36), c.pt(0.50, 0.66), c.pt(0.78, 0.36)],
        Direction::Left => vec![c.pt(0.64, 0.22), c.pt(0.34, 0.50), c.pt(0.64, 0.78)],
        Direction::Right => vec![c.pt(0.36, 0.22), c.pt(0.66, 0.50), c.pt(0.36, 0.78)],
    };
    painter.line(points, stroke);
}

fn paint_select(c: &Canvas, painter: &Painter, color: Color32, stroke: Stroke) {
    painter.circle_stroke(c.pt(0.50, 0.50), c.len(0.36), stroke);
    painter.circle_filled(c.pt(0.50, 0.50), c.len(0.14), color);
}

struct ArcArrow {
    center: (f32, f32),
    radius: f32,
    start_deg: f32,
    end_deg: f32,
}

fn paint_arc_arrow(c: &Canvas, painter: &Painter, stroke: Stroke, spec: ArcArrow) {
    let start = spec.start_deg.to_radians();
    let end = spec.end_deg.to_radians();
    let arc = c.arc_points(spec.center.0, spec.center.1, spec.radius, start, end, 24);
    let tip = *arc.last().expect("arc contains points");
    painter.line(arc, stroke);

    // Direction of travel at the arrow tip: +90 deg for clockwise, -90 deg for counter-clockwise.
    let clockwise = end >= start;
    let forward = if clockwise {
        end + FRAC_PI_2
    } else {
        end - FRAC_PI_2
    };
    let backward = forward + PI;
    let wing_len = c.len(0.19);
    // Place the wider spread on the inner side of the curve so both wings match the shaft.
    let spread_out = 24.0_f32.to_radians();
    let spread_in = 56.0_f32.to_radians();
    let (a1, a2) = if clockwise {
        (backward + spread_out, backward - spread_in)
    } else {
        (backward - spread_out, backward + spread_in)
    };
    let w1 = pos2(tip.x + wing_len * a1.cos(), tip.y + wing_len * a1.sin());
    let w2 = pos2(tip.x + wing_len * a2.cos(), tip.y + wing_len * a2.sin());
    painter.line(vec![w1, tip, w2], stroke);
}

fn paint_replay(c: &Canvas, painter: &Painter, stroke: Stroke) {
    paint_arc_arrow(
        c,
        painter,
        stroke,
        ArcArrow {
            center: (0.50, 0.55),
            radius: 0.32,
            start_deg: 170.0,
            end_deg: -112.0,
        },
    );
}

fn paint_info(c: &Canvas, painter: &Painter, stroke: Stroke) {
    let radius = 0.36;
    for angle_deg in [90.0_f32, 30.0, 150.0] {
        let rad = angle_deg.to_radians();
        let dx = radius * rad.cos();
        let dy = radius * rad.sin();
        painter.line_segment(
            [c.pt(0.50 - dx, 0.50 - dy), c.pt(0.50 + dx, 0.50 + dy)],
            stroke,
        );
    }
}

fn paint_rev(c: &Canvas, painter: &Painter, color: Color32) {
    let left = vec![c.pt(0.12, 0.50), c.pt(0.48, 0.24), c.pt(0.48, 0.76)];
    let right = vec![c.pt(0.50, 0.50), c.pt(0.86, 0.24), c.pt(0.86, 0.76)];
    painter.add(Shape::convex_polygon(left, color, Stroke::NONE));
    painter.add(Shape::convex_polygon(right, color, Stroke::NONE));
}

fn paint_play_pause(c: &Canvas, painter: &Painter, color: Color32) {
    let play = vec![c.pt(0.12, 0.24), c.pt(0.50, 0.50), c.pt(0.12, 0.76)];
    painter.add(Shape::convex_polygon(play, color, Stroke::NONE));
    painter.rect_filled(c.rect(0.60, 0.25, 0.70, 0.75), CornerRadius::same(1), color);
    painter.rect_filled(c.rect(0.78, 0.25, 0.88, 0.75), CornerRadius::same(1), color);
}

fn paint_fwd(c: &Canvas, painter: &Painter, color: Color32) {
    let left = vec![c.pt(0.14, 0.24), c.pt(0.50, 0.50), c.pt(0.14, 0.76)];
    let right = vec![c.pt(0.52, 0.24), c.pt(0.88, 0.50), c.pt(0.52, 0.76)];
    painter.add(Shape::convex_polygon(left, color, Stroke::NONE));
    painter.add(Shape::convex_polygon(right, color, Stroke::NONE));
}

fn paint_speaker_cone(c: &Canvas, painter: &Painter, color: Color32, offset_x: f32) {
    painter.rect_filled(
        c.rect(0.10 + offset_x, 0.38, 0.26 + offset_x, 0.62),
        CornerRadius::same(1),
        color,
    );
    let flare = vec![
        c.pt(0.24 + offset_x, 0.38),
        c.pt(0.46 + offset_x, 0.22),
        c.pt(0.46 + offset_x, 0.78),
        c.pt(0.24 + offset_x, 0.62),
    ];
    painter.add(Shape::convex_polygon(flare, color, Stroke::NONE));
}

fn paint_volume_down(c: &Canvas, painter: &Painter, color: Color32, stroke: Stroke) {
    paint_speaker_cone(c, painter, color, 0.0);
    painter.line_segment([c.pt(0.62, 0.50), c.pt(0.88, 0.50)], stroke);
}

fn paint_volume_mute(c: &Canvas, painter: &Painter, color: Color32, stroke: Stroke) {
    paint_speaker_cone(c, painter, color, 0.0);
    painter.line_segment([c.pt(0.62, 0.37), c.pt(0.86, 0.63)], stroke);
    painter.line_segment([c.pt(0.86, 0.37), c.pt(0.62, 0.63)], stroke);
}

fn paint_volume_up(c: &Canvas, painter: &Painter, color: Color32, stroke: Stroke) {
    paint_speaker_cone(c, painter, color, 0.0);
    painter.line_segment([c.pt(0.62, 0.50), c.pt(0.88, 0.50)], stroke);
    painter.line_segment([c.pt(0.75, 0.37), c.pt(0.75, 0.63)], stroke);
}

fn paint_sound_on(c: &Canvas, painter: &Painter, color: Color32, stroke: Stroke) {
    paint_speaker_cone(c, painter, color, 0.0);
    let inner = c.arc_points(
        0.49,
        0.50,
        0.19,
        -44.0_f32.to_radians(),
        44.0_f32.to_radians(),
        10,
    );
    let outer = c.arc_points(
        0.49,
        0.50,
        0.36,
        -48.0_f32.to_radians(),
        48.0_f32.to_radians(),
        12,
    );
    painter.line(inner, stroke);
    painter.line(outer, stroke);
}

fn paint_sound_off(c: &Canvas, painter: &Painter, color: Color32, stroke: Stroke) {
    paint_speaker_cone(c, painter, color, 0.16);
    painter.line_segment([c.pt(0.16, 0.16), c.pt(0.84, 0.84)], stroke);
}

fn paint_keyboard(c: &Canvas, painter: &Painter, stroke: Stroke) {
    let radius = (c.size * 0.12).round().clamp(1.0, 4.0) as u8;
    painter.rect_stroke(
        c.rect(0.06, 0.22, 0.94, 0.78),
        CornerRadius::same(radius),
        stroke,
        StrokeKind::Middle,
    );
    for (x0, x1) in [(0.19, 0.27), (0.37, 0.45), (0.55, 0.63), (0.73, 0.81)] {
        painter.line_segment([c.pt(x0, 0.41), c.pt(x1, 0.41)], stroke);
    }
    painter.line_segment([c.pt(0.28, 0.60), c.pt(0.72, 0.60)], stroke);
}

fn paint_sideload(c: &Canvas, painter: &Painter, stroke: Stroke) {
    painter.line(
        vec![
            c.pt(0.16, 0.60),
            c.pt(0.16, 0.84),
            c.pt(0.84, 0.84),
            c.pt(0.84, 0.60),
        ],
        stroke,
    );
    painter.line_segment([c.pt(0.50, 0.64), c.pt(0.50, 0.16)], stroke);
    painter.line(
        vec![c.pt(0.30, 0.36), c.pt(0.50, 0.16), c.pt(0.70, 0.36)],
        stroke,
    );
}

fn paint_snapshot(c: &Canvas, painter: &Painter, stroke: Stroke) {
    let top = vec![
        c.pt(0.50, 0.10),
        c.pt(0.88, 0.28),
        c.pt(0.50, 0.46),
        c.pt(0.12, 0.28),
    ];
    painter.add(Shape::closed_line(top, stroke));
    painter.line(
        vec![c.pt(0.12, 0.48), c.pt(0.50, 0.66), c.pt(0.88, 0.48)],
        stroke,
    );
    painter.line(
        vec![c.pt(0.12, 0.68), c.pt(0.50, 0.86), c.pt(0.88, 0.68)],
        stroke,
    );
}

fn paint_still(c: &Canvas, painter: &Painter, stroke: Stroke) {
    let body = vec![
        c.pt(0.10, 0.28),
        c.pt(0.30, 0.28),
        c.pt(0.37, 0.16),
        c.pt(0.63, 0.16),
        c.pt(0.70, 0.28),
        c.pt(0.90, 0.28),
        c.pt(0.90, 0.82),
        c.pt(0.10, 0.82),
    ];
    painter.add(Shape::closed_line(body, stroke));
    painter.circle_stroke(c.pt(0.50, 0.55), c.len(0.13), stroke);
}

fn paint_stop(c: &Canvas, painter: &Painter, color: Color32) {
    let radius = (c.size * 0.12).round().clamp(1.0, 4.0) as u8;
    painter.rect_filled(
        c.rect(0.20, 0.20, 0.80, 0.80),
        CornerRadius::same(radius),
        color,
    );
}

fn paint_refresh(c: &Canvas, painter: &Painter, stroke: Stroke) {
    paint_arc_arrow(
        c,
        painter,
        stroke,
        ArcArrow {
            center: (0.50, 0.50),
            radius: 0.34,
            start_deg: 45.0,
            end_deg: 320.0,
        },
    );
}

fn paint_plus(c: &Canvas, painter: &Painter, stroke: Stroke) {
    painter.line_segment([c.pt(0.18, 0.50), c.pt(0.82, 0.50)], stroke);
    painter.line_segment([c.pt(0.50, 0.18), c.pt(0.50, 0.82)], stroke);
}

fn paint_eye(c: &Canvas, painter: &Painter, stroke: Stroke, slashed: bool) {
    let steps = 16;
    let mut outline = Vec::with_capacity(steps * 2);
    let left = (0.08_f32, 0.50_f32);
    let right = (0.92_f32, 0.50_f32);
    let top_ctrl = (0.50_f32, -0.06_f32);
    let bottom_ctrl = (0.50_f32, 1.06_f32);

    for i in 0..steps {
        let t = i as f32 / steps as f32;
        let (u, v) = quad_bezier(left, top_ctrl, right, t);
        outline.push(c.pt(u, v));
    }
    for i in 0..steps {
        let t = i as f32 / steps as f32;
        let (u, v) = quad_bezier(right, bottom_ctrl, left, t);
        outline.push(c.pt(u, v));
    }
    painter.add(Shape::closed_line(outline, stroke));
    painter.circle_stroke(c.pt(0.50, 0.50), c.len(0.115), stroke);

    if slashed {
        painter.line_segment([c.pt(0.16, 0.16), c.pt(0.84, 0.84)], stroke);
    }
}

fn quad_bezier(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), t: f32) -> (f32, f32) {
    let omt = 1.0 - t;
    let u = omt * omt * p0.0 + 2.0 * omt * t * p1.0 + t * t * p2.0;
    let v = omt * omt * p0.1 + 2.0 * omt * t * p1.1 + t * t * p2.1;
    (u, v)
}

fn paint_sun(c: &Canvas, painter: &Painter, stroke: Stroke) {
    painter.circle_stroke(c.pt(0.50, 0.50), c.len(0.17), stroke);
    for index in 0..8 {
        let angle = index as f32 * (TAU / 8.0);
        let cos = angle.cos();
        let sin = angle.sin();
        painter.line_segment(
            [
                c.pt(0.50 + 0.34 * cos, 0.50 + 0.34 * sin),
                c.pt(0.50 + 0.48 * cos, 0.50 + 0.48 * sin),
            ],
            stroke,
        );
    }
}

fn paint_moon(c: &Canvas, painter: &Painter, stroke: Stroke) {
    let (cx1, cy1, r1) = (0.50_f32, 0.50_f32, 0.37_f32);
    let (cx2, cy2, r2) = (0.67_f32, 0.37_f32, 0.30_f32);
    let dx = cx2 - cx1;
    let dy = cy2 - cy1;
    let dist = dx.hypot(dy);
    let base_angle = dy.atan2(dx);
    let cos_a = ((r1 * r1 + dist * dist - r2 * r2) / (2.0 * r1 * dist)).clamp(-1.0, 1.0);
    let delta_a = cos_a.acos();
    let start_outer = base_angle + delta_a;
    let end_outer = base_angle - delta_a + TAU;

    let mut points = c.arc_points(cx1, cy1, r1, start_outer, end_outer, 24);

    let back_angle = (-dy).atan2(-dx);
    let cos_b = ((r2 * r2 + dist * dist - r1 * r1) / (2.0 * r2 * dist)).clamp(-1.0, 1.0);
    let delta_b = cos_b.acos();
    let start_inner = back_angle + delta_b;
    let end_inner = back_angle - delta_b;

    let inner = c.arc_points(cx2, cy2, r2, start_inner, end_inner, 16);
    if inner.len() > 2 {
        points.extend_from_slice(&inner[1..inner.len() - 1]);
    }
    painter.add(Shape::closed_line(points, stroke));
}

fn paint_system(c: &Canvas, painter: &Painter, color: Color32, stroke: Stroke) {
    painter.circle_stroke(c.pt(0.50, 0.50), c.len(0.36), stroke);
    let half = c.arc_points(0.50, 0.50, 0.36, FRAC_PI_2, FRAC_PI_2 + PI, 16);
    painter.add(Shape::convex_polygon(half, color, Stroke::NONE));
}

fn paint_panel(c: &Canvas, painter: &Painter, stroke: Stroke, divider_u: f32) {
    let radius = (c.size * 0.12).round().clamp(1.0, 4.0) as u8;
    painter.rect_stroke(
        c.rect(0.06, 0.16, 0.94, 0.84),
        CornerRadius::same(radius),
        stroke,
        StrokeKind::Middle,
    );
    painter.line_segment([c.pt(divider_u, 0.16), c.pt(divider_u, 0.84)], stroke);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use eframe::egui::{self, Color32, RawInput, Rect, Shape, pos2, vec2};

    use super::*;
    use crate::panel::{PANEL_ACTIONS, PANEL_ROWS};
    use crate::theme::{DARK_PALETTE, LIGHT_PALETTE};

    fn shape_count(painter: &Painter) -> usize {
        let mut count = 0;
        painter.for_each_shape(|clipped| {
            if !matches!(clipped.shape, Shape::Noop) {
                count += 1;
            }
        });
        count
    }

    fn verify_shapes_in_bounds(painter: &Painter, start_index: usize, bounds: Rect) {
        let margin = STROKE_WIDTH + 1.0;
        let padded = bounds.expand(margin);
        let mut index = 0;
        painter.for_each_shape(|clipped| {
            let current = index;
            index += 1;
            if current < start_index {
                return;
            }
            let bbox = clipped.shape.visual_bounding_rect();
            if bbox.is_positive() {
                assert!(
                    padded.contains_rect(bbox),
                    "shape bounds {bbox:?} escaped padded icon rect {padded:?}"
                );
            }
        });
    }

    fn verify_uniform_stroke_width(painter: &Painter, icon: Icon) {
        painter.for_each_shape(|clipped| match &clipped.shape {
            Shape::LineSegment { stroke, .. } => {
                assert_eq!(stroke.width, STROKE_WIDTH, "icon {icon:?} line width");
            }
            Shape::Path(path) if path.stroke.width > 0.0 => {
                assert_eq!(path.stroke.width, STROKE_WIDTH, "icon {icon:?} path width");
            }
            Shape::Circle(circle) if circle.stroke.width > 0.0 => {
                assert_eq!(
                    circle.stroke.width, STROKE_WIDTH,
                    "icon {icon:?} circle width"
                );
            }
            Shape::Rect(rect) if rect.stroke.width > 0.0 => {
                assert_eq!(rect.stroke.width, STROKE_WIDTH, "icon {icon:?} rect width");
            }
            _ => {}
        });
    }

    #[test]
    fn remote_buttons_and_actions_map_to_distinct_icons_and_keep_labels() {
        let mut seen = BTreeSet::new();
        for row in PANEL_ROWS {
            for &button in *row {
                let icon = Icon::from_remote_button(button);
                assert!(
                    seen.insert(format!("{icon:?}")),
                    "remote button {button:?} reused icon {icon:?}"
                );
                assert!(!button.label().is_empty());
            }
        }
        assert_eq!(seen.len(), 16);

        let mut action_icons = BTreeSet::new();
        for &action in PANEL_ACTIONS {
            let icon = Icon::from_panel_action(action);
            assert!(
                action_icons.insert(format!("{icon:?}")),
                "panel action {action:?} reused icon {icon:?}"
            );
        }
        assert_eq!(action_icons.len(), 4);

        assert_eq!(
            Icon::from_theme_preference(ThemePreference::System),
            Icon::System
        );
        assert_eq!(
            Icon::from_theme_preference(ThemePreference::Dark),
            Icon::Moon
        );
        assert_eq!(
            Icon::from_theme_preference(ThemePreference::Light),
            Icon::Sun
        );
    }

    #[test]
    fn every_icon_paints_bounded_shapes_at_multiple_sizes() {
        let ctx = egui::Context::default();
        for size in [12.0_f32, 16.0, 24.0] {
            for &icon in Icon::ALL {
                let rect = Rect::from_min_size(pos2(10.0, 10.0), vec2(size, size));
                let mut output = ctx.run_ui(RawInput::default(), |ui| {
                    let painter = ui.painter();
                    let before = shape_count(painter);
                    paint_icon(painter, rect, icon, Color32::WHITE);
                    let after = shape_count(painter);
                    assert!(
                        after > before,
                        "icon {icon:?} at {size} pt must paint at least one shape"
                    );
                    verify_shapes_in_bounds(painter, before, rect);
                    verify_uniform_stroke_width(painter, icon);
                });
                output.textures_delta.clear();
            }
        }

        let unique: BTreeSet<Icon> = Icon::ALL.iter().copied().collect();
        assert_eq!(unique.len(), Icon::ALL.len());
    }

    #[test]
    fn moon_crescent_forms_smooth_closed_loop() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(24.0, 24.0));
        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            let painter = ui.painter();
            paint_icon(painter, rect, Icon::Moon, Color32::WHITE);
            let mut found = false;
            painter.for_each_shape(|clipped| {
                if let Shape::Path(path) = &clipped.shape {
                    found = true;
                    assert!(path.closed, "moon path must be closed");
                    assert!(path.points.len() >= 30);
                    let max_step = 3.5_f32;
                    for index in 0..path.points.len() {
                        let a = path.points[index];
                        let b = path.points[(index + 1) % path.points.len()];
                        let step = a.distance(b);
                        assert!(
                            step > 0.0 && step < max_step,
                            "moon step {index} length {step} must stay continuous"
                        );
                    }
                }
            });
            assert!(found, "moon icon must paint a closed path");
        });
        output.textures_delta.clear();
    }

    #[test]
    fn composite_graphics_and_status_dots_paint_in_both_themes() {
        let ctx = egui::Context::default();
        for palette in [&DARK_PALETTE, &LIGHT_PALETTE] {
            let mut output = ctx.run_ui(RawInput::default(), |ui| {
                let painter = ui.painter();

                let emblem_rect = Rect::from_min_size(pos2(12.0, 12.0), vec2(36.0, 36.0));
                let before = shape_count(painter);
                paint_app_emblem(painter, emblem_rect, palette);
                assert!(shape_count(painter) > before);
                verify_shapes_in_bounds(painter, before, emblem_rect);

                let empty_rect = Rect::from_min_size(pos2(80.0, 12.0), vec2(96.0, 72.0));
                let before = shape_count(painter);
                paint_empty_devices_graphic(painter, empty_rect, palette);
                assert!(shape_count(painter) > before);
                verify_shapes_in_bounds(painter, before, empty_rect);

                // A small positive rect must paint all five shapes of the graphic, not only the box.
                let tiny_empty = Rect::from_min_size(pos2(200.0, 12.0), vec2(4.0, 4.0));
                let before = shape_count(painter);
                paint_empty_devices_graphic(painter, tiny_empty, palette);
                assert_eq!(shape_count(painter) - before, 5);

                let remote_rect = Rect::from_min_size(pos2(12.0, 80.0), vec2(18.0, 18.0));
                let before = shape_count(painter);
                paint_remote_button(painter, remote_rect, RemoteButton::Power, palette.danger_fg);
                assert!(shape_count(painter) > before);
                verify_shapes_in_bounds(painter, before, remote_rect);

                let before = shape_count(painter);
                paint_status_dot(
                    painter,
                    pos2(50.0, 88.0),
                    STATUS_DOT_RADIUS,
                    palette.success_fg,
                );
                assert_eq!(shape_count(painter), before + 1);
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn degenerate_rects_and_radii_paint_nothing_and_do_not_panic() {
        let ctx = egui::Context::default();
        let bad_rects = [
            Rect::from_min_size(pos2(0.0, 0.0), vec2(0.0, 0.0)),
            Rect::from_min_size(pos2(0.0, 0.0), vec2(-10.0, 16.0)),
            Rect::from_min_size(pos2(0.0, 0.0), vec2(16.0, 0.0)),
            Rect::from_min_size(pos2(f32::NAN, 0.0), vec2(16.0, 16.0)),
            Rect::from_min_max(pos2(0.0, f32::INFINITY), pos2(16.0, f32::INFINITY)),
        ];

        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            let painter = ui.painter();
            let before = shape_count(painter);
            for rect in bad_rects {
                for &icon in Icon::ALL {
                    paint_icon(painter, rect, icon, Color32::WHITE);
                }
                paint_monitor_play_mark(painter, rect, Color32::WHITE, Color32::WHITE);
                paint_app_emblem(painter, rect, &DARK_PALETTE);
                paint_empty_devices_graphic(painter, rect, &LIGHT_PALETTE);
            }
            for bad_radius in [0.0_f32, -2.0, f32::NAN, f32::INFINITY] {
                paint_status_dot(painter, pos2(10.0, 10.0), bad_radius, Color32::WHITE);
            }
            paint_status_dot(painter, pos2(f32::NAN, 10.0), 3.0, Color32::WHITE);
            assert_eq!(shape_count(painter), before);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn small_size_geometry_keeps_clear_stroke_gaps_and_closed_joins() {
        let ctx = egui::Context::default();
        let rect14 = Rect::from_min_size(pos2(0.0, 0.0), vec2(14.0, 14.0));
        let half_stroke = STROKE_WIDTH * 0.5;

        // Home walls must join the roof line with no gap.
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            let painter = ui.painter();
            paint_icon(painter, rect14, Icon::Home, Color32::WHITE);
            let mut paths = Vec::new();
            painter.for_each_shape(|clipped| {
                if let Shape::Path(path) = &clipped.shape {
                    paths.push(path.points.clone());
                }
            });
            assert_eq!(paths.len(), 3, "home icon paints roof, walls, and door");
            let roof_left = paths[0][0];
            let roof_apex = paths[0][1];
            let wall_top_left = paths[1][0];
            let t = (wall_top_left.x - roof_left.x) / (roof_apex.x - roof_left.x);
            let roof_y_at_wall = roof_left.y + t * (roof_apex.y - roof_left.y);
            assert!(
                (wall_top_left.y - roof_y_at_wall).abs() < 0.25,
                "home wall top {} must meet roof line {}",
                wall_top_left.y,
                roof_y_at_wall
            );
        });
        out.textures_delta.clear();

        // Eye pupil stroke must not touch the eyelids at 14 pt.
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            let painter = ui.painter();
            paint_icon(painter, rect14, Icon::Eye, Color32::WHITE);
            let mut min_y = f32::INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            let mut pupil = None;
            painter.for_each_shape(|clipped| match &clipped.shape {
                Shape::Path(path) => {
                    for pt in &path.points {
                        min_y = min_y.min(pt.y);
                        max_y = max_y.max(pt.y);
                    }
                }
                Shape::Circle(circle) => {
                    pupil = Some((circle.center, circle.radius));
                }
                _ => {}
            });
            let (center, radius) = pupil.expect("eye must paint a pupil circle");
            let top_inner = min_y + half_stroke;
            let bottom_inner = max_y - half_stroke;
            assert!(
                center.y - radius - half_stroke > top_inner,
                "eye pupil overlaps top eyelid at 14 pt"
            );
            assert!(
                center.y + radius + half_stroke < bottom_inner,
                "eye pupil overlaps bottom eyelid at 14 pt"
            );
        });
        out.textures_delta.clear();

        // Still lens stroke must not touch the camera bottom wall at 14 pt.
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            let painter = ui.painter();
            paint_icon(painter, rect14, Icon::Still, Color32::WHITE);
            let mut body_bottom = f32::NEG_INFINITY;
            let mut lens = None;
            painter.for_each_shape(|clipped| match &clipped.shape {
                Shape::Path(path) => {
                    for pt in &path.points {
                        body_bottom = body_bottom.max(pt.y);
                    }
                }
                Shape::Circle(circle) => {
                    lens = Some((circle.center, circle.radius));
                }
                _ => {}
            });
            let (center, radius) = lens.expect("still icon must paint a lens circle");
            assert!(
                center.y + radius + half_stroke < body_bottom - half_stroke,
                "camera lens overlaps bottom wall at 14 pt"
            );
        });
        out.textures_delta.clear();

        // Sun rays must stay separate from the center ring at 14 pt.
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            let painter = ui.painter();
            paint_icon(painter, rect14, Icon::Sun, Color32::WHITE);
            let mut center_circle = None;
            let mut min_ray_dist = f32::INFINITY;
            painter.for_each_shape(|clipped| match &clipped.shape {
                Shape::Circle(circle) => center_circle = Some((circle.center, circle.radius)),
                Shape::LineSegment { points, .. } => {
                    if let Some((center, _)) = center_circle {
                        let d0 = points[0].distance(center);
                        let d1 = points[1].distance(center);
                        min_ray_dist = min_ray_dist.min(d0.min(d1));
                    }
                }
                _ => {}
            });
            let (_, radius) = center_circle.expect("sun must paint a center circle");
            assert!(
                min_ray_dist - (radius + half_stroke) >= 1.0,
                "sun rays crowd center circle at 14 pt"
            );
        });
        out.textures_delta.clear();

        // InstantReplay and Refresh must each paint one curved shaft and one balanced arrowhead.
        for icon in [Icon::InstantReplay, Icon::Refresh] {
            let mut out = ctx.run_ui(RawInput::default(), |ui| {
                let painter = ui.painter();
                paint_icon(painter, rect14, icon, Color32::WHITE);
                let mut paths = Vec::new();
                painter.for_each_shape(|clipped| {
                    if let Shape::Path(path) = &clipped.shape {
                        paths.push(path.points.clone());
                    }
                });
                assert_eq!(paths.len(), 2, "{icon:?} paints shaft and arrowhead");
                assert!(paths[0].len() >= 20, "{icon:?} shaft must be smooth");
                assert_eq!(paths[1].len(), 3, "{icon:?} arrowhead must have 3 points");

                let shaft = &paths[0];
                let head = &paths[1];
                let tip = head[1];
                let w1 = head[0];
                let w2 = head[2];
                let wing_len = tip.distance(w1);
                let shaft_back = shaft
                    .iter()
                    .copied()
                    .min_by(|a, b| {
                        (a.distance(tip) - wing_len)
                            .abs()
                            .total_cmp(&(b.distance(tip) - wing_len).abs())
                    })
                    .expect("shaft must contain points");
                let d1 = w1.distance(shaft_back);
                let d2 = w2.distance(shaft_back);
                let ratio = d1.max(d2) / d1.min(d2);
                assert!(
                    d1.min(d2) > STROKE_WIDTH,
                    "{icon:?} wing overlaps shaft at 14 pt: d1={d1:.2}, d2={d2:.2}"
                );
                assert!(
                    ratio < 1.25,
                    "{icon:?} wings are not symmetrical on curved shaft: d1={d1:.2}, d2={d2:.2}"
                );
            });
            out.textures_delta.clear();
        }
    }
}
