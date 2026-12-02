//! Colors. Two layers live here:
//!
//! - The token layer ([`Theme`]): the dark and light glass palettes as data, a model of GPUI's blend ([`composite`]), and the
//!   contrast rule the palettes are tested against. Views read the current [`Theme`] with [`current`].
//! - The terminal colors. Values are the `0xrrggbb` passed to GPUI `rgb()`.

use gpui::{App, FontWeight, Global, Hsla, WindowBackgroundAppearance, rgb};
use gpui_component::{Theme as UiTheme, ThemeMode};

use crate::appearance::{Glass, Mode};

/// Default terminal text and background. On connect, the app sends these two colors to the daemon with `ToDaemon::Colors`, which
/// answers OSC 10/11 with them. The background is the pane's own color, the `terminal` token, so what an app learns from OSC 11, the
/// input method's composing fill and inverse video match the pane (Ruling G-R4).
pub const TERM_FG: u32 = 0xd0d3da;
pub const TERM_BG: u32 = 0x0b0c10;
pub const TERM_CURSOR: u32 = 0xd0d3da;
/// The background of selected terminal text and of the find box's matches. The text keeps its own color.
pub const TERM_SELECTION: u32 = 0x2f323a;

/// ANSI 0–15.
pub const ANSI: [u32; 16] = [
    0x1e2128, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xd0d3da, //
    0x5c6370, 0xef8a92, 0xb5d99c, 0xf0d197, 0x8cc5f5, 0xd898e6, 0x7fcbd5, 0xffffff,
];

/// Color number `i` of the 256-color palette. 0–15 are [`ANSI`], 16–231 are the xterm 6×6×6 cube, and 232–255 are the gray ramp.
pub fn indexed(i: u8) -> u32 {
    const LEVELS: [u32; 6] = [0, 95, 135, 175, 215, 255];
    match i {
        0..=15 => ANSI[usize::from(i)],
        16..=231 => {
            let n = u32::from(i - 16);
            let (r, g, b) = (
                LEVELS[(n / 36) as usize],
                LEVELS[(n / 6 % 6) as usize],
                LEVELS[(n % 6) as usize],
            );
            r << 16 | g << 8 | b
        }
        232..=255 => {
            let v = 8 + 10 * u32::from(i - 232);
            v << 16 | v << 8 | v
        }
    }
}

/// A `#rrggbb` string.
pub fn hex(color: u32) -> String {
    format!("#{color:06x}")
}

/// A color with its own alpha. `rgb` is `0xrrggbb`; `alpha` is 0.0 (clear) to 1.0 (solid).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tint {
    pub rgb: u32,
    pub alpha: f32,
}

impl Tint {
    pub const fn solid(rgb: u32) -> Tint {
        Tint { rgb, alpha: 1.0 }
    }

    pub fn hsla(self) -> Hsla {
        Hsla {
            a: self.alpha,
            ..Hsla::from(rgb(self.rgb))
        }
    }
}

const fn tint(rgb: u32, alpha: f32) -> Tint {
    Tint { rgb, alpha }
}

/// Every color the views draw with, for one look: dark or light, glass or opaque.
///
/// Surfaces are drawn bottom to top, and each one only adds to what is below it: the window tint over the blurred wallpaper, then a
/// `panel` (the task list, the tab bar, the center pane), then a `panel_strong` (the selected row, the active tab), a `row_pending`, a
/// [`Theme::hover`], or the launcher's `sheet` (and on it [`Theme::sheet_row_fill`]); the `terminal` fill replaces `panel` in the
/// center pane. A control that has a fill lights its edge on hover instead of adding more, because in `balanced` those stacks are at
/// the 0.92 alpha cap already. No text sits on the bare window tint: the title row holds only the tab capsule. See [`composite`] for
/// how GPUI blends such a stack.
/// Text and status colors are solid: a translucent glyph would let the wallpaper through it.
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub dark: bool,
    /// Translucent surfaces over a blurred window. `false` is the opaque variant.
    pub glass: bool,
    /// Painted once over the whole window, by gpui-component's `Root`, so views must not paint it again.
    pub window_tint: Tint,
    pub panel: Tint,
    /// Selected row, active tab, the "New task" capsule.
    pub panel_strong: Tint,
    /// The launcher and dialogs.
    pub sheet: Tint,
    /// The 1 px line around a floating surface.
    pub edge: Tint,
    /// The brighter 1 px line along a floating surface's top edge.
    pub highlight: Tint,
    /// The drop shadow of a floating surface.
    pub shadow: Tint,
    /// The terminal pane. Dark in both modes, and solid at every glass level: it covers the wallpaper so session output reads as
    /// it always has (Rulings G-R2, G-R14), and it is [`TERM_BG`].
    pub terminal: Tint,
    pub text: Tint,
    pub text_secondary: Tint,
    /// Hints and other non-essential text.
    pub text_tertiary: Tint,
    /// The fill of the one action that matters (Allow), and focus.
    pub accent: Tint,
    /// The accent as text or as a symbol on glass.
    pub accent_text: Tint,
    /// The label on an `accent` fill.
    pub on_accent: Tint,
    /// Status symbols: Needs approval ◆, Working ◐, Done ✓, Idle ○.
    pub approval: Tint,
    pub working: Tint,
    pub done: Tint,
    pub idle: Tint,
    /// The fill and the edge of a row that waits for approval. A chat session's request cards (Approval, Question, Plan) wear them too.
    pub row_pending: Tint,
    pub row_pending_edge: Tint,
    /// Status symbols and counts that went wrong: a failed tool's ✗, a diff's −N.
    pub error: Tint,
    /// The sunken fill on the chat pane: tool rows, the Edit card and code blocks.
    pub scrim: Tint,
    /// The fill behind inline code in Markdown. gpui-component paints it as a text-run background in its `accent`, which the chat
    /// pane sets to this only while its Markdown lays out (Rulings T7-R1, T7-R2).
    pub code_inline: Tint,
    /// The tint of a diff's added and removed lines, on the Edit card's `scrim`, and their text.
    pub diff_add: Tint,
    pub diff_remove: Tint,
    pub diff_add_text: Tint,
    pub diff_remove_text: Tint,
    /// The subagent card: a glass fill fainter than the message bubble (`panel_strong`).
    pub subagent_card: Tint,
    /// A queued message's bubble: half the bubble's fill (Ruling M-R2). Its text is `text_secondary`.
    pub bubble_queued: Tint,
    /// The command box on a request card, and the key hint pills on its plain buttons. Where the card's stack is at the 0.92 alpha
    /// cap (`balanced`) they are clear (alpha 0), and show by their text alone, like the launcher's key capsules (Ruling G-R15).
    pub command: Tint,
    pub kbd: Tint,
    /// A key hint's pill on an `accent` button. It sits on a solid fill, so it stays translucent in the opaque palettes too.
    pub accent_kbd: Tint,
    /// The chat input box is `panel_strong`. On it: the capsules (the profile chip, the pickers, attachment chips, the lit `/`
    /// completion), the round attach button, and the stop button with its square. Where the box's stack is at the 0.92 alpha cap
    /// (`balanced`) the translucent ones are clear and show by their text (Ruling G-R15).
    pub input_capsule: Tint,
    pub attach: Tint,
    pub stop: Tint,
    pub stop_glyph: Tint,
    /// The weight of `text_secondary` and `text_tertiary`: one step heavier in `clear`, where more wallpaper shows behind them.
    pub secondary_weight: FontWeight,
}

