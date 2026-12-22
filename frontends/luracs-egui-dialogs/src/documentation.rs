//! Resizable Markdown viewer windows for user documentation and the nuclear
//! data bibliography.

use std::path::{Path, PathBuf};

use craft_theme::{
    Variant,
    variant::{Emphasis, Tone},
};
use craft_ui_contract::contract::{Props as _, Show as _};
use craft_ui_widgets::buttons::Button;
use eframe::egui;
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use walkdir::WalkDir;

use luracs_egui_kit::chrome::{ViewportShell, WindowPolicy};
use luracs_egui_kit::layout::{ScrollMode, SizeSpec, Split, UiMetrics};

/// Resizable Markdown viewer window displaying the nuclear data bibliography.
pub struct BibliographyWindow {
    cached_content: String,
    loaded_path: Option<PathBuf>,
    md_cache: CommonMarkCache,
    /// Whether the bibliography window is currently open.
    pub open: bool,
}

#[derive(Debug, Clone)]
struct DocEntry {
    label: String,
    path: PathBuf,
}

/// Resizable Markdown browser window listing documentation pages in a sidebar.
pub struct DocumentationWindow {
    cached_content: String,
    entries: Vec<DocEntry>,
    loaded_dir: Option<PathBuf>,
    md_cache: CommonMarkCache,
    /// Whether the documentation window is currently open.
    pub open: bool,
    selected_idx: usize,
}

impl BibliographyWindow {
    fn ensure_loaded(&mut self, md_path: &Path) {
        if self.loaded_path.as_deref() == Some(md_path) {
            return;
        }
        self.loaded_path = Some(md_path.to_path_buf());
        self.cached_content = std::fs::read_to_string(md_path)
            .unwrap_or_else(|err| format!("Could not load {}: {err}", md_path.display()));
    }

    /// Creates a closed bibliography viewer window.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cached_content: String::new(),
            loaded_path: None,
            md_cache: CommonMarkCache::default(),
            open: false,
        }
    }

    /// Opens the bibliography viewer window.
    pub const fn open(&mut self) {
        self.open = true;
    }

    /// Renders the bibliography window when open, lazily loading `md_path`.
    pub fn render(&mut self, ui: &egui::Ui, md_path: &Path) {
        if !self.open {
            return;
        }
        self.ensure_loaded(md_path);

        let mut close_from_button = false;
        let outcome = ViewportShell::new(
            "bibliography_window",
            "Bibliography",
            WindowPolicy::Resizable {
                default: [860.0_f32, 620.0_f32],
                min: [640.0_f32, 460.0_f32],
            },
        )
        .show(
            ui,
            |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("bib_content_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        CommonMarkViewer::new().show(ui, &mut self.md_cache, &self.cached_content);
                    });
            },
            |_| {},
            |ui| {
                if Button::new("Close")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    close_from_button = true;
                }
            },
        );

        if outcome.close_requested || close_from_button {
            self.open = false;
        }
    }
}

impl std::fmt::Debug for BibliographyWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BibliographyWindow")
            .field("open", &self.open)
            .field("loaded_path", &self.loaded_path)
            .finish_non_exhaustive()
    }
}

impl Default for BibliographyWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl DocumentationWindow {
    fn ensure_loaded(&mut self, doc_dir: &Path) {
        if self.loaded_dir.as_deref() == Some(doc_dir) {
            return;
        }
        self.loaded_dir = Some(doc_dir.to_path_buf());
        self.entries = collect_doc_entries(doc_dir);
        self.selected_idx = self
            .entries
            .iter()
            .position(|entry| entry.label == "Welcome")
            .unwrap_or(0);
        self.load_selected();
    }

    fn load_selected(&mut self) {
        self.cached_content = self
            .entries
            .get(self.selected_idx)
            .and_then(|entry| std::fs::read_to_string(&entry.path).ok())
            .unwrap_or_else(|| "Documentation file not found.".to_owned());
    }

