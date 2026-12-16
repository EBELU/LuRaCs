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

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use luracs_io::{SpeParser, SpectrumParser};
use luracs_numerics::{PeakFinderConfig, find_peaks_with_config};

#[derive(Default)]
struct IdbDetectorStats {
    spectra: usize,
    total_peaks: usize,
    u235_eligible: usize,
    u235_matched: usize,
    u235_err_sum: f64,
    pu_eligible: usize,
    pu_matched: usize,
    pu_err_sum: f64,
    fwhm_at_186_kev: Vec<f64>,
}

#[derive(Debug, Clone, Copy)]
struct InterSpecPeak {
    centroid_kev: f64,
    sigma_kev: f64,
}

#[test]
fn benchmark_against_iaea_idb_reference_corpus() {
    let idb_dir = benchmark_dir().join("idb");
    if !idb_dir.exists() {
        eprintln!(
            "[benchmark] skipping IAEA IDB suite: {} not found",
            idb_dir.display()
        );
        return;
    }

    let mut files: Vec<PathBuf> = fs::read_dir(&idb_dir)
        .expect("read idb dir")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("spe")))
        .collect();
    files.sort();

    let cfg = PeakFinderConfig::default();
    let mut by_det: BTreeMap<String, IdbDetectorStats> = BTreeMap::new();
    let mut parse_errors = 0usize;
    let mut invariant_errors = Vec::new();

    for path in &files {
        let (detector, material) = parse_idb_header_meta(path);
        let Ok(parser) = SpeParser::open(path) else {
            parse_errors += 1;
            continue;
        };
        let Ok(spec) = parser.get_spectrum() else {
            parse_errors += 1;
            continue;
        };
        let Some(y) = spec.get_foreground(false, false) else {
            parse_errors += 1;
            continue;
        };
        let y_slice = y.as_slice().unwrap();
        let x_slice = spec.x_axis.as_slice().unwrap();
        let n_ch = x_slice.len();
        if n_ch < 32 {
            continue;
        }

        let res = find_peaks_with_config(y_slice, x_slice, &cfg)
            .unwrap_or_else(|e| panic!("find_peaks failed on {}: {e}", path.display()));

        // Verify strict ROI invariants on every single spectrum.
        for &(l, c, r) in &res.peaks {
            if !(l < c && c < r && r < n_ch) {
                invariant_errors.push(format!("{}: invalid ROI ({l},{c},{r})", path.display()));
            }
        }
        for i in 0..res.peaks.len() {
            for j in (i + 1)..res.peaks.len() {
                let (l1, _, r1) = res.peaks[i];
                let (l2, _, r2) = res.peaks[j];
                let inter = r1.min(r2).saturating_sub(l1.max(l2));
                let min_w = (r1 - l1).min(r2 - l2).max(1);
                if (inter as f64 / min_w as f64) > 0.5 {
                    invariant_errors.push(format!(
                        "{}: overlapping ROIs {:?} and {:?}",
                        path.display(),
                        res.peaks[i],
                        res.peaks[j]
                    ));
                }
            }
        }

        let st = by_det.entry(detector.clone()).or_default();
        st.spectra += 1;
        st.total_peaks += res.peaks.len();

        let x_min = x_slice[0];
        let x_max = x_slice[n_ch - 1];
        let det_e: Vec<f64> = res.peaks.iter().map(|&(_, c, _)| x_slice[c]).collect();
        let tol_kev = match detector.as_str() {
            "HPGe" => 2.5,
            "CdTe" | "CZT" => 6.0,
            _ => 15.0,
        };

        // Check U-235 185.72 keV on Uranium spectra whose calibrated span covers 185.72 keV.
        if material == "U" && x_min < 150.0 && x_max > 220.0 {
            st.u235_eligible += 1;
            if let Some(err) = det_e
                .iter()
                .map(|&e| (e - 185.72).abs())
                .min_by(f64::total_cmp)
                && err <= tol_kev
            {
                st.u235_matched += 1;
                st.u235_err_sum += err;
            }
        }
        // Check Pu-239 413.71 keV (or Am-241 59.54 keV if spectrum stops below 450 keV) on Pu/MOX.
        if (material == "Pu" || material == "MOX") && x_min < 50.0 && x_max > 100.0 {
            let ref_e = if x_max > 460.0 { 413.71 } else { 59.54 };
            st.pu_eligible += 1;
            if let Some(err) = det_e
                .iter()
                .map(|&e| (e - ref_e).abs())
                .min_by(f64::total_cmp)
                && err <= tol_kev
            {
                st.pu_matched += 1;
                st.pu_err_sum += err;
            }
        }
        if let Some(cal) = res.resolution
            && x_min < 150.0
            && x_max > 220.0
        {
            let fwhm = cal.predict_fwhm_x(185.72);
            if fwhm.is_finite() && fwhm > 0.0 && fwhm < 100.0 {
                st.fwhm_at_186_kev.push(fwhm);
            }
        }
    }

    println!(
        "[benchmark:iaea-idb] processed={} files | parse_errors={parse_errors} | invariant_errors={}",
        files.len(),
        invariant_errors.len()
    );
    for (det, mut st) in by_det {
        st.fwhm_at_186_kev.sort_by(f64::total_cmp);
        let med_fwhm = if st.fwhm_at_186_kev.is_empty() {
            f64::NAN
        } else {
            st.fwhm_at_186_kev[st.fwhm_at_186_kev.len() / 2]
        };
        let u_err = if st.u235_matched > 0 {
            st.u235_err_sum / st.u235_matched as f64
        } else {
            f64::NAN
        };
        let pu_err = if st.pu_matched > 0 {
            st.pu_err_sum / st.pu_matched as f64
        } else {
            f64::NAN
        };
        println!(
            "  {det:6} | n={:3} | avg_peaks={:5.1} | U-235 185.7keV: {:3}/{:3} (mean_err={u_err:5.2} keV) | \
             Pu/Am ref: {:3}/{:3} (mean_err={pu_err:5.2} keV) | med_FWHM@186keV={med_fwhm:5.2} keV",
            st.spectra,
            st.total_peaks as f64 / st.spectra.max(1) as f64,
            st.u235_matched,
            st.u235_eligible,
            st.pu_matched,
            st.pu_eligible,
        );
    }

    assert_eq!(parse_errors, 0, "unexpected SpeParser errors on IAEA IDB");
    assert!(
        invariant_errors.is_empty(),
        "ROI invariant violations on IAEA IDB:\n{}",
        invariant_errors.join("\n")
    );
}

