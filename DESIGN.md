# Roku Vision: design system specification

This file defines the visual design system for the Roku Vision desktop window (`crates/rv-gui`).
It defines the visual rules, the Dark and Light palettes, the type scale, the layout grid, and the component rules.
It also defines the `rv-gui` module map.
Each change to `crates/rv-gui` follows this specification and the rules in [AGENTS.md](AGENTS.md) and [docs/architecture.md](docs/architecture.md).

## 1. Visual philosophy and identity

Roku Vision is a desktop studio tool for Roku Cloud Emulator (RCE) streams and device control.
The window keeps the live 16:9 device video as the main focus.
The chrome stays neutral and clear so it does not compete with the video picture.

The color identity uses Signal Teal on neutral slate surfaces.
Dark Mode uses Graphite Slate surfaces for dim rooms and long test sessions.
Light Mode uses Alabaster Slate surfaces for bright offices and screen shares.
Both themes do not use purple chrome, royal blue, gold, or bronze.
This keeps an independent open-source identity.

The window registers `egui::Theme::Dark` and `egui::Theme::Light` natively through `ctx.set_style_of`.
The default mode is `ThemePreference::System`.
That mode follows the theme of the operating system and updates the native window titlebar.
A theme button cycles `System`, `Dark`, and `Light` in the token header, the devices header, and the status bar of each device window.

## 2. Color palette and WCAG 2.1 contrast matrix

Each foreground and background color pair meets WCAG 2.1 AA (`>= 4.5:1`).
Primary text, semantic status pills, and telemetry readouts target WCAG 2.1 AAA (`>= 7.0:1`).
Code in `crates/rv-gui/src/app.rs` reads semantic palette tokens from `crates/rv-gui/src/theme.rs` and holds no inline RGB literals.

### 2.1 Dark Mode: Graphite Slate and Signal Teal

| Semantic token | Hex or value | Role | Verified WCAG 2.1 contrast |
|---|---|---|---|
| Cinema viewport backdrop | `#090B0E` | Frame behind the 16:9 video | Base surface for the video frame |
| App background | `#101318` | Base layer for Token and Devices | `#F1F5F8` text: `16.98:1` (AAA) |
| Inspector and status surface | `#151920` | Side panel and bottom status bar | `#F1F5F8` text: `16.07:1` (AAA) |
| Card, modal, and table surface | `#181D25` | Single-level surface container | `#F1F5F8` text: `15.43:1` (AAA) |
| Recessed input and D-pad well | `#0E1217` | Inset field and D-pad recess | `#F1F5F8` text: `17.14:1` (AAA) |
| Key fill / hover / press | `#1E242E` / `#262E3B` / `#181E27` | Remote and neutral action buttons | `#F1F5F8` on `#1E242E`: `14.22:1` (AAA); on `#262E3B`: `12.47:1` (AAA) |
| Hairline border / hover border | `rgba(255,255,255,0.08)` (solid `#242B36`) / `rgba(255,255,255,0.15)` | Section dividers and borders | `1 px` separator lines |
| Signal Teal primary (rest / hover / press) | `#0B6E67` / `#0D8077` / `#085751` | `OK`, `Start`, `+ New device`, `Check and save` | `#FFFFFF` text: `6.10:1` (AA) / `4.80:1` (AA) / `8.43:1` (AAA) |
| Mint-Teal accent text and rim | `#38D9C5` (fill `#102A2B`, border `#0D8077`) | `Attach`, cost pill, `Sound on`, held key, focus outline | On `#151920`: `9.98:1` (AAA); on `#102A2B`: `8.57:1` (AAA) |
| Text primary / secondary / muted | `#F1F5F8` / `#9EA8B8` / `#828E9F` | Hierarchy on `#151920` and `#181D25` | On `#151920`: `16.07:1` (AAA) / `7.34:1` (AAA) / `5.30:1` (AA); on `#181D25`: `15.43:1` / `7.05:1` / `5.09:1` |
| Semantic emerald (`Ready` / `running`) | `#4ADE80` on `#102B20` | Active state pills and live dot | `8.68:1` (AAA) |
| Semantic amber (`pending` / foreign run) | `#FBBF24` on `#2B2110` | Status `pending` and foreign-run notice | `9.47:1` (AAA) |
| Semantic crimson (`Stop` / error / `Failed`) | `#FCA5A5` on `#301419` (border `#6E2633`) | Destructive buttons and error banners | `8.92:1` (AAA) |
| Overlay 5-minute warning HUD | `#1A1400` on `#F5B82E` | High-priority runtime warning banner | `10.30:1` (AAA) |

