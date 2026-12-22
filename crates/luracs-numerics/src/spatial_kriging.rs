//! 2D geostatistical Universal Kriging and `FITC` sparse Gaussian Process interpolation
//! for georeferenced radiation survey tracks.
//!
//! Projects `(latitude, longitude)` survey observations onto a local equirectangular
//! tangent plane in meters, deduplicates stationary GPS dwell fixes onto a fine spatial
//! cell grid, fits an isotropic Matérn $\nu = 5/2$ [`rslmfit::gp::GaussianProcess`]
//! via empirical-Bayes marginal log-likelihood / REML (automatically switching from
//! exact $O(N^3)$ Cholesky to $O(N M^2)$ `FITC` inducing-point inference on large tracks),
//! and evaluates both the posterior predictive mean field and posterior $1\sigma$
//! spatial uncertainty heatmap.
//!
//! # References
//! - Matheron, G. (1963), *"Principles of geostatistics"*, *Econ. Geol.* 58(8),
//!   1246–1266 (<https://doi.org/10.2113/gsecongeo.58.8.1246>).
//! - Stein, M. L. (1999), *Interpolation of Spatial Data: Some Theory for Kriging*,
//!   Springer (<https://doi.org/10.1007/978-1-4612-1494-6>).
//! - Snelson, E., & Ghahramani, Z. (2006), *"Sparse Gaussian processes using pseudo-inputs"*,
//!   *Adv. Neural Inf. Process. Syst.* 18, 1257–1264.
//! - Rasmussen, C. E., & Williams, C. K. I. (2006), *Gaussian Processes for Machine Learning*,
//!   MIT Press (<https://gaussianprocess.org/gpml/>).

use std::collections::BTreeMap;

use rslmfit::gp::{GaussianProcess, GpApproximation, GpKernel, GpMean};
use serde::{Deserialize, Serialize};
use thiserror::Error;

const EARTH_RADIUS_M: f64 = 6_371_000.0_f64;

/// Single georeferenced scalar survey measurement (e.g., count rate in `cps` or dose rate in `µSv/h`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpatialSample {
    /// Geodetic latitude in decimal degrees (`[-90, 90]`).
    pub lat: f64,
    /// Geodetic longitude in decimal degrees (`[-180, 180]`).
    pub lon: f64,
    /// Observed scalar value (`cps`, `µSv/h`, or ROI net counts).
    pub value: f64,
}

/// Configuration for [`fit_spatial_kriging`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SpatialKrigingConfig {
    /// Clamp interpolated posterior mean predictions to `>= 0.0`.
    pub clamp_non_negative: bool,
    /// Spatial cell size in meters used to average stationary GPS dwell points (`> 0`).
    pub dedup_cell_m: f64,
    /// Number of pseudo-inputs $M$ used when `FITC` sparse GP inference is active.
    pub fitc_inducing: usize,
    /// Unique-point count above which `FITC` sparse GP inference is used instead of exact Cholesky.
    pub fitc_threshold: usize,
    /// Number of longitude columns in the output heatmap grid (`[4, 160]`).
    pub grid_cols: usize,
    /// Number of latitude rows in the output heatmap grid (`[4, 160]`).
    pub grid_rows: usize,
    /// Minimum half-span padding in meters (ensures linear single-street walks form a 2D corridor).
    pub min_padding_m: f64,
    /// Fractional padding added around each side of the track's bounding box.
    pub padding_fraction: f64,
    /// Use Universal Kriging linear spatial drift (`GpMean::LinearTrend`) when observations span 2D
    /// without near-collinearity, falling back automatically to Ordinary Kriging (`GpMean::Constant`).
    pub universal_linear_drift: bool,
}

impl Default for SpatialKrigingConfig {
    fn default() -> Self {
        Self {
            clamp_non_negative: true,
            dedup_cell_m: 1.0_f64,
            fitc_inducing: 48,
            fitc_threshold: 80,
            grid_cols: 32,
            grid_rows: 32,
            min_padding_m: 15.0_f64,
            padding_fraction: 0.10_f64,
            universal_linear_drift: true,
        }
    }
}

