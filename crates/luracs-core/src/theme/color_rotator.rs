#![allow(dead_code, reason = "palette API used by tests and staged widgets")]

//! Rotating color palettes for spectra, plots, and repeated series.
//!
//! Provides built-in [`ColorScheme`] presets (Matplotlib, `LibreOffice`, and
//! Catppuccin Latte), round-robin [`ColorRotator`] allocation, and HSV hue
//! shifting via [`shift_hue`] for foreground/background color pairs.

use luracs_domain::{Color, Stroke};
use serde::{Deserialize, Serialize};

/// Shifts the HSV hue of `color` by `degrees` while preserving saturation, value, and alpha.
///
/// Achromatic colors (saturation near zero) are returned unchanged.
pub fn shift_hue(color: Color, degrees: f32) -> Color {
    let r = f32::from(color.r) / 255.0;
    let g = f32::from(color.g) / 255.0;
    let b = f32::from(color.b) / 255.0;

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
    let (nr, ng, nb) = match (i as i32) % 6 {
        0 => (val, t, p),
        1 => (q, val, p),
        2 => (p, val, t),
        3 => (p, q, val),
        4 => (t, p, val),
        _ => (val, p, q),
    };
    let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::from_rgba_unmultiplied(to_u8(nr), to_u8(ng), to_u8(nb), color.a)
}

/// Named built-in color palette preset for [`ColorRotator`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ColorScheme {
    /// Matplotlib `tab10` first six colors (`"mpl"`).
    Mpl,
    /// `LibreOffice` chart six-color preset (`"lo"`).
    LibreOffice,
    /// Catppuccin Latte seven-color accent palette (`"catppuccin"`).
    Catppuccin,
}

impl ColorScheme {
    /// Returns the canonical short identifier (`"mpl"`, `"lo"`, or `"catppuccin"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mpl => "mpl",
            Self::LibreOffice => "lo",
            Self::Catppuccin => "catppuccin",
        }
    }

    /// Returns the static color slice for this scheme.
    pub const fn palette(self) -> &'static [Color] {
        match self {
            Self::Mpl => &MPL,
            Self::LibreOffice => &LIBREOFFICE,
            Self::Catppuccin => &CATPPUCCIN,
        }
    }

    /// All built-in color schemes in display order.
    pub const ALL: &'static [Self] = &[Self::Mpl, Self::LibreOffice, Self::Catppuccin];
}

/// Defaults to [`ColorScheme::Mpl`].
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

// ---------------------------------------------------------------------------
// Palettes (identical hex values to the Python)
// ---------------------------------------------------------------------------

/// Matplotlib tab10-style — first six.
const MPL: [Color; 6] = [
    Color::from_rgb(0x1f, 0x77, 0xb4), // #1f77b4
    Color::from_rgb(0xff, 0x7f, 0x0e), // #ff7f0e
    Color::from_rgb(0x2c, 0xa0, 0x2c), // #2ca02c
    Color::from_rgb(0xd6, 0x27, 0x28), // #d62728
    Color::from_rgb(0x94, 0x67, 0xbd), // #9467bd
    Color::from_rgb(0x8c, 0x56, 0x4b), // #8c564b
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

/// Round-robin color and [`Stroke`] allocator over a static palette.
///
/// # Examples
///
/// ```
/// use luracs_core::theme::{ColorRotator, ColorScheme};
///
/// let mut rotator = ColorRotator::new(ColorScheme::Mpl).with_width(2.5);
/// let first = rotator.next_color();
/// let stroke = rotator.next_stroke(None);
/// assert_eq!(stroke.width, 2.5);
/// assert_ne!(first, stroke.color);
///
/// rotator.reset();
/// assert_eq!(rotator.next_color(), first);
/// ```
pub struct ColorRotator {
    palette: &'static [Color],
    width: f32,
    index: usize,
}

impl ColorRotator {
    /// Creates a rotator from a built-in [`ColorScheme`] with a default stroke width of `2.0`.
    pub const fn new(scheme: ColorScheme) -> Self {
        Self {
            palette: scheme.palette(),
            width: 2.0,
            index: 0,
        }
    }

    /// Creates a rotator from a custom non-empty static palette and default stroke `width`.
    pub const fn from_palette(palette: &'static [Color], width: f32) -> Self {
        Self {
            palette,
            width,
            index: 0,
        }
    }

    /// Sets the default stroke width (in logical pixels) used by [`Self::next_stroke`].
    pub const fn with_width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    /// Advances the rotator and returns the next [`Color`], wrapping around at the end of the palette.
    ///
    /// # Panics
    ///
    /// Panics if the rotator was constructed via [`Self::from_palette`] with an empty slice.
    pub const fn next_color(&mut self) -> Color {
        let c = self.palette[self.index % self.palette.len()];
        self.index += 1;
        c
    }

    /// Advances the rotator and returns a [`Stroke`] with the next color and optional width override.
    pub fn next_stroke(&mut self, width: Option<f32>) -> Stroke {
        Stroke::new(width.unwrap_or(self.width), self.next_color())
    }

    /// Advances the rotator and returns the next color paired with a 15°-hue-shifted companion.
    pub fn get_color_pair(&mut self) -> (Color, Color) {
        self.get_color_pair_with(15.0)
    }

    /// Advances the rotator and returns the next color paired with a companion shifted by `hue_shift_degrees`.
    pub fn get_color_pair_with(&mut self, hue_shift_degrees: f32) -> (Color, Color) {
        let first = self.next_color();
        let second = shift_hue(first, hue_shift_degrees);
        (first, second)
    }

    /// Resets the rotation cursor back to index `0`.
    pub const fn reset(&mut self) {
        self.index = 0;
    }

    /// Returns the total number of colors dispensed since construction or the last [`Self::reset`].
    pub const fn index(&self) -> usize {
        self.index
    }

    /// Returns the number of colors in the underlying palette.
    pub const fn palette_len(&self) -> usize {
        self.palette.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_color_scheme_and_rotator() {
        assert_eq!(ColorScheme::default(), ColorScheme::Mpl);
        for scheme in ColorScheme::ALL {
            assert_eq!(scheme.to_string(), scheme.as_str());
            assert_eq!(scheme.as_str().parse::<ColorScheme>().unwrap(), *scheme);
            assert!(!scheme.palette().is_empty());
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
        assert!("unknown".parse::<ColorScheme>().is_err());

        // Hue shift (positive, negative, achromatic)
        let red = Color::from_rgb(255, 0, 0);
        assert_ne!(shift_hue(red, 120.0), red);
        assert_ne!(shift_hue(red, -60.0), red);
        let gray = Color::from_rgb(128, 128, 128);
        assert_eq!(shift_hue(gray, 90.0), gray);

        // ColorRotator lifecycle
        static CUSTOM: [Color; 2] = [Color::RED, Color::BLUE];
        let mut custom = ColorRotator::from_palette(&CUSTOM, 1.5);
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

    mod prop_tests {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_color_rotator_cycles_deterministically(steps in 1_usize..64_usize) {
                let mut r1 = ColorRotator::new(ColorScheme::Catppuccin);
                let mut r2 = ColorRotator::new(ColorScheme::Catppuccin);
                for i in 0..steps {
                    prop_assert_eq!(r1.next_color(), r2.next_color());
                    prop_assert_eq!(r1.index(), i + 1);
                }
                r1.reset();
                prop_assert_eq!(r1.index(), 0);
            }
        }
    }
}