impl Theme {
    /// Dark glass. Over a white wallpaper the leftover (1 − Σα) of the backdrop is what the light text has to beat, so a panel stack
    /// sums to 0.84. Half of that is the panels' own slate fill, not the window tint: the gaps between the panels show half the
    /// blurred wallpaper, and the panels read as darker glass over it (over white, gap 141 and panel 67; over black, 13 and 26).
    pub fn dark_glass() -> Theme {
        Theme {
            dark: true,
            glass: true,
            window_tint: tint(0x1a1d27, 0.50),
            panel: tint(0x343844, 0.34),
            panel_strong: tint(0xffffff, 0.08),
            sheet: tint(0xffffff, 0.08),
            edge: tint(0xffffff, 0.14),
            highlight: tint(0xffffff, 0.36),
            shadow: tint(0x000000, 0.28),
            terminal: Tint::solid(TERM_BG),
            text: Tint::solid(0xf5f6f8),
            text_secondary: Tint::solid(0xc2c5cc),
            text_tertiary: Tint::solid(0xa6aab3),
            accent: Tint::solid(0xe5c07b),
            accent_text: Tint::solid(0xe5c07b),
            on_accent: Tint::solid(0x1b1d23),
            approval: Tint::solid(0xe5c07b),
            working: Tint::solid(0x56b6c2),
            done: Tint::solid(0x98c379),
            idle: Tint::solid(0xa6aab3),
            row_pending: tint(0xe5c07b, 0.08),
            row_pending_edge: tint(0xe5c07b, 0.45),
            // The stack has 0.08 left under the cap: a faint scrim, and diff tints on it.
            error: Tint::solid(0xf59aa1),
            scrim: tint(0x000000, 0.04),
            code_inline: tint(0x000000, 0.06),
            diff_add: tint(0x98c379, 0.04),
            diff_remove: tint(0xe06c75, 0.04),
            diff_add_text: Tint::solid(0xc3e0ad),
            diff_remove_text: Tint::solid(0xf8c8cc),
            subagent_card: tint(0xffffff, 0.04),
            bubble_queued: tint(0xffffff, 0.04),
            command: tint(0x000000, 0.0),
            kbd: tint(0xffffff, 0.0),
            accent_kbd: tint(0x000000, 0.12),
            // The input box's `panel_strong` takes the stack to the cap: its capsules and round buttons show by text and edge.
            input_capsule: tint(0x000000, 0.0),
            attach: tint(0xffffff, 0.0),
            stop: tint(0xffffff, 0.0),
            stop_glyph: Tint::solid(0xf5f6f8),
            secondary_weight: FontWeight::NORMAL,
        }
    }

    /// Light glass. Over a black wallpaper white layers only reach 1 − Π(1 − α) of white, so the window tint is heavy and the text
    /// colors are darker than a flat light theme would use.
    pub fn light_glass() -> Theme {
        Theme {
            dark: false,
            glass: true,
            window_tint: tint(0xffffff, 0.70),
            panel: tint(0xffffff, 0.12),
            panel_strong: tint(0xffffff, 0.10),
            sheet: tint(0xffffff, 0.10),
            edge: tint(0x000000, 0.06),
            highlight: tint(0xffffff, 0.95),
            shadow: tint(0x3c465a, 0.16),
            terminal: Tint::solid(TERM_BG),
            text: Tint::solid(0x1d1d1f),
            text_secondary: Tint::solid(0x3f3f43),
            text_tertiary: Tint::solid(0x5a5a5f),
            accent: Tint::solid(0xe5c07b),
            accent_text: Tint::solid(0x6b4700),
            on_accent: Tint::solid(0x1b1d23),
            approval: Tint::solid(0x6b4700),
            working: Tint::solid(0x0b5c66),
            done: Tint::solid(0x1f5a14),
            idle: Tint::solid(0x5a5a5f),
            row_pending: tint(0xe5c07b, 0.10),
            row_pending_edge: tint(0x9a6a12, 0.55),
            error: Tint::solid(0x9e3024),
            scrim: tint(0x000000, 0.04),
            code_inline: tint(0x000000, 0.06),
            diff_add: tint(0x3e8e2f, 0.06),
            diff_remove: tint(0xc4473a, 0.06),
            diff_add_text: Tint::solid(0x1a4a14),
            diff_remove_text: Tint::solid(0x7a2018),
            subagent_card: tint(0xffffff, 0.05),
            bubble_queued: tint(0xffffff, 0.05),
            command: tint(0xffffff, 0.0),
            kbd: tint(0x000000, 0.0),
            accent_kbd: tint(0x000000, 0.10),
            input_capsule: tint(0x000000, 0.0),
            attach: tint(0x000000, 0.0),
            // The mockup's stop button in light: solid and inverted, a white square on near-black.
            stop: Tint::solid(0x1d1d1f),
            stop_glyph: Tint::solid(0xffffff),
            secondary_weight: FontWeight::NORMAL,
        }
    }