/// Evaluated 2D Kriging posterior mean and $1\sigma$ uncertainty grid in geographic coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpatialKrigingGrid {
    /// Number of longitude columns.
    pub cols: usize,
    /// Northern grid boundary (cell outer edge) in decimal degrees.
    pub lat_max: f64,
    /// Southern grid boundary (cell outer edge) in decimal degrees.
    pub lat_min: f64,
    /// Row cell-center latitudes (`len == rows`, ascending South -> North).
    pub lats: Vec<f64>,
    /// Fitted Matérn $\nu = 5/2$ spatial correlation length scale in meters.
    pub length_scale_m: f64,
    /// Eastern grid boundary (cell outer edge) in decimal degrees.
    pub lon_max: f64,
    /// Western grid boundary (cell outer edge) in decimal degrees.
    pub lon_min: f64,
    /// Column cell-center longitudes (`len == cols`, ascending West -> East).
    pub lons: Vec<f64>,
    /// Row-major (`r * cols + c`) Kriging posterior predictive mean values.
    pub mean: Vec<f64>,
    /// `(min, max)` finite range of [`Self::mean`].
    pub mean_range: (f64, f64),
    /// Fitted nugget / measurement noise variance `sigma_n^2`.
    pub noise_variance: f64,
    /// Number of latitude rows.
    pub rows: usize,
    /// Fitted Matérn $\nu = 5/2$ signal variance.
    pub signal_variance: f64,
    /// Row-major (`r * cols + c`) Kriging posterior latent $1\sigma$ uncertainty values.
    pub stderr: Vec<f64>,
    /// `(min, max)` finite range of [`Self::stderr`].
    pub stderr_range: (f64, f64),
    /// Number of unique deduplicated spatial locations used to fit the GP.
    pub unique_points: usize,
}

impl SpatialKrigingGrid {
    /// Bilinearly interpolates `(mean, stderr)` at `(lat, lon)` when inside the grid bounds.
    #[must_use]
    pub fn sample_bilinear(&self, lat: f64, lon: f64) -> Option<(f64, f64)> {
        if self.rows < 2
            || self.cols < 2
            || lat < self.lat_min
            || lat > self.lat_max
            || lon < self.lon_min
            || lon > self.lon_max
        {
            return None;
        }
        let (&lat_first, &lat_last) = (self.lats.first()?, self.lats.last()?);
        let (&lon_first, &lon_last) = (self.lons.first()?, self.lons.last()?);
        let dlat = (lat_last - lat_first).max(1e-12_f64);
        let dlon = (lon_last - lon_first).max(1e-12_f64);
        let max_row_f = count_to_f64(self.rows.saturating_sub(1));
        let max_col_f = count_to_f64(self.cols.saturating_sub(1));
        let fy = (((lat - lat_first) / dlat) * max_row_f).clamp(0.0_f64, max_row_f);
        let fx = (((lon - lon_first) / dlon) * max_col_f).clamp(0.0_f64, max_col_f);

        let r0 = floor_non_neg_usize(fy).min(self.rows.saturating_sub(2));
        let c0 = floor_non_neg_usize(fx).min(self.cols.saturating_sub(2));
        let ty = fy - count_to_f64(r0);
        let tx = fx - count_to_f64(c0);

        let bilerp = |buf: &[f64]| -> Option<f64> {
            let row0 = r0.saturating_mul(self.cols);
            let row1 = r0.saturating_add(1).saturating_mul(self.cols);
            let c1 = c0.saturating_add(1);
            let v00 = buf.get(row0.saturating_add(c0)).copied()?;
            let v01 = buf.get(row0.saturating_add(c1)).copied()?;
            let v10 = buf.get(row1.saturating_add(c0)).copied()?;
            let v11 = buf.get(row1.saturating_add(c1)).copied()?;
            let bot = tx.mul_add(v01 - v00, v00);
            let top = tx.mul_add(v11 - v10, v10);
            Some(ty.mul_add(top - bot, bot))
        };

        Some((bilerp(&self.mean)?, bilerp(&self.stderr)?))
    }
}

