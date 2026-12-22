//! Toolkit-agnostic RGBA8 color and stroke primitives for plot styling.

use serde::{Deserialize, Serialize};

/// Plain RGBA8 color independent of any UI toolkit.
///
/// Channels are stored as unmultiplied 8-bit sRGB components (`0..=255`).
#[expect(
    clippy::min_ident_chars,
    reason = "Standard RGBA channel names (a, b, g, r) are part of the public Color API"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Color {
    /// Alpha (opacity) channel (`0` = transparent, `255` = opaque).
    pub a: u8,
    /// Blue channel (`0..=255`).
    pub b: u8,
    /// Green channel (`0..=255`).
    pub g: u8,
    /// Red channel (`0..=255`).
    pub r: u8,
}

/// Stroke specification (width and color) independent of any UI toolkit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stroke {
    /// Stroke color.
    pub color: Color,
    /// Line thickness in logical pixels.
    pub width: f32,
}

impl Color {
    /// Opaque black (`#000000FF`).
    pub const BLACK: Self = Self::from_rgb(0, 0, 0);
    /// Opaque blue (`#0000FFFF`).
    pub const BLUE: Self = Self::from_rgb(0, 0, 255);
    /// Opaque green (`#00FF00FF`).
    pub const GREEN: Self = Self::from_rgb(0, 255, 0);
    /// Opaque red (`#FF0000FF`).
    pub const RED: Self = Self::from_rgb(255, 0, 0);

    /// Fully transparent black (`#00000000`).
    pub const TRANSPARENT: Self = Self::from_rgba_unmultiplied(0, 0, 0, 0);
    /// Opaque white (`#FFFFFFFF`).
    pub const WHITE: Self = Self::from_rgb(255, 255, 255);

    /// Returns the alpha channel (`0..=255`).
    #[must_use]
    #[expect(
        clippy::min_ident_chars,
        reason = "Standard RGBA channel accessor name in public Color API"
    )]
    pub const fn a(self) -> u8 {
        self.a
    }

    /// Returns the blue channel (`0..=255`).
    #[must_use]
    #[expect(
        clippy::min_ident_chars,
        reason = "Standard RGBA channel accessor name in public Color API"
    )]
    pub const fn b(self) -> u8 {
        self.b
    }

    /// Constructs an opaque color (`a = 255`) from RGB channels.
    #[must_use]
    pub const fn from_rgb(red: u8, green: u8, blue: u8) -> Self {
        Self {
            a: 255,
            b: blue,
            g: green,
            r: red,
        }
    }

    /// Constructs a color from unmultiplied RGBA channels.
    #[must_use]
    pub const fn from_rgba_unmultiplied(red: u8, green: u8, blue: u8, alpha: u8) -> Self {
        Self {
            a: alpha,
            b: blue,
            g: green,
            r: red,
        }
    }

    /// Returns the green channel (`0..=255`).
    #[must_use]
    #[expect(
        clippy::min_ident_chars,
        reason = "Standard RGBA channel accessor name in public Color API"
    )]
    pub const fn g(self) -> u8 {
        self.g
    }

    /// Returns the red channel (`0..=255`).
    #[must_use]
    #[expect(
        clippy::min_ident_chars,
        reason = "Standard RGBA channel accessor name in public Color API"
    )]
    pub const fn r(self) -> u8 {
        self.r
    }

    /// Returns the channels as `[r, g, b, a]`.
    #[must_use]
    pub const fn to_array(self) -> [u8; 4] {
        [self.r, self.g, self.b, self.a]
    }
}

impl Stroke {
    /// Constructs a stroke with the given logical pixel `width` and `color`.
    #[must_use]
    pub const fn new(width: f32, color: Color) -> Self {
        Self { color, width }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_constructors_and_accessors_preserve_channels() {
        let rgb = Color::from_rgb(10, 20, 30);
        assert_eq!((rgb.r(), rgb.g(), rgb.b(), rgb.a()), (10, 20, 30, 255));
        assert_eq!(rgb.to_array(), [10, 20, 30, 255]);

        let rgba = Color::from_rgba_unmultiplied(1, 2, 3, 128);
        assert_eq!(rgba.to_array(), [1, 2, 3, 128]);
        assert_eq!(Color::TRANSPARENT.to_array(), [0, 0, 0, 0]);
        assert_eq!(Color::WHITE.to_array(), [255, 255, 255, 255]);
    }

    #[test]
    fn color_serde_roundtrip_and_stroke_construction() {
        let orig = Color::from_rgba_unmultiplied(12, 34, 56, 78);
        let json = serde_json::to_string(&orig).unwrap();
        let decoded: Color = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, orig);

        let stroke = Stroke::new(2.5, Color::RED);
        assert_eq!(stroke.width, 2.5);
        assert_eq!(stroke.color, Color::RED);
    }
}
