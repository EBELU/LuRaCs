//! In-memory registry of unique or generic detector instrument profiles.
//!
//! [`InstrumentLibrary`] stores either [`LibraryKind::Unique`] or
//! [`LibraryKind::Generic`] profiles, emits [`InstrumentLibraryEvent`]s on
//! mutations, and applies field updates atomically via JSON round-trip validation.

use std::collections::{HashMap, VecDeque};

use serde::Serialize;
use serde_json::{Map, Value};
use thiserror::Error;

use luracs_domain::{GenericInstrument, UniqueInstrument};
use luracs_io::{InstrumentData, XmlParser};

/// Discriminates between per-serial-number unique and model-level generic instrument libraries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryKind {
    /// Per-device unique instrument profiles (with serial number and energy calibration).
    Unique,
    /// Shared generic model profiles (resolution and efficiency templates).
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

/// Stored instrument profile, either [`UniqueInstrument`] or [`GenericInstrument`].
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum Instrument {
    /// Per-device unique instrument profile.
    Unique(UniqueInstrument),
    /// Shared generic model profile.
    Generic(GenericInstrument),
}

impl Instrument {
    /// Returns `name` for a unique instrument or `model` for a generic instrument.
    pub fn name_or_model(&self) -> &str {
        match self {
            Self::Unique(u) => &u.name,
            Self::Generic(g) => &g.model,
        }
    }

    /// Returns the [`LibraryKind`] corresponding to this instrument variant.
    pub const fn kind(&self) -> LibraryKind {
        match self {
            Self::Unique(_) => LibraryKind::Unique,
            Self::Generic(_) => LibraryKind::Generic,
        }
    }

    /// Borrows the inner [`UniqueInstrument`] if this is [`Self::Unique`].
    pub const fn as_unique(&self) -> Option<&UniqueInstrument> {
        match self {
            Self::Unique(u) => Some(u),
            _ => None,
        }
    }

    /// Borrows the inner [`GenericInstrument`] if this is [`Self::Generic`].
    pub const fn as_generic(&self) -> Option<&GenericInstrument> {
        match self {
            Self::Generic(g) => Some(g),
            _ => None,
        }
    }

    /// Returns the detector model name for either variant.
    pub fn model(&self) -> &str {
        match self {
            Self::Unique(u) => &u.generic.model,
            Self::Generic(g) => &g.model,
        }
    }
}

/// Notifications emitted by [`InstrumentLibrary`] on mutations and persistence requests.
#[derive(Debug, Clone)]
pub enum InstrumentLibraryEvent {
    /// Emitted after an instrument is updated in place (field patch or calibration/curve update).
    InstrumentUpdated {
        /// Registry key of the updated instrument.
        key: String,
        /// Updated instrument snapshot.
        instrument: Instrument,
        /// Human-readable `"field=value"` change summaries.
        changes: Vec<String>,
    },
    /// Emitted when an instrument is removed from the registry.
    InstrumentRemoved {
        /// Registry key that was removed.
        key: String,
        /// Removed instrument snapshot.
        instrument: Instrument,
    },
    /// Notification-only event emitted by [`InstrumentLibrary::add_instrument`] for listeners to persist/insert.
    NewInstrumentAdded {
        /// Newly announced instrument profile.
        instrument: Instrument,
    },
    /// Emitted when the registry undergoes a bulk refresh.
    RegistryUpdated,
    /// Emitted by [`InstrumentLibrary::rename_instrument`] after removing `old_key` so listeners re-insert under the new key.
    InstrumentRenamed {
        /// Previous registry key (already removed).
        old_key: String,
        /// Renamed instrument profile to persist and re-insert.
        new_instrument: Instrument,
    },
}

/// Errors returned by [`InstrumentLibrary`] operations.
#[derive(Debug, Error)]
pub enum InstrumentLibraryError {
    /// Parsed N42 XML file did not contain an instrument section.
    #[error("parser has no instrument attached")]
    NoInstrument,

    /// Supplied instrument variant did not match this library's [`LibraryKind`].
    #[error("expected a {expected} instance, got a {got}")]
    WrongKind {
        /// Library's required kind.
        expected: LibraryKind,
        /// Kind of the supplied instrument.
        got: LibraryKind,
    },

    /// Requested registry key was not found.
    #[error("instrument key not found: {0:?}")]
    NotFound(String),