/// Error returned by [`fit_spatial_kriging`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SpatialKrigingError {
    /// Gaussian process marginal-likelihood optimization or Cholesky factorization failed.
    #[error("Gaussian Process Kriging fit failed: {0}")]
    GpFailed(String),
    /// Fewer than 3 valid unique georeferenced observations were available.
    #[error("spatial Kriging requires at least 3 distinct valid GPS points (got {0})")]
    NotEnoughPoints(usize),
}

#[derive(Clone, Copy)]
struct TangentProjection {
    cos_lat0: f64,
    lat0_deg: f64,
    lon0_deg: f64,
}

struct DeduplicatedSurvey {
    bounds_m: (f64, f64, f64, f64),
    proj: TangentProjection,
    x_train: Vec<[f64; 2]>,
    y_train: Vec<f64>,
}

struct GpPredictionSummary {
    length_scale_m: f64,
    mean: Vec<f64>,
    noise_variance: f64,
    signal_variance: f64,
    stderr: Vec<f64>,
}

struct GridGeometry {
    cols: usize,
    lat_max: f64,
    lat_min: f64,
    lats: Vec<f64>,
    lon_max: f64,
    lon_min: f64,
    lons: Vec<f64>,
    rows: usize,
    x_grid: Vec<[f64; 2]>,
}

impl TangentProjection {
    fn new(lat0_deg: f64, lon0_deg: f64) -> Self {
        let cos_lat0 = lat0_deg.to_radians().cos().abs().max(1e-4_f64);
        Self {
            cos_lat0,
            lat0_deg,
            lon0_deg,
        }
    }

    fn to_lat_lon(self, east_m: f64, north_m: f64) -> (f64, f64) {
        let lat_deg = self.lat0_deg + (north_m / EARTH_RADIUS_M).to_degrees();
        let lon_deg = self.lon0_deg + (east_m / (EARTH_RADIUS_M * self.cos_lat0)).to_degrees();
        (lat_deg, lon_deg)
    }

    fn to_meters(self, lat_deg: f64, lon_deg: f64) -> [f64; 2] {
        let east_m = (lon_deg - self.lon0_deg).to_radians() * self.cos_lat0 * EARTH_RADIUS_M;
        let north_m = (lat_deg - self.lat0_deg).to_radians() * EARTH_RADIUS_M;
        [east_m, north_m]
    }
}

fn count_to_f64(count: usize) -> f64 {
    f64::from(u32::try_from(count).unwrap_or(u32::MAX))
}

fn floor_non_neg_usize(val: f64) -> usize {
    if !val.is_finite() || val < 1.0_f64 {
        return 0_usize;
    }
    let floored = val.floor();
    let bits = floored.to_bits();
    let exp = ((bits >> 52_u32) & 0x7ff_u64).saturating_sub(1023_u64);
    if exp >= 63_u64 {
        return usize::MAX;
    }
    let mantissa = (bits & 0x000f_ffff_ffff_ffff_u64) | (1_u64 << 52_u32);
    let int_val = if exp <= 52_u64 {
        mantissa >> 52_u64.saturating_sub(exp)
    } else {
        mantissa << exp.saturating_sub(52_u64)
    };
    usize::try_from(int_val).unwrap_or(usize::MAX)
}

fn round_to_i64(val: f64) -> i64 {
    if !val.is_finite() {
        return if val.is_nan() {
            0_i64
        } else if val.is_sign_negative() {
            i64::MIN
        } else {
            i64::MAX
        };
    }
    let rounded = val.round();
    if rounded.abs() < 1.0_f64 {
        return 0_i64;
    }
    let neg = rounded.is_sign_negative();
    let abs_bits = rounded.abs().to_bits();
    let exp = ((abs_bits >> 52_u32) & 0x7ff_u64).saturating_sub(1023_u64);
    if exp >= 63_u64 {
        return if neg { i64::MIN } else { i64::MAX };
    }
    let mantissa = (abs_bits & 0x000f_ffff_ffff_ffff_u64) | (1_u64 << 52_u32);
    let mag = if exp <= 52_u64 {
        mantissa >> 52_u64.saturating_sub(exp)
    } else {
        mantissa << exp.saturating_sub(52_u64)
    };
    let signed = i64::try_from(mag).unwrap_or(i64::MAX);
    if neg { signed.saturating_neg() } else { signed }
}

