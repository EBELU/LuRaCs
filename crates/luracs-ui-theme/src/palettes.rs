//! Craft Flat and Quiet palettes and their corner scales.
//!
//! Adapted from `storytold/craft-libs` (`crates/theme/src/palettes.rs`, MIT OR Apache-2.0),
//! preserving the exact hex palette values from `VectorCraft`'s theme proposal
//! (`f3b70e347a77324a5649b166ef16c1303696173a`, Taha-Mahmoodi, MIT OR Apache-2.0).

use egui::Color32;
use serde::{Deserialize, Serialize};

pub(crate) const STATUS_ERROR: u32 = 0xe34850;

/// Shared Craft status color hex constants.
pub(crate) const STATUS_SUCCESS: u32 = 0x45af63;
pub(crate) const STATUS_WARNING: u32 = 0xf0a330;

/// The four Craft brightness tones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Brightness {
    /// The darkest tone.
    Dark,
    /// The medium dark tone (default).
    #[default]
    MediumDark,
    /// The medium light tone.
    MediumLight,
    /// The lightest tone.
    Light,
}

/// Raw 24-bit RGB hex palette entry from Craft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RawPalette {
    pub chrome: u32,
    pub panel: u32,
    pub darker: u32,
    pub canvas: u32,
    pub field: u32,
    pub field_edge: u32,
    pub border: u32,
    pub divider: u32,
    pub text: u32,
    pub muted: u32,
    pub disabled: u32,
    pub hover: u32,
    pub pressed: u32,
    pub selected: u32,
    pub button: u32,
    pub button_edge: u32,
    pub accent: u32,
    pub strong: u32,
    pub shade: u32,
}

/// Visual scheme combining palette surface layering and corner radius scale.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scheme {
    /// Separate flat chrome and panel surfaces with crisp 4 / 8 / 0 px radii.
    #[default]
    Flat,
    /// Shared chrome surface, inset fields, and softer 8 / 14 / 0 px radii.
    Quiet,
}

// NOTE: Flat separates chrome and panel surfaces across all four brightness steps, whereas
// Quiet unifies chrome == panel and relies on inset `field` wells and elevated light-mode buttons.
const fn flat(brightness: Brightness) -> RawPalette {
    let base = RawPalette {
        chrome: 0x1a1b1e,
        panel: 0x1f2023,
        darker: 0x1a1b1e,
        canvas: 0x2a2b2f,
        field: 0x28292d,
        field_edge: 0x313236,
        border: 0x34363b,
        divider: 0x2e3035,
        text: 0xe4e5e8,
        muted: 0x9ea2aa,
        disabled: 0x6c7079,
        hover: 0x2c2d32,
        pressed: 0x3a3c42,
        selected: 0x2a3448,
        button: 0x2d2e33,
        button_edge: 0x4a4d55,
        accent: 0x5b8def,
        strong: 0x4a7de6,
        shade: 0x313236,
    };
    match brightness {
        Brightness::Dark => RawPalette {
            chrome: 0x131416,
            panel: 0x18191b,
            darker: 0x131416,
            canvas: 0x222326,
            field: 0x212226,
            field_edge: 0x2a2b2f,
            border: 0x2d2f33,
            divider: 0x26282c,
            hover: 0x24252a,
            pressed: 0x33353a,
            selected: 0x242e41,
            button: 0x26272b,
            button_edge: 0x44474e,
            ..base
        },
        Brightness::MediumDark => base,
        Brightness::MediumLight => RawPalette {
            chrome: 0xdddfe2,
            panel: 0xe6e7ea,
            darker: 0xdddfe2,
            canvas: 0xd3d5d9,
            field: 0xdadcdf,
            field_edge: 0xc4c7cc,
            border: 0xcacdd2,
            divider: 0xcacdd2,
            text: 0x1b1d22,
            muted: 0x50555d,
            disabled: 0x80858d,
            hover: 0xdcdee2,
            pressed: 0xcacdd2,
            selected: 0xd0d8e9,
            button: 0xd5d7db,
            button_edge: 0x9a9ea6,
            accent: 0x2f6be0,
            strong: 0x2a60cc,
            shade: 0xd5d7db,
        },
        Brightness::Light => RawPalette {
            chrome: 0xedeef0,
            panel: 0xf5f5f6,
            darker: 0xedeef0,
            canvas: 0xe4e5e8,
            field: 0xeaebed,
            field_edge: 0xd6d8dc,
            border: 0xdcdee2,
            divider: 0xdcdee2,
            text: 0x1e2025,
            muted: 0x5e636b,
            disabled: 0x8e939b,
            hover: 0xebecee,
            pressed: 0xdcdee2,
            selected: 0xdde4f3,
            button: 0xe4e5e8,
            button_edge: 0xa9adb4,
            accent: 0x2f6be0,
            strong: 0x2a60cc,
            shade: 0xe4e5e8,
        },
    }
}