    /// Dark clear, the default: the mockup's translucency. A panel stack sums to 0.59, so 41 % of the blurred wallpaper shows
    /// through it, as in the mockup. Most of the coverage is the window tint, with a thin white glass for the panels. Over a white
    /// wallpaper a panel is then a mid grey (`#828387`), so the text is white, the secondary and tertiary text are brighter and
    /// heavier, and the status colors are lighter than [`Theme::dark_glass`]'s; they meet `clear`'s floors there (spec 7) and the
    /// full ones over black.
    pub fn dark_clear() -> Theme {
        Theme {
            window_tint: tint(0x15171f, 0.53),
            panel: tint(0xffffff, 0.06),
            panel_strong: tint(0xffffff, 0.14),
            sheet: tint(0xffffff, 0.12),
            text: Tint::solid(0xffffff),
            text_secondary: Tint::solid(0xe6e8ec),
            text_tertiary: Tint::solid(0xc0c3ca),
            working: Tint::solid(0x8cd3dd),
            done: Tint::solid(0xb5d99c),
            idle: Tint::solid(0xc0c3ca),
            row_pending: tint(0xe5c07b, 0.12),
            // The mockup's own fills: the stack has room for them here.
            error: Tint::solid(0xffa8ae),
            scrim: tint(0x000000, 0.18),
            code_inline: tint(0x000000, 0.22),
            diff_add: tint(0x98c379, 0.14),
            diff_remove: tint(0xe06c75, 0.14),
            subagent_card: tint(0xffffff, 0.06),
            bubble_queued: tint(0xffffff, 0.07),
            command: tint(0x000000, 0.18),
            kbd: tint(0xffffff, 0.12),
            input_capsule: tint(0x000000, 0.18),
            // The pickers' fill, not the mockup's white 0.08 and 0.14 glass (capture fix round 2). On the box a white layer of alpha a
            // moves a pixel by a·(1 − c − B), c being the box's color and B the wallpaper's ([`composite`]): over a light grey
            // wallpaper that is about 0, and the circles vanish. A black fill always darkens.
            attach: tint(0x000000, 0.18),
            stop: tint(0x000000, 0.18),
            stop_glyph: Tint::solid(0xffffff),
            secondary_weight: FontWeight::MEDIUM,
            ..Theme::dark_glass()
        }
    }

    /// Light clear, the default: the mockup's translucency. A panel stack sums to 0.71, so 29 % of the wallpaper shows through it.
    /// Over a black wallpaper a panel is then a mid grey (`#979797`), so the secondary, tertiary and status colors are darker than
    /// [`Theme::light_glass`]'s, and the secondary and tertiary text heavier.
    pub fn light_clear() -> Theme {
        Theme {
            window_tint: tint(0xffffff, 0.26),
            panel: tint(0xffffff, 0.45),
            text_secondary: Tint::solid(0x262629),
            text_tertiary: Tint::solid(0x444448),
            accent_text: Tint::solid(0x4f3400),
            approval: Tint::solid(0x4f3400),
            working: Tint::solid(0x084750),
            done: Tint::solid(0x16440e),
            idle: Tint::solid(0x444448),
            error: Tint::solid(0x7a1a10),
            diff_add: tint(0x3e8e2f, 0.10),
            diff_remove: tint(0xc4473a, 0.10),
            diff_add_text: Tint::solid(0x0a2a08),
            diff_remove_text: Tint::solid(0x460c07),
            subagent_card: tint(0xffffff, 0.20),
            command: tint(0xffffff, 0.11),
            kbd: tint(0x000000, 0.07),
            input_capsule: tint(0x000000, 0.05),
            attach: tint(0x000000, 0.05),
            secondary_weight: FontWeight::MEDIUM,
            ..Theme::light_glass()
        }
    }

    /// The same palette with every surface turned solid. Each surface token becomes what its stack looks like over a neutral backdrop
    /// (a near-black, so the panels stand off the window as they do in glass, or a light gray), so it keeps the glass look without
    /// needing a wallpaper. `shadow` stays translucent: a shadow needs its alpha to fade out.
    pub fn opaque(&self) -> Theme {
        let base = if self.dark { 0x0e1016 } else { 0xe8e8ed };
        let solid = |stack: &[Tint]| Tint::solid(composite(stack, base));
        let (w, p) = (self.window_tint, self.panel);
        Theme {
            glass: false,
            window_tint: solid(&[w]),
            panel: solid(&[w, p]),
            panel_strong: solid(&[w, p, self.panel_strong]),
            sheet: solid(&[w, p, self.sheet]),
            terminal: solid(&[w, self.terminal]),
            edge: solid(&[w, p, self.edge]),
            highlight: solid(&[w, p, self.highlight]),
            row_pending: solid(&[w, p, self.row_pending]),
            row_pending_edge: solid(&[w, p, self.row_pending_edge]),
            scrim: solid(&[w, p, self.scrim]),
            code_inline: solid(&[w, p, self.code_inline]),
            diff_add: solid(&[w, p, self.scrim, self.diff_add]),
            diff_remove: solid(&[w, p, self.scrim, self.diff_remove]),
            subagent_card: solid(&[w, p, self.subagent_card]),
            bubble_queued: solid(&[w, p, self.bubble_queued]),
            command: solid(&[w, p, self.row_pending, self.command]),
            kbd: solid(&[w, p, self.row_pending, self.kbd]),
            input_capsule: solid(&[w, p, self.panel_strong, self.input_capsule]),
            attach: solid(&[w, p, self.panel_strong, self.attach]),
            stop: solid(&[w, p, self.panel_strong, self.stop]),
            ..self.clone()
        }
    }