### 2.2 Light Mode: Alabaster Slate and Signal Teal

| Semantic token | Hex or value | Role | Verified WCAG 2.1 contrast |
|---|---|---|---|
| Cinema viewport backdrop | `#0E1116` | Frame behind the 16:9 video | Stays dark so live video keeps contrast |
| App background | `#F5F7F9` | Base layer for Token and Devices | `#131820` text: `16.58:1` (AAA) |
| Inspector and status surface | `#EDF1F5` | Side panel and bottom status bar | `#131820` text: `15.69:1` (AAA) |
| Card, modal, and table surface | `#FFFFFF` | Single-level surface container | `#131820` text: `17.81:1` (AAA) |
| Recessed D-pad well / text input | `#E2E8EE` / `#F8FAFB` | Inset D-pad recess and text field | `#131820` on `#E2E8EE`: `14.43:1` (AAA); on `#F8FAFB`: `17.01:1` (AAA) |
| Key fill / hover / press | `#FFFFFF` / `#F1F5F9` / `#E2E8EE` | Remote and neutral action buttons | `#131820` on `#FFFFFF`: `17.81:1` (AAA) |
| Hairline border / hover border | `#D4DCE4` / `#B8C4D0` | Section dividers and borders | Light shadow `rgba(15,23,42,0.06)` on cards with no border |
| Signal Teal primary (rest / hover / press) | `#0B6E67` / `#085751` / `#064540` | `OK`, `Start`, `+ New device`, `Check and save` | `#FFFFFF` text: `6.10:1` (AA) / `8.43:1` (AAA) / `10.86:1` (AAA) |
| Deep Teal accent text and rim | `#0B5E58` (fill `#E4F5F3`, border `#0D8077`) | `Attach`, cost pill, `Sound on`, held key, focus outline | On `#FFFFFF`: `7.62:1` (AAA); on `#E4F5F3`: `6.77:1` (AA); on `#EDF1F5`: `6.71:1` (AA) |
| Text primary / secondary / muted | `#131820` / `#475264` / `#596578` | Hierarchy on `#FFFFFF` and `#EDF1F5` | On `#FFFFFF`: `17.81:1` (AAA) / `7.90:1` (AAA) / `5.90:1` (AA); on `#EDF1F5`: `15.69:1` / `6.96:1` / `5.20:1` |
| Semantic emerald (`Ready` / `running`) | `#15803D` on `#DCFCE7` | Active state pills and live dot | `4.57:1` (AA) |
| Semantic amber (`pending` / foreign run) | `#92400E` on `#FEF3C7` | Status `pending` and foreign-run notice | `6.37:1` (AA) |
| Semantic crimson (`Stop` / error / `Failed`) | `#B91C1C` on `#FEE2E2` (border `#FCA5A5`) | Destructive buttons and error banners | `5.30:1` (AA) |
| Overlay 5-minute warning HUD | `#1A1400` on `#F5B82E` | High-priority runtime warning banner | `10.30:1` (AAA) |

## 3. Typography and tabular numerals

The window bundles static `.ttf` files from `vercel/geist-font` `v1.10.0` (`geist-font-v1.10.0.zip`) under the SIL Open Font License 1.1 (`OFL-1.1`).
The font files and `OFL.txt` live in `crates/rv-gui/assets/fonts/`.
Because the `gui` feature of `roku-vision` is optional, a headless build (`--no-default-features`) does not include `rv-gui` or any font files.
[docs/source.md](docs/source.md) records the upstream archive and commit, and [docs/adr/0002-window-font-licenses.md](docs/adr/0002-window-font-licenses.md) records the license decision.
`scripts/package.sh` copies `FONT-LICENSE-OFL-1.1.txt` into each release package.

### 3.1 Registered font families

`crates/rv-gui/src/fonts.rs` installs five font families into `egui::FontDefinitions`.
Each family keeps the default `egui` symbol fallbacks (`egui-icons` and optional emoji fallbacks) at the end of its chain:

| `egui::FontFamily` | Primary font file | Fallback chain |
|---|---|---|
| `FontFamily::Proportional` | `Geist-Regular.ttf` | Default `egui` proportional fallbacks |
| `FontFamily::Name("medium")` | `Geist-Medium.ttf` | `Geist-Regular.ttf`, then `egui` fallbacks |
| `FontFamily::Name("semibold")` | `Geist-SemiBold.ttf` | `Geist-Regular.ttf`, then `egui` fallbacks |
| `FontFamily::Monospace` | `GeistMono-Regular.ttf` | Default `egui` monospace fallbacks |
| `FontFamily::Name("mono-medium")` | `GeistMono-Medium.ttf` | `GeistMono-Regular.ttf`, then `egui` fallbacks |

### 3.2 Fixed desktop type scale

| Role | `egui::TextStyle` | Size (`pt`) | Family | Use |
|---|---|---|---|---|
| Page title | `Heading` | `20.0` | `semibold` | Screen titles (`Roku Vision`, `Devices`) |
| Dialog title | `Name("subheading")` | `15.5` | `semibold` | Modal headers and empty-state titles |
| Body copy | `Body` | `13.5` | `Proportional` | Descriptions, table text, instructions, inputs |
| Control label | `Button` | `13.0` | `medium` | Buttons, remote labels, tabs, primary CTAs |
| Telemetry and code | `Monospace` | `12.5` | `Monospace` / `mono-medium` | Clocks, `USD` cost, `%`, firmware, paths, keys |
| Micro label | `Small` | `11.0` | `medium` / `Proportional` | Uppercase section headers, status pills, helper notes |

### 3.3 Tabular numeral rules

Use `Geist Mono` (`Monospace` or `mono-medium`) for numeric telemetry that updates at run time.
This rule covers the clock (`12:34 / 1:00:00`), the `USD` cost (`USD 0.04`), audio percent (`100%`), firmware (`v16.1.4 b1213`), and count badges.
Fixed-width digits stop horizontal jitter when values update each second.
Do not use monospace as decoration for prose, titles, or standard action buttons.

## 4. Layout grid, radii, and elevation

### 4.1 Base grid (`4 pt`)

Each margin, gap, and control height snaps to the `4 pt` grid:

| Step (`pt`) | Use |
|---|---|
| `4` | Tight inline gap between an icon and its label, or badge vertical margin |
| `8` | Standard gap between adjacent controls in a row or key grid |
| `12` | Gap between rows inside a section, or standard container inner margin |
| `16` | Space between inspector sections and horizontal panel margin |
| `20` | Modal inner margin and major vertical section gap |
| `24` | Screen outer margin on `Devices` and card inner margin on `Token` |
| `32` | Wide vertical separation above primary screen headers |

### 4.2 Corner radii

| Radius (`pt`) | Use |
|---|---|
| `4` | Small type chips (`stb`, `tv`) and compact firmware badges |
| `6` | Standard buttons, text fields, `ComboBox` controls, and remote keys |
| `10` | Studio cards, device table container, recessed D-pad well, and overlay HUD banners |
| `12` | Modal dialog frames |
| `999` (pill) | Status pills, count badges, step circles, circular `Power` button, and slider knob (`HandleShape::Circle`) |

### 4.3 Elevation and interaction primitives

Declare elevation one time for each container.
Use a `1 px` hairline border or a light shadow (`rgba(15,23,42,0.06)` in Light Mode).
Do not combine both on one container.
Do not put a card inside another card.
Divide inspector sections with `1 px` translucent hairlines and `16` to `20 pt` of vertical space.

Set `CursorIcon::PointingHand` on all clickable controls.
Enable `slider_trailing_fill` on sliders.
Use `HandleShape::Circle` for slider handles.
Paint all vector icons with `egui::Painter` at a uniform `1.5 px` stroke width.
This stroke width stays sharp on standard and HiDPI displays.

`crates/rv-gui/src/theme.rs` exposes the reusable widget primitives for all screens:
`primary_button`, `secondary_button`, `outline_accent_button`, `danger_button`, `status_pill`, `chip_badge`, `surface_card`, `modal_frame`, `section_header`, `hairline_separator`, and `theme_toggle_button`.

