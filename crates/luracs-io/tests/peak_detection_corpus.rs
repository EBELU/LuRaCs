//! Corpus integration tests validating peak detection ROI invariants across real spectra.

use std::path::{Path, PathBuf};
use std::time::Instant;

use luracs_domain::Spectrum;
use luracs_io::{SpeParser, SpectrumParser, TkaParser, XmlParser};
use luracs_numerics::{PeakFinderConfig, find_peaks, find_peaks_with_config};

fn assert_roi_invariants(file: &str, label: &str, peaks: &[(usize, usize, usize)], n_ch: usize) {
    for &(l, c, r) in peaks {
        assert!(
            l < c && c < r,
            "{file} ({label}): invalid ROI ({l},{c},{r})"
        );
        assert!(r < n_ch, "{file} ({label}): ROI right {r} >= {n_ch}");
    }
    for i in 0..peaks.len() {
        for j in (i + 1)..peaks.len() {
            let (l1, _, r1) = peaks[i];
            let (l2, _, r2) = peaks[j];
            let inter = r1.min(r2).saturating_sub(l1.max(l2));
            let min_w = (r1 - l1).min(r2 - l2).max(1);
            assert!(
                (inter as f64 / min_w as f64) <= 0.5,
                "{file} ({label}): overlapping ROIs {:?} and {:?}",
                peaks[i],
                peaks[j]
            );
        }
    }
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

#[test]
fn multiscale_default_config_across_all_test_spectra() {
    let cases: &[(&str, bool, usize, usize)] = &[
        ("DetX_Th_Cyklotron.xml", true, 60, 120),
        ("HPGeEU152.TKA", false, 32, 65),
        ("103-GRF-Eu152.xml", false, 9, 16),
        ("Raysid-GRF-Eu152.xml", false, 9, 18),
        ("Raysid-GRF-bkg.xml", false, 0, 1),
        ("fontan.Spe", false, 6, 14),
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
        let spec = load_spectrum(&path, file);
        let y = spec.get_foreground(false, false).unwrap();
        let y_slice = y.as_slice().unwrap();
        let x_slice = spec.x_axis.as_slice().unwrap();

        // Warm up OnceLock filter bank before timing.
        drop(find_peaks_with_config(
            &y_slice[..64],
            &x_slice[..64],
            &cfg_split,
        ));

        let t0 = Instant::now();
        let res = find_peaks_with_config(y_slice, x_slice, &cfg_split).unwrap();
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1_000.0;
        let res_nosplit = find_peaks_with_config(y_slice, x_slice, &cfg_nosplit).unwrap();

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
            .map(|&(_, c, _)| (x_slice[c] * 10.0).round() / 10.0)
            .collect();
        println!(
            "[corpus] {file:24} | split={} nosplit={} | time={elapsed_ms:.2} ms | centres={centres_x:?}",
            res.peaks.len(),
            res_nosplit.peaks.len()
        );

        assert!(
            res.peaks.len() >= min_exp && res.peaks.len() <= max_exp,
            "{file}: expected {min_exp}..={max_exp} peaks in default multiscale mode, got {} (centres={centres_x:?})",
            res.peaks.len()
        );

        if file == "DetX_Th_Cyklotron.xml" || file == "HPGeEU152.TKA" {
            // Sub-Sparrow splitting is scintillator-only: on HPGe, width excess comes from
            // Doppler-broadened escape/annihilation peaks (e.g. Tl-208 SE 2103.5 keV), so
            // `split_blends` must not add extra ROIs relative to the nosplit pass.
            assert_eq!(
                res.peaks,
                res_nosplit.peaks,
                "{file}: split_blends must not alter HPGe ROIs (split={}, nosplit={})",
                res.peaks.len(),
                res_nosplit.peaks.len()
            );
        }

        if file == "DetX_Th_Cyklotron.xml" {
            // Look-elsewhere N_eff trial factor at default s=4.0 keeps all 70 genuine >=4σ ROIs
            // while suppressing the 2 Eddington-boosted ~2.3σ lines (215.9 keV & 1886.8 keV).
            assert_eq!(
                res.peaks.len(),
                70,
                "DetX_Th_Cyklotron.xml: expected 70 genuine >=4σ ROIs at s=4.0, got {} ({centres_x:?})",
                res.peaks.len()
            );
            assert!(
                res.peaks
                    .iter()
                    .all(|&(_, c, _)| !(214.0..=218.0).contains(&x_slice[c])
                        && !(1883.0..=1891.0).contains(&x_slice[c])),
                "DetX_Th_Cyklotron.xml: Eddington-biased 215.9/1886.8 keV lines must be suppressed at s=4.0 ({centres_x:?})"
            );

            // Lowering sensitivity_sigma to 3.4 cleanly recovers weak trace lines.
            let res_s34 = find_peaks_with_config(
                y_slice,
                x_slice,
                &PeakFinderConfig {
                    sensitivity_sigma: 3.4,
                    ..PeakFinderConfig::default()
                },
            )
            .unwrap();
            assert_roi_invariants(file, "multiscale_s=3.4", &res_s34.peaks, x_slice.len());
            assert!(
                res_s34.peaks.len() >= 72,
                "DetX_Th_Cyklotron.xml: expected s=3.4 to recover weak trace lines (>=72), got {}",
                res_s34.peaks.len()
            );
            assert!(
                res_s34
                    .peaks
                    .iter()
                    .any(|&(_, c, _)| (214.0..=218.0).contains(&x_slice[c]))
                    && res_s34
                        .peaks
                        .iter()
                        .any(|&(_, c, _)| (1883.0..=1891.0).contains(&x_slice[c])),
                "DetX_Th_Cyklotron.xml: expected s=3.4 to recover 215.9 and 1886.8 keV trace lines"
            );
        }

        if file == "Raysid-GRF-bkg.xml" {
            // If 1 peak is found on background, it must be genuine terrestrial K-40 (~1460-1520 keV),
            // never the 106 keV low-energy Compton/LLD hump!
            for &(_, c, _) in &res.peaks {
                assert!(
                    x_slice[c] > 1350.0 && x_slice[c] < 1600.0,
                    "unexpected background false positive at {:.1} keV (ch {c})",
                    x_slice[c]
                );
            }
        }

        if file == "103-GRF-Eu152.xml" || file == "Raysid-GRF-Eu152.xml" {
            // Verify sub-Sparrow Eu-152 1086 + 1112 keV blend splits into 2 ROIs in [1040, 1180] keV!
            let blend_count = res
                .peaks
                .iter()
                .filter(|&&(_, c, _)| (1040.0..=1180.0).contains(&x_slice[c]))
                .count();
            assert_eq!(
                blend_count, 2,
                "{file}: expected Eu-152 1086+1112 keV blend to split into 2 ROIs, got {blend_count} ({centres_x:?})"
            );
        }

        if file == "fontan.Spe" {
            // Must recover the tall ~80-88 keV X-ray/skyshine peak after the ~32 keV post-LLD
            // valley as a single clean ROI (not swallowed into the ~20 keV LLD spike and not
            // split into a fake doublet), alongside 239, 352, 592, 911+969 split, 1426, 2492 keV!
            assert_eq!(
                res.peaks.len(),
                8,
                "fontan.Spe: expected 8 ROIs (with 911+969 split), got {} ({centres_x:?})",
                res.peaks.len()
            );
            assert_eq!(
                res_nosplit.peaks.len(),
                7,
                "fontan.Spe: expected 7 ROIs without blend split, got {:?}",
                res_nosplit.peaks
            );
            assert!(
                res.peaks.iter().all(|&(_, c, _)| x_slice[c] > 60.0),
                "fontan.Spe: unexpected ~15-25 keV LLD spike false positive in {centres_x:?}"
            );
            let low_e: Vec<(usize, usize, usize)> = res
                .peaks
                .iter()
                .copied()
                .filter(|&(_, c, _)| (70.0..=100.0).contains(&x_slice[c]))
                .collect();
            assert_eq!(
                low_e.len(),
                1,
                "fontan.Spe: expected 1 clean ROI on ~80-88 keV peak, got {low_e:?} ({centres_x:?})"
            );
            let (l0, _, r0) = low_e[0];
            assert!(
                (25.0..=45.0).contains(&x_slice[l0]),
                "fontan.Spe: expected ~80 keV ROI left bound near ~32 keV valley, got {:.1} keV (ch {l0})",
                x_slice[l0]
            );
            assert!(
                (135.0..=180.0).contains(&x_slice[r0]),
                "fontan.Spe: expected ~80 keV ROI right bound in ~135-180 keV, got {:.1} keV (ch {r0})",
                x_slice[r0]
            );
            assert!(
                res.peaks
                    .iter()
                    .any(|&(_, c, _)| (220.0..=255.0).contains(&x_slice[c])),
                "fontan.Spe: missing Pb-212 238.6 keV peak in {centres_x:?}"
            );
            assert!(
                res.peaks
                    .iter()
                    .any(|&(_, c, _)| (330.0..=370.0).contains(&x_slice[c])),
                "fontan.Spe: missing Pb-214 351.9 keV peak in {centres_x:?}"
            );
            assert!(
                res.peaks
                    .iter()
                    .any(|&(_, c, _)| (570.0..=620.0).contains(&x_slice[c])),
                "fontan.Spe: missing ~592 keV peak in {centres_x:?}"
            );
            let ac228_count = res
                .peaks
                .iter()
                .filter(|&&(_, c, _)| (870.0..=995.0).contains(&x_slice[c]))
                .count();
            assert_eq!(
                ac228_count, 2,
                "fontan.Spe: expected Ac-228 911+969 keV blend to split into 2 ROIs, got {ac228_count} ({centres_x:?})"
            );
            assert!(
                res.peaks
                    .iter()
                    .any(|&(_, c, _)| (1400.0..=1460.0).contains(&x_slice[c])),
                "fontan.Spe: missing K-40 ~1426 keV peak in {centres_x:?}"
            );
            assert!(
                res.peaks
                    .iter()
                    .any(|&(_, c, _)| (2450.0..=2530.0).contains(&x_slice[c])),
                "fontan.Spe: missing Tl-208 ~2492 keV peak in {centres_x:?}"
            );
        }
    }
}

#[test]
fn peak_detection_across_all_test_spectra() {
    // Legacy manual-window entry point (`find_peaks`) across all 6 test spectra.
    let cases: &[(&str, bool, &[usize], usize, usize)] = &[
        ("DetX_Th_Cyklotron.xml", true, &[5, 7, 11, 15], 30, 300),
        ("HPGeEU152.TKA", false, &[5, 7, 11], 15, 150),
        ("103-GRF-Eu152.xml", false, &[11, 15, 21], 5, 30),
        ("Raysid-GRF-Eu152.xml", false, &[11, 15, 21, 31], 4, 30),
        ("Raysid-GRF-bkg.xml", false, &[15, 21, 31], 0, 10),
        ("fontan.Spe", false, &[15, 21, 31], 3, 20),
    ];

    for &(file, optional, windows, min_expected_best, max_expected_best) in cases {
        let path = spectrum_path(file);
        if optional && !path.exists() {
            continue;
        }
        let spec = load_spectrum(&path, file);
        let y = spec.get_foreground(false, false).unwrap();
        let y_slice = y.as_slice().unwrap();
        let x_slice = spec.x_axis.as_slice().unwrap();

        let mut best_count = 0usize;

        for &wl in windows {
            let res = find_peaks(y_slice, x_slice, wl).unwrap();
            assert!(!res.diagnostics.is_multiscale());
            best_count = best_count.max(res.peaks.len());
            assert_roi_invariants(file, &format!("wl={wl}"), &res.peaks, x_slice.len());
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
    let fg = spec.foreground.as_ref().unwrap();
    let y = fg.y_axis.as_slice().unwrap();
    let x_kev = spec.x_axis.as_slice().unwrap();

    let x_ev: Vec<f64> = x_kev.iter().map(|&v| v * 1_000.0).collect();
    let x_mev: Vec<f64> = x_kev.iter().map(|&v| v * 1e-3).collect();
    let x_shift: Vec<f64> = x_kev.iter().map(|&v| v - 500.0).collect();

    let cfg = PeakFinderConfig::default();
    let r_kev = find_peaks_with_config(y, x_kev, &cfg).unwrap();
    let r_ev = find_peaks_with_config(y, &x_ev, &cfg).unwrap();
    let r_mev = find_peaks_with_config(y, &x_mev, &cfg).unwrap();
    let r_shift = find_peaks_with_config(y, &x_shift, &cfg).unwrap();

    assert_eq!(
        r_kev.peaks, r_ev.peaks,
        "eV vs keV ROI tuples must match exactly"
    );
    assert_eq!(
        r_kev.peaks, r_mev.peaks,
        "MeV vs keV ROI tuples must match exactly"
    );
    assert_eq!(
        r_kev.peaks, r_shift.peaks,
        "shifted vs keV ROI tuples must match exactly"
    );

    // Also verify uncalibrated vs calibrated equivalence on HPGeEU152.TKA.
    let tka_path = spectrum_path("HPGeEU152.TKA");
    let tka_spec = load_spectrum(&tka_path, "HPGeEU152.TKA");
    let y_tka = tka_spec.get_foreground(false, false).unwrap();
    let x_uncal = tka_spec.x_axis.as_slice().unwrap();
    let x_cal_kev: Vec<f64> = x_uncal.iter().map(|&c| c.mul_add(0.4745, 8.2)).collect();
    let r_tka_uncal = find_peaks_with_config(y_tka.as_slice().unwrap(), x_uncal, &cfg).unwrap();
    let r_tka_cal = find_peaks_with_config(y_tka.as_slice().unwrap(), &x_cal_kev, &cfg).unwrap();
    assert_eq!(
        r_tka_uncal.peaks, r_tka_cal.peaks,
        "HPGeEU152 uncalibrated vs keV-calibrated ROI indices must match identically"
    );

    // Verify embedded background subtraction in count space (`prepare_fit_data` convention).
    if let Some(bg) = &spec.background {
        let ratio = fg.live_time / bg.live_time;
        let y_net: Vec<f64> = fg
            .y_axis
            .iter()
            .zip(bg.y_axis.iter())
            .map(|(&f, &b)| ratio.mul_add(-b, f))
            .collect();
        let var: Vec<f64> = fg
            .y_axis
            .iter()
            .zip(bg.y_axis.iter())
            .map(|(&f, &b)| (ratio * ratio).mul_add(b, f).max(1.0))
            .collect();

        let r_bkg_sub = find_peaks_with_config(
            &y_net,
            x_kev,
            &PeakFinderConfig {
                variance: Some(&var),
                ..PeakFinderConfig::default()
            },
        )
        .unwrap();
        assert_roi_invariants("DetX_BkgSub", "variance_wls", &r_bkg_sub.peaks, x_kev.len());
        assert!(
            r_bkg_sub.peaks.len() >= 25,
            "expected >= 25 foreground-excess cyclotron/Th peaks after background subtraction, got {}",
            r_bkg_sub.peaks.len()
        );
    }
}

/// Resolve a test spectrum path.
///
/// Looks in the workspace `tests/data/` first, then in `$LURACS_TEST_DATA_DIR` (for
/// optional, untracked spectra such as `DetX_Th_Cyklotron.xml`). Callers skip optional
/// files when the returned path does not exist.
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
