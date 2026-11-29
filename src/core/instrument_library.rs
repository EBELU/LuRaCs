//! Library of instruments (Unique or Generic), keyed by an opaque string.
//!
//! Direct port of `luracs.clients.instrument_library.InstrumentLibrary`.
//! Qt signals are replaced by a `VecDeque<InstrumentLibraryEvent>` the GUI
//! drains each frame (same pattern as `Settings`).
//!
//! Behavioural notes:
//! - `add_instrument` and `rename_instrument` emit events but do **not**
//!   mutate the registry. This mirrors the Python original, where those
//!   methods only fire `sigNewInstrumentAdded` / `sigInstrumentUpdated`
//!   and the caller's handler is expected to insert into
//!   `instrument_registry`. In particular, `rename_instrument` removes the
//!   old key but never re-inserts.
//! - `update_instrument_data` validates all field names before applying any
//!   change (atomic). The Python version applies fields incrementally, so a
//!   bad field halfway through leaves earlier updates applied — a silent
//!   partial-update bug we choose not to replicate.
//! - `get_key_from_attr` matches Python exactly: attribute lookup via
//!   `serde_json::to_value` and equality against a `serde_json::Value`.

use std::collections::{HashMap, VecDeque};

use serde::Serialize;
use serde_json::{Map, Value};
use thiserror::Error;

use crate::containers::{GenericInstrument, UniqueInstrument};
use crate::utils::{InstrumentData, XmlParser};

// ---------------------------------------------------------------------------
// Kind / Instrument
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryKind {
    Unique,
    Generic,
}

impl std::fmt::Display for LibraryKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unique => "UniqueInstrument",
            Self::Generic => "GenericInstrument",
        })
    }
}

/// One stored instrument. Mirrors the Python `UniqueInstrument | GenericInstrument`.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum Instrument {
    Unique(UniqueInstrument),
    Generic(GenericInstrument),
}

impl Instrument {
    /// The field used as a "display name": `name` for Unique, `model` for Generic.
    pub fn name_or_model(&self) -> &str {
        match self {
            Self::Unique(u) => &u.name,
            Self::Generic(g) => &g.model,
        }
    }

    pub const fn kind(&self) -> LibraryKind {
        match self {
            Self::Unique(_) => LibraryKind::Unique,
            Self::Generic(_) => LibraryKind::Generic,
        }
    }

    pub const fn as_unique(&self) -> Option<&UniqueInstrument> {
        match self {
            Self::Unique(u) => Some(u),
            _ => None,
        }
    }

    pub const fn as_generic(&self) -> Option<&GenericInstrument> {
        match self {
            Self::Generic(g) => Some(g),
            _ => None,
        }
    }

    pub fn model(&self) -> &str {
        match self {
            Self::Unique(u) => &u.generic.model,
            Self::Generic(g) => &g.model,
        }
    }
}

// ---------------------------------------------------------------------------
// Events (replace Qt signals)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum InstrumentLibraryEvent {
    /// In-place update. `changes` mirrors the Python `gui_logger.debug(...)`
    /// payload: `["field=value", …]`.
    InstrumentUpdated {
        key: String,
        instrument: Instrument,
        changes: Vec<String>,
    },
    /// Emitted before removal, carrying the removed instrument.
    InstrumentRemoved { instrument: Instrument },
    /// Emitted after removal, carrying the key.
    RemoveInstrument { key: String },
    /// Emitted by `add_instrument`. The listener is expected to insert.
    NewInstrumentAdded { instrument: Instrument },
    /// Declared by the Python `sigRegistryUpdated`. Never emitted there;
    /// kept here for parity so future code can start emitting it.
    RegistryUpdated,
    /// Emitted by `rename_instrument`. The listener is expected to insert
    /// `new_instrument` under the new key.
    InstrumentRenamed {
        old_key: String,
        new_instrument: Instrument,
    },
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Error)]
pub enum InstrumentLibraryError {
    #[error("parser has no instrument attached")]
    NoInstrument,

    #[error("expected a {expected} instance, got a {got}")]
    WrongKind {
        expected: LibraryKind,
        got: LibraryKind,
    },

