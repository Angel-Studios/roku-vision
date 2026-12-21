//! Dual Dark and Light theme tokens, `egui::Style` setup, and reusable widget helpers.

use std::ops::RangeInclusive;
use std::sync::{Arc, LazyLock};

use eframe::egui::emath::GuiRounding as _;
use eframe::egui::style::{HandleShape, Selection, WidgetVisuals, Widgets};
use eframe::egui::{
    self, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Frame, Id, Margin, Painter, Rect,
    Response, Role, Sense, Shadow, Stroke, StrokeKind, Style, TextStyle, Ui, Vec2, WidgetInfo,
    pos2, vec2,
};

use crate::fonts;
use crate::icons::{self, Icon};

/// Tight inline gap between an icon and a label, in logical points.
pub const SPACE_1: f32 = 4.0;
/// Standard gap between adjacent controls in a row or key grid.
pub const SPACE_2: f32 = 8.0;
/// Gap between rows in a section, or standard container inner margin.
pub const SPACE_3: f32 = 12.0;
/// Space between inspector sections and horizontal panel margin.
pub const SPACE_4: f32 = 16.0;
/// Modal inner margin and major vertical section gap.
pub const SPACE_5: f32 = 20.0;
/// Screen outer margin on the devices screen and card inner margin on the token screen.
pub const SPACE_6: f32 = 24.0;
/// Wide vertical separation above primary screen headers.
pub const SPACE_8: f32 = 32.0;

/// Corner radius for compact metadata chips (`stb`, `tv`, firmware).
pub const RADIUS_CHIP: u8 = 4;
/// Corner radius for buttons, text fields, combo boxes, and remote keys.
pub const RADIUS_CONTROL: u8 = 6;
/// Corner radius for studio cards, the device table, the D-pad well, and HUD banners.
pub const RADIUS_CARD: u8 = 10;
/// Corner radius for modal dialog frames.
pub const RADIUS_MODAL: u8 = 12;
/// Corner radius for pills, count badges, circular buttons, and step circles.
pub const RADIUS_PILL: u8 = 255;

/// The [`TextStyle::Name`] key for dialog and empty-state titles.
pub const TEXT_STYLE_SUBHEADING: &str = "subheading";

/// Font size in points for page titles (`TextStyle::Heading`).
pub const FONT_SIZE_HEADING: f32 = 20.0;
/// Font size in points for dialog and empty-state titles (`subheading`).
pub const FONT_SIZE_SUBHEADING: f32 = 15.5;
/// Font size in points for body text (`TextStyle::Body`).
pub const FONT_SIZE_BODY: f32 = 13.5;
/// Font size in points for control labels (`TextStyle::Button`).
pub const FONT_SIZE_BUTTON: f32 = 13.0;
/// Font size in points for tabular telemetry and code (`TextStyle::Monospace`).
pub const FONT_SIZE_MONOSPACE: f32 = 12.5;
/// Font size in points for uppercase headers, pills, and helper notes (`TextStyle::Small`).
pub const FONT_SIZE_SMALL: f32 = 11.0;

/// Duration in seconds for hover, focus, and state transitions (140 ms).
pub const INTERACTION_ANIMATION_SECS: f32 = 0.14;

/// Default height in logical points for standard action buttons.
pub const CONTROL_HEIGHT: f32 = 32.0;
/// Compact height in logical points for status bar and table controls.
pub const COMPACT_CONTROL_HEIGHT: f32 = 28.0;

const BUTTON_PAD_X: f32 = SPACE_3;
const BUTTON_PAD_Y: f32 = SPACE_1;
const PILL_PAD_X: f32 = SPACE_2;
const PILL_PAD_Y: f32 = 3.0;
const PILL_DOT_RADIUS: f32 = 3.0;
const PILL_DOT_GAP: f32 = 6.0;
const CHIP_PAD_X: f32 = 6.0;
const CHIP_PAD_Y: f32 = 2.0;
const FOCUS_STROKE_WIDTH: f32 = 1.5;
const HELD_RIM_WIDTH: f32 = 1.5;
const SOUND_BUTTON_HEIGHT: f32 = 34.0;
const SOUND_DOT_RADIUS: f32 = 3.5;

static SUBHEADING_NAME: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from(TEXT_STYLE_SUBHEADING));

/// Return the [`TextStyle`] for dialog and empty-state titles (`subheading`).
pub fn subheading_style() -> TextStyle {
    TextStyle::Name(Arc::clone(&SUBHEADING_NAME))
}

/// Return a `Geist Medium` [`FontId`] at `size` points.
pub fn medium_font(size: f32) -> FontId {
    FontId::new(size, fonts::medium_family())
}

/// Return a `Geist SemiBold` [`FontId`] at `size` points.
pub fn semibold_font(size: f32) -> FontId {
    FontId::new(size, fonts::semibold_family())
}

/// Return a `Geist Mono Medium` [`FontId`] at `size` points.
pub fn mono_medium_font(size: f32) -> FontId {
    FontId::new(size, fonts::mono_medium_family())
}

/// Theme choice for the window.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThemePreference {
    /// Follow the theme of the operating system.
    #[default]
    System,
    /// Force Dark Mode (Graphite Slate and Signal Teal).
    Dark,
    /// Force Light Mode (Alabaster Slate and Signal Teal).
    Light,
}

impl ThemePreference {
    /// Return the next preference in the cycle: `System`, `Dark`, `Light`, `System`.
    pub const fn next(self) -> Self {
        match self {
            Self::System => Self::Dark,
            Self::Dark => Self::Light,
            Self::Light => Self::System,
        }
    }

    /// Return the short button label for this preference.
    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    /// Return the hover tooltip text for this preference.
    pub const fn tooltip(self) -> &'static str {
        match self {
            Self::System => "Theme: System. Click to change to Dark.",
            Self::Dark => "Theme: Dark. Click to change to Light.",
            Self::Light => "Theme: Light. Click to change to System.",
        }
    }

    /// Convert this preference to an [`egui::ThemePreference`].
    pub const fn to_egui(self) -> egui::ThemePreference {
        match self {
            Self::System => egui::ThemePreference::System,
            Self::Dark => egui::ThemePreference::Dark,
            Self::Light => egui::ThemePreference::Light,
        }
    }

    /// Convert an [`egui::ThemePreference`] to this preference type.
    pub const fn from_egui(pref: egui::ThemePreference) -> Self {
        match pref {
            egui::ThemePreference::System => Self::System,
            egui::ThemePreference::Dark => Self::Dark,
            egui::ThemePreference::Light => Self::Light,
        }
    }

    /// Apply this preference to `ctx`.
    ///
    /// This method updates the native window titlebar. It also requests a repaint.
    pub fn apply(self, ctx: &egui::Context) {
        ctx.options_mut(|opt| {
            opt.sync_window_theme = true;
        });
        ctx.set_theme(self.to_egui());
        ctx.request_repaint();
    }
}

impl From<ThemePreference> for egui::ThemePreference {
    fn from(value: ThemePreference) -> Self {
        value.to_egui()
    }
}

impl From<egui::ThemePreference> for ThemePreference {
    fn from(value: egui::ThemePreference) -> Self {
        Self::from_egui(value)
    }
}

/// Read the active [`ThemePreference`] from `ctx`.
pub fn current_preference(ctx: &egui::Context) -> ThemePreference {
    ctx.options(|opt| ThemePreference::from_egui(opt.theme_preference))
}

/// Semantic color tokens for one window theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// Dark frame behind the 16:9 device video.
    pub video_backdrop: Color32,
    /// Single-level dark card surface over the video viewport.
    pub video_card_bg: Color32,
    /// Hairline bezel color around the cropped video rectangle and video cards.
    pub video_bezel: Color32,
    /// Mint-Teal accent color for spinners and drop frames over the dark video viewport.
    pub video_accent: Color32,
    /// Primary text over the dark video viewport.
    pub video_text_primary: Color32,
    /// Secondary text over the dark video viewport.
    pub video_text_secondary: Color32,
    /// Muted text over the dark video viewport.
    pub video_text_muted: Color32,
    /// Translucent overlay over the video for a file drag.
    pub drop_overlay_scrim: Color32,
    /// Translucent backdrop behind a modal dialog.
    pub modal_backdrop: Color32,

    /// Base canvas for the token and devices screens.
    pub app_bg: Color32,
    /// Elevated surface for the side inspector and bottom status bar.
    pub panel_bg: Color32,
    /// Single-level surface for cards, modals, and the device table.
    pub card_bg: Color32,
    /// Recessed surface for the D-pad well.
    pub recessed_well: Color32,
    /// Recessed surface for text input fields.
    pub input_bg: Color32,

    /// Rest fill for neutral buttons and remote keys.
    pub key_fill: Color32,
    /// Hover fill for neutral buttons and remote keys.
    pub key_hover: Color32,
    /// Press fill for neutral buttons and remote keys.
    pub key_press: Color32,
    /// Background fill for neutral chips and count badges.
    pub chip_fill: Color32,

    /// Translucent 1 px hairline for section dividers and quiet borders.
    pub hairline: Color32,
    /// Solid 1 px hairline for cards, modals, inputs, and buttons.
    pub hairline_solid: Color32,
    /// Hover border color for interactive controls.
    pub border_hover: Color32,
    /// Soft card shadow color for Light Mode containers with no border.
    pub card_shadow: Color32,

    /// Rest fill for primary Signal Teal actions.
    pub primary: Color32,
    /// Hover fill for primary Signal Teal actions.
    pub primary_hover: Color32,
    /// Press fill for primary Signal Teal actions.
    pub primary_press: Color32,
    /// Foreground text and icon color on primary Signal Teal actions.
    pub on_primary: Color32,

    /// Accent text, active icon, held-key rim, and keyboard focus outline.
    pub accent_text: Color32,
    /// Soft accent fill for `Sound on`, cost pills, and outline hover states.
    pub accent_fill: Color32,
    /// Press fill for outline accent buttons.
    pub accent_press_fill: Color32,
    /// Accent border for `Attach`, `Sound on`, and active controls.
    pub accent_border: Color32,

    /// Primary text color on app, panel, and card surfaces.
    pub text_primary: Color32,
    /// Secondary text color on app, panel, and card surfaces.
    pub text_secondary: Color32,
    /// Muted text color for section headers and helper notes.
    pub text_muted: Color32,

    /// Semantic emerald foreground for `Ready` and `running`.
    pub success_fg: Color32,
    /// Semantic emerald background fill.
    pub success_bg: Color32,
    /// Semantic emerald border color.
    pub success_border: Color32,

    /// Semantic amber foreground for `pending` and foreign-run notices.
    pub warning_fg: Color32,
    /// Semantic amber background fill.
    pub warning_bg: Color32,
    /// Semantic amber border color.
    pub warning_border: Color32,

    /// Semantic crimson foreground for `Stop`, errors, and `Failed`.
    pub danger_fg: Color32,
    /// Semantic crimson rest fill.
    pub danger_bg: Color32,
    /// Semantic crimson hover fill.
    pub danger_hover: Color32,
    /// Semantic crimson press fill.
    pub danger_press: Color32,
    /// Semantic crimson border color.
    pub danger_border: Color32,

    /// Foreground text on the 5-minute warning banner for runtime.
    pub hud_warning_fg: Color32,
    /// Background fill on the 5-minute warning banner for runtime.
    pub hud_warning_bg: Color32,
}

/// Dark Mode semantic palette: Graphite Slate and Signal Teal.
pub const DARK_PALETTE: Palette = Palette {
    video_backdrop: Color32::from_rgb(0x09, 0x0B, 0x0E),
    video_card_bg: Color32::from_rgb(0x18, 0x1D, 0x25),
    video_bezel: Color32::from_rgb(0x24, 0x2B, 0x36),
    video_accent: Color32::from_rgb(0x38, 0xD9, 0xC5),
    video_text_primary: Color32::from_rgb(0xF1, 0xF5, 0xF8),
    video_text_secondary: Color32::from_rgb(0x9E, 0xA8, 0xB8),
    video_text_muted: Color32::from_rgb(0x82, 0x8E, 0x9F),
    drop_overlay_scrim: Color32::from_black_alpha(180),
    modal_backdrop: Color32::from_black_alpha(140),

    app_bg: Color32::from_rgb(0x10, 0x13, 0x18),
    panel_bg: Color32::from_rgb(0x15, 0x19, 0x20),
    card_bg: Color32::from_rgb(0x18, 0x1D, 0x25),
    recessed_well: Color32::from_rgb(0x0E, 0x12, 0x17),
    input_bg: Color32::from_rgb(0x0E, 0x12, 0x17),

    key_fill: Color32::from_rgb(0x1E, 0x24, 0x2E),
    key_hover: Color32::from_rgb(0x26, 0x2E, 0x3B),
    key_press: Color32::from_rgb(0x18, 0x1E, 0x27),
    chip_fill: Color32::from_rgb(0x1E, 0x24, 0x2E),

    hairline: Color32::from_rgba_unmultiplied_const(255, 255, 255, 20),
    hairline_solid: Color32::from_rgb(0x24, 0x2B, 0x36),
    border_hover: Color32::from_rgba_unmultiplied_const(255, 255, 255, 38),
    card_shadow: Color32::TRANSPARENT,

    primary: Color32::from_rgb(0x0B, 0x6E, 0x67),
    primary_hover: Color32::from_rgb(0x0D, 0x80, 0x77),
    primary_press: Color32::from_rgb(0x08, 0x57, 0x51),
    on_primary: Color32::WHITE,

    accent_text: Color32::from_rgb(0x38, 0xD9, 0xC5),
    accent_fill: Color32::from_rgb(0x10, 0x2A, 0x2B),
    accent_press_fill: Color32::from_rgb(0x0C, 0x21, 0x22),
    accent_border: Color32::from_rgb(0x0D, 0x80, 0x77),

    text_primary: Color32::from_rgb(0xF1, 0xF5, 0xF8),
    text_secondary: Color32::from_rgb(0x9E, 0xA8, 0xB8),
    text_muted: Color32::from_rgb(0x82, 0x8E, 0x9F),

    success_fg: Color32::from_rgb(0x4A, 0xDE, 0x80),
    success_bg: Color32::from_rgb(0x10, 0x2B, 0x20),
    success_border: Color32::from_rgb(0x1B, 0x4D, 0x38),

    warning_fg: Color32::from_rgb(0xFB, 0xBF, 0x24),
    warning_bg: Color32::from_rgb(0x2B, 0x21, 0x10),
    warning_border: Color32::from_rgb(0x5C, 0x45, 0x1C),

    danger_fg: Color32::from_rgb(0xFC, 0xA5, 0xA5),
    danger_bg: Color32::from_rgb(0x30, 0x14, 0x19),
    danger_hover: Color32::from_rgb(0x3D, 0x1A, 0x21),
    danger_press: Color32::from_rgb(0x26, 0x0F, 0x13),
    danger_border: Color32::from_rgb(0x6E, 0x26, 0x33),

    hud_warning_fg: Color32::from_rgb(0x1A, 0x14, 0x00),
    hud_warning_bg: Color32::from_rgb(0xF5, 0xB8, 0x2E),
};

