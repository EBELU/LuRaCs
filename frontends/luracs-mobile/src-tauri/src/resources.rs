use std::path::{Component, Path, PathBuf};

use luracs_core::settings::{PathOverrides, Paths, Settings};
use luracs_core::theme::ThemeManager;
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

mod bundled {
    include!(concat!(env!("OUT_DIR"), "/bundled_resources.rs"));
}

pub use bundled::{BUNDLED_RESOURCES, BUNDLED_RESOURCES_STAMP};

const STAMP_FILE_NAME: &str = ".bundled_stamp";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocTopicDto {
    pub id: String,
    pub title: String,
    pub category: Option<String>,
}

/// Extracts compile-time bundled `nuclide_data`, `themes`, and `docs` into
/// `<app_data_dir>/resources`, skipping disk writes on warm starts when the
/// `.bundled_stamp` file matches [`BUNDLED_RESOURCES_STAMP`] and key sentinel
/// directories exist.
pub fn extract_bundled_resources(app_data_dir: &Path) -> std::io::Result<PathBuf> {
    let resources_dir = app_data_dir.join("resources");
    std::fs::create_dir_all(&resources_dir)?;

    let stamp_path = resources_dir.join(STAMP_FILE_NAME);
    let warm_valid = std::fs::read_to_string(&stamp_path)
        .map(|s| s.trim() == BUNDLED_RESOURCES_STAMP)
        .unwrap_or(false)
        && resources_dir.join("nuclide_data").is_dir()
        && resources_dir.join("themes").is_dir()
        && resources_dir.join("docs").join("bibliography.md").is_file();

    if warm_valid {
        tracing::debug!(
            dir = %resources_dir.display(),
            stamp = BUNDLED_RESOURCES_STAMP,
            "Bundled resources already up-to-date; skipping extraction"
        );
        return Ok(resources_dir);
    }

    for &(rel_path, bytes) in BUNDLED_RESOURCES {
        let mut target = resources_dir.clone();
        for part in rel_path.split('/') {
            if part.is_empty() || part == "." || part == ".." {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("invalid bundled resource relative path: {rel_path}"),
                ));
            }
            target.push(part);
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, bytes)?;
    }

    std::fs::write(&stamp_path, BUNDLED_RESOURCES_STAMP)?;
    tracing::info!(
        dir = %resources_dir.display(),
        files = BUNDLED_RESOURCES.len(),
        stamp = BUNDLED_RESOURCES_STAMP,
        "Extracted bundled mobile resources"
    );
    Ok(resources_dir)
}

/// Constructs [`Settings`] rooted at `app_data_dir` via [`Paths::with_overrides`]
/// so `nuclide_data`, `themes`, `docs/documentation`, `docs/bibliography.md`,
/// `config/settings.json`, and `data/*_library` all resolve deterministically on
/// both Android and desktop Linux via `std::fs`.
pub fn build_mobile_settings(app_data_dir: &Path) -> Result<Settings, String> {
    extract_bundled_resources(app_data_dir)
        .map_err(|e| format!("failed to extract bundled resources: {e}"))?;

    let config_dir = app_data_dir.join("config");
    let data_dir = app_data_dir.join("data");
    std::fs::create_dir_all(&config_dir)
        .map_err(|e| format!("failed to create mobile config dir: {e}"))?;
    std::fs::create_dir_all(&data_dir)
        .map_err(|e| format!("failed to create mobile data dir: {e}"))?;

    let paths = Paths::with_overrides(
        PathOverrides::new()
            .base(app_data_dir.to_path_buf())
            .config(config_dir)
            .appdata(data_dir)
            .last_opened_dir(app_data_dir.to_path_buf()),
    )
    .map_err(|e| format!("failed to configure mobile paths: {e}"))?;

    for lib_dir in [
        &paths.spectrum_library,
        &paths.spectrogram_library,
        &paths.roi_library,
        &paths.datalog_library,
        &paths.unique_instrument_library,
        &paths.generic_instrument_library,
        &paths.third_party_drivers_library,
    ] {
        std::fs::create_dir_all(lib_dir)
            .map_err(|e| format!("failed to create library dir {}: {e}", lib_dir.display()))?;
    }

    let mut settings = Settings::builder()
        .headless(true)
        .paths(paths)
        .load_from_disk(true)
        .build()
        .map_err(|e| format!("failed to build mobile settings: {e}"))?;
    drop(settings.drain_events());
    Ok(settings)
}

/// Initializes [`ThemeManager`] from [`Settings`], syncing `s.theme.name` if
/// fallback occurred and draining initial construction events.
pub fn theme_manager_from_settings(settings: &mut Settings) -> ThemeManager {
    let mut tm = ThemeManager::new(
        settings.paths.themes.clone(),
        settings.paths.config.join("themes"),
        Some(&settings.theme.name),
    );
    let resolved_name = tm.current_name().to_string();
    if settings.theme.name != resolved_name {
        settings.theme.name = resolved_name;
    }
    drop(tm.drain_events());
    tm
}

/// Discovers Markdown documentation topics under `doc_dir` (`resources/docs/documentation`),
/// placing `"Welcome"` first when present and sorting remaining topics alphabetically.
pub fn list_doc_topics_from_dir(doc_dir: &Path) -> Vec<DocTopicDto> {
    let mut topics = Vec::new();
    if !doc_dir.is_dir() {
        return topics;
    }

    for entry in WalkDir::new(doc_dir).into_iter().flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !ext.eq_ignore_ascii_case("md") {
            continue;
        }
        let rel = path.strip_prefix(doc_dir).unwrap_or(path);
        let id = rel.with_extension("").to_string_lossy().replace('\\', "/");
        if id.is_empty() {
            continue;
        }
        let (category, leaf) = match id.rsplit_once('/') {
            Some((cat, name)) => (Some(cat.to_string()), format!("{cat} / {name}")),
            None => (None, id.clone()),
        };
        topics.push(DocTopicDto {
            id,
            title: leaf,
            category,
        });
    }

    topics.sort_by(|a, b| match (a.id == "Welcome", b.id == "Welcome") {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.id.cmp(&b.id),
    });
    topics
}

