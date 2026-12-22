//! A terminal's colours: the sixteen programs name, from the theme's own
//! tokens, the rest of the 256 as xterm has them, and text kept legible on
//! what is behind it.

use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use gpui::{Hsla, Rgba};

use super::OneiricColors;

/// How much of a dim colour is left.
const DIM: f32 = 0.7;

/// The colours of one terminal, as it is drawn now.
#[derive(Debug, Clone)]
pub(crate) struct Palette {
    named: [Hsla; 16],
    pub foreground: Hsla,
    pub background: Hsla,
    pub cursor: Hsla,
}

impl Palette {
    /// The theme's: what it calls failed is red, and so on.
    pub(crate) fn of(colors: &OneiricColors) -> Self {
        let hues = [
            colors.error,
            colors.success,
            colors.modified,
            colors.accent,
            colors.merged,
            colors.info,
        ];
        let mut named = [colors.element_track; 16];
        named[1..7].copy_from_slice(&hues);
        named[7] = colors.text_secondary;
        named[8] = colors.text_gutter;
        named[9..15].copy_from_slice(&hues);
        named[15] = colors.text;
        Self {
            named,
            foreground: colors.text_secondary,
            background: colors.background,
            cursor: colors.text,
        }
    }

    /// `color`, with what the program changed (`changed`, by number) in
    /// place of the palette's.
    pub(crate) fn color(&self, color: Color, changed: impl Fn(usize) -> Option<Rgb>) -> Hsla {
        match color {
            Color::Spec(rgb) => hsla(rgb),
            Color::Indexed(index) => self.numbered(usize::from(index), changed),
            Color::Named(name) => self.numbered(name as usize, changed),
        }
    }

    /// The colour a program knows by `number`: 0 to 255, then
    /// [`NamedColor`]'s own.
    pub(crate) fn numbered(&self, number: usize, changed: impl Fn(usize) -> Option<Rgb>) -> Hsla {
        if let Some(rgb) = changed(number) {
            return hsla(rgb);
        }
        let grey = |value: usize| {
            let value = u8::try_from(value).unwrap_or(u8::MAX);
            (value, value, value)
        };
        let (r, g, b) = match number {
            0..16 => return self.named[number],
            16..232 => {
                let level = |step: usize| match (number - 16) / step % 6 {
                    0 => 0,
                    level => u8::try_from(55 + 40 * level).unwrap_or(u8::MAX),
                };
                (level(36), level(6), level(1))
            }
            232..256 => grey(8 + 10 * (number - 232)),
            _ => return self.special(number),
        };
        hsla(Rgb { r, g, b })
    }

    fn special(&self, number: usize) -> Hsla {
        let is = |name: NamedColor| number == name as usize;
        let dim = NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize;
        if is(NamedColor::Background) {
            self.background
        } else if is(NamedColor::Cursor) {
            self.cursor
        } else if dim.contains(&number) {
            self.named[number - dim.start()].opacity(DIM)
        } else if is(NamedColor::BrightForeground) {
            self.named[15]
        } else if is(NamedColor::DimForeground) {
            self.foreground.opacity(DIM)
        } else {
            self.foreground
        }
    }
}

/// `color` as dim text is drawn.
pub(crate) fn dim(color: Hsla) -> Hsla {
    color.opacity(DIM)
}

fn hsla(rgb: Rgb) -> Hsla {
    let part = |part: u8| f32::from(part) / 255.;
    Rgba {
        r: part(rgb.r),
        g: part(rgb.g),
        b: part(rgb.b),
        a: 1.,
    }
    .into()
}

/// `color` as programs are told it.
pub(crate) fn told(color: Hsla) -> Rgb {
    let color = Rgba::from(color);
    // Between 0 and 255, by the clamp.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let part = |part: f32| (part.clamp(0., 1.) * 255.).round() as u8;
    Rgb {
        r: part(color.r),
        g: part(color.g),
        b: part(color.b),
    }
}