    /// A control without a fill, under the pointer: raised one step, to half a `panel_strong`.
    pub fn hover(&self) -> Tint {
        Tint {
            alpha: self.panel_strong.alpha / 2.,
            ..self.panel_strong
        }
    }

    /// The fill of the launcher's lit or hovered row, as in the mockup: `panel_strong`, where the sheet's stack leaves room for it
    /// under the 0.92 alpha cap (`clear`). Otherwise `None` (`balanced`'s sheet is at the cap, and solid surfaces have no room), and the
    /// row shows by its edge and highlight.
    pub fn sheet_row_fill(&self) -> Option<Tint> {
        let stack = [self.window_tint, self.panel, self.sheet, self.panel_strong];
        let sum: f32 = stack.iter().map(|t| t.alpha).sum();
        (sum <= 0.92 + 1e-6).then_some(self.panel_strong)
    }

    /// The window's own background: blurred wallpaper for glass, plain for the opaque variants.
    pub fn window_background(&self) -> WindowBackgroundAppearance {
        if self.glass {
            WindowBackgroundAppearance::Blurred
        } else {
            WindowBackgroundAppearance::Opaque
        }
    }
}

/// The theme for a mode and glass level. `system_dark` is the window's appearance; `reduce_transparency` is the macOS accessibility
/// setting, which makes any level `solid`. `solid` is the balanced palette made opaque. The caller reads those (see
/// `appearance::reduce_transparency`), so this stays pure.
pub fn resolve(mode: Mode, system_dark: bool, glass: Glass, reduce_transparency: bool) -> Theme {
    let dark = match mode {
        Mode::System => system_dark,
        Mode::Dark => true,
        Mode::Light => false,
    };
    let balanced = if dark {
        Theme::dark_glass()
    } else {
        Theme::light_glass()
    };
    match glass {
        _ if reduce_transparency => balanced.opaque(),
        Glass::Clear if dark => Theme::dark_clear(),
        Glass::Clear => Theme::light_clear(),
        Glass::Balanced => balanced,
        Glass::Solid => balanced.opaque(),
    }
}

fn channels(rgb: u32) -> [f64; 3] {
    [16, 8, 0].map(|shift| f64::from((rgb >> shift) & 0xff) / 255.0)
}

/// What a stack of translucent layers, painted bottom to top over `backdrop`, looks like on screen, as GPUI 0.2.2's Metal renderer
/// blends it (`gpui/src/platform/mac/metal_renderer.rs`, `build_pipeline_state`, used for quads and text):
///
/// - RGB uses `SourceAlpha`, `OneMinusSourceAlpha`: the ordinary "over", into a layer cleared to transparent black.
/// - Alpha uses `One`, `One`: coverage **adds** (and the 8-bit target clamps it at 1).
///
/// macOS then treats the window's layer as premultiplied, `result = color + (1 − coverage) · backdrop`. So the layers keep their ideal
/// "over" color, but the wallpaper only shows at `max(0, 1 − Σα)` (not `Π(1 − α)`), and when `Σα > 1` the light that "over" would have
/// kept from the lower layers is gone (black), not wallpaper. A stack whose alphas sum to 0.92 leaves 8%.
pub fn composite(stack: &[Tint], backdrop: u32) -> u32 {
    let (mut color, mut coverage) = ([0.0_f64; 3], 0.0_f64);
    for layer in stack {
        let a = f64::from(layer.alpha);
        for (v, c) in color.iter_mut().zip(channels(layer.rgb)) {
            *v = c * a + *v * (1.0 - a);
        }
        coverage = (coverage + a).min(1.0);
    }
    let back = channels(backdrop);
    let byte =
        |i: usize| ((color[i] + (1.0 - coverage) * back[i]).clamp(0.0, 1.0) * 255.0).round() as u32;
    byte(0) << 16 | byte(1) << 8 | byte(2)
}