/// Light Mode semantic palette: Alabaster Slate and Signal Teal.
pub const LIGHT_PALETTE: Palette = Palette {
    video_backdrop: Color32::from_rgb(0x0E, 0x11, 0x16),
    video_card_bg: Color32::from_rgb(0x18, 0x1D, 0x25),
    video_bezel: Color32::from_rgb(0x24, 0x2B, 0x36),
    video_accent: Color32::from_rgb(0x38, 0xD9, 0xC5),
    video_text_primary: Color32::from_rgb(0xF1, 0xF5, 0xF8),
    video_text_secondary: Color32::from_rgb(0x9E, 0xA8, 0xB8),
    video_text_muted: Color32::from_rgb(0x82, 0x8E, 0x9F),
    drop_overlay_scrim: Color32::from_black_alpha(180),
    modal_backdrop: Color32::from_rgba_unmultiplied_const(15, 23, 42, 80),

    app_bg: Color32::from_rgb(0xF5, 0xF7, 0xF9),
    panel_bg: Color32::from_rgb(0xED, 0xF1, 0xF5),
    card_bg: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    recessed_well: Color32::from_rgb(0xE2, 0xE8, 0xEE),
    input_bg: Color32::from_rgb(0xF8, 0xFA, 0xFB),

    key_fill: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    key_hover: Color32::from_rgb(0xF1, 0xF5, 0xF9),
    key_press: Color32::from_rgb(0xE2, 0xE8, 0xEE),
    chip_fill: Color32::from_rgb(0xE2, 0xE8, 0xEE),

    hairline: Color32::from_rgb(0xD4, 0xDC, 0xE4),
    hairline_solid: Color32::from_rgb(0xD4, 0xDC, 0xE4),
    border_hover: Color32::from_rgb(0xB8, 0xC4, 0xD0),
    card_shadow: Color32::from_rgba_unmultiplied_const(15, 23, 42, 15),

    primary: Color32::from_rgb(0x0B, 0x6E, 0x67),
    primary_hover: Color32::from_rgb(0x08, 0x57, 0x51),
    primary_press: Color32::from_rgb(0x06, 0x45, 0x40),
    on_primary: Color32::WHITE,

    accent_text: Color32::from_rgb(0x0B, 0x5E, 0x58),
    accent_fill: Color32::from_rgb(0xE4, 0xF5, 0xF3),
    accent_press_fill: Color32::from_rgb(0xCF, 0xEC, 0xE8),
    accent_border: Color32::from_rgb(0x0D, 0x80, 0x77),

    text_primary: Color32::from_rgb(0x13, 0x18, 0x20),
    text_secondary: Color32::from_rgb(0x47, 0x52, 0x64),
    text_muted: Color32::from_rgb(0x59, 0x65, 0x78),

    success_fg: Color32::from_rgb(0x15, 0x80, 0x3D),
    success_bg: Color32::from_rgb(0xDC, 0xFC, 0xE7),
    success_border: Color32::from_rgb(0x86, 0xEF, 0xAC),

    warning_fg: Color32::from_rgb(0x92, 0x40, 0x0E),
    warning_bg: Color32::from_rgb(0xFE, 0xF3, 0xC7),
    warning_border: Color32::from_rgb(0xFC, 0xD3, 0x4D),

    danger_fg: Color32::from_rgb(0xB9, 0x1C, 0x1C),
    danger_bg: Color32::from_rgb(0xFE, 0xE2, 0xE2),
    danger_hover: Color32::from_rgb(0xFC, 0xDA, 0xDA),
    danger_press: Color32::from_rgb(0xFC, 0xD0, 0xD0),
    danger_border: Color32::from_rgb(0xFC, 0xA5, 0xA5),

    hud_warning_fg: Color32::from_rgb(0x1A, 0x14, 0x00),
    hud_warning_bg: Color32::from_rgb(0xF5, 0xB8, 0x2E),
};

/// Return the semantic [`Palette`] for `theme`.
pub const fn palette(theme: egui::Theme) -> &'static Palette {
    match theme {
        egui::Theme::Dark => &DARK_PALETTE,
        egui::Theme::Light => &LIGHT_PALETTE,
    }
}

/// Return the active semantic [`Palette`] for `ctx`.
pub fn palette_for(ctx: &egui::Context) -> &'static Palette {
    palette(ctx.theme())
}

/// Semantic tone for [`status_pill`] and [`mono_status_pill`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusTone {
    /// Neutral slate pill for `shutdown`, `Stopped`, `Closed`, and counts.
    Neutral,
    /// Signal Teal pill for `USD` cost and active telemetry accents.
    Accent,
    /// Emerald pill for `Ready` and `running`.
    Success,
    /// Amber pill for `pending`, transitions, and foreign-run notices.
    Warning,
    /// Crimson pill for `Failed` and error states.
    Danger,
}

impl StatusTone {
    /// Return the semantic foreground color for `self` in `p`.
    pub const fn foreground(self, p: &Palette) -> Color32 {
        match self {
            Self::Neutral => p.text_secondary,
            Self::Accent => p.accent_text,
            Self::Success => p.success_fg,
            Self::Warning => p.warning_fg,
            Self::Danger => p.danger_fg,
        }
    }

    fn colors(self, p: &Palette) -> (Color32, Color32, Color32) {
        match self {
            Self::Neutral => (p.chip_fill, p.hairline_solid, p.text_secondary),
            Self::Accent => (p.accent_fill, p.accent_border, p.accent_text),
            Self::Success => (p.success_bg, p.success_border, p.success_fg),
            Self::Warning => (p.warning_bg, p.warning_border, p.warning_fg),
            Self::Danger => (p.danger_bg, p.danger_border, p.danger_fg),
        }
    }
}

/// Build the complete [`egui::Style`] for `theme`.
pub fn style_for(theme: egui::Theme) -> Style {
    let p = palette(theme);
    let is_dark = matches!(theme, egui::Theme::Dark);
    let mut style = theme.default_style();

    style.text_styles.insert(
        TextStyle::Heading,
        FontId::new(FONT_SIZE_HEADING, fonts::semibold_family()),
    );
    style.text_styles.insert(
        subheading_style(),
        FontId::new(FONT_SIZE_SUBHEADING, fonts::semibold_family()),
    );
    style.text_styles.insert(
        TextStyle::Body,
        FontId::new(FONT_SIZE_BODY, FontFamily::Proportional),
    );
    style.text_styles.insert(
        TextStyle::Button,
        FontId::new(FONT_SIZE_BUTTON, fonts::medium_family()),
    );
    style.text_styles.insert(
        TextStyle::Monospace,
        FontId::new(FONT_SIZE_MONOSPACE, FontFamily::Monospace),
    );
    style.text_styles.insert(
        TextStyle::Small,
        FontId::new(FONT_SIZE_SMALL, FontFamily::Proportional),
    );
    style.drag_value_text_style = TextStyle::Monospace;
    style.animation_time = INTERACTION_ANIMATION_SECS;

    style.spacing.item_spacing = vec2(SPACE_2, SPACE_2);
    style.spacing.window_margin = Margin::same(SPACE_3 as i8);
    style.spacing.menu_margin = Margin::same(SPACE_2 as i8);
    style.spacing.button_padding = vec2(SPACE_3, SPACE_1);
    style.spacing.interact_size = vec2(40.0, 24.0);
    style.spacing.slider_rail_height = 6.0;
    style.spacing.icon_spacing = SPACE_1;
    style.spacing.combo_width = 160.0;
    style.spacing.text_edit_width = 280.0;

    let visuals = &mut style.visuals;
    visuals.dark_mode = is_dark;
    visuals.panel_fill = p.panel_bg;
    visuals.window_fill = p.card_bg;
    visuals.window_stroke = Stroke::new(1.0, p.hairline_solid);
    visuals.window_corner_radius = CornerRadius::same(RADIUS_MODAL);
    visuals.window_shadow = Shadow::NONE;
    visuals.menu_corner_radius = CornerRadius::same(RADIUS_CONTROL);
    visuals.popup_shadow = Shadow::NONE;
    visuals.extreme_bg_color = p.recessed_well;
    visuals.text_edit_bg_color = Some(p.input_bg);
    visuals.faint_bg_color = if is_dark {
        Color32::from_rgba_unmultiplied_const(255, 255, 255, 8)
    } else {
        p.panel_bg
    };
    visuals.weak_text_color = Some(p.text_muted);
    visuals.hyperlink_color = p.accent_text;
    visuals.warn_fg_color = p.warning_fg;
    visuals.error_fg_color = p.danger_fg;
    visuals.slider_trailing_fill = true;
    visuals.handle_shape = HandleShape::Circle;
    visuals.interact_cursor = Some(CursorIcon::PointingHand);
    visuals.selection = Selection {
        bg_fill: p.accent_fill,
        stroke: Stroke::new(FOCUS_STROKE_WIDTH, p.accent_text),
    };
    visuals.text_cursor.stroke = Stroke::new(2.0, p.accent_text);
    visuals.ime_composition.active_underline_stroke = Stroke::new(2.0, p.accent_text);
    visuals.ime_composition.inactive_underline_stroke =
        Stroke::new(2.0, p.accent_text.linear_multiply(0.5));
    visuals.code.bg_color = p.chip_fill;
    visuals.code.corner_radius = CornerRadius::same(RADIUS_CHIP);
    visuals.widgets = Widgets {
        noninteractive: WidgetVisuals {
            bg_fill: p.panel_bg,
            weak_bg_fill: p.panel_bg,
            bg_stroke: Stroke::new(1.0, p.hairline),
            fg_stroke: Stroke::new(1.0, p.text_primary),
            corner_radius: CornerRadius::same(RADIUS_CHIP),
            expansion: 0.0,
        },
        inactive: WidgetVisuals {
            bg_fill: p.key_fill,
            weak_bg_fill: p.key_fill,
            bg_stroke: Stroke::new(1.0, p.hairline_solid),
            fg_stroke: Stroke::new(1.0, p.text_primary),
            corner_radius: CornerRadius::same(RADIUS_CONTROL),
            expansion: 0.0,
        },
        hovered: WidgetVisuals {
            bg_fill: p.key_hover,
            weak_bg_fill: p.key_hover,
            bg_stroke: Stroke::new(1.0, p.border_hover),
            fg_stroke: Stroke::new(1.5, p.text_primary),
            corner_radius: CornerRadius::same(RADIUS_CONTROL),
            expansion: 0.0,
        },
        active: WidgetVisuals {
            bg_fill: p.key_press,
            weak_bg_fill: p.key_press,
            bg_stroke: Stroke::new(1.0, p.accent_border),
            fg_stroke: Stroke::new(1.5, p.text_primary),
            corner_radius: CornerRadius::same(RADIUS_CONTROL),
            expansion: 0.0,
        },
        open: WidgetVisuals {
            bg_fill: p.card_bg,
            weak_bg_fill: p.key_hover,
            bg_stroke: Stroke::new(1.0, p.accent_border),
            fg_stroke: Stroke::new(1.0, p.text_primary),
            corner_radius: CornerRadius::same(RADIUS_CONTROL),
            expansion: 0.0,
        },
    };

    style
}

/// Install the Dark and Light styles in `ctx`.
///
/// This function applies [`ThemePreference::System`] to `ctx`.
pub fn install(ctx: &egui::Context) {
    ctx.set_style_of(egui::Theme::Dark, style_for(egui::Theme::Dark));
    ctx.set_style_of(egui::Theme::Light, style_for(egui::Theme::Light));
    ThemePreference::System.apply(ctx);
}

/// Draw `slider` with the Signal Teal fill and a circular handle.
pub fn accent_slider(ui: &mut Ui, slider: egui::Slider<'_>) -> Response {
    let p = palette_for(ui.ctx());
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 18.0;
        let visuals = ui.visuals_mut();
        let is_dark = visuals.dark_mode;
        visuals.slider_trailing_fill = true;
        visuals.handle_shape = HandleShape::Circle;
        let accent_fill = if is_dark { p.accent_text } else { p.primary };
        let selection_fg = if is_dark {
            p.video_backdrop
        } else {
            p.on_primary
        };
        visuals.selection.bg_fill = accent_fill;
        visuals.selection.stroke = Stroke::new(FOCUS_STROKE_WIDTH, selection_fg);
        let rail_bg = if is_dark {
            p.key_hover
        } else {
            p.hairline_solid
        };
        let handle_fill = if is_dark { p.text_primary } else { p.card_bg };
        visuals.widgets.noninteractive.bg_fill = handle_fill;
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.5, accent_fill);
        visuals.widgets.inactive.bg_fill = rail_bg;
        visuals.widgets.hovered.bg_fill = handle_fill;
        visuals.widgets.active.bg_fill = handle_fill;
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.5, accent_fill);
        visuals.widgets.hovered.fg_stroke = Stroke::new(2.0, accent_fill);
        visuals.widgets.active.fg_stroke = Stroke::new(2.0, accent_fill);
        ui.add(slider)
    })
    .inner
}

