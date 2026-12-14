# LuRaCs Craft UI & Command-Registry Architecture Rewrite Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development. Execute every task with implementer + reviewer + fix-all (including Minor/Nice-to-Have findings).

**Goal:** Replace the stock `egui_dock` / raw-imgui look of `ui2` with an authentic **ArtCraft / `storytold` Craft architecture** on `egui 0.38.0`: Craft's semantic token & palette system (`luracs-ui-theme`), Craft's custom-painted vector-icon widgets, `AppShell`, and native `DockWorkspace` (`luracs-ui-kit`, eliminating `egui_dock`), and Craft's unified `CommandRegistry` in `luracs-core` shared by both the desktop GUI and `luracs-headless`.

**Architecture:**
1. **`crates/luracs-ui-theme`**: Craft semantic color/surface/spacing/radius/type `Tokens`, exact `Scheme::{Flat, Quiet}` × `Brightness::{Dark, MediumDark, MediumLight, Light}` palettes (attributed `MIT OR Apache-2.0` to `storytold/craft-libs`), WCAG contrast helpers, `apply_to_egui_ctx` for `egui 0.38.0`, and crash-safe `atomic_write` (adapted from `craft-atomic`).
2. **`crates/luracs-core` (`command_registry.rs`)**: Unified dot-separated string `CommandRegistry` (`CommandSpec`, `CommandCategory`, `AvailabilityContext`) consumed identically by GUI menus, shortcuts, `Ctrl+K` Command Palette, and `luracs-headless` `ScriptEngine`.
3. **`crates/luracs-ui-kit`**: Pure `egui 0.38.0` Craft widget & shell crate — geometric vector SVG-grade icon catalog (zero tofu, crisp at any DPI), `IconButton`, `Bar` (`Options`/`Status`), `ToolRail`, `Section`/`SectionStack`, `Segmented`, `Badge`, `Divider`, custom flat `TabStrip` (0 px docked panels, seamless active fill, 2 px accent underline, 11-tick `GripMarks`, hairline 1 px splitters), custom `DockWorkspace<K>` / `DockArea` (binary splits, tab groups, drag-to-dock drop compass, tear-off floating groups, locked SI mode), `DialogHost`, and `AppShell`.
4. **`frontends/luracs-egui`**: Rebuilt on `luracs-ui-theme` + `luracs-ui-kit` + `luracs_core::command_registry`, removing `egui_dock` completely, preserving 100% feature parity across all 20 panels, 35 menu commands, 5 presets (incl. locked `SI Mode` → `Measure`), `layouts.json`, Connections Hub, Command Palette, Contextual Inspector, and all dialogs/modals.

**Tech Stack:** Rust (edition 2024), `eframe 0.38.0` (`wgpu`), `rsplot`, `walkers 0.68`, `egui_histogram_lut`, `egui_commonmark 0.27`, `nucleo-matcher`, `serde`/`serde_json`, `egui_kittest 0.38.0`.

## Global Constraints

- Remove `egui_dock` completely once `luracs-ui-kit`'s native Craft `DockWorkspace` / `DockArea` replaces it.
- Preserve MIT/Apache-2.0 attribution comments where palette values, design metrics, or atomic-write patterns originate from `storytold/craft-libs`.
- Zero `egui` version duplication: everything compiles cleanly against workspace `eframe 0.38.0` / `egui 0.38.0`.
- Zero missing-glyph tofu in headless `egui_kittest`: all icons are vector-painted via `egui::Painter` paths (no emoji or unsupported Unicode symbols).
- Every task must pass `cargo clippy --workspace --all-targets -- -D warnings` (or `-p <touched crates> --all-targets -- -D warnings`) and unit/integration tests with 0 warnings.
- Fix ALL review findings (Critical, Important, AND Minor/Nice-to-Have) before moving on.

---

### Task 1: Create `crates/luracs-ui-theme` (Craft Design Tokens, Palettes & Atomic Persistence)

**Files:**
- Create: `crates/luracs-ui-theme/Cargo.toml`, `crates/luracs-ui-theme/src/{lib.rs, palettes.rs, tokens.rs, egui_bridge.rs, atomic.rs}`
- Modify: `Cargo.toml` (add member + workspace dependency `luracs-ui-theme`)

