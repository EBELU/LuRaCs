use std::borrow::Cow;

use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use ndarray::Array1;
use physure_core::quantity::Quantity;
use roxmltree::Node;
use serde_json::{Map, Value};

use luracs_domain::{Emission, EmissionOrigin, EmissionType, SpectrumData, kev, percent};

use super::{DHS, N42};

pub(super) fn sanitize_xml_namespaces(xml: &str) -> Cow<'_, str> {
    if xml.contains("<DHS:") && !xml.contains("xmlns:DHS") {
        Cow::Owned(xml.replacen(
            "<RadInstrumentData ",
            &format!("<RadInstrumentData xmlns:DHS=\"{DHS}\" "),
            1,
        ))
    } else {
        Cow::Borrowed(xml)
    }
}

// ---------------------------------------------------------------------------
// Text / attribute helpers
// ---------------------------------------------------------------------------

pub(super) fn child<'a, 'input>(
    node: Node<'a, 'input>,
    ns: Option<&'a str>,
    local: &'a str,
) -> Option<Node<'a, 'input>> {
    node.children()
        .find(|c| c.is_element() && c.tag_name().namespace() == ns && c.tag_name().name() == local)
}

pub(super) fn descendant<'a, 'input>(
    node: Node<'a, 'input>,
    ns: Option<&'a str>,
    local: &'a str,
) -> Option<Node<'a, 'input>> {
    node.descendants()
        .find(|c| c.is_element() && c.tag_name().namespace() == ns && c.tag_name().name() == local)
}

pub(super) fn descendants<'a, 'input>(
    node: Node<'a, 'input>,
    ns: Option<&'a str>,
    local: &'a str,
) -> impl Iterator<Item = Node<'a, 'input>> + 'a {
    node.descendants().filter(move |c| {
        c.is_element() && c.tag_name().namespace() == ns && c.tag_name().name() == local
    })
}

pub(super) fn get_text(node: Node<'_, '_>, ns: Option<&str>, local: &str) -> Option<String> {
    child(node, ns, local)
        .and_then(|n| n.text())
        .map(String::from)
}

pub(super) fn get_descendant_text(
    node: Node<'_, '_>,
    ns: Option<&str>,
    local: &str,
) -> Option<String> {
    descendant(node, ns, local)
        .and_then(|n| n.text())
        .map(String::from)
}

pub(super) fn get_float(node: Node<'_, '_>, ns: Option<&str>, local: &str) -> f64 {
    get_descendant_text(node, ns, local)
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0.0)
}

pub(super) fn parse_array(text: &str) -> Array1<f64> {
    Array1::from_iter(
        text.split_whitespace()
            .filter_map(|s| s.parse::<f64>().ok()),
    )
}

pub(super) fn parse_array_opt(text: Option<&str>) -> Option<Array1<f64>> {
    let text = text?;
    if text.trim().is_empty() {
        return None;
    }
    Some(parse_array(text))
}

pub(super) fn parse_pair(text: Option<&str>) -> Option<(f64, f64)> {
    let mut it = text?.split_whitespace();
    let a: f64 = it.next()?.parse().ok()?;
    let b: f64 = it.next()?.parse().ok()?;
    Some((a, b))
}

pub(super) fn parse_pair_at(
    node: Node<'_, '_>,
    ns: Option<&str>,
    local: &str,
) -> Option<(f64, f64)> {
    parse_pair(child(node, ns, local).and_then(|n| n.text()))
}

pub(super) fn parse_iso8601_duration(text: Option<&str>) -> Option<f64> {
    let s = text?.trim();
    if s.starts_with("PT") && s.ends_with('S') {
        s[2..s.len() - 1].parse().ok()
    } else {
        None
    }
}

/// Parse ISO-8601 timestamps with or without timezone offsets (`Z`, `+01:00`, or naive UTC).
pub(super) fn safe_iso(text: Option<&str>) -> Option<DateTime<Utc>> {
    let s = text?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    let s = s.strip_suffix('Z').unwrap_or(s);
    NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f"))
        .ok()
        .map(|ndt| Utc.from_utc_datetime(&ndt))
}