    #[error("instrument key not found: {0:?}")]
    NotFound(String),

    #[error("unknown field {field:?} on instrument")]
    UnknownField { field: String },

    #[error("instrument JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

pub type InstrumentLibraryResult<T> = std::result::Result<T, InstrumentLibraryError>;

// ---------------------------------------------------------------------------
// Library
// ---------------------------------------------------------------------------

pub struct InstrumentLibrary {
    registry: HashMap<String, Instrument>,
    kind: LibraryKind,
    events: VecDeque<InstrumentLibraryEvent>,
}

impl InstrumentLibrary {
    pub fn new(kind: LibraryKind) -> Self {
        Self {
            registry: HashMap::new(),
            kind,
            events: VecDeque::new(),
        }
    }

    /// Insert directly without emitting. Useful for event handlers that react to
    /// `NewInstrumentAdded` / `InstrumentRenamed` and must complete the insert
    /// the notification methods only announced.
    pub fn set_raw(
        &mut self,
        key: impl Into<String>,
        instrument: Instrument,
    ) -> InstrumentLibraryResult<()> {
        self.check_kind(&instrument)?;
        self.registry.insert(key.into(), instrument);
        Ok(())
    }

    // ---- Accessors ------------------------------------------------------

    pub const fn kind(&self) -> LibraryKind {
        self.kind
    }

    pub fn len(&self) -> usize {
        self.registry.len()
    }

    pub fn is_empty(&self) -> bool {
        self.registry.is_empty()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.registry.contains_key(key)
    }

    pub fn get(&self, key: &str) -> Option<&Instrument> {
        self.registry.get(key)
    }

    /// Iteration in registry order (unordered; matches Python dict iteration
    /// which is insertion-ordered only in 3.7+ — we don't replicate that).
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Instrument)> {
        self.registry.iter()
    }

    // ---- Event queue ----------------------------------------------------

    pub fn drain_events(&mut self) -> Vec<InstrumentLibraryEvent> {
        self.events.drain(..).collect()
    }

    fn emit(&mut self, ev: InstrumentLibraryEvent) {
        self.events.push_back(ev);
    }

    fn check_kind(&self, inst: &Instrument) -> InstrumentLibraryResult<()> {
        if inst.kind() != self.kind {
            return Err(InstrumentLibraryError::WrongKind {
                expected: self.kind,
                got: inst.kind(),
            });
        }
        Ok(())
    }

    // ---- Mutating / notification methods --------------------------------

    /// Insert an instrument parsed from an N42 XML file. Replaces Python's
    /// `assert isinstance(instrument, self._instrument_class)` with a
    /// returned error.
    pub fn set_instrument_from_parser(
        &mut self,
        key: &str,
        parser: &XmlParser,
    ) -> InstrumentLibraryResult<()> {
        let data = parser
            .get_instrument()
            .ok_or(InstrumentLibraryError::NoInstrument)?;

        let instrument = match (self.kind, data) {
            (LibraryKind::Unique, InstrumentData::Unique(u)) => Instrument::Unique(u.clone()),
            (LibraryKind::Generic, InstrumentData::Generic(g)) => Instrument::Generic(g.clone()),
            (expected, got) => {
                let got = match got {
                    InstrumentData::Unique(_) => LibraryKind::Unique,
                    InstrumentData::Generic(_) => LibraryKind::Generic,
                };
                return Err(InstrumentLibraryError::WrongKind { expected, got });
            }
        };

        self.registry.insert(key.to_string(), instrument);
        Ok(())
    }

    /// Remove a key. Emits `InstrumentRemoved` then `RemoveInstrument`.
    /// Returns the removed instrument, or `None` if the key was unknown.
    pub fn remove_instrument(&mut self, key: &str) -> Option<Instrument> {
        let removed = self.registry.remove(key)?;
        self.emit(InstrumentLibraryEvent::InstrumentRemoved {
            instrument: removed.clone(),
        });
        self.emit(InstrumentLibraryEvent::RemoveInstrument {
            key: key.to_string(),
        });
        Some(removed)
    }

