# LuRaCs Themes (`craft-design-theme` v1)

LuRaCs uses `craft-theme` and `craft-theme-store` as its theme engine. Every theme—both the built-in Craft themes, the LuRaCs presets in this directory, and user-added themes—uses the same `craft-design-theme` v1 JSON format.

## Upstream Palette Sources

All bundled presets strictly use colors from their official upstream palette specifications rather than ad-hoc blended or guessed colors:

- `catppuccin-mocha.json` & `catppuccin-latte.json`: Official Catppuccin palette (`github.com/catppuccin/palette` `palette.json`) and Catppuccin Style Guide (`github.com/catppuccin/catppuccin/blob/main/docs/style-guide.md`).
- `classic-dark.json` & `classic-light.json`: Official Qt 6 Fusion Dark and Light palettes (`github.com/qt/qtbase` `qt_fusionPalette()` in `src/gui/kernel/qplatformtheme.cpp`) paired with official KDE Breeze semantic status colors (`github.com/KDE/breeze` `colors/BreezeDark.colors` & `BreezeLight.colors`).

## Adding a Theme

### 1. User theme (no rebuild required)
Drop any valid `craft-design-theme` v1 `.json` file into your config directory under:
```text
<config>/themes/library/<id>.json
```
or import it via `ThemeManager::import_theme_file`. On startup (or `ThemeManager::reload`), `craft-theme-store` loads it automatically and makes it selectable in **Settings → Theme**.

### 2. Bundled LuRaCs preset
1. Add `<id>.json` in `resources/themes/`.
2. Add an entry to `LURACS_BUILTIN_SOURCES` in `crates/luracs-core/src/theme/manager.rs`.
3. Run `cargo test -p luracs-core theme::` to validate the file against `craft_theme::format::parse`.

## Minimal Theme File

Only `seeds` are required—`craft-theme` derives all surface, border, status, and interactive state tokens automatically. Optional `"dark"` / `"light"` blocks let you pin individual tokens.

```json
{
  "schema": "craft-design-theme",
  "schema_version": 1,
  "id": "my-theme",
  "name": "My Theme",
  "version": 1,
  "variants": "dark",
  "contrast_intent": "standard",
  "seeds": {
    "accent": "#308cc6",
    "neutral": "#323232",
    "status": {
      "bad": "#da4453",
      "good": "#27ae60",
      "info": "#308cc6",
      "warn": "#f67400"
    }
  },
  "shape": null
}
```
