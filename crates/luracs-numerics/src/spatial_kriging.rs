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

const EARTH_RADIUS_M: f64 = 6_371_000.0;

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
    /// Number of longitude columns in the output heatmap grid (`[4, 160]`).
    pub grid_cols: usize,
    /// Number of latitude rows in the output heatmap grid (`[4, 160]`).
    pub grid_rows: usize,
    /// Fractional padding added around each side of the track's bounding box.
    pub padding_fraction: f64,
    /// Minimum half-span padding in meters (ensures linear single-street walks form a 2D corridor).
    pub min_padding_m: f64,
    /// Spatial cell size in meters used to average stationary GPS dwell points (`> 0`).
    pub dedup_cell_m: f64,
    /// Use Universal Kriging linear spatial drift (`GpMean::LinearTrend`) when observations span 2D
    /// without near-collinearity, falling back automatically to Ordinary Kriging (`GpMean::Constant`).
    pub universal_linear_drift: bool,
    /// Unique-point count above which `FITC` sparse GP inference is used instead of exact Cholesky.
    pub fitc_threshold: usize,
    /// Number of pseudo-inputs $M$ used when `FITC` sparse GP inference is active.
    pub fitc_inducing: usize,
    /// Clamp interpolated posterior mean predictions to `>= 0.0`.
    pub clamp_non_negative: bool,
}

impl Default for SpatialKrigingConfig {
    fn default() -> Self {
        Self {
            grid_cols: 32,
            grid_rows: 32,
            padding_fraction: 0.10,
            min_padding_m: 15.0,
            dedup_cell_m: 1.0,
            universal_linear_drift: true,
            fitc_threshold: 80,
            fitc_inducing: 48,
            clamp_non_negative: true,
        }
    }
}

/// Evaluated 2D Kriging posterior mean and $1\sigma$ uncertainty grid in geographic coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpatialKrigingGrid {
    /// Number of latitude rows.
    pub rows: usize,
    /// Number of longitude columns.
    pub cols: usize,
    /// Southern grid boundary (cell outer edge) in decimal degrees.
    pub lat_min: f64,
    /// Northern grid boundary (cell outer edge) in decimal degrees.
    pub lat_max: f64,
    /// Western grid boundary (cell outer edge) in decimal degrees.
    pub lon_min: f64,
    /// Eastern grid boundary (cell outer edge) in decimal degrees.
    pub lon_max: f64,
    /// Row cell-center latitudes (`len == rows`, ascending South -> North).
    pub lats: Vec<f64>,
    /// Column cell-center longitudes (`len == cols`, ascending West -> East).
    pub lons: Vec<f64>,
    /// Row-major (`r * cols + c`) Kriging posterior predictive mean values.
    pub mean: Vec<f64>,
    /// Row-major (`r * cols + c`) Kriging posterior latent $1\sigma$ uncertainty values.
    pub stderr: Vec<f64>,
    /// `(min, max)` finite range of [`Self::mean`].
    pub mean_range: (f64, f64),
    /// `(min, max)` finite range of [`Self::stderr`].
    pub stderr_range: (f64, f64),
    /// Fitted Matérn $\nu = 5/2$ spatial correlation length scale in meters.
    pub length_scale_m: f64,
    /// Fitted Matérn $\nu = 5/2$ signal variance.
    pub signal_variance: f64,
    /// Fitted nugget / measurement noise variance `sigma_n^2`.
    pub noise_variance: f64,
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
        let dlat = (self.lats[self.rows - 1] - self.lats[0]).max(1e-12);
        let dlon = (self.lons[self.cols - 1] - self.lons[0]).max(1e-12);
        let fy = (((lat - self.lats[0]) / dlat) * ((self.rows - 1) as f64))
            .clamp(0.0, (self.rows - 1) as f64);
        let fx = (((lon - self.lons[0]) / dlon) * ((self.cols - 1) as f64))
            .clamp(0.0, (self.cols - 1) as f64);

        let r0 = (fy.floor() as usize).min(self.rows - 2);
        let c0 = (fx.floor() as usize).min(self.cols - 2);
        let ty = fy - (r0 as f64);
        let tx = fx - (c0 as f64);

        let bilerp = |buf: &[f64]| -> f64 {
            let v00 = buf[r0 * self.cols + c0];
            let v01 = buf[r0 * self.cols + c0 + 1];
            let v10 = buf[(r0 + 1) * self.cols + c0];
            let v11 = buf[(r0 + 1) * self.cols + c0 + 1];
            let bot = tx.mul_add(v01 - v00, v00);
            let top = tx.mul_add(v11 - v10, v10);
            ty.mul_add(top - bot, bot)
        };

        Some((bilerp(&self.mean), bilerp(&self.stderr)))
    }
}