    /// Creates a closed documentation browser window.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cached_content: String::new(),
            entries: Vec::new(),
            loaded_dir: None,
            md_cache: CommonMarkCache::default(),
            open: false,
            selected_idx: 0,
        }
    }

    /// Opens the documentation browser window.
    pub const fn open(&mut self) {
        self.open = true;
    }

    /// Renders the documentation browser when open, indexing `.md` files under `doc_dir`.
    pub fn render(&mut self, ui: &egui::Ui, doc_dir: &Path) {
        if !self.open {
            return;
        }
        self.ensure_loaded(doc_dir);

        let mut close_from_button = false;
        let outcome = ViewportShell::new(
            "documentation_window",
            "Documentation",
            WindowPolicy::Resizable {
                default: [860.0_f32, 620.0_f32],
                min: [640.0_f32, 460.0_f32],
            },
        )
        .show(
            ui,
            |body_ui| {
                let metrics = UiMetrics::from_ui(body_ui);
                let sidebar_w = metrics.clamp_em(15.0_f32, 160.0_f32, 260.0_f32);
                let mut clicked_idx = None;
                let entries = &self.entries;
                let selected_idx = self.selected_idx;
                let md_cache = &mut self.md_cache;
                let cached_content = &self.cached_content;

                Split::horizontal("doc_win_split")
                    .resizable(true)
                    .pane(
                        SizeSpec::Fixed(sidebar_w),
                        ScrollMode::Vertical,
                        |pane_ui| {
                            for (idx, entry) in entries.iter().enumerate() {
                                if Button::new(entry.label.clone())
                                    .variant(if idx == selected_idx {
                                        Variant::look(Emphasis::Soft, Tone::Accent)
                                    } else {
                                        Variant::GHOST
                                    })
                                    .show(pane_ui)
                                    .clicked()
                                {
                                    clicked_idx = Some(idx);
                                }
                            }
                        },
                    )
                    .pane(
                        SizeSpec::Fill { min: 200.0_f32 },
                        ScrollMode::Vertical,
                        |pane_ui| {
                            CommonMarkViewer::new().show(pane_ui, md_cache, cached_content);
                        },
                    )
                    .show(body_ui);

                if let Some(idx) = clicked_idx {
                    self.selected_idx = idx;
                    self.load_selected();
                }
            },
            |_| {},
            |ui| {
                if Button::new("Close")
                    .variant(Variant::SECONDARY)
                    .show(ui)
                    .clicked()
                {
                    close_from_button = true;
                }
            },
        );

        if outcome.close_requested || close_from_button {
            self.open = false;
        }
    }
}

impl std::fmt::Debug for DocumentationWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DocumentationWindow")
            .field("open", &self.open)
            .field("selected_idx", &self.selected_idx)
            .field("loaded_dir", &self.loaded_dir)
            .finish_non_exhaustive()
    }
}

impl Default for DocumentationWindow {
    fn default() -> Self {
        Self::new()
    }
}

