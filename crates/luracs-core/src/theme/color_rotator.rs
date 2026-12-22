//! Rotating color palettes and HSV hue shifting for spectrum and plot series.
//!
//! Provides built-in [`ColorScheme`] palettes (`Matplotlib`, `LibreOffice`, and
//! Catppuccin Latte) alongside [`ColorRotator`] and [`shift_hue`].

use luracs_domain::{Color, Stroke};
use serde::{Deserialize, Serialize};

/// Catppuccin Latte accent palette.
const CATPPUCCIN: [Color; 7] = [
    Color::from_rgb(0x1e, 0x66, 0xf5), // #1e66f5 blue
    Color::from_rgb(0xfe, 0x64, 0x0b), // #fe640b peach
    Color::from_rgb(0x40, 0xa0, 0x2b), // #40a02b green
    Color::from_rgb(0xe6, 0x45, 0x53), // #e64553 red
    Color::from_rgb(0x88, 0x39, 0xef), // #8839ef mauve
    Color::from_rgb(0x17, 0x92, 0x99), // #179299 teal
    Color::from_rgb(0xea, 0x76, 0xcb), // #ea76cb pink
];

/// `LibreOffice` chart preset.
const LIBREOFFICE: [Color; 6] = [
    Color::from_rgb(0x00, 0x45, 0x86), // #004586
    Color::from_rgb(0xff, 0x42, 0x0e), // #ff420e
    Color::from_rgb(0xff, 0xd3, 0x20), // #ffd320
    Color::from_rgb(0x57, 0x9d, 0x1c), // #579d1c
    Color::from_rgb(0x7e, 0x00, 0x21), // #7e0021
    Color::from_rgb(0x83, 0xca, 0xff), // #83caff
];

/// Matplotlib tab10-style — first six.
const MPL: [Color; 6] = [
    Color::from_rgb(0x1f, 0x77, 0xb4), // #1f77b4
    Color::from_rgb(0xff, 0x7f, 0x0e), // #ff7f0e
    Color::from_rgb(0x2c, 0xa0, 0x2c), // #2ca02c
    Color::from_rgb(0xd6, 0x27, 0x28), // #d62728
    Color::from_rgb(0x94, 0x67, 0xbd), // #9467bd
    Color::from_rgb(0x8c, 0x56, 0x4b), // #8c564b
];

/// Round-robin palette iterator producing [`Color`]s and [`Stroke`]s for plot series.
///
/// # Examples
///
/// ```
/// use luracs_core::theme::{ColorRotator, ColorScheme};
///
/// let mut rot = ColorRotator::new(ColorScheme::Mpl).with_width(2.5);
/// let first = rot.next_color();
/// let stroke = rot.next_stroke(None);
/// assert_ne!(first, stroke.color);
/// assert!((stroke.width - 2.5).abs() < f32::EPSILON);
/// rot.reset();
/// assert_eq!(rot.next_color(), first);
/// ```
#[derive(Debug, Clone, Copy)]
pub struct ColorRotator {
    index: usize,
    palette: &'static [Color],
    width: f32,
}

/// Built-in categorical color palettes for [`ColorRotator`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ColorScheme {
    /// Seven-color Catppuccin Latte accent palette (`"catppuccin"`).
    Catppuccin,
    /// Six-color `LibreOffice` chart palette (`"lo"`).
    LibreOffice,
    /// First six accents from Matplotlib's `tab10` palette (`"mpl"`).
    Mpl,
}

impl ColorRotator {
    /// Constructs a rotator from a custom static `palette` and default stroke `width`.
    #[must_use]
    pub const fn from_palette(palette: &'static [Color], width: f32) -> Self {
        Self {
            index: 0,
            palette,
            width,
        }
    }

    /// Advances and returns the next color paired with a `+15°` hue-shifted companion.
    pub fn get_color_pair(&mut self) -> (Color, Color) {
        self.get_color_pair_with(15.0)
    }

    /// Advances and returns the next color paired with a companion shifted by `hue_shift_degrees`.
    pub fn get_color_pair_with(&mut self, hue_shift_degrees: f32) -> (Color, Color) {
        let first = self.next_color();
        let second = shift_hue(first, hue_shift_degrees);
        (first, second)
    }