const fn quiet(brightness: Brightness) -> RawPalette {
    let base = RawPalette {
        chrome: 0x1d1e21,
        panel: 0x1d1e21,
        darker: 0x18191c,
        canvas: 0x2a2c30,
        field: 0x16171a,
        field_edge: 0x121315,
        border: 0x34363b,
        divider: 0x2b2d31,
        text: 0xe7e8ea,
        muted: 0xa0a4ab,
        disabled: 0x6f737b,
        hover: 0x27292d,
        pressed: 0x34363c,
        selected: 0x2c3447,
        button: 0x2c2e33,
        button_edge: 0x4a4d55,
        accent: 0x6e97f2,
        strong: 0x5b86e6,
        shade: 0x0e0f11,
    };
    match brightness {
        Brightness::Dark => RawPalette {
            chrome: 0x151618,
            panel: 0x151618,
            darker: 0x111214,
            canvas: 0x222327,
            field: 0x0f1012,
            field_edge: 0x0b0c0d,
            border: 0x2b2d31,
            divider: 0x232528,
            hover: 0x1f2023,
            pressed: 0x2b2d32,
            selected: 0x252d3f,
            button: 0x25272b,
            button_edge: 0x44474e,
            shade: 0x08090a,
            ..base
        },
        Brightness::MediumDark => base,
        Brightness::MediumLight => RawPalette {
            chrome: 0xe5e7ea,
            panel: 0xe5e7ea,
            darker: 0xdddfe3,
            canvas: 0xd8dade,
            field: 0xdadde1,
            field_edge: 0xd0d3d7,
            border: 0xd3d6da,
            divider: 0xd3d6da,
            text: 0x1b1e23,
            muted: 0x50555d,
            disabled: 0x80858d,
            hover: 0xdadce0,
            pressed: 0xf7f8f9,
            selected: 0xced6e8,
            button: 0xf7f8f9,
            button_edge: 0x9a9ea6,
            accent: 0x3d6fe0,
            strong: 0x3563cc,
            shade: 0xcbced2,
        },
        Brightness::Light => RawPalette {
            chrome: 0xf3f4f6,
            panel: 0xf3f4f6,
            darker: 0xecedf0,
            canvas: 0xe7e9ec,
            field: 0xe9ebee,
            field_edge: 0xe0e2e6,
            border: 0xe3e5e9,
            divider: 0xe3e5e9,
            text: 0x1f2328,
            muted: 0x646a73,
            disabled: 0x969ca5,
            hover: 0xe8eaed,
            pressed: 0xffffff,
            selected: 0xdde4f3,
            button: 0xffffff,
            button_edge: 0xa9adb4,
            accent: 0x3d6fe0,
            strong: 0x3563cc,
            shade: 0xd9dbdf,
        },
    }
}

#[must_use]
pub(crate) const fn raw_palette(scheme: Scheme, brightness: Brightness) -> RawPalette {
    match scheme {
        Scheme::Flat => flat(brightness),
        Scheme::Quiet => quiet(brightness),
    }
}

/// Convert a 24-bit `0xRRGGBB` hex literal into an opaque `egui::Color32`.
#[must_use]
pub(crate) const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb(
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    )
}

impl Brightness {
    /// All four brightness tones in dark-to-light order.
    pub const ALL: [Self; 4] = [Self::Dark, Self::MediumDark, Self::MediumLight, Self::Light];

    /// Returns `true` when this brightness tone is a dark UI mode.
    #[must_use]
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark | Self::MediumDark)
    }

    /// Returns the human-readable label for UI pickers.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::MediumDark => "Medium Dark",
            Self::MediumLight => "Medium Light",
            Self::Light => "Light",
        }
    }
}

impl Scheme {
    /// All supported schemes in display order.
    pub const ALL: [Self; 2] = [Self::Flat, Self::Quiet];

    /// Returns the human-readable label for UI pickers.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Flat => "Flat",
            Self::Quiet => "Quiet",
        }
    }

    /// Returns the corner radius tuple `(control_radius, floating_radius, panel_radius)` in
    /// logical points.
    ///
    /// Docked panels are always square (`0.0`).
    #[must_use]
    pub const fn radii(self) -> (f32, f32, f32) {
        match self {
            Self::Flat => (4.0, 8.0, 0.0),
            Self::Quiet => (8.0, 14.0, 0.0),
        }
    }
}
