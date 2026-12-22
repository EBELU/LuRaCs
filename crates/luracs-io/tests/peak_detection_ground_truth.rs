//! Independent raw-data and physical nuclear-data ground-truth verification
//! for `luracs_numerics::peak_detection` on real detector spectra.
//!
//! Deliberately avoids calling any `peak_detection` internals: evaluates every
//! emitted ROI directly against raw counts `spectrum_y[l..=r]` and published
//! IAEA/ENSDF gamma-ray energies.

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::path::{Path, PathBuf};

    use luracs_domain::Spectrum;
    use luracs_io::{SpeParser, SpectrumParser as _, TkaParser, XmlParser};
    use luracs_numerics::{PeakFinderConfig, PeakFinderResult, find_peaks_with_config};

    const EU152_LINES: &[(f64, f64, &str)] = &[
        (121.8_f64, 12.0_f64, "Eu-152 121.8 keV"),
        (244.7_f64, 15.0_f64, "Eu-152 244.7 keV"),
        (344.3_f64, 18.0_f64, "Eu-152 344.3 keV"),
        (778.9_f64, 25.0_f64, "Eu-152 778.9 keV"),
        (964.1_f64, 30.0_f64, "Eu-152 964.1 keV"),
        (1085.8_f64, 35.0_f64, "Eu-152 1085.8 keV"),
        (1112.1_f64, 35.0_f64, "Eu-152 1112.1 keV"),
        (1408.0_f64, 40.0_f64, "Eu-152 1408.0 keV"),
    ];

    const TH232_LINES: &[(f64, f64, &str)] = &[
        (238.6_f64, 2.5_f64, "Pb-212 238.6 keV"),
        (338.3_f64, 2.5_f64, "Ac-228 338.3 keV"),
        (511.0_f64, 2.5_f64, "e+/e- 511.0 keV"),
        (583.2_f64, 2.5_f64, "Tl-208 583.2 keV"),
        (727.3_f64, 2.5_f64, "Bi-212 727.3 keV"),
        (911.2_f64, 2.5_f64, "Ac-228 911.2 keV"),
        (969.0_f64, 2.5_f64, "Ac-228 969.0 keV"),
        (1460.8_f64, 3.0_f64, "K-40 1460.8 keV"),
        (2614.5_f64, 4.0_f64, "Tl-208 2614.5 keV"),
    ];

    fn usize_to_f64(val: usize) -> f64 {
        f64::from(u32::try_from(val).expect("channel index fits in u32"))
    }

    fn fmt_energies(energies: &[f64]) -> String {
        energies
            .iter()
            .map(|val| format!("{val:.1}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn log_line(msg: &str) {
        let mut stdout = std::io::stdout().lock();
        drop(writeln!(stdout, "{msg}"));
    }

    #[test]
    fn calibrated_real_spectra_match_iaea_nuclear_gamma_energies() {
        let cfg = PeakFinderConfig::default();

        for (file, drift_pad) in [
            ("103-GRF-Eu152.xml", 0.0_f64),
            ("Raysid-GRF-Eu152.xml", 25.0_f64),
        ] {
            let path = spectrum_path(file);
            let spec = load_spectrum(&path, file);
            let fg = spec.get_foreground(false, false).expect("foreground");
            let y_slice = fg.as_slice().expect("contiguous y");
            let x_slice = spec.x_axis.as_slice().expect("contiguous x");
            let res = find_peaks_with_config(y_slice, x_slice, &cfg).expect("find peaks");
            let energies: Vec<f64> = res
                .peaks
                .iter()
                .map(|&(_left, center, _right)| *x_slice.get(center).expect("center x"))
                .collect();

            for &(e_ref, tol, label) in EU152_LINES {
                let eff_tol = tol + drift_pad;
                let matched = energies.iter().any(|&val| (val - e_ref).abs() <= eff_tol);
                assert!(
                    matched,
                    "{file}: missing physical line {label} (±{eff_tol} keV) in [{}]",
                    fmt_energies(&energies)
                );
            }
            log_line(&format!(
                "[ground-truth:iaea] {file:24} | matched all {}/{} major Eu-152 lines",
                EU152_LINES.len(),
                EU152_LINES.len()
            ));
        }

        let detx_path = spectrum_path("DetX_Th_Cyklotron.xml");
        if detx_path.exists() {
            let spec = load_spectrum(&detx_path, "DetX_Th_Cyklotron.xml");
            let fg = spec.get_foreground(false, false).expect("foreground");
            let y_slice = fg.as_slice().expect("contiguous y");
            let x_slice = spec.x_axis.as_slice().expect("contiguous x");
            let res = find_peaks_with_config(y_slice, x_slice, &cfg).expect("find peaks");
            let energies: Vec<f64> = res
                .peaks
                .iter()
                .map(|&(_left, center, _right)| *x_slice.get(center).expect("center x"))
                .collect();

            for &(e_ref, tol, label) in TH232_LINES {
                let matched = energies.iter().any(|&val| (val - e_ref).abs() <= tol);
                assert!(
                    matched,
                    "DetX_Th_Cyklotron.xml: missing physical line {label} (±{tol} keV)"
                );
            }
            log_line(&format!(
                "[ground-truth:iaea] {:24} | matched all {}/{} major Th-232/K-40/511 lines",
                "DetX_Th_Cyklotron.xml",
                TH232_LINES.len(),
                TH232_LINES.len()
            ));
        }
    }

    fn find_half_max_crossings(
        net: &[f64],
        x_vals: &[f64],
        left: usize,
        c_off: usize,
        half: f64,
    ) -> Option<(f64, f64)> {
        let mut lo_x = None;
        for idx in (1_usize..=c_off).rev() {
            let prev = *net.get(idx.saturating_sub(1))?;
            let curr = *net.get(idx)?;
            if prev <= half && curr >= half {
                let frac = (half - prev) / (curr - prev).max(1e-12_f64);
                let x_lo = *x_vals.get(left.saturating_add(idx).saturating_sub(1))?;
                let x_hi = *x_vals.get(left.saturating_add(idx))?;
                lo_x = Some(frac.mul_add(x_hi - x_lo, x_lo));
                break;
            }
        }
        let mut hi_x = None;
        for idx in c_off..net.len().saturating_sub(1_usize) {
            let curr = *net.get(idx)?;
            let next = *net.get(idx.saturating_add(1_usize))?;
            if curr >= half && next <= half {
                let frac = (curr - half) / (curr - next).max(1e-12_f64);
                let x_lo = *x_vals.get(left.saturating_add(idx))?;
                let x_hi = *x_vals.get(left.saturating_add(idx).saturating_add(1_usize))?;
                hi_x = Some(frac.mul_add(x_hi - x_lo, x_lo));
                break;
            }
        }
        Some((lo_x?, hi_x?))
    }

    /// Measure empirical raw FWHM directly on an isolated strong ROI `[left..=right]`
    /// by finding the half-maximum crossings above the edge-anchored linear baseline.
    fn empirical_raw_fwhm_x(
        x_vals: &[f64],
        y_vals: &[f64],
        left: usize,
        center: usize,
        right: usize,
    ) -> Option<f64> {
        let width = right.saturating_sub(left).saturating_add(1_usize);
        if width < 7_usize {
            return None;
        }
        let edge = 3_usize.min((width / 4_usize).max(1_usize));
        let y_l = y_vals
            .get(left..left.saturating_add(edge))?
            .iter()
            .sum::<f64>()
            / usize_to_f64(edge);
        let r_start = right.saturating_add(1_usize).saturating_sub(edge);
        let y_r = y_vals.get(r_start..=right)?.iter().sum::<f64>() / usize_to_f64(edge);
        let span = usize_to_f64(right.saturating_sub(left).max(1_usize));
        let net: Vec<f64> = y_vals
            .get(left..=right)?
            .iter()
            .enumerate()
            .map(|(idx, &yi_val)| {
                let frac = usize_to_f64(idx) / span;
                yi_val - frac.mul_add(y_r - y_l, y_l).max(0.0_f64)
            })
            .collect();
        let c_off = center
            .saturating_sub(left)
            .min(net.len().saturating_sub(1_usize));
        let peak_h = *net.get(c_off)?;
        if peak_h <= 20.0_f64 {
            return None;
        }
        let (lo_x, hi_x) = find_half_max_crossings(&net, x_vals, left, c_off, 0.5_f64 * peak_h)?;
        Some(hi_x - lo_x)
    }

    fn roi_touches_neighbor(peaks: &[(usize, usize, usize)], idx: usize) -> bool {
        let (left, _center, right) = *peaks.get(idx).expect("peak index in range");
        let prev_touches = idx > 0_usize
            && peaks
                .get(idx.saturating_sub(1_usize))
                .is_some_and(|&(_p_l, _p_c, p_r)| p_r >= left);
        let next_touches = peaks
            .get(idx.saturating_add(1_usize))
            .is_some_and(|&(n_l, _n_c, _n_r)| n_l <= right);
        prev_touches || next_touches
    }

    fn compute_median_fwhm_ratio(
        res: &PeakFinderResult,
        x_slice: &[f64],
        y_slice: &[f64],
    ) -> Vec<f64> {
        let mut fwhm_ratios = Vec::new();
        let Some(cal) = res.resolution else {
            return fwhm_ratios;
        };
        for (idx, &(left, center, right)) in res.peaks.iter().enumerate() {
            if roi_touches_neighbor(&res.peaks, idx) {
                continue;
            }
            let (_, z_raw, _) = independent_raw_roi_stats(y_slice, left, center, right);
            if z_raw >= 12.0_f64
                && let Some(emp_fwhm) = empirical_raw_fwhm_x(x_slice, y_slice, left, center, right)
                && emp_fwhm > 0.0_f64
            {
                let x_center = *x_slice.get(center).expect("center x");
                fwhm_ratios.push(cal.predict_fwhm_x(x_center) / emp_fwhm);
            }
        }
        fwhm_ratios.sort_by(f64::total_cmp);
        fwhm_ratios
    }

    fn verify_spectrum_raw_excess(file: &str, path: &Path, cfg: &PeakFinderConfig<'_>) {
        let spec = load_spectrum(path, file);
        let fg = spec.get_foreground(false, false).expect("foreground");
        let y_slice = fg.as_slice().expect("contiguous y");
        let x_slice = spec.x_axis.as_slice().expect("contiguous x");

        let res = find_peaks_with_config(y_slice, x_slice, cfg).expect("find peaks");
        let mut positive_raw = 0_usize;
        let mut strong_raw = 0_usize;
        let mut split_adjacent = 0_usize;
        let mut min_isolated_z = f64::INFINITY;

        for (idx, &(left, center, right)) in res.peaks.iter().enumerate() {
            let (net, z_raw, max_idx) = independent_raw_roi_stats(y_slice, left, center, right);
            let touches_neighbor = roi_touches_neighbor(&res.peaks, idx);
            if touches_neighbor {
                split_adjacent = split_adjacent.saturating_add(1_usize);
            } else {
                min_isolated_z = min_isolated_z.min(z_raw);
            }
            if net > 0.0_f64 {
                positive_raw = positive_raw.saturating_add(1_usize);
            }
            if z_raw >= 2.0_f64 {
                strong_raw = strong_raw.saturating_add(1_usize);
            }
            assert!(
                max_idx >= left && max_idx <= right,
                "{file}: raw net maximum {max_idx} outside ROI [{left}, {right}]"
            );
            if !touches_neighbor {
                let x_center = *x_slice.get(center).expect("center x");
                assert!(
                    net > 0.0_f64 && z_raw >= 1.5_f64,
                    "{file}: isolated ROI #{idx} ch=({left},{center},{right}) x={x_center:.1} lacks raw count excess (net={net:.1}, z_raw={z_raw:.2})"
                );
            }
        }

        let fwhm_ratios = compute_median_fwhm_ratio(&res, x_slice, y_slice);
        let med_ratio = fwhm_ratios
            .get(fwhm_ratios.len() / 2_usize)
            .copied()
            .unwrap_or(f64::NAN);
        let min_iso_display = if min_isolated_z.is_finite() {
            min_isolated_z
        } else {
            0.0_f64
        };

        log_line(&format!(
            "[ground-truth:raw] {file:24} | total={} | pos_raw={positive_raw} | z>=2={strong_raw} | split_adj={split_adjacent} | min_iso_z={min_iso_display:.2} | med(pred_fwhm/raw_fwhm)={med_ratio:.3} (n={})",
            res.peaks.len(),
            fwhm_ratios.len()
        ));

        if !fwhm_ratios.is_empty() {
            assert!(
                (0.70_f64..=1.35_f64).contains(&med_ratio),
                "{file}: self-calibrated FWHM drifted from empirical raw FWHM (median ratio = {med_ratio:.3})"
            );
        }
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
            verify_spectrum_raw_excess(file, &path, &cfg);
        }
    }

    /// Model-independent raw-count net excess and Poisson z-score on `[left..=right]`.
    ///
    /// Uses a simple raw-count linear baseline anchored to the outer edge channels
    /// (no SNIP, no smoothing, no Cash solver, no Mexican-hat filter).
    fn independent_raw_roi_stats(
        y_vals: &[f64],
        left: usize,
        _center: usize,
        right: usize,
    ) -> (f64, f64, usize) {
        let width = right.saturating_sub(left).saturating_add(1_usize);
        let edge = 3_usize.min((width / 4_usize).max(1_usize));
        let y_l = y_vals
            .get(left..left.saturating_add(edge))
            .expect("left edge slice")
            .iter()
            .sum::<f64>()
            / usize_to_f64(edge);
        let r_start = right.saturating_add(1_usize).saturating_sub(edge);
        let y_r = y_vals
            .get(r_start..=right)
            .expect("right edge slice")
            .iter()
            .sum::<f64>()
            / usize_to_f64(edge);
        let span = usize_to_f64(right.saturating_sub(left).max(1_usize));

        let mut gross = 0.0_f64;
        let mut bkg = 0.0_f64;
        let mut max_idx = left;
        let mut max_net = f64::NEG_INFINITY;
        // On steep downward Compton slopes (y_l > 1.5 * y_r), a straight chord sits above the
        // exponential continuum; use the exact 2-endpoint exponential chord `y_l * (y_r/y_l)^t`
        // (still purely derived from the raw edge counts, with zero fitting).
        let use_exp_chord = y_l > 1.5_f64 * y_r && y_r > 1.0_f64;
        for (idx, &yi_val) in y_vals
            .get(left..=right)
            .expect("roi slice")
            .iter()
            .enumerate()
        {
            let frac = usize_to_f64(idx) / span;
            let bi_val = if use_exp_chord {
                y_l * (y_r / y_l).powf(frac)
            } else {
                frac.mul_add(y_r - y_l, y_l).max(0.0_f64)
            };
            gross += yi_val;
            bkg += bi_val;
            let net_i = yi_val - bi_val;
            if net_i > max_net {
                max_net = net_i;
                max_idx = left.saturating_add(idx);
            }
        }
        let net = gross - bkg;
        // Standard Currie/Covell counting variance: Var(Gross - Bkg) = Gross + (w / (2*edge)) * Bkg.
        let bkg_var_factor = usize_to_f64(width) / (2.0_f64 * usize_to_f64(edge));
        let sigma = bkg_var_factor.mul_add(bkg, gross).max(1.0_f64).sqrt();
        let z_raw = net / sigma;
        (net, z_raw, max_idx)
    }

    fn try_load_spectrum(path: &Path, filename: &str) -> Option<Spectrum> {
        let ext = Path::new(filename).extension()?.to_str()?;
        if ext.eq_ignore_ascii_case("xml") {
            XmlParser::open(path, false).ok()?.get_spectrum()
        } else if ext.eq_ignore_ascii_case("spe") {
            SpeParser::open(path).ok()?.get_spectrum().ok()
        } else if ext.eq_ignore_ascii_case("tka") {
            TkaParser::open(path).ok()?.get_spectrum().ok()
        } else {
            None
        }
    }

    fn load_spectrum(path: &Path, filename: &str) -> Spectrum {
        try_load_spectrum(path, filename).expect("supported test spectrum extension")
    }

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
}
