//! Conversion helpers between [`Spectrum`] views.

use super::spectrum::Spectrum;

/// Promotes the background of `original` to the foreground of a new [`Spectrum`].
///
/// The original foreground is discarded and the returned spectrum has
/// `background == None`, while metadata, calibration, ROIs, and instrument
/// references are preserved.
///
/// # Panics
///
/// Panics if `original.background` is `None`.
///
/// # Examples
///
/// ```
/// use luracs_domain::{Spectrum, SpectrumData, convert_background_to_spectrum};
/// use ndarray::Array1;
///
/// let mut spec = Spectrum::new(2, "sample");
/// spec.set_background(
///     SpectrumData {
///         y_axis: Array1::from_vec(vec![3.0, 7.0]),
///         channels: 2,
///         total_counts: 10,
///         live_time: 5.0,
///         real_time: None,
///         avg_dose_rate: None,
///         avg_cps: None,
///         start_date: None,
///         end_date: None,
///         spectrum_name: Some("bg".into()),
///         instrument: None,
///     },
///     None,
/// );
///
/// let promoted = convert_background_to_spectrum(spec);
/// assert!(promoted.background.is_none());
/// assert_eq!(promoted.foreground.unwrap().total_counts, 10);
/// ```
#[must_use]
pub fn convert_background_to_spectrum(original: Spectrum) -> Spectrum {
    assert!(
        original.background.is_some(),
        "Given spectrum has no background."
    );

    let mut new_spectrum = original.clone();

    new_spectrum.foreground = original.background;
    new_spectrum.background = None;

    new_spectrum
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spectrum::SpectrumData;
    use ndarray::Array1;

    #[test]
    #[should_panic(expected = "Given spectrum has no background.")]
    fn convert_background_to_spectrum_panics_without_background() {
        let spectrum = Spectrum::new(4, "empty");
        drop(convert_background_to_spectrum(spectrum));
    }

    #[test]
    fn convert_background_to_spectrum_success() {
        let mut spectrum = Spectrum::new(4, "fg");
        let bg = SpectrumData {
            y_axis: Array1::from_vec(vec![1.0_f64, 2.0_f64, 3.0_f64, 4.0_f64]),
            channels: 4,
            total_counts: 10,
            live_time: 5.0_f64,
            real_time: None,
            avg_dose_rate: None,
            avg_cps: None,
            start_date: None,
            end_date: None,
            spectrum_name: Some("bg".to_owned()),
            instrument: None,
        };
        spectrum.set_background(bg, None);
        let converted = convert_background_to_spectrum(spectrum);
        assert!(converted.background.is_none());
        assert_eq!(converted.foreground.unwrap().total_counts, 10);
    }
}