/// Draw a horizontal Signal Teal volume slider with a solid circular handle.
pub fn volume_slider(ui: &mut Ui, value: &mut u8, range: RangeInclusive<u8>) -> Response {
    let response = accent_slider(
        ui,
        egui::Slider::new(value, range.clone()).show_value(false),
    );
    let resting = ui.is_enabled()
        && !response.hovered()
        && !response.is_pointer_button_down_on()
        && !response.has_focus()
        && !response.highlighted();
    if resting && ui.is_rect_visible(response.rect) {
        let p = palette_for(ui.ctx());
        let is_dark = ui.visuals().dark_mode;
        let accent_fill = if is_dark { p.accent_text } else { p.primary };
        let handle_fill = if is_dark { p.text_primary } else { p.card_bg };
        let radius = response.rect.height() / 2.5;
        let start = f32::from(*range.start());
        let end = f32::from(*range.end());
        let span = end - start;
        let normalized = if span.abs() <= f32::EPSILON {
            0.5
        } else {
            ((f32::from(*value) - start) / span).clamp(0.0, 1.0)
        };
        let left = response.rect.left() + radius;
        let right = response.rect.right() - radius;
        let center_x = egui::lerp(left..=right, normalized);
        let center = pos2(center_x, response.rect.center().y);
        ui.painter()
            .circle(center, radius, handle_fill, Stroke::new(1.5, accent_fill));
    }
    response
}

/// Blend `off` and `on` with a smooth transition.
///
/// When `active` is `true`, the color moves to `on`. When `active` is `false`, it moves to `off`.
pub fn animate_color(
    ctx: &egui::Context,
    id: Id,
    active: bool,
    off: Color32,
    on: Color32,
) -> Color32 {
    let factor = ctx.animate_bool_responsive(id, active);
    off.lerp_to_gamma(on, factor)
}

/// Blend `rest`, `hover`, and `press` fills with smooth transitions.
pub fn animate_hover_press(
    ctx: &egui::Context,
    id: Id,
    hovered: bool,
    pressed: bool,
    rest: Color32,
    hover: Color32,
    press: Color32,
) -> Color32 {
    let hover_t = ctx.animate_bool_responsive(id.with("hover"), hovered || pressed);
    let press_t = ctx.animate_bool_responsive(id.with("press"), pressed);
    let base = rest.lerp_to_gamma(hover, hover_t);
    base.lerp_to_gamma(press, press_t)
}

/// Visual style option for window buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    /// Solid Signal Teal primary action.
    Primary,
    /// Neutral slate secondary action.
    Secondary,
    /// Teal-outlined accent action.
    OutlineAccent,
    /// Crimson destructive action.
    Danger,
}

#[derive(Clone, Copy)]
struct ButtonColors {
    fill_rest: Color32,
    fill_hover: Color32,
    fill_press: Color32,
    stroke_rest: Stroke,
    stroke_hover: Stroke,
    stroke_press: Stroke,
    focus_ring: Color32,
    text: Color32,
}

impl ButtonKind {
    fn colors(self, p: &Palette) -> ButtonColors {
        match self {
            Self::Primary => ButtonColors {
                fill_rest: p.primary,
                fill_hover: p.primary_hover,
                fill_press: p.primary_press,
                stroke_rest: Stroke::NONE,
                stroke_hover: Stroke::NONE,
                stroke_press: Stroke::NONE,
                focus_ring: p.on_primary,
                text: p.on_primary,
            },
            Self::Secondary => ButtonColors {
                fill_rest: p.key_fill,
                fill_hover: p.key_hover,
                fill_press: p.key_press,
                stroke_rest: Stroke::new(1.0, p.hairline_solid),
                stroke_hover: Stroke::new(1.0, p.border_hover),
                stroke_press: Stroke::new(1.0, p.accent_border),
                focus_ring: p.accent_text,
                text: p.text_primary,
            },
            Self::OutlineAccent => ButtonColors {
                fill_rest: Color32::TRANSPARENT,
                fill_hover: p.accent_fill,
                fill_press: p.accent_press_fill,
                stroke_rest: Stroke::new(1.0, p.accent_border),
                stroke_hover: Stroke::new(1.0, p.accent_border),
                stroke_press: Stroke::new(1.0, p.accent_text),
                focus_ring: p.accent_text,
                text: p.accent_text,
            },
            Self::Danger => ButtonColors {
                fill_rest: p.danger_bg,
                fill_hover: p.danger_hover,
                fill_press: p.danger_press,
                stroke_rest: Stroke::new(1.0, p.danger_border),
                stroke_hover: Stroke::new(1.0, p.danger_fg),
                stroke_press: Stroke::new(1.0, p.danger_fg),
                focus_ring: p.accent_text,
                text: p.danger_fg,
            },
        }
    }
}

type IconPainter<'a> = &'a dyn Fn(&Painter, Rect, Color32);

#[derive(Clone, Copy)]
enum ButtonGlyph<'a> {
    Icon(IconPainter<'a>),
    Spinner,
}

fn sanitize_dim(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn paint_styled_button(
    ui: &mut Ui,
    label: &str,
    accessible_label: &str,
    min_size: Vec2,
    colors: ButtonColors,
    leading_glyph: Option<(f32, ButtonGlyph<'_>)>,
) -> Response {
    let requested_w = sanitize_dim(min_size.x);
    let mut font_id = TextStyle::Button.resolve(ui.style());
    let mut galley = if label.is_empty() {
        None
    } else {
        Some(
            ui.painter()
                .layout_no_wrap(label.to_owned(), font_id.clone(), colors.text),
        )
    };

    let mut icon_width = leading_glyph.map_or(0.0, |(size, _)| sanitize_dim(size));
    let mut icon_gap = if icon_width > 0.0 && galley.is_some() {
        SPACE_1
    } else {
        0.0
    };
    let mut pad_x = if galley.is_some() && requested_w == 0.0 {
        BUTTON_PAD_X
    } else {
        SPACE_1
    };
    let mut text_size = galley.as_ref().map_or(Vec2::ZERO, |g| g.size());
    let mut content_w = icon_width + icon_gap + text_size.x;
    if requested_w > 0.0 && galley.is_some() && content_w + pad_x * 2.0 > requested_w {
        font_id.size = font_id.size.min(12.0);
        galley = Some(
            ui.painter()
                .layout_no_wrap(label.to_owned(), font_id, colors.text),
        );
        icon_width = icon_width.min(12.0);
        icon_gap = if icon_width > 0.0 { 3.0 } else { 0.0 };
        pad_x = 3.0;
        text_size = galley.as_ref().map_or(Vec2::ZERO, |g| g.size());
        content_w = icon_width + icon_gap + text_size.x;
    }
    let content_h = text_size.y.max(icon_width);
    let desired = vec2(
        (content_w + pad_x * 2.0).max(requested_w),
        (content_h + BUTTON_PAD_Y * 2.0).max(sanitize_dim(min_size.y)),
    );

    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    let enabled = ui.is_enabled();
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();

    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    if ui.is_rect_visible(rect) {
        let fill = animate_hover_press(
            ui.ctx(),
            response.id.with("fill"),
            hovered,
            pressed,
            colors.fill_rest,
            colors.fill_hover,
            colors.fill_press,
        );
        let stroke_color = animate_hover_press(
            ui.ctx(),
            response.id.with("stroke"),
            hovered,
            pressed,
            colors.stroke_rest.color,
            colors.stroke_hover.color,
            colors.stroke_press.color,
        );
        let stroke_width = if pressed {
            colors.stroke_press.width
        } else if hovered {
            colors.stroke_hover.width
        } else {
            colors.stroke_rest.width
        };
        let stroke = if response.has_focus() && enabled && colors.stroke_rest.width > 0.0 {
            Stroke::new(FOCUS_STROKE_WIDTH, colors.focus_ring)
        } else {
            Stroke::new(stroke_width, stroke_color)
        };

        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_CONTROL),
            fill,
            stroke,
            StrokeKind::Inside,
        );
        if response.has_focus() && enabled && colors.stroke_rest.width == 0.0 {
            let inset_rect = rect.shrink(2.0);
            if inset_rect.is_positive() {
                painter.rect_stroke(
                    inset_rect,
                    CornerRadius::same(RADIUS_CONTROL.saturating_sub(2)),
                    Stroke::new(FOCUS_STROKE_WIDTH, colors.focus_ring),
                    StrokeKind::Inside,
                );
            }
        }

        let start_x = rect.center().x - content_w * 0.5;
        if let Some((_, glyph)) = leading_glyph
            && icon_width > 0.0
        {
            let icon_rect = Rect::from_center_size(
                pos2(start_x + icon_width * 0.5, rect.center().y),
                Vec2::splat(icon_width),
            );
            match glyph {
                ButtonGlyph::Icon(paint_icon) => paint_icon(painter, icon_rect, colors.text),
                ButtonGlyph::Spinner => {
                    egui::Spinner::new()
                        .color(colors.text)
                        .paint_at(ui, icon_rect);
                }
            }
        }
        if let Some(galley) = galley {
            let text_pos = pos2(
                start_x + icon_width + icon_gap,
                rect.center().y - galley.size().y * 0.5,
            )
            .round_to_pixels(painter.pixels_per_point());
            painter.galley(text_pos, galley, colors.text);
        }
    }

    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, accessible_label));
    response
}

/// Draw a button with a vector icon and optional visible text.
///
/// Pass an empty `label` for an icon-only button. Set `accessible_label` to the button
/// name for accessibility tools.
pub fn icon_button(
    ui: &mut Ui,
    kind: ButtonKind,
    label: &str,
    accessible_label: &str,
    min_size: Vec2,
    icon_size: f32,
    paint_icon: impl Fn(&Painter, Rect, Color32),
) -> Response {
    let p = palette_for(ui.ctx());
    paint_styled_button(
        ui,
        label,
        accessible_label,
        min_size,
        kind.colors(p),
        Some((icon_size, ButtonGlyph::Icon(&paint_icon))),
    )
}

/// Draw an icon button that swaps its icon for a spinner while `busy` is `true`.
#[allow(clippy::too_many_arguments)]
pub fn busy_icon_button(
    ui: &mut Ui,
    kind: ButtonKind,
    label: &str,
    accessible_label: &str,
    min_size: Vec2,
    icon_size: f32,
    busy: bool,
    paint_icon: impl Fn(&Painter, Rect, Color32),
) -> Response {
    let p = palette_for(ui.ctx());
    let glyph = if busy {
        ButtonGlyph::Spinner
    } else {
        ButtonGlyph::Icon(&paint_icon)
    };
    paint_styled_button(
        ui,
        label,
        accessible_label,
        min_size,
        kind.colors(p),
        Some((icon_size, glyph)),
    )
}

/// Draw a primary Signal Teal button (`OK`, `Start`, `+ New device`, `Check and save`).
pub fn primary_button(ui: &mut Ui, label: &str) -> Response {
    primary_button_sized(ui, label, vec2(0.0, CONTROL_HEIGHT))
}

/// Draw a primary Signal Teal button with a minimum size.
pub fn primary_button_sized(ui: &mut Ui, label: &str, min_size: Vec2) -> Response {
    let p = palette_for(ui.ctx());
    paint_styled_button(
        ui,
        label,
        label,
        min_size,
        ButtonKind::Primary.colors(p),
        None,
    )
}

/// Draw a neutral secondary action button.
pub fn secondary_button(ui: &mut Ui, label: &str) -> Response {
    secondary_button_sized(ui, label, vec2(0.0, CONTROL_HEIGHT))
}

/// Draw a neutral secondary action button with a minimum size.
pub fn secondary_button_sized(ui: &mut Ui, label: &str, min_size: Vec2) -> Response {
    let p = palette_for(ui.ctx());
    paint_styled_button(
        ui,
        label,
        label,
        min_size,
        ButtonKind::Secondary.colors(p),
        None,
    )
}

/// Draw a teal-outlined accent button (`Attach`).
pub fn outline_accent_button(ui: &mut Ui, label: &str) -> Response {
    outline_accent_button_sized(ui, label, vec2(0.0, CONTROL_HEIGHT))
}

/// Draw a teal-outlined accent button with a minimum size.
pub fn outline_accent_button_sized(ui: &mut Ui, label: &str, min_size: Vec2) -> Response {
    let p = palette_for(ui.ctx());
    paint_styled_button(
        ui,
        label,
        label,
        min_size,
        ButtonKind::OutlineAccent.colors(p),
        None,
    )
}

/// Draw a crimson destructive action button (`Stop`, `Remove`).
pub fn danger_button(ui: &mut Ui, label: &str) -> Response {
    danger_button_sized(ui, label, vec2(0.0, CONTROL_HEIGHT))
}

/// Draw a crimson destructive action button with a minimum size.
pub fn danger_button_sized(ui: &mut Ui, label: &str, min_size: Vec2) -> Response {
    let p = palette_for(ui.ctx());
    paint_styled_button(
        ui,
        label,
        label,
        min_size,
        ButtonKind::Danger.colors(p),
        None,
    )
}

/// Draw a semantic pill badge with an optional status dot.
pub fn status_pill(ui: &mut Ui, tone: StatusTone, text: &str, with_dot: bool) -> Response {
    paint_pill(ui, tone, text, with_dot, medium_font(FONT_SIZE_SMALL))
}

/// Draw a tabular monospace semantic pill badge (`USD 0.04` or counts).
pub fn mono_status_pill(ui: &mut Ui, tone: StatusTone, text: &str, with_dot: bool) -> Response {
    paint_pill(ui, tone, text, with_dot, mono_medium_font(FONT_SIZE_SMALL))
}