    /// Notification-only: emit `NewInstrumentAdded` without inserting.
    /// The caller's event handler is expected to do the insert. Matches
    /// the Python behaviour exactly.
    pub fn add_instrument(&mut self, new_instrument: Instrument) -> InstrumentLibraryResult<()> {
        self.check_kind(&new_instrument)?;
        self.emit(InstrumentLibraryEvent::NewInstrumentAdded {
            instrument: new_instrument,
        });
        Ok(())
    }

    /// Rename: removes the old key and emits `InstrumentRenamed`. The
    /// caller's handler is expected to re-insert `new_instrument` under the
    /// new key. Matches the Python behaviour (the docstring says "removes
    /// and re-adds" but the implementation only removes + signals).
    pub fn rename_instrument(
        &mut self,
        old_key: &str,
        new_instrument: Instrument,
    ) -> InstrumentLibraryResult<()> {
        self.check_kind(&new_instrument)?;
        self.remove_instrument(old_key);
        self.emit(InstrumentLibraryEvent::InstrumentRenamed {
            old_key: old_key.to_string(),
            new_instrument,
        });
        Ok(())
    }

    // ---- Getters --------------------------------------------------------

    /// Look up by `name` (Unique) or `model` (Generic).
    pub fn get_instrument_by_name(&self, name: &str) -> Option<&Instrument> {
        self.registry
            .values()
            .find(|inst| inst.name_or_model() == name)
    }

    /// Names in registry order. `name` for Unique, `model` for Generic.
    pub fn get_instrument_names(&self) -> Vec<String> {
        self.registry
            .values()
            .map(|inst| inst.name_or_model().to_string())
            .collect()
    }

    /// Match by attribute name via serde JSON. Mirrors Python's
    /// `getattr(item, attr) == value` — including its behaviour of matching
    /// **any** serialised field (not just `name` / `model`). Slower than a
    /// direct field check but generic.
    pub fn get_key_from_attr(&self, attr: &str, value: &Value) -> Option<&String> {
        for (key, inst) in &self.registry {
            let Ok(serialized) = serde_json::to_value(inst) else {
                continue;
            };
            if serialized.get(attr) == Some(value) {
                return Some(key);
            }
        }
        None
    }

    /// Ergonomic Rust alternative to `get_key_from_attr` for the common
    /// "match by name or model" case:
    pub fn get_key_by_name(&self, name: &str) -> Option<&String> {
        self.registry
            .iter()
            .find(|(_, inst)| inst.name_or_model() == name)
            .map(|(k, _)| k)
    }

    // ---- Updates --------------------------------------------------------

    /// Update an instrument in place by JSON round-trip.
    ///
    /// All keys are validated *before* any change is applied (atomic),
    /// unlike the Python which applies fields incrementally and can leave
    /// partial updates on error.
    pub fn update_instrument_data(
        &mut self,
        key: &str,
        updates: Map<String, Value>,
    ) -> InstrumentLibraryResult<()> {
        // Build the change list before consuming `updates`
        let changes: Vec<String> = updates
            .iter()
            .map(|(k, v)| format!("{}={}", k, v))
            .collect();

        // Apply atomically, then clone out for the event
        let instrument_clone: Instrument = {
            let instrument = self
                .registry
                .get_mut(key)
                .ok_or_else(|| InstrumentLibraryError::NotFound(key.to_string()))?;

            match instrument {
                Instrument::Unique(u) => update_via_json(u, updates)?,
                Instrument::Generic(g) => update_via_json(g, updates)?,
            }

            instrument.clone()
        };

        // Optional logging — drop in `tracing::debug!` if you use tracing:
        //   tracing::debug!(
        //       name = %instrument_clone.name_or_model(),
        //       changes = %changes.join(", "),
        //       "Instrument updated"
        //   );

        self.emit(InstrumentLibraryEvent::InstrumentUpdated {
            key: key.to_string(),
            instrument: instrument_clone,
            changes,
        });
        Ok(())
    }