    /// Returns the number of colors dispensed since construction or the last [`Self::reset`].
    #[must_use]
    pub const fn index(&self) -> usize {
        self.index
    }

    /// Constructs a rotator from a built-in [`ColorScheme`] with a default stroke width of `2.0`.
    #[must_use]
    pub const fn new(scheme: ColorScheme) -> Self {
        Self {
            index: 0,
            palette: scheme.palette(),
            width: 2.0,
        }
    }

    /// Advances the rotator and returns the next [`Color`] in round-robin order.
    ///
    /// Returns [`Color::TRANSPARENT`] if constructed via [`Self::from_palette`] with an empty slice.
    pub fn next_color(&mut self) -> Color {
        let Some(idx) = self.index.checked_rem(self.palette.len()) else {
            return Color::TRANSPARENT;
        };
        let Some(&color) = self.palette.get(idx) else {
            return Color::TRANSPARENT;
        };
        self.index = self.index.wrapping_add(1);
        color
    }

    /// Advances the rotator and returns a [`Stroke`] using `width` or the configured default width.
    pub fn next_stroke(&mut self, width: Option<f32>) -> Stroke {
        Stroke::new(width.unwrap_or(self.width), self.next_color())
    }

    /// Returns the number of distinct colors in the underlying palette.
    #[must_use]
    pub const fn palette_len(&self) -> usize {
        self.palette.len()
    }

    /// Resets the rotation cursor back to the first color in the palette.
    pub const fn reset(&mut self) {
        self.index = 0;
    }

    /// Returns a copy of this rotator configured with a new default stroke `width`.
    #[must_use]
    pub const fn with_width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }
}

impl ColorScheme {
    /// All built-in color schemes in canonical order.
    pub const ALL: &'static [Self] = &[Self::Mpl, Self::LibreOffice, Self::Catppuccin];

    /// Returns the short canonical identifier (`"mpl"`, `"lo"`, or `"catppuccin"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mpl => "mpl",
            Self::LibreOffice => "lo",
            Self::Catppuccin => "catppuccin",
        }
    }

    /// Returns the static color slice for this scheme.
    #[must_use]
    pub const fn palette(self) -> &'static [Color] {
        match self {
            Self::Mpl => &MPL,
            Self::LibreOffice => &LIBREOFFICE,
            Self::Catppuccin => &CATPPUCCIN,
        }
    }
}

/// Defaults to [`Self::Mpl`].
impl Default for ColorScheme {
    fn default() -> Self {
        Self::Mpl
    }
}

impl std::fmt::Display for ColorScheme {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for ColorScheme {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "mpl" | "matplotlib" => Ok(Self::Mpl),
            "lo" | "libreoffice" => Ok(Self::LibreOffice),
            "catppuccin" | "catppuccin-latte" | "catppuccin_latte" => Ok(Self::Catppuccin),
            other => Err(format!("invalid color scheme: {other:?}")),
        }
    }
}

fn f32_to_u8_clamped(val: f32) -> u8 {
    let clamped = val.round().clamp(0.0, 255.0);
    let mut out = 0_u8;
    for bit in (0_u8..8_u8).rev() {
        let candidate = out | (1_u8 << bit);
        if f32::from(candidate) <= clamped {
            out = candidate;
        }
    }
    out
}

