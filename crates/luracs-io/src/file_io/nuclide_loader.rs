//! Loader for [`CustomNuclide`] override records from ENSDF-style JSON files.
//!
//! Emissions within `np.isclose` tolerance (`rtol = 1e-5`, `atol = 1e-8`) of
//! 511 keV are normalized to [`EmissionKind::Annihilation`] while retaining the
//! source nuclide as `parent_nuclide`. Missing `"Emissions"` arrays default to
//! empty.

use std::path::{Path, PathBuf};

use iridium::{Element, EmissionKind, NuclideId, Uncertain};
use luracs_numerics::Quantity;
use serde_json::Value;
use thiserror::Error;

use luracs_domain::{CustomNuclide, Emission, kev, percent};

/// Errors returned while locating or decoding nuclide override JSON files.
#[derive(Debug, Error)]
pub enum NuclideLoadError {
    /// Glob pattern syntax error (such as an unclosed `[` character class).
    #[error("invalid glob pattern: {0}")]
    Glob(String),

    /// Element symbol or English name could not be resolved to an [`Element`].
    #[error("invalid element symbol {symbol:?} in {path}")]
    InvalidElement {
        /// Path of the JSON file.
        path: PathBuf,
        /// Raw element string that failed lookup.
        symbol: String,
    },

    /// Nuclide identifier could not be parsed into a [`NuclideId`].
    #[error("invalid nuclide identifier {id:?} in {path}")]
    InvalidNuclide {
        /// Raw nuclide string that failed parsing.
        id: String,
        /// Path of the JSON file.
        path: PathBuf,
    },

    /// Field value had the right JSON type but violated domain constraints (e.g. wrong array arity).
    #[error("invalid value for {field:?} in {path}: {reason}")]
    InvalidValue {
        /// Name or path of the JSON field.
        field: &'static str,
        /// Path of the JSON file.
        path: PathBuf,
        /// Explanation of why the value was rejected.
        reason: String,
    },

    /// Filesystem I/O error while reading a nuclide JSON file.
    #[error("I/O error reading {path}: {source}")]
    Io {
        /// Path of the file that could not be read.
        path: PathBuf,
        /// Underlying OS I/O error.
        source: std::io::Error,
    },

    /// JSON syntax error while deserializing a nuclide file.
    #[error("JSON parse error in {path}: {source}")]
    Json {
        /// Path of the malformed JSON file.
        path: PathBuf,
        /// Underlying `serde_json` error.
        source: serde_json::Error,
    },

    /// Required JSON key was absent.
    #[error("missing field {field:?} in {path}")]
    MissingField {
        /// Name of the missing JSON field.
        field: &'static str,
        /// Path of the JSON file.
        path: PathBuf,
    },

    /// JSON field had a different value type than expected.
    #[error("field {field:?} has unexpected JSON type {actual} in {path}")]
    WrongType {
        /// Actual JSON type name encountered.
        actual: &'static str,
        /// Name or path of the JSON field.
        field: &'static str,
        /// Path of the JSON file.
        path: PathBuf,
    },
}

/// Convenience result alias for nuclide JSON loading operations.
pub type NuclideLoadResult<T> = Result<T, NuclideLoadError>;

fn get_f64(value: &Value, field: &'static str, path: &Path) -> NuclideLoadResult<f64> {
    match value.get(field) {
        Some(Value::Number(num)) => num.as_f64().ok_or_else(|| NuclideLoadError::InvalidValue {
            path: path.to_path_buf(),
            field,
            reason: format!("number {num} is not representable as f64"),
        }),
        Some(other) => Err(NuclideLoadError::WrongType {
            path: path.to_path_buf(),
            field,
            actual: type_name(other),
        }),
        None => Err(NuclideLoadError::MissingField {
            path: path.to_path_buf(),
            field,
        }),
    }
}

fn get_pair(value: &Value, field: &'static str, path: &Path) -> NuclideLoadResult<(f64, f64)> {
    let arr = match value.get(field) {
        Some(Value::Array(items)) => items,
        Some(other) => {
            return Err(NuclideLoadError::WrongType {
                path: path.to_path_buf(),
                field,
                actual: type_name(other),
            });
        }
        None => {
            return Err(NuclideLoadError::MissingField {
                path: path.to_path_buf(),
                field,
            });
        }
    };
    let [first, second] = arr.as_slice() else {
        return Err(NuclideLoadError::InvalidValue {
            path: path.to_path_buf(),
            field,
            reason: format!("expected 2 elements, got {}", arr.len()),
        });
    };
    let mean = first.as_f64().ok_or_else(|| NuclideLoadError::WrongType {
        path: path.to_path_buf(),
        field,
        actual: type_name(first),
    })?;
    let std_dev = second.as_f64().ok_or_else(|| NuclideLoadError::WrongType {
        path: path.to_path_buf(),
        field,
        actual: type_name(second),
    })?;
    Ok((mean, std_dev))
}