**Interfaces:**
- Produces:
  - `Scheme::{Flat, Quiet}`, `Brightness::{Dark, MediumDark, MediumLight, Light}`
  - `Tokens`, `ColorTokens`, `SurfaceColors`, `LineColors`, `TextColors`, `AccentColors`, `StatusColors`, `StateColors`, `ShapeTokens`, `SizeTokens`, `TypeTokens`
  - `pub fn resolve_tokens(scheme: Scheme, brightness: Brightness) -> Tokens`
  - `pub fn contrast_ratio(a: Color32, b: Color32) -> f32`
  - `pub fn apply_tokens_to_ctx(ctx: &egui::Context, tokens: &Tokens, font_size: f32)`
  - `pub fn tokens_from_ctx(ctx: &egui::Context) -> Tokens`
  - `pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()>` (temp file + `sync_all` + rename + error cleanup, adapted from `craft-atomic`)

- [ ] **Step 1:** Create crate scaffolding and add to workspace `Cargo.toml`.
- [ ] **Step 2:** Implement `palettes.rs` (exact hex palettes from `craft-libs/crates/theme/src/palettes.rs` for all 8 `Scheme × Brightness` combinations, `Flat` 4/8/0 px radii and `Quiet` 8/14/0 px radii), `tokens.rs`, `egui_bridge.rs` (`apply_tokens_to_ctx` setting crisp 0-shadow `Visuals` on both Dark/Light slots, spacing, scrollbars, and `TextStyle`s), and `atomic.rs`.
- [ ] **Step 3:** Add comprehensive unit tests (all 8 palettes contrast ratios, `apply_tokens_to_ctx` round-trip via `tokens_from_ctx`, `atomic_write` crash-safe temp cleanup & overwrite).
- [ ] **Step 4:** Verify `cargo test -p luracs-ui-theme && cargo clippy -p luracs-ui-theme --all-targets -- -D warnings`, then commit (`feat(ui-theme): add Craft semantic token system, palettes, and atomic writer`).

---

### Task 2: Unified `CommandRegistry` in `crates/luracs-core` & Headless Integration

**Files:**
- Create: `crates/luracs-core/src/command_registry.rs`
- Modify: `crates/luracs-core/src/lib.rs`
- Modify: `frontends/luracs-headless/src/script_engine.rs` (or REPL command module)

**Interfaces:**
- Produces:
  - `pub enum CommandCategory { File, View, Detector, Devices, GammaTools, Tools, Panel, Workspace, Options, Help }`
  - `pub struct CommandSpec { pub id: &'static str, pub label: &'static str, pub category: CommandCategory, pub shortcut: Option<&'static str>, pub destructive: bool, pub needs_spectrum: bool, pub needs_detector: bool, pub available_in_si_mode: bool }`
  - `pub struct AvailabilityContext { pub has_spectrum: bool, pub has_detector: bool, pub si_mode: bool }`
  - `pub struct CommandRegistry` with `all() -> &'static [CommandSpec]`, `find(id: &str) -> Option<&'static CommandSpec>`, `by_category(cat) -> impl Iterator`, `is_enabled(spec, ctx) -> bool`, `disabled_reason(spec, ctx) -> Option<&'static str>`.
  - Canonical dot-separated IDs covering all 35 menu commands + 20 panels + 5 workspace presets.
  - Headless `commands` REPL command printing the canonical registry list.

- [ ] **Step 1:** Implement `command_registry.rs` with full canonical catalog and unit tests (uniqueness of IDs, lookup, SI Mode gating, detector/spectrum availability predicates).
- [ ] **Step 2:** Wire `commands` into `frontends/luracs-headless` `ScriptEngine` + unit test.
- [ ] **Step 3:** Verify `cargo test -p luracs-core -p luracs-headless && cargo clippy -p luracs-core -p luracs-headless --all-targets -- -D warnings`, then commit (`feat(core): add Craft-style unified CommandRegistry shared by GUI and headless`).

