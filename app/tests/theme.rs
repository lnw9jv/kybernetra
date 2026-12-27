//! The colours can be read, whatever is behind the window.

use kybernetra_app::theme::{DARK, GLASS_ALPHA, LIGHT, Palette};

const BLACK: u32 = 0;
const WHITE: u32 = 0xffffff;

fn channels(color: u32) -> [f64; 3] {
    [16, 8, 0].map(|shift| f64::from((color >> shift) & 0xff) / 255.)
}

/// `tint` over `behind`, as the glass is.
fn over(tint: u32, behind: u32) -> [f64; 3] {
    let (tint, behind, alpha) = (channels(tint), channels(behind), f64::from(GLASS_ALPHA));
    std::array::from_fn(|ix| tint[ix] * alpha + behind[ix] * (1. - alpha))
}

/// WCAG 2.
fn contrast(a: [f64; 3], b: [f64; 3]) -> f64 {
    let light = |color: [f64; 3]| {
        let [r, g, b] = color.map(|c| {
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[track_caller]
fn reads(name: &str, text: u32, on: [f64; 3]) {
    let contrast = contrast(channels(text), on);
    assert!(contrast >= 4.5, "{name}: {contrast:.2}");
}

fn both(check: impl Fn(&Palette)) {
    check(&LIGHT);
    check(&DARK);
}

#[test]
fn text_reads_on_every_opaque_surface() {
    both(|p| {
        for (name, surface) in [
            ("card", p.card),
            ("raised", p.raised),
            ("hover", p.hover),
            ("selected", p.selected),
            ("glass_opaque", p.glass_opaque),
            ("warning_background", p.warning_background),
            ("bad_background", p.bad_background),
        ] {
            reads(name, p.text, channels(surface));
        }
        for surface in [p.card, p.raised, p.hover, p.selected] {
            reads("dim", p.dim, channels(surface));
        }
        for surface in [p.card, p.selected] {
            reads("warning", p.warning, channels(surface));
            reads("bad", p.bad, channels(surface));
        }
        reads("on_accent", p.on_accent, channels(p.accent));
    });
}

#[test]
fn text_reads_on_glass_over_any_wallpaper() {
    both(|p| {
        for wallpaper in [BLACK, WHITE] {
            let glass = over(p.glass, wallpaper);
            reads("text", p.text, glass);
            reads("glass_dim", p.glass_dim, glass);
            // What is chosen, or under the pointer, has some white over it.
            let fill = f64::from(p.fill);
            for fill in [fill, fill / 2.] {
                reads(
                    "text on fill",
                    p.text,
                    glass.map(|c| fill + c * (1. - fill)),
                );
            }
        }
    });
}
