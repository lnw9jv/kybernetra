//! The app's colours, given to the kit too so that its inputs, editor and
//! difference match.

use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeConfig, ThemeMode, ThemeRegistry};
use gpui_kit::{App, Hsla, SharedString, px, rgb};
use kybernetra::health::Level;

/// `0xRRGGBB`.
pub struct Palette {
    pub card: u32,
    /// Menus, the picker and buttons.
    pub raised: u32,
    pub line: u32,
    pub hover: u32,
    pub selected: u32,
    pub text: u32,
    pub dim: u32,
    pub accent: u32,
    pub on_accent: u32,
    pub good: u32,
    pub warning: u32,
    pub warning_background: u32,
    pub bad: u32,
    pub bad_background: u32,
    /// The tint of the glass, at [`GLASS_ALPHA`].
    pub glass: u32,
    /// What stands in for glass where there is none.
    pub glass_opaque: u32,
    /// Secondary text on glass, where [`Self::dim`] would be too weak over
    /// some wallpapers. Accent and state colours are too weak for text there.
    pub glass_dim: u32,
    /// How much white marks what is chosen on glass.
    pub fill: f32,
}

pub const GLASS_ALPHA: f32 = 0.76;

pub const LIGHT: Palette = Palette {
    card: 0xffffff,
    raised: 0xffffff,
    line: 0xe2e5ea,
    hover: 0xeff1f4,
    selected: 0xe4edfd,
    text: 0x1b1f27,
    dim: 0x525a68,
    accent: 0x245fd6,
    on_accent: 0xffffff,
    good: 0x23824c,
    warning: 0x955f00,
    warning_background: 0xfdf3dd,
    bad: 0xc2303a,
    bad_background: 0xfdeaeb,
    glass: 0xf6f7f9,
    glass_opaque: 0xf5f6f8,
    glass_dim: 0x3a424f,
    fill: 0.56,
};

pub const DARK: Palette = Palette {
    card: 0x15181e,
    raised: 0x20252d,
    line: 0x2b313b,
    hover: 0x20252d,
    selected: 0x20314f,
    text: 0xe3e6eb,
    dim: 0xa9b1be,
    accent: 0x7eabff,
    on_accent: 0x0e1726,
    good: 0x62c78a,
    warning: 0xe3b04f,
    warning_background: 0x332a17,
    bad: 0xf58088,
    bad_background: 0x3a2125,
    glass: 0x14181f,
    glass_opaque: 0x1a1e25,
    glass_dim: 0xc3cad5,
    fill: 0.12,
};

/// The palette of the mode in use.
pub fn palette(cx: &App) -> &'static Palette {
    if cx.theme().is_dark() { &DARK } else { &LIGHT }
}

/// Behind what is chosen. The kit would thin its own `list_active` out.
pub fn selected(cx: &App) -> Hsla {
    rgb(palette(cx).selected).into()
}

impl Palette {
    pub fn level(&self, level: Level) -> Hsla {
        rgb(match level {
            Level::Neutral => self.dim,
            Level::Good => self.good,
            Level::Warning => self.warning,
            Level::Bad => self.bad,
        })
        .into()
    }
}

/// Call after `gpui_kit::init`.
pub fn init(cx: &mut App) {
    let registry = ThemeRegistry::global(cx);
    let light = config(registry.default_light_theme(), &LIGHT, "Kybernetra Light");
    let dark = config(registry.default_dark_theme(), &DARK, "Kybernetra Dark");
    let mode = cx.theme().mode;
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
        theme.radius = px(6.);
    });
    Theme::change(mode, None, cx);
}

/// The kit's own theme with the app's colours; what is not named here, such as
/// the colours of YAML, stays as it was.
fn config(base: &ThemeConfig, palette: &Palette, name: &'static str) -> Rc<ThemeConfig> {
    let hex = |color: u32| Some(SharedString::from(format!("#{color:06x}")));
    let mut config = base.clone();
    config.name = name.into();
    config.is_default = false;
    config.mono_font_size = Some(12.);
    let colors = &mut config.colors;
    for (slots, color) in [
        (
            vec![&mut colors.background, &mut colors.list, &mut colors.table],
            palette.card,
        ),
        (vec![&mut colors.popover], palette.raised),
        (
            vec![
                &mut colors.border,
                &mut colors.input,
                &mut colors.table_row_border,
            ],
            palette.line,
        ),
        (
            vec![&mut colors.muted, &mut colors.list_hover],
            palette.hover,
        ),
        (
            vec![
                &mut colors.foreground,
                &mut colors.popover_foreground,
                &mut colors.caret,
            ],
            palette.text,
        ),
        (vec![&mut colors.muted_foreground], palette.dim),
        (
            vec![
                &mut colors.primary,
                &mut colors.ring,
                &mut colors.link,
                &mut colors.list_active_border,
            ],
            palette.accent,
        ),
        (vec![&mut colors.primary_foreground], palette.on_accent),
        (vec![&mut colors.success], palette.good),
        (vec![&mut colors.warning], palette.warning),
        (vec![&mut colors.danger], palette.bad),
    ] {
        for slot in slots {
            *slot = hex(color);
        }
    }
    if let Some(highlight) = &mut config.highlight {
        highlight.editor_background = Some(rgb(palette.card).into());
        highlight.editor_foreground = Some(rgb(palette.text).into());
    }
    debug_assert_eq!(
        config.mode,
        if name.ends_with("Dark") {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        }
    );
    Rc::new(config)
}
