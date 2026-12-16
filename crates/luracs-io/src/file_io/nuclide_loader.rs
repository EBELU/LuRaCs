//! Loads [`CustomNuclide`] override records from ENSDF-style JSON files.
//!
//! Parsing rules:
//! - Emissions within `rtol = 1e-5, atol = 1e-8` of 511 keV are classified as
//!   [`EmissionKind::Annihilation`] regardless of the `"Type"` field, while
//!   retaining `parent_nuclide = Some(parent)`.
//! - Missing `"Emissions"` is treated as an empty list.
//! - Each `"Daughters"` entry is `[decay_mode, daughter_name, branching]`.

use std::path::{Path, PathBuf};

use iridium::{Element, EmissionKind, NuclideId, Uncertain};
use luracs_numerics::Quantity;
use serde_json::Value;
use thiserror::Error;

use luracs_domain::{CustomNuclide, Emission, kev, percent};

/// Error returned when discovering or parsing custom nuclide JSON files.
#[derive(Debug, Error)]
pub enum NuclideLoadError {
    /// Glob pattern syntax was invalid (e.g., an unclosed `[`).
    #[error("invalid glob pattern: {0}")]
    Glob(String),

    /// Filesystem I/O failure while reading a nuclide JSON file.
    #[error("I/O error reading {path}: {source}")]
    Io {
        /// Path that failed to read.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },

    /// JSON syntax error while parsing a nuclide file.
    #[error("JSON parse error in {path}: {source}")]
    Json {
        /// Path that failed to parse.
        path: PathBuf,
        /// Underlying JSON error.
        source: serde_json::Error,
    },

    /// Required JSON object key was absent.
    #[error("missing field {field:?} in {path}")]
    MissingField {
        /// Source file path for diagnostic context.
        path: PathBuf,
        /// Name of the missing JSON field.
        field: &'static str,
    },

    /// JSON field had an unexpected value type.
    #[error("field {field:?} has unexpected JSON type {actual} in {path}")]
    WrongType {
        /// Source file path for diagnostic context.
        path: PathBuf,
        /// Name of the JSON field.
        field: &'static str,
        /// Actual JSON type encountered (e.g. `"number"`, `"array"`).
        actual: &'static str,
    },

    /// Nuclide identifier could not be parsed into a [`NuclideId`].
    #[error("invalid nuclide identifier {id:?} in {path}")]
    InvalidNuclide {
        /// Source file path for diagnostic context.
        path: PathBuf,
        /// Raw nuclide identifier string.
        id: String,
    },

    /// Element symbol or English name could not be resolved to an [`Element`].
    #[error("invalid element symbol {symbol:?} in {path}")]
    InvalidElement {
        /// Source file path for diagnostic context.
        path: PathBuf,
        /// Raw element symbol or name string.
        symbol: String,
    },

    /// Field value had the expected JSON type but failed semantic validation.
    #[error("invalid value for {field:?} in {path}: {reason}")]
    InvalidValue {
        /// Source file path for diagnostic context.
        path: PathBuf,
        /// Name of the JSON field.
        field: &'static str,
        /// Explanation of why the value was rejected.
        reason: String,
    },
}

/// Convenience result alias for custom nuclide loading operations.
pub type NuclideLoadResult<T> = std::result::Result<T, NuclideLoadError>;

fn lookup_element(symbol_or_name: &str) -> Option<Element> {
    Element::from_name_or_symbol(symbol_or_name)
}

/// Matches files in a directory using a filename wildcard pattern (`*` and `?`).
///
/// Returns matching paths sorted lexicographically, or an empty vector if the
/// parent directory does not exist.
///
/// # Errors
///
/// Returns `Err` if `pattern` contains an unclosed `[` character class.
pub fn match_glob_paths(pattern: &str) -> Result<Vec<PathBuf>, String> {
    if pattern.contains('[') && !pattern.contains(']') {
        return Err(format!("unclosed character class in pattern {pattern:?}"));
    }
    let path = Path::new(pattern);
    let Some(file_pat) = path.file_name().and_then(|s| s.to_str()) else {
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
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    let mut matched: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| wildcard_match(file_pat, name))
        })
        .collect();
    matched.sort();
    Ok(matched)
}

fn wildcard_match(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut match_ti) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            match_ti = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            match_ti += 1;
            ti = match_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Loads every JSON nuclide override file matching `pattern`.
///
/// # Errors
///
/// Returns [`NuclideLoadError::Glob`] if `pattern` is malformed, or any I/O,
/// JSON, or schema validation error encountered while reading a matched file.
pub fn load_nuclide_data(pattern: &str) -> NuclideLoadResult<Vec<CustomNuclide>> {
    let paths = match_glob_paths(pattern).map_err(NuclideLoadError::Glob)?;
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        out.push(nuclide_from_file(&path)?);
    }
    Ok(out)
}

