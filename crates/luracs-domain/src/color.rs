//! UI-independent color and stroke primitives for plot and overlay styling.

use serde::{Deserialize, Serialize};

/// Unmultiplied 8-bit sRGBA color independent of any UI toolkit.
// NOTE: Derived `Default` yields `Color::TRANSPARENT` (`a == 0`), not opaque black.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Color {
    /// Red channel intensity (`0..=255`).
    pub r: u8,
    /// Green channel intensity (`0..=255`).
    pub g: u8,
    /// Blue channel intensity (`0..=255`).
    pub b: u8,
    /// Opacity alpha channel (`0` = fully transparent, `255` = fully opaque).
    pub a: u8,
}

impl Color {
    /// Fully transparent black (`rgba(0, 0, 0, 0)`).
    pub const TRANSPARENT: Self = Self::from_rgba_unmultiplied(0, 0, 0, 0);
    /// Opaque black (`rgb(0, 0, 0)`).
    pub const BLACK: Self = Self::from_rgb(0, 0, 0);
    /// Opaque white (`rgb(255, 255, 255)`).
    pub const WHITE: Self = Self::from_rgb(255, 255, 255);
    /// Opaque red (`rgb(255, 0, 0)`).
    pub const RED: Self = Self::from_rgb(255, 0, 0);
    /// Opaque green (`rgb(0, 255, 0)`).
    pub const GREEN: Self = Self::from_rgb(0, 255, 0);
    /// Opaque blue (`rgb(0, 0, 255)`).
    pub const BLUE: Self = Self::from_rgb(0, 0, 255);

    /// Creates an opaque color with alpha set to `255`.
    pub const fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// Creates a color from unmultiplied RGBA8 channel values.
    pub const fn from_rgba_unmultiplied(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Returns the red channel intensity (`0..=255`).
    pub const fn r(self) -> u8 {
        self.r
    }

    /// Returns the green channel intensity (`0..=255`).
    pub const fn g(self) -> u8 {
        self.g
    }

    /// Returns the blue channel intensity (`0..=255`).
    pub const fn b(self) -> u8 {
        self.b
    }

    /// Returns the alpha channel opacity (`0..=255`).
    pub const fn a(self) -> u8 {
        self.a
    }

    /// Returns the color channels in `[r, g, b, a]` order.
    pub const fn to_array(self) -> [u8; 4] {
        [self.r, self.g, self.b, self.a]
    }
}

/// Line stroke specification (width and color) independent of any UI toolkit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stroke {
    /// Line thickness in logical pixels.
    pub width: f32,
    /// Stroke color.
    pub color: Color,
}

impl Stroke {
    /// Creates a stroke with the given logical pixel `width` and `color`.
    pub const fn new(width: f32, color: Color) -> Self {
        Self { width, color }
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
