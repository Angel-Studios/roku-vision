//! Bundled `Geist` and `Geist Mono` typography for the window.

use std::sync::{Arc, LazyLock};

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};

/// The [`FontFamily::Name`] key for `Geist Medium`.
pub const FAMILY_MEDIUM: &str = "medium";
/// The [`FontFamily::Name`] key for `Geist SemiBold`.
pub const FAMILY_SEMIBOLD: &str = "semibold";
/// The [`FontFamily::Name`] key for `Geist Mono Medium`.
pub const FAMILY_MONO_MEDIUM: &str = "mono-medium";

const KEY_GEIST_REGULAR: &str = "geist-regular";
const KEY_GEIST_MEDIUM: &str = "geist-medium";
const KEY_GEIST_SEMIBOLD: &str = "geist-semibold";
const KEY_GEIST_MONO_REGULAR: &str = "geist-mono-regular";
const KEY_GEIST_MONO_MEDIUM: &str = "geist-mono-medium";

const GEIST_REGULAR_TTF: &[u8] = include_bytes!("../assets/fonts/Geist-Regular.ttf");
const GEIST_MEDIUM_TTF: &[u8] = include_bytes!("../assets/fonts/Geist-Medium.ttf");
const GEIST_SEMIBOLD_TTF: &[u8] = include_bytes!("../assets/fonts/Geist-SemiBold.ttf");
const GEIST_MONO_REGULAR_TTF: &[u8] = include_bytes!("../assets/fonts/GeistMono-Regular.ttf");
const GEIST_MONO_MEDIUM_TTF: &[u8] = include_bytes!("../assets/fonts/GeistMono-Medium.ttf");

static MEDIUM_NAME: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from(FAMILY_MEDIUM));
static SEMIBOLD_NAME: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from(FAMILY_SEMIBOLD));
static MONO_MEDIUM_NAME: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from(FAMILY_MONO_MEDIUM));

/// Return the [`FontFamily`] for `Geist Medium`.
pub fn medium_family() -> FontFamily {
    FontFamily::Name(Arc::clone(&MEDIUM_NAME))
}

/// Return the [`FontFamily`] for `Geist SemiBold`.
pub fn semibold_family() -> FontFamily {
    FontFamily::Name(Arc::clone(&SEMIBOLD_NAME))
}

/// Return the [`FontFamily`] for `Geist Mono Medium`.
pub fn mono_medium_family() -> FontFamily {
    FontFamily::Name(Arc::clone(&MONO_MEDIUM_NAME))
}

/// Build [`FontDefinitions`] with `Geist` and `Geist Mono` before the `egui` fallbacks.
pub fn font_definitions() -> FontDefinitions {
    let mut definitions = FontDefinitions::default();

    for (key, bytes) in [
        (KEY_GEIST_REGULAR, GEIST_REGULAR_TTF),
        (KEY_GEIST_MEDIUM, GEIST_MEDIUM_TTF),
        (KEY_GEIST_SEMIBOLD, GEIST_SEMIBOLD_TTF),
        (KEY_GEIST_MONO_REGULAR, GEIST_MONO_REGULAR_TTF),
        (KEY_GEIST_MONO_MEDIUM, GEIST_MONO_MEDIUM_TTF),
    ] {
        definitions
            .font_data
            .insert(key.to_owned(), Arc::new(FontData::from_static(bytes)));
    }

    let proportional_fallbacks = definitions
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let monospace_fallbacks = definitions
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    definitions.families.insert(
        FontFamily::Proportional,
        fallback_chain(&[KEY_GEIST_REGULAR], &proportional_fallbacks),
    );
    definitions.families.insert(
        medium_family(),
        fallback_chain(
            &[KEY_GEIST_MEDIUM, KEY_GEIST_REGULAR],
            &proportional_fallbacks,
        ),
    );
    definitions.families.insert(
        semibold_family(),
        fallback_chain(
            &[KEY_GEIST_SEMIBOLD, KEY_GEIST_REGULAR],
            &proportional_fallbacks,
        ),
    );
    definitions.families.insert(
        FontFamily::Monospace,
        fallback_chain(&[KEY_GEIST_MONO_REGULAR], &monospace_fallbacks),
    );
    definitions.families.insert(
        mono_medium_family(),
        fallback_chain(
            &[KEY_GEIST_MONO_MEDIUM, KEY_GEIST_MONO_REGULAR],
            &monospace_fallbacks,
        ),
    );

    definitions
}

/// Install the bundled `Geist` and `Geist Mono` font families into `ctx`.
pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(font_definitions());
}