/// Error returned by [`fit_spatial_kriging`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SpatialKrigingError {
    /// Fewer than 3 valid unique georeferenced observations were available.
    #[error("spatial Kriging requires at least 3 distinct valid GPS points (got {0})")]
    NotEnoughPoints(usize),
    /// Gaussian process marginal-likelihood optimization or Cholesky factorization failed.
    #[error("Gaussian Process Kriging fit failed: {0}")]
    GpFailed(String),
}

#[derive(Clone, Copy)]
struct TangentProjection {
    lat0_deg: f64,
    lon0_deg: f64,
    cos_lat0: f64,
}

impl TangentProjection {
    fn new(lat0_deg: f64, lon0_deg: f64) -> Self {
        let cos_lat0 = lat0_deg.to_radians().cos().abs().max(1e-4);
        Self {
            lat0_deg,
            lon0_deg,
            cos_lat0,
        }
    }

    fn to_meters(self, lat_deg: f64, lon_deg: f64) -> [f64; 2] {
        let east_m = (lon_deg - self.lon0_deg).to_radians() * self.cos_lat0 * EARTH_RADIUS_M;
        let north_m = (lat_deg - self.lat0_deg).to_radians() * EARTH_RADIUS_M;
        [east_m, north_m]
    }

    fn to_lat_lon(self, east_m: f64, north_m: f64) -> (f64, f64) {
        let lat_deg = self.lat0_deg + (north_m / EARTH_RADIUS_M).to_degrees();
        let lon_deg = self.lon0_deg + (east_m / (EARTH_RADIUS_M * self.cos_lat0)).to_degrees();
        (lat_deg, lon_deg)
    }
}

fn points_are_well_conditioned_2d(pts: &[[f64; 2]]) -> bool {
    if pts.len() < 8 {
        return false;
    }
    let n = pts.len() as f64;
    let mx = pts.iter().map(|p| p[0]).sum::<f64>() / n;
    let my = pts.iter().map(|p| p[1]).sum::<f64>() / n;
    let (mut sxx, mut syy, mut sxy) = (0.0_f64, 0.0_f64, 0.0_f64);
    for p in pts {
        let dx = p[0] - mx;
        let dy = p[1] - my;
        sxx = dx.mul_add(dx, sxx);
        syy = dy.mul_add(dy, syy);
        sxy = dx.mul_add(dy, sxy);
    }
    let trace = sxx + syy;
    if trace <= 1e-6 {
        return false;
    }
    let diff = sxx - syy;
    let disc = (4.0 * sxy).mul_add(sxy, diff * diff).max(0.0).sqrt();
    let lam_max = 0.5 * (trace + disc);
    let lam_min = 0.5 * (trace - disc).max(0.0);
    lam_max > 0.0 && (lam_min / lam_max) > 1e-3
}