#[test]
fn benchmark_against_sandia_drf_calibration_pcf_sources() {
    let root = benchmark_dir();
    if !root.join("hpge_drf").exists() || !root.join("nai_3x3_drf").exists() {
        eprintln!(
            "[benchmark] skipping DRF .pcf suite: {} not found",
            root.display()
        );
        return;
    }

    // (relative_path, tolerance_kev, expected_iaea_photopeak_energies_kev)
    let pcf_cases: &[(&str, f64, &[f64])] = &[
        // HPGe 8192-ch DRF calibration sources
        ("hpge_drf/drf_cal_HPGe_Am241.pcf", 1.5, &[59.54]),
        ("hpge_drf/drf_cal_HPGe_Cd109.pcf", 1.5, &[88.03]),
        ("hpge_drf/drf_cal_HPGe_Co57.pcf", 1.5, &[122.06, 136.47]),
        (
            "hpge_drf/drf_cal_HPGe_Ba133.pcf",
            2.0,
            &[81.00, 276.40, 302.85, 356.01, 383.85],
        ),
        ("hpge_drf/drf_cal_HPGe_Cs137.pcf", 2.0, &[661.66]),
        ("hpge_drf/drf_cal_HPGe_Co60.pcf", 2.5, &[1173.23, 1332.49]),
        ("hpge_drf/drf_cal_HPGe_Na22.pcf", 2.5, &[511.00, 1274.54]),
        (
            "hpge_drf/drf_cal_HPGe_U232.pcf",
            3.0,
            &[238.63, 583.19, 727.33, 860.56, 2614.51],
        ),
        // 3x3 NaI(Tl) 1024-ch DRF calibration sources
        ("nai_3x3_drf/drf_cal_NaI_am241.pcf", 6.0, &[59.54]),
        ("nai_3x3_drf/drf_cal_NaI_cd109.pcf", 6.0, &[88.03]),
        ("nai_3x3_drf/drf_cal_NaI_co57.pcf", 8.0, &[122.06]),
        ("nai_3x3_drf/drf_cal_NaI_ba133.pcf", 12.0, &[81.00, 356.01]),
        ("nai_3x3_drf/drf_cal_NaI_cs137.pcf", 12.0, &[661.66]),
        (
            "nai_3x3_drf/drf_cal_NaI_co60.pcf",
            18.0,
            &[1173.23, 1332.49],
        ),
        ("nai_3x3_drf/drf_cal_NaI_na22.pcf", 18.0, &[511.00, 1274.54]),
        ("nai_3x3_drf/drf_cal_NaI_y88.pcf", 20.0, &[898.04, 1836.06]),
        (
            "nai_3x3_drf/drf_cal_NaI_u232.pcf",
            25.0,
            &[238.63, 583.19, 2614.51],
        ),
        (
            "nai_3x3_drf/drf_cal_NaI_22Na_18F.pcf",
            18.0,
            &[511.00, 1274.54],
        ),
    ];

    let cfg = PeakFinderConfig::default();
    let mut total_lines = 0usize;
    let mut matched_lines = 0usize;
    let mut hpge_err_sum = 0.0_f64;
    let mut hpge_err_n = 0usize;
    let mut nai_err_sum = 0.0_f64;
    let mut nai_err_n = 0usize;
    let mut failures = Vec::new();

    for &(rel, tol, expected_lines) in pcf_cases {
        let path = root.join(rel);
        if !path.exists() {
            continue;
        }
        let (x, y) = parse_gadras_pcf(&path);
        let res = find_peaks_with_config(&y, &x, &cfg).unwrap();
        let det_e: Vec<f64> = res.peaks.iter().map(|&(_, c, _)| x[c]).collect();
        let is_hpge = rel.starts_with("hpge_drf/");

        let mut errs = Vec::new();
        for &e_ref in expected_lines {
            total_lines += 1;
            let nearest = det_e
                .iter()
                .copied()
                .min_by(|a, b| (a - e_ref).abs().total_cmp(&(b - e_ref).abs()));
            if let Some(de) = nearest
                && (de - e_ref).abs() <= tol
            {
                let err = (de - e_ref).abs();
                matched_lines += 1;
                errs.push(err);
                if is_hpge {
                    hpge_err_sum += err;
                    hpge_err_n += 1;
                } else {
                    nai_err_sum += err;
                    nai_err_n += 1;
                }
            } else {
                failures.push(format!(
                    "{rel}: missed {e_ref:.2} keV (±{tol} keV); detected={det_e:.1?}"
                ));
            }
        }
        let max_err = errs.iter().copied().fold(0.0_f64, f64::max);
        println!(
            "[benchmark:pcf] {rel:38} | n={:4} det={:2} | lines={}/{} | max_err={max_err:.2} keV",
            y.len(),
            res.peaks.len(),
            errs.len(),
            expected_lines.len(),
        );
    }

    println!(
        "[benchmark:pcf-summary] matched={matched_lines}/{total_lines} | \
         HPGe mean_err={:.3} keV (n={hpge_err_n}) | NaI mean_err={:.2} keV (n={nai_err_n})",
        hpge_err_sum / hpge_err_n.max(1) as f64,
        nai_err_sum / nai_err_n.max(1) as f64,
    );
    assert!(
        failures.is_empty(),
        "PCF DRF benchmark failures:\n{}",
        failures.join("\n")
    );
}

