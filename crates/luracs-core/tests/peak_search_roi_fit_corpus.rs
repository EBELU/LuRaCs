//! Corpus integration tests verifying peak-search ROIs converge cleanly in `RoiManager`.

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::Write as _;
    use std::path::{Path, PathBuf};

    use luracs_core::{NewRoi, RoiManager};
    use luracs_domain::Spectrum;
    use luracs_io::{SpeParser, SpectrumParser as _, TkaParser, XmlParser};
    use luracs_numerics::{PeakFinderConfig, find_peaks, find_peaks_with_config};

    #[derive(Debug, Clone, Copy)]
    struct FittedRoiSummary {
        area: f64,
        centre: usize,
        left: usize,
        mu: f64,
        right: usize,
        sigma: f64,
        x_high: f64,
        x_low: f64,
    }

    #[test]
    fn all_corpus_peak_search_rois_converge_in_roi_manager() {
        let cases: &[(&str, bool, usize)] = &[
            ("DetX_Th_Cyklotron.xml", true, 70),
            ("HPGeEU152.TKA", false, 33),
            ("103-GRF-Eu152.xml", false, 10),
            ("Raysid-GRF-Eu152.xml", false, 11),
            ("Raysid-GRF-bkg.xml", false, 0),
            ("fontan.Spe", false, 8),
        ];

        let cfg_split = PeakFinderConfig::default();
        let cfg_nosplit = PeakFinderConfig {
            split_blends: false,
            ..PeakFinderConfig::default()
        };

        for &(file, optional, min_split) in cases {
            let path = spectrum_path(file);
            if optional && !path.exists() {
                continue;
            }
            let spec = load_spectrum(&path, file);
            let y_vals = spec.get_foreground(false, false).unwrap();
            let y_slice = y_vals.as_slice().unwrap();
            let x_slice = spec.x_axis.as_slice().unwrap();

            let res_split = find_peaks_with_config(y_slice, x_slice, &cfg_split).unwrap();
            let res_nosplit = find_peaks_with_config(y_slice, x_slice, &cfg_nosplit).unwrap();

            assert!(
                res_split.peaks.len() >= min_split,
                "{file}: expected >= {min_split} ROIs, got {}",
                res_split.peaks.len()
            );

            let fits_split = assert_all_rois_fit_in_roi_manager(
                file,
                "multiscale+split",
                &spec,
                &res_split.peaks,
            );
            let _fits_nosplit = assert_all_rois_fit_in_roi_manager(
                file,
                "multiscale_nosplit",
                &spec,
                &res_nosplit.peaks,
            );

            log_line(&format!(
                "[roi-fit] {file:24} | split={}/{} fitted | nosplit={}/{} fitted",
                fits_split.len(),
                res_split.peaks.len(),
                res_nosplit.peaks.len(),
                res_nosplit.peaks.len(),
            ));

            if file == "DetX_Th_Cyklotron.xml" {
                assert_eq!(fits_split.len(), 70);
                assert_detx_s34_fits(file, &spec, y_slice, x_slice);
            }

            if file == "fontan.Spe" {
                assert_fontan_peak_fits(file, &spec, &fits_split, y_slice, x_slice);
            }
        }
    }

    fn assert_all_rois_fit_in_roi_manager(
        file: &str,
        mode_label: &str,
        spec: &Spectrum,
        peaks: &[(usize, usize, usize)],
    ) -> Vec<FittedRoiSummary> {
        let x_slice = spec.x_axis.as_slice().expect("contiguous x_axis");
        let new_rois: Vec<NewRoi> = peaks
            .iter()
            .map(|&(left, _, right)| {
                let x_low = *x_slice.get(left).expect("left index within x_axis");
                let x_high = *x_slice.get(right).expect("right index within x_axis");
                NewRoi::new(x_low, x_high)
            })
            .collect();

        let key = file.to_owned();
        let mut spectra = HashMap::from([(key.clone(), spec.clone())]);
        let mut mgr = RoiManager::new();
        let tags = mgr.add_and_fit_rois(new_rois, &mut spectra, true);
        assert_eq!(
            tags.len(),
            peaks.len(),
            "{file} ({mode_label}): fitted tag count mismatch"
        );

        let fitted_spec = spectra.get(&key).expect("fitted spectrum present");
        let mut summary = Vec::with_capacity(tags.len());
        for (tag, &(left, center, right)) in tags.iter().zip(peaks.iter()) {
            let x_low = *x_slice.get(left).expect("left index within x_axis");
            let x_high = *x_slice.get(right).expect("right index within x_axis");
            let roi = fitted_spec
                .rois
                .get(tag)
                .expect("missing resolved ROI for tag");
            assert!(
                roi.fit.is_some(),
                "{file} ({mode_label}): RoiManager failed to fit {tag} ch=({left},{center},{right}) bounds=[{x_low:.2}, {x_high:.2}]",
            );
            let fit = roi.fit.as_ref().expect("checked above");
            assert!(
                fit.amplitude().is_finite() && fit.amplitude() > 0.0_f64,
                "{file} ({mode_label}): non-positive amplitude {} on {tag}",
                fit.amplitude()
            );
            assert!(
                fit.mu().is_finite() && fit.sigma().is_finite() && fit.sigma() > 0.0_f64,
                "{file} ({mode_label}): invalid mu/sigma ({}, {}) on {tag}",
                fit.mu(),
                fit.sigma()
            );
            assert!(
                fit.peak_area.is_finite()
                    && fit.peak_area > 0.0_f64
                    && fit.peak_area_err.is_finite(),
                "{file} ({mode_label}): invalid area {}±{} on {tag}",
                fit.peak_area,
                fit.peak_area_err
            );
            summary.push(FittedRoiSummary {
                area: fit.peak_area,
                centre: center,
                left,
                mu: fit.mu(),
                right,
                sigma: fit.sigma(),
                x_high,
                x_low,
            });
        }
        summary
    }

    fn assert_detx_s34_fits(file: &str, spec: &Spectrum, y_slice: &[f64], x_slice: &[f64]) {
        let res_s34 = find_peaks_with_config(
            y_slice,
            x_slice,
            &PeakFinderConfig {
                sensitivity_sigma: 3.4_f64,
                ..PeakFinderConfig::default()
            },
        )
        .unwrap();
        let fits_s34 =
            assert_all_rois_fit_in_roi_manager(file, "multiscale_s=3.4", spec, &res_s34.peaks);
        log_line(&format!(
            "  DetX s=3.4: {}/{} fitted",
            fits_s34.len(),
            res_s34.peaks.len()
        ));
        assert!(fits_s34.len() >= 72);
    }

    fn assert_fontan_peak_fits(
        file: &str,
        spec: &Spectrum,
        fits_split: &[FittedRoiSummary],
        y_slice: &[f64],
        x_slice: &[f64],
    ) {
        for (idx, roi) in fits_split.iter().enumerate() {
            log_line(&format!(
                "  fontan ROI #{idx}: ch=({:3}, {:3}, {:3}) bounds=[{:6.1}, {:6.1}] keV | fit mu={:7.2} keV, sigma={:5.2} keV, area={:8.1}",
                roi.left, roi.centre, roi.right, roi.x_low, roi.x_high, roi.mu, roi.sigma, roi.area
            ));
        }
        assert_eq!(fits_split.len(), 8);
        // ROI #0 must be the ~80-88 keV low-energy peak, starting near the ~32 keV valley,
        // ending cleanly before the Pb-212 ROI, and fitted cleanly around ~80-95 keV!
        let roi0 = *fits_split.first().expect("roi0 present");
        let roi1 = *fits_split.get(1).expect("roi1 present");
        assert!(
            (28.0_f64..=42.0_f64).contains(&roi0.x_low),
            "expected fontan low-E ROI left edge near ~32 keV valley, got {:.1} keV",
            roi0.x_low
        );
        assert!(
            (135.0_f64..=180.0_f64).contains(&roi0.x_high)
                && roi0.right < roi1.left
                && roi0.x_high < roi1.x_low,
            "expected fontan low-E ROI right edge in 135..=180 keV and strictly before Pb-212 ({:.1} keV), got {:.1} keV",
            roi1.x_low,
            roi0.x_high
        );
        assert!(
            (80.0_f64..=95.0_f64).contains(&roi0.mu),
            "expected fontan low-E fitted centroid in 80..=95 keV, got {:.2} keV",
            roi0.mu
        );
        assert!(
            (14.0_f64..=35.0_f64).contains(&roi0.sigma),
            "expected physical fitted sigma on fontan low-E peak, got {:.2} keV",
            roi0.sigma
        );

        // Also verify manual window wl=31 on fontan.Spe converges 100% in RoiManager!
        let res_wl31 = find_peaks(y_slice, x_slice, 31).unwrap();
        let fits_wl31 =
            assert_all_rois_fit_in_roi_manager(file, "manual_wl=31", spec, &res_wl31.peaks);
        let first_mu = fits_wl31.first().expect("wl31 first ROI").mu;
        log_line(&format!(
            "  fontan manual wl=31: {}/{} fitted, first ROI mu={first_mu:.2} keV",
            fits_wl31.len(),
            res_wl31.peaks.len(),
        ));
        assert!(
            fits_wl31
                .iter()
                .any(|roi| (80.0_f64..=95.0_f64).contains(&roi.mu)),
            "expected manual wl=31 on fontan.Spe to also recover and fit the ~80-95 keV peak, got {fits_wl31:?}"
        );
    }

    fn load_spectrum(path: &Path, filename: &str) -> Spectrum {
        let ext = Path::new(filename)
            .extension()
            .and_then(|ext_os| ext_os.to_str())
            .expect("spectrum filename has UTF-8 extension");
        if ext.eq_ignore_ascii_case("xml") {
            XmlParser::open(path, false)
                .expect("failed to open XML spectrum")
                .get_spectrum()
                .expect("XML spectrum had no spectrum")
        } else if ext.eq_ignore_ascii_case("spe") {
            SpeParser::open(path)
                .expect("failed to open Spe spectrum")
                .get_spectrum()
                .expect("failed to parse Spe spectrum")
        } else {
            assert!(
                ext.eq_ignore_ascii_case("tka"),
                "unsupported test spectrum extension: {filename}"
            );
            TkaParser::open(path)
                .expect("failed to open TKA spectrum")
                .get_spectrum()
                .expect("failed to parse TKA spectrum")
        }
    }

    fn log_line(msg: &str) {
        let mut stdout = std::io::stdout().lock();
        drop(writeln!(stdout, "{msg}"));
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