/// Reads and parses a single [`CustomNuclide`] JSON file at `path`.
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

/// Parses a [`CustomNuclide`] from an already-deserialized JSON [`Value`].
///
/// `path` is used only for error reporting context.
///
/// # Errors
///
/// Returns [`NuclideLoadError::MissingField`], [`NuclideLoadError::WrongType`],
/// [`NuclideLoadError::InvalidNuclide`], [`NuclideLoadError::InvalidElement`],
/// or [`NuclideLoadError::InvalidValue`] if required fields are missing or malformed.
///
/// # Examples
///
/// ```
/// use std::path::Path;
/// use luracs_io::nuclide_from_json;
///
/// let json = serde_json::json!({
///     "Nuclide": "Cs-137",
///     "Element": "Cesium",
///     "citation_ref": "ENSDF",
///     "Half-life (s)": [9.49e8, 1.0e6],
///     "Specific activity (Bq/g)": [3.21e12, 1.0e10],
///     "Daughters": [["(B-)", "Ba-137m", 0.944]],
///     "Emissions": []
/// });
/// let nuclide = nuclide_from_json(&json, Path::new("Cs-137.json"))?;
/// assert_eq!(nuclide.daughters.len(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn nuclide_from_json(data: &Value, path: &Path) -> NuclideLoadResult<CustomNuclide> {
    let nuclide_name = get_str(data, "Nuclide", path)?;
    let nuclide_id =
        NuclideId::from_name(nuclide_name).map_err(|_| NuclideLoadError::InvalidNuclide {
            path: path.to_path_buf(),
            id: nuclide_name.to_string(),
        })?;

    let element_str = get_str(data, "Element", path)?;
    let element: Element =
        lookup_element(element_str).ok_or_else(|| NuclideLoadError::InvalidElement {
            path: path.to_path_buf(),
            symbol: element_str.to_string(),
        })?;

    let citation_ref = get_str(data, "citation_ref", path)?.to_string();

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
        if arr.len() < 3 {
            return Err(NuclideLoadError::InvalidValue {
                path: path.to_path_buf(),
                field: "Daughters[*]",
                reason: format!("expected at least 3 elements, got {}", arr.len()),
            });
        }

        let decay_mode = arr[0]
            .as_str()
            .ok_or_else(|| NuclideLoadError::WrongType {
                path: path.to_path_buf(),
                field: "Daughters[*][0]",
                actual: type_name(&arr[0]),
            })?
            .to_string();

        let daughter_name = arr[1].as_str().ok_or_else(|| NuclideLoadError::WrongType {
            path: path.to_path_buf(),
            field: "Daughters[*][1]",
            actual: type_name(&arr[1]),
        })?;
        let daughter_id =
            NuclideId::from_name(daughter_name).map_err(|_| NuclideLoadError::InvalidNuclide {
                path: path.to_path_buf(),
                id: daughter_name.to_string(),
            })?;
        let branching = arr[2].as_f64().ok_or_else(|| NuclideLoadError::WrongType {
            path: path.to_path_buf(),
            field: "Daughters[*][2]",
            actual: type_name(&arr[2]),
        })?;
        daughters.push((daughter_id, decay_mode, branching));
    }

    // Missing "Emissions" defaults to an empty list.
    let emissions: Vec<Emission> = match data.get("Emissions") {
        Some(Value::Array(arr)) => arr
            .iter()
            .map(|e| parse_emission(e, nuclide_id, path))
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

fn parse_emission(e: &Value, parent: NuclideId, path: &Path) -> NuclideLoadResult<Emission> {
    let energy = get_f64(e, "Energy (keV)", path)?;
    let energy_err = get_f64(e, "Energy error (keV)", path)?;
    let intensity = get_f64(e, "I (%)", path)?;
    let intensity_err = get_f64(e, "I error (%)", path)?;
    let raw_type = get_str(e, "Type", path)?;
    let _raw_origin = get_str(e, "Origin", path)?;

    // Force Annihilation classification for lines within tolerance of 511 keV.
    let r#type = if is_annihilation_energy(energy) {
        Some(EmissionKind::Annihilation)
    } else {
        EmissionKind::parse(raw_type)
    };

    Ok(Emission {
        // Retain the JSON's parent nuclide even for 511 keV annihilation lines.
        parent_nuclide: Some(parent),
        energy_kev: Some(Quantity::new(energy, energy_err, kev())),
        intensity_percent: Some(Quantity::new(intensity, intensity_err, percent())),
        r#type,
    })
}

// Tolerance check matching `rtol = 1e-5, atol = 1e-8` around 511 keV.
fn is_annihilation_energy(e: f64) -> bool {
    const RTOL: f64 = 1e-05;
    const ATOL: f64 = 1e-08;
    (e - 511.0).abs() <= RTOL.mul_add(511.0, ATOL)
}