pub(super) fn str_to_bool(s: &str) -> Option<bool> {
    match s.to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

pub(super) fn parse_emission_type(s: &str) -> Option<EmissionType> {
    match s.trim().to_ascii_lowercase().as_str() {
        "gamma" | "g" => Some(EmissionType::Gamma),
        "beta-" | "beta minus" | "b-" | "β-" | "negatron" => Some(EmissionType::BetaMinus),
        "beta+" | "beta plus" | "b+" | "β+" | "positron" => Some(EmissionType::BetaPlus),
        "alpha" | "a" | "α" => Some(EmissionType::Alpha),
        "x-ray" | "xray" | "x" => Some(EmissionType::XRay),
        "ce" | "conversion electron" => Some(EmissionType::ConversionElectron),
        "annih." | "annih" | "annihilation" => Some(EmissionType::Annihilation),
        _ => None,
    }
}

pub(super) fn parse_emission_origin(s: &str) -> Option<EmissionOrigin> {
    match s.trim().to_ascii_lowercase().as_str() {
        "annih." | "annih" | "annihilation" => Some(EmissionOrigin::Annihilation),
        "decay" | "nuclear decay" => Some(EmissionOrigin::NuclearDecay),
        _ => None,
    }
}

pub(super) fn build_spectrum(
    y_axis: Array1<f64>,
    live_time: Option<f64>,
    real_time: Option<f64>,
    avg_dose_rate: Option<f64>,
    start_date: Option<DateTime<Utc>>,
    end_date: Option<DateTime<Utc>>,
    spectrum_name: Option<String>,
) -> SpectrumData {
    let channels = y_axis.len();
    let total: u64 = y_axis.iter().map(|v| v.max(0.0) as u64).sum();
    let lt = live_time.unwrap_or(0.0);
    let avg_cps = if lt > 0.0 {
        Some(total as f64 / lt)
    } else {
        None
    };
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

// ---------------------------------------------------------------------------
// Format-specific helpers
// ---------------------------------------------------------------------------

pub(super) fn meta_from_attr(meta: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(s) = value {
        match str_to_bool(s) {
            Some(b) => {
                meta.insert(key.to_string(), Value::Bool(b));
            }
            None => {
                meta.insert(key.to_string(), Value::String(s.to_string()));
            }
        }
    }
}

pub(super) fn combine_dims(
    means: Option<Array1<f64>>,
    uncerts: Option<Array1<f64>>,
    unit_fn: fn() -> physure_core::units::rational::RationalUnit,
) -> Option<Vec<Quantity>> {
    combine_quantity_pairs(means, uncerts, unit_fn)
}

pub(super) fn combine_quantity_pairs(
    means: Option<Array1<f64>>,
    uncerts: Option<Array1<f64>>,
    unit_fn: fn() -> physure_core::units::rational::RationalUnit,
) -> Option<Vec<Quantity>> {
    let means = means?;
    match uncerts {
        Some(u) if u.len() == means.len() => Some(
            means
                .iter()
                .zip(u.iter())
                .map(|(m, s)| Quantity::new_scalar(*m, *s, unit_fn(), None, None))
                .collect(),
        ),
        _ => Some(
            means
                .iter()
                .map(|m| Quantity::new_scalar(*m, 0.0, unit_fn(), None, None))
                .collect(),
        ),
    }
}

pub(super) fn parse_emission(nuclide: Node<'_, '_>) -> Option<Emission> {
    let parent_text = get_text(nuclide, Some(N42), "Name")?;
    let parent_nuclide = nucleide_nuclei::NuclideId::from_name(&parent_text).ok();

    let energy_pair = parse_pair_at(nuclide, Some(N42), "Energy");
    let intensity_pair = parse_pair_at(nuclide, Some(N42), "Intensity");
    let r#type = get_text(nuclide, Some(N42), "Type").and_then(|t| parse_emission_type(&t));
    let origin =
        get_text(nuclide, Some(N42), "EmissionOrigin").and_then(|t| parse_emission_origin(&t));

    Some(Emission {
        parent_nuclide,
        energy_kev: energy_pair.map(|(m, u)| Quantity::new_scalar(m, u, kev(), None, None)),
        intensity_percent: intensity_pair
            .map(|(m, u)| Quantity::new_scalar(m, u, percent(), None, None)),
        r#type,
        origin,
    })
}

pub(super) fn descendant_no_ns<'a>(node: Node<'a, '_>, local: &'a str) -> Option<String> {
    descendant(node, None, local)
        .and_then(|n| n.text())
        .map(String::from)
}

pub(super) fn decompress_counted_zeroes(values: &Array1<f64>) -> Array1<f64> {
    let mut result: Vec<f64> = Vec::new();
    let mut i = 0;
    while i < values.len() {
        let v = values[i] as i64;
        if v == 0 && i + 1 < values.len() {
            let run = values[i + 1] as usize;
            result.extend(std::iter::repeat_n(0.0, run));
            i += 2;
        } else {
            result.push(values[i]);
            i += 1;
        }
    }
    Array1::from_vec(result)
}
