//! Custom `serde` adapters for [`luracs_domain::Color`], `Option<Color>`, and `Vec<Color>`.
//!
//! Serializes colors as `#rrggbb` (opaque) or `#rrggbbaa` (translucent) hex strings,
//! and deserializes hex strings or `[r, g, b]` / `[r, g, b, a]` byte arrays.

/// `serde` adapter for a required [`luracs_domain::Color`] field.
pub mod c {
    use luracs_domain::Color;
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::theme::serde_color::helper;

    /// Deserializes a [`Color`] from a hex string (`#rrggbb`/`#rrggbbaa`) or RGB/RGBA array.
    ///
    /// # Errors
    ///
    /// Returns a deserializer error if the input is not a valid hex color or byte array.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Color, D::Error> {
        match helper::Raw::deserialize(deserializer)? {
            helper::Raw::Hex(s) => helper::parse_hex(&s)
                .ok_or_else(|| serde::de::Error::custom(format!("invalid hex colour: {s:?}"))),
            helper::Raw::Rgb([r, g, b]) => Ok(Color::from_rgb(r, g, b)),
            helper::Raw::Rgba([r, g, b, a]) => Ok(Color::from_rgba_unmultiplied(r, g, b, a)),
        }
    }

    /// Serializes a [`Color`] as `#rrggbb` when opaque or `#rrggbbaa` when translucent.
    ///
    /// # Errors
    ///
    /// Propagates any error returned by the underlying `serde::Serializer`.
    pub fn serialize<S: Serializer>(
        color: &Color,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        let [r, g, b, a] = color.to_array();
        if a == 255 {
            serializer.serialize_str(&format!("#{r:02x}{g:02x}{b:02x}"))
        } else {
            serializer.serialize_str(&format!("#{r:02x}{g:02x}{b:02x}{a:02x}"))
        }
    }
}

mod helper {
    use luracs_domain::Color;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(untagged)]
    pub enum Raw {
        Hex(String),
        Rgb([u8; 3]),
        Rgba([u8; 4]),
    }

    pub fn parse_hex(s: &str) -> Option<Color> {
        let hex = s.strip_prefix('#').unwrap_or(s);
        match hex.len() {
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Color::from_rgb(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(Color::from_rgba_unmultiplied(r, g, b, a))
            }
            _ => None,
        }
    }
}

/// `serde` adapter for an optional `Option<Color>` field.
pub mod opt {
    use crate::theme::serde_color::helper;

    use super::c;
    use luracs_domain::Color;
    use serde::{Deserialize, Deserializer, Serializer};

    /// Deserializes an optional [`Color`] from `null`, a hex string, or an RGB/RGBA array.
    ///
    /// # Errors
    ///
    /// Returns a deserializer error if a present value is not a valid hex color or byte array.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Option<Color>, D::Error> {
        let opt = Option::<helper::Raw>::deserialize(deserializer)?;
        match opt {
            Some(helper::Raw::Hex(s)) => helper::parse_hex(&s)
                .ok_or_else(|| serde::de::Error::custom(format!("invalid hex colour: {s:?}")))
                .map(Some),
            Some(helper::Raw::Rgb([r, g, b])) => Ok(Some(Color::from_rgb(r, g, b))),
            Some(helper::Raw::Rgba([r, g, b, a])) => {
                Ok(Some(Color::from_rgba_unmultiplied(r, g, b, a)))
            }
            None => Ok(None),
        }
    }

    /// Serializes an optional [`Color`] as a hex string when `Some` or `null` when `None`.
    ///
    /// # Errors
    ///
    /// Propagates any error returned by the underlying `serde::Serializer`.
    pub fn serialize<S: Serializer>(
        color: &Option<Color>,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        match color {
            Some(c) => c::serialize(c, serializer),
            None => serializer.serialize_none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_domain::Color;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Palette {
        #[serde(with = "c")]
        primary: Color,
        #[serde(with = "vec")]
        list: Vec<Color>,
        #[serde(with = "opt")]
        accent: Option<Color>,
    }

    #[test]
    fn test_serde_color_roundtrip_and_formats() {
        let p = Palette {
            primary: Color::from_rgb(0x12, 0x34, 0x56),
            list: vec![
                Color::from_rgb(0xaa, 0xbb, 0xcc),
                Color::from_rgba_unmultiplied(0x10, 0x20, 0x30, 0x80),
            ],
            accent: Some(Color::from_rgba_unmultiplied(0xff, 0x00, 0x00, 0x40)),
        };
        let json = serde_json::to_string(&p).unwrap();
        assert!(json.contains("#123456"));
        assert!(json.contains("#aabbcc"));
        assert!(json.contains("#ff000040"));

        // `vec::deserialize` uses `Color`'s `[u8; 4]` deserializer.
        let vec_json = r##"{"primary":"#123456","list":[[10,20,30,255]],"accent":null}"##;
        let decoded: Palette = serde_json::from_str(vec_json).unwrap();
        assert_eq!(decoded.primary, p.primary);
        assert_eq!(
            decoded.list,
            vec![Color::from_rgba_unmultiplied(10, 20, 30, 255)]
        );

        // RGB / RGBA array forms & None
        let raw_json = r##"{"primary":[10,20,30],"list":[],"accent":[1,2,3,4]}"##;
        let p2: Palette = serde_json::from_str(raw_json).unwrap();
        assert_eq!(p2.primary, Color::from_rgb(10, 20, 30));
        assert_eq!(p2.accent, Some(Color::from_rgba_unmultiplied(1, 2, 3, 4)));

        let raw_swap = r##"{"primary":[1,2,3,4],"list":[],"accent":[10,20,30]}"##;
        let p2b: Palette = serde_json::from_str(raw_swap).unwrap();
        assert_eq!(p2b.primary, Color::from_rgba_unmultiplied(1, 2, 3, 4));
        assert_eq!(p2b.accent, Some(Color::from_rgb(10, 20, 30)));

        let raw_none = r##"{"primary":"#11223344","list":[],"accent":null}"##;
        let p3: Palette = serde_json::from_str(raw_none).unwrap();
        assert_eq!(p3.accent, None);
        assert!(serde_json::to_string(&p3).unwrap().contains("null"));

        // Invalid hex
        let bad = r##"{"primary":"zzzzzz","list":[],"accent":null}"##;
        assert!(serde_json::from_str::<Palette>(bad).is_err());
        let bad_opt = r##"{"primary":"#112233","list":[],"accent":"bad"}"##;
        assert!(serde_json::from_str::<Palette>(bad_opt).is_err());
    }
}

/// `serde` adapter for a `Vec<Color>` sequence.
pub mod vec {
    use luracs_domain::Color;
    use serde::{Deserialize, Deserializer, Serializer, ser::SerializeSeq};

    /// Deserializes a sequence of [`Color`] values using [`Color`]'s native deserializer.
    ///
    /// # Errors
    ///
    /// Propagates any error returned by the underlying `serde::Deserializer`.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Vec<Color>, D::Error> {
        Vec::<Color>::deserialize(deserializer)
    }

    /// Serializes a slice of [`Color`] values as `#rrggbb` or `#rrggbbaa` hex strings.
    ///
    /// # Errors
    ///
    /// Propagates any error returned by the underlying `serde::Serializer`.
    pub fn serialize<S: Serializer>(
        colors: &Vec<Color>,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(colors.len()))?;
        for color in colors {
            let [r, g, b, a] = color.to_array();
            let value = if a == 255 {
                format!("#{r:02x}{g:02x}{b:02x}")
            } else {
                format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
            };
            seq.serialize_element(&value)?;
        }
        seq.end()
    }
}