---

### Task 3: Create `crates/luracs-ui-kit` (Craft Vector Icons, Widgets, `AppShell` & Native `DockWorkspace`)

**Files:**
- Create: `crates/luracs-ui-kit/Cargo.toml`, `crates/luracs-ui-kit/src/{lib.rs, icons.rs, widgets.rs, bars.rs, rail.rs, sections.rs, tabs.rs, dialog.rs, shell.rs}`
- Create: `crates/luracs-ui-kit/src/dock/{mod.rs, workspace.rs, area.rs, drop.rs}`
- Modify: `Cargo.toml` (add member + workspace dependency `luracs-ui-kit`)

**Interfaces:**
- Consumes: `luracs_ui_theme::{Tokens, tokens_from_ctx}`
- Produces:
  - `IconId` (32+ crisp vector-painted Lucide-style geometric icons via `paint_icon(painter, rect, icon, color)`)
  - `IconButton`, `Segmented`, `Badge`, `Divider`, `Section`, `SectionStack`
  - `Bar` (`BarKind::{Options, Status}`), `StatusReadout`, `StatusPill`
  - `ToolRail` (`RailItem`, `RailOutput`)
  - `TabStrip` (0 px square docked panels, active fill matching body, 2 px accent underline, hover `×`, 11-tick `GripMarks`)
  - `DockWorkspace<K>` (`serde` serializable binary split tree + tab groups + floating groups + `focus_or_open`, `focus_or_open_in_leaf`, `remove_tab`, `is_panel_open`, `is_panel_active`, `find_first_leaf_with_any`, `iter_tabs`, `fingerprint`)
  - `DockArea` + `DockTabViewer<Tab = K>` (1 px hairline dividers, 2 px accent hover/drag splitter, double-click reset to 0.5, 5-zone drag-to-dock compass + drop preview, tear-off floating windows, locked SI Mode hiding all docking chrome)
  - `AppShell` (Craft desktop shell composing top `Options` bar, left `ToolRail`, central `DockArea`, and bottom `Status` bar)

- [ ] **Step 1:** Create crate scaffolding and add to workspace `Cargo.toml`.
- [ ] **Step 2:** Implement `icons.rs`, `widgets.rs`, `bars.rs`, `rail.rs`, `sections.rs`, `tabs.rs`, `dialog.rs`, `shell.rs`, and `dock/{mod, workspace, area, drop}.rs`.
- [ ] **Step 3:** Add comprehensive `egui_kittest` tests covering vector icons (with `MissingGlyphPolicy::Tofu`), `IconButton`, `Segmented`, `Section`, `ToolRail`, `TabStrip`, `DockWorkspace` split/drag/double-click-reset/drag-to-dock/tear-off/locked-mode/serde-roundtrip, and `AppShell`.
- [ ] **Step 4:** Verify `cargo test -p luracs-ui-kit && cargo clippy -p luracs-ui-kit --all-targets -- -D warnings`, then commit (`feat(ui-kit): add Craft vector icons, widgets, AppShell, and native DockWorkspace`).

---

### Task 4: Migrate `frontends/luracs-egui` Shell & Workbench to Craft (`luracs-ui-theme` + `luracs-ui-kit` + `CommandRegistry`)

**Files:**
- Modify: `Cargo.toml`, `frontends/luracs-egui/Cargo.toml` (remove `egui_dock`, add `luracs-ui-theme` & `luracs-ui-kit`)
- Modify: `frontends/luracs-egui/src/theme_egui.rs` (bridge `ThemeDefinition` ↔ `luracs_ui_theme::Tokens`, remove `dock_style_from_theme`)
- Modify: `frontends/luracs-egui/src/gui/workbench/{mod.rs, layouts.rs, viewer.rs, ribbon.rs, rail.rs, command_palette.rs, connections_hub.rs, inspector.rs}`
- Modify: `frontends/luracs-egui/src/app.rs`

