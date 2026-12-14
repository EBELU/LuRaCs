#![allow(clippy::cargo_common_metadata)]
#![allow(clippy::multiple_crate_versions)]

//! Craft design tokens, palettes, `egui` styling bridge, and atomic file persistence for LuRaCs.

pub mod atomic;
pub mod egui_bridge;
pub mod palettes;
pub mod tokens;

pub use atomic::atomic_write;
pub use egui_bridge::{
    CustomColors, apply_tokens_to_ctx, build_visuals, tokens_from_ctx, tokens_from_custom_colors,
};
pub use palettes::{Brightness, Scheme};
pub use tokens::{
    AccentColors, ColorTokens, Density, LineColors, ShapeTokens, SizeTokens, StateColors,
    StatusColors, SurfaceColors, TextColors, Tokens, TypeTokens, contrast_ratio,
    relative_luminance, resolve_tokens, resolve_tokens_with_density,
};

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use egui::{Color32, CornerRadius, TextStyle, Theme, epaint::Shadow};

    use super::*;

    fn unique_temp_dir(label: &str) -> PathBuf {
        static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "luracs_ui_theme_test_{label}_{}_{}",
            std::process::id(),
            id
        ));
        drop(fs::remove_dir_all(&dir));
        dir
    }

    #[test]
    fn all_eight_palettes_resolve_with_wcag_aa_text_contrast() {
        for scheme in Scheme::ALL {
            for brightness in Brightness::ALL {
                let tokens = resolve_tokens(scheme, brightness);
                assert_eq!(tokens.scheme, scheme);
                assert_eq!(tokens.brightness, brightness);
                assert_eq!(tokens.dark_mode, brightness.is_dark());

                // Panel radius is always 0.0 for docked panels; control/floating match scheme.
                assert_eq!(tokens.shape.panel_radius, 0.0);
                match scheme {
                    Scheme::Flat => {
                        assert_eq!(tokens.shape.control_radius, 4.0);
                        assert_eq!(tokens.shape.floating_radius, 8.0);
                    }
                    Scheme::Quiet => {
                        assert_eq!(tokens.shape.control_radius, 8.0);
                        assert_eq!(tokens.shape.floating_radius, 14.0);
                    }
                }

                let text_panel =
                    contrast_ratio(tokens.colors.text.primary, tokens.colors.surface.panel);
                assert!(
                    text_panel >= 4.5,
                    "expected text/panel contrast >= 4.5 for {scheme:?}/{brightness:?}, got {text_panel:.2}"
                );

                let text_chrome =
                    contrast_ratio(tokens.colors.text.primary, tokens.colors.surface.chrome);
                assert!(
                    text_chrome >= 4.5,
                    "expected text/chrome contrast >= 4.5 for {scheme:?}/{brightness:?}, got {text_chrome:.2}"
                );

                let on_accent =
                    contrast_ratio(tokens.colors.text.on_accent, tokens.colors.accent.accent);
                assert!(
                    on_accent >= 3.0,
                    "expected on_accent contrast >= 3.0 for {scheme:?}/{brightness:?}, got {on_accent:.2}"
                );
            }
        }
    }

    #[test]
    fn exact_craft_palette_spot_checks() {
        let flat_md = resolve_tokens(Scheme::Flat, Brightness::MediumDark);
        assert_eq!(
            flat_md.colors.surface.chrome,
            Color32::from_rgb(0x1a, 0x1b, 0x1e)
        );
        assert_eq!(
            flat_md.colors.surface.panel,
            Color32::from_rgb(0x1f, 0x20, 0x23)
        );
        assert_eq!(
            flat_md.colors.accent.accent,
            Color32::from_rgb(0x5b, 0x8d, 0xef)
        );

        let quiet_light = resolve_tokens(Scheme::Quiet, Brightness::Light);
        assert_eq!(
            quiet_light.colors.surface.chrome,
            Color32::from_rgb(0xf3, 0xf4, 0xf6)
        );
        assert_eq!(
            quiet_light.colors.surface.panel,
            Color32::from_rgb(0xf3, 0xf4, 0xf6)
        );
        assert_eq!(quiet_light.colors.surface.button, Color32::WHITE);
        assert_eq!(
            quiet_light.colors.accent.accent,
            Color32::from_rgb(0x3d, 0x6f, 0xe0)
        );
    }

    #[test]
    fn wcag_luminance_and_contrast_extremes() {
        assert!((relative_luminance(Color32::BLACK) - 0.0).abs() < 1e-6);
        assert!((relative_luminance(Color32::WHITE) - 1.0).abs() < 1e-6);
        assert!((contrast_ratio(Color32::BLACK, Color32::WHITE) - 21.0).abs() < 1e-3);
        assert!((contrast_ratio(Color32::WHITE, Color32::BLACK) - 21.0).abs() < 1e-3);
        assert!((contrast_ratio(Color32::GRAY, Color32::GRAY) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn tokens_from_ctx_defaults_and_round_trips_applied_tokens() {
        let ctx = egui::Context::default();

        // Fallback before apply_tokens_to_ctx is called.
        let fallback = tokens_from_ctx(&ctx);
        assert_eq!(
            fallback,
            resolve_tokens(Scheme::Flat, Brightness::MediumDark)
        );

        // Apply Quiet Light with custom font size and verify both Dark & Light style slots.
        let quiet_light = resolve_tokens(Scheme::Quiet, Brightness::Light);
        apply_tokens_to_ctx(&ctx, &quiet_light, 15.0);

        let stored = tokens_from_ctx(&ctx);
        assert_eq!(stored.scheme, Scheme::Quiet);
        assert_eq!(stored.brightness, Brightness::Light);
        assert_eq!(stored.typography.body, 15.0);
        assert_eq!(stored.typography.small, 13.0);
        assert_eq!(stored.typography.heading, 18.0);
        assert_eq!(stored.typography.mono, 14.5);

        for theme in [Theme::Dark, Theme::Light] {
            let style = ctx.style_of(theme);
            assert_eq!(style.visuals.panel_fill, quiet_light.colors.surface.panel);
            assert_eq!(style.visuals.window_shadow, Shadow::NONE);
            assert_eq!(style.visuals.popup_shadow, Shadow::NONE);
            assert_eq!(style.visuals.window_corner_radius, CornerRadius::same(14));
            assert_eq!(
                style.visuals.widgets.inactive.corner_radius,
                CornerRadius::same(8)
            );
            assert_eq!(style.text_styles[&TextStyle::Body].size, 15.0);
            assert_eq!(style.spacing.scroll.bar_width, 6.0);
        }
    }

    #[test]
    fn tokens_from_custom_colors_synthesizes_valid_tokens() {
        let custom = CustomColors {
            background: Color32::from_rgb(0x1e, 0x1e, 0x2e),
            surface: Color32::from_rgb(0x31, 0x32, 0x44),
            surface_raised: Color32::from_rgb(0x45, 0x47, 0x5a),
            text: Color32::from_rgb(0xcd, 0xd6, 0xf4),
            text_muted: Color32::from_rgb(0xa6, 0xad, 0xc8),
            accent: Color32::from_rgb(0x89, 0xb4, 0xfa),
            accent_hover: Color32::from_rgb(0xb4, 0xbe, 0xfe),
            border: Color32::from_rgb(0x58, 0x5b, 0x70),
            error: Color32::from_rgb(0xf3, 0x8b, 0xa8),
            warning: Color32::from_rgb(0xf9, 0xe2, 0xaf),
            success: Color32::from_rgb(0xa6, 0xe3, 0xa1),
        };
        let tokens = tokens_from_custom_colors(Scheme::Flat, true, custom);
        assert!(tokens.dark_mode);
        assert_eq!(tokens.colors.surface.panel, custom.background);
        assert_eq!(tokens.colors.text.primary, custom.text);
        assert_eq!(tokens.colors.accent.accent, custom.accent);
        assert_eq!(tokens.shape.panel_radius, 0.0);
        assert!(contrast_ratio(tokens.colors.text.primary, tokens.colors.surface.panel) >= 4.5);
    }

    #[test]
    fn atomic_write_creates_overwrites_and_leaves_no_temp_files() {
        let root = unique_temp_dir("ok");
        let target = root.join("nested").join("dir").join("config.json");

        atomic_write(&target, br#"{"v":1}"#).expect("initial atomic_write should succeed");
        assert_eq!(fs::read(&target).expect("read v1"), br#"{"v":1}"#);

        atomic_write(&target, br#"{"v":2,"longer":true}"#)
            .expect("overwrite atomic_write should succeed");
        assert_eq!(
            fs::read(&target).expect("read v2"),
            br#"{"v":2,"longer":true}"#
        );

        // Verify no leftover .tmp files in the parent directory.
        let parent = target.parent().expect("parent dir");
        let entries: Vec<_> = fs::read_dir(parent)
            .expect("read_dir")
            .map(|e| {
                e.expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(entries, vec!["config.json".to_owned()]);

        drop(fs::remove_dir_all(&root));
    }

    #[test]
    fn atomic_write_cleans_up_temp_file_when_rename_fails() {
        let root = unique_temp_dir("err");
        fs::create_dir_all(&root).expect("create root");

        // Destination is a non-empty directory, so rename of a regular file over it must fail.
        let dir_dest = root.join("existing_dir");
        fs::create_dir_all(&dir_dest).expect("create dir_dest");
        fs::write(dir_dest.join("keep.txt"), b"keep").expect("write keep");

        let err = atomic_write(&dir_dest, b"new payload")
            .expect_err("renaming file over directory must fail");
        assert_ne!(err.kind(), std::io::ErrorKind::InvalidInput);

        // Ensure no sibling .tmp file was left behind in `root`.
        let leftover_tmps: Vec<_> = fs::read_dir(&root)
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftover_tmps.is_empty(),
            "expected no leftover .tmp files, found {leftover_tmps:?}"
        );

        drop(fs::remove_dir_all(&root));
    }

    #[test]
    fn atomic_write_rejects_empty_path() {
        let err = atomic_write(std::path::Path::new(""), b"data")
            .expect_err("empty path must be rejected");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn compact_density_tightens_size_tokens_and_egui_spacing() {
        let comfortable = resolve_tokens_with_density(
            Scheme::Flat,
            Brightness::MediumDark,
            Density::Comfortable,
        );
        let compact =
            resolve_tokens_with_density(Scheme::Flat, Brightness::MediumDark, Density::Compact);

        assert_eq!(
            comfortable,
            resolve_tokens(Scheme::Flat, Brightness::MediumDark)
        );
        assert_eq!(comfortable.with_density(Density::Compact), compact);
        assert_eq!(comfortable.density, Density::Comfortable);
        assert_eq!(compact.density, Density::Compact);

        assert!(compact.size.control_height < comfortable.size.control_height);
        assert!(compact.size.menu_bar_height < comfortable.size.menu_bar_height);
        assert!(compact.size.bar_height < comfortable.size.bar_height);
        assert!(compact.size.status_height < comfortable.size.status_height);
        assert!(compact.size.rail_width < comfortable.size.rail_width);
        assert!(compact.size.tab_height < comfortable.size.tab_height);
        assert!(compact.size.gap_xs < comfortable.size.gap_xs);
        assert!(compact.size.gap_sm < comfortable.size.gap_sm);
        assert!(compact.size.gap_md < comfortable.size.gap_md);
        assert!(compact.size.pad_sm < comfortable.size.pad_sm);
        assert!(compact.size.pad_md < comfortable.size.pad_md);

        let ctx = egui::Context::default();
        apply_tokens_to_ctx(&ctx, &comfortable, 14.0);
        let comfy_spacing = ctx.style_of(Theme::Dark).spacing.clone();

        apply_tokens_to_ctx(&ctx, &compact, 14.0);
        let compact_spacing = ctx.style_of(Theme::Dark).spacing.clone();
        assert_eq!(tokens_from_ctx(&ctx).density, Density::Compact);
        assert!(compact_spacing.item_spacing.x < comfy_spacing.item_spacing.x);
        assert!(compact_spacing.button_padding.x < comfy_spacing.button_padding.x);
        assert!(compact_spacing.interact_size.y < comfy_spacing.interact_size.y);
    }
}