    /// Assign an exponential-polynomial intrinsic efficiency curve and measured
    /// points to `key`, emitting `InstrumentUpdated`.
    pub fn set_efficiency(
        &mut self,
        key: &str,
        params: &[(f64, f64)],
        e_points: &[f64],
        eff_points: &[(f64, f64)],
    ) -> InstrumentLibraryResult<()> {
        use crate::containers::dimensionless;
        use crate::utils::EfficiencySignature;
        use chrono::Utc;
        use physure_core::quantity::Quantity;

        let to_qty =
            |(v, u): &(f64, f64)| Quantity::new_scalar(*v, *u, dimensionless(), None, None);
        let q_params: Vec<Quantity> = params.iter().map(to_qty).collect();
        let q_eff: Vec<Quantity> = eff_points.iter().map(to_qty).collect();
        let now = Utc::now();

        let instrument_clone: Instrument = {
            let instrument = self
                .registry
                .get_mut(key)
                .ok_or_else(|| InstrumentLibraryError::NotFound(key.to_string()))?;

            match instrument {
                Instrument::Unique(u) => {
                    u.generic.int_efficiency_fn = Some(EfficiencySignature::ExpPoly);
                    u.generic.int_efficiency_params = Some(q_params);
                    u.generic.int_efficiency_e_points = Some(e_points.to_vec());
                    u.generic.int_efficiency_eff_points = Some(q_eff);
                    u.generic.int_efficiency_created = Some(now);
                }
                Instrument::Generic(g) => {
                    g.int_efficiency_fn = Some(EfficiencySignature::ExpPoly);
                    g.int_efficiency_params = Some(q_params);
                    g.int_efficiency_e_points = Some(e_points.to_vec());
                    g.int_efficiency_eff_points = Some(q_eff);
                    g.int_efficiency_created = Some(now);
                }
            }
            instrument.clone()
        };

        self.emit(InstrumentLibraryEvent::InstrumentUpdated {
            key: key.to_string(),
            instrument: instrument_clone,
            changes: vec!["int_efficiency_fn=ExpPoly".to_string()],
        });
        Ok(())
    }

    /// Assign polynomial energy calibration to a unique instrument, emitting `InstrumentUpdated`.
    pub fn set_calibration(
        &mut self,
        key: &str,
        poly_order: u32,
        coeffs: &[f64],
        ch_points: &[f64],
        e_points: &[f64],
    ) -> InstrumentLibraryResult<()> {
        use chrono::Utc;

        let instrument_clone: Instrument = {
            let instrument = self
                .registry
                .get_mut(key)
                .ok_or_else(|| InstrumentLibraryError::NotFound(key.to_string()))?;

            match instrument {
                Instrument::Unique(u) => {
                    u.calibration_poly_order = Some(poly_order);
                    u.calibration_coefficients = Some(coeffs.to_vec());
                    u.calibration_channel_points = Some(ch_points.to_vec());
                    u.calibration_energy_points = Some(e_points.to_vec());
                    u.calibration_date = Some(Utc::now());
                }
                Instrument::Generic(_) => {
                    return Err(InstrumentLibraryError::WrongKind {
                        expected: LibraryKind::Unique,
                        got: LibraryKind::Generic,
                    });
                }
            }
            instrument.clone()
        };

        self.emit(InstrumentLibraryEvent::InstrumentUpdated {
            key: key.to_string(),
            instrument: instrument_clone,
            changes: vec![format!("calibration_poly_order={poly_order}")],
        });
        Ok(())
    }