/// Reads a Markdown documentation topic (`"Welcome"`, `"Interface/Spectrum"`, etc.)
/// safely under `doc_dir`, rejecting path traversal attempts.
pub fn read_doc_markdown_from_dir(doc_dir: &Path, topic: &str) -> Result<String, String> {
    let trimmed = topic.trim().trim_start_matches('/');
    let without_ext = trimmed
        .strip_suffix(".md")
        .or_else(|| trimmed.strip_suffix(".MD"))
        .unwrap_or(trimmed);

    if without_ext.is_empty() || without_ext.contains('\\') || without_ext.contains('\0') {
        return Err("invalid documentation topic".to_string());
    }

    let rel = Path::new(without_ext);
    let mut target = doc_dir.to_path_buf();
    let mut has_normal = false;
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                target.push(seg);
                has_normal = true;
            }
            _ => return Err("invalid documentation topic path".to_string()),
        }
    }
    if !has_normal {
        return Err("empty documentation topic path".to_string());
    }
    target.set_extension("md");

    std::fs::read_to_string(&target)
        .map_err(|e| format!("failed to read documentation topic '{without_ext}': {e}"))
}

pub fn read_bibliography_file(bib_path: &Path) -> Result<String, String> {
    std::fs::read_to_string(bib_path)
        .map_err(|e| format!("failed to read bibliography {}: {e}", bib_path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use luracs_core::NuclideLibrary;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_test_dir(tag: &str) -> PathBuf {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "luracs_mobile_resources_test_{tag}_{}_{id}",
            std::process::id()
        ));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn bundled_resources_extract_all_nuclides_themes_and_docs_and_skip_on_warm_start() {
        let dir = temp_test_dir("extract");
        assert!(!BUNDLED_RESOURCES.is_empty());

        let mut settings = build_mobile_settings(&dir).expect("build_mobile_settings");

        // 1. NuclideLibrary loads all 44 bundled nuclides (41 photon-emitting) via std::fs.
        let nuclide_lib = NuclideLibrary::load_from_dir(&settings.paths.nuclide_data)
            .expect("load NuclideLibrary from extracted resources");
        assert_eq!(
            nuclide_lib.sorted_nuclide_ids(false).len(),
            44,
            "expected all 44 bundled nuclide JSON records"
        );
        assert_eq!(
            nuclide_lib.sorted_nuclide_ids(true).len(),
            41,
            "expected all 41 photon-emitting nuclides"
        );
        assert!(nuclide_lib.get_nuclide_by_name("Cs-137").is_some());
        assert!(nuclide_lib.get_nuclide_by_name("Co-60").is_some());
        assert!(nuclide_lib.get_nuclide_by_name("U-238").is_some());

        // 2. ThemeManager loads built-in and extracted theme files cleanly.
        let tm = theme_manager_from_settings(&mut settings);
        assert!(
            tm.registry().len() >= 6,
            "expected built-in + extracted themes, got {}",
            tm.registry().len()
        );

        // 3. Documentation topics & bibliography load via std::fs and reject traversal.
        let topics = list_doc_topics_from_dir(&settings.paths.documentation_dir);
        assert!(
            !topics.is_empty(),
            "expected extracted documentation topics"
        );
        assert_eq!(topics[0].id, "Welcome");

        let welcome_md = read_doc_markdown_from_dir(&settings.paths.documentation_dir, "Welcome")
            .expect("read Welcome.md");
        assert!(!welcome_md.trim().is_empty());

        if topics.iter().any(|t| t.id == "Interface/Spectrum") {
            let nested_md = read_doc_markdown_from_dir(
                &settings.paths.documentation_dir,
                "Interface/Spectrum.md",
            )
            .expect("read nested Interface/Spectrum.md");
            assert!(!nested_md.trim().is_empty());
        }

        assert!(
            read_doc_markdown_from_dir(&settings.paths.documentation_dir, "../bibliography")
                .is_err(),
            "path traversal must be rejected"
        );

        let bib_md =
            read_bibliography_file(&settings.paths.bibliography).expect("read bibliography.md");
        assert!(!bib_md.trim().is_empty());

        // 4. Warm-start stamp check skips overwriting existing files when stamp matches.
        let sentinel_file = settings.paths.bibliography.clone();
        std::fs::write(&sentinel_file, "WARM_START_SENTINEL").expect("write sentinel");
        extract_bundled_resources(&dir).expect("warm extract_bundled_resources");
        assert_eq!(
            std::fs::read_to_string(&sentinel_file).expect("read sentinel"),
            "WARM_START_SENTINEL",
            "warm start with matching stamp should skip re-writing files"
        );

        // Changing stamp forces clean re-extraction.
        std::fs::write(dir.join("resources").join(STAMP_FILE_NAME), "stale-stamp")
            .expect("corrupt stamp");
        extract_bundled_resources(&dir).expect("cold re-extract");
        assert_ne!(
            std::fs::read_to_string(&sentinel_file).expect("read restored bibliography"),
            "WARM_START_SENTINEL"
        );

        drop(std::fs::remove_dir_all(&dir));
    }
}
