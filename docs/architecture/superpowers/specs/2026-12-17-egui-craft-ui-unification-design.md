# Design: Unified `craft-ui-widgets` Visual Standard Across `luracs-egui`

## Intent & Why

After migrating `luracs-egui`'s docking shell, menus, modals, theme, and dropdowns onto `craft-libs`, ~268 individual interactive controls across screens, tabs, and secondary windows still call raw `egui` widgets (`ui.button`, `egui::Button::new`, `ui.small_button`, `ui.checkbox`, `ui.radio_value`, `ui.selectable_label`, `ui.toggle_value`, `egui::TextEdit::singleline`, `egui::Slider`, `egui::ProgressBar`), alongside bespoke tab strips, log viewers, empty states, and tables.

This produces visible visual and behavioral fragmentation — e.g., boxy 4 px `egui` buttons (`Clear ROIs`, `ROI Info`, `Export to CSV`, `Reset Zoom`) sitting next to Craft pill buttons (`Import Spectrum…`, `Open Data Library`, `Start`), mismatched heights/hover states/disabled contrast, and inconsistent keyboard/AccessKit contracts.

**Rule going forward:** `luracs-egui` must **not** use raw `egui` interactive controls anywhere `craft-ui-widgets` / `craft-ui-panels` provides an equivalent. Raw `egui` is restricted to layout containers and domain canvas/plot integrations (`rsplot`, `walkers`, `egui_commonmark`, `egui_histogram_lut`). All interactive controls use direct `craft-ui-widgets` calls (no new wrapper functions).

## Goals, Non-Goals & Anti-Goals

### Goals
- Unify **100%** of buttons, toggles, checkboxes, radios, single-line and multiline text fields, sliders, and progress bars across `frontends/luracs-egui` onto direct `craft-ui-widgets` calls using **Craft's default pill button shape** (no wrapper functions).
- Enforce a single semantic visual hierarchy across all screens, tabs, toolbars, modals, and secondary windows.
- Upgrade high-level views onto their native `craft-ui-widgets` counterparts:
  - `SystemLogTab` → `craft_ui_widgets::list::EventLog`
  - `SpectrumScreen` tabbed spectrum bar → `craft_ui_widgets::tabs::DocumentTabs`
  - Empty states (`No spectra loaded`, `No ROIs`, `No selection`, etc.) → `craft_ui_widgets::notices::Notice` (`EmptyStateLook`)
  - Data tables (`SpectrumRoisTab`, `SpectrogramRoisTab`, `SpectrumInfoTab`, `DataLibraryWindow`, `DetectorsTab`, `PeakFeaturesWindow`) → `craft_ui_widgets::table::Table`
- Add an automated regression guard (`frontends/luracs-egui/tests/no_raw_egui_controls.rs`) preventing new raw `egui` interactive control calls from re-entering `frontends/luracs-egui/src/`.

### Non-Goals
- Replacing scientific/domain renderers (`rsplot`, `walkers`, `egui_commonmark`, `egui_histogram_lut`).
- Changing backend `luracs-core` / `luracs-io` / `luracs-numerics` / `luracs-clients` behavior or `luracs-mobile` UI.
- Changing Craft's pill button geometry (user explicitly chose Craft's default pill shape).

### Anti-Goals
- Introducing a new heavy wrapper layer that hides `craft-ui-widgets` props or re-implements Craft painting in raw `egui`.
- Breaking existing `egui_kittest` accessibility labels, keyboard shortcuts, or `layout_regression` invariants.

## Constraints & Craft Gaps (Resolved)

- **Compiler & Doc Gate:** Zero `clippy` warnings (`-- -D warnings`), zero `missing_docs`, zero `cargo doc` warnings, all unit tests (`--lib`), `layout_regression`, `no_raw_egui_controls`, and doctests passing after every phase.
- **Zero Craft Gaps Remaining:** During implementation, the 3 multiline remarks/notes call sites previously identified as a potential `egui::TextEdit::multiline` gap were migrated directly onto `craft_ui_widgets::text::TextField::lines().wraps()`. All interactive controls are now direct `craft-ui-widgets` calls with no wrapper functions and **0 Craft gaps remaining**.

## Approaches Considered

1. **Approach 1 — Full Control Unification Only (268 control sites):** Replace all raw `egui` buttons, toggles, checkboxes, radios, text fields, sliders, and progress bars with `craft-ui-widgets`, leaving higher-level views (`SystemLogTab`, `SpectrumScreen` tabs, tables) untouched.
   - *Trade-off:* Lower churn, but leaves bespoke tables, tab strips, and log lists visually drifting from Craft.
2. **Approach 2 — Buttons & Toggles First, Form Controls Later:** Split controls into two separate efforts.
   - *Trade-off:* Leaves raw `egui` checkboxes and text inputs clashing next to Craft buttons in the interim.
3. **Approach 3 (Selected by User) — Full Control Unification + High-Level Craft Views:** Everything in Approach 1 **plus** migrating `SystemLogTab` (`EventLog`), `SpectrumScreen` tabs (`DocumentTabs`), empty states (`Notice` with `EmptyStateLook`), and data tables (`table::Table`), using **Craft's default pill shape** for all buttons.
   - *Why selected:* Achieves a single cohesive visual standard across the entire desktop GUI with zero leftover bespoke chrome.