fn paint_pill(
    ui: &mut Ui,
    tone: StatusTone,
    text: &str,
    with_dot: bool,
    font_id: FontId,
) -> Response {
    let p = palette_for(ui.ctx());
    let (bg, border, fg) = tone.colors(p);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font_id, fg);
    let dot_space = if with_dot {
        PILL_DOT_RADIUS * 2.0 + PILL_DOT_GAP
    } else {
        0.0
    };
    let size = vec2(
        PILL_PAD_X * 2.0 + dot_space + galley.size().x,
        (PILL_PAD_Y * 2.0 + galley.size().y).max(20.0),
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_PILL),
            bg,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
        let mut x = rect.min.x + PILL_PAD_X;
        if with_dot {
            painter.circle_filled(
                pos2(x + PILL_DOT_RADIUS, rect.center().y),
                PILL_DOT_RADIUS,
                fg,
            );
            x += dot_space;
        }
        let text_pos = pos2(x, rect.center().y - galley.size().y * 0.5)
            .round_to_pixels(painter.pixels_per_point());
        painter.galley(text_pos, galley, fg);
    }

    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), text));
    response
}

/// Draw a compact metadata chip (`stb`, `tv`, or firmware version).
pub fn chip_badge(ui: &mut Ui, text: &str, monospace: bool) -> Response {
    let p = palette_for(ui.ctx());
    let font_id = if monospace {
        FontId::new(FONT_SIZE_SMALL, FontFamily::Monospace)
    } else {
        medium_font(FONT_SIZE_SMALL)
    };
    let fg = p.text_secondary;
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font_id, fg);
    let size = vec2(
        CHIP_PAD_X * 2.0 + galley.size().x,
        (CHIP_PAD_Y * 2.0 + galley.size().y).max(18.0),
    );
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_CHIP),
            p.chip_fill,
            Stroke::new(1.0, p.hairline_solid),
            StrokeKind::Inside,
        );
        let text_pos = pos2(
            rect.min.x + CHIP_PAD_X,
            rect.center().y - galley.size().y * 0.5,
        )
        .round_to_pixels(painter.pixels_per_point());
        painter.galley(text_pos, galley, fg);
    }

    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), text));
    response
}

/// Configuration for [`remote_key_button`].
#[derive(Debug, Clone, Copy)]
pub struct RemoteKeyStyle<'a> {
    /// Visual style of the key (`Primary` for `OK`, `Danger` for `Power`, `Secondary` for other keys).
    pub kind: ButtonKind,
    /// Corner radius in logical points (`RADIUS_PILL` for circular `Power`, `RADIUS_CONTROL` for other keys).
    pub corner_radius: u8,
    /// Optional visible text label (`"OK"`, `"Back"`, or empty for an icon-only key).
    pub label: &'a str,
    /// Accessible button name for tests and assistive tools.
    pub accessible_label: &'a str,
    /// Target button size in logical points.
    pub size: Vec2,
    /// Optional vector icon and square side in logical points.
    pub icon: Option<(Icon, f32)>,
    /// `true` when the session holds this key down (`SessionView::held_keys`).
    pub held: bool,
}

/// Draw one tactile remote button with optional vector icon and held-key teal rim.
pub fn remote_key_button(ui: &mut Ui, style: RemoteKeyStyle<'_>) -> Response {
    let p = palette_for(ui.ctx());
    let colors = style.kind.colors(p);
    let desired = vec2(sanitize_dim(style.size.x), sanitize_dim(style.size.y));
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    let enabled = ui.is_enabled();
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();

    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    if ui.is_rect_visible(rect) {
        let held_t = ui
            .ctx()
            .animate_bool_responsive(response.id.with("held"), enabled && style.held);
        let base_fill = animate_hover_press(
            ui.ctx(),
            response.id.with("fill"),
            hovered,
            pressed,
            colors.fill_rest,
            colors.fill_hover,
            colors.fill_press,
        );
        let base_stroke_color = animate_hover_press(
            ui.ctx(),
            response.id.with("stroke"),
            hovered,
            pressed,
            colors.stroke_rest.color,
            colors.stroke_hover.color,
            colors.stroke_press.color,
        );
        let base_stroke_width = if pressed {
            colors.stroke_press.width
        } else if hovered {
            colors.stroke_hover.width
        } else {
            colors.stroke_rest.width
        };

        let (fill, stroke, fg, outer_rim) = match style.kind {
            ButtonKind::Primary => {
                let fill = base_fill.lerp_to_gamma(p.primary_press, held_t);
                let rim = (held_t > 0.01).then(|| {
                    Stroke::new(
                        HELD_RIM_WIDTH,
                        Color32::TRANSPARENT.lerp_to_gamma(p.accent_text, held_t),
                    )
                });
                (fill, Stroke::NONE, colors.text, rim)
            }
            ButtonKind::Secondary => {
                let fill = base_fill.lerp_to_gamma(p.accent_fill, held_t);
                let stroke_color = base_stroke_color.lerp_to_gamma(p.accent_text, held_t);
                let stroke_width =
                    base_stroke_width + (HELD_RIM_WIDTH - base_stroke_width) * held_t;
                let stroke = if held_t > 0.01 {
                    Stroke::new(stroke_width, stroke_color)
                } else if response.has_focus() && enabled {
                    Stroke::new(FOCUS_STROKE_WIDTH, colors.focus_ring)
                } else {
                    Stroke::new(base_stroke_width, base_stroke_color)
                };
                let fg = colors.text.lerp_to_gamma(p.accent_text, held_t);
                (fill, stroke, fg, None)
            }
            ButtonKind::Danger | ButtonKind::OutlineAccent => {
                let stroke_color = base_stroke_color.lerp_to_gamma(p.accent_text, held_t);
                let stroke_width =
                    base_stroke_width + (HELD_RIM_WIDTH - base_stroke_width) * held_t;
                let stroke = if held_t > 0.01 {
                    Stroke::new(stroke_width, stroke_color)
                } else if response.has_focus() && enabled {
                    Stroke::new(FOCUS_STROKE_WIDTH, colors.focus_ring)
                } else {
                    Stroke::new(base_stroke_width, base_stroke_color)
                };
                (base_fill, stroke, colors.text, None)
            }
        };

        let corner = CornerRadius::same(style.corner_radius);
        let painter = ui.painter();
        painter.rect(rect, corner, fill, stroke, StrokeKind::Inside);

        if let Some(rim_stroke) = outer_rim {
            painter.rect_stroke(rect, corner, rim_stroke, StrokeKind::Outside);
        } else if response.has_focus() && enabled && style.kind == ButtonKind::Primary {
            let inset_rect = rect.shrink(2.0);
            if inset_rect.is_positive() {
                painter.rect_stroke(
                    inset_rect,
                    CornerRadius::same(style.corner_radius.saturating_sub(2)),
                    Stroke::new(FOCUS_STROKE_WIDTH, colors.focus_ring),
                    StrokeKind::Inside,
                );
            }
        }

        let font_id = TextStyle::Button.resolve(ui.style());
        let galley = if style.label.is_empty() {
            None
        } else {
            Some(painter.layout_no_wrap(style.label.to_owned(), font_id, fg))
        };
        let text_size = galley.as_ref().map_or(Vec2::ZERO, |g| g.size());
        let icon_w = style.icon.map_or(0.0, |(_, side)| sanitize_dim(side));
        let gap = if icon_w > 0.0 && galley.is_some() {
            SPACE_1
        } else {
            0.0
        };
        let content_w = icon_w + gap + text_size.x;
        let start_x = rect.center().x - content_w * 0.5;

        if let Some((icon, _)) = style.icon
            && icon_w > 0.0
        {
            let icon_rect = Rect::from_center_size(
                pos2(start_x + icon_w * 0.5, rect.center().y),
                Vec2::splat(icon_w),
            );
            icons::paint_icon(painter, icon_rect, icon, fg);
        }
        if let Some(galley) = galley {
            let text_pos = pos2(
                start_x + icon_w + gap,
                rect.center().y - galley.size().y * 0.5,
            )
            .round_to_pixels(painter.pixels_per_point());
            painter.galley(text_pos, galley, fg);
        }
    }

    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, style.accessible_label));
    response
}

/// Draw the full-width `WINDOW AUDIO` toggle button with a left speaker icon and right dot.
pub fn sound_toggle_button(ui: &mut Ui, on: bool, label: &str, width: f32) -> Response {
    let p = palette_for(ui.ctx());
    let desired = vec2(sanitize_dim(width).max(100.0), SOUND_BUTTON_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    let enabled = ui.is_enabled();
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();

    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    if ui.is_rect_visible(rect) {
        let on_t = ui
            .ctx()
            .animate_bool_responsive(response.id.with("sound_on"), on);
        let on_hover = p.accent_fill.lerp_to_gamma(p.accent_press_fill, 0.5);
        let off_fill = animate_hover_press(
            ui.ctx(),
            response.id.with("off_fill"),
            hovered,
            pressed,
            p.key_fill,
            p.key_hover,
            p.key_press,
        );
        let on_fill = animate_hover_press(
            ui.ctx(),
            response.id.with("on_fill"),
            hovered,
            pressed,
            p.accent_fill,
            on_hover,
            p.accent_press_fill,
        );
        let fill = off_fill.lerp_to_gamma(on_fill, on_t);

        let off_border = animate_hover_press(
            ui.ctx(),
            response.id.with("off_border"),
            hovered,
            pressed,
            p.hairline_solid,
            p.border_hover,
            p.accent_border,
        );
        let border_color = off_border.lerp_to_gamma(p.accent_border, on_t);
        let stroke = if response.has_focus() && enabled {
            Stroke::new(FOCUS_STROKE_WIDTH, p.accent_text)
        } else {
            Stroke::new(1.0, border_color)
        };
        let fg = p.text_primary.lerp_to_gamma(p.accent_text, on_t);

        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_CONTROL),
            fill,
            stroke,
            StrokeKind::Inside,
        );

        let icon_side = 15.0;
        let icon_rect = Rect::from_center_size(
            pos2(rect.min.x + SPACE_3 + icon_side * 0.5, rect.center().y),
            Vec2::splat(icon_side),
        );
        let icon = if on { Icon::SoundOn } else { Icon::SoundOff };
        icons::paint_icon(painter, icon_rect, icon, fg);

        let font_id = TextStyle::Button.resolve(ui.style());
        let galley = painter.layout_no_wrap(label.to_owned(), font_id, fg);
        let text_pos = pos2(
            icon_rect.max.x + SPACE_2,
            rect.center().y - galley.size().y * 0.5,
        )
        .round_to_pixels(painter.pixels_per_point());
        painter.galley(text_pos, galley, fg);

        if on_t > 0.01 {
            let dot_color = p.accent_text.linear_multiply(on_t);
            let dot_center = pos2(rect.max.x - SPACE_3 - SOUND_DOT_RADIUS, rect.center().y);
            icons::paint_status_dot(painter, dot_center, SOUND_DOT_RADIUS, dot_color);
        }
    }

    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    response
}

/// Draw the quiet keyboard hint icon in the `REMOTE` section header.
pub fn keyboard_hint_icon(ui: &mut Ui, tooltip: &str) -> Response {
    let p = palette_for(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(vec2(20.0, 18.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let color = animate_color(
            ui.ctx(),
            response.id.with("kbd"),
            response.hovered(),
            p.text_muted,
            p.text_primary,
        );
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(15.0));
        icons::paint_icon(ui.painter(), icon_rect, Icon::Keyboard, color);
    }
    response
        .widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), "Keyboard shortcuts"));
    response.on_hover_text(tooltip)
}

/// Draw a high-contrast dismiss button inside the amber runtime warning HUD banner.
pub fn hud_warning_dismiss_button(ui: &mut Ui, label: &str, size: Vec2) -> Response {
    let p = palette_for(ui.ctx());
    let desired = vec2(
        sanitize_dim(size.x).max(48.0),
        sanitize_dim(size.y).max(24.0),
    );
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    let enabled = ui.is_enabled();
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();

    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    if ui.is_rect_visible(rect) {
        let hover_fill = p.hud_warning_bg.lerp_to_gamma(p.hud_warning_fg, 0.14);
        let fill = animate_hover_press(
            ui.ctx(),
            response.id.with("hud_fill"),
            hovered,
            pressed,
            p.hud_warning_bg,
            hover_fill,
            p.hud_warning_fg,
        );
        let text_color = if pressed {
            p.hud_warning_bg
        } else {
            p.hud_warning_fg
        };
        let stroke = if response.has_focus() && enabled {
            Stroke::new(FOCUS_STROKE_WIDTH, p.hud_warning_fg)
        } else {
            Stroke::new(1.0, p.hud_warning_fg)
        };

        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_CONTROL),
            fill,
            stroke,
            StrokeKind::Inside,
        );
        let font_id = medium_font(FONT_SIZE_SMALL + 1.0);
        let galley = painter.layout_no_wrap(label.to_owned(), font_id, text_color);
        let text_pos = pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        )
        .round_to_pixels(painter.pixels_per_point());
        painter.galley(text_pos, galley, text_color);
    }

    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    response
}

/// Return a recessed container [`Frame`] for the squircle D-pad well (`10 pt` radius).
pub fn recessed_well_frame(ctx: &egui::Context, padding: i8) -> Frame {
    let p = palette_for(ctx);
    Frame::NONE
        .fill(p.recessed_well)
        .stroke(Stroke::new(1.0, p.hairline))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::same(padding))
        .shadow(Shadow::NONE)
}

/// Return a single-elevation card [`Frame`] with a 1 px hairline border.
pub fn surface_card(ctx: &egui::Context) -> Frame {
    let p = palette_for(ctx);
    Frame::NONE
        .fill(p.card_bg)
        .stroke(Stroke::new(1.0, p.hairline_solid))
        .corner_radius(CornerRadius::same(RADIUS_CARD))
        .inner_margin(Margin::same(SPACE_4 as i8))
        .shadow(Shadow::NONE)
}