/// Shifts the HSV hue of `color` by `degrees`, preserving saturation, value, and alpha.
///
/// Achromatic colors (zero saturation) are returned unchanged.
#[must_use]
#[expect(
    clippy::min_ident_chars,
    reason = "HSV color math uses standard single-letter channel and sector variables (r, g, b, h, i, f, p, q, t)"
)]
pub fn shift_hue(color: Color, degrees: f32) -> Color {
    let r = f32::from(color.red) / 255.0;
    let g = f32::from(color.green) / 255.0;
    let b = f32::from(color.blue) / 255.0;

    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    if delta <= f32::EPSILON {
        return color;
    }

    let hue = if (max - r).abs() <= f32::EPSILON {
        ((g - b) / delta).rem_euclid(6.0)
    } else if (max - g).abs() <= f32::EPSILON {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    } / 6.0;
    let sat = delta / max;
    let val = max;

    let h = (hue + degrees / 360.0).rem_euclid(1.0) * 6.0;
    let i = h.floor();
    let f = h - i;
    let p = val * (1.0 - sat);
    let q = val * sat.mul_add(-f, 1.0);
    let t = val * sat.mul_add(-(1.0 - f), 1.0);
    let (nr, ng, nb) = if i < 1.0 {
        (val, t, p)
    } else if i < 2.0 {
        (q, val, p)
    } else if i < 3.0 {
        (p, val, t)
    } else if i < 4.0 {
        (p, q, val)
    } else if i < 5.0 {
        (t, p, val)
    } else {
        (val, p, q)
    };
    Color::from_rgba_unmultiplied(
        f32_to_u8_clamped(nr * 255.0),
        f32_to_u8_clamped(ng * 255.0),
        f32_to_u8_clamped(nb * 255.0),
        color.alpha,
    )
}

#[cfg(test)]
mod tests {
    mod prop_tests {
        use super::super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_color_rotator_cycles_deterministically(steps in 1_usize..64_usize) {
                let mut r1 = ColorRotator::new(ColorScheme::Catppuccin);
                let mut r2 = ColorRotator::new(ColorScheme::Catppuccin);
                for idx in 0..steps {
                    prop_assert_eq!(r1.next_color(), r2.next_color());
                    prop_assert_eq!(r1.index(), idx.saturating_add(1));
                }
                r1.reset();
                prop_assert_eq!(r1.index(), 0);
            }
        }
    }

    use super::*;

    const CUSTOM_PALETTE: [Color; 2] = [Color::RED, Color::BLUE];

    #[test]
    fn color_scheme_parsing_and_hue_shift() {
        assert_eq!(ColorScheme::default(), ColorScheme::Mpl);
        for scheme in ColorScheme::ALL {
            assert_eq!(scheme.to_string(), scheme.as_str());
            assert_eq!(scheme.as_str().parse::<ColorScheme>().unwrap(), *scheme);
            assert_ne!(scheme.palette(), &[]);
        }
        assert_eq!(
            "matplotlib".parse::<ColorScheme>().unwrap(),
            ColorScheme::Mpl
        );
        assert_eq!(
            "libreoffice".parse::<ColorScheme>().unwrap(),
            ColorScheme::LibreOffice
        );
        assert_eq!(
            "catppuccin-latte".parse::<ColorScheme>().unwrap(),
            ColorScheme::Catppuccin
        );
        let _err = "unknown".parse::<ColorScheme>().unwrap_err();

        // Hue shift (positive, negative, achromatic)
        let red = Color::from_rgb(255, 0, 0);
        assert_ne!(shift_hue(red, 120.0), red);
        assert_ne!(shift_hue(red, -60.0), red);
        let gray = Color::from_rgb(128, 128, 128);
        assert_eq!(shift_hue(gray, 90.0), gray);
    }

    #[test]
    fn color_rotator_lifecycle() {
        let mut custom = ColorRotator::from_palette(&CUSTOM_PALETTE, 1.5);
        assert_eq!(custom.palette_len(), 2);
        assert_eq!(custom.index(), 0);
        assert_eq!(custom.next_color(), Color::RED);
        assert_eq!(custom.next_color(), Color::BLUE);
        assert_eq!(custom.next_color(), Color::RED); // wraps around
        assert_eq!(custom.index(), 3);
        custom.reset();
        assert_eq!(custom.index(), 0);

        let mut rot = ColorRotator::new(ColorScheme::Catppuccin).with_width(3.0);
        let s1 = rot.next_stroke(None);
        assert!((s1.width - 3.0).abs() < 1e-6);
        let s2 = rot.next_stroke(Some(5.0));
        assert!((s2.width - 5.0).abs() < 1e-6);

        let (c1, c2) = rot.get_color_pair();
        assert_ne!(c1, c2);
    }
}