#[test]
fn benchmark_against_sandia_interspec_calibrated_n42_ground_truth() {
    let root = benchmark_dir();
    if !root.join("examples").exists() {
        eprintln!(
            "[benchmark] skipping: {} not found (run ./scripts/download_benchmark_spectra.sh)",
            root.display()
        );
        return;
    }

    let cases: &[(&str, f64, f64)] = &[
        // (relative_path, match_tolerance_sigma, min_recall)
        ("examples/cargo_container_3x3NaI.n42", 2.0, 0.65),
        ("examples/buried_source_40pct_HPGe.n42", 2.5, 0.85),
        ("examples/uranium_40pct_HPGe_15cm.n42", 2.5, 0.65),
        (
            "interspec_showcase/spectra/in-situ_example/exemplar.n42",
            2.5,
            0.70,
        ),
        (
            "interspec_showcase/spectra/relative_eff_spectra/Disk C1153a_5 (AE3204).n42",
            2.5,
            0.50,
        ),
        (
            "interspec_showcase/spectra/relative_eff_spectra/EnrichUraniumExample(20%)_withPeaks.n42",
            2.5,
            0.70,
        ),
    ];

    let cfg = PeakFinderConfig::default();
    let mut failures = Vec::new();

    for &(rel, match_tol_sigma, min_recall) in cases {
        let path = root.join(rel);
        if !path.exists() {
            continue;
        }
        let label = path.file_name().unwrap().to_string_lossy();
        let (x_slice, y_slice, gt_peaks) = parse_interspec_n42(&path);
        assert!(
            !gt_peaks.is_empty(),
            "{label}: failed to parse embedded InterSpec ground-truth peaks"
        );

        let res = find_peaks_with_config(&y_slice, &x_slice, &cfg).unwrap();
        let det_energies: Vec<f64> = res.peaks.iter().map(|&(_, c, _)| x_slice[c]).collect();

        let mut matched = 0usize;
        let mut abs_err_sum = 0.0_f64;
        let mut abs_err_max = 0.0_f64;
        let mut sigma_ratios: Vec<f64> = Vec::new();
        let mut missed: Vec<f64> = Vec::new();

        for gt in &gt_peaks {
            let tol = (match_tol_sigma * gt.sigma_kev).max(2.0);
            let nearest = det_energies.iter().copied().min_by(|a, b| {
                (a - gt.centroid_kev)
                    .abs()
                    .total_cmp(&(b - gt.centroid_kev).abs())
            });

            if let Some(det_e) = nearest
                && (det_e - gt.centroid_kev).abs() <= tol
            {
                matched += 1;
                let err = (det_e - gt.centroid_kev).abs();
                abs_err_sum += err;
                abs_err_max = abs_err_max.max(err);
                if let Some(cal) = res.resolution {
                    let pred_sig = cal.predict_sigma_x(gt.centroid_kev);
                    sigma_ratios.push(pred_sig / gt.sigma_kev);
                }
            } else {
                missed.push((gt.centroid_kev * 10.0).round() / 10.0);
            }
        }

        let recall = if gt_peaks.is_empty() {
            1.0
        } else {
            matched as f64 / gt_peaks.len() as f64
        };
        let mean_err = if matched > 0 {
            abs_err_sum / matched as f64
        } else {
            0.0
        };
        sigma_ratios.sort_by(f64::total_cmp);
        let med_sig_ratio = if sigma_ratios.is_empty() {
            f64::NAN
        } else {
            sigma_ratios[sigma_ratios.len() / 2]
        };

        println!(
            "[benchmark:n42] {label:40} | n={:5} det={:3} gt={:3} | recall={matched:3}/{:3} ({:5.1}%) | \
             err: mean={mean_err:.2} max={abs_err_max:.2} keV | med(pred_σ/gt_σ)={med_sig_ratio:.3}",
            y_slice.len(),
            res.peaks.len(),
            gt_peaks.len(),
            gt_peaks.len(),
            100.0 * recall,
        );

        if recall < min_recall {
            failures.push(format!(
                "{label}: recall {:.1}% < {:.1}% (missed={missed:?})",
                100.0 * recall,
                100.0 * min_recall
            ));
        }
        if !sigma_ratios.is_empty() && !(0.70..=1.35).contains(&med_sig_ratio) {
            failures.push(format!(
                "{label}: self-calibrated sigma drifted from InterSpec ground truth (median ratio = {med_sig_ratio:.3})"
            ));
        }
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
    let hdr_off = 82 * 256;
    assert!(
        bytes.len() > hdr_off + 256,
        "{}: truncated .pcf file",
        path.display()
    );
    let read_f32 =
        |off: usize| -> f64 { f32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) as f64 };
    let c0 = read_f32(hdr_off + 224);
    let gain = read_f32(hdr_off + 228);
    let c2 = read_f32(hdr_off + 232);
    let n_ch = i32::from_le_bytes(bytes[hdr_off + 252..hdr_off + 256].try_into().unwrap()) as usize;
    let data_off = hdr_off + 256;
    assert!(
        bytes.len() >= data_off + 4 * n_ch,
        "{}: insufficient channel data for {n_ch} channels",
        path.display()
    );

    let mut y = Vec::with_capacity(n_ch);
    let mut x = Vec::with_capacity(n_ch);
    let n_f = n_ch as f64;
    for i in 0..n_ch {
        let count = read_f32(data_off + 4 * i).max(0.0);
        let frac = i as f64 / n_f;
        let energy = c2.mul_add(frac * frac, gain.mul_add(frac, c0));
        y.push(count);
        x.push(energy);
    }
    (x, y)
}

