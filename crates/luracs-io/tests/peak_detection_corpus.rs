//! Corpus integration tests validating peak detection ROI invariants across real spectra.

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    use luracs_domain::Spectrum;
    use luracs_io::{SpeParser, SpectrumParser as _, TkaParser, XmlParser};
    use luracs_numerics::{PeakFinderConfig, PeakFinderResult, find_peaks, find_peaks_with_config};

    fn usize_to_f64(val: usize) -> f64 {
        f64::from(u32::try_from(val).expect("channel count fits in u32"))
    }

    fn fmt_f64_list(vals: &[f64]) -> String {
        vals.iter()
            .map(|val| format!("{val:.1}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn fmt_roi_list(rois: &[(usize, usize, usize)]) -> String {
        rois.iter()
            .map(|&(left, center, right)| format!("({left}, {center}, {right})"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn log_line(msg: &str) {
        let mut stdout = std::io::stdout().lock();
        drop(writeln!(stdout, "{msg}"));
    }

    fn assert_roi_invariants(
        file: &str,
        label: &str,
        peaks: &[(usize, usize, usize)],
        n_ch: usize,
    ) {
        for &(left, center, right) in peaks {
            assert!(
                left < center && center < right,
                "{file} ({label}): invalid ROI ({left},{center},{right})"
            );
            assert!(
                right < n_ch,
                "{file} ({label}): ROI right {right} >= {n_ch}"
            );
        }
        for (idx, &(left1, center1, right1)) in peaks.iter().enumerate() {
            for &(left2, center2, right2) in peaks.iter().skip(idx.saturating_add(1_usize)) {
                let inter = right1.min(right2).saturating_sub(left1.max(left2));
                let min_w = right1
                    .saturating_sub(left1)
                    .min(right2.saturating_sub(left2))
                    .max(1_usize);
                assert!(
                    (usize_to_f64(inter) / usize_to_f64(min_w)) <= 0.5_f64,
                    "{file} ({label}): overlapping ROIs ({left1},{center1},{right1}) and ({left2},{center2},{right2})"
                );
            }
        }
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

    fn verify_detx_cyclotron(
        file: &str,
        res: &PeakFinderResult,
        y_slice: &[f64],
        x_slice: &[f64],
        centres_fmt: &str,
    ) {
        // Look-elsewhere N_eff trial factor at default s=4.0 keeps all 70 genuine >=4σ ROIs
        // while suppressing the 2 Eddington-boosted ~2.3σ lines (215.9 keV & 1886.8 keV).
        assert_eq!(
            res.peaks.len(),
            70_usize,
            "DetX_Th_Cyklotron.xml: expected 70 genuine >=4σ ROIs at s=4.0, got {} ([{centres_fmt}])",
            res.peaks.len()
        );
        assert!(
            res.peaks.iter().all(|&(_left, center, _right)| {
                let x_val = *x_slice.get(center).expect("center x");
                !(214.0_f64..=218.0_f64).contains(&x_val)
                    && !(1883.0_f64..=1891.0_f64).contains(&x_val)
            }),
            "DetX_Th_Cyklotron.xml: Eddington-biased 215.9/1886.8 keV lines must be suppressed at s=4.0 ([{centres_fmt}])"
        );

        let res_s34 = find_peaks_with_config(
            y_slice,
            x_slice,
            &PeakFinderConfig {
                sensitivity_sigma: 3.4_f64,
                ..PeakFinderConfig::default()
            },
        )
        .expect("find peaks at s=3.4");
        assert_roi_invariants(file, "multiscale_s=3.4", &res_s34.peaks, x_slice.len());
        assert!(
            res_s34.peaks.len() >= 72_usize,
            "DetX_Th_Cyklotron.xml: expected s=3.4 to recover weak trace lines (>=72), got {}",
            res_s34.peaks.len()
        );
        let has_216 = res_s34.peaks.iter().any(|&(_left, center, _right)| {
            (214.0_f64..=218.0_f64).contains(x_slice.get(center).expect("center x"))
        });
        let has_1887 = res_s34.peaks.iter().any(|&(_left, center, _right)| {
            (1883.0_f64..=1891.0_f64).contains(x_slice.get(center).expect("center x"))
        });
        assert!(
            has_216 && has_1887,
            "DetX_Th_Cyklotron.xml: expected s=3.4 to recover 215.9 and 1886.8 keV trace lines"
        );
    }

    fn verify_fontan(
        res: &PeakFinderResult,
        res_nosplit: &PeakFinderResult,
        x_slice: &[f64],
        centres_fmt: &str,
    ) {
        assert_eq!(
            res.peaks.len(),
            8_usize,
            "fontan.Spe: expected 8 ROIs (with 911+969 split), got {} ([{centres_fmt}])",
            res.peaks.len()
        );
        assert_eq!(
            res_nosplit.peaks.len(),
            7_usize,
            "fontan.Spe: expected 7 ROIs without blend split, got [{}]",
            fmt_roi_list(&res_nosplit.peaks)
        );
        assert!(
            res.peaks
                .iter()
                .all(|&(_left, center, _right)| *x_slice.get(center).expect("center x") > 60.0_f64),
            "fontan.Spe: unexpected ~15-25 keV LLD spike false positive in [{centres_fmt}]"
        );
        let low_e: Vec<(usize, usize, usize)> = res
            .peaks
            .iter()
            .copied()
            .filter(|&(_left, center, _right)| {
                (70.0_f64..=100.0_f64).contains(x_slice.get(center).expect("center x"))
            })
            .collect();
        assert_eq!(
            low_e.len(),
            1_usize,
            "fontan.Spe: expected 1 clean ROI on ~80-88 keV peak, got [{}] ([{centres_fmt}])",
            fmt_roi_list(&low_e)
        );
        let (left0, _center0, right0) = *low_e.first().expect("low energy ROI");
        let left0_x = *x_slice.get(left0).expect("left0 x");
        let right0_x = *x_slice.get(right0).expect("right0 x");
        assert!(
            (25.0_f64..=45.0_f64).contains(&left0_x),
            "fontan.Spe: expected ~80 keV ROI left bound near ~32 keV valley, got {left0_x:.1} keV (ch {left0})"
        );
        assert!(
            (135.0_f64..=180.0_f64).contains(&right0_x),
            "fontan.Spe: expected ~80 keV ROI right bound in ~135-180 keV, got {right0_x:.1} keV (ch {right0})"
        );
        for &(lo_kev, hi_kev, label) in &[
            (220.0_f64, 255.0_f64, "Pb-212 238.6 keV"),
            (330.0_f64, 370.0_f64, "Pb-214 351.9 keV"),
            (570.0_f64, 620.0_f64, "~592 keV"),
            (1400.0_f64, 1460.0_f64, "K-40 ~1426 keV"),
            (2450.0_f64, 2530.0_f64, "Tl-208 ~2492 keV"),
        ] {
            let found = res.peaks.iter().any(|&(_left, center, _right)| {
                (lo_kev..=hi_kev).contains(x_slice.get(center).expect("center x"))
            });
            assert!(found, "fontan.Spe: missing {label} peak in [{centres_fmt}]");
        }
        let ac228_count = res
            .peaks
            .iter()
            .filter(|&&(_left, center, _right)| {
                (870.0_f64..=995.0_f64).contains(x_slice.get(center).expect("center x"))
            })
            .count();
        assert_eq!(
            ac228_count, 2_usize,
            "fontan.Spe: expected Ac-228 911+969 keV blend to split into 2 ROIs, got {ac228_count} ([{centres_fmt}])"
        );
    }

    fn verify_multiscale_case(
        file: &str,
        path: &Path,
        min_exp: usize,
        max_exp: usize,
        cfg_split: &PeakFinderConfig<'_>,
        cfg_nosplit: &PeakFinderConfig<'_>,
    ) {
        let spec = load_spectrum(path, file);
        let fg = spec.get_foreground(false, false).expect("foreground");
        let y_slice = fg.as_slice().expect("contiguous y");
        let x_slice = spec.x_axis.as_slice().expect("contiguous x");

        // Warm up OnceLock filter bank before timing.
        drop(find_peaks_with_config(
            y_slice.get(..64_usize).expect("64 warm-up y"),
            x_slice.get(..64_usize).expect("64 warm-up x"),
            cfg_split,
        ));

        let start = Instant::now();
        let res = find_peaks_with_config(y_slice, x_slice, cfg_split).expect("split peaks");
        let elapsed_ms = start.elapsed().as_secs_f64() * 1_000.0_f64;
        let res_nosplit =
            find_peaks_with_config(y_slice, x_slice, cfg_nosplit).expect("nosplit peaks");

        assert!(res.diagnostics.is_multiscale());
        let (continuum, neg_snr) = res.diagnostics.traces();
        assert_eq!(continuum.len(), y_slice.len());
        assert_eq!(neg_snr.len(), y_slice.len());
        assert_roi_invariants(file, "multiscale+split", &res.peaks, x_slice.len());
        assert_roi_invariants(
            file,
            "multiscale_nosplit",
            &res_nosplit.peaks,
            x_slice.len(),
        );

        let centres_x: Vec<f64> = res
            .peaks
            .iter()
            .map(|&(_left, center, _right)| {
                (*x_slice.get(center).expect("center x") * 10.0_f64).round() / 10.0_f64
            })
            .collect();
        let centres_fmt = fmt_f64_list(&centres_x);
        log_line(&format!(
            "[corpus] {file:24} | split={} nosplit={} | time={elapsed_ms:.2} ms | centres=[{centres_fmt}]",
            res.peaks.len(),
            res_nosplit.peaks.len()
        ));

        assert!(
            res.peaks.len() >= min_exp && res.peaks.len() <= max_exp,
            "{file}: expected {min_exp}..={max_exp} peaks in default multiscale mode, got {} (centres=[{centres_fmt}])",
            res.peaks.len()
        );

        if file == "DetX_Th_Cyklotron.xml" || file == "HPGeEU152.TKA" {
            assert_eq!(
                res.peaks,
                res_nosplit.peaks,
                "{file}: split_blends must not alter HPGe ROIs (split={}, nosplit={})",
                res.peaks.len(),
                res_nosplit.peaks.len()
            );
        }
        if file == "DetX_Th_Cyklotron.xml" {
            verify_detx_cyclotron(file, &res, y_slice, x_slice, &centres_fmt);
        } else if file == "Raysid-GRF-bkg.xml" {
            for &(_left, center, _right) in &res.peaks {
                let x_val = *x_slice.get(center).expect("center x");
                assert!(
                    x_val > 1350.0_f64 && x_val < 1600.0_f64,
                    "unexpected background false positive at {x_val:.1} keV (ch {center})"
                );
            }
        } else if file == "103-GRF-Eu152.xml" || file == "Raysid-GRF-Eu152.xml" {
            let blend_count = res
                .peaks
                .iter()
                .filter(|&&(_left, center, _right)| {
                    (1040.0_f64..=1180.0_f64).contains(x_slice.get(center).expect("center x"))
                })
                .count();
            assert_eq!(
                blend_count, 2_usize,
                "{file}: expected Eu-152 1086+1112 keV blend to split into 2 ROIs, got {blend_count} ([{centres_fmt}])"
            );
        } else if file == "fontan.Spe" {
            verify_fontan(&res, &res_nosplit, x_slice, &centres_fmt);
        }
    }

    #[test]
    fn multiscale_default_config_across_all_test_spectra() {
        let cases: &[(&str, bool, usize, usize)] = &[
            ("DetX_Th_Cyklotron.xml", true, 60_usize, 120_usize),
            ("HPGeEU152.TKA", false, 32_usize, 65_usize),
            ("103-GRF-Eu152.xml", false, 9_usize, 16_usize),
            ("Raysid-GRF-Eu152.xml", false, 9_usize, 18_usize),
            ("Raysid-GRF-bkg.xml", false, 0_usize, 1_usize),
            ("fontan.Spe", false, 6_usize, 14_usize),
        ];

        let cfg_split = PeakFinderConfig::default();
        let cfg_nosplit = PeakFinderConfig {
            split_blends: false,
            ..PeakFinderConfig::default()
        };

        for &(file, optional, min_exp, max_exp) in cases {
            let path = spectrum_path(file);
            if optional && !path.exists() {
                continue;
            }
            verify_multiscale_case(file, &path, min_exp, max_exp, &cfg_split, &cfg_nosplit);
        }
    }

    #[test]
    fn peak_detection_across_all_test_spectra() {
        let cases: &[(&str, bool, &[usize], usize, usize)] = &[
            (
                "DetX_Th_Cyklotron.xml",
                true,
                &[5_usize, 7_usize, 11_usize, 15_usize],
                30_usize,
                300_usize,
            ),
            (
                "HPGeEU152.TKA",
                false,
                &[5_usize, 7_usize, 11_usize],
                15_usize,
                150_usize,
            ),
            (
                "103-GRF-Eu152.xml",
                false,
                &[11_usize, 15_usize, 21_usize],
                5_usize,
                30_usize,
            ),
            (
                "Raysid-GRF-Eu152.xml",
                false,
                &[11_usize, 15_usize, 21_usize, 31_usize],
                4_usize,
                30_usize,
            ),
            (
                "Raysid-GRF-bkg.xml",
                false,
                &[15_usize, 21_usize, 31_usize],
                0_usize,
                10_usize,
            ),
            (
                "fontan.Spe",
                false,
                &[15_usize, 21_usize, 31_usize],
                3_usize,
                20_usize,
            ),
        ];

        for &(file, optional, windows, min_expected_best, max_expected_best) in cases {
            let path = spectrum_path(file);
            if optional && !path.exists() {
                continue;
            }
            let spec = load_spectrum(&path, file);
            let fg = spec.get_foreground(false, false).expect("foreground");
            let y_slice = fg.as_slice().expect("contiguous y");
            let x_slice = spec.x_axis.as_slice().expect("contiguous x");

            let mut best_count = 0_usize;

            for &win_len in windows {
                let res = find_peaks(y_slice, x_slice, win_len).expect("find_peaks");
                assert!(!res.diagnostics.is_multiscale());
                best_count = best_count.max(res.peaks.len());
                assert_roi_invariants(file, &format!("wl={win_len}"), &res.peaks, x_slice.len());
            }

            assert!(
                best_count >= min_expected_best && best_count <= max_expected_best,
                "{file}: expected {min_expected_best}..={max_expected_best} peaks in best window, got {best_count}"
            );
        }
    }

    #[test]
    fn scale_offset_invariance_and_bkg_sub_count_space_on_real_hpge() {
        let path = spectrum_path("DetX_Th_Cyklotron.xml");
        if !path.exists() {
            return;
        }
        let spec = load_spectrum(&path, "DetX_Th_Cyklotron.xml");
        let fg = spec.foreground.as_ref().expect("foreground");
        let y_vals = fg.y_axis.as_slice().expect("contiguous y");
        let x_kev = spec.x_axis.as_slice().expect("contiguous x");

        let x_ev: Vec<f64> = x_kev.iter().map(|&val| val * 1_000.0_f64).collect();
        let x_mev: Vec<f64> = x_kev.iter().map(|&val| val * 1e-3_f64).collect();
        let x_shift: Vec<f64> = x_kev.iter().map(|&val| val - 500.0_f64).collect();

        let cfg = PeakFinderConfig::default();
        let r_kev = find_peaks_with_config(y_vals, x_kev, &cfg).expect("keV");
        let r_ev = find_peaks_with_config(y_vals, &x_ev, &cfg).expect("eV");
        let r_mev = find_peaks_with_config(y_vals, &x_mev, &cfg).expect("MeV");
        let r_shift = find_peaks_with_config(y_vals, &x_shift, &cfg).expect("shift");

        assert_eq!(r_kev.peaks, r_ev.peaks, "eV vs keV ROI tuples must match");
        assert_eq!(r_kev.peaks, r_mev.peaks, "MeV vs keV ROI tuples must match");
        assert_eq!(
            r_kev.peaks, r_shift.peaks,
            "shifted vs keV ROI tuples must match"
        );

        let tka_path = spectrum_path("HPGeEU152.TKA");
        let tka_spec = load_spectrum(&tka_path, "HPGeEU152.TKA");
        let y_tka = tka_spec.get_foreground(false, false).expect("TKA fg");
        let x_uncal = tka_spec.x_axis.as_slice().expect("TKA x");
        let x_cal_kev: Vec<f64> = x_uncal
            .iter()
            .map(|&ch_val| ch_val.mul_add(0.4745_f64, 8.2_f64))
            .collect();
        let r_tka_uncal =
            find_peaks_with_config(y_tka.as_slice().expect("TKA y"), x_uncal, &cfg).expect("uncal");
        let r_tka_cal = find_peaks_with_config(y_tka.as_slice().expect("TKA y"), &x_cal_kev, &cfg)
            .expect("cal");
        assert_eq!(
            r_tka_uncal.peaks, r_tka_cal.peaks,
            "HPGeEU152 uncalibrated vs keV-calibrated ROI indices must match identically"
        );

        if let Some(bg) = &spec.background {
            let ratio = fg.live_time / bg.live_time;
            let y_net: Vec<f64> = fg
                .y_axis
                .iter()
                .zip(bg.y_axis.iter())
                .map(|(&fg_val, &bg_val)| ratio.mul_add(-bg_val, fg_val))
                .collect();
            let var: Vec<f64> = fg
                .y_axis
                .iter()
                .zip(bg.y_axis.iter())
                .map(|(&fg_val, &bg_val)| (ratio * ratio).mul_add(bg_val, fg_val).max(1.0_f64))
                .collect();

            let r_bkg_sub = find_peaks_with_config(
                &y_net,
                x_kev,
                &PeakFinderConfig {
                    variance: Some(&var),
                    ..PeakFinderConfig::default()
                },
            )
            .expect("bkg subtracted");
            assert_roi_invariants("DetX_BkgSub", "variance_wls", &r_bkg_sub.peaks, x_kev.len());
            assert!(
                r_bkg_sub.peaks.len() >= 25_usize,
                "expected >= 25 foreground-excess cyclotron/Th peaks after background subtraction, got {}",
                r_bkg_sub.peaks.len()
            );
        }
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
