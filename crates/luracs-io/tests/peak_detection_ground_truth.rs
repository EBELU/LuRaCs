//! Independent raw-data and physical nuclear-data ground-truth verification
//! for `luracs_numerics::peak_detection` on real detector spectra.
//!
//! Deliberately avoids calling any `peak_detection` internals: evaluates every
//! emitted ROI directly against raw counts `spectrum_y[l..=r]` and published
//! IAEA/ENSDF gamma-ray energies.

use std::path::{Path, PathBuf};

use luracs_domain::Spectrum;
use luracs_io::{SpeParser, SpectrumParser, TkaParser, XmlParser};
use luracs_numerics::{PeakFinderConfig, find_peaks_with_config};

fn spectrum_path(filename: &str) -> PathBuf {
    let local = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/data")
        .join(filename);
    if local.exists() {
        return local;
    }
    if let Some(dir) = std::env::var_os("LURACS_TEST_DATA_DIR") {
        let candidate = Path::new(&dir).join(filename);
        if candidate.exists() {
            return candidate;
        }
    }
    local
}

fn load_spectrum(path: &Path, filename: &str) -> Spectrum {
    if filename.ends_with(".xml") {
        XmlParser::open(path, false)
            .unwrap_or_else(|e| panic!("failed to open {filename}: {e}"))
            .get_spectrum()
            .unwrap_or_else(|| panic!("{filename} had no spectrum"))
    } else if filename.ends_with(".Spe") {
        SpeParser::open(path)
            .unwrap_or_else(|e| panic!("failed to open {filename}: {e}"))
            .get_spectrum()
            .unwrap_or_else(|e| panic!("failed to parse {filename}: {e}"))
    } else if filename.ends_with(".TKA") {
        TkaParser::open(path)
            .unwrap_or_else(|e| panic!("failed to open {filename}: {e}"))
            .get_spectrum()
            .unwrap_or_else(|e| panic!("failed to parse {filename}: {e}"))
    } else {
        panic!("unsupported test spectrum extension: {filename}");
    }
}

/// Model-independent raw-count net excess and Poisson z-score on `[l..=r]`.
///
/// Uses a simple raw-count linear baseline anchored to the outer edge channels
/// (no SNIP, no smoothing, no Cash solver, no Mexican-hat filter).
fn independent_raw_roi_stats(y: &[f64], l: usize, c: usize, r: usize) -> (f64, f64, usize) {
    let w = r - l + 1;
    let edge = 3.min((w / 4).max(1));
    let y_l = y[l..l + edge].iter().sum::<f64>() / edge as f64;
    let y_r = y[r + 1 - edge..=r].iter().sum::<f64>() / edge as f64;
    let span = (r - l).max(1) as f64;

    let mut gross = 0.0_f64;
    let mut bkg = 0.0_f64;
    let mut max_idx = l;
    let mut max_net = f64::NEG_INFINITY;
    // On steep downward Compton slopes (y_l > 1.5 * y_r), a straight chord sits above the
    // exponential continuum; use the exact 2-endpoint exponential chord `y_l * (y_r/y_l)^t`
    // (still purely derived from the raw edge counts, with zero fitting).
    let use_exp_chord = y_l > 1.5 * y_r && y_r > 1.0;
    for (k, &yi) in y[l..=r].iter().enumerate() {
        let t = k as f64 / span;
        let bi = if use_exp_chord {
            y_l * (y_r / y_l).powf(t)
        } else {
            t.mul_add(y_r - y_l, y_l).max(0.0)
        };
        gross += yi;
        bkg += bi;
        let net_i = yi - bi;
        if net_i > max_net {
            max_net = net_i;
            max_idx = l + k;
        }
    }
    let net = gross - bkg;
    // Standard Currie/Covell counting variance: Var(Gross - Bkg) = Gross + (w / (2*edge)) * Bkg.
    let bkg_var_factor = (w as f64) / (2.0 * edge as f64);
    let sigma = bkg_var_factor.mul_add(bkg, gross).max(1.0).sqrt();
    let z_raw = net / sigma;
    let _ = c;
    (net, z_raw, max_idx)
}