fn collect_doc_entries(doc_dir: &Path) -> Vec<DocEntry> {
    let mut entries = Vec::new();
    for entry in WalkDir::new(doc_dir).into_iter().flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|ext_os| ext_os.to_str()) else {
            continue;
        };
        if !ext.eq_ignore_ascii_case("md") {
            continue;
        }
        let rel = path.strip_prefix(doc_dir).unwrap_or(path);
        let label = rel.with_extension("").to_string_lossy().replace('\\', "/");
        entries.push(DocEntry {
            label,
            path: path.to_path_buf(),
        });
    }
    entries.sort_by(|lhs, rhs| lhs.label.cmp(&rhs.label));
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documentation_and_bibliography_use_resizable_viewport_shell() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable as _;

        let dir = std::env::temp_dir().join("luracs_test_doc_t9");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Welcome.md"), "# Welcome\nHello docs.").unwrap();
        std::fs::write(dir.join("Manual.md"), "# Manual\nUser manual.").unwrap();
        let bib_path = dir.join("bib.md");
        std::fs::write(&bib_path, "# Bibliography\n- Citation A").unwrap();

        // 1. DocumentationWindow: ViewportShell::Resizable (Escape closes) + Split::horizontal sidebar
        let doc_dir = dir.clone();
        let mut doc_harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(860.0_f32, 620.0_f32))
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, win: &mut DocumentationWindow| {
                    win.render(ui, &doc_dir);
                },
                DocumentationWindow::default(),
            );
        doc_harness.state_mut().open();
        doc_harness.run();
        assert!(doc_harness.state().open);

        // Sidebar and content render side by side inside [860, 620]
        let manual_rect = doc_harness.get_by_label("Manual").rect();
        assert!(
            manual_rect.max.x <= 280.0_f32,
            "Sidebar item should stay within left Split pane, got {manual_rect:?}"
        );
        doc_harness.get_by_label("Manual").click();
        doc_harness.run();
        assert!(doc_harness.state().cached_content.contains("User manual."));

        // ViewportShell handles Escape dismissal
        doc_harness.key_press(egui::Key::Escape);
        doc_harness.step();
        assert!(
            !doc_harness.state().open,
            "DocumentationWindow must close on Escape via ViewportShell"
        );

        // 2. BibliographyWindow: ViewportShell::Resizable (Escape closes)
        let mut bib_harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_size(egui::vec2(860.0_f32, 620.0_f32))
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, win: &mut BibliographyWindow| {
                    win.render(ui, &bib_path);
                },
                BibliographyWindow::default(),
            );
        bib_harness.state_mut().open();
        bib_harness.run();
        assert!(bib_harness.state().open);
        bib_harness.key_press(egui::Key::Escape);
        bib_harness.step();
        assert!(
            !bib_harness.state().open,
            "BibliographyWindow must close on Escape via ViewportShell"
        );

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn collect_doc_entries_and_bibliography() {
        let docs = collect_doc_entries(Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../resources/docs/documentation"
        )));
        assert!(docs.iter().any(|entry| entry.label == "Welcome"));
        assert!(
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../resources/docs/bibliography.md"
            ))
            .is_file()
        );
    }

    #[test]
    fn documentation_and_bibliography_windows_kittest() {
        use egui_kittest::Harness;
        use egui_kittest::kittest::Queryable as _;

        let dir = std::env::temp_dir().join("luracs_test_doc_windows");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("Welcome.md"), "# Welcome\nHello **LuRaCs**.").unwrap();
        std::fs::write(dir.join("sub/Guide.md"), "# Guide\nSome details.").unwrap();
        let bib_path = dir.join("bib.md");
        std::fs::write(&bib_path, "# Bibliography\n- Ref 1").unwrap();

        // 1. DocumentationWindow
        let doc_dir = dir.clone();
        let mut harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, win: &mut DocumentationWindow| {
                    win.render(ui, &doc_dir);
                },
                DocumentationWindow::default(),
            );

        harness.run();
        assert!(!harness.state().open);

        harness.state_mut().open();
        harness.run();
        assert!(harness.state().open);
        assert_eq!(harness.state().entries.len(), 3);

        // Select another entry in the tree
        harness.get_by_label("sub/Guide").click();
        harness.run();
        assert!(harness.state().cached_content.contains("Guide"));

        // Close via "Close" button
        harness.get_by_label("Close").click();
        harness.run();
        assert!(!harness.state().open);

        // 2. BibliographyWindow (real file + missing file fallback)
        let mut bib = BibliographyWindow::default();
        bib.ensure_loaded(&dir.join("missing_bib_xyz.md"));
        assert!(bib.cached_content.contains("Could not load"));
        bib.loaded_path = None;

        let mut bib_harness = Harness::builder()
            .with_context_setup(luracs_egui_kit::install_craft_runtime)
            .with_accessibility_check(false)
            .build_ui_state(
                move |ui, win: &mut BibliographyWindow| {
                    win.render(ui, &bib_path);
                },
                bib,
            );
        bib_harness.run();
        bib_harness.state_mut().open();
        bib_harness.run();
        assert!(bib_harness.state().open);
        bib_harness.get_by_label("Close").click();
        bib_harness.run();
        assert!(!bib_harness.state().open);

        drop(std::fs::remove_dir_all(&dir));
    }
}