    /// Update map referenced a field that does not exist on the instrument schema.
    #[error("unknown field {field:?} on instrument")]
    UnknownField {
        /// Unrecognized field name.
        field: String,
    },

    /// JSON serialization or deserialization failure during dynamic field update.
    #[error("instrument JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Convenience result alias for instrument library operations.
pub type InstrumentLibraryResult<T> = std::result::Result<T, InstrumentLibraryError>;

/// Keyed registry of [`Instrument`] profiles of a single [`LibraryKind`].
pub struct InstrumentLibrary {
    registry: HashMap<String, Instrument>,
    kind: LibraryKind,
    events: VecDeque<InstrumentLibraryEvent>,
}

impl InstrumentLibrary {
    /// Creates an empty library that accepts only instruments of `kind`.
    pub fn new(kind: LibraryKind) -> Self {
        Self {
            registry: HashMap::new(),
            kind,
            events: VecDeque::new(),
        }
    }

    /// Inserts or replaces `instrument` under `key` without emitting any event.
    ///
    /// # Errors
    ///
    /// Returns [`InstrumentLibraryError::WrongKind`] if `instrument.kind()` does not match `self.kind()`.
    pub fn set_raw(
        &mut self,
        key: impl Into<String>,
        instrument: Instrument,
    ) -> InstrumentLibraryResult<()> {
        self.check_kind(&instrument)?;
        self.registry.insert(key.into(), instrument);
        Ok(())
    }

    /// Returns the [`LibraryKind`] enforced by this registry.
    pub const fn kind(&self) -> LibraryKind {
        self.kind
    }

    /// Returns the number of instruments stored in the registry.
    pub fn len(&self) -> usize {
        self.registry.len()
    }

    /// Returns `true` when the registry contains no instruments.
    pub fn is_empty(&self) -> bool {
        self.registry.is_empty()
    }

    /// Returns `true` if `key` is present in the registry.
    pub fn contains(&self, key: &str) -> bool {
        self.registry.contains_key(key)
    }

    /// Looks up an instrument by its registry `key`.
    pub fn get(&self, key: &str) -> Option<&Instrument> {
        self.registry.get(key)
    }

    /// Iterates over all `(key, instrument)` entries in arbitrary hash-map order.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Instrument)> {
        self.registry.iter()
    }

    /// Drains and returns all pending [`InstrumentLibraryEvent`] values in FIFO order.
    pub fn drain_events(&mut self) -> Vec<InstrumentLibraryEvent> {
        self.events.drain(..).collect()
    }

    /// Inserts the instrument attached to an N42 [`XmlParser`] under `key`.
    ///
    /// # Errors
    ///
    /// Returns [`InstrumentLibraryError::NoInstrument`] if `parser` has no instrument,
    /// or [`InstrumentLibraryError::WrongKind`] if its kind does not match `self.kind()`.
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

    /// Removes `key` from the registry and emits [`InstrumentLibraryEvent::InstrumentRemoved`].
    pub fn remove_instrument(&mut self, key: &str) -> Option<Instrument> {
        let removed = self.registry.remove(key)?;
        self.emit(InstrumentLibraryEvent::InstrumentRemoved {
            key: key.to_string(),
            instrument: removed.clone(),
        });
        Some(removed)
    }

    /// Validates `new_instrument` and emits [`InstrumentLibraryEvent::NewInstrumentAdded`] without inserting into the map.
    ///
    /// # Errors
    ///
    /// Returns [`InstrumentLibraryError::WrongKind`] if `new_instrument.kind()` does not match `self.kind()`.
    pub fn add_instrument(&mut self, new_instrument: Instrument) -> InstrumentLibraryResult<()> {
        self.check_kind(&new_instrument)?;
        self.emit(InstrumentLibraryEvent::NewInstrumentAdded {
            instrument: new_instrument,
        });
        Ok(())
    }

    /// Removes `old_key` and emits [`InstrumentLibraryEvent::InstrumentRenamed`] so listeners persist and re-insert `new_instrument`.
    ///
    /// # Errors
    ///
    /// Returns [`InstrumentLibraryError::WrongKind`] if `new_instrument.kind()` does not match `self.kind()`.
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

    /// Looks up the first instrument whose [`Instrument::name_or_model`] equals `name`.
    pub fn get_instrument_by_name(&self, name: &str) -> Option<&Instrument> {
        self.registry
            .values()
            .find(|inst| inst.name_or_model() == name)
    }