/// Return the standard [`Frame`] for modal dialogs (`20 pt` inner margin, `12 pt` radius).
pub fn modal_frame(ctx: &egui::Context) -> Frame {
    let p = palette_for(ctx);
    Frame::NONE
        .fill(p.card_bg)
        .stroke(Stroke::new(1.0, p.hairline_solid))
        .corner_radius(CornerRadius::same(RADIUS_MODAL))
        .inner_margin(Margin::same(SPACE_5 as i8))
        .shadow(Shadow::NONE)
}

/// Draw an uppercase muted section header (`11 pt`, `Geist Medium`).
pub fn section_header(ui: &mut Ui, title: &str) -> Response {
    let p = palette_for(ui.ctx());
    let upper = title.to_uppercase();
    let font_id = medium_font(FONT_SIZE_SMALL);
    let galley = ui
        .painter()
        .layout_no_wrap(upper.clone(), font_id, p.text_muted);
    let (rect, response) = ui.allocate_exact_size(galley.size(), Sense::hover());

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let text_pos = rect.min.round_to_pixels(painter.pixels_per_point());
        painter.galley(text_pos, galley, p.text_muted);
    }

    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), upper.as_str()));
    response
}

/// Draw a full-width 1 px horizontal hairline divider.
pub fn hairline_separator(ui: &mut Ui) -> Response {
    let p = palette_for(ui.ctx());
    let width = if ui.is_sizing_pass() {
        0.0
    } else {
        sanitize_dim(ui.available_size_before_wrap().x)
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());

    if ui.is_rect_visible(rect) && rect.width() > 0.0 {
        let painter = ui.painter();
        let y = painter.round_to_pixel_center(rect.center().y);
        painter.hline(rect.x_range(), y, Stroke::new(1.0, p.hairline));
    }

    response
}

/// Draw a 1 px vertical hairline divider with `height` logical points.
pub fn vertical_hairline(ui: &mut Ui, height: f32) -> Response {
    let p = palette_for(ui.ctx());
    let h = sanitize_dim(height);
    let (rect, response) = ui.allocate_exact_size(vec2(1.0, h), Sense::hover());

    if ui.is_rect_visible(rect) && rect.height() > 0.0 {
        let painter = ui.painter();
        let x = painter.round_to_pixel_center(rect.center().x);
        painter.vline(x, rect.y_range(), Stroke::new(1.0, p.hairline));
    }

    response
}

/// Draw a button with a vector icon and a label that cycles [`ThemePreference`].
pub fn theme_toggle_button(ui: &mut Ui) -> Response {
    theme_toggle_button_sized(ui, COMPACT_CONTROL_HEIGHT)
}

/// Draw a theme button with a vector icon, a label, and a custom height.
pub fn theme_toggle_button_sized(ui: &mut Ui, height: f32) -> Response {
    let pref = current_preference(ui.ctx());
    let icon = Icon::from_theme_preference(pref);
    let response = icon_button(
        ui,
        ButtonKind::Secondary,
        pref.label(),
        pref.tooltip(),
        vec2(0.0, sanitize_dim(height)),
        14.0,
        |painter, rect, color| icons::paint_icon(painter, rect, icon, color),
    )
    .on_hover_text(pref.tooltip());
    if response.clicked() {
        pref.next().apply(ui.ctx());
    }
    response
}

/// Draw a compact icon-only button that cycles [`ThemePreference`].
pub fn theme_toggle_icon_button(ui: &mut Ui) -> Response {
    let pref = current_preference(ui.ctx());
    let icon = Icon::from_theme_preference(pref);
    let response = icon_button(
        ui,
        ButtonKind::Secondary,
        "",
        pref.tooltip(),
        vec2(COMPACT_CONTROL_HEIGHT, COMPACT_CONTROL_HEIGHT),
        14.0,
        |painter, rect, color| icons::paint_icon(painter, rect, icon, color),
    )
    .on_hover_text(pref.tooltip());
    if response.clicked() {
        pref.next().apply(ui.ctx());
    }
    response
}

/// Draw a circular Signal Teal step badge for the token instructions.
pub fn step_badge(ui: &mut Ui, number: &str) -> Response {
    let p = palette_for(ui.ctx());
    let side = 22.0_f32;
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_PILL),
            p.accent_fill,
            Stroke::new(1.0, p.accent_border),
            StrokeKind::Inside,
        );
        let galley = painter.layout_no_wrap(
            number.to_owned(),
            mono_medium_font(FONT_SIZE_SMALL),
            p.accent_text,
        );
        let text_pos = pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        )
        .round_to_pixels(painter.pixels_per_point());
        painter.galley(text_pos, galley, p.accent_text);
    }

    response.widget_info(|| WidgetInfo::labeled(Role::Label, ui.is_enabled(), number));
    response
}

/// Draw a single-level semantic inline banner with wrapped text.
pub fn alert_banner(ui: &mut Ui, tone: StatusTone, text: &str) -> Response {
    let p = palette_for(ui.ctx());
    let (bg, border, fg) = tone.colors(p);
    Frame::NONE
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(RADIUS_CONTROL))
        .inner_margin(Margin::symmetric(SPACE_3 as i8, SPACE_2 as i8))
        .shadow(Shadow::NONE)
        .show(ui, |ui| {
            ui.set_min_width((ui.available_width() - 2.0).max(0.0));
            ui.add(
                egui::Label::new(
                    egui::RichText::new(text)
                        .font(FontId::new(12.5, FontFamily::Proportional))
                        .color(fg),
                )
                .wrap(),
            );
        })
        .response
}

/// Responses from [`secret_input`].
pub struct SecretInputOutput {
    /// Response of the single-line secret `TextEdit`.
    pub input: Response,
    /// Response of the inline show-or-hide eye toggle button.
    pub toggle: Response,
    /// Outer rectangle of the unified recessed input frame.
    pub frame_rect: Rect,
}

/// Draw a recessed, bordered secret input field with an inline show-or-hide eye toggle.
pub fn secret_input(
    ui: &mut Ui,
    id: Id,
    value: &mut String,
    visible: &mut bool,
    hint: &str,
    width: f32,
) -> SecretInputOutput {
    let p = palette_for(ui.ctx());
    let total_w = sanitize_dim(width).max(120.0);
    let total_h = 38.0_f32;
    let pad_left = SPACE_3;
    let pad_right = 5.0_f32;
    let eye_side = COMPACT_CONTROL_HEIGHT;
    let inner_gap = SPACE_2;
    let edit_w = (total_w - pad_left - pad_right - eye_side - inner_gap).max(40.0);
    let enabled = ui.is_enabled();

    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let inner = ui.allocate_ui_with_layout(
        vec2(total_w, total_h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(pad_left);
            let input = ui
                .allocate_ui_with_layout(
                    vec2(edit_w, total_h - SPACE_2),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(
                            egui::TextEdit::singleline(value)
                                .id(id)
                                .password(!*visible)
                                .frame(Frame::NONE)
                                .hint_text(egui::RichText::new(hint).color(p.text_muted))
                                .desired_width(edit_w)
                                .min_size(vec2(edit_w, total_h - SPACE_2))
                                .align(egui::Align2::LEFT_CENTER),
                        )
                    },
                )
                .inner;

            ui.add_space(inner_gap);

            let (eye_rect, eye_resp) =
                ui.allocate_exact_size(Vec2::splat(eye_side), Sense::click());
            let eye_hovered = enabled && eye_resp.hovered();
            let eye_pressed = enabled && eye_resp.is_pointer_button_down_on();
            if eye_hovered {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if ui.is_rect_visible(eye_rect) {
                let eye_fill = animate_hover_press(
                    ui.ctx(),
                    eye_resp.id.with("eye_fill"),
                    eye_hovered,
                    eye_pressed,
                    Color32::TRANSPARENT,
                    p.key_hover,
                    p.key_press,
                );
                let eye_stroke = if eye_resp.has_focus() && enabled {
                    Stroke::new(FOCUS_STROKE_WIDTH, p.accent_text)
                } else {
                    Stroke::NONE
                };
                ui.painter().rect(
                    eye_rect,
                    CornerRadius::same(RADIUS_CHIP),
                    eye_fill,
                    eye_stroke,
                    StrokeKind::Inside,
                );
                let icon_color = animate_color(
                    ui.ctx(),
                    eye_resp.id.with("eye_fg"),
                    eye_hovered,
                    p.text_secondary,
                    p.text_primary,
                );
                let icon = if *visible { Icon::EyeOff } else { Icon::Eye };
                let glyph_rect = Rect::from_center_size(eye_rect.center(), Vec2::splat(15.0));
                icons::paint_icon(ui.painter(), glyph_rect, icon, icon_color);
            }
            let toggle_tip = if *visible { "Hide token" } else { "Show token" };
            eye_resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, toggle_tip));
            let toggle = eye_resp.on_hover_text(toggle_tip);
            if enabled && toggle.clicked() {
                *visible = !*visible;
            }
            ui.add_space(pad_right);
            (input, toggle)
        },
    );

    let frame_rect = inner.response.rect;
    let (input, toggle) = inner.inner;
    let pointer_in_box = enabled && !toggle.hovered() && ui.rect_contains_pointer(frame_rect);
    if pointer_in_box {
        ui.ctx().set_cursor_icon(CursorIcon::Text);
        if !input.has_focus() && ui.input(|i| i.pointer.primary_clicked()) {
            ui.memory_mut(|m| m.request_focus(input.id));
        }
    }
    if ui.is_rect_visible(frame_rect) {
        let focused = enabled && input.has_focus();
        let hovered = enabled && (pointer_in_box || input.hovered() || toggle.hovered());
        let stroke = if focused {
            Stroke::new(FOCUS_STROKE_WIDTH, p.accent_text)
        } else {
            let border = animate_color(
                ui.ctx(),
                id.with("secret_border"),
                hovered,
                p.hairline_solid,
                p.border_hover,
            );
            Stroke::new(1.0, border)
        };
        ui.painter().set(
            bg_idx,
            egui::Shape::Rect(egui::epaint::RectShape::new(
                frame_rect,
                CornerRadius::same(RADIUS_CONTROL),
                p.input_bg,
                stroke,
                StrokeKind::Inside,
            )),
        );
    }

    SecretInputOutput {
        input,
        toggle,
        frame_rect,
    }
}

/// Draw a recessed, bordered single-line text input field.
pub fn text_input(ui: &mut Ui, id: Id, value: &mut String, hint: &str, width: f32) -> Response {
    let p = palette_for(ui.ctx());
    let total_w = sanitize_dim(width).max(80.0);
    let total_h = CONTROL_HEIGHT;
    let pad_x = SPACE_3;
    let edit_w = (total_w - pad_x * 2.0).max(40.0);
    let enabled = ui.is_enabled();

    let bg_idx = ui.painter().add(egui::Shape::Noop);
    let inner = ui.allocate_ui_with_layout(
        vec2(total_w, total_h),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(pad_x);
            let input = ui
                .allocate_ui_with_layout(
                    vec2(edit_w, total_h - SPACE_1),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(
                            egui::TextEdit::singleline(value)
                                .id(id)
                                .frame(Frame::NONE)
                                .hint_text(egui::RichText::new(hint).color(p.text_muted))
                                .desired_width(edit_w)
                                .min_size(vec2(edit_w, total_h - SPACE_1))
                                .align(egui::Align2::LEFT_CENTER),
                        )
                    },
                )
                .inner;
            ui.add_space(pad_x);
            input
        },
    );

    let frame_rect = inner.response.rect;
    let input = inner.inner;
    let pointer_in_box = enabled && ui.rect_contains_pointer(frame_rect);
    if pointer_in_box {
        ui.ctx().set_cursor_icon(CursorIcon::Text);
        if !input.has_focus() && ui.input(|i| i.pointer.primary_clicked()) {
            ui.memory_mut(|m| m.request_focus(input.id));
        }
    }
    if ui.is_rect_visible(frame_rect) {
        let focused = enabled && input.has_focus();
        let hovered = enabled && (pointer_in_box || input.hovered());
        let stroke = if focused {
            Stroke::new(FOCUS_STROKE_WIDTH, p.accent_text)
        } else {
            let border = animate_color(
                ui.ctx(),
                id.with("text_input_border"),
                hovered,
                p.hairline_solid,
                p.border_hover,
            );
            Stroke::new(1.0, border)
        };
        ui.painter().set(
            bg_idx,
            egui::Shape::Rect(egui::epaint::RectShape::new(
                frame_rect,
                CornerRadius::same(RADIUS_CONTROL),
                p.input_bg,
                stroke,
                StrokeKind::Inside,
            )),
        );
    }

    input
}

/// Draw a radio option button for short segmented choices (`stb`, `tv`).
pub fn segmented_option(ui: &mut Ui, label: &str, selected: bool, min_size: Vec2) -> Response {
    let p = palette_for(ui.ctx());
    let font_id = TextStyle::Button.resolve(ui.style());
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font_id, Color32::PLACEHOLDER);
    let desired = vec2(
        (galley.size().x + BUTTON_PAD_X * 2.0).max(sanitize_dim(min_size.x)),
        (galley.size().y + BUTTON_PAD_Y * 2.0).max(sanitize_dim(min_size.y)),
    );

    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    let enabled = ui.is_enabled();
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();

    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    if ui.is_rect_visible(rect) {
        let sel_t = ui
            .ctx()
            .animate_bool_responsive(response.id.with("seg_sel"), selected);
        let off_fill = animate_hover_press(
            ui.ctx(),
            response.id.with("seg_off_fill"),
            hovered,
            pressed,
            p.key_fill,
            p.key_hover,
            p.key_press,
        );
        let on_hover = p.accent_fill.lerp_to_gamma(p.accent_press_fill, 0.5);
        let on_fill = animate_hover_press(
            ui.ctx(),
            response.id.with("seg_on_fill"),
            hovered,
            pressed,
            p.accent_fill,
            on_hover,
            p.accent_press_fill,
        );
        let fill = off_fill.lerp_to_gamma(on_fill, sel_t);

        let off_border = animate_hover_press(
            ui.ctx(),
            response.id.with("seg_off_border"),
            hovered,
            pressed,
            p.hairline_solid,
            p.border_hover,
            p.accent_border,
        );
        let border_color = off_border.lerp_to_gamma(p.accent_border, sel_t);
        let stroke = if response.has_focus() && enabled {
            Stroke::new(FOCUS_STROKE_WIDTH, p.accent_text)
        } else {
            Stroke::new(1.0, border_color)
        };
        let fg = p.text_primary.lerp_to_gamma(p.accent_text, sel_t);

        let painter = ui.painter();
        painter.rect(
            rect,
            CornerRadius::same(RADIUS_CONTROL),
            fill,
            stroke,
            StrokeKind::Inside,
        );
        let text_pos = pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        )
        .round_to_pixels(painter.pixels_per_point());
        painter.galley(text_pos, galley, fg);
    }

    response.widget_info(|| WidgetInfo::selected(Role::RadioButton, enabled, selected, label));
    response
}