**Interfaces:**
- Replaces `egui_dock::DockState<PanelId>` with `luracs_ui_kit::dock::DockWorkspace<PanelId>` (schema v2 in `layouts.json` using `luracs_ui_theme::atomic_write`, clean fallback on v1/corrupt JSON).
- Replaces text-only rail/ribbon/tabs with Craft `AppShell`, `ToolRail` (vector icons), `Bar` (`Options` + `Status`), `Segmented` preset pills, `Section`-styled Inspector, `CommandRegistry`-backed `Ctrl+K` Command Palette, and vector-icon tabbed Connections Hub.

- [ ] **Step 1:** Swap `egui_dock` for `luracs-ui-kit` + `luracs-ui-theme` in `Cargo.toml` and `frontends/luracs-egui/Cargo.toml`.
- [ ] **Step 2:** Migrate `layouts.rs`, `workbench/mod.rs`, `viewer.rs`, `ribbon.rs`, `rail.rs`, `command_palette.rs`, `connections_hub.rs`, `inspector.rs`, `theme_egui.rs`, and `app.rs`.
- [ ] **Step 3:** Verify `cargo test -p luracs-egui -- --test-threads=4 && cargo clippy -p luracs-egui --all-targets -- -D warnings`, then commit (`feat(egui): migrate workbench shell to Craft UI kit, native DockWorkspace, and CommandRegistry`).

---

### Task 5: Restyle Panel Interiors & Settings with Craft Visual Grammar

**Files:**
- Modify: `frontends/luracs-egui/src/gui/windows/settings.rs` (add Craft `Scheme`/`Brightness` selector + Craft section styling)
- Modify: `frontends/luracs-egui/src/gui/screens/{plot.rs, measure.rs, map/mod.rs, spectrogram/mod.rs}`
- Modify: `frontends/luracs-egui/src/gui/tabs/{isotopics.rs, spectrum_rois.rs, detectors.rs, console.rs, system_log.rs}`
- Modify: `frontends/luracs-egui/src/gui/chrome.rs` (align `ModalShell` and `FooterBar` chrome with `Tokens` radii/surfaces/1 px borders)

- [ ] **Step 1:** Add Craft `Flat`/`Quiet` + `Dark`/`MediumDark`/`MediumLight`/`Light` visual integration in `theme_egui.rs` & `settings.rs`.
- [ ] **Step 2:** Replace raw `egui::Separator`/plain text headers in `ModalShell`, `Spectrum` empty state, `Spectrogram`, `Measure`, `Isotopics`, `SpectrumRois`, `Detectors`, `Console`, and `SystemLog` with `luracs_ui_kit` (`IconButton`, `Badge`, `Divider`, `Section`, `Tokens` surfaces/padding) while keeping every existing control and test passing.
- [ ] **Step 3:** Verify `cargo test -p luracs-egui -- --test-threads=4 && cargo clippy -p luracs-egui --all-targets -- -D warnings`, then commit (`feat(egui): apply Craft visual grammar across panels, modals, and settings`).

---

### Task 6: Full Regression Suite, Architecture Docs & Pro Whole-Branch Review

**Files:**
- Modify: `frontends/luracs-egui/tests/layout_regression.rs`
- Modify: `docs/architecture.md`, `docs/architecture/luracs-egui.md`, `docs/architecture/luracs-core.md`, `docs/architecture/flows/spectrogram-and-map.md`

- [ ] **Step 1:** Verify & expand `layout_regression.rs` for Craft `DockWorkspace` drag-resize, drag-to-dock, `ToolRail`, `AppShell`, `CommandRegistry`, `layouts.json` v2 + v1 fallback, `800x600`/`1280x800`/`1920x1080`, and `24 pt` font scale.
- [ ] **Step 2:** Update architecture docs for `luracs-ui-theme`, `luracs-ui-kit`, `CommandRegistry`, and Craft workbench; validate all relative Markdown links, balanced code fences, and Mermaid syntax.
- [ ] **Step 3:** Run full verification (`cargo clippy --workspace --all-targets -- -D warnings`, `cargo test -p luracs-ui-theme -p luracs-ui-kit -p luracs-core -p luracs-headless`, `cargo test -p luracs-egui -- --test-threads=4`), commit, and run Pro whole-branch review + fix-all wave.