## Unified Visual & Semantic Control Standard

### 1. Buttons & Toggles (`craft_ui_widgets::buttons::Button` — Default Pill Shape)

| Semantic Role | Craft Variant | Where Used |
| --- | --- | --- |
| **Primary CTA** | `Variant::PRIMARY` | Single primary action per view/dialog (`Import Spectrum…`, `Save`, `Apply`, `Connect`, `Start`, `Fit`, `Run`) |
| **Secondary Action** | `Variant::SECONDARY` | Standard toolbar & panel actions (`Reset Zoom`, `Unlock y-axis`, `Add ROI`, `ROI Info`, `Export to CSV`, `Open Data Library`, `Cancel`) |
| **Destructive (Toolbar)** | `Variant::look(Emphasis::Soft, Tone::Bad)` | Destructive non-modal actions (`Clear ROIs`, `Delete`, `Disconnect`, `Stop` acquisition) |
| **Destructive (Confirm Modal)** | `Variant::DANGER` | Final confirmation inside `Dialog` (`Delete`, `Clear`, `Quit`) |
| **Toolbar Toggle (Active / Inactive)** | `Variant::look(Emphasis::Soft, Tone::Accent)` / `Variant::GHOST` | Stateful toggles (`Log`, `CPS`, `Cursor`, `Background`, filter chips) replacing `ui.selectable_label` & `ui.toggle_value` |
| **Icon-Only Action** | `craft_ui_widgets::buttons::IconButton` | Activity rail, compact toolbar icon triggers, search trigger |

### 2. Form & Display Controls

| Control Type | Craft Component | Notes |
| --- | --- | --- |
| Checkboxes (56 sites) | `craft_ui_widgets::choice::Checkbox` | Bound via `Bind::bound(&mut bool)` with accessible label |
| Radio choices (11 sites) | `craft_ui_widgets::choice::RadioGroup` / `Radio` | Replaces `ui.radio_value` & `ui.radio` |
| Single-line text inputs (20 sites) | `craft_ui_widgets::text::TextField` | Replaces `egui::TextEdit::singleline` |
| Multiline text inputs (3 sites — resolved) | `craft_ui_widgets::text::TextField::lines().wraps()` | Eliminated the multiline Craft gap (0 Craft gaps remain); replaces `egui::TextEdit::multiline` directly |
| Sliders (2 sites) | `craft_ui_widgets::value_drag::Slider` | Replaces `egui::Slider::new` |
| Progress bars (2 sites) | `craft_ui_widgets::display::Progress` | Replaces `egui::ProgressBar::new` |
| Dropdowns & Numbers | `craft_ui_widgets::pickers::Select`, `text::NumberField` | Already migrated (Step 3) |

### 3. High-Level Craft Views

| LuRaCs View | Craft Component | Scope |
| --- | --- | --- |
| `gui/tabs/system_log.rs` | `craft_ui_widgets::list::EventLog` | Map `LogBuffer` entries → `LogEvent` / `EventLevel`; inherit Craft filtering, level counts, and styling |
| `gui/screens/plot.rs` (tabbed mode) | `craft_ui_widgets::tabs::DocumentTabs` | Replace manual `ScrollArea` tab buttons with `DocumentTab<String>` + close buttons |
| Empty states (`plot.rs`, `inspector.rs`, `spectrum_rois.rs`, etc.) | `craft_ui_widgets::notices::Notice` (`EmptyStateLook`) | Unified centered empty-state cards with primary/secondary actions |
| Data tables (`spectrum_rois.rs`, `spectrogram_rois.rs`, `spectrum_info.rs`, `data_library/tabs.rs`, `detectors.rs`, `peak_features.rs`) | `craft_ui_widgets::table::Table` | Unified column headers, sorting, row selection, and alternating/hover fills |

## Phased Delivery Order (Left to Implementation Plan)

1. **Phase A — Buttons & Toggles (177 sites):** Migrate all `ui.button`, `egui::Button::new`, `ui.small_button`, `ui.selectable_label`, and `ui.toggle_value` across `screens/`, `tabs/`, `windows/`, `widgets/`, and `workbench/` onto `craft_ui_widgets::buttons::Button` using the semantic table above.
2. **Phase B — Checkboxes, Radios, TextFields, Sliders & Progress (94 sites):** Migrate all remaining raw `egui` form/display controls directly onto `craft-ui-widgets` (including the 3 multiline remarks/notes sites via `craft_ui_widgets::text::TextField::lines().wraps()`, leaving 0 Craft gaps and no wrapper functions).
3. **Phase C — High-Level Craft Views (`EventLog`, `DocumentTabs`, `Notice` Empty States):** Migrate `SystemLogTab`, `SpectrumScreen` tabbed mode, and empty-state cards.
4. **Phase D — Data Tables (`craft_ui_widgets::table::Table`):** Migrate the 6 tabular views onto `table::Table` and retire bespoke `table_sort.rs` header chrome where superseded.
5. **Phase E — Regression Guard & Final Verification:** Add `frontends/luracs-egui/tests/no_raw_egui_controls.rs` asserting zero raw `egui` interactive control calls remain in non-test `frontends/luracs-egui/src/` code (including `TextEdit::multiline` and `ui.text_edit_*`), sync architecture docs, and run the full test/clippy/rustdoc gate.