## 5. Screen and component specifications

### 5.1 Device window

Each device window is a native window that `egui` shows as an immediate viewport (`DeviceWindow` in `crates/rv-gui/src/app/device_window.rs`).
The Devices window is the root viewport, and it holds the token setup screen and the devices screen.
A device window holds three regions: the video viewport, the dockable side inspector (`PanelSide::Right`, `Left`, or `Hidden`), and the bottom status bar.

#### Video viewport

The backdrop stays dark (`#090B0E` in Dark Mode, `#0E1116` in Light Mode) so dark video scenes keep contrast.
`rv-engine::frame` re-exports `ActiveArea`, `AreaRule`, and `detect_active_area` to preserve Layer Rule 3.
`PendingFrame` carries `active_area: Rect` next to the `1920x1080` texture.
`egui::Image::uv(...)` crops inactive letterbox bars on the GPU with zero buffer reallocation.
A `1 px` hairline bezel frames the cropped video rectangle.
When no frame shows, a centered card shows `video_area_text` with a spinner for `Starting`, `Booting`, `Connecting`, and `Stopping`.

A `.zip` file drag shows a framed drop overlay over the viewport.

#### Card-free side inspector

The inspector uses no nested cards and wraps its body in `ScrollArea::vertical().auto_shrink([false, false])`.
Four sections divide with `1 px` hairlines:

- **`REMOTE` header and utility row:** An uppercase muted header (`11 pt`) holds a right-aligned keyboard hint icon.
  That icon shows `HELP_TEXT` on pointer hover.
  Below the header, a utility row places a circular crimson `Power` button on the left and `Back` plus `Home` on the right.
- **Squircle D-pad and key rows:** A recessed D-pad well (`#0E1217` dark / `#E2E8EE` light, `10 pt` radius) holds `Up`, `Left`, `OK`, `Right`, and `Down`.
  The center `OK` button uses solid Signal Teal.
  When `SessionView::held_keys` holds a key, that remote button shows a `1.5 px` teal rim (`#38D9C5` dark / `#0B5E58` light).
  Below the D-pad are three rows: `Replay` and `*`, `Rev` / `Play` / `Fwd`, and `V-` / `Mute` / `V+`.
  All 16 keys keep `ButtonTracker` hold-to-repeat behavior and `RemoteButton::hint(mac)` tooltips.
- **`WINDOW AUDIO`:** This section shows an uppercase muted header and a full-width toggle button.
  `"Sound on"` uses a teal tint with a right-aligned teal dot, and `"Sound off"` uses neutral key fill.
  Below the button is a full-width Signal Teal slider (`slider_trailing_fill = true`, `.show_value(false)`) next to a right-aligned `Geist Mono` percentage.
- **`SESSION` and footer:** `SESSION` places a 2-up row (`Sideload` and `Snapshot`) above a full-width `Still` button.
  A rose-crimson `Stop` button with a square icon stays pinned to the bottom of the inspector at standard heights.
  At `640x400`, `Stop` scrolls cleanly below `Still`.

#### Telemetry status bar (`STATUS_HEIGHT = 36.0 pt`)

The left group shows a live status dot, the bold device name, `STB`/`TV` and monospace firmware chips, and a semantic state pill.
A muted video transport label appears next to the state pill.
The right group pins the `Geist Mono` runtime clock (`12:34 / 1:00:00`) and the Signal Teal `USD` cost pill (`USD 0.04`).
Next to them are the theme toggle, the `Devices` button, the panel toggle, and the `Remote: <side>` button.
The `Devices` button is always on, and it brings the Devices window to the front.
The panel toggle hides the inspector, and shows it again at the last side.
`status_line()` stays intact for tests and accessibility.

#### Overlay HUD banners

Runtime 5-minute warnings (`#1A1400` on `#F5B82E`) and timed messages draw as overlay HUD banners above the video viewport.
Each banner applies a maximum width and wraps long lines.
Overlay banners shift no layout geometry and never overlap the `Hide` or status bar controls at `640x400`.

### 5.2 Token setup screen

The token setup screen places a low-emphasis theme toggle at the top right.
It centers a single-elevation card (`460 pt` maximum width, `24 pt` inner margin, `10 pt` radius) inside `ScrollArea::vertical()`.
The card header pairs the monitor-play emblem with the `Roku Vision` title and one short subtitle line.
Below the header, four circular teal step badges (`1` to `4`) show the steps from `TOKEN_STEPS`.
A `1 px` hairline divides the steps from the input block for the personal access token.