fn get_str<'val>(
    value: &'val Value,
    field: &'static str,
    path: &Path,
) -> NuclideLoadResult<&'val str> {
    match value.get(field) {
        Some(Value::String(text)) => Ok(text.as_str()),
        Some(other) => Err(NuclideLoadError::WrongType {
            path: path.to_path_buf(),
            field,
            actual: type_name(other),
        }),
        None => Err(NuclideLoadError::MissingField {
            path: path.to_path_buf(),
            field,
        }),
    }
}

// NOTE: Matches NumPy `isclose(e, 511.0, rtol=1e-5, atol=1e-8)` tolerance (~5.11 eV).
fn is_annihilation_energy(energy_kev: f64) -> bool {
    const RTOL: f64 = 1.0e-5_f64;
    const ATOL: f64 = 1.0e-8_f64;
    (energy_kev - 511.0_f64).abs() <= RTOL.mul_add(511.0_f64, ATOL)
}

/// Loads every JSON nuclide override file matching the glob `pattern`.
///
/// # Errors
///
/// Returns [`NuclideLoadError::Glob`] if `pattern` is invalid, or any I/O,
/// JSON, or schema validation error from [`nuclide_from_file`].
pub fn load_nuclide_data(pattern: &str) -> NuclideLoadResult<Vec<CustomNuclide>> {
    let paths = match_glob_paths(pattern).map_err(NuclideLoadError::Glob)?;
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        out.push(nuclide_from_file(&path)?);
    }
    Ok(out)
}

fn lookup_element(symbol_or_name: &str) -> Option<Element> {
    Element::from_name_or_symbol(symbol_or_name)
}

/// Matches files in a directory using a filename wildcard pattern (`*` and `?`).
///
/// Returns sorted matching paths, or an empty vector if the target directory
/// does not exist.
///
/// # Errors
///
/// Returns `Err` if `pattern` contains an unclosed `[` character class.
pub fn match_glob_paths(pattern: &str) -> Result<Vec<PathBuf>, String> {
    if pattern.contains('[') && !pattern.contains(']') {
        return Err(format!("unclosed character class in pattern {pattern:?}"));
    }
    let path = Path::new(pattern);
    let Some(file_pat) = path.file_name().and_then(|file_name| file_name.to_str()) else {
        return Ok(Vec::new());
    };
    if !file_pat.contains('*') && !file_pat.contains('?') {
        return Ok(if path.exists() {
            vec![path.to_path_buf()]
        } else {
            Vec::new()
        });
    }
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    let mut matched: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|candidate| {
            candidate
                .file_name()
                .and_then(|file_name| file_name.to_str())
                .is_some_and(|name| wildcard_match(file_pat, name))
        })
        .collect();
    matched.sort();
    Ok(matched)
}

fn missing_or_wrong(value: &Value, field: &'static str, path: &Path) -> NuclideLoadError {
    value.get(field).map_or_else(
        || NuclideLoadError::MissingField {
            path: path.to_path_buf(),
            field,
        },
        |other| NuclideLoadError::WrongType {
            path: path.to_path_buf(),
            field,
            actual: type_name(other),
        },
    )
}

