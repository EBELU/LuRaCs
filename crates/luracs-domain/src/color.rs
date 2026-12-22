//! Toolkit-agnostic RGBA8 color and stroke primitives for plot styling.

use std::fmt;

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeStruct as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

const COLOR_FIELDS: &[&str] = &["r", "g", "b", "a"];

/// Plain RGBA8 color independent of any UI toolkit.
///
/// Channels are stored as unmultiplied 8-bit sRGB components (`0..=255`).
#[expect(
    clippy::min_ident_chars,
    reason = "Standard RGBA channel names (a, b, g, r) are part of the public Color API"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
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

enum ColorField {
    Alpha,
    Blue,
    Green,
    Ignore,
    Red,
}

struct ColorFieldVisitor;

struct ColorVisitor;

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

impl<'de> Deserialize<'de> for Color {
    fn deserialize<De>(deserializer: De) -> Result<Self, De::Error>
    where
        De: Deserializer<'de>,
    {
        deserializer.deserialize_struct("Color", COLOR_FIELDS, ColorVisitor)
    }
}

impl<'de> Deserialize<'de> for ColorField {
    fn deserialize<De>(deserializer: De) -> Result<Self, De::Error>
    where
        De: Deserializer<'de>,
    {
        deserializer.deserialize_identifier(ColorFieldVisitor)
    }
}

impl Serialize for Color {
    fn serialize<Ser>(&self, serializer: Ser) -> Result<Ser::Ok, Ser::Error>
    where
        Ser: Serializer,
    {
        let mut state = serializer.serialize_struct("Color", 4)?;
        state.serialize_field("r", &self.r)?;
        state.serialize_field("g", &self.g)?;
        state.serialize_field("b", &self.b)?;
        state.serialize_field("a", &self.a)?;
        state.end()
    }
}

impl Stroke {
    /// Constructs a stroke with the given logical pixel `width` and `color`.
    #[must_use]
    pub const fn new(width: f32, color: Color) -> Self {
        Self { color, width }
    }
}

impl Visitor<'_> for ColorFieldVisitor {
    type Value = ColorField;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("channel identifier `r`, `g`, `b`, or `a`")
    }

    fn visit_bytes<DeError>(self, v: &[u8]) -> Result<Self::Value, DeError>
    where
        DeError: de::Error,
    {
        match v {
            b"r" => Ok(ColorField::Red),
            b"g" => Ok(ColorField::Green),
            b"b" => Ok(ColorField::Blue),
            b"a" => Ok(ColorField::Alpha),
            _ => Ok(ColorField::Ignore),
        }
    }

    fn visit_str<DeError>(self, v: &str) -> Result<Self::Value, DeError>
    where
        DeError: de::Error,
    {
        match v {
            "r" => Ok(ColorField::Red),
            "g" => Ok(ColorField::Green),
            "b" => Ok(ColorField::Blue),
            "a" => Ok(ColorField::Alpha),
            _ => Ok(ColorField::Ignore),
        }
    }

    fn visit_u64<DeError>(self, v: u64) -> Result<Self::Value, DeError>
    where
        DeError: de::Error,
    {
        match v {
            0 => Ok(ColorField::Red),
            1 => Ok(ColorField::Green),
            2 => Ok(ColorField::Blue),
            3 => Ok(ColorField::Alpha),
            _ => Ok(ColorField::Ignore),
        }
    }
}

impl<'de> Visitor<'de> for ColorVisitor {
    type Value = Color;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("struct Color or [r, g, b, a] sequence")
    }

    fn visit_map<Map>(self, mut map: Map) -> Result<Self::Value, Map::Error>
    where
        Map: MapAccess<'de>,
    {
        let mut alpha: Option<u8> = None;
        let mut blue: Option<u8> = None;
        let mut green: Option<u8> = None;
        let mut red: Option<u8> = None;

        while let Some(field) = map.next_key()? {
            match field {
                ColorField::Alpha => read_channel(&mut alpha, "a", &mut map)?,
                ColorField::Blue => read_channel(&mut blue, "b", &mut map)?,
                ColorField::Green => read_channel(&mut green, "g", &mut map)?,
                ColorField::Ignore => {
                    let _ignored: de::IgnoredAny = map.next_value()?;
                }
                ColorField::Red => read_channel(&mut red, "r", &mut map)?,
            }
        }

        let red = red.ok_or_else(|| de::Error::missing_field("r"))?;
        let green = green.ok_or_else(|| de::Error::missing_field("g"))?;
        let blue = blue.ok_or_else(|| de::Error::missing_field("b"))?;
        let alpha = alpha.ok_or_else(|| de::Error::missing_field("a"))?;
        Ok(Color::from_rgba_unmultiplied(red, green, blue, alpha))
    }

    fn visit_seq<Seq>(self, mut seq: Seq) -> Result<Self::Value, Seq::Error>
    where
        Seq: SeqAccess<'de>,
    {
        let red = seq
            .next_element()?
            .ok_or_else(|| de::Error::invalid_length(0, &self))?;
        let green = seq
            .next_element()?
            .ok_or_else(|| de::Error::invalid_length(1, &self))?;
        let blue = seq
            .next_element()?
            .ok_or_else(|| de::Error::invalid_length(2, &self))?;
        let alpha = seq
            .next_element()?
            .ok_or_else(|| de::Error::invalid_length(3, &self))?;
        Ok(Color::from_rgba_unmultiplied(red, green, blue, alpha))
    }
}

fn read_channel<'de, Map>(
    slot: &mut Option<u8>,
    field_name: &'static str,
    map: &mut Map,
) -> Result<(), Map::Error>
where
    Map: MapAccess<'de>,
{
    if slot.is_some() {
        return Err(de::Error::duplicate_field(field_name));
    }
    *slot = Some(map.next_value()?);
    Ok(())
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
    fn color_serde_map_and_sequence_preserve_rgba_order() {
        let expected = Color::from_rgba_unmultiplied(10, 20, 30, 255);

        let from_seq: Color = serde_json::from_str("[10, 20, 30, 255]").unwrap();
        assert_eq!(from_seq, expected);

        let serialized = serde_json::to_string(&expected).unwrap();
        assert_eq!(serialized, r#"{"r":10,"g":20,"b":30,"a":255}"#);

        let from_map: Color = serde_json::from_str(r#"{"r":10,"g":20,"b":30,"a":255}"#).unwrap();
        assert_eq!(from_map, expected);

        let from_reordered_map: Color =
            serde_json::from_str(r#"{"a":255,"b":30,"g":20,"r":10,"extra":true}"#).unwrap();
        assert_eq!(from_reordered_map, expected);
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