/// Extract `Detector:` and `Material type:` metadata from an IAEA IDB `.spe` header.
fn parse_idb_header_meta(path: &Path) -> (String, String) {
    let raw = fs::read(path).expect("read IDB .spe");
    let head = String::from_utf8_lossy(&raw[..raw.len().min(2048)]);
    let mut detector = "Unknown".to_string();
    let mut material = "Unknown".to_string();
    for line in head.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Detector:") {
            detector = rest
                .split('(')
                .next()
                .unwrap_or("Unknown")
                .trim()
                .to_string();
        } else if let Some(rest) = trimmed.strip_prefix("Material type:") {
            material = rest.trim().to_string();
        }
    }
    (detector, material)
}

/// Extracts polynomial `<CoefficientValues>`, the displayed Foreground `<ChannelData>`,
/// and embedded `<DHS:InterSpec><Peaks>` ground-truth entries from an `InterSpec` `.n42` file.
fn parse_interspec_n42(path: &Path) -> (Vec<f64>, Vec<f64>, Vec<InterSpecPeak>) {
    let xml = fs::read_to_string(path).expect("read .n42 XML");

    // 1. Energy calibration polynomial coefficients: E(i) = c0 + c1*i + c2*i^2 + ...
    let cal_start = xml
        .find("<CoefficientValues>")
        .expect("missing <CoefficientValues>");
    let cal_after = &xml[cal_start + "<CoefficientValues>".len()..];
    let cal_end = cal_after
        .find("</CoefficientValues>")
        .expect("missing </CoefficientValues>");
    let coeffs: Vec<f64> = cal_after[..cal_end]
        .split_whitespace()
        .map(|tok| tok.parse::<f64>().expect("valid calibration float"))
        .collect();

    // 2. Match `<DisplayedSampleNumbers>` if present, otherwise first Foreground `<ChannelData>`.
    let displayed_num = xml.find("<DisplayedSampleNumbers>").and_then(|pos| {
        let after = &xml[pos + "<DisplayedSampleNumbers>".len()..];
        let end = after.find("</DisplayedSampleNumbers>")?;
        Some(after[..end].split_whitespace().next()?.to_string())
    });
    let sample_id = displayed_num
        .as_deref()
        .map(|num| format!("<RadMeasurement id=\"Sample{num}\">"));
    let fg_pos = sample_id
        .as_deref()
        .and_then(|marker| xml.find(marker))
        .or_else(|| xml.find("<MeasurementClassCode>Foreground</MeasurementClassCode>"))
        .expect("missing Foreground measurement");
    let after_fg = &xml[fg_pos..];
    let cd_open = after_fg.find("<ChannelData").expect("missing <ChannelData");
    let cd_after_open = &after_fg[cd_open..];
    let cd_gt = cd_after_open.find('>').expect("missing > on ChannelData");
    let cd_close = cd_after_open
        .find("</ChannelData>")
        .expect("missing </ChannelData>");
    let y: Vec<f64> = cd_after_open[cd_gt + 1..cd_close]
        .split_whitespace()
        .map(|tok| tok.parse::<f64>().expect("valid channel count"))
        .collect();

    let x: Vec<f64> = (0..y.len())
        .map(|i| {
            let f = i as f64;
            coeffs
                .iter()
                .enumerate()
                .fold(0.0_f64, |acc, (pow, &c)| c.mul_add(f.powi(pow as i32), acc))
        })
        .collect();

    // 3. Embedded InterSpec ground-truth peaks filtered by the displayed sample's
    //    `<PeakSet><SampleNumbers>...</SampleNumbers><PeakIds>...</PeakIds></PeakSet>`.
    let sample_tag = displayed_num
        .as_deref()
        .map(|num| format!("<SampleNumbers>{num}</SampleNumbers>"));
    let allowed_ids: Option<HashSet<usize>> = if xml.contains("<PeakSet") {
        let mut ids = HashSet::new();
        let mut scan = xml.as_str();
        while let Some(ps) = scan.find("<PeakSet") {
            let after = &scan[ps..];
            let Some(pe) = after.find("</PeakSet>") else {
                break;
            };
            let block = &after[..pe];
            scan = &after[pe + "</PeakSet>".len()..];
            if sample_tag.as_deref().is_none_or(|tag| block.contains(tag))
                && let Some(pid_s) = block.find("<PeakIds>")
                && let Some(pid_e) = block[pid_s..].find("</PeakIds>")
            {
                for tok in block[pid_s + "<PeakIds>".len()..pid_s + pid_e].split_whitespace() {
                    if let Ok(id) = tok.parse::<usize>() {
                        ids.insert(id);
                    }
                }
            }
        }
        (!ids.is_empty()).then_some(ids)
    } else {
        None
    };

    let mut peaks = Vec::new();
    let mut rest = xml.as_str();
    while let Some(start) = rest.find("<Peak ") {
        let after = &rest[start..];
        let Some(end) = after.find("</Peak>") else {
            break;
        };
        let block = &after[..end];
        rest = &after[end + 7..];

        if let Some(ref allowed) = allowed_ids {
            let header = block.split('>').next().unwrap_or("");
            let id_val = header.find("id=\"").and_then(|p| {
                let s = &header[p + 4..];
                s[..s.find('"')?].parse::<usize>().ok()
            });
            if id_val.is_none_or(|id| !allowed.contains(&id)) {
                continue;
            }
        }

        let extract_first_f64 = |tag: &str| -> Option<f64> {
            let open = block.find(&format!("<{tag}"))?;
            let after_open = &block[open..];
            let gt = after_open.find('>')?;
            let close = after_open.find(&format!("</{tag}>"))?;
            let body = after_open[gt + 1..close].trim();
            body.split_whitespace().next()?.parse::<f64>().ok()
        };

        if let (Some(centroid_kev), Some(sigma_kev)) =
            (extract_first_f64("Centroid"), extract_first_f64("Width"))
            && centroid_kev.is_finite()
            && sigma_kev.is_finite()
            && sigma_kev > 0.0
        {
            peaks.push(InterSpecPeak {
                centroid_kev,
                sigma_kev,
            });
        }
    }
    peaks.sort_by(|a, b| a.centroid_kev.total_cmp(&b.centroid_kev));
    (x, y, peaks)
}
