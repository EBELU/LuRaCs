//! External calibrated benchmark scoring `luracs_numerics::peak_detection` against
//! Sandia National Laboratories' `InterSpec` reference spectra:
//!
//! 1. Six calibrated `.n42` spectra with embedded `<DHS:InterSpec><Peaks>` ground-truth
//!    centroids and Gaussian widths (`σ` in keV) across `NaI`, Detective-X `HPGe`, and Pu/U `HPGe`
//!    (316 ground-truth peaks total).
//! 2. Eighteen calibrated GADRAS DRF `.pcf` calibration-source spectra (8 `HPGe` + 10 3x3 `NaI`:
//!    Am-241, Cd-109, Co-57, Ba-133, Cs-137, Co-60, Na-22, Y-88, U-232, Na-22+F-18) scored
//!    against exact IAEA/ENSDF photopeak energies.
//!
//! Run `./scripts/download_benchmark_spectra.sh` to populate `tests/data/benchmarks/`.
//! If the directory is absent, tests skip cleanly so offline CI stays green.

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};
    use std::fs::{self, DirEntry};
    use std::io::Write as _;
    use std::path::{Path, PathBuf};

    use luracs_io::{SpeParser, SpectrumParser as _};
    use luracs_numerics::{PeakFinderConfig, PeakFinderResult, find_peaks_with_config};

    const PCF_CASES: &[(&str, f64, &[f64])] = &[
        ("hpge_drf/drf_cal_HPGe_Am241.pcf", 1.5_f64, &[59.54_f64]),
        ("hpge_drf/drf_cal_HPGe_Cd109.pcf", 1.5_f64, &[88.03_f64]),
        (
            "hpge_drf/drf_cal_HPGe_Co57.pcf",
            1.5_f64,
            &[122.06_f64, 136.47_f64],
        ),
        (
            "hpge_drf/drf_cal_HPGe_Ba133.pcf",
            2.0_f64,
            &[81.00_f64, 276.40_f64, 302.85_f64, 356.01_f64, 383.85_f64],
        ),
        ("hpge_drf/drf_cal_HPGe_Cs137.pcf", 2.0_f64, &[661.66_f64]),
        (
            "hpge_drf/drf_cal_HPGe_Co60.pcf",
            2.5_f64,
            &[1173.23_f64, 1332.49_f64],
        ),
        (
            "hpge_drf/drf_cal_HPGe_Na22.pcf",
            2.5_f64,
            &[511.00_f64, 1274.54_f64],
        ),
        (
            "hpge_drf/drf_cal_HPGe_U232.pcf",
            3.0_f64,
            &[238.63_f64, 583.19_f64, 727.33_f64, 860.56_f64, 2614.51_f64],
        ),
        ("nai_3x3_drf/drf_cal_NaI_am241.pcf", 6.0_f64, &[59.54_f64]),
        ("nai_3x3_drf/drf_cal_NaI_cd109.pcf", 6.0_f64, &[88.03_f64]),
        ("nai_3x3_drf/drf_cal_NaI_co57.pcf", 8.0_f64, &[122.06_f64]),
        (
            "nai_3x3_drf/drf_cal_NaI_ba133.pcf",
            12.0_f64,
            &[81.00_f64, 356.01_f64],
        ),
        ("nai_3x3_drf/drf_cal_NaI_cs137.pcf", 12.0_f64, &[661.66_f64]),
        (
            "nai_3x3_drf/drf_cal_NaI_co60.pcf",
            18.0_f64,
            &[1173.23_f64, 1332.49_f64],
        ),
        (
            "nai_3x3_drf/drf_cal_NaI_na22.pcf",
            18.0_f64,
            &[511.00_f64, 1274.54_f64],
        ),
        (
            "nai_3x3_drf/drf_cal_NaI_y88.pcf",
            20.0_f64,
            &[898.04_f64, 1836.06_f64],
        ),
        (
            "nai_3x3_drf/drf_cal_NaI_u232.pcf",
            25.0_f64,
            &[238.63_f64, 583.19_f64, 2614.51_f64],
        ),
        (
            "nai_3x3_drf/drf_cal_NaI_22Na_18F.pcf",
            18.0_f64,
            &[511.00_f64, 1274.54_f64],
        ),
    ];

    #[derive(Default)]
    struct IdbDetectorStats {
        fwhm_at_186_kev: Vec<f64>,
        pu_eligible: usize,
        pu_err_sum: f64,
        pu_matched: usize,
        spectra: usize,
        total_peaks: usize,
        u235_eligible: usize,
        u235_err_sum: f64,
        u235_matched: usize,
    }

    #[derive(Debug, Clone, Copy)]
    struct InterSpecPeak {
        centroid_kev: f64,
        sigma_kev: f64,
    }

    fn usize_to_f64(val: usize) -> f64 {
        f64::from(u32::try_from(val).expect("count fits in u32"))
    }

    fn fmt_f64_list(vals: &[f64]) -> String {
        vals.iter()
            .map(|val| format!("{val:.1}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn log_out(msg: &str) {
        let mut stdout = std::io::stdout().lock();
        drop(writeln!(stdout, "{msg}"));
    }

    fn log_err(msg: &str) {
        let mut stderr = std::io::stderr().lock();
        drop(writeln!(stderr, "{msg}"));
    }

    fn check_idb_roi_invariants(
        path: &Path,
        peaks: &[(usize, usize, usize)],
        n_ch: usize,
        invariant_errors: &mut Vec<String>,
    ) {
        for &(left, center, right) in peaks {
            if !(left < center && center < right && right < n_ch) {
                invariant_errors.push(format!(
                    "{}: invalid ROI ({left},{center},{right})",
                    path.display()
                ));
            }
        }
        for (idx, &(left1, center1, right1)) in peaks.iter().enumerate() {
            for &(left2, center2, right2) in peaks.iter().skip(idx.saturating_add(1_usize)) {
                let inter = right1.min(right2).saturating_sub(left1.max(left2));
                let min_w = right1
                    .saturating_sub(left1)
                    .min(right2.saturating_sub(left2))
                    .max(1_usize);
                if (usize_to_f64(inter) / usize_to_f64(min_w)) > 0.5_f64 {
                    invariant_errors.push(format!(
                        "{}: overlapping ROIs ({left1},{center1},{right1}) and ({left2},{center2},{right2})",
                        path.display()
                    ));
                }
            }
        }
    }

    fn score_idb_spectrum(
        path: &Path,
        cfg: &PeakFinderConfig<'_>,
        by_det: &mut BTreeMap<String, IdbDetectorStats>,
        parse_errors: &mut usize,
        invariant_errors: &mut Vec<String>,
    ) {
        let (detector, material) = parse_idb_header_meta(path);
        let Ok(parser) = SpeParser::open(path) else {
            *parse_errors = parse_errors.saturating_add(1_usize);
            return;
        };
        let Ok(spec) = parser.get_spectrum() else {
            *parse_errors = parse_errors.saturating_add(1_usize);
            return;
        };
        let Some(fg) = spec.get_foreground(false, false) else {
            *parse_errors = parse_errors.saturating_add(1_usize);
            return;
        };
        let y_slice = fg.as_slice().expect("contiguous y");
        let x_slice = spec.x_axis.as_slice().expect("contiguous x");
        let n_ch = x_slice.len();
        if n_ch < 32_usize {
            return;
        }

        let res = find_peaks_with_config(y_slice, x_slice, cfg).expect("find_peaks on IDB file");
        check_idb_roi_invariants(path, &res.peaks, n_ch, invariant_errors);

        let stats = by_det.entry(detector.clone()).or_default();
        stats.spectra = stats.spectra.saturating_add(1_usize);
        stats.total_peaks = stats.total_peaks.saturating_add(res.peaks.len());

        let x_min = *x_slice.first().expect("x_min");
        let x_max = *x_slice.last().expect("x_max");
        let det_e: Vec<f64> = res
            .peaks
            .iter()
            .map(|&(_left, center, _right)| *x_slice.get(center).expect("center x"))
            .collect();
        let tol_kev = match detector.as_str() {
            "HPGe" => 2.5_f64,
            "CdTe" | "CZT" => 6.0_f64,
            _ => 15.0_f64,
        };

        if material == "U" && x_min < 150.0_f64 && x_max > 220.0_f64 {
            stats.u235_eligible = stats.u235_eligible.saturating_add(1_usize);
            if let Some(err) = det_e
                .iter()
                .map(|&energy| (energy - 185.72_f64).abs())
                .min_by(f64::total_cmp)
                && err <= tol_kev
            {
                stats.u235_matched = stats.u235_matched.saturating_add(1_usize);
                stats.u235_err_sum += err;
            }
        }
        if (material == "Pu" || material == "MOX") && x_min < 50.0_f64 && x_max > 100.0_f64 {
            let ref_e = if x_max > 460.0_f64 {
                413.71_f64
            } else {
                59.54_f64
            };
            stats.pu_eligible = stats.pu_eligible.saturating_add(1_usize);
            if let Some(err) = det_e
                .iter()
                .map(|&energy| (energy - ref_e).abs())
                .min_by(f64::total_cmp)
                && err <= tol_kev
            {
                stats.pu_matched = stats.pu_matched.saturating_add(1_usize);
                stats.pu_err_sum += err;
            }
        }
        if let Some(cal) = res.resolution
            && x_min < 150.0_f64
            && x_max > 220.0_f64
        {
            let fwhm = cal.predict_fwhm_x(185.72_f64);
            if fwhm.is_finite() && fwhm > 0.0_f64 && fwhm < 100.0_f64 {
                stats.fwhm_at_186_kev.push(fwhm);
            }
        }
    }

    fn print_idb_summary(
        files_len: usize,
        parse_errors: usize,
        invariant_errors: &[String],
        by_det: BTreeMap<String, IdbDetectorStats>,
    ) {
        log_out(&format!(
            "[benchmark:iaea-idb] processed={files_len} files | parse_errors={parse_errors} | invariant_errors={}",
            invariant_errors.len()
        ));
        for (det, mut stats) in by_det {
            stats.fwhm_at_186_kev.sort_by(f64::total_cmp);
            let med_fwhm = stats
                .fwhm_at_186_kev
                .get(stats.fwhm_at_186_kev.len() / 2_usize)
                .copied()
                .unwrap_or(f64::NAN);
            let u_err = if stats.u235_matched > 0_usize {
                stats.u235_err_sum / usize_to_f64(stats.u235_matched)
            } else {
                f64::NAN
            };
            let pu_err = if stats.pu_matched > 0_usize {
                stats.pu_err_sum / usize_to_f64(stats.pu_matched)
            } else {
                f64::NAN
            };
            log_out(&format!(
                "  {det:6} | n={:3} | avg_peaks={:5.1} | U-235 185.7keV: {:3}/{:3} (mean_err={u_err:5.2} keV) | Pu/Am ref: {:3}/{:3} (mean_err={pu_err:5.2} keV) | med_FWHM@186keV={med_fwhm:5.2} keV",
                stats.spectra,
                usize_to_f64(stats.total_peaks) / usize_to_f64(stats.spectra.max(1_usize)),
                stats.u235_matched,
                stats.u235_eligible,
                stats.pu_matched,
                stats.pu_eligible,
            ));
        }
    }

    #[test]
    fn benchmark_against_iaea_idb_reference_corpus() {
        let idb_dir = benchmark_dir().join("idb");
        if !idb_dir.exists() {
            log_err(&format!(
                "[benchmark] skipping IAEA IDB suite: {} not found",
                idb_dir.display()
            ));
            return;
        }

        let mut files: Vec<PathBuf> = fs::read_dir(&idb_dir)
            .expect("read idb dir")
            .filter_map(Result::ok)
            .map(|entry: DirEntry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("spe"))
            })
            .collect();
        files.sort();

        let cfg = PeakFinderConfig::default();
        let mut by_det: BTreeMap<String, IdbDetectorStats> = BTreeMap::new();
        let mut parse_errors = 0_usize;
        let mut invariant_errors = Vec::new();

        for path in &files {
            score_idb_spectrum(
                path,
                &cfg,
                &mut by_det,
                &mut parse_errors,
                &mut invariant_errors,
            );
        }

        print_idb_summary(files.len(), parse_errors, &invariant_errors, by_det);

        assert_eq!(
            parse_errors, 0_usize,
            "unexpected SpeParser errors on IAEA IDB"
        );
        assert!(
            invariant_errors.is_empty(),
            "ROI invariant violations on IAEA IDB:\n{}",
            invariant_errors.join("\n")
        );
    }

    fn run_pcf_case(
        root: &Path,
        rel: &str,
        tol: f64,
        expected_lines: &[f64],
        cfg: &PeakFinderConfig<'_>,
        failures: &mut Vec<String>,
    ) -> (usize, usize, f64, usize, bool) {
        let path = root.join(rel);
        let (x_vals, y_vals) = parse_gadras_pcf(&path);
        let res = find_peaks_with_config(&y_vals, &x_vals, cfg).expect("find_peaks on pcf");
        let det_e: Vec<f64> = res
            .peaks
            .iter()
            .map(|&(_left, center, _right)| *x_vals.get(center).expect("center x"))
            .collect();
        let is_hpge = rel.starts_with("hpge_drf/");

        let mut errs = Vec::new();
        let mut err_sum = 0.0_f64;
        for &e_ref in expected_lines {
            let nearest = det_e
                .iter()
                .copied()
                .min_by(|lhs, rhs| (lhs - e_ref).abs().total_cmp(&(rhs - e_ref).abs()));
            if let Some(det_energy) = nearest
                && (det_energy - e_ref).abs() <= tol
            {
                let err = (det_energy - e_ref).abs();
                errs.push(err);
                err_sum += err;
            } else {
                failures.push(format!(
                    "{rel}: missed {e_ref:.2} keV (±{tol} keV); detected=[{}]",
                    fmt_f64_list(&det_e)
                ));
            }
        }
        let max_err = errs.iter().copied().fold(0.0_f64, f64::max);
        log_out(&format!(
            "[benchmark:pcf] {rel:38} | n={:4} det={:2} | lines={}/{} | max_err={max_err:.2} keV",
            y_vals.len(),
            res.peaks.len(),
            errs.len(),
            expected_lines.len(),
        ));
        (
            expected_lines.len(),
            errs.len(),
            err_sum,
            errs.len(),
            is_hpge,
        )
    }

    #[test]
    fn benchmark_against_sandia_drf_calibration_pcf_sources() {
        let root = benchmark_dir();
        if !root.join("hpge_drf").exists() || !root.join("nai_3x3_drf").exists() {
            log_err(&format!(
                "[benchmark] skipping DRF .pcf suite: {} not found",
                root.display()
            ));
            return;
        }

        let cfg = PeakFinderConfig::default();
        let mut total_lines = 0_usize;
        let mut matched_lines = 0_usize;
        let mut hpge_err_sum = 0.0_f64;
        let mut hpge_err_n = 0_usize;
        let mut nai_err_sum = 0.0_f64;
        let mut nai_err_n = 0_usize;
        let mut failures = Vec::new();

        for &(rel, tol, expected_lines) in PCF_CASES {
            if !root.join(rel).exists() {
                continue;
            }
            let (case_total, case_matched, err_sum, err_n, is_hpge) =
                run_pcf_case(&root, rel, tol, expected_lines, &cfg, &mut failures);
            total_lines = total_lines.saturating_add(case_total);
            matched_lines = matched_lines.saturating_add(case_matched);
            if is_hpge {
                hpge_err_sum += err_sum;
                hpge_err_n = hpge_err_n.saturating_add(err_n);
            } else {
                nai_err_sum += err_sum;
                nai_err_n = nai_err_n.saturating_add(err_n);
            }
        }

        log_out(&format!(
            "[benchmark:pcf-summary] matched={matched_lines}/{total_lines} | HPGe mean_err={:.3} keV (n={hpge_err_n}) | NaI mean_err={:.2} keV (n={nai_err_n})",
            hpge_err_sum / usize_to_f64(hpge_err_n.max(1_usize)),
            nai_err_sum / usize_to_f64(nai_err_n.max(1_usize)),
        ));
        assert!(
            failures.is_empty(),
            "PCF DRF benchmark failures:\n{}",
            failures.join("\n")
        );
    }

    fn score_n42_case(
        label: &str,
        y_slice: &[f64],
        res: &PeakFinderResult,
        det_energies: &[f64],
        gt_peaks: &[InterSpecPeak],
        thresholds: (f64, f64),
        failures: &mut Vec<String>,
    ) {
        let (match_tol_sigma, min_recall) = thresholds;
        let mut matched = 0_usize;
        let mut abs_err_sum = 0.0_f64;
        let mut abs_err_max = 0.0_f64;
        let mut sigma_ratios = Vec::new();
        let mut missed = Vec::new();

        for gt in gt_peaks {
            let tol = (match_tol_sigma * gt.sigma_kev).max(2.0_f64);
            let nearest = det_energies.iter().copied().min_by(|lhs, rhs| {
                (lhs - gt.centroid_kev)
                    .abs()
                    .total_cmp(&(rhs - gt.centroid_kev).abs())
            });

            if let Some(det_e) = nearest
                && (det_e - gt.centroid_kev).abs() <= tol
            {
                matched = matched.saturating_add(1_usize);
                let err = (det_e - gt.centroid_kev).abs();
                abs_err_sum += err;
                abs_err_max = abs_err_max.max(err);
                if let Some(cal) = res.resolution {
                    sigma_ratios.push(cal.predict_sigma_x(gt.centroid_kev) / gt.sigma_kev);
                }
            } else {
                missed.push((gt.centroid_kev * 10.0_f64).round() / 10.0_f64);
            }
        }

        let recall = if gt_peaks.is_empty() {
            1.0_f64
        } else {
            usize_to_f64(matched) / usize_to_f64(gt_peaks.len())
        };
        let mean_err = if matched > 0_usize {
            abs_err_sum / usize_to_f64(matched)
        } else {
            0.0_f64
        };
        sigma_ratios.sort_by(f64::total_cmp);
        let med_sig_ratio = sigma_ratios
            .get(sigma_ratios.len() / 2_usize)
            .copied()
            .unwrap_or(f64::NAN);

        log_out(&format!(
            "[benchmark:n42] {label:40} | n={:5} det={:3} gt={:3} | recall={matched:3}/{:3} ({:5.1}%) | err: mean={mean_err:.2} max={abs_err_max:.2} keV | med(pred_σ/gt_σ)={med_sig_ratio:.3}",
            y_slice.len(),
            res.peaks.len(),
            gt_peaks.len(),
            gt_peaks.len(),
            100.0_f64 * recall,
        ));

        if recall < min_recall {
            failures.push(format!(
                "{label}: recall {:.1}% < {:.1}% (missed=[{}])",
                100.0_f64 * recall,
                100.0_f64 * min_recall,
                fmt_f64_list(&missed)
            ));
        }
        if !sigma_ratios.is_empty() && !(0.70_f64..=1.35_f64).contains(&med_sig_ratio) {
            failures.push(format!(
                "{label}: self-calibrated sigma drifted from InterSpec ground truth (median ratio = {med_sig_ratio:.3})"
            ));
        }
    }

    #[test]
    fn benchmark_against_sandia_interspec_calibrated_n42_ground_truth() {
        let root = benchmark_dir();
        if !root.join("examples").exists() {
            log_err(&format!(
                "[benchmark] skipping: {} not found (run ./scripts/download_benchmark_spectra.sh)",
                root.display()
            ));
            return;
        }

        let cases: &[(&str, f64, f64)] = &[
            ("examples/cargo_container_3x3NaI.n42", 2.0_f64, 0.65_f64),
            ("examples/buried_source_40pct_HPGe.n42", 2.5_f64, 0.85_f64),
            ("examples/uranium_40pct_HPGe_15cm.n42", 2.5_f64, 0.65_f64),
            (
                "interspec_showcase/spectra/in-situ_example/exemplar.n42",
                2.5_f64,
                0.70_f64,
            ),
            (
                "interspec_showcase/spectra/relative_eff_spectra/Disk C1153a_5 (AE3204).n42",
                2.5_f64,
                0.50_f64,
            ),
            (
                "interspec_showcase/spectra/relative_eff_spectra/EnrichUraniumExample(20%)_withPeaks.n42",
                2.5_f64,
                0.70_f64,
            ),
        ];

        let cfg = PeakFinderConfig::default();
        let mut failures = Vec::new();

        for &(rel, match_tol_sigma, min_recall) in cases {
            let path = root.join(rel);
            if !path.exists() {
                continue;
            }
            let label = path.file_name().expect("file name").to_string_lossy();
            let (x_slice, y_slice, gt_peaks) = parse_interspec_n42(&path);
            assert!(
                !gt_peaks.is_empty(),
                "{label}: failed to parse embedded InterSpec ground-truth peaks"
            );

            let res = find_peaks_with_config(&y_slice, &x_slice, &cfg).expect("find_peaks on n42");
            let det_energies: Vec<f64> = res
                .peaks
                .iter()
                .map(|&(_left, center, _right)| *x_slice.get(center).expect("center x"))
                .collect();
            score_n42_case(
                &label,
                &y_slice,
                &res,
                &det_energies,
                &gt_peaks,
                (match_tol_sigma, min_recall),
                &mut failures,
            );
        }
        assert!(
            failures.is_empty(),
            "N42 benchmark failures:\n{}",
            failures.join("\n")
        );
    }

    fn benchmark_dir() -> PathBuf {
        if let Some(dir) = std::env::var_os("LURACS_BENCHMARK_DATA_DIR") {
            return PathBuf::from(dir);
        }
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/data/benchmarks")
    }

    /// Minimal GADRAS `.pcf` binary reader for Sandia DRF calibration spectra.
    ///
    /// Record 0 is the 256-byte file header; records 1..=81 hold optional deviation pairs;
    /// record 82 holds the 256-byte spectrum header (`c0` @ +224, `gain` @ +228, `c2` @ +232,
    /// `n_ch` @ +252); records 83+ hold `n_ch` little-endian `f32` counts.
    fn parse_gadras_pcf(path: &Path) -> (Vec<f64>, Vec<f64>) {
        let bytes = fs::read(path).expect("read .pcf file");
        let hdr_off = 82_usize.saturating_mul(256_usize);
        assert!(
            bytes.len() > hdr_off.saturating_add(256_usize),
            "{}: truncated .pcf file",
            path.display()
        );
        let read_f32 = |off: usize| -> f64 {
            let chunk: [u8; 4] = bytes
                .get(off..off.saturating_add(4_usize))
                .expect("f32 bytes")
                .try_into()
                .expect("4-byte array");
            f64::from(f32::from_le_bytes(chunk))
        };
        let coeff0 = read_f32(hdr_off.saturating_add(224_usize));
        let gain = read_f32(hdr_off.saturating_add(228_usize));
        let coeff2 = read_f32(hdr_off.saturating_add(232_usize));
        let n_ch_bytes: [u8; 4] = bytes
            .get(hdr_off.saturating_add(252_usize)..hdr_off.saturating_add(256_usize))
            .expect("n_ch bytes")
            .try_into()
            .expect("4-byte array");
        let n_ch = usize::try_from(i32::from_le_bytes(n_ch_bytes)).expect("non-negative n_ch");
        let data_off = hdr_off.saturating_add(256_usize);
        assert!(
            bytes.len() >= data_off.saturating_add(n_ch.saturating_mul(4_usize)),
            "{}: insufficient channel data for {n_ch} channels",
            path.display()
        );

        let mut y_vals = Vec::with_capacity(n_ch);
        let mut x_vals = Vec::with_capacity(n_ch);
        let n_f = usize_to_f64(n_ch);
        for idx in 0_usize..n_ch {
            let count = read_f32(data_off.saturating_add(idx.saturating_mul(4_usize))).max(0.0_f64);
            let frac = usize_to_f64(idx) / n_f;
            let energy = coeff2.mul_add(frac * frac, gain.mul_add(frac, coeff0));
            y_vals.push(count);
            x_vals.push(energy);
        }
        (x_vals, y_vals)
    }

    fn parse_idb_header_meta(path: &Path) -> (String, String) {
        let raw = fs::read(path).expect("read IDB .spe");
        let head =
            String::from_utf8_lossy(raw.get(..raw.len().min(2048_usize)).expect("head slice"));
        let mut detector = "Unknown".to_owned();
        let mut material = "Unknown".to_owned();
        for line in head.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("Detector:") {
                detector = rest
                    .split('(')
                    .next()
                    .unwrap_or("Unknown")
                    .trim()
                    .to_owned();
            } else if let Some(rest) = trimmed.strip_prefix("Material type:") {
                material = rest.trim().to_owned();
            }
        }
        (detector, material)
    }

    fn parse_interspec_calibration(xml: &str) -> Vec<f64> {
        let (_before, cal_after) = xml
            .split_once("<CoefficientValues>")
            .expect("missing <CoefficientValues>");
        let (cal_body, _rest) = cal_after
            .split_once("</CoefficientValues>")
            .expect("missing </CoefficientValues>");
        cal_body
            .split_whitespace()
            .map(|tok| tok.parse::<f64>().expect("valid calibration float"))
            .collect()
    }

    fn parse_interspec_foreground(xml: &str) -> (Option<String>, Vec<f64>) {
        let displayed_num = xml
            .split_once("<DisplayedSampleNumbers>")
            .and_then(|(_pre, after)| after.split_once("</DisplayedSampleNumbers>"))
            .and_then(|(body, _post)| body.split_whitespace().next().map(str::to_owned));
        let sample_marker = displayed_num
            .as_deref()
            .map(|num| format!("<RadMeasurement id=\"Sample{num}\">"));
        let after_fg = sample_marker
            .as_deref()
            .and_then(|marker| xml.split_once(marker).map(|(_pre, post)| post))
            .or_else(|| {
                xml.split_once("<MeasurementClassCode>Foreground</MeasurementClassCode>")
                    .map(|(_pre, post)| post)
            })
            .expect("missing Foreground measurement");
        let (_pre_cd, after_open) = after_fg
            .split_once("<ChannelData")
            .expect("missing <ChannelData");
        let (_attrs, after_gt) = after_open
            .split_once('>')
            .expect("missing > on ChannelData");
        let (cd_body, _post) = after_gt
            .split_once("</ChannelData>")
            .expect("missing </ChannelData>");
        let y_vals = cd_body
            .split_whitespace()
            .map(|tok| tok.parse::<f64>().expect("valid channel count"))
            .collect();
        (displayed_num, y_vals)
    }

    fn parse_allowed_peak_ids(xml: &str, displayed_num: Option<&str>) -> Option<HashSet<usize>> {
        if !xml.contains("<PeakSet") {
            return None;
        }
        let sample_tag = displayed_num.map(|num| format!("<SampleNumbers>{num}</SampleNumbers>"));
        let mut ids = HashSet::new();
        let mut scan = xml;
        while let Some((_pre, after)) = scan.split_once("<PeakSet") {
            let Some((block, rest)) = after.split_once("</PeakSet>") else {
                break;
            };
            scan = rest;
            if sample_tag.as_deref().is_none_or(|tag| block.contains(tag))
                && let Some((_before_ids, after_ids)) = block.split_once("<PeakIds>")
                && let Some((id_body, _post)) = after_ids.split_once("</PeakIds>")
            {
                for tok in id_body.split_whitespace() {
                    if let Ok(id_val) = tok.parse::<usize>() {
                        ids.insert(id_val);
                    }
                }
            }
        }
        (!ids.is_empty()).then_some(ids)
    }

    fn extract_first_tag_f64(block: &str, tag: &str) -> Option<f64> {
        let open_pat = format!("<{tag}");
        let close_pat = format!("</{tag}>");
        let (_pre, after_open) = block.split_once(&open_pat)?;
        let (_attrs, after_gt) = after_open.split_once('>')?;
        let (body, _post) = after_gt.split_once(&close_pat)?;
        body.split_whitespace().next()?.parse::<f64>().ok()
    }

    fn parse_interspec_peaks(
        xml: &str,
        allowed_ids: Option<&HashSet<usize>>,
    ) -> Vec<InterSpecPeak> {
        let mut peaks = Vec::new();
        let mut rest = xml;
        while let Some((_pre, after)) = rest.split_once("<Peak ") {
            let Some((block, tail)) = after.split_once("</Peak>") else {
                break;
            };
            rest = tail;

            if let Some(allowed) = allowed_ids {
                let header = block.split('>').next().unwrap_or("");
                let id_val = header
                    .split_once("id=\"")
                    .and_then(|(_lhs, rhs)| rhs.split_once('"'))
                    .and_then(|(raw_id, _rest)| raw_id.parse::<usize>().ok());
                if id_val.is_none_or(|peak_id| !allowed.contains(&peak_id)) {
                    continue;
                }
            }

            if let (Some(centroid_kev), Some(sigma_kev)) = (
                extract_first_tag_f64(block, "Centroid"),
                extract_first_tag_f64(block, "Width"),
            ) && centroid_kev.is_finite()
                && sigma_kev.is_finite()
                && sigma_kev > 0.0_f64
            {
                peaks.push(InterSpecPeak {
                    centroid_kev,
                    sigma_kev,
                });
            }
        }
        peaks.sort_by(|lhs, rhs| lhs.centroid_kev.total_cmp(&rhs.centroid_kev));
        peaks
    }

    fn parse_interspec_n42(path: &Path) -> (Vec<f64>, Vec<f64>, Vec<InterSpecPeak>) {
        let xml = fs::read_to_string(path).expect("read .n42 XML");
        let coeffs = parse_interspec_calibration(&xml);
        let (displayed_num, y_vals) = parse_interspec_foreground(&xml);

        let x_vals: Vec<f64> = (0_usize..y_vals.len())
            .map(|idx| {
                let f_idx = usize_to_f64(idx);
                coeffs
                    .iter()
                    .enumerate()
                    .fold(0.0_f64, |acc, (pow, &coeff)| {
                        let pow_i32 = i32::try_from(pow).expect("poly degree fits in i32");
                        coeff.mul_add(f_idx.powi(pow_i32), acc)
                    })
            })
            .collect();

        let allowed_ids = parse_allowed_peak_ids(&xml, displayed_num.as_deref());
        let peaks = parse_interspec_peaks(&xml, allowed_ids.as_ref());
        (x_vals, y_vals, peaks)
    }
}
