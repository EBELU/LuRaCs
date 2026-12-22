//! Shared XML traversal, duration/timestamp parsing, and N42 `CountedZeroes` helpers.

use craft_xml::{El, Local};
use luracs_numerics::Quantity;
use ndarray::Array1;
use serde_json::{Map, Value};

use iridium::EmissionKind;
use luracs_domain::{Emission, SpectrumData, kev, percent};

use super::super::{
    f64_to_i64_saturating, f64_to_u64_saturating, f64_to_usize_saturating, u64_to_f64,
};

pub(super) fn build_spectrum(
    y_axis: Array1<f64>,
    live_time: Option<f64>,
    real_time: Option<f64>,
    avg_dose_rate: Option<f64>,
    start_date: Option<jiff::ZonedDateTime>,
    end_date: Option<jiff::ZonedDateTime>,
    spectrum_name: Option<String>,
) -> SpectrumData {
    let channels = y_axis.len();
    let total: u64 = y_axis
        .iter()
        .map(|val| f64_to_u64_saturating(val.max(0.0_f64)))
        .sum();
    let lt = live_time.unwrap_or(0.0_f64);
    let avg_cps = (lt > 0.0_f64).then(|| u64_to_f64(total) / lt);
    SpectrumData {
        y_axis,
        channels,
        total_counts: total,
        live_time: lt,
        real_time,
        avg_dose_rate,
        avg_cps,
        start_date,
        end_date,
        spectrum_name,
        instrument: None,
    }
}

pub(super) fn combine_dims(
    means: Option<Array1<f64>>,
    uncerts: Option<Array1<f64>>,
    unit_fn: fn() -> luracs_numerics::Unit,
) -> Option<Vec<Quantity>> {
    combine_quantity_pairs(means, uncerts, unit_fn)
}

pub(super) fn combine_quantity_pairs(
    means: Option<Array1<f64>>,
    uncerts: Option<Array1<f64>>,
    unit_fn: fn() -> luracs_numerics::Unit,
) -> Option<Vec<Quantity>> {
    let means = means?;
    match uncerts {
        Some(unc) if unc.len() == means.len() => Some(
            means
                .iter()
                .zip(unc.iter())
                .map(|(mean, std_dev)| Quantity::new(*mean, *std_dev, unit_fn()))
                .collect(),
        ),
        _ => Some(
            means
                .iter()
                .map(|mean| Quantity::new(*mean, 0.0_f64, unit_fn()))
                .collect(),
        ),
    }
}

pub(super) fn decompress_counted_zeroes(values: &Array1<f64>) -> Array1<f64> {
    // INVARIANT: ANSI N42.42 `CountedZeroes` run-length encoding encodes `run`
    // consecutive zero channels as the pair `(0, run)`. A lone trailing `0`
    // with no following count is emitted verbatim.
    let mut result: Vec<f64> = Vec::new();
    let mut idx = 0_usize;
    while let Some(&val_f) = values.get(idx) {
        let val = f64_to_i64_saturating(val_f);
        if val == 0
            && let Some(&run_f) = values.get(idx.saturating_add(1))
        {
            let run = f64_to_usize_saturating(run_f);
            result.extend(std::iter::repeat_n(0.0_f64, run));
            idx = idx.saturating_add(2);
        } else {
            result.push(val_f);
            idx = idx.saturating_add(1);
        }
    }
    Array1::from_vec(result)
}

pub(super) fn get_descendant_text(node: &El, local: &str) -> Option<String> {
    node.find(Local(local)).and_then(non_empty_text)
}

pub(super) fn get_float(node: &El, local: &str) -> f64 {
    get_descendant_text(node, local)
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0.0_f64)
}

pub(super) fn get_text(node: &El, local: &str) -> Option<String> {
    node.child(Local(local)).and_then(non_empty_text)
}

pub(super) fn is_annihilation_origin(origin: &str) -> bool {
    matches!(
        origin.trim().to_ascii_lowercase().as_str(),
        "annih." | "annih" | "annihilation"
    )
}

pub(super) fn meta_from_attr(meta: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(raw) = value {
        match str_to_bool(raw) {
            Some(flag) => {
                meta.insert(key.to_owned(), Value::Bool(flag));
            }
            None => {
                meta.insert(key.to_owned(), Value::String(raw.to_owned()));
            }
        }
    }
}

pub(super) fn non_empty_text(node: &El) -> Option<String> {
    let text = node.text();
    if text.is_empty() {
        None
    } else {
        Some(text.into_owned())
    }
}

pub(super) fn parse_array(text: &str) -> Array1<f64> {
    Array1::from_iter(
        text.split_whitespace()
            .filter_map(|token| token.parse::<f64>().ok()),
    )
}

pub(super) fn parse_array_opt(text: Option<&str>) -> Option<Array1<f64>> {
    let text = text?;
    if text.trim().is_empty() {
        return None;
    }
    Some(parse_array(text))
}

pub(super) fn parse_emission(nuclide: &El) -> Option<Emission> {
    let parent_text = get_text(nuclide, "Name")?;
    let parent_nuclide = iridium::NuclideId::from_name(&parent_text).ok();

    let energy_pair = parse_pair_at(nuclide, "Energy");
    let intensity_pair = parse_pair_at(nuclide, "Intensity");
    let r#type = get_text(nuclide, "Type")
        .and_then(|kind| EmissionKind::parse(&kind))
        .or_else(|| {
            get_text(nuclide, "EmissionOrigin")
                .is_some_and(|origin| is_annihilation_origin(&origin))
                .then_some(EmissionKind::Annihilation)
        });

    Some(Emission {
        parent_nuclide,
        energy_kev: energy_pair.map(|(mean, uncert)| Quantity::new(mean, uncert, kev())),
        intensity_percent: intensity_pair
            .map(|(mean, uncert)| Quantity::new(mean, uncert, percent())),
        r#type,
    })
}

pub(super) fn parse_iso8601_duration(text: Option<&str>) -> Option<f64> {
    text?
        .trim()
        .strip_prefix("PT")?
        .strip_suffix('S')?
        .parse()
        .ok()
}

pub(super) fn parse_pair(text: Option<&str>) -> Option<(f64, f64)> {
    let mut it = text?.split_whitespace();
    let first: f64 = it.next()?.parse().ok()?;
    let second: f64 = it.next()?.parse().ok()?;
    Some((first, second))
}

pub(super) fn parse_pair_at(node: &El, local: &str) -> Option<(f64, f64)> {
    parse_pair(get_text(node, local).as_deref())
}

// NOTE: Preserves explicit offsets (`Z`, `+01:00`) or IANA annotations;
// zone-less timestamps are interpreted as UTC.
pub(super) fn safe_iso(text: Option<&str>) -> Option<jiff::ZonedDateTime> {
    luracs_domain::datetime::parse_lenient(text?)
}

pub(super) fn str_to_bool(raw: &str) -> Option<bool> {
    match raw.to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}