// ---------------------------------------------------------------------------
// JSON helpers
// ---------------------------------------------------------------------------

fn get_str<'a>(value: &'a Value, field: &'static str, path: &Path) -> NuclideLoadResult<&'a str> {
    match value.get(field) {
        Some(Value::String(s)) => Ok(s.as_str()),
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

fn get_f64(value: &Value, field: &'static str, path: &Path) -> NuclideLoadResult<f64> {
    match value.get(field) {
        Some(Value::Number(n)) => n.as_f64().ok_or_else(|| NuclideLoadError::InvalidValue {
            path: path.to_path_buf(),
            field,
            reason: format!("number {n} is not representable as f64"),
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
        Some(Value::Array(a)) => a,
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
    if arr.len() != 2 {
        return Err(NuclideLoadError::InvalidValue {
            path: path.to_path_buf(),
            field,
            reason: format!("expected 2 elements, got {}", arr.len()),
        });
    }
    let mean = arr[0].as_f64().ok_or_else(|| NuclideLoadError::WrongType {
        path: path.to_path_buf(),
        field,
        actual: type_name(&arr[0]),
    })?;
    let std_dev = arr[1].as_f64().ok_or_else(|| NuclideLoadError::WrongType {
        path: path.to_path_buf(),
        field,
        actual: type_name(&arr[1]),
    })?;
    Ok((mean, std_dev))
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn valid_nuclide_json() -> Value {
        json!({
            "Nuclide": "Cs-137",
            "Element": "Cesium",
            "citation_ref": "ENSDF",
            "Half-life (s)": [9.49e8, 1.0e6],
            "Specific activity (Bq/g)": [3.21e12, 1.0e10],
            "Daughters": [["(B-)", "Ba-137m", 0.944]],
            "Emissions": [
                {
                    "Energy (keV)": 661.657,
                    "Energy error (keV)": 0.003,
                    "I (%)": 85.1,
                    "I error (%)": 0.2,
                    "Type": "gamma",
                    "Origin": "nuclear decay"
                },
                {
                    "Energy (keV)": 511.0,
                    "Energy error (keV)": 0.0,
                    "I (%)": 1.0,
                    "I error (%)": 0.1,
                    "Type": "gamma",
                    "Origin": "annih."
                },
                {
                    "Energy (keV)": 100.0,
                    "Energy error (keV)": 0.1,
                    "I (%)": 2.0,
                    "I error (%)": 0.1,
                    "Type": "beta-",
                    "Origin": "unknown"
                },
                {
                    "Energy (keV)": 200.0,
                    "Energy error (keV)": 0.1,
                    "I (%)": 2.0,
                    "I error (%)": 0.1,
                    "Type": "beta+",
                    "Origin": "decay"
                },
                {
                    "Energy (keV)": 300.0,
                    "Energy error (keV)": 0.1,
                    "I (%)": 2.0,
                    "I error (%)": 0.1,
                    "Type": "alpha",
                    "Origin": "decay"
                },
                {
                    "Energy (keV)": 32.0,
                    "Energy error (keV)": 0.1,
                    "I (%)": 2.0,
                    "I error (%)": 0.1,
                    "Type": "x-ray",
                    "Origin": "decay"
                },
                {
                    "Energy (keV)": 624.0,
                    "Energy error (keV)": 0.1,
                    "I (%)": 2.0,
                    "I error (%)": 0.1,
                    "Type": "ce",
                    "Origin": "decay"
                },
                {
                    "Energy (keV)": 400.0,
                    "Energy error (keV)": 0.1,
                    "I (%)": 2.0,
                    "I error (%)": 0.1,
                    "Type": "annihilation",
                    "Origin": "annihilation"
                },
                {
                    "Energy (keV)": 50.0,
                    "Energy error (keV)": 0.1,
                    "I (%)": 2.0,
                    "I error (%)": 0.1,
                    "Type": "mystery",
                    "Origin": "decay"
                }
            ]
        })
    }

    #[test]
    fn test_load_nuclide_data_and_file_errors() {
        let p = Path::new("test.json");
        let nuc = nuclide_from_json(&valid_nuclide_json(), p).unwrap();
        assert_eq!(nuc.emissions.len(), 9);
        assert_eq!(nuc.emissions[1].r#type, Some(EmissionKind::Annihilation));
        assert_eq!(nuc.emissions[8].r#type, None);

        // Missing Emissions -> empty vec
        let mut no_em = valid_nuclide_json();
        no_em.as_object_mut().unwrap().remove("Emissions");
        assert!(nuclide_from_json(&no_em, p).unwrap().emissions.is_empty());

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
    fn test_nuclide_from_json_validation_errors() {
        let p = Path::new("err.json");

        // Invalid nuclide & element
        let mut v = valid_nuclide_json();
        v["Nuclide"] = json!("NotANuclide-999");
        assert!(matches!(
            nuclide_from_json(&v, p),
            Err(NuclideLoadError::InvalidNuclide { .. })
        ));

        let mut v = valid_nuclide_json();
        v["Element"] = json!("Unobtainium");
        assert!(matches!(
            nuclide_from_json(&v, p),
            Err(NuclideLoadError::InvalidElement { .. })
        ));

        // Wrong type / missing fields
        let mut v = valid_nuclide_json();
        v["Nuclide"] = json!(123);
        assert!(matches!(
            nuclide_from_json(&v, p),
            Err(NuclideLoadError::WrongType { .. })
        ));

        let mut v = valid_nuclide_json();
        v.as_object_mut().unwrap().remove("Nuclide");
        assert!(matches!(
            nuclide_from_json(&v, p),
            Err(NuclideLoadError::MissingField { .. })
        ));

        // Daughters errors
        for bad_daughters in [
            json!("not-array"),
            json!(["not-entry-array"]),
            json!([["a", "b"]]),
            json!([[1, "Ba-137m", 0.5]]),
            json!([["B-", 2, 0.5]]),
            json!([["B-", "NoSuchNuc-999", 0.5]]),
            json!([["B-", "Ba-137m", "bad"]]),
        ] {
            let mut v = valid_nuclide_json();
            v["Daughters"] = bad_daughters;
            assert!(nuclide_from_json(&v, p).is_err());
        }
        let mut v = valid_nuclide_json();
        v.as_object_mut().unwrap().remove("Daughters");
        assert!(matches!(
            nuclide_from_json(&v, p),
            Err(NuclideLoadError::MissingField { .. })
        ));

        // Emissions wrong type
        let mut v = valid_nuclide_json();
        v["Emissions"] = json!(true);
        assert!(matches!(
            nuclide_from_json(&v, p),
            Err(NuclideLoadError::WrongType { .. })
        ));

        // get_f64 & get_pair errors
        for bad_hl in [
            json!(null),
            json!("str"),
            json!([1.0]),
            json!(["x", 1.0]),
            json!([1.0, false]),
        ] {
            let mut v = valid_nuclide_json();
            v["Half-life (s)"] = bad_hl;
            assert!(nuclide_from_json(&v, p).is_err());
        }
        let mut v = valid_nuclide_json();
        v.as_object_mut().unwrap().remove("Half-life (s)");
        assert!(nuclide_from_json(&v, p).is_err());

        let mut v = valid_nuclide_json();
        v["Emissions"][0]["Energy (keV)"] = json!({});
        assert!(nuclide_from_json(&v, p).is_err());
        let mut v = valid_nuclide_json();
        v["Emissions"][0]
            .as_object_mut()
            .unwrap()
            .remove("Energy (keV)");
        assert!(nuclide_from_json(&v, p).is_err());
    }

    #[test]
    fn test_match_glob_paths_and_wildcard_match() {
        assert!(match_glob_paths("[unclosed").is_err());
        assert!(match_glob_paths("").unwrap().is_empty());
        assert!(match_glob_paths("/tmp/luracs_no_such_dir_xyz/*.json").unwrap().is_empty());
        assert!(match_glob_paths("/tmp/luracs_no_such_file_xyz.json").unwrap().is_empty());

        let dir = std::env::temp_dir().join(format!("luracs_glob_test_{}", std::process::id()));
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("cs137.json");
        let b = dir.join("co60.json");
        let c = dir.join("notes.txt");
        std::fs::write(&a, "{}").unwrap();
        std::fs::write(&b, "{}").unwrap();
        std::fs::write(&c, "hi").unwrap();

        let pat = format!("{}/*.json", dir.display());
        let matched = match_glob_paths(&pat).unwrap();
        assert_eq!(matched, vec![b.clone(), a.clone()]);

        let qpat = format!("{}/c?60.json", dir.display());
        assert_eq!(match_glob_paths(&qpat).unwrap(), vec![b]);

        assert!(wildcard_match("a*b*c", "axxxbyyyc"));
        assert!(wildcard_match("a*b***", "ab"));
        assert!(!wildcard_match("a*b", "ac"));
        assert!(wildcard_match("???", "abc"));
        assert!(!wildcard_match("???", "ab"));

        drop(std::fs::remove_dir_all(&dir));
    }

    mod prop_tests {
        use super::*;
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
                let q: String = std::iter::repeat_n('?', text.len()).collect();
                prop_assert!(wildcard_match(&q, &text));
            }

            #[test]
            fn prop_wildcard_match_never_panics(pat in ".*", text in ".*") {
                let _ = wildcard_match(&pat, &text);
            }
        }
    }
}