/// `text`, made lighter or darker until its contrast with `behind` is at
/// least `minimum` (APCA, 0 to 106), as far as that can be. Its hue stays.
pub(crate) fn legible(text: Hsla, behind: Hsla, minimum: f32) -> Hsla {
    if minimum <= 0. || contrast(text, behind) >= minimum {
        return text;
    }
    // Towards whichever of white and black there is more room to.
    let at = |lightness: f32| Hsla {
        l: lightness,
        ..text
    };
    let limit = if contrast(at(1.), behind) >= contrast(at(0.), behind) {
        1.
    } else {
        0.
    };
    // Halve the way there until the least that will do is found.
    let (mut short, mut enough) = (text.l, limit);
    for _ in 0..8 {
        let middle = f32::midpoint(short, enough);
        if contrast(at(middle), behind) >= minimum {
            enough = middle;
        } else {
            short = middle;
        }
    }
    at(enough)
}

/// The APCA contrast (0.98G-4g) of `text` on `behind`, without its sign.
fn contrast(text: Hsla, behind: Hsla) -> f32 {
    let soft = |luminance: f32| {
        if luminance < 0.022 {
            luminance + (0.022 - luminance).powf(1.414)
        } else {
            luminance
        }
    };
    let (text, behind) = (soft(luminance(text)), soft(luminance(behind)));
    if (behind - text).abs() < 0.0005 {
        return 0.;
    }
    let raw = if behind > text {
        (behind.powf(0.56) - text.powf(0.57)) * 1.14
    } else {
        (text.powf(0.62) - behind.powf(0.65)) * 1.14
    };
    if raw < 0.1 { 0. } else { (raw - 0.027) * 100. }
}

fn luminance(color: Hsla) -> f32 {
    let color = Rgba::from(color);
    color.r.powf(2.4) * 0.212_672_9
        + color.g.powf(2.4) * 0.715_152_2
        + color.b.powf(2.4) * 0.072_175
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grey(value: u8) -> Hsla {
        hsla(Rgb {
            r: value,
            g: value,
            b: value,
        })
    }

    /// The figures APCA's own page gives for these.
    #[test]
    fn contrast_is_apcas() {
        for (text, behind, expected) in [
            (0x88, 0xff, 63.06),
            (0xff, 0x88, 68.54),
            (0x00, 0xaa, 58.15),
            (0xaa, 0x00, 56.24),
        ] {
            let found = contrast(grey(text), grey(behind));
            assert!((found - expected).abs() < 0.1, "{found} is not {expected}");
        }
    }

    #[test]
    fn text_is_changed_only_as_far_as_needed() {
        let (dark, light) = (grey(0x20), grey(0xf0));
        assert_eq!(legible(light, dark, 45.), light);
        assert_eq!(legible(grey(0x30), dark, 0.), grey(0x30));
        for (text, behind) in [(grey(0x30), dark), (grey(0xe0), light)] {
            let found = contrast(legible(text, behind, 45.), behind);
            assert!((45. ..50.).contains(&found), "{found}");
        }
        // Asked for more than there is, it goes as far as it can.
        assert!(legible(dark, dark, 106.).l >= 0.99);
    }

    #[test]
    fn numbers_are_xterms_colours() {
        let palette = Palette {
            named: [grey(1); 16],
            foreground: grey(2),
            background: grey(3),
            cursor: grey(4),
        };
        let seen = |number: usize| {
            let Rgb { r, g, b } = told(palette.numbered(number, |_| None));
            (r, g, b)
        };
        assert_eq!(seen(16), (0, 0, 0));
        assert_eq!(seen(208), (255, 135, 0));
        assert_eq!(seen(232), (8, 8, 8));
        assert_eq!(seen(NamedColor::Background as usize), (3, 3, 3));
        assert_eq!(seen(NamedColor::Foreground as usize), (2, 2, 2));
        let changed = |number| (number == 1).then_some(Rgb { r: 9, g: 9, b: 9 });
        let changed = told(palette.color(Color::Indexed(1), changed));
        assert_eq!((changed.r, changed.g, changed.b), (9, 9, 9));
    }
}