/// The WCAG 2.x contrast ratio of two `0xrrggbb` colors, 1.0 to 21.0.
pub fn contrast(fg: u32, bg: u32) -> f64 {
    let luminance = |rgb: u32| {
        let [r, g, b] = channels(rgb).map(|v| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (a, b) = (luminance(fg), luminance(bg));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The letter color on a profile chip: dark or white, whichever contrasts more with the chip's own color.
pub fn chip_text(chip_rgb: u32) -> u32 {
    const DARK: u32 = 0x1b1d23;
    if contrast(DARK, chip_rgb) >= contrast(0xffffff, chip_rgb) {
        DARK
    } else {
        0xffffff
    }
}

/// The theme the views draw with, as a GPUI global.
pub struct CurrentTheme(pub Theme);

impl Global for CurrentTheme {}

/// The theme the views draw with. Every view reads it while drawing, so installing another one and refreshing repaints them all.
pub fn current(cx: &App) -> &Theme {
    &cx.global::<CurrentTheme>().0
}

/// Makes `theme` the current theme and mirrors it into gpui-component's (its mode, and the colors of the widgets mine still uses).
///
/// `Root` paints `background`, and the title bar paints `title_bar`: `background` is `window_tint`, painted once for the whole window
/// so the blur shows under it, and the title bar is clear.
pub fn install(cx: &mut App, theme: &Theme) {
    cx.set_global(CurrentTheme(theme.clone()));
    UiTheme::change(
        if theme.dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        },
        None,
        cx,
    );
    mirror(UiTheme::global_mut(cx), theme);
}

/// What [`install`] sets in gpui-component's theme. `accent` keeps gpui-component's own: its menus hover on it (the text boxes'
/// right-click menu), and the chat pane's Markdown sets it to `code_inline` only while it lays out (`chat::view`, Ruling T7-R2).
fn mirror(t: &mut UiTheme, theme: &Theme) {
    let clear = Hsla::transparent_black();
    t.background = theme.window_tint.hsla();
    t.foreground = theme.text.hsla();
    t.border = theme.edge.hsla();
    t.muted_foreground = theme.text_secondary.hsla();
    t.title_bar = clear;
    t.title_bar_border = clear;
    t.sidebar = clear;
    t.sidebar_border = theme.edge.hsla();
    t.sidebar_foreground = theme.text.hsla();
    t.sidebar_accent = theme.panel_strong.hsla();
    t.sidebar_accent_foreground = theme.text.hsla();
    t.scrollbar = clear;
    t.scrollbar_thumb = theme.text_tertiary.hsla();
    t.scrollbar_thumb_hover = theme.text_secondary.hsla();
    // Input box (the launcher's `n`): the border is the edge, the focus border is the secondary text color, and the cursor is the text color.
    t.input = theme.edge.hsla();
    t.ring = theme.text_secondary.hsla();
    t.caret = theme.text.hsla();
    // The chat pane's Markdown (gpui-component's TextView): links in `link`, code in the mono font.
    t.link = theme.accent_text.hsla();
    t.mono_font_family = crate::terminal::FONT_FAMILY.into();
    t.mono_font_size = gpui::px(12.5);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(rgb: u32, alpha: f32) -> Tint {
        Tint { rgb, alpha }
    }

    /// gpui-component's `accent` stays its own after `install`: its menus hover on it, and only the chat pane's Markdown sets it to
    /// `code_inline`, while it lays out (Ruling T7-R2).
    #[test]
    fn install_leaves_accent_to_gpui_component() {
        for (name, th) in palettes() {
            let mut ui = UiTheme::default();
            let accent = ui.accent;
            mirror(&mut ui, &th);
            assert_eq!(ui.accent, accent, "{name}");
            assert_eq!(ui.link, th.accent_text.hsla(), "{name}");
        }
    }

    #[test]
    fn palette_matches_xterm() {
        assert_eq!(indexed(1), 0xe06c75);
        assert_eq!(indexed(15), 0xffffff);
        assert_eq!(indexed(16), 0x000000);
        assert_eq!(indexed(21), 0x0000ff);
        assert_eq!(indexed(196), 0xff0000);
        assert_eq!(indexed(231), 0xffffff);
        assert_eq!(indexed(232), 0x080808);
        assert_eq!(indexed(255), 0xeeeeee);
        assert_eq!(hex(TERM_BG), "#0b0c10");
    }

    #[test]
    fn composite_matches_gpui_blend() {
        // A stack whose alphas sum to 1 or more hides the backdrop completely.
        assert_eq!(
            composite(&[t(0x000000, 0.6), t(0x000000, 0.6)], 0xffffff),
            0x000000
        );
        // No layer, or a clear one, is the backdrop.
        assert_eq!(composite(&[], 0xabcdef), 0xabcdef);
        assert_eq!(composite(&[t(0x123456, 0.0)], 0xabcdef), 0xabcdef);
        // One layer is the ordinary "over".
        assert_eq!(composite(&[t(0x000000, 0.5)], 0xffffff), 0x808080);
        // The wallpaper shows through at 1 - Σα, not Π(1 - α): two 0.3 layers leave 0.4, not 0.49.
        assert_eq!(
            composite(&[t(0x000000, 0.3), t(0x000000, 0.3)], 0xffffff),
            0x666666
        );
        // Past full coverage the missing light is black, not wallpaper: 0.6 then 0.6 of white is 0.84, not 1.0.
        assert_eq!(
            composite(&[t(0xffffff, 0.6), t(0xffffff, 0.6)], 0x000000),
            0xd6d6d6
        );
    }

    #[test]
    fn contrast_known_values() {
        assert!((contrast(0x000000, 0xffffff) - 21.0).abs() < 0.01);
        assert!((contrast(0xffffff, 0x000000) - 21.0).abs() < 0.01);
        assert!((contrast(0x777777, 0xffffff) - 4.48).abs() < 0.01);
    }

    const BACKDROPS: [u32; 2] = [0xffffff, 0x000000];

    /// Every palette `resolve` gives: the levels' (`clear`, `balanced`) and `solid`'s (the balanced palettes made opaque).
    fn palettes() -> [(&'static str, Theme); 6] {
        [
            ("dark clear", Theme::dark_clear()),
            ("light clear", Theme::light_clear()),
            ("dark glass", Theme::dark_glass()),
            ("light glass", Theme::light_glass()),
            ("dark opaque", Theme::dark_glass().opaque()),
            ("light opaque", Theme::light_glass().opaque()),
        ]
    }

    /// The surfaces text is drawn on, bottom to top. The terminal pane has its own rule. The bare window tint is not one: the title
    /// row holds only the tab capsule, the message bar is a capsule, the offline banner is a box in the task list, and the sheet
    /// sits in the center pane (Ruling G-R3). Everything on the sheet is on `[window_tint, panel, sheet]`, and the lit or hovered launcher row
    /// adds [`Theme::sheet_row_fill`] where the alpha cap leaves room for it; the clear key capsules and the hints add no fill. The
    /// lit row's key is `on_accent` on the solid `accent`.
    fn surface_stacks(th: &Theme) -> Vec<(&'static str, Vec<Tint>)> {
        let w = th.window_tint;
        let mut stacks = vec![
            ("[window_tint, panel]", vec![w, th.panel]),
            // A row, tab or button without a fill of its own, under the pointer.
            ("[window_tint, panel, hover]", vec![w, th.panel, th.hover()]),
            (
                "[window_tint, panel, panel_strong]",
                vec![w, th.panel, th.panel_strong],
            ),
            (
                "[window_tint, panel, row_pending]",
                vec![w, th.panel, th.row_pending],
            ),
            ("[window_tint, panel, sheet]", vec![w, th.panel, th.sheet]),
            // The chat pane. A user bubble is `panel_strong` and a request card `row_pending`, both above; the plan's Markdown sits on
            // the panel, outside its card. Subagent rows and request-card buttons add no fill (their edge lights instead). Diff
            // lines and inline code hold body text only: see [`text_only_stacks`].
            ("[window_tint, panel, scrim]", vec![w, th.panel, th.scrim]),
            (
                "[window_tint, panel, subagent_card]",
                vec![w, th.panel, th.subagent_card],
            ),
            (
                "[window_tint, panel, bubble_queued]",
                vec![w, th.panel, th.bubble_queued],
            ),
            (
                "[window_tint, panel, row_pending, command]",
                vec![w, th.panel, th.row_pending, th.command],
            ),
            (
                "[window_tint, panel, row_pending, kbd]",
                vec![w, th.panel, th.row_pending, th.kbd],
            ),
            // The chat input box is `panel_strong` (above): its text, placeholder, "Working · 41s" and `/` completions. On it, the
            // capsules (profile chip, pickers, attachments, the lit completion) and the attach button's "+".
            (
                "[window_tint, panel, panel_strong, input_capsule]",
                vec![w, th.panel, th.panel_strong, th.input_capsule],
            ),
            (
                "[window_tint, panel, panel_strong, attach]",
                vec![w, th.panel, th.panel_strong, th.attach],
            ),
        ];
        if let Some(fill) = th.sheet_row_fill() {
            stacks.push((
                "[window_tint, panel, sheet, sheet_row_fill]",
                vec![w, th.panel, th.sheet, fill],
            ));
        }
        stacks
    }

    /// A text token, its full floor and its floor over white in `clear`, and the named stack it sits on.
    type TextOn = (&'static str, Tint, f64, f64, &'static str, Vec<Tint>);

    /// Surfaces that hold only the text named with them, so no other token is checked on them: a diff line's tone on its tint, and
    /// inline code's text on its fill, plain or linked (gpui-component gives a linked code span both; Markdown sits on the panel,
    /// and a user bubble holds plain text). Each with its full floor and its floor over white in `clear`: body text 4.5 and 3.5,
    /// and a link `accent_text`'s own 3 and 2, as on the panel.
    fn text_only_stacks(th: &Theme) -> [TextOn; 4] {
        let (w, p, scrim) = (th.window_tint, th.panel, th.scrim);
        [
            (
                "text",
                th.text,
                4.5,
                3.5,
                "[window_tint, panel, code_inline]",
                vec![w, p, th.code_inline],
            ),
            (
                "accent_text",
                th.accent_text,
                3.0,
                2.0,
                "[window_tint, panel, code_inline]",
                vec![w, p, th.code_inline],
            ),
            (
                "diff_add_text",
                th.diff_add_text,
                4.5,
                3.5,
                "[window_tint, panel, scrim, diff_add]",
                vec![w, p, scrim, th.diff_add],
            ),
            (
                "diff_remove_text",
                th.diff_remove_text,
                4.5,
                3.5,
                "[window_tint, panel, scrim, diff_remove]",
                vec![w, p, scrim, th.diff_remove],
            ),
        ]
    }

    /// Spec 7. Each token has its full floor; `clear` has lower ones over `#ffffff` (the user traded some readability over a bright
    /// wallpaper for translucency), and keeps the full floors over `#000000`.
    #[test]
    fn contrast_floors_hold_for_every_palette() {
        for (name, th) in palettes() {
            let clear = name.ends_with("clear");
            let tokens = [
                ("text", th.text, 4.5, 3.5),
                ("text_secondary", th.text_secondary, 4.5, 3.0),
                ("text_tertiary", th.text_tertiary, 3.0, 2.0),
                ("accent_text", th.accent_text, 3.0, 2.0),
                ("approval", th.approval, 3.0, 2.0),
                ("working", th.working, 3.0, 2.0),
                ("done", th.done, 3.0, 2.0),
                ("idle", th.idle, 3.0, 2.0),
                ("error", th.error, 3.0, 2.0),
            ];
            let holds = |token: &str,
                         tint: Tint,
                         full,
                         over_white,
                         stack_name: &str,
                         stack: &[Tint]| {
                for backdrop in BACKDROPS {
                    let floor = if clear && backdrop == 0xffffff {
                        over_white
                    } else {
                        full
                    };
                    let with_text = [stack, &[tint]].concat();
                    let surface = composite(stack, backdrop);
                    let ratio = contrast(composite(&with_text, backdrop), surface);
                    assert!(
                        ratio >= floor,
                        "{name}: {token} on {stack_name} over {backdrop:06x} is {ratio:.2}:1, needs {floor}"
                    );
                }
            };
            for (stack_name, stack) in surface_stacks(&th) {
                for (token, tint, full, over_white) in tokens {
                    holds(token, tint, full, over_white, stack_name, &stack);
                }
            }
            // Diff lines and inline code.
            for (token, tint, full, over_white, stack_name, stack) in text_only_stacks(&th) {
                holds(token, tint, full, over_white, stack_name, &stack);
            }
            // The label of an accent button.
            assert_eq!(th.accent.alpha, 1.0, "{name}: accent is solid");
            assert_eq!(th.on_accent.alpha, 1.0, "{name}: on_accent is solid");
            let ratio = contrast(th.on_accent.rgb, th.accent.rgb);
            assert!(ratio >= 4.5, "{name}: on_accent on accent is {ratio:.2}:1");
            // Allow's key hint: its letter on the pill over the solid accent.
            let pill = composite(&[th.accent, th.accent_kbd], th.accent.rgb);
            let ratio = contrast(th.on_accent.rgb, pill);
            assert!(
                ratio >= 4.5,
                "{name}: on_accent on [accent, accent_kbd] is {ratio:.2}:1"
            );
            // The stop button's square on its round fill, on the input box: a symbol.
            let (full, over_white) = (3.0, 2.0);
            let stop = vec![th.window_tint, th.panel, th.panel_strong, th.stop];
            holds(
                "stop_glyph",
                th.stop_glyph,
                full,
                over_white,
                "[window_tint, panel, panel_strong, stop]",
                &stop,
            );
            // The find box over the terminal: the panel's solid form, under the input's text and the match count.
            let find = th.opaque().panel.rgb;
            for (token, tint) in [("text", th.text), ("text_secondary", th.text_secondary)] {
                let ratio = contrast(tint.rgb, find);
                assert!(
                    ratio >= 4.5,
                    "{name}: {token} on the find box is {ratio:.2}:1"
                );
            }
            // The terminal stays dark in both modes, and its text is read on it.
            for backdrop in BACKDROPS {
                let bg = composite(&[th.window_tint, th.terminal], backdrop);
                for (what, fg, floor) in [("TERM_FG", TERM_FG, 7.0), ("ANSI 8", ANSI[8], 3.0)] {
                    let ratio = contrast(fg, bg);
                    assert!(
                        ratio >= floor,
                        "{name}: {what} on [window_tint, terminal] over {backdrop:06x} is {ratio:.2}:1, needs {floor}"
                    );
                }
            }
        }
    }

    /// What apps learn from OSC 11 (the daemon answers with `TERM_BG`), the input method's composing fill and inverse video are the
    /// pane's own color, in every palette and over any wallpaper (Ruling G-R4).
    #[test]
    fn term_bg_is_the_terminal_pane() {
        for (name, th) in palettes() {
            for backdrop in BACKDROPS {
                let pane = composite(&[th.window_tint, th.terminal], backdrop);
                assert_eq!(
                    hex(pane),
                    hex(TERM_BG),
                    "{name}: the terminal pane over {backdrop:06x}"
                );
            }
        }
    }

    fn alpha_sum(stack: &[Tint]) -> f64 {
        stack.iter().map(|t| f64::from(t.alpha)).sum()
    }

    #[test]
    fn stack_alpha_sum_within_limit() {
        for (name, th) in [
            ("dark clear", Theme::dark_clear()),
            ("light clear", Theme::light_clear()),
            ("dark glass", Theme::dark_glass()),
            ("light glass", Theme::light_glass()),
        ] {
            let text_only =
                text_only_stacks(&th).map(|(_, _, _, _, stack_name, stack)| (stack_name, stack));
            for (stack_name, stack) in surface_stacks(&th).into_iter().chain(text_only) {
                let sum = alpha_sum(&stack);
                assert!(sum <= 0.92 + 1e-6, "{name}: {stack_name} sums to {sum:.3}");
            }
            // A queued message dims by its fill (Ruling M-R2).
            assert!(th.bubble_queued.alpha < th.panel_strong.alpha, "{name}");
            // The stop button is glass in dark, and solid (inverted) in light, like the accent.
            let stop = [th.window_tint, th.panel, th.panel_strong, th.stop];
            let sum = alpha_sum(&stop);
            assert!(
                th.stop.alpha == 1.0 || sum <= 0.92 + 1e-6,
                "{name}: the stop button's stack sums to {sum:.3}"
            );
            // The terminal pane is the exception: it covers the backdrop, so the dim ANSI colors keep their contrast over a white wallpaper.
            let sum = alpha_sum(&[th.window_tint, th.terminal]);
            assert!(sum >= 1.0, "{name}: the terminal stack sums to {sum:.3}");
        }
    }

    /// `clear` lets through what the mockup does in a browser (spec 5): there `(1 − 0.55)(1 − 0.08) ≈ 0.41` of the backdrop
    /// reaches a dark panel and `(1 − 0.35)(1 − 0.55) ≈ 0.29` a light one. Under GPUI's blend that share is `1 − Σα`. The terminal
    /// stays solid, unlike the mockup's 9 %: over white no show-through above about 3.5 % keeps ANSI 8 at 3:1, and the pane must
    /// stay `TERM_BG` (Rulings G-R2, G-R4, G-R14). The launcher's lit row has room for the mockup's fill, which `balanced` (at the
    /// alpha cap) doesn't.
    #[test]
    fn clear_matches_mockup_show_through() {
        let show_through = |stack: &[Tint]| (1.0 - alpha_sum(stack)).max(0.0);
        for (name, th, panel) in [
            ("dark clear", Theme::dark_clear(), 0.41),
            ("light clear", Theme::light_clear(), 0.29),
        ] {
            let s = show_through(&[th.window_tint, th.panel]);
            assert!((s - panel).abs() <= 0.03, "{name}: a panel shows {s:.3}");
            let s = show_through(&[th.window_tint, th.terminal]);
            assert_eq!(s, 0.0, "{name}: the terminal shows {s:.3}");
            assert_eq!(th.sheet_row_fill(), Some(th.panel_strong), "{name}");
        }
        for th in [
            Theme::dark_glass(),
            Theme::light_glass(),
            Theme::dark_glass().opaque(),
        ] {
            assert_eq!(th.sheet_row_fill(), None);
        }
    }

    /// The input box's round controls show against the box wherever their fill is what outlines them (capture fix round 2): the
    /// fill moves the box's color by at least 6 levels over a white, a black and a light grey wallpaper (the second capture pass's,
    /// `#c1c1c1`). A white glass fill fails this in dark clear: GPUI adds coverage, so over a bright wallpaper it takes away about as
    /// much wallpaper as it adds white ([`composite`]). A fill that doesn't show (clear, or the box's own color) is outlined by the
    /// edge ring instead (`glass::input_control`).
    #[test]
    fn input_controls_stand_off_the_box() {
        for (name, th) in palettes() {
            let input_box = [th.window_tint, th.panel, th.panel_strong];
            let fills = [
                ("input_capsule", th.input_capsule),
                ("attach", th.attach),
                ("stop", th.stop),
            ];
            for (control, fill) in fills {
                if fill.alpha == 0. || fill == th.panel_strong {
                    continue;
                }
                for backdrop in [0xffffff, 0x000000, 0xc1c1c1] {
                    let on = composite(&[&input_box[..], &[fill]].concat(), backdrop);
                    let off = composite(&input_box, backdrop);
                    let moved = [16, 8, 0]
                        .map(|shift| {
                            ((on >> shift & 0xff) as i32 - (off >> shift & 0xff) as i32).abs()
                        })
                        .into_iter()
                        .max()
                        .unwrap();
                    assert!(
                        moved >= 6,
                        "{name}: {control} moves the box only {moved} levels over {backdrop:06x}"
                    );
                }
            }
        }
    }

    #[test]
    fn opaque_variants_are_solid() {
        for (name, th) in [
            ("dark", Theme::dark_glass()),
            ("light", Theme::light_glass()),
        ] {
            let o = th.opaque();
            assert!(!o.glass && o.dark == th.dark, "{name}");
            for (token, tint) in [
                ("window_tint", o.window_tint),
                ("panel", o.panel),
                ("panel_strong", o.panel_strong),
                ("sheet", o.sheet),
                ("edge", o.edge),
                ("highlight", o.highlight),
                ("terminal", o.terminal),
                ("row_pending", o.row_pending),
                ("row_pending_edge", o.row_pending_edge),
                ("scrim", o.scrim),
                ("code_inline", o.code_inline),
                ("diff_add", o.diff_add),
                ("diff_remove", o.diff_remove),
                ("subagent_card", o.subagent_card),
                ("bubble_queued", o.bubble_queued),
                ("command", o.command),
                ("kbd", o.kbd),
                ("input_capsule", o.input_capsule),
                ("attach", o.attach),
                ("stop", o.stop),
                ("stop_glyph", o.stop_glyph),
                ("text_secondary", o.text_secondary),
                ("text_tertiary", o.text_tertiary),
            ] {
                assert_eq!(tint.alpha, 1.0, "{name}: {token}");
            }
            // A shadow needs its alpha to fade out.
            assert_eq!(o.shadow, th.shadow, "{name}");
        }
    }

    #[test]
    fn chip_text_picks_readable_letter() {
        let better = |chip: u32| {
            let letter = chip_text(chip);
            assert!(letter == 0x1b1d23 || letter == 0xffffff, "{chip:06x}");
            let other = if letter == 0xffffff {
                0x1b1d23
            } else {
                0xffffff
            };
            assert!(
                contrast(letter, chip) >= contrast(other, chip),
                "{chip:06x}: {letter:06x} is not the better letter"
            );
            letter
        };
        // The built-in six.
        for chip in [0xe5c07b, 0xc678dd, 0x56b6c2, 0x98c379, 0x61afef, 0xe06c75] {
            let letter = better(chip);
            assert!(
                contrast(letter, chip) >= 4.5,
                "{chip:06x}: {:.2}:1",
                contrast(letter, chip)
            );
        }
        // Colors a user may pick.
        assert_eq!(better(0xffff00), 0x1b1d23);
        assert_eq!(better(0x000080), 0xffffff);
    }

    /// Every mode × window appearance × level × Reduce transparency. Reduce transparency makes any level `solid`, and `solid` is the
    /// balanced palette made opaque. Only `clear` draws the secondary and tertiary text one weight heavier.
    #[test]
    fn resolve_table() {
        for mode in [Mode::System, Mode::Dark, Mode::Light] {
            for system_dark in [true, false] {
                let dark = mode == Mode::Dark || (mode == Mode::System && system_dark);
                let (clear, balanced) = if dark {
                    (Theme::dark_clear(), Theme::dark_glass())
                } else {
                    (Theme::light_clear(), Theme::light_glass())
                };
                for (glass, reduce, want, blurred, weight) in [
                    (Glass::Clear, false, &clear, true, FontWeight::MEDIUM),
                    (Glass::Balanced, false, &balanced, true, FontWeight::NORMAL),
                    (
                        Glass::Solid,
                        false,
                        &balanced.opaque(),
                        false,
                        FontWeight::NORMAL,
                    ),
                    (
                        Glass::Clear,
                        true,
                        &balanced.opaque(),
                        false,
                        FontWeight::NORMAL,
                    ),
                    (
                        Glass::Balanced,
                        true,
                        &balanced.opaque(),
                        false,
                        FontWeight::NORMAL,
                    ),
                    (
                        Glass::Solid,
                        true,
                        &balanced.opaque(),
                        false,
                        FontWeight::NORMAL,
                    ),
                ] {
                    let case =
                        format!("{mode:?} system_dark={system_dark} {glass:?} reduce={reduce}");
                    let th = resolve(mode, system_dark, glass, reduce);
                    assert_eq!(&th, want, "{case}");
                    assert_eq!(th.dark, dark, "{case}");
                    assert_eq!(th.glass, blurred, "{case}");
                    assert_eq!(th.secondary_weight, weight, "{case}");
                    let background = if blurred {
                        WindowBackgroundAppearance::Blurred
                    } else {
                        WindowBackgroundAppearance::Opaque
                    };
                    assert_eq!(th.window_background(), background, "{case}");
                }
            }
        }
        assert_ne!(Theme::dark_clear(), Theme::dark_glass());
        assert_ne!(Theme::light_clear(), Theme::light_glass());
    }
}