fn min_max_range(vals: &[f64]) -> (f64, f64) {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for &v in vals {
        if v.is_finite() {
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    if !lo.is_finite() || !hi.is_finite() {
        (0.0, 1.0)
    } else if (hi - lo).abs() < 1e-12 {
        (lo, lo + 1e-6)
    } else {
        (lo, hi)
    }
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
    let valid: Vec<SpatialSample> = samples
        .iter()
        .copied()
        .filter(|s| {
            s.lat.is_finite()
                && s.lon.is_finite()
                && s.value.is_finite()
                && (-90.0..=90.0).contains(&s.lat)
                && (-180.0..=180.0).contains(&s.lon)
        })
        .collect();
    if valid.len() < 3 {
        return Err(SpatialKrigingError::NotEnoughPoints(valid.len()));
    }

    let n_val = valid.len() as f64;
    let lat0 = valid.iter().map(|s| s.lat).sum::<f64>() / n_val;
    let lon0 = valid.iter().map(|s| s.lon).sum::<f64>() / n_val;
    let proj = TangentProjection::new(lat0, lon0);

    let cell_m = config.dedup_cell_m.max(0.05);
    let mut bins: BTreeMap<(i64, i64), (f64, f64, f64, usize)> = BTreeMap::new();
    for s in &valid {
        let [e_m, n_m] = proj.to_meters(s.lat, s.lon);
        let key = ((e_m / cell_m).round() as i64, (n_m / cell_m).round() as i64);
        let entry = bins.entry(key).or_insert((0.0, 0.0, 0.0, 0));
        entry.0 += e_m;
        entry.1 += n_m;
        entry.2 += s.value;
        entry.3 += 1;
    }
    if bins.len() < 3 {
        return Err(SpatialKrigingError::NotEnoughPoints(bins.len()));
    }

    let mut x_train: Vec<[f64; 2]> = Vec::with_capacity(bins.len());
    let mut y_train: Vec<f64> = Vec::with_capacity(bins.len());
    let (mut e_min, mut e_max) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut n_min, mut n_max) = (f64::INFINITY, f64::NEG_INFINITY);
    for (se, sn, sv, cnt) in bins.values() {
        let inv = 1.0 / (*cnt as f64);
        let e = se * inv;
        let n = sn * inv;
        e_min = e_min.min(e);
        e_max = e_max.max(e);
        n_min = n_min.min(n);
        n_max = n_max.max(n);
        x_train.push([e, n]);
        y_train.push(sv * inv);
    }

    let unique_points = x_train.len();
    let span_e = (e_max - e_min).max(1.0);
    let span_n = (n_max - n_min).max(1.0);
    let diag_span = span_e.hypot(span_n).max(5.0);

    let y_mean = y_train.iter().sum::<f64>() / (unique_points as f64);
    let y_var = (y_train
        .iter()
        .map(|&v| (v - y_mean).powi(2))
        .sum::<f64>()
        / ((unique_points - 1).max(1) as f64))
    .max(1e-4);

    let init_ls = (0.25 * diag_span).clamp(2.0, 50_000.0);
    let init_noise = (0.05 * y_var).max(1e-6);

    let mean_model = if config.universal_linear_drift && points_are_well_conditioned_2d(&x_train) {
        GpMean::LinearTrend
    } else {
        GpMean::Constant
    };
    let approx = if unique_points > config.fitc_threshold.max(16) {
        GpApproximation::Fitc {
            n_inducing: config.fitc_inducing.clamp(8, unique_points - 1),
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
    .with_jitter(1e-8);

    let fitted = match gp.fit(&x_train, &y_train) {
        Ok(f) => f,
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
            .with_jitter(1e-6)
            .fit(&x_train, &y_train)
            .map_err(|e| SpatialKrigingError::GpFailed(e.to_string()))?
        }
    };

    let (signal_variance, length_scale_m) = match fitted.kernel {
        GpKernel::Matern52 {
            variance,
            length_scale,
        } => (variance, length_scale),
        _ => (y_var, init_ls),
    };

    let rows = config.grid_rows.clamp(4, 160);
    let cols = config.grid_cols.clamp(4, 160);
    let pad_f = config.padding_fraction.clamp(0.0, 1.0);
    let min_pad = config.min_padding_m.max(1.0);
    let pad_e = (span_e * pad_f).max(min_pad);
    let pad_n = (span_n * pad_f).max(min_pad);

    let grid_e_min = e_min - pad_e;
    let grid_e_max = e_max + pad_e;
    let grid_n_min = n_min - pad_n;
    let grid_n_max = n_max + pad_n;

    let step_e = (grid_e_max - grid_e_min) / (cols as f64);
    let step_n = (grid_n_max - grid_n_min) / (rows as f64);

    let mut lats = Vec::with_capacity(rows);
    let mut lons = Vec::with_capacity(cols);
    for r in 0..rows {
        let n_center = ((r as f64) + 0.5).mul_add(step_n, grid_n_min);
        let (lat, _) = proj.to_lat_lon(0.0, n_center);
        lats.push(lat);
    }
    for c in 0..cols {
        let e_center = ((c as f64) + 0.5).mul_add(step_e, grid_e_min);
        let (_, lon) = proj.to_lat_lon(e_center, 0.0);
        lons.push(lon);
    }

    let mut x_grid = Vec::with_capacity(rows * cols);
    for r in 0..rows {
        let n_center = ((r as f64) + 0.5).mul_add(step_n, grid_n_min);
        for c in 0..cols {
            let e_center = ((c as f64) + 0.5).mul_add(step_e, grid_e_min);
            x_grid.push([e_center, n_center]);
        }
    }

    let pred = fitted.predict(&x_grid);
    let mut mean = pred.mean;
    if config.clamp_non_negative {
        for v in &mut mean {
            *v = v.max(0.0);
        }
    }
    let stderr = pred.stderr;
    let mean_range = min_max_range(&mean);
    let stderr_range = min_max_range(&stderr);

    let (lat_min, lon_min) = proj.to_lat_lon(grid_e_min, grid_n_min);
    let (lat_max, lon_max) = proj.to_lat_lon(grid_e_max, grid_n_max);

    Ok(SpatialKrigingGrid {
        rows,
        cols,
        lat_min,
        lat_max,
        lon_min,
        lon_max,
        lats,
        lons,
        mean,
        stderr,
        mean_range,
        stderr_range,
        length_scale_m,
        signal_variance,
        noise_variance: fitted.noise_variance,
        unique_points,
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
        for i in -6..=6 {
            let d = (i as f64) * 12.0;
            for [e, n] in [[d, 8.0], [12.0, d]] {
                let de = e - hotspot[0];
                let dn = n - hotspot[1];
                let r2 = de.mul_add(de, dn * dn);
                let dose = 2.4f64.mul_add((-0.5 * r2 / (22.0_f64.powi(2))).exp(), 0.12);
                let (lat, lon) = proj.to_lat_lon(e, n);
                samples.push(SpatialSample {
                    lat,
                    lon,
                    value: dose,
                });
            }
        }
        // Add duplicate stationary dwell points to exercise deduplication.
        samples.push(samples[0]);
        samples.push(samples[0]);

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
        assert!(grid.length_scale_m > 3.0 && grid.length_scale_m < 500.0);

        let (hot_lat, hot_lon) = proj.to_lat_lon(15.0, 10.0);
        let (far_lat, far_lon) = proj.to_lat_lon(-70.0, -70.0);
        let (track_lat, track_lon) = proj.to_lat_lon(12.0, -36.0);

        let (hot_mean, hot_se) = grid.sample_bilinear(hot_lat, hot_lon).unwrap();
        let (far_mean, far_se) = grid.sample_bilinear(far_lat, far_lon).unwrap();
        let (_, track_se) = grid.sample_bilinear(track_lat, track_lon).unwrap();

        assert!(
            hot_mean > far_mean + 1.2,
            "hotspot mean ({hot_mean}) should strongly exceed background corner ({far_mean})"
        );
        assert!(
            far_se > track_se * 1.35 && far_se > hot_se * 1.25,
            "unvisited corner uncertainty ({far_se}) must exceed on-track uncertainty ({track_se})"
        );
    }

    #[test]
    fn collinear_single_street_walk_and_fitc_large_survey_succeed() {
        let base_lat = 59.3293_f64;
        let base_lon = 18.0686_f64;
        let proj = TangentProjection::new(base_lat, base_lon);

        // 1. Strictly collinear North-South walk falls back safely to Ordinary Kriging.
        let collinear: Vec<SpatialSample> = (0..12)
            .map(|i| {
                let n = (i as f64) * 8.0;
                let (lat, lon) = proj.to_lat_lon(0.0, n);
                SpatialSample {
                    lat,
                    lon,
                    value: 15.0f64.mul_add((-(n - 40.0).powi(2) / 400.0).exp(), 5.0),
                }
            })
            .collect();
        let grid_line = fit_spatial_kriging(&collinear, &SpatialKrigingConfig::default()).unwrap();
        assert!(grid_line.mean.iter().all(|v| v.is_finite() && *v >= 0.0));

        // 2. >120 unique 2D points triggers FITC sparse GP approximation cleanly.
        let mut dense = Vec::with_capacity(144);
        for r in 0..12 {
            for c in 0..12 {
                let e = (c as f64) * 10.0;
                let n = (r as f64) * 10.0;
                let (lat, lon) = proj.to_lat_lon(e, n);
                dense.push(SpatialSample {
                    lat,
                    lon,
                    value: 50.0f64.mul_add((-(e - 55.0).hypot(n - 55.0) / 30.0).exp(), 12.0),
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
        assert!(grid_fitc.mean_range.1 > 45.0);

        // 3. Rejects < 3 valid points.
        assert!(matches!(
            fit_spatial_kriging(&dense[..2], &SpatialKrigingConfig::default()),
            Err(SpatialKrigingError::NotEnoughPoints(2))
        ));
    }
}