fn points_are_well_conditioned_2d(pts: &[[f64; 2]]) -> bool {
    if pts.len() < 8 {
        return false;
    }
    let count_f = count_to_f64(pts.len());
    let mx = pts.iter().map(|pt| pt[0]).sum::<f64>() / count_f;
    let my = pts.iter().map(|pt| pt[1]).sum::<f64>() / count_f;
    let (mut sxx, mut syy, mut sxy) = (0.0_f64, 0.0_f64, 0.0_f64);
    for pt in pts {
        let dx = pt[0] - mx;
        let dy = pt[1] - my;
        sxx = dx.mul_add(dx, sxx);
        syy = dy.mul_add(dy, syy);
        sxy = dx.mul_add(dy, sxy);
    }
    let trace = sxx + syy;
    if trace <= 1e-6_f64 {
        return false;
    }
    let diff = sxx - syy;
    let disc = (4.0_f64 * sxy)
        .mul_add(sxy, diff * diff)
        .max(0.0_f64)
        .sqrt();
    let lam_max = f64::midpoint(trace, disc);
    let lam_min = 0.5_f64 * (trace - disc).max(0.0_f64);
    lam_max > 0.0_f64 && (lam_min / lam_max) > 1e-3_f64
}

fn min_max_range(vals: &[f64]) -> (f64, f64) {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for &val in vals {
        if val.is_finite() {
            lo = lo.min(val);
            hi = hi.max(val);
        }
    }
    if !lo.is_finite() || !hi.is_finite() {
        (0.0_f64, 1.0_f64)
    } else if (hi - lo).abs() < 1e-12_f64 {
        (lo, lo + 1e-6_f64)
    } else {
        (lo, hi)
    }
}

fn deduplicate_samples(
    samples: &[SpatialSample],
    dedup_cell_m: f64,
) -> Result<DeduplicatedSurvey, SpatialKrigingError> {
    let valid: Vec<SpatialSample> = samples
        .iter()
        .copied()
        .filter(|sample| {
            sample.lat.is_finite()
                && sample.lon.is_finite()
                && sample.value.is_finite()
                && (-90.0_f64..=90.0_f64).contains(&sample.lat)
                && (-180.0_f64..=180.0_f64).contains(&sample.lon)
        })
        .collect();
    if valid.len() < 3 {
        return Err(SpatialKrigingError::NotEnoughPoints(valid.len()));
    }

    let n_val = count_to_f64(valid.len());
    let lat0 = valid.iter().map(|sample| sample.lat).sum::<f64>() / n_val;
    let lon0 = valid.iter().map(|sample| sample.lon).sum::<f64>() / n_val;
    let proj = TangentProjection::new(lat0, lon0);

    let cell_m = dedup_cell_m.max(0.05_f64);
    let mut bins: BTreeMap<(i64, i64), (f64, f64, f64, usize)> = BTreeMap::new();
    for sample in &valid {
        let [east_m, north_m] = proj.to_meters(sample.lat, sample.lon);
        let key = (
            round_to_i64(east_m / cell_m),
            round_to_i64(north_m / cell_m),
        );
        let entry = bins.entry(key).or_insert((0.0_f64, 0.0_f64, 0.0_f64, 0));
        entry.0 += east_m;
        entry.1 += north_m;
        entry.2 += sample.value;
        entry.3 = entry.3.saturating_add(1);
    }
    if bins.len() < 3 {
        return Err(SpatialKrigingError::NotEnoughPoints(bins.len()));
    }

    let mut x_train = Vec::with_capacity(bins.len());
    let mut y_train = Vec::with_capacity(bins.len());
    let (mut e_min, mut e_max) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut n_min, mut n_max) = (f64::INFINITY, f64::NEG_INFINITY);
    for &(sum_e, sum_n, sum_v, cnt) in bins.values() {
        let inv = 1.0_f64 / count_to_f64(cnt);
        let east = sum_e * inv;
        let north = sum_n * inv;
        e_min = e_min.min(east);
        e_max = e_max.max(east);
        n_min = n_min.min(north);
        n_max = n_max.max(north);
        x_train.push([east, north]);
        y_train.push(sum_v * inv);
    }

    Ok(DeduplicatedSurvey {
        bounds_m: (e_min, e_max, n_min, n_max),
        proj,
        x_train,
        y_train,
    })
}

