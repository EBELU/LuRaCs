//! Custom `serde` adapters for [`luracs_domain::Color`], `Option<Color>`, and `Vec<Color>`.
//!
//! Serializes colors as `#rrggbb` (opaque) or `#rrggbbaa` (translucent) hex strings,
//! and deserializes hex strings or `[r, g, b]` / `[r, g, b, a]` byte arrays.

/// `serde` adapter for a required [`luracs_domain::Color`] field.
pub mod color {
    use luracs_domain::Color;
    use serde::Deserialize as _;
    use serde::{Deserializer, Serializer};

    use crate::theme::serde_color::helper;

    /// Deserializes a [`Color`] from a hex string (`#rrggbb`/`#rrggbbaa`) or RGB/RGBA array.
    ///
    /// # Errors
    ///
    /// Returns a deserializer error if the input is not a valid hex color or byte array.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Color, D::Error> {
        helper::decode_raw(helper::Raw::deserialize(deserializer)?)
    }

    /// Serializes a [`Color`] as `#rrggbb` when opaque or `#rrggbbaa` when translucent.
    ///
    /// # Errors
    ///
    /// Propagates any error returned by the underlying `serde::Serializer`.
    pub fn serialize<S: Serializer>(color: &Color, serializer: S) -> Result<S::Ok, S::Error> {
        let [red, green, blue, alpha] = color.to_array();
        if alpha == 255 {
            serializer.serialize_str(&format!("#{red:02x}{green:02x}{blue:02x}"))
        } else {
            serializer.serialize_str(&format!("#{red:02x}{green:02x}{blue:02x}{alpha:02x}"))
        }
    }
}

mod helper {
    use luracs_domain::Color;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(untagged)]
    pub(super) enum Raw {
        Hex(String),
        Rgb([u8; 3]),
        Rgba([u8; 4]),
    }

    pub(super) fn decode_raw<E: serde::de::Error>(raw: Raw) -> Result<Color, E> {
        match raw {
            Raw::Hex(hex_str) => parse_hex(&hex_str).ok_or_else(|| {
                serde::de::Error::custom(format!("invalid hex colour: {hex_str:?}"))
            }),
            Raw::Rgb([red, green, blue]) => Ok(Color::from_rgb(red, green, blue)),
            Raw::Rgba([red, green, blue, alpha]) => {
                Ok(Color::from_rgba_unmultiplied(red, green, blue, alpha))
            }
        }
    }

    fn parse_hex_pair(pair: [u8; 2]) -> Option<u8> {
        let text = std::str::from_utf8(&pair).ok()?;
        u8::from_str_radix(text, 16).ok()
    }

    pub(super) fn parse_hex(input: &str) -> Option<Color> {
        let hex = input.strip_prefix('#').unwrap_or(input);
        match hex.as_bytes() {
            [r0, r1, g0, g1, b0, b1] => Some(Color::from_rgb(
                parse_hex_pair([*r0, *r1])?,
                parse_hex_pair([*g0, *g1])?,
                parse_hex_pair([*b0, *b1])?,
            )),
            [r0, r1, g0, g1, b0, b1, a0, a1] => Some(Color::from_rgba_unmultiplied(
                parse_hex_pair([*r0, *r1])?,
                parse_hex_pair([*g0, *g1])?,
                parse_hex_pair([*b0, *b1])?,
                parse_hex_pair([*a0, *a1])?,
            )),
            _ => None,
        }
    }
}

/// `serde` adapter for an optional `Option<Color>` field.
pub mod opt {
    use luracs_domain::Color;
    use serde::Deserialize as _;
    use serde::{Deserializer, Serializer};

    use crate::theme::serde_color::helper;

    use super::color;

    /// Deserializes an optional [`Color`] from `null`, a hex string, or an RGB/RGBA array.
    ///
    /// # Errors
    ///
    /// Returns a deserializer error if a present value is not a valid hex color or byte array.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Color>, D::Error> {
        let opt = Option::<helper::Raw>::deserialize(deserializer)?;
        match opt {
            Some(raw) => helper::decode_raw(raw).map(Some),
            None => Ok(None),
        }
    }

    /// Serializes an optional [`Color`] as a hex string when `Some` or `null` when `None`.
    ///
    /// # Errors
    ///
    /// Propagates any error returned by the underlying `serde::Serializer`.
    pub fn serialize<S: Serializer>(
        value: &Option<Color>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(inner) => color::serialize(inner, serializer),
            None => serializer.serialize_none(),
        }
    }
}