#[cfg(test)]
mod tests {
    use eframe::egui::{self, Color32, RawInput, Shadow, Stroke, Theme, ViewportCommand};

    use super::*;

    fn srgb_channel_to_linear(channel: u8) -> f64 {
        let s = f64::from(channel) / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }

    fn relative_luminance(color: Color32) -> f64 {
        let r = srgb_channel_to_linear(color.r());
        let g = srgb_channel_to_linear(color.g());
        let b = srgb_channel_to_linear(color.b());
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    fn contrast_ratio(fg: Color32, bg: Color32) -> f64 {
        let l1 = relative_luminance(fg);
        let l2 = relative_luminance(bg);
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    fn assert_contrast(name: &str, fg: Color32, bg: Color32, min_ratio: f64) {
        let ratio = contrast_ratio(fg, bg);
        assert!(
            ratio >= min_ratio,
            "{name} contrast {ratio:.2}:1 is below {min_ratio:.2}:1"
        );
    }

    #[test]
    fn dark_palette_meets_wcag_contrast_targets() {
        let p = &DARK_PALETTE;
        assert_contrast("dark primary on app_bg", p.text_primary, p.app_bg, 7.0);
        assert_contrast("dark primary on panel_bg", p.text_primary, p.panel_bg, 7.0);
        assert_contrast("dark primary on card_bg", p.text_primary, p.card_bg, 7.0);
        assert_contrast(
            "dark primary on recessed_well",
            p.text_primary,
            p.recessed_well,
            7.0,
        );
        assert_contrast("dark primary on input_bg", p.text_primary, p.input_bg, 7.0);
        assert_contrast("dark primary on key_fill", p.text_primary, p.key_fill, 7.0);
        assert_contrast(
            "dark primary on key_hover",
            p.text_primary,
            p.key_hover,
            7.0,
        );
        assert_contrast(
            "dark primary on key_press",
            p.text_primary,
            p.key_press,
            7.0,
        );

        assert_contrast(
            "dark secondary on panel_bg",
            p.text_secondary,
            p.panel_bg,
            7.0,
        );
        assert_contrast(
            "dark secondary on card_bg",
            p.text_secondary,
            p.card_bg,
            7.0,
        );
        assert_contrast(
            "dark secondary on chip_fill",
            p.text_secondary,
            p.chip_fill,
            4.5,
        );
        assert_contrast("dark muted on panel_bg", p.text_muted, p.panel_bg, 4.5);
        assert_contrast("dark muted on card_bg", p.text_muted, p.card_bg, 4.5);
        assert_contrast("dark muted on input_bg", p.text_muted, p.input_bg, 4.5);

        assert_contrast("dark on_primary rest", p.on_primary, p.primary, 4.5);
        assert_contrast("dark on_primary hover", p.on_primary, p.primary_hover, 4.5);
        assert_contrast("dark on_primary press", p.on_primary, p.primary_press, 7.0);

        assert_contrast("dark accent on panel_bg", p.accent_text, p.panel_bg, 7.0);
        assert_contrast("dark accent on card_bg", p.accent_text, p.card_bg, 7.0);
        assert_contrast(
            "dark accent on accent_fill",
            p.accent_text,
            p.accent_fill,
            7.0,
        );
        assert_contrast(
            "dark accent on accent_press_fill",
            p.accent_text,
            p.accent_press_fill,
            7.0,
        );

        assert_contrast("dark success pill", p.success_fg, p.success_bg, 7.0);
        assert_contrast("dark warning pill", p.warning_fg, p.warning_bg, 7.0);
        assert_contrast("dark danger rest", p.danger_fg, p.danger_bg, 7.0);
        assert_contrast("dark danger hover", p.danger_fg, p.danger_hover, 7.0);
        assert_contrast("dark danger press", p.danger_fg, p.danger_press, 7.0);
        assert_contrast("dark danger on panel_bg", p.danger_fg, p.panel_bg, 7.0);
        assert_contrast("dark danger on card_bg", p.danger_fg, p.card_bg, 7.0);

        assert_contrast("dark HUD warning", p.hud_warning_fg, p.hud_warning_bg, 7.0);
        assert_contrast(
            "dark video primary",
            p.video_text_primary,
            p.video_backdrop,
            7.0,
        );
        assert_contrast(
            "dark video secondary",
            p.video_text_secondary,
            p.video_backdrop,
            7.0,
        );
        assert_contrast(
            "dark video muted",
            p.video_text_muted,
            p.video_backdrop,
            4.5,
        );
        assert_contrast(
            "dark video primary on card",
            p.video_text_primary,
            p.video_card_bg,
            7.0,
        );
        assert_contrast(
            "dark video secondary on card",
            p.video_text_secondary,
            p.video_card_bg,
            7.0,
        );
        assert_contrast(
            "dark video muted on card",
            p.video_text_muted,
            p.video_card_bg,
            4.5,
        );
        assert_contrast(
            "dark video accent on card",
            p.video_accent,
            p.video_card_bg,
            7.0,
        );
    }

    #[test]
    fn light_palette_meets_wcag_contrast_targets() {
        let p = &LIGHT_PALETTE;
        assert_contrast("light primary on app_bg", p.text_primary, p.app_bg, 7.0);
        assert_contrast("light primary on panel_bg", p.text_primary, p.panel_bg, 7.0);
        assert_contrast("light primary on card_bg", p.text_primary, p.card_bg, 7.0);
        assert_contrast(
            "light primary on recessed_well",
            p.text_primary,
            p.recessed_well,
            7.0,
        );
        assert_contrast("light primary on input_bg", p.text_primary, p.input_bg, 7.0);
        assert_contrast("light primary on key_fill", p.text_primary, p.key_fill, 7.0);
        assert_contrast(
            "light primary on key_hover",
            p.text_primary,
            p.key_hover,
            7.0,
        );
        assert_contrast(
            "light primary on key_press",
            p.text_primary,
            p.key_press,
            7.0,
        );

        assert_contrast(
            "light secondary on card_bg",
            p.text_secondary,
            p.card_bg,
            7.0,
        );
        assert_contrast(
            "light secondary on panel_bg",
            p.text_secondary,
            p.panel_bg,
            4.5,
        );
        assert_contrast(
            "light secondary on chip_fill",
            p.text_secondary,
            p.chip_fill,
            4.5,
        );
        assert_contrast("light muted on card_bg", p.text_muted, p.card_bg, 4.5);
        assert_contrast("light muted on panel_bg", p.text_muted, p.panel_bg, 4.5);
        assert_contrast("light muted on input_bg", p.text_muted, p.input_bg, 4.5);

        assert_contrast("light on_primary rest", p.on_primary, p.primary, 4.5);
        assert_contrast("light on_primary hover", p.on_primary, p.primary_hover, 7.0);
        assert_contrast("light on_primary press", p.on_primary, p.primary_press, 7.0);

        assert_contrast("light accent on card_bg", p.accent_text, p.card_bg, 7.0);
        assert_contrast("light accent on panel_bg", p.accent_text, p.panel_bg, 4.5);
        assert_contrast(
            "light accent on accent_fill",
            p.accent_text,
            p.accent_fill,
            4.5,
        );
        assert_contrast(
            "light accent on accent_press_fill",
            p.accent_text,
            p.accent_press_fill,
            4.5,
        );

        assert_contrast("light success pill", p.success_fg, p.success_bg, 4.5);
        assert_contrast("light warning pill", p.warning_fg, p.warning_bg, 4.5);
        assert_contrast("light danger rest", p.danger_fg, p.danger_bg, 4.5);
        assert_contrast("light danger hover", p.danger_fg, p.danger_hover, 4.5);
        assert_contrast("light danger press", p.danger_fg, p.danger_press, 4.5);
        assert_contrast("light danger on panel_bg", p.danger_fg, p.panel_bg, 4.5);
        assert_contrast("light danger on card_bg", p.danger_fg, p.card_bg, 4.5);

        assert_contrast("light HUD warning", p.hud_warning_fg, p.hud_warning_bg, 7.0);
        assert_contrast(
            "light video primary",
            p.video_text_primary,
            p.video_backdrop,
            7.0,
        );
        assert_contrast(
            "light video secondary",
            p.video_text_secondary,
            p.video_backdrop,
            7.0,
        );
        assert_contrast(
            "light video muted",
            p.video_text_muted,
            p.video_backdrop,
            4.5,
        );
        assert_contrast(
            "light video primary on card",
            p.video_text_primary,
            p.video_card_bg,
            7.0,
        );
        assert_contrast(
            "light video secondary on card",
            p.video_text_secondary,
            p.video_card_bg,
            7.0,
        );
        assert_contrast(
            "light video muted on card",
            p.video_text_muted,
            p.video_card_bg,
            4.5,
        );
        assert_contrast(
            "light video accent on card",
            p.video_accent,
            p.video_card_bg,
            7.0,
        );
    }

    #[test]
    fn theme_preference_cycles_and_syncs_window_theme() {
        assert_eq!(ThemePreference::default(), ThemePreference::System);
        assert_eq!(ThemePreference::System.next(), ThemePreference::Dark);
        assert_eq!(ThemePreference::Dark.next(), ThemePreference::Light);
        assert_eq!(ThemePreference::Light.next(), ThemePreference::System);

        assert_eq!(ThemePreference::System.label(), "System");
        assert_eq!(ThemePreference::Dark.label(), "Dark");
        assert_eq!(ThemePreference::Light.label(), "Light");

        let ctx = egui::Context::default();
        install(&ctx);
        assert_eq!(current_preference(&ctx), ThemePreference::System);

        for (pref, expected_theme, expected_cmd) in [
            (ThemePreference::Dark, Theme::Dark, egui::SystemTheme::Dark),
            (
                ThemePreference::Light,
                Theme::Light,
                egui::SystemTheme::Light,
            ),
            (
                ThemePreference::System,
                Theme::Dark,
                egui::SystemTheme::SystemDefault,
            ),
        ] {
            pref.apply(&ctx);
            assert_eq!(current_preference(&ctx), pref);
            assert_eq!(ctx.theme(), expected_theme);
            assert_eq!(palette_for(&ctx), palette(expected_theme));

            let mut output = ctx.run_ui(RawInput::default(), |_ui| {});
            let commands = &output
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .expect("root viewport output must exist")
                .commands;
            assert!(
                commands
                    .iter()
                    .any(|cmd| *cmd == ViewportCommand::SetTheme(expected_cmd)),
                "preference {pref:?} must emit SetTheme({expected_cmd:?}), got {commands:?}"
            );
            output.textures_delta.clear();
        }

        // The System preference follows the system theme from RawInput.
        let mut raw = RawInput {
            system_theme: Some(Theme::Light),
            ..RawInput::default()
        };
        let mut output = ctx.run_ui(raw.clone(), |ui| {
            assert_eq!(ui.ctx().theme(), Theme::Light);
            assert_eq!(palette_for(ui.ctx()), &LIGHT_PALETTE);
        });
        output.textures_delta.clear();

        raw.system_theme = Some(Theme::Dark);
        let mut output = ctx.run_ui(raw, |ui| {
            assert_eq!(ui.ctx().theme(), Theme::Dark);
            assert_eq!(palette_for(ui.ctx()), &DARK_PALETTE);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn install_registers_dark_and_light_styles_with_scale_and_controls() {
        let ctx = egui::Context::default();
        fonts::install(&ctx);
        install(&ctx);

        for theme in [Theme::Dark, Theme::Light] {
            let style = ctx.style_of(theme);
            let p = palette(theme);

            assert_eq!(style.visuals.dark_mode, theme == Theme::Dark);
            assert_eq!(style.visuals.panel_fill, p.panel_bg);
            assert_eq!(style.visuals.window_fill, p.card_bg);
            assert_eq!(style.visuals.text_edit_bg_color, Some(p.input_bg));
            assert_eq!(style.visuals.text_cursor.stroke.color, p.accent_text);
            assert_eq!(
                style.visuals.ime_composition.active_underline_stroke.color,
                p.accent_text
            );
            assert_eq!(style.visuals.code.bg_color, p.chip_fill);
            assert_eq!(
                style.visuals.code.corner_radius,
                CornerRadius::same(RADIUS_CHIP)
            );
            assert_contrast(
                "text cursor on input_bg",
                style.visuals.text_cursor.stroke.color,
                p.input_bg,
                7.0,
            );
            assert!(style.visuals.slider_trailing_fill);
            assert_eq!(style.visuals.handle_shape, HandleShape::Circle);
            assert_eq!(
                style.visuals.interact_cursor,
                Some(CursorIcon::PointingHand)
            );
            assert!((0.12..=0.18).contains(&style.animation_time));

            assert_eq!(
                style.text_styles.get(&TextStyle::Heading),
                Some(&FontId::new(FONT_SIZE_HEADING, fonts::semibold_family()))
            );
            assert_eq!(
                style.text_styles.get(&subheading_style()),
                Some(&FontId::new(FONT_SIZE_SUBHEADING, fonts::semibold_family()))
            );
            assert_eq!(
                style.text_styles.get(&TextStyle::Body),
                Some(&FontId::new(FONT_SIZE_BODY, FontFamily::Proportional))
            );
            assert_eq!(
                style.text_styles.get(&TextStyle::Button),
                Some(&FontId::new(FONT_SIZE_BUTTON, fonts::medium_family()))
            );
            assert_eq!(
                style.text_styles.get(&TextStyle::Monospace),
                Some(&FontId::new(FONT_SIZE_MONOSPACE, FontFamily::Monospace))
            );
            assert_eq!(
                style.text_styles.get(&TextStyle::Small),
                Some(&FontId::new(FONT_SIZE_SMALL, FontFamily::Proportional))
            );

            for widget in [
                style.visuals.widgets.noninteractive,
                style.visuals.widgets.inactive,
                style.visuals.widgets.hovered,
                style.visuals.widgets.active,
                style.visuals.widgets.open,
            ] {
                assert_eq!(widget.expansion, 0.0);
            }
        }
    }

    #[test]
    fn frames_use_single_elevation_and_all_primitives_render_in_both_themes() {
        let ctx = egui::Context::default();
        fonts::install(&ctx);
        install(&ctx);

        for pref in [ThemePreference::Dark, ThemePreference::Light] {
            pref.apply(&ctx);
            let card = surface_card(&ctx);
            assert_eq!(card.shadow, Shadow::NONE);
            assert_ne!(card.stroke, Stroke::NONE);

            let modal = modal_frame(&ctx);
            assert_eq!(modal.shadow, Shadow::NONE);
            assert_ne!(modal.stroke, Stroke::NONE);
            assert_eq!(modal.inner_margin, Margin::same(SPACE_5 as i8));
            assert_eq!(modal.corner_radius, CornerRadius::same(RADIUS_MODAL));

            let mut output = ctx.run_ui(RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    surface_card(ui.ctx()).show(ui, |ui| {
                        let header = section_header(ui, "Remote");
                        assert!(header.rect.width() > 0.0 && header.rect.height() > 0.0);

                        let sep = hairline_separator(ui);
                        assert_eq!(sep.rect.height(), 1.0);

                        let vsep = vertical_hairline(ui, 16.0);
                        assert_eq!(vsep.rect.width(), 1.0);
                        assert_eq!(vsep.rect.height(), 16.0);

                        let primary = primary_button(ui, "Check and save");
                        assert_eq!(primary.rect.height(), CONTROL_HEIGHT);

                        let secondary = secondary_button(ui, "Refresh");
                        assert_eq!(secondary.rect.height(), CONTROL_HEIGHT);

                        let outline = outline_accent_button(ui, "Attach");
                        assert_eq!(outline.rect.height(), CONTROL_HEIGHT);

                        let danger = danger_button(ui, "Stop");
                        assert_eq!(danger.rect.height(), CONTROL_HEIGHT);

                        let empty_btn = secondary_button(ui, "");
                        assert_eq!(empty_btn.rect.height(), CONTROL_HEIGHT);

                        ui.add_enabled_ui(false, |ui| {
                            let disabled = primary_button(ui, "Disabled");
                            assert!(!disabled.clicked());
                        });

                        for tone in [
                            StatusTone::Neutral,
                            StatusTone::Accent,
                            StatusTone::Success,
                            StatusTone::Warning,
                            StatusTone::Danger,
                        ] {
                            let pill = status_pill(ui, tone, "Ready", true);
                            assert!(pill.rect.width() > 0.0 && pill.rect.height() == 20.0);
                            let mono = mono_status_pill(ui, tone, "USD 0.04", false);
                            assert!(mono.rect.width() > 0.0 && mono.rect.height() == 20.0);
                        }

                        let stb = chip_badge(ui, "stb", false);
                        assert!(stb.rect.width() > 0.0 && stb.rect.height() == 18.0);
                        let fw = chip_badge(ui, "v16.1.4", true);
                        assert!(fw.rect.width() > 0.0 && fw.rect.height() == 18.0);

                        let toggle = theme_toggle_button(ui);
                        assert!(
                            toggle.rect.width() > 0.0
                                && toggle.rect.height() == COMPACT_CONTROL_HEIGHT
                        );

                        let compact_toggle = theme_toggle_icon_button(ui);
                        assert_eq!(
                            compact_toggle.rect.size(),
                            vec2(COMPACT_CONTROL_HEIGHT, COMPACT_CONTROL_HEIGHT)
                        );

                        let mut level = 75_u8;
                        let slider = accent_slider(
                            ui,
                            egui::Slider::new(&mut level, 0..=100).show_value(false),
                        );
                        assert!(slider.rect.width() > 0.0 && slider.rect.height() > 0.0);

                        let icon_btn = icon_button(
                            ui,
                            ButtonKind::Primary,
                            "New device",
                            "New device",
                            vec2(0.0, CONTROL_HEIGHT),
                            14.0,
                            |painter, rect, color| {
                                painter.circle_filled(rect.center(), rect.width() * 0.25, color);
                            },
                        );
                        assert_eq!(icon_btn.rect.height(), CONTROL_HEIGHT);

                        let square_icon_btn = icon_button(
                            ui,
                            ButtonKind::Secondary,
                            "",
                            "Icon action",
                            vec2(COMPACT_CONTROL_HEIGHT, COMPACT_CONTROL_HEIGHT),
                            14.0,
                            |painter, rect, color| {
                                painter.circle_filled(rect.center(), rect.width() * 0.25, color);
                            },
                        );
                        assert_eq!(
                            square_icon_btn.rect.size(),
                            vec2(COMPACT_CONTROL_HEIGHT, COMPACT_CONTROL_HEIGHT)
                        );

                        let blended = animate_color(
                            ui.ctx(),
                            Id::unique("test-blend"),
                            true,
                            Color32::BLACK,
                            Color32::WHITE,
                        );
                        assert_eq!(blended, Color32::WHITE);
                    });
                });
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn theme_toggle_button_cycles_on_click() {
        let ctx = egui::Context::default();
        fonts::install(&ctx);
        install(&ctx);
        assert_eq!(current_preference(&ctx), ThemePreference::System);

        let mut button_center = pos2(0.0, 0.0);
        let mut first = ctx.run_ui(RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                button_center = theme_toggle_button(ui).rect.center();
            });
        });
        first.textures_delta.clear();

        for expected in [
            ThemePreference::Dark,
            ThemePreference::Light,
            ThemePreference::System,
        ] {
            let press = RawInput {
                events: vec![
                    egui::Event::PointerMoved(button_center),
                    egui::Event::PointerButton {
                        pos: button_center,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..RawInput::default()
            };
            let mut down_out = ctx.run_ui(press, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = theme_toggle_button(ui);
                });
            });
            down_out.textures_delta.clear();

            let release = RawInput {
                events: vec![
                    egui::Event::PointerMoved(button_center),
                    egui::Event::PointerButton {
                        pos: button_center,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..RawInput::default()
            };
            let mut up_out = ctx.run_ui(release, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    button_center = theme_toggle_button(ui).rect.center();
                });
            });
            up_out.textures_delta.clear();
            assert_eq!(current_preference(&ctx), expected);
            assert!(
                up_out
                    .viewport_output
                    .get(&egui::ViewportId::ROOT)
                    .expect("root viewport output must exist")
                    .repaint_delay
                    .is_zero(),
                "theme toggle click must request an immediate repaint"
            );
        }
    }

    #[test]
    fn theme_toggle_icon_button_cycles_on_click_and_keyboard() {
        let ctx = egui::Context::default();
        fonts::install(&ctx);
        install(&ctx);

        let mut button_id = None;
        let mut button_center = pos2(0.0, 0.0);
        let mut first = ctx.run_ui(RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let r = theme_toggle_icon_button(ui);
                button_id = Some(r.id);
                button_center = r.rect.center();
            });
        });
        first.textures_delta.clear();

        // A pointer click cycles System to Dark.
        let mut down = ctx.run_ui(
            RawInput {
                events: vec![
                    egui::Event::PointerMoved(button_center),
                    egui::Event::PointerButton {
                        pos: button_center,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = theme_toggle_icon_button(ui);
                });
            },
        );
        down.textures_delta.clear();
        let mut up = ctx.run_ui(
            RawInput {
                events: vec![
                    egui::Event::PointerMoved(button_center),
                    egui::Event::PointerButton {
                        pos: button_center,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..RawInput::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let r = theme_toggle_icon_button(ui);
                    button_id = Some(r.id);
                });
            },
        );
        up.textures_delta.clear();
        assert_eq!(current_preference(&ctx), ThemePreference::Dark);

        // Enter cycles a focused button from Dark to Light, and Space cycles Light to System.
        for (key, expected) in [
            (egui::Key::Enter, ThemePreference::Light),
            (egui::Key::Space, ThemePreference::System),
        ] {
            ctx.memory_mut(|m| m.request_focus(button_id.expect("button id must exist")));
            let mut key_out = ctx.run_ui(
                RawInput {
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..RawInput::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let r = theme_toggle_icon_button(ui);
                        button_id = Some(r.id);
                    });
                },
            );
            assert!(
                key_out
                    .viewport_output
                    .get(&egui::ViewportId::ROOT)
                    .expect("root viewport output must exist")
                    .repaint_delay
                    .is_zero(),
                "keyboard theme change must request an immediate repaint"
            );
            key_out.textures_delta.clear();
            assert_eq!(current_preference(&ctx), expected);
        }
    }

    #[test]
    fn primary_focus_draws_inset_ring_and_buttons_sanitize_invalid_sizes() {
        let ctx = egui::Context::default();
        fonts::install(&ctx);
        install(&ctx);

        for pref in [ThemePreference::Dark, ThemePreference::Light] {
            pref.apply(&ctx);
            let mut primary_id = None;
            let mut pre = ctx.run_ui(RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    primary_id = Some(primary_button(ui, "Start").id);
                });
            });
            pre.textures_delta.clear();

            ctx.memory_mut(|m| m.request_focus(primary_id.expect("primary id must exist")));
            let mut focused = ctx.run_ui(RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let r = primary_button(ui, "Start");
                    assert!(r.has_focus());

                    // A zero or non-finite icon_size must not add an extra icon gap.
                    let plain = secondary_button(ui, "Refresh");
                    for bad_icon_size in [0.0_f32, -8.0, f32::NAN, f32::INFINITY] {
                        let with_zero_icon = icon_button(
                            ui,
                            ButtonKind::Secondary,
                            "Refresh",
                            "Refresh",
                            vec2(0.0, CONTROL_HEIGHT),
                            bad_icon_size,
                            |_, _, _| panic!("icon painter must not run for invalid icon size"),
                        );
                        assert!(
                            (with_zero_icon.rect.width() - plain.rect.width()).abs() < 0.01,
                            "invalid icon_size {bad_icon_size} added extra width"
                        );
                    }

                    // Helpers replace non-finite sizes and hairline heights with zero.
                    let sanitized = secondary_button_sized(ui, "OK", vec2(f32::INFINITY, f32::NAN));
                    assert!(sanitized.rect.is_finite() && sanitized.rect.width() > 0.0);
                    let nan_line = vertical_hairline(ui, f32::NAN);
                    assert_eq!(nan_line.rect.height(), 0.0);
                    let inf_line = vertical_hairline(ui, f32::INFINITY);
                    assert_eq!(inf_line.rect.height(), 0.0);
                });
            });
            // Check that the focused primary button paints one inner focus ring.
            let mut inset_ring_count = 0;
            for clipped in &focused.shapes {
                if let egui::Shape::Rect(rect_shape) = &clipped.shape
                    && rect_shape.fill == Color32::TRANSPARENT
                    && rect_shape.stroke == Stroke::new(FOCUS_STROKE_WIDTH, Color32::WHITE)
                {
                    inset_ring_count += 1;
                }
            }
            assert_eq!(
                inset_ring_count, 1,
                "focused primary button in {pref:?} must draw an inset high-contrast focus ring"
            );
            focused.textures_delta.clear();
        }
    }

    #[test]
    fn accent_slider_keeps_readable_selection_contrast_in_both_themes() {
        for (theme, p) in [(Theme::Dark, &DARK_PALETTE), (Theme::Light, &LIGHT_PALETTE)] {
            let is_dark = theme == Theme::Dark;
            let accent_fill = if is_dark { p.accent_text } else { p.primary };
            let selection_fg = if is_dark {
                p.video_backdrop
            } else {
                p.on_primary
            };
            assert_contrast(
                "accent_slider drag value selection",
                selection_fg,
                accent_fill,
                4.5,
            );
        }

        let ctx = egui::Context::default();
        fonts::install(&ctx);
        install(&ctx);
        for pref in [ThemePreference::Dark, ThemePreference::Light] {
            pref.apply(&ctx);
            let mut level = 50_u8;
            let mut out = ctx.run_ui(RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let r = accent_slider(ui, egui::Slider::new(&mut level, 0..=100));
                    assert!(r.rect.width() > 0.0 && r.rect.height() > 0.0);
                });
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn hairline_separator_respects_modal_sizing_pass() {
        let ctx = egui::Context::default();
        fonts::install(&ctx);
        install(&ctx);

        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 720.0))),
            ..RawInput::default()
        };
        let mut last_modal_width = 0.0_f32;
        let mut last_sep_width = 0.0_f32;
        for _ in 0..3 {
            let mut out = ctx.run_ui(raw.clone(), |ui| {
                let modal = egui::Modal::new(Id::unique("modal-hairline-test"))
                    .frame(modal_frame(ui.ctx()))
                    .show(ui.ctx(), |ui| {
                        ui.label("Short modal title");
                        last_sep_width = hairline_separator(ui).rect.width();
                        let _ = primary_button(ui, "OK");
                    });
                last_modal_width = modal.response.rect.width();
            });
            out.textures_delta.clear();
        }
        assert!(
            last_modal_width > 0.0 && last_modal_width < 300.0,
            "modal must fit its content width, got {last_modal_width}"
        );
        assert!(
            last_sep_width > 0.0 && last_sep_width <= last_modal_width,
            "separator width {last_sep_width} must fill the modal inner width {last_modal_width}"
        );
    }

    #[test]
    fn viewer_inspector_primitives_render_and_fit_compact_width() {
        let ctx = egui::Context::default();
        fonts::install(&ctx);
        install(&ctx);

        for pref in [ThemePreference::Dark, ThemePreference::Light] {
            pref.apply(&ctx);
            let p = palette(ctx.theme());
            let mut held_rim_found = false;
            let mut ok_rim_found = false;
            let mut out = ctx.run_ui(RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let hint = keyboard_hint_icon(ui, "Keys help");
                    assert_eq!(hint.rect.size(), vec2(20.0, 18.0));

                    let up = remote_key_button(
                        ui,
                        RemoteKeyStyle {
                            kind: ButtonKind::Secondary,
                            corner_radius: RADIUS_CONTROL,
                            label: "",
                            accessible_label: "^",
                            size: vec2(42.0, 36.0),
                            icon: Some((Icon::Up, 15.0)),
                            held: true,
                        },
                    );
                    assert_eq!(up.rect.size(), vec2(42.0, 36.0));

                    let ok = remote_key_button(
                        ui,
                        RemoteKeyStyle {
                            kind: ButtonKind::Primary,
                            corner_radius: RADIUS_CONTROL,
                            label: "OK",
                            accessible_label: "OK",
                            size: vec2(42.0, 36.0),
                            icon: None,
                            held: true,
                        },
                    );
                    assert_eq!(ok.rect.size(), vec2(42.0, 36.0));

                    let power = remote_key_button(
                        ui,
                        RemoteKeyStyle {
                            kind: ButtonKind::Danger,
                            corner_radius: RADIUS_PILL,
                            label: "",
                            accessible_label: "Power",
                            size: vec2(32.0, 32.0),
                            icon: Some((Icon::Power, 15.0)),
                            held: false,
                        },
                    );
                    assert_eq!(power.rect.size(), vec2(32.0, 32.0));

                    recessed_well_frame(ui.ctx(), SPACE_3 as i8).show(ui, |ui| {
                        let on_btn = sound_toggle_button(ui, true, "Sound on", 176.0);
                        assert_eq!(on_btn.rect.size(), vec2(176.0, SOUND_BUTTON_HEIGHT));
                        let off_btn = sound_toggle_button(ui, false, "Sound off", 176.0);
                        assert_eq!(off_btn.rect.size(), vec2(176.0, SOUND_BUTTON_HEIGHT));
                    });

                    // Two session buttons with an 8 pt gap must fit both 176 pt and 164 pt compact widths.
                    for half in [84.0_f32, 78.0] {
                        let sideload = icon_button(
                            ui,
                            ButtonKind::Secondary,
                            "Sideload",
                            "Sideload",
                            vec2(half, CONTROL_HEIGHT),
                            14.0,
                            |painter, rect, color| {
                                icons::paint_icon(painter, rect, Icon::Sideload, color)
                            },
                        );
                        let snapshot = icon_button(
                            ui,
                            ButtonKind::Secondary,
                            "Snapshot",
                            "Snapshot",
                            vec2(half, CONTROL_HEIGHT),
                            14.0,
                            |painter, rect, color| {
                                icons::paint_icon(painter, rect, Icon::Snapshot, color)
                            },
                        );
                        assert!(
                            sideload.rect.width() <= half,
                            "Sideload width {} exceeded compact column {half}",
                            sideload.rect.width()
                        );
                        assert!(
                            snapshot.rect.width() <= half,
                            "Snapshot width {} exceeded compact column {half}",
                            snapshot.rect.width()
                        );
                    }

                    let mut vol = 75_u8;
                    ui.spacing_mut().slider_width = 140.0;
                    let slider = volume_slider(ui, &mut vol, 0..=100);
                    assert!(slider.rect.width() > 0.0 && slider.rect.height() <= 20.0);

                    let hide = hud_warning_dismiss_button(ui, "Hide", vec2(56.0, 24.0));
                    assert_eq!(hide.rect.size(), vec2(56.0, 24.0));
                    assert_eq!(StatusTone::Success.foreground(p), p.success_fg);
                });
            });
            let expected_handle_fill = if ctx.theme() == Theme::Dark {
                p.text_primary
            } else {
                p.card_bg
            };
            let expected_handle_accent = if ctx.theme() == Theme::Dark {
                p.accent_text
            } else {
                p.primary
            };
            let mut solid_resting_knob = false;
            for clipped in &out.shapes {
                if let egui::Shape::Rect(rect_shape) = &clipped.shape
                    && rect_shape.stroke == Stroke::new(HELD_RIM_WIDTH, p.accent_text)
                {
                    if rect_shape.fill == Color32::TRANSPARENT {
                        ok_rim_found = true;
                    } else {
                        held_rim_found = true;
                    }
                }
                if let egui::Shape::Circle(circle) = &clipped.shape
                    && circle.fill == expected_handle_fill
                    && circle.stroke == Stroke::new(1.5, expected_handle_accent)
                    && circle.radius <= 8.0
                {
                    solid_resting_knob = true;
                }
            }
            assert!(held_rim_found, "held secondary key must paint teal rim");
            assert!(
                ok_rim_found,
                "held primary OK key must paint outer teal rim"
            );
            assert!(
                solid_resting_knob,
                "volume slider in {pref:?} must paint a solid resting handle knob"
            );
            out.textures_delta.clear();
        }
    }

    #[test]
    fn token_and_devices_primitives_render_and_toggle_visibility() {
        let ctx = egui::Context::default();
        fonts::install(&ctx);
        install(&ctx);

        for pref in [ThemePreference::Dark, ThemePreference::Light] {
            pref.apply(&ctx);
            let mut token = String::from(
                "rce_pat_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef_end",
            );
            let mut visible = false;
            let mut eye_center = pos2(0.0, 0.0);
            let mut left_pad_pos = pos2(0.0, 0.0);
            let field_id = Id::unique("test-secret-field");
            let mut out = ctx.run_ui(RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let badge = step_badge(ui, "1");
                    assert_eq!(badge.rect.size(), vec2(22.0, 22.0));

                    let banner = alert_banner(ui, StatusTone::Danger, "Invalid token.");
                    assert!(banner.rect.width() > 0.0 && banner.rect.height() > 0.0);

                    let sized_theme = theme_toggle_button_sized(ui, CONTROL_HEIGHT);
                    assert_eq!(sized_theme.rect.height(), CONTROL_HEIGHT);

                    let refresh_idle = busy_icon_button(
                        ui,
                        ButtonKind::Secondary,
                        "Refresh",
                        "Refresh",
                        vec2(0.0, CONTROL_HEIGHT),
                        14.0,
                        false,
                        |painter, rect, color| {
                            icons::paint_icon(painter, rect, Icon::Refresh, color);
                        },
                    );
                    assert_eq!(refresh_idle.rect.height(), CONTROL_HEIGHT);

                    let refresh_busy = busy_icon_button(
                        ui,
                        ButtonKind::Secondary,
                        "Refresh",
                        "Refresh",
                        vec2(0.0, CONTROL_HEIGHT),
                        14.0,
                        true,
                        |_, _, _| panic!("static icon must not paint while busy"),
                    );
                    assert_eq!(refresh_busy.rect.height(), CONTROL_HEIGHT);

                    let field = secret_input(
                        ui,
                        field_id,
                        &mut token,
                        &mut visible,
                        "Paste your token",
                        360.0,
                    );
                    assert_eq!(field.frame_rect.width(), 360.0);
                    assert_eq!(field.frame_rect.height(), 38.0);
                    assert!(field.input.rect.max.x + SPACE_2 <= field.toggle.rect.min.x + 0.5);
                    eye_center = field.toggle.rect.center();
                    left_pad_pos = pos2(field.frame_rect.min.x + 4.0, field.frame_rect.center().y);
                });
            });
            out.textures_delta.clear();

            for pressed in [true, false] {
                let mut click_out = ctx.run_ui(
                    RawInput {
                        events: vec![
                            egui::Event::PointerMoved(eye_center),
                            egui::Event::PointerButton {
                                pos: eye_center,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        ..RawInput::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            let _ = step_badge(ui, "1");
                            let _ = alert_banner(ui, StatusTone::Danger, "Invalid token.");
                            let _ = theme_toggle_button_sized(ui, CONTROL_HEIGHT);
                            let _ = busy_icon_button(
                                ui,
                                ButtonKind::Secondary,
                                "Refresh",
                                "Refresh",
                                vec2(0.0, CONTROL_HEIGHT),
                                14.0,
                                false,
                                |painter, rect, color| {
                                    icons::paint_icon(painter, rect, Icon::Refresh, color);
                                },
                            );
                            let _ = busy_icon_button(
                                ui,
                                ButtonKind::Secondary,
                                "Refresh",
                                "Refresh",
                                vec2(0.0, CONTROL_HEIGHT),
                                14.0,
                                true,
                                |_, _, _| {},
                            );
                            let field = secret_input(
                                ui,
                                field_id,
                                &mut token,
                                &mut visible,
                                "Paste your token",
                                360.0,
                            );
                            assert_eq!(field.frame_rect.width(), 360.0);
                            assert!(
                                field.input.rect.max.x + SPACE_2 <= field.toggle.rect.min.x + 0.5
                            );
                        });
                    },
                );
                click_out.textures_delta.clear();
            }
            assert!(
                visible,
                "click on eye toggle in {pref:?} must show the secret"
            );

            // Click in the left margin inside the recessed box to focus the input.
            for pressed in [true, false] {
                let mut pad_out = ctx.run_ui(
                    RawInput {
                        events: vec![
                            egui::Event::PointerMoved(left_pad_pos),
                            egui::Event::PointerButton {
                                pos: left_pad_pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        ..RawInput::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            let _ = step_badge(ui, "1");
                            let _ = alert_banner(ui, StatusTone::Danger, "Invalid token.");
                            let _ = theme_toggle_button_sized(ui, CONTROL_HEIGHT);
                            let _ = busy_icon_button(
                                ui,
                                ButtonKind::Secondary,
                                "Refresh",
                                "Refresh",
                                vec2(0.0, CONTROL_HEIGHT),
                                14.0,
                                false,
                                |painter, rect, color| {
                                    icons::paint_icon(painter, rect, Icon::Refresh, color);
                                },
                            );
                            let _ = busy_icon_button(
                                ui,
                                ButtonKind::Secondary,
                                "Refresh",
                                "Refresh",
                                vec2(0.0, CONTROL_HEIGHT),
                                14.0,
                                true,
                                |_, _, _| {},
                            );
                            let _ = secret_input(
                                ui,
                                field_id,
                                &mut token,
                                &mut visible,
                                "Paste your token",
                                360.0,
                            );
                        });
                    },
                );
                pad_out.textures_delta.clear();
            }
            assert!(
                ctx.memory(|m| m.has_focus(field_id)),
                "click in left margin of secret_input in {pref:?} must focus the TextEdit"
            );
        }
    }

    #[test]
    fn modal_text_input_and_segmented_option_work_in_both_themes() {
        let ctx = egui::Context::default();
        fonts::install(&ctx);
        install(&ctx);

        for pref in [ThemePreference::Dark, ThemePreference::Light] {
            pref.apply(&ctx);
            let input_id = Id::unique(format!("modal-text-{pref:?}"));
            let mut value = String::from("qa-box");
            let mut kind = String::from("stb");
            let mut left_pad = pos2(0.0, 0.0);
            let mut tv_center = pos2(0.0, 0.0);

            let mut out = ctx.run_ui(RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let resp = text_input(ui, input_id, &mut value, "Device name", 260.0);
                    assert_eq!(resp.rect.height(), CONTROL_HEIGHT - SPACE_1);
                    left_pad = pos2(resp.rect.min.x - SPACE_3 + 3.0, resp.rect.center().y);
                    ui.horizontal(|ui| {
                        let stb = segmented_option(ui, "stb", kind == "stb", vec2(120.0, 32.0));
                        let tv = segmented_option(ui, "tv", kind == "tv", vec2(120.0, 32.0));
                        assert_eq!(stb.rect.size(), vec2(120.0, 32.0));
                        assert_eq!(tv.rect.size(), vec2(120.0, 32.0));
                        tv_center = tv.rect.center();
                    });
                });
            });
            out.textures_delta.clear();

            for pressed in [true, false] {
                let mut click_out = ctx.run_ui(
                    RawInput {
                        events: vec![
                            egui::Event::PointerMoved(tv_center),
                            egui::Event::PointerButton {
                                pos: tv_center,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        ..RawInput::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            let _ = text_input(ui, input_id, &mut value, "Device name", 260.0);
                            ui.horizontal(|ui| {
                                if segmented_option(ui, "stb", kind == "stb", vec2(120.0, 32.0))
                                    .clicked()
                                {
                                    kind = String::from("stb");
                                }
                                if segmented_option(ui, "tv", kind == "tv", vec2(120.0, 32.0))
                                    .clicked()
                                {
                                    kind = String::from("tv");
                                }
                            });
                        });
                    },
                );
                click_out.textures_delta.clear();
            }
            assert_eq!(kind, "tv", "click on tv option must select tv in {pref:?}");

            for pressed in [true, false] {
                let mut focus_out = ctx.run_ui(
                    RawInput {
                        events: vec![
                            egui::Event::PointerMoved(left_pad),
                            egui::Event::PointerButton {
                                pos: left_pad,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                        ..RawInput::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            let _ = text_input(ui, input_id, &mut value, "Device name", 260.0);
                        });
                    },
                );
                focus_out.textures_delta.clear();
            }
            assert!(
                ctx.memory(|m| m.has_focus(input_id)),
                "click inside text_input margin must focus the field in {pref:?}"
            );
        }
    }
}