fn build_grid_geometry(survey: &DeduplicatedSurvey, config: &SpatialKrigingConfig) -> GridGeometry {
    let (e_min, e_max, n_min, n_max) = survey.bounds_m;
    let span_e = (e_max - e_min).max(1.0_f64);
    let span_n = (n_max - n_min).max(1.0_f64);

    let rows = config.grid_rows.clamp(4, 160);
    let cols = config.grid_cols.clamp(4, 160);
    let pad_f = config.padding_fraction.clamp(0.0_f64, 1.0_f64);
    let min_pad = config.min_padding_m.max(1.0_f64);
    let pad_e = (span_e * pad_f).max(min_pad);
    let pad_n = (span_n * pad_f).max(min_pad);

    let grid_e_min = e_min - pad_e;
    let grid_e_max = e_max + pad_e;
    let grid_n_min = n_min - pad_n;
    let grid_n_max = n_max + pad_n;

    let step_e = (grid_e_max - grid_e_min) / count_to_f64(cols);
    let step_n = (grid_n_max - grid_n_min) / count_to_f64(rows);

    let mut lats = Vec::with_capacity(rows);
    let mut lons = Vec::with_capacity(cols);
    for row in 0..rows {
        let n_center = (count_to_f64(row) + 0.5_f64).mul_add(step_n, grid_n_min);
        let (lat, _) = survey.proj.to_lat_lon(0.0_f64, n_center);
        lats.push(lat);
    }
    for col in 0..cols {
        let e_center = (count_to_f64(col) + 0.5_f64).mul_add(step_e, grid_e_min);
        let (_, lon) = survey.proj.to_lat_lon(e_center, 0.0_f64);
        lons.push(lon);
    }

    let mut x_grid = Vec::with_capacity(rows.saturating_mul(cols));
    for row in 0..rows {
        let n_center = (count_to_f64(row) + 0.5_f64).mul_add(step_n, grid_n_min);
        for col in 0..cols {
            let e_center = (count_to_f64(col) + 0.5_f64).mul_add(step_e, grid_e_min);
            x_grid.push([e_center, n_center]);
        }
    }

    let (lat_min, lon_min) = survey.proj.to_lat_lon(grid_e_min, grid_n_min);
    let (lat_max, lon_max) = survey.proj.to_lat_lon(grid_e_max, grid_n_max);

    GridGeometry {
        cols,
        lat_max,
        lat_min,
        lats,
        lon_max,
        lon_min,
        lons,
        rows,
        x_grid,
    }
}

fn fit_gp_and_predict(
    x_train: &[[f64; 2]],
    y_train: &[f64],
    x_grid: &[[f64; 2]],
    diag_span: f64,
    config: &SpatialKrigingConfig,
) -> Result<GpPredictionSummary, SpatialKrigingError> {
    let unique_points = x_train.len();
    let y_mean = y_train.iter().sum::<f64>() / count_to_f64(unique_points);
    let y_var = (y_train
        .iter()
        .map(|&val| (val - y_mean).powi(2))
        .sum::<f64>()
        / count_to_f64(unique_points.saturating_sub(1).max(1)))
    .max(1e-4_f64);

    let init_ls = (0.25_f64 * diag_span).clamp(2.0_f64, 50_000.0_f64);
    let init_noise = (0.05_f64 * y_var).max(1e-6_f64);

    let mean_model = if config.universal_linear_drift && points_are_well_conditioned_2d(x_train) {
        GpMean::LinearTrend
    } else {
        GpMean::Constant
    };
    let approx = if unique_points > config.fitc_threshold.max(16) {
        GpApproximation::Fitc {
            n_inducing: config
                .fitc_inducing
                .clamp(8, unique_points.saturating_sub(1)),
        }
    } else {
        GpApproximation::Exact
    };

    let gp = GaussianProcess::new(GpKernel::Matern52 {
        variance: y_var,
        length_scale: init_ls,
    })
    .with_mean(mean_model)
    .with_approximation(approx)
    .with_noise(init_noise, true)
    .with_optimizer_budget(25, 0)
    .with_jitter(1e-8_f64);

    let fitted = match gp.fit(x_train, y_train) {
        Ok(model) => model,
        Err(_) => {
            // Fallback to Ordinary Kriging with fixed conservative hyperparameters if
            // extreme outlier geometry causes marginal-likelihood L-BFGS to stall.
            GaussianProcess::new(GpKernel::Matern52 {
                variance: y_var,
                length_scale: init_ls,
            })
            .with_mean(GpMean::Constant)
            .with_noise(init_noise, false)
            .with_optimize_hyperparams(false)
            .with_jitter(1e-6_f64)
            .fit(x_train, y_train)
            .map_err(|err| SpatialKrigingError::GpFailed(err.to_string()))?
        }
    };

    let (signal_variance, length_scale_m) = if let GpKernel::Matern52 {
        variance,
        length_scale,
    } = fitted.kernel
    {
        (variance, length_scale)
    } else {
        (y_var, init_ls)
    };

    let pred = fitted.predict(x_grid);
    let mut mean = pred.mean;
    if config.clamp_non_negative {
        for val in &mut mean {
            *val = val.max(0.0_f64);
        }
    }

    Ok(GpPredictionSummary {
        length_scale_m,
        mean,
        noise_variance: fitted.noise_variance,
        signal_variance,
        stderr: pred.stderr,
    })
}