The password `TextEdit` uses the recessed input surface, a clear border, hint text, and an inline show/hide eye toggle.
Helper text below the input confirms storage in the key store of the operating system.
Inline errors show in a crimson banner, and a spinner appears while `token_busy` is `true`.
A full-width Signal Teal `"Check and save"` button submits the token.

### 5.3 Devices screen

The devices screen starts with a padded single-row header.
The left side shows the monitor-play emblem, bold `"Devices"`, a count pill, a vertical hairline, and live status pills (`running`, `pending`, `shutdown`).
The right side shows the theme button, `Refresh` (with a spinner when active), and the Signal Teal `"+ New device"` button.

Below the header is a full-width single-elevation table (`10 pt` radius) inside `ScrollArea::both()`.
`egui::Grid::new("rv-devices-grid").num_columns(6)` sets `cell_margin(...)`, `min_row_height(44.0)`, and uppercase headers (`NAME`, `TYPE`, `STATUS`, `FIRMWARE`, `RUN`, `ACTION`).
Each row shows a bold name, a compact `stb` or `tv` chip, a status pill with a dot, and `Geist Mono` firmware.
The run column shows secondary text and an amber caution pill for foreign runs.
The action column shows solid Signal Teal `Start` for `shutdown` devices or teal-outlined `Attach` for active runs.
A device with a device window shows a secondary `Show` button that brings that window to the front.

When the device list is empty, a centered empty state shows a monitor-play graphic, short text, and a Signal Teal `"+ New device"` button.
While the first device list loads, the center area shows a plain spinner.

### 5.4 Modal dialogs

All seven dialogs (`NewDevice`, `Start`, `Approval`, `Sideload`, `Snapshot`, `StopConfirm`, `QuitConfirm`) share `theme::modal_frame`.
The frame uses `20 pt` inner margin, `380` to `460 pt` width, and `12 pt` corner radius.
Each dialog shows a title header, a `1 px` hairline, an aligned form grid, and a right-aligned `Cancel` / CTA footer.

- `Start` uses full-width `ComboBox` controls so `"Last state (live)"` and `"Firmware of the snapshot"` never clip, and shows a spinner during load.
- `Sideload` shows an upfront amber notice when `dev_password` is absent.
- `NewDevice`, `Sideload`, and `Snapshot` focus the primary `TextEdit` when they open and submit valid input on `Enter`.
- `QuitConfirm` lists each device window and tells which runs stop. Its CTA is a danger button when a run stops.
- Each dialog handles `should_close()` (`Esc` and backdrop click) and obeys `busy`.
- `DeviceWindow::draw()` records `dialog_was_open` before it draws a modal and skips `process_viewer_input` when `dialog_was_open || self.dialog.is_some()`.
  This check makes sure `Enter` or `Esc` never leaks to the device when a modal closes.

### 5.5 Application icon

The application icon in `packaging/icon/roku-vision.svg` keeps the original `MIT OR Apache-2.0` antenna-free monitor-and-play mark.
It uses a Slate-Teal gradient (`#0B3B49` to `#0B6E67`), a `#FFFFFF` monitor outline, and a `#5EEAD4` play triangle.
`scripts/make-icons.sh` builds the `.png`, `.icns`, `.ico`, and Windows `.res` icon assets from that SVG file.

## 6. Motion rules

Use `egui::Context::animate_bool_responsive` (`120` to `180 ms`) for fills, hover borders, `Sound on` tint, and held-key rims.
Follow these motion rules:

- Do not animate scale on focus or hover.
- Do not add idle pulse loops, decorative shimmer, or bounce effects.
- Do not shift layout geometry when warnings, toasts, or focus outlines appear.
- Show spinners only for real asynchronous work (`token_busy`, `devices_loading`, start choice loads, and session or video transitions).

## 7. Design guardrails

Each screen and widget in `crates/rv-gui` obeys these prohibitions:

- Do not put a card inside a card.
  Declare elevation one time for each container.