/// `serde` adapter for a `Vec<Color>` sequence.
pub mod vec {
    use luracs_domain::Color;
    use serde::Deserialize as _;
    use serde::ser::SerializeSeq as _;
    use serde::{Deserializer, Serializer};

    use crate::theme::serde_color::helper;

    /// Deserializes a sequence of [`Color`] values from hex strings or RGB/RGBA byte arrays.
    ///
    /// # Errors
    ///
    /// Returns a deserializer error if any element is not a valid hex color or byte array.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Color>, D::Error> {
        Vec::<helper::Raw>::deserialize(deserializer)?
            .into_iter()
            .map(helper::decode_raw)
            .collect()
    }

    /// Serializes a slice of [`Color`] values as `#rrggbb` or `#rrggbbaa` hex strings.
    ///
    /// # Errors
    ///
    /// Propagates any error returned by the underlying `serde::Serializer`.
    pub fn serialize<S: Serializer>(colors: &[Color], serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(colors.len()))?;
        for item in colors {
            let [red, green, blue, alpha] = item.to_array();
            let encoded = if alpha == 255 {
                format!("#{red:02x}{green:02x}{blue:02x}")
            } else {
                format!("#{red:02x}{green:02x}{blue:02x}{alpha:02x}")
            };
            seq.serialize_element(&encoded)?;
        }
        seq.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_domain::Color;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Palette {
        #[serde(with = "opt")]
        accent: Option<Color>,
        #[serde(with = "vec")]
        list: Vec<Color>,
        #[serde(with = "color")]
        primary: Color,
    }

    #[test]
    fn serde_color_roundtrip_and_formats() {
        let palette = Palette {
            accent: Some(Color::from_rgba_unmultiplied(0xff, 0x00, 0x00, 0x40)),
            list: vec![
                Color::from_rgb(0xaa, 0xbb, 0xcc),
                Color::from_rgba_unmultiplied(0x10, 0x20, 0x30, 0x80),
            ],
            primary: Color::from_rgb(0x12, 0x34, 0x56),
        };
        let json = serde_json::to_string(&palette).unwrap();
        assert!(json.contains("#123456"));
        assert!(json.contains("#aabbcc"));
        assert!(json.contains("#ff000040"));

        // `vec::deserialize` uses `Color`'s `[u8; 4]` deserializer.
        let vec_json = r##"{"primary":"#123456","list":[[10,20,30,255]],"accent":null}"##;
        let decoded: Palette = serde_json::from_str(vec_json).unwrap();
        assert_eq!(decoded.primary, palette.primary);
        assert_eq!(
            decoded.list,
            vec![Color::from_rgba_unmultiplied(10, 20, 30, 255)]
        );

        // RGB / RGBA array forms & None
        let raw_json = r#"{"primary":[10,20,30],"list":[],"accent":[1,2,3,4]}"#;
        let p2: Palette = serde_json::from_str(raw_json).unwrap();
        assert_eq!(p2.primary, Color::from_rgb(10, 20, 30));
        assert_eq!(p2.accent, Some(Color::from_rgba_unmultiplied(1, 2, 3, 4)));

        let raw_swap = r#"{"primary":[1,2,3,4],"list":[],"accent":[10,20,30]}"#;
        let p2b: Palette = serde_json::from_str(raw_swap).unwrap();
        assert_eq!(p2b.primary, Color::from_rgba_unmultiplied(1, 2, 3, 4));
        assert_eq!(p2b.accent, Some(Color::from_rgb(10, 20, 30)));

        let raw_none = r##"{"primary":"#11223344","list":[],"accent":null}"##;
        let p3: Palette = serde_json::from_str(raw_none).unwrap();
        assert_eq!(p3.accent, None);
        assert!(serde_json::to_string(&p3).unwrap().contains("null"));

        // Invalid hex
        let bad = r#"{"primary":"zzzzzz","list":[],"accent":null}"#;
        let _err = serde_json::from_str::<Palette>(bad).unwrap_err();
        let bad_opt = r##"{"primary":"#112233","list":[],"accent":"bad"}"##;
        let _err_opt = serde_json::from_str::<Palette>(bad_opt).unwrap_err();
    }
}