/// Fits a 2D Matérn-5/2 Universal/Ordinary Kriging model to `samples` and evaluates
/// posterior mean and $1\sigma$ uncertainty heatmaps on a regular geographic grid.
///
/// # Errors
///
/// Returns [`SpatialKrigingError::NotEnoughPoints`] when fewer than 3 distinct valid
/// georeferenced observations remain after deduplication, or [`SpatialKrigingError::GpFailed`]
/// if GP covariance factorization fails.
pub fn fit_spatial_kriging(
    samples: &[SpatialSample],
    config: &SpatialKrigingConfig,
) -> Result<SpatialKrigingGrid, SpatialKrigingError> {
    let survey = deduplicate_samples(samples, config.dedup_cell_m)?;
    let (e_min, e_max, n_min, n_max) = survey.bounds_m;
    let span_e = (e_max - e_min).max(1.0_f64);
    let span_n = (n_max - n_min).max(1.0_f64);
    let diag_span = span_e.hypot(span_n).max(5.0_f64);

    let geom = build_grid_geometry(&survey, config);
    let summary = fit_gp_and_predict(
        &survey.x_train,
        &survey.y_train,
        &geom.x_grid,
        diag_span,
        config,
    )?;
    let mean_range = min_max_range(&summary.mean);
    let stderr_range = min_max_range(&summary.stderr);

    Ok(SpatialKrigingGrid {
        cols: geom.cols,
        lat_max: geom.lat_max,
        lat_min: geom.lat_min,
        lats: geom.lats,
        length_scale_m: summary.length_scale_m,
        lon_max: geom.lon_max,
        lon_min: geom.lon_min,
        lons: geom.lons,
        mean: summary.mean,
        mean_range,
        noise_variance: summary.noise_variance,
        rows: geom.rows,
        signal_variance: summary.signal_variance,
        stderr: summary.stderr,
        stderr_range,
        unique_points: survey.x_train.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn universal_kriging_localizes_hotspot_and_inflates_uncertainty_away_from_track() {
        let base_lat = 55.7050_f64;
        let base_lon = 13.1910_f64;
        let proj = TangentProjection::new(base_lat, base_lon);

        // Two survey transects crossing near a localized radiation hotspot at (+15 m, +10 m).
        let hotspot = [15.0_f64, 10.0_f64];
        let mut samples = Vec::new();
        for step in -6_i32..=6_i32 {
            let dist = f64::from(step) * 12.0_f64;
            for [east, north] in [[dist, 8.0_f64], [12.0_f64, dist]] {
                let de = east - hotspot[0];
                let dn = north - hotspot[1];
                let r2 = de.mul_add(de, dn * dn);
                let dose = 2.4_f64.mul_add((-0.5_f64 * r2 / (22.0_f64.powi(2))).exp(), 0.12_f64);
                let (lat, lon) = proj.to_lat_lon(east, north);
                samples.push(SpatialSample {
                    lat,
                    lon,
                    value: dose,
                });
            }
        }
        // Add duplicate stationary dwell points to exercise deduplication.
        let first_sample = samples.first().copied().unwrap();
        samples.push(first_sample);
        samples.push(first_sample);

        let grid = fit_spatial_kriging(
            &samples,
            &SpatialKrigingConfig {
                grid_cols: 28,
                grid_rows: 28,
                ..Default::default()
            },
        )
        .unwrap();

        assert_eq!(grid.mean.len(), 28 * 28);
        assert_eq!(grid.stderr.len(), 28 * 28);
        assert!(grid.length_scale_m > 3.0_f64 && grid.length_scale_m < 500.0_f64);

        let (hot_lat, hot_lon) = proj.to_lat_lon(15.0_f64, 10.0_f64);
        let (far_lat, far_lon) = proj.to_lat_lon(-70.0_f64, -70.0_f64);
        let (track_lat, track_lon) = proj.to_lat_lon(12.0_f64, -36.0_f64);

        let (hot_mean, hot_se) = grid.sample_bilinear(hot_lat, hot_lon).unwrap();
        let (far_mean, far_se) = grid.sample_bilinear(far_lat, far_lon).unwrap();
        let (_, track_se) = grid.sample_bilinear(track_lat, track_lon).unwrap();

        assert!(
            hot_mean > far_mean + 1.2_f64,
            "hotspot mean ({hot_mean}) should strongly exceed background corner ({far_mean})"
        );
        assert!(
            far_se > track_se * 1.35_f64 && far_se > hot_se * 1.25_f64,
            "unvisited corner uncertainty ({far_se}) must exceed on-track uncertainty ({track_se})"
        );
    }

    #[test]
    fn collinear_single_street_walk_and_fitc_large_survey_succeed() {
        let base_lat = 59.3293_f64;
        let base_lon = 18.0686_f64;
        let proj = TangentProjection::new(base_lat, base_lon);

        // 1. Strictly collinear North-South walk falls back safely to Ordinary Kriging.
        let collinear: Vec<SpatialSample> = (0_i32..12_i32)
            .map(|step| {
                let north = f64::from(step) * 8.0_f64;
                let (lat, lon) = proj.to_lat_lon(0.0_f64, north);
                SpatialSample {
                    lat,
                    lon,
                    value: 15.0_f64
                        .mul_add((-(north - 40.0_f64).powi(2) / 400.0_f64).exp(), 5.0_f64),
                }
            })
            .collect();
        let grid_line = fit_spatial_kriging(&collinear, &SpatialKrigingConfig::default()).unwrap();
        assert!(
            grid_line
                .mean
                .iter()
                .all(|val| val.is_finite() && *val >= 0.0_f64)
        );

        // 2. >120 unique 2D points triggers FITC sparse GP approximation cleanly.
        let mut dense = Vec::with_capacity(144);
        for row in 0_i32..12_i32 {
            for col in 0_i32..12_i32 {
                let east = f64::from(col) * 10.0_f64;
                let north = f64::from(row) * 10.0_f64;
                let (lat, lon) = proj.to_lat_lon(east, north);
                dense.push(SpatialSample {
                    lat,
                    lon,
                    value: 50.0_f64.mul_add(
                        (-(east - 55.0_f64).hypot(north - 55.0_f64) / 30.0_f64).exp(),
                        12.0_f64,
                    ),
                });
            }
        }
        let grid_fitc = fit_spatial_kriging(
            &dense,
            &SpatialKrigingConfig {
                grid_cols: 20,
                grid_rows: 20,
                fitc_threshold: 100,
                fitc_inducing: 36,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(grid_fitc.unique_points, 144);
        assert!(grid_fitc.mean_range.1 > 45.0_f64);

        // 3. Rejects < 3 valid points.
        let head: Vec<SpatialSample> = dense.iter().take(2).copied().collect();
        assert!(matches!(
            fit_spatial_kriging(&head, &SpatialKrigingConfig::default()),
            Err(SpatialKrigingError::NotEnoughPoints(2))
        ));
    }
}