- Do not paint gradient text, one-sided accent bars on rounded boxes, heavy drop shadows, or decorative blur layers.
- Do not use ASCII arrows (`^`, `<`, `>`, `v`, `<<`, `>||`, `>>`) or emoji as visual button icons.
  Paint uniform `1.5 px` vector icons with `egui::Painter`.
- Do not add decorative eyebrow kickers above titles or arbitrary section numbers (`01`, `02`).
- Do not put inline RGB literals in `crates/rv-gui/src/app.rs`.
  Read each color from `theme.rs`.
- Do not show fake counts, placeholder metrics, or synthetic status values.
  Show only live engine state.

## 8. Responsive breakpoints

The window sets `MIN_WINDOW = [640.0, 400.0]` and adapts across three layout tiers:

| Tier | Window size (`pt`) | Inspector width (`pt`) | Adaptations |
|---|---|---|---|
| Minimum floor | `640x400` (constrained height) | `200` | Vertical `ScrollArea` on inspector and Token card; `ScrollArea::both()` on Devices grid; wrapped overlay HUD; `Stop` scrolls below `Still` |
| Compact | Width `640` to `899` (`< 900`) | `200` | Status bar hides `STB`/`TV` and firmware chips; keeps live dot, device name, clock, cost, theme toggle, `Remote: <side>`, and `Devices` |
| Comfortable | Width `>= 900` (default `1508x756`) | `228` | Full telemetry status bar, wide D-pad proportions, and bottom-pinned `Stop` footer; fits inside a `1512 pt` logical laptop width |

## 9. Module map and preserved contracts

| File | Responsibility |
|---|---|
| `crates/rv-gui/assets/fonts/` | Static `.ttf` files for `Geist` and `Geist Mono` `v1.10.0` and `OFL.txt` |
| `crates/rv-gui/src/fonts.rs` | Font registration into `egui::FontDefinitions` with `egui` symbol fallbacks |
| `crates/rv-gui/src/theme.rs` | Dark and Light semantic palettes, `ThemePreference`, `egui::Style` setup, and reusable widget helpers |
| `crates/rv-gui/src/icons.rs` | Zero-dependency `1.5 px` HiDPI `egui::Painter` vector icons |
| `crates/rv-gui/src/layout.rs` | `PANEL_WIDTH`, `STATUS_HEIGHT`, `MIN_WINDOW`, `default_window_size`, responsive width helpers, and aspect fit |
| `crates/rv-gui/src/panel.rs` | `RemoteButton`, `PANEL_ROWS`, `PANEL_ACTIONS`, `ButtonTracker`, and key tooltips |
| `crates/rv-gui/src/screens.rs` | `Screen`, `TOKEN_STEPS`, `DeviceRow`, `StartChoices`, `StartForm`, and form checks |
| `crates/rv-gui/src/status.rs` | `HELP_TEXT`, `status_line`, `format_clock`, `format_cost`, `runtime_warning`, and `video_area_text` |
| `crates/rv-gui/src/controller.rs` | Async engine controller, `PendingFrame` with `active_area`, and frame feeder |
| `crates/rv-gui/src/app.rs` | `RvApp`, the Devices window (Token Setup and Devices), the viewports of the device windows, and unified modal dialogs |
| `crates/rv-gui/src/app/device_window.rs` | `DeviceWindow`: the session, video, sound, keys, script, and dialog of one device window |
| `crates/rv-engine/src/frame.rs` | Re-export of `ActiveArea`, `AreaRule`, and `detect_active_area` for `rv-gui` |
| `packaging/icon/roku-vision.svg` | Signal Teal source SVG for `.png`, `.icns`, `.ico`, and `.res` icon assets |

Each UI phase keeps these technical and test contracts intact:

- Workspace rules: ten crates total, `#![forbid(unsafe_code)]` in `rv-gui`, Layer Rules 1 to 5, and headless `--no-default-features` builds free of `wgpu` and bundled fonts.
- Current API and unit test contracts: `PANEL_ROWS`, `PANEL_ACTIONS`, `RemoteButton::label()`, `status_line()`, `TOKEN_STEPS`, `"Check and save"`, and `"Sound on"` / `"Sound off"`.
- Full repository gates: `scripts/gates.sh` (`fmt`, `clippy`, `nextest`, `doc`, `deny`, `machete`, and `--no-default-features` checks).