    /// Returns the `name` (for unique) or `model` (for generic) of every stored instrument.
    pub fn get_instrument_names(&self) -> Vec<String> {
        self.registry
            .values()
            .map(|inst| inst.name_or_model().to_string())
            .collect()
    }

    /// Finds the first registry key whose serialized JSON field `attr` equals `value`.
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

    /// Finds the first registry key whose [`Instrument::name_or_model`] equals `name`.
    pub fn get_key_by_name(&self, name: &str) -> Option<&String> {
        self.registry
            .iter()
            .find(|(_, inst)| inst.name_or_model() == name)
            .map(|(k, _)| k)
    }

    /// Atomically validates and applies a map of JSON field updates to `key`, emitting [`InstrumentLibraryEvent::InstrumentUpdated`].
    ///
    /// # Errors
    ///
    /// Returns [`InstrumentLibraryError::NotFound`] if `key` is absent,
    /// [`InstrumentLibraryError::UnknownField`] if any key in `updates` is unrecognized,
    /// or [`InstrumentLibraryError::Json`] if deserializing the patched instrument fails.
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

        tracing::debug!(
            key = %key,
            name = %instrument_clone.name_or_model(),
            changes = %changes.join(", "),
            "Instrument updated"
        );

        self.emit(InstrumentLibraryEvent::InstrumentUpdated {
            key: key.to_string(),
            instrument: instrument_clone,
            changes,
        });
        Ok(())
    }

    /// Assigns an exponential-polynomial intrinsic efficiency curve and measured points to `key`, emitting [`InstrumentLibraryEvent::InstrumentUpdated`].
    ///
    /// # Errors
    ///
    /// Returns [`InstrumentLibraryError::NotFound`] if `key` is not present in the registry.
    pub fn set_efficiency(
        &mut self,
        key: &str,
        params: &[(f64, f64)],
        e_points: &[f64],
        eff_points: &[(f64, f64)],
    ) -> InstrumentLibraryResult<()> {
        use luracs_domain::dimensionless;
        use luracs_numerics::EfficiencySignature;
        use luracs_numerics::Quantity;

        let to_qty = |(v, u): &(f64, f64)| Quantity::new(*v, *u, dimensionless());
        let q_params: Vec<Quantity> = params.iter().map(to_qty).collect();
        let q_eff: Vec<Quantity> = eff_points.iter().map(to_qty).collect();
        let now = luracs_domain::datetime::now();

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

    /// Assigns a polynomial energy calibration (`keV`) to a unique instrument and emits [`InstrumentLibraryEvent::InstrumentUpdated`].
    ///
    /// # Errors
    ///
    /// Returns [`InstrumentLibraryError::NotFound`] if `key` is absent, or
    /// [`InstrumentLibraryError::WrongKind`] if `key` refers to a generic instrument.
    pub fn set_calibration(
        &mut self,
        key: &str,
        poly_order: u32,
        coeffs: &[f64],
        ch_points: &[f64],
        e_points: &[f64],
    ) -> InstrumentLibraryResult<()> {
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
                    u.calibration_date = Some(luracs_domain::datetime::now());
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

    /// Assigns a `k / sqrt(E)` energy-resolution curve and measured FWHM points (`keV`) to `key`, emitting [`InstrumentLibraryEvent::InstrumentUpdated`].
    ///
    /// # Errors
    ///
    /// Returns [`InstrumentLibraryError::NotFound`] if `key` is not present in the registry.
    pub fn set_resolution(
        &mut self,
        key: &str,
        params: &[f64],
        e_points: &[f64],
        fwhm_points: &[(f64, f64)],
    ) -> InstrumentLibraryResult<()> {
        use luracs_domain::dimensionless;
        use luracs_numerics::Quantity;
        use luracs_numerics::ResolutionSignature;

        let q_fwhm: Vec<Quantity> = fwhm_points
            .iter()
            .map(|(v, u)| Quantity::new(*v, *u, dimensionless()))
            .collect();
        let now = luracs_domain::datetime::now();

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
            std::path::Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/data/Raysid-GRF-Eu152.xml"
            )),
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
        let mut tmp_spec = luracs_domain::Spectrum::new(2, "InstSpec");
        tmp_spec.set_instrument(UniqueInstrument::from_template(
            "Det-P",
            &GenericInstrument::default(),
        ));
        luracs_io::N42Writer::new(
            &tmp_spec,
            dir.join("inst"),
            luracs_io::WriteOptions {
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