/// Reads and decodes a single ENSDF-style nuclide override JSON file.
///
/// # Errors
///
/// Returns [`NuclideLoadError::Io`] if `path` cannot be read,
/// [`NuclideLoadError::Json`] if the file is not valid JSON, or a validation
/// error from [`nuclide_from_json`].
pub fn nuclide_from_file(path: &Path) -> NuclideLoadResult<CustomNuclide> {
    let text = std::fs::read_to_string(path).map_err(|source| NuclideLoadError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let value: Value = serde_json::from_str(&text).map_err(|source| NuclideLoadError::Json {
        path: path.to_path_buf(),
        source,
    })?;
    nuclide_from_json(&value, path)
}

/// Decodes a [`CustomNuclide`] from a parsed JSON [`Value`].
///
/// `path` is used solely to populate diagnostic context in returned errors.
///
/// # Errors
///
/// Returns [`NuclideLoadError::MissingField`], [`NuclideLoadError::WrongType`],
/// [`NuclideLoadError::InvalidValue`], [`NuclideLoadError::InvalidNuclide`], or
/// [`NuclideLoadError::InvalidElement`] if required fields or nested entries
/// fail schema validation.
pub fn nuclide_from_json(data: &Value, path: &Path) -> NuclideLoadResult<CustomNuclide> {
    let nuclide_name = get_str(data, "Nuclide", path)?;
    let nuclide_id = NuclideId::from_name(nuclide_name).map_err(|_parse_err| {
        NuclideLoadError::InvalidNuclide {
            path: path.to_path_buf(),
            id: nuclide_name.to_owned(),
        }
    })?;

    let element_str = get_str(data, "Element", path)?;
    let element: Element =
        lookup_element(element_str).ok_or_else(|| NuclideLoadError::InvalidElement {
            path: path.to_path_buf(),
            symbol: element_str.to_owned(),
        })?;

    let citation_ref = get_str(data, "citation_ref", path)?.to_owned();

    let (hl_mean, hl_err) = get_pair(data, "Half-life (s)", path)?;
    let half_life_s = Uncertain::new(hl_mean, hl_err);

    let (sa_mean, sa_err) = get_pair(data, "Specific activity (Bq/g)", path)?;
    let specific_activity_bq_per_g = Uncertain::new(sa_mean, sa_err);

    // Daughters: each entry is [decay_mode, daughter_name, branching].
    let daughters_arr = data
        .get("Daughters")
        .and_then(Value::as_array)
        .ok_or_else(|| missing_or_wrong(data, "Daughters", path))?;

    let mut daughters: Vec<(NuclideId, String, f64)> = Vec::with_capacity(daughters_arr.len());
    for entry in daughters_arr {
        let arr = entry
            .as_array()
            .ok_or_else(|| NuclideLoadError::WrongType {
                path: path.to_path_buf(),
                field: "Daughters[*]",
                actual: type_name(entry),
            })?;
        let [mode_val, daughter_val, branch_val, ..] = arr.as_slice() else {
            return Err(NuclideLoadError::InvalidValue {
                path: path.to_path_buf(),
                field: "Daughters[*]",
                reason: format!("expected at least 3 elements, got {}", arr.len()),
            });
        };

        let decay_mode = mode_val
            .as_str()
            .ok_or_else(|| NuclideLoadError::WrongType {
                path: path.to_path_buf(),
                field: "Daughters[*][0]",
                actual: type_name(mode_val),
            })?
            .to_owned();

        let daughter_name = daughter_val
            .as_str()
            .ok_or_else(|| NuclideLoadError::WrongType {
                path: path.to_path_buf(),
                field: "Daughters[*][1]",
                actual: type_name(daughter_val),
            })?;
        let daughter_id = NuclideId::from_name(daughter_name).map_err(|_parse_err| {
            NuclideLoadError::InvalidNuclide {
                path: path.to_path_buf(),
                id: daughter_name.to_owned(),
            }
        })?;
        let branching = branch_val
            .as_f64()
            .ok_or_else(|| NuclideLoadError::WrongType {
                path: path.to_path_buf(),
                field: "Daughters[*][2]",
                actual: type_name(branch_val),
            })?;
        daughters.push((daughter_id, decay_mode, branching));
    }

    // Emissions may be absent, matching Python's `.get("Emissions", [])`.
    let emissions: Vec<Emission> = match data.get("Emissions") {
        Some(Value::Array(arr)) => arr
            .iter()
            .map(|entry| parse_emission(entry, nuclide_id, path))
            .collect::<NuclideLoadResult<_>>()?,
        Some(other) => {
            return Err(NuclideLoadError::WrongType {
                path: path.to_path_buf(),
                field: "Emissions",
                actual: type_name(other),
            });
        }
        None => Vec::new(),
    };

    Ok(CustomNuclide {
        nuclide: nuclide_id,
        element,
        daughters,
        half_life_s,
        specific_activity_bq_per_g,
        citation_ref,
        emissions,
    })
}

fn parse_emission(entry: &Value, parent: NuclideId, path: &Path) -> NuclideLoadResult<Emission> {
    let energy = get_f64(entry, "Energy (keV)", path)?;
    let energy_err = get_f64(entry, "Energy error (keV)", path)?;
    let intensity = get_f64(entry, "I (%)", path)?;
    let intensity_err = get_f64(entry, "I error (%)", path)?;
    let raw_type = get_str(entry, "Type", path)?;
    let _raw_origin = get_str(entry, "Origin", path)?;

    // NOTE: Emissions near 511 keV are always classified as annihilation lines
    // regardless of the JSON `"Type"` tag, while keeping `parent_nuclide` set.
    let r#type = if is_annihilation_energy(energy) {
        Some(EmissionKind::Annihilation)
    } else {
        EmissionKind::parse(raw_type)
    };

    Ok(Emission {
        parent_nuclide: Some(parent),
        energy_kev: Some(Quantity::new(energy, energy_err, kev())),
        intensity_percent: Some(Quantity::new(intensity, intensity_err, percent())),
        r#type,
    })
}

const fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn wildcard_match(pat: &str, text: &str) -> bool {
    let pat_chars: Vec<char> = pat.chars().collect();
    let text_chars: Vec<char> = text.chars().collect();
    let (mut pat_idx, mut text_idx) = (0_usize, 0_usize);
    let (mut star, mut match_ti) = (None, 0_usize);
    while let Some(&tch) = text_chars.get(text_idx) {
        if let Some(&pch) = pat_chars.get(pat_idx)
            && (pch == '?' || pch == tch)
        {
            pat_idx = pat_idx.saturating_add(1);
            text_idx = text_idx.saturating_add(1);
        } else if pat_chars.get(pat_idx) == Some(&'*') {
            star = Some(pat_idx);
            match_ti = text_idx;
            pat_idx = pat_idx.saturating_add(1);
        } else if let Some(star_pos) = star {
            pat_idx = star_pos.saturating_add(1);
            match_ti = match_ti.saturating_add(1);
            text_idx = match_ti;
        } else {
            return false;
        }
    }
    while pat_chars.get(pat_idx) == Some(&'*') {
        pat_idx = pat_idx.saturating_add(1);
    }
    pat_idx == pat_chars.len()
}

#[cfg(test)]
mod tests {
    mod prop_tests {
        use super::super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn prop_wildcard_match_invariants(
                prefix in "[a-z0-9]{0,6}",
                mid in "[a-z0-9]{0,6}",
                suffix in "[a-z0-9]{0,6}",
            ) {
                let text = format!("{prefix}{mid}{suffix}");
                // Exact literal always matches itself
                prop_assert!(wildcard_match(&text, &text));
                // Star matches any middle segment
                let pat = format!("{prefix}*{suffix}");
                prop_assert!(wildcard_match(&pat, &text));
                // Pure star matches anything
                prop_assert!(wildcard_match("*", &text));
                // Question marks matching length always match
                let qmarks: String = std::iter::repeat_n('?', text.len()).collect();
                prop_assert!(wildcard_match(&qmarks, &text));
            }