/// Measure empirical raw FWHM directly on an isolated strong ROI `[l..=r]`
/// by finding the half-maximum crossings above the edge-anchored linear baseline.
fn empirical_raw_fwhm_x(x: &[f64], y: &[f64], l: usize, c: usize, r: usize) -> Option<f64> {
    let w = r - l + 1;
    if w < 7 {
        return None;
    }
    let edge = 3.min((w / 4).max(1));
    let y_l = y[l..l + edge].iter().sum::<f64>() / edge as f64;
    let y_r = y[r + 1 - edge..=r].iter().sum::<f64>() / edge as f64;
    let span = (r - l).max(1) as f64;
    let net: Vec<f64> = y[l..=r]
        .iter()
        .enumerate()
        .map(|(k, &yi)| {
            let t = k as f64 / span;
            yi - t.mul_add(y_r - y_l, y_l).max(0.0)
        })
        .collect();
    let c_off = c.saturating_sub(l).min(net.len() - 1);
    let peak_h = net[c_off];
    if peak_h <= 20.0 {
        return None;
    }
    let half = 0.5 * peak_h;

    let mut lo_x = None;
    for k in (1..=c_off).rev() {
        if net[k - 1] <= half && net[k] >= half {
            let frac = (half - net[k - 1]) / (net[k] - net[k - 1]).max(1e-12);
            lo_x = Some(frac.mul_add(x[l + k] - x[l + k - 1], x[l + k - 1]));
            break;
        }
    }
    let mut hi_x = None;
    for k in c_off..(net.len() - 1) {
        if net[k] >= half && net[k + 1] <= half {
            let frac = (net[k] - half) / (net[k] - net[k + 1]).max(1e-12);
            hi_x = Some(frac.mul_add(x[l + k + 1] - x[l + k], x[l + k]));
            break;
        }
    }
    Some(hi_x? - lo_x?)
}

#[test]
fn independent_raw_count_excess_on_all_real_spectra() {
    let files: &[(&str, bool)] = &[
        ("DetX_Th_Cyklotron.xml", true),
        ("HPGeEU152.TKA", false),
        ("103-GRF-Eu152.xml", false),
        ("Raysid-GRF-Eu152.xml", false),
        ("Raysid-GRF-bkg.xml", false),
        ("fontan.Spe", false),
    ];

    let cfg = PeakFinderConfig::default();

    for &(file, optional) in files {
        let path = spectrum_path(file);
        if optional && !path.exists() {
            continue;
        }
        let spec = load_spectrum(&path, file);
        let y = spec.get_foreground(false, false).unwrap();
        let y_slice = y.as_slice().unwrap();
        let x_slice = spec.x_axis.as_slice().unwrap();

        let res = find_peaks_with_config(y_slice, x_slice, &cfg).unwrap();
        let mut positive_raw = 0usize;
        let mut strong_raw = 0usize;
        let mut split_adjacent = 0usize;
        let mut min_isolated_z = f64::INFINITY;

        for (idx, &(l, c, r)) in res.peaks.iter().enumerate() {
            let (net, z_raw, max_idx) = independent_raw_roi_stats(y_slice, l, c, r);
            // Adjacent ROIs that share a valley/midpoint split (e.g. sub-Sparrow blends)
            // have one edge sitting on the saddle between peaks, which biases a naive
            // straight edge chord upward; track them separately from isolated ROIs.
            let touches_neighbor = (idx > 0 && res.peaks[idx - 1].2 >= l)
                || (idx + 1 < res.peaks.len() && res.peaks[idx + 1].0 <= r);

            if touches_neighbor {
                split_adjacent += 1;
            } else {
                min_isolated_z = min_isolated_z.min(z_raw);
            }
            if net > 0.0 {
                positive_raw += 1;
            }
            if z_raw >= 2.0 {
                strong_raw += 1;
            }
            assert!(
                max_idx >= l && max_idx <= r,
                "{file}: raw net maximum {max_idx} outside ROI [{l}, {r}]"
            );
            // Every isolated ROI MUST have genuine positive raw net counts directly in `y`.
            if !touches_neighbor {
                assert!(
                    net > 0.0 && z_raw >= 1.5,
                    "{file}: isolated ROI #{idx} ch=({l},{c},{r}) x={:.1} lacks raw count excess \
                     (net={net:.1}, z_raw={z_raw:.2})",
                    x_slice[c]
                );
            }
        }

        // Compare self-calibrated FWHM against empirical raw FWHM on strong isolated peaks.
        let mut fwhm_ratios: Vec<f64> = Vec::new();
        if let Some(cal) = res.resolution {
            for (idx, &(l, c, r)) in res.peaks.iter().enumerate() {
                let touches_neighbor = (idx > 0 && res.peaks[idx - 1].2 >= l)
                    || (idx + 1 < res.peaks.len() && res.peaks[idx + 1].0 <= r);
                if touches_neighbor {
                    continue;
                }
                let (_, z_raw, _) = independent_raw_roi_stats(y_slice, l, c, r);
                if z_raw >= 12.0
                    && let Some(emp_fwhm) = empirical_raw_fwhm_x(x_slice, y_slice, l, c, r)
                    && emp_fwhm > 0.0
                {
                    let pred_fwhm = cal.predict_fwhm_x(x_slice[c]);
                    fwhm_ratios.push(pred_fwhm / emp_fwhm);
                }
            }
        }
        fwhm_ratios.sort_by(f64::total_cmp);
        let med_ratio = if fwhm_ratios.is_empty() {
            f64::NAN
        } else {
            fwhm_ratios[fwhm_ratios.len() / 2]
        };

        println!(
            "[ground-truth:raw] {file:24} | total={} | pos_raw={} | z>=2={} | split_adj={} | \
             min_iso_z={:.2} | med(pred_fwhm/raw_fwhm)={:.3} (n={})",
            res.peaks.len(),
            positive_raw,
            strong_raw,
            split_adjacent,
            if min_isolated_z.is_finite() {
                min_isolated_z
            } else {
                0.0
            },
            med_ratio,
            fwhm_ratios.len(),
        );

        if !fwhm_ratios.is_empty() {
            assert!(
                (0.70..=1.35).contains(&med_ratio),
                "{file}: self-calibrated FWHM drifted from empirical raw FWHM (median ratio = {med_ratio:.3})"
            );
        }
    }
}