    /// Assign energy-resolution curve `k / sqrt(E)` and measured FWHM points to `key`.
    pub fn set_resolution(
        &mut self,
        key: &str,
        params: &[f64],
        e_points: &[f64],
        fwhm_points: &[(f64, f64)],
    ) -> InstrumentLibraryResult<()> {
        use crate::containers::dimensionless;
        use crate::utils::ResolutionSignature;
        use chrono::Utc;
        use physure_core::quantity::Quantity;

        let q_fwhm: Vec<Quantity> = fwhm_points
            .iter()
            .map(|(v, u)| Quantity::new_scalar(*v, *u, dimensionless(), None, None))
            .collect();
        let now = Utc::now();

        let instrument_clone: Instrument = {
            let instrument = self
                .registry
                .get_mut(key)
                .ok_or_else(|| InstrumentLibraryError::NotFound(key.to_string()))?;

            match instrument {
                Instrument::Unique(u) => {
                    u.generic.resolution_fn = Some(ResolutionSignature::KOverSqrtE);
                    u.generic.resolution_params = Some(params.to_vec());
                    u.generic.resolution_e_points = Some(e_points.to_vec());
                    u.generic.resolution_fwhm_points = Some(q_fwhm);
                    u.generic.resolution_created = Some(now);
                }
                Instrument::Generic(g) => {
                    g.resolution_fn = Some(ResolutionSignature::KOverSqrtE);
                    g.resolution_params = Some(params.to_vec());
                    g.resolution_e_points = Some(e_points.to_vec());
                    g.resolution_fwhm_points = Some(q_fwhm);
                    g.resolution_created = Some(now);
                }
            }
            instrument.clone()
        };

        self.emit(InstrumentLibraryEvent::InstrumentUpdated {
            key: key.to_string(),
            instrument: instrument_clone,
            changes: vec!["resolution_fn=KOverSqrtE".to_string()],
        });
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Generic JSON round-trip updater
// ---------------------------------------------------------------------------

fn update_via_json<T>(target: &mut T, updates: Map<String, Value>) -> InstrumentLibraryResult<()>
where
    T: Serialize + serde::de::DeserializeOwned,
{
    let mut val = serde_json::to_value(&*target)?;
    let obj = val.as_object_mut().ok_or_else(|| {
        InstrumentLibraryError::Json(serde_json::Error::io(std::io::Error::other(
            "serialized instrument is not a JSON object",
        )))
    })?;

    // Validate every key up front (atomic)
    for k in updates.keys() {
        if !obj.contains_key(k) {
            return Err(InstrumentLibraryError::UnknownField { field: k.clone() });
        }
    }

    // Apply
    for (k, v) in updates {
        obj.insert(k, v);
    }

    *target = serde_json::from_value(val)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_instrument_library_crud_updates_and_errors() {
        assert_eq!(LibraryKind::Unique.to_string(), "UniqueInstrument");
        assert_eq!(LibraryKind::Generic.to_string(), "GenericInstrument");

        let g = GenericInstrument::default();
        let mut u = UniqueInstrument::from_template("Det-1", &g);
        u.name = "Det-1".to_string();

        let mut ulib = InstrumentLibrary::new(LibraryKind::Unique);
        assert_eq!(ulib.kind(), LibraryKind::Unique);
        assert!(ulib.is_empty());

        // Wrong kind rejected
        assert!(matches!(
            ulib.set_raw("bad", Instrument::Generic(g.clone())),
            Err(InstrumentLibraryError::WrongKind { .. })
        ));

        ulib.set_raw("k1", Instrument::Unique(u.clone())).unwrap();
        assert_eq!(ulib.len(), 1);
        assert!(ulib.contains("k1"));
        assert_eq!(ulib.get("k1").unwrap().name_or_model(), "Det-1");
        assert!(ulib.get("k1").unwrap().as_unique().is_some());
        assert!(ulib.get("k1").unwrap().as_generic().is_none());
        assert_eq!(ulib.iter().count(), 1);
        assert!(ulib.get_instrument_by_name("Det-1").is_some());
        assert_eq!(ulib.get_instrument_names(), vec!["Det-1".to_string()]);
        assert_eq!(ulib.get_key_by_name("Det-1"), Some(&"k1".to_string()));
        assert_eq!(
            ulib.get_key_from_attr("name", &Value::String("Det-1".into())),
            Some(&"k1".to_string())
        );

        // Update atomic validation & success
        let mut bad_updates = Map::new();
        bad_updates.insert("no_such_field".into(), Value::Bool(true));
        assert!(matches!(
            ulib.update_instrument_data("k1", bad_updates),
            Err(InstrumentLibraryError::UnknownField { .. })
        ));

        let mut good_updates = Map::new();
        good_updates.insert("remark".into(), Value::String("updated".into()));
        ulib.update_instrument_data("k1", good_updates).unwrap();

        // Efficiency, calibration, resolution
        ulib.set_efficiency("k1", &[(1.0, 0.1)], &[662.0], &[(0.5, 0.01)])
            .unwrap();
        ulib.set_calibration("k1", 1, &[2.0, 0.0], &[100.0], &[200.0])
            .unwrap();
        ulib.set_resolution("k1", &[1.5], &[662.0], &[(25.0, 0.5)])
            .unwrap();

        // Notification-only add & rename + remove
        ulib.add_instrument(Instrument::Unique(u.clone())).unwrap();
        ulib.rename_instrument("k1", Instrument::Unique(u)).unwrap();
        assert!(!ulib.contains("k1"));
        assert!(!ulib.drain_events().is_empty());

        // Generic library
        let mut glib = InstrumentLibrary::new(LibraryKind::Generic);
        glib.set_raw("g1", Instrument::Generic(g)).unwrap();
        assert_eq!(
            glib.get("g1").unwrap().model(),
            glib.get("g1").unwrap().name_or_model()
        );
        assert!(glib.get("g1").unwrap().as_generic().is_some());
        glib.set_efficiency("g1", &[(1.0, 0.1)], &[662.0], &[(0.5, 0.01)])
            .unwrap();
        glib.set_resolution("g1", &[1.5], &[662.0], &[(25.0, 0.5)])
            .unwrap();
        assert!(matches!(
            glib.set_calibration("g1", 1, &[1.0], &[1.0], &[1.0]),
            Err(InstrumentLibraryError::WrongKind { .. })
        ));
        assert!(matches!(
            glib.set_calibration("missing", 1, &[1.0], &[1.0], &[1.0]),
            Err(InstrumentLibraryError::NotFound(_))
        ));

        // Parser with no instrument attached + parser with UniqueInstrument
        let p = XmlParser::open(
            std::path::Path::new("tests/data/Raysid-GRF-Eu152.xml"),
            false,
        )
        .unwrap();
        assert!(matches!(
            glib.set_instrument_from_parser("p", &p),
            Err(InstrumentLibraryError::NoInstrument)
        ));

        let dir = std::env::temp_dir().join("luracs_test_inst_lib");
        drop(std::fs::remove_dir_all(&dir));
        std::fs::create_dir_all(&dir).unwrap();
        let mut tmp_spec = crate::containers::Spectrum::new(2, "InstSpec");
        tmp_spec.set_instrument(UniqueInstrument::from_template(
            "Det-P",
            &GenericInstrument::default(),
        ));
        crate::utils::N42Writer::new(
            &tmp_spec,
            dir.join("inst"),
            crate::utils::WriteOptions {
                export_spectrum: false,
                export_rois: false,
                export_instrument: true,
                comment: None,
            },
        )
        .unwrap()
        .write_out()
        .unwrap();
        let p_inst = XmlParser::open(dir.join("inst.xml"), false).unwrap();
        ulib.set_instrument_from_parser("from_xml", &p_inst)
            .unwrap();
        assert!(matches!(
            glib.set_instrument_from_parser("wrong", &p_inst),
            Err(InstrumentLibraryError::WrongKind { .. })
        ));
        assert!(
            ulib.get_key_from_attr("no_such_attr", &Value::Null)
                .is_none()
        );

        let mut g_updates = Map::new();
        g_updates.insert("remark".into(), Value::String("g_updated".into()));
        glib.update_instrument_data("g1", g_updates).unwrap();
        assert!(matches!(
            glib.update_instrument_data("missing", Map::new()),
            Err(InstrumentLibraryError::NotFound(_))
        ));
        assert!(matches!(
            glib.set_efficiency("missing", &[], &[], &[]),
            Err(InstrumentLibraryError::NotFound(_))
        ));
        assert!(matches!(
            glib.set_resolution("missing", &[], &[], &[]),
            Err(InstrumentLibraryError::NotFound(_))
        ));
        drop(std::fs::remove_dir_all(&dir));
    }
}