            #[test]
            fn prop_wildcard_match_never_panics(pat in ".*", text in ".*") {
                let _ = wildcard_match(&pat, &text);
            }
        }
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn load_nuclide_data_and_file_errors() {
        let test_path = Path::new("test.json");
        let nuc = nuclide_from_json(&valid_nuclide_json(), test_path).unwrap();
        assert_eq!(nuc.emissions.len(), 9);
        assert_eq!(
            nuc.emissions.get(1).and_then(|em| em.r#type),
            Some(EmissionKind::Annihilation)
        );
        assert_eq!(nuc.emissions.get(8).and_then(|em| em.r#type), None);

        // Missing Emissions -> empty vec
        let mut no_em = valid_nuclide_json();
        no_em.as_object_mut().unwrap().remove("Emissions");
        assert_eq!(
            nuclide_from_json(&no_em, test_path).unwrap().emissions,
            Vec::new()
        );

        // Temp JSON file load + glob error
        let dir = std::env::temp_dir().join("luracs_test_nuclide_loader");
        std::fs::create_dir_all(&dir).unwrap();
        let valid_file = dir.join("Cs-137.json");
        std::fs::write(&valid_file, valid_nuclide_json().to_string()).unwrap();
        let all = load_nuclide_data(valid_file.to_str().unwrap()).unwrap();
        assert_eq!(all.len(), 1);
        assert!(matches!(
            load_nuclide_data("[invalid"),
            Err(NuclideLoadError::Glob(_))
        ));

        // File I/O and JSON parse errors
        let missing = Path::new("/tmp/does_not_exist_nuclide_xyz.json");
        assert!(matches!(
            nuclide_from_file(missing),
            Err(NuclideLoadError::Io { .. })
        ));

        let bad_json = dir.join("bad.json");
        std::fs::write(&bad_json, "{bad json").unwrap();
        assert!(matches!(
            nuclide_from_file(&bad_json),
            Err(NuclideLoadError::Json { .. })
        ));
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn match_glob_paths_and_wildcard_match() {
        match_glob_paths("[unclosed").unwrap_err();
        assert_eq!(match_glob_paths("").unwrap(), Vec::<PathBuf>::new());
        assert_eq!(
            match_glob_paths("/tmp/luracs_no_such_dir_xyz/*.json").unwrap(),
            Vec::<PathBuf>::new()
        );
        assert_eq!(
            match_glob_paths("/tmp/luracs_no_such_file_xyz.json").unwrap(),
            Vec::<PathBuf>::new()
        );

        let dir = std::env::temp_dir().join(format!("luracs_glob_test_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let cs_path = dir.join("cs137.json");
        let co_path = dir.join("co60.json");
        let notes_path = dir.join("notes.txt");
        std::fs::write(&cs_path, "{}").unwrap();
        std::fs::write(&co_path, "{}").unwrap();
        std::fs::write(&notes_path, "hi").unwrap();

        let pat = format!("{}/*.json", dir.display());
        let matched = match_glob_paths(&pat).unwrap();
        assert_eq!(matched, vec![co_path.clone(), cs_path]);

        let qpat = format!("{}/c?60.json", dir.display());
        assert_eq!(match_glob_paths(&qpat).unwrap(), vec![co_path]);

        assert!(wildcard_match("a*b*c", "axxxbyyyc"));
        assert!(wildcard_match("a*b***", "ab"));
        assert!(!wildcard_match("a*b", "ac"));
        assert!(wildcard_match("???", "abc"));
        assert!(!wildcard_match("???", "ab"));

        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn nuclide_from_json_rejects_invalid_daughters_and_emissions() {
        let err_path = Path::new("err.json");

        for bad_daughters in [
            json!("not-array"),
            json!(["not-entry-array"]),
            json!([["a", "b"]]),
            json!([[1_i32, "Ba-137m", 0.5_f64]]),
            json!([["B-", 2_i32, 0.5_f64]]),
            json!([["B-", "NoSuchNuc-999", 0.5_f64]]),
            json!([["B-", "Ba-137m", "bad"]]),
        ] {
            let mut doc = valid_nuclide_json();
            if let Some(obj) = doc.as_object_mut() {
                obj.insert("Daughters".to_owned(), bad_daughters);
            }
            nuclide_from_json(&doc, err_path).unwrap_err();
        }

        let mut missing_daughters = valid_nuclide_json();
        missing_daughters
            .as_object_mut()
            .unwrap()
            .remove("Daughters");
        assert!(matches!(
            nuclide_from_json(&missing_daughters, err_path),
            Err(NuclideLoadError::MissingField { .. })
        ));

        let mut bad_emissions = valid_nuclide_json();
        if let Some(obj) = bad_emissions.as_object_mut() {
            obj.insert("Emissions".to_owned(), json!(true));
        }
        assert!(matches!(
            nuclide_from_json(&bad_emissions, err_path),
            Err(NuclideLoadError::WrongType { .. })
        ));

        let mut bad_energy_type = valid_nuclide_json();
        if let Some(first) = bad_energy_type
            .get_mut("Emissions")
            .and_then(Value::as_array_mut)
            .and_then(|arr| arr.first_mut())
            .and_then(Value::as_object_mut)
        {
            first.insert("Energy (keV)".to_owned(), json!({}));
        }
        nuclide_from_json(&bad_energy_type, err_path).unwrap_err();

        let mut missing_energy = valid_nuclide_json();
        if let Some(first) = missing_energy
            .get_mut("Emissions")
            .and_then(Value::as_array_mut)
            .and_then(|arr| arr.first_mut())
            .and_then(Value::as_object_mut)
        {
            first.remove("Energy (keV)");
        }
        nuclide_from_json(&missing_energy, err_path).unwrap_err();
    }

    #[test]
    fn nuclide_from_json_rejects_invalid_top_level_fields() {
        let err_path = Path::new("err.json");

        let mut bad_nuc = valid_nuclide_json();
        if let Some(obj) = bad_nuc.as_object_mut() {
            obj.insert("Nuclide".to_owned(), json!("NotANuclide-999"));
        }
        assert!(matches!(
            nuclide_from_json(&bad_nuc, err_path),
            Err(NuclideLoadError::InvalidNuclide { .. })
        ));

        let mut bad_el = valid_nuclide_json();
        if let Some(obj) = bad_el.as_object_mut() {
            obj.insert("Element".to_owned(), json!("Unobtainium"));
        }
        assert!(matches!(
            nuclide_from_json(&bad_el, err_path),
            Err(NuclideLoadError::InvalidElement { .. })
        ));

        let mut bad_nuc_type = valid_nuclide_json();
        if let Some(obj) = bad_nuc_type.as_object_mut() {
            obj.insert("Nuclide".to_owned(), json!(123_i32));
        }
        assert!(matches!(
            nuclide_from_json(&bad_nuc_type, err_path),
            Err(NuclideLoadError::WrongType { .. })
        ));

        let mut missing_nuc = valid_nuclide_json();
        missing_nuc.as_object_mut().unwrap().remove("Nuclide");
        assert!(matches!(
            nuclide_from_json(&missing_nuc, err_path),
            Err(NuclideLoadError::MissingField { .. })
        ));

        for bad_hl in [
            json!(null),
            json!("str"),
            json!([1.0_f64]),
            json!(["x", 1.0_f64]),
            json!([1.0_f64, false]),
        ] {
            let mut doc = valid_nuclide_json();
            if let Some(obj) = doc.as_object_mut() {
                obj.insert("Half-life (s)".to_owned(), bad_hl);
            }
            nuclide_from_json(&doc, err_path).unwrap_err();
        }
        let mut missing_hl = valid_nuclide_json();
        missing_hl.as_object_mut().unwrap().remove("Half-life (s)");
        nuclide_from_json(&missing_hl, err_path).unwrap_err();
    }

    fn valid_nuclide_json() -> Value {
        json!({
            "Nuclide": "Cs-137",
            "Element": "Cesium",
            "citation_ref": "ENSDF",
            "Half-life (s)": [9.49e8_f64, 1.0e6_f64],
            "Specific activity (Bq/g)": [3.21e12_f64, 1.0e10_f64],
            "Daughters": [["(B-)", "Ba-137m", 0.944_f64]],
            "Emissions": [
                {
                    "Energy (keV)": 661.657_f64,
                    "Energy error (keV)": 0.003_f64,
                    "I (%)": 85.1_f64,
                    "I error (%)": 0.2_f64,
                    "Type": "gamma",
                    "Origin": "nuclear decay"
                },
                {
                    "Energy (keV)": 511.0_f64,
                    "Energy error (keV)": 0.0_f64,
                    "I (%)": 1.0_f64,
                    "I error (%)": 0.1_f64,
                    "Type": "gamma",
                    "Origin": "annih."
                },
                {
                    "Energy (keV)": 100.0_f64,
                    "Energy error (keV)": 0.1_f64,
                    "I (%)": 2.0_f64,
                    "I error (%)": 0.1_f64,
                    "Type": "beta-",
                    "Origin": "unknown"
                },
                {
                    "Energy (keV)": 200.0_f64,
                    "Energy error (keV)": 0.1_f64,
                    "I (%)": 2.0_f64,
                    "I error (%)": 0.1_f64,
                    "Type": "beta+",
                    "Origin": "decay"
                },
                {
                    "Energy (keV)": 300.0_f64,
                    "Energy error (keV)": 0.1_f64,
                    "I (%)": 2.0_f64,
                    "I error (%)": 0.1_f64,
                    "Type": "alpha",
                    "Origin": "decay"
                },
                {
                    "Energy (keV)": 32.0_f64,
                    "Energy error (keV)": 0.1_f64,
                    "I (%)": 2.0_f64,
                    "I error (%)": 0.1_f64,
                    "Type": "x-ray",
                    "Origin": "decay"
                },
                {
                    "Energy (keV)": 624.0_f64,
                    "Energy error (keV)": 0.1_f64,
                    "I (%)": 2.0_f64,
                    "I error (%)": 0.1_f64,
                    "Type": "ce",
                    "Origin": "decay"
                },
                {
                    "Energy (keV)": 400.0_f64,
                    "Energy error (keV)": 0.1_f64,
                    "I (%)": 2.0_f64,
                    "I error (%)": 0.1_f64,
                    "Type": "annihilation",
                    "Origin": "annihilation"
                },
                {
                    "Energy (keV)": 50.0_f64,
                    "Energy error (keV)": 0.1_f64,
                    "I (%)": 2.0_f64,
                    "I error (%)": 0.1_f64,
                    "Type": "mystery",
                    "Origin": "decay"
                }
            ]
        })
    }
}