#[test]
fn calibrated_real_spectra_match_iaea_nuclear_gamma_energies() {
    let cfg = PeakFinderConfig::default();

    // 1. Eu-152 scintillator spectra: verify major IAEA/ENSDF Eu-152 gamma energies.
    // Published energies (keV): 121.8, 244.7, 344.3, 778.9, 964.1, 1085.8/1112.1, 1408.0.
    let eu152_lines: &[(f64, f64, &str)] = &[
        (121.8, 12.0, "Eu-152 121.8 keV"),
        (244.7, 15.0, "Eu-152 244.7 keV"),
        (344.3, 18.0, "Eu-152 344.3 keV"),
        (778.9, 25.0, "Eu-152 778.9 keV"),
        (964.1, 30.0, "Eu-152 964.1 keV"),
        (1085.8, 35.0, "Eu-152 1085.8 keV"),
        (1112.1, 35.0, "Eu-152 1112.1 keV"),
        (1408.0, 40.0, "Eu-152 1408.0 keV"),
    ];

    for (file, drift_pad) in [
        ("103-GRF-Eu152.xml", 0.0_f64),
        ("Raysid-GRF-Eu152.xml", 25.0_f64),
    ] {
        let path = spectrum_path(file);
        let spec = load_spectrum(&path, file);
        let y = spec.get_foreground(false, false).unwrap();
        let y_slice = y.as_slice().unwrap();
        let x_slice = spec.x_axis.as_slice().unwrap();
        let res = find_peaks_with_config(y_slice, x_slice, &cfg).unwrap();
        let energies: Vec<f64> = res.peaks.iter().map(|&(_, c, _)| x_slice[c]).collect();

        for &(e_ref, tol, label) in eu152_lines {
            let eff_tol = tol + drift_pad;
            let matched = energies.iter().any(|&e| (e - e_ref).abs() <= eff_tol);
            assert!(
                matched,
                "{file}: missing physical line {label} (±{eff_tol} keV) in detected energies {energies:?}"
            );
        }
        println!(
            "[ground-truth:iaea] {file:24} | matched all {}/{} major Eu-152 lines",
            eu152_lines.len(),
            eu152_lines.len()
        );
    }

    // 2. DetX_Th_Cyklotron.xml (HPGe): verify major Th-232 decay chain + annihilation/K-40 lines.
    let detx_path = spectrum_path("DetX_Th_Cyklotron.xml");
    if detx_path.exists() {
        let spec = load_spectrum(&detx_path, "DetX_Th_Cyklotron.xml");
        let y = spec.get_foreground(false, false).unwrap();
        let y_slice = y.as_slice().unwrap();
        let x_slice = spec.x_axis.as_slice().unwrap();
        let res = find_peaks_with_config(y_slice, x_slice, &cfg).unwrap();
        let energies: Vec<f64> = res.peaks.iter().map(|&(_, c, _)| x_slice[c]).collect();

        let th_lines: &[(f64, f64, &str)] = &[
            (238.6, 2.5, "Pb-212 238.6 keV"),
            (338.3, 2.5, "Ac-228 338.3 keV"),
            (511.0, 2.5, "e+/e- 511.0 keV"),
            (583.2, 2.5, "Tl-208 583.2 keV"),
            (727.3, 2.5, "Bi-212 727.3 keV"),
            (911.2, 2.5, "Ac-228 911.2 keV"),
            (969.0, 2.5, "Ac-228 969.0 keV"),
            (1460.8, 3.0, "K-40 1460.8 keV"),
            (2614.5, 4.0, "Tl-208 2614.5 keV"),
        ];
        for &(e_ref, tol, label) in th_lines {
            let matched = energies.iter().any(|&e| (e - e_ref).abs() <= tol);
            assert!(
                matched,
                "DetX_Th_Cyklotron.xml: missing physical line {label} (±{tol} keV)"
            );
        }
        println!(
            "[ground-truth:iaea] {:24} | matched all {}/{} major Th-232/K-40/511 lines",
            "DetX_Th_Cyklotron.xml",
            th_lines.len(),
            th_lines.len()
        );
    }
}
