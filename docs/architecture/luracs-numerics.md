# `luracs-numerics` — Subsystem Architecture

Pure math, signal-processing, spectroscopy fitting, calibration, peak-finding, and deconvolution engine. Re-exports `rslmfit` as `fit`.

```mermaid
flowchart TD
    subgraph PEAK["Peak Detection Pipeline (peak_detection/)"]
        PS["peak_search.rs (find_peaks · find_peaks_with_config · anscombe_transform · mad_threshold)"]
        SU["signal_utils.rs (validation · smoothing prep)"]
        MS["multiscale.rs (run_multiscale_search)"]
        RES["resolution.rs (SelfCalibratedResolution · ResolutionModelKind)"]
        DISC["discriminator.rs (peak_discriminator · discriminate_candidates)"]
        CASH["cash_solver.rs (Poisson Cash-statistic solver)"]
        DBL["doublets.rs (overlapping doublet resolution)"]
    end

    subgraph FIT["ROI & Polynomial Fitting (fitting/)"]
        GF["gaussian_fitter.rs (fit_roi_peaks · RoiFitRequest · RoiFitOutcome)"]
        FR["fit_result.rs (Fit · FitQuality · FitType · BkgType · PeakShape · ContinuumShape)"]
        PF["polyfit.rs (polyfit_weighted · PolyfitError)"]
    end

    subgraph CAL["Calibration & Physics Models (calibration/)"]
        EN["energy.rs (calibrate_x_axis · CalibrationResult)"]
        CF["curve_fitting.rs (fit_efficiency_curve · fit_resolution_curve · fit_efficiency_pspline · fit_efficiency_pspline_auto · ConfidenceBand)"]
        PM["physics_models.rs (EfficiencySignature · ResolutionSignature · EvalFn)"]
        EF["efficiency.rs (u_intrinsic_efficiency)"]
    end

    subgraph DECONV["Spectrum Deconvolution (deconvolution/)"]
        CSR["csr.rs (CsrMatrix sparse response)"]
        PROC["process_matrix.rs (region & escape helpers)"]
        MLEM["ml_em.rs (ml_em · MlEmOptions)"]
        RL["richardson_lucy.rs (richardson_lucy)"]
    end

    subgraph FILT["1D Signal Filters (filters/), Continuum Baselines (baseline.rs) & Background Comparison (bkg_compare.rs)"]
        SIMPLE["simple.rs (mean_filter · median_filter · correlate1d · convolve1d)"]
        GAUSS["gaussian.rs (gaussian_kernel · gaussian_filter_1d)"]
        SG["savgol.rs (savgol_coeffs · savgol_filter)"]
        EDGE["edge.rs (EdgeMode) + error.rs (FilterError)"]
        BASE["baseline.rs (ContinuumMethod: SNIP · AdaptiveSnip · arPLS · asPLS · RollingBall · IMor · FABC · BEADS · ShirleyStep · estimate_hybrid_baseline)"]
        BKGC["bkg_compare.rs (li_ma_significance · poisson_z_score · fg_bg_ratio · currie_critical_limit · background_uncertainty_band · mariscotti_significance · align_background_gain · compute_anchor_scale)"]
    end

    subgraph KRIG["2D Geostatistical Mapping (spatial_kriging.rs)"]
        SK["spatial_kriging.rs (fit_spatial_kriging · SpatialKrigingGrid · Matern-5/2 Universal Kriging & FITC)"]
    end

    subgraph FOUND["Foundations"]
        HELP["helpers.rs (interp · polyval · median · searchsorted_left)"]
        QTY["quantity.rs (Quantity · Unit · Value · ricemath-uncertain)"]
        COMP["compression.rs (compress_spectrum · decompress_spectrum · base64 · zip_files)"]
        RSLM["rslmfit 0.4 (LM / TRF / Poisson W-stat / ODR / REML P-splines / SNIP & arPLS / 2D GP Kriging)"]
    end

    PS --> SU --> MS --> RES
    MS --> DISC
    DISC --> CASH
    DISC --> DBL

    GF --> FR
    GF --> PF
    GF --> HELP
    GF --> RSLM

    EN --> PF
    EN --> HELP
    EN --> RSLM
    CF --> PM
    CF --> RSLM
    EF --> QTY

    RL --> MLEM
    MLEM --> CSR
    PROC --> CSR

    GAUSS --> SIMPLE
    SIMPLE --> EDGE
    SG --> EDGE
    BASE --> RSLM
    BASE --> BKGC
    SK --> RSLM
```