fn fallback_chain(primary: &[&str], fallbacks: &[String]) -> Vec<String> {
    let mut names = Vec::with_capacity(primary.len() + fallbacks.len());
    for name in primary {
        names.push((*name).to_owned());
    }
    for name in fallbacks {
        if !names.iter().any(|entry| entry == name) {
            names.push(name.clone());
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;

    use eframe::egui::epaint::text::MissingGlyphPolicy;
    use eframe::egui::{self, Color32, FontFamily, FontId, RawInput};

    use super::*;

    fn parse_ttf_tables(bytes: &[u8]) -> BTreeMap<[u8; 4], &[u8]> {
        assert!(bytes.len() >= 12, "TTF header is too short");
        assert_eq!(&bytes[0..4], &[0x00, 0x01, 0x00, 0x00]);
        let num_tables = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
        let mut tables = BTreeMap::new();
        for index in 0..num_tables {
            let entry = 12 + index * 16;
            let tag: [u8; 4] = bytes[entry..entry + 4]
                .try_into()
                .expect("table tag has four bytes");
            let offset = usize::try_from(u32::from_be_bytes([
                bytes[entry + 8],
                bytes[entry + 9],
                bytes[entry + 10],
                bytes[entry + 11],
            ]))
            .expect("table offset fits usize");
            let length = usize::try_from(u32::from_be_bytes([
                bytes[entry + 12],
                bytes[entry + 13],
                bytes[entry + 14],
                bytes[entry + 15],
            ]))
            .expect("table length fits usize");
            tables.insert(tag, &bytes[offset..offset + length]);
        }
        tables
    }

    #[test]
    fn bundled_ttf_files_are_distinct_static_weights_with_license() {
        let specs = [
            (KEY_GEIST_REGULAR, GEIST_REGULAR_TTF, 400_u16, false),
            (KEY_GEIST_MEDIUM, GEIST_MEDIUM_TTF, 500_u16, false),
            (KEY_GEIST_SEMIBOLD, GEIST_SEMIBOLD_TTF, 600_u16, false),
            (
                KEY_GEIST_MONO_REGULAR,
                GEIST_MONO_REGULAR_TTF,
                400_u16,
                true,
            ),
            (KEY_GEIST_MONO_MEDIUM, GEIST_MONO_MEDIUM_TTF, 500_u16, true),
        ];

        for (index, (name, bytes, expected_weight, expected_fixed_pitch)) in
            specs.iter().enumerate()
        {
            for (other_name, other_bytes, _, _) in &specs[index + 1..] {
                assert_ne!(
                    bytes, other_bytes,
                    "{name} and {other_name} must be distinct font payloads"
                );
            }

            let tables = parse_ttf_tables(bytes);
            assert!(
                !tables.contains_key(b"fvar"),
                "{name} must be a static TTF with no fvar table"
            );

            let os2 = tables
                .get(b"OS/2")
                .unwrap_or_else(|| panic!("{name} must contain an OS/2 table"));
            let weight_class = u16::from_be_bytes([os2[4], os2[5]]);
            assert_eq!(
                weight_class, *expected_weight,
                "{name} weight class must be {expected_weight}"
            );

            let post = tables
                .get(b"post")
                .unwrap_or_else(|| panic!("{name} must contain a post table"));
            let fixed_pitch = u32::from_be_bytes([post[12], post[13], post[14], post[15]]);
            assert_eq!(
                fixed_pitch != 0,
                *expected_fixed_pitch,
                "{name} fixed-pitch flag mismatch"
            );
        }

        let ofl_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/fonts/OFL.txt");
        let ofl_text = fs::read_to_string(&ofl_path).expect("OFL.txt must exist and read as UTF-8");
        assert!(ofl_text.contains("The Geist Project Authors"));
        assert!(ofl_text.contains("SIL OPEN FONT LICENSE Version 1.1"));
    }

    #[test]
    fn definitions_register_all_bundled_families_and_fallbacks() {
        let defs = font_definitions();

        for key in [
            KEY_GEIST_REGULAR,
            KEY_GEIST_MEDIUM,
            KEY_GEIST_SEMIBOLD,
            KEY_GEIST_MONO_REGULAR,
            KEY_GEIST_MONO_MEDIUM,
            "egui-icons",
        ] {
            let data = defs
                .font_data
                .get(key)
                .unwrap_or_else(|| panic!("font data must hold {key}"));
            assert!(!data.bytes().is_empty(), "font data for {key} is empty");
        }

        let expected_heads = [
            (FontFamily::Proportional, KEY_GEIST_REGULAR),
            (medium_family(), KEY_GEIST_MEDIUM),
            (semibold_family(), KEY_GEIST_SEMIBOLD),
            (FontFamily::Monospace, KEY_GEIST_MONO_REGULAR),
            (mono_medium_family(), KEY_GEIST_MONO_MEDIUM),
        ];

        for (family, primary) in expected_heads {
            let chain = defs
                .families
                .get(&family)
                .unwrap_or_else(|| panic!("family {family:?} must exist"));
            assert_eq!(chain.first().map(String::as_str), Some(primary));
            assert!(
                chain.iter().any(|name| name == "egui-icons"),
                "family {family:?} must keep the egui-icons fallback"
            );
            for name in chain {
                assert!(
                    defs.font_data.contains_key(name),
                    "family {family:?} references absent font data {name}"
                );
            }
        }
    }

    #[test]
    fn family_helpers_reuse_cached_arc_names() {
        for (first, second) in [
            (medium_family(), medium_family()),
            (semibold_family(), semibold_family()),
            (mono_medium_family(), mono_medium_family()),
        ] {
            assert_eq!(first, second);
            match (first, second) {
                (FontFamily::Name(a), FontFamily::Name(b)) => {
                    assert!(Arc::ptr_eq(&a, &b));
                }
                _ => panic!("helper must return a named font family"),
            }
        }
    }

    #[test]
    fn context_loads_and_lays_out_all_bundled_families() {
        let ctx = egui::Context::default();
        ctx.set_missing_glyph_policy(MissingGlyphPolicy::Panic);
        install(&ctx);
        // A second install call must stay idempotent.
        install(&ctx);

        let expected = [
            (FontFamily::Proportional, KEY_GEIST_REGULAR),
            (medium_family(), KEY_GEIST_MEDIUM),
            (semibold_family(), KEY_GEIST_SEMIBOLD),
            (FontFamily::Monospace, KEY_GEIST_MONO_REGULAR),
            (mono_medium_family(), KEY_GEIST_MONO_MEDIUM),
        ];
        let ui_sample =
            "Roku Vision — 12:34 / 1:00:00 · USD 0.04 · 100% × ← → ↑ ↓ • … Café München Español Д";
        let special_icons = [
            egui::special_emojis::OS_APPLE,
            egui::special_emojis::OS_WINDOWS,
            egui::special_emojis::OS_ANDROID,
            egui::special_emojis::GITHUB,
            egui::special_emojis::GIT,
        ];
        let scale_sizes = [20.0_f32, 15.5, 13.5, 13.0, 12.5, 11.0];

        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            ui.ctx().fonts_mut(|fonts| {
                for (family, primary) in &expected {
                    let font_id = FontId::new(13.5, family.clone());
                    assert!(
                        fonts.has_glyphs(&font_id, ui_sample),
                        "family {family:?} must give UI, Latin, symbol, and Cyrillic glyphs"
                    );
                    for icon in special_icons {
                        assert!(
                            fonts.has_glyph(&font_id, icon),
                            "family {family:?} must keep egui-icons fallback glyphs"
                        );
                    }

                    let chars = fonts.characters(family);
                    let owners = chars
                        .get(&'A')
                        .unwrap_or_else(|| panic!("family {family:?} must map 'A'"));
                    assert_eq!(
                        owners.first().map(String::as_str),
                        Some(*primary),
                        "family {family:?} must resolve 'A' from {primary}"
                    );

                    for size in scale_sizes {
                        let sized = FontId::new(size, family.clone());
                        assert!(fonts.row_height(&sized) > 0.0);
                    }

                    let mut text = String::from(ui_sample);
                    for icon in special_icons {
                        text.push(icon);
                    }
                    let galley = fonts.layout_no_wrap(text, font_id, Color32::WHITE);
                    assert!(galley.size().x > 0.0);
                    assert!(galley.size().y > 0.0);
                }

                // Geist weights have distinct glyph metrics across Regular, Medium, and SemiBold.
                let regular_w = fonts
                    .layout_no_wrap(
                        String::from("Roku Vision Devices"),
                        FontId::new(20.0, FontFamily::Proportional),
                        Color32::WHITE,
                    )
                    .size()
                    .x;
                let medium_w = fonts
                    .layout_no_wrap(
                        String::from("Roku Vision Devices"),
                        FontId::new(20.0, medium_family()),
                        Color32::WHITE,
                    )
                    .size()
                    .x;
                let semibold_w = fonts
                    .layout_no_wrap(
                        String::from("Roku Vision Devices"),
                        FontId::new(20.0, semibold_family()),
                        Color32::WHITE,
                    )
                    .size()
                    .x;
                assert!(
                    medium_w > regular_w && semibold_w > medium_w,
                    "Geist widths must increase with weight: regular={regular_w}, medium={medium_w}, semibold={semibold_w}"
                );

                // Geist Mono must keep uniform character width for stable telemetry text.
                for family in [FontFamily::Monospace, mono_medium_family()] {
                    let font_id = FontId::new(12.5, family.clone());
                    let zero_width = fonts.glyph_width(&font_id, '0');
                    assert!(zero_width > 0.0);
                    for ch in "123456789:/.-% USDvb".chars() {
                        let width = fonts.glyph_width(&font_id, ch);
                        assert!(
                            (width - zero_width).abs() < 1e-3,
                            "char {ch:?} width {width} must equal '0' width {zero_width} in {family:?}"
                        );
                    }
                }
            });
        });
        assert!(!output.textures_delta.is_empty());
        output.textures_delta.clear();
    }
}
