# End-to-End Flow: File Import → Analysis (Peak Search / ROI Fit / Calibration / Deconvolution) → Export

Traces a spectrum file from disk/drop/SAF all the way through parsing, ROI & physics analysis, library indexing, and export.

```mermaid
sequenceDiagram
    participant UI as Frontend (egui / mobile / headless)
    participant ED as EventDispatcher
    participant IOM as IoManager (Importer · Exporter · FileIndex)
    participant IO as luracs-io (Parsers & Writers)
    participant SM as SpectrumManager
    participant RM as RoiManager
    participant NUM as luracs-numerics (rslmfit)
    participant NLIB as NuclideLibrary (iridium)

    Note over UI,NLIB: 1. Import & Instrument Discovery
    UI->>ED: AppCommand::ImportPaths (N42 / SPE / TKA / ZIP)
    ED->>IOM: Importer parses via luracs-io
    IOM->>IO: XmlParser (n42/vendor) / SpeParser / TkaParser
    IO-->>IOM: Spectrum + ParsedInstrument + PeakExtras
    IOM-->>ED: IoManagerEvent::SpectrumImported
    ED->>SM: Add Spectrum (emits InstrumentDiscovered if new)
    SM-->>ED: SpectrumManagerEvent::InstrumentDiscovered
    ED->>IOM: Persist UniqueInstrument XML + update InstrumentLibrary & FileIndex
    ED-->>UI: AppEvent::SpectrumAdded -> SpectrumScreen / Canvas renders StepMid bins

    Note over UI,NLIB: 2. Peak Search, ROI Fitting & Isotope ID
    UI->>ED: AppCommand::FindPeaks / AddRoi / UpdateRoi
    ED->>RM: Run peak search or ROI fit
    RM->>NUM: peak_detection::find_peaks (Anscombe -> multiscale -> Cash solver -> doublets)
    RM->>NUM: fitting::fit_roi_peaks (Gaussian / continuum via rslmfit)
    RM->>NLIB: Match peak energies against Iridium emissions & decay chains
    NUM-->>RM: Vec of PeakRoi / RoiFitOutcome (Fit + FitQuality)
    RM-->>ED: RoiEvent::Updated / Fitted
    ED-->>UI: SpectrumScreen overlays fits + Spectrum ROIs / Isotopics tables update

    Note over UI,NLIB: 3. Calibration & Deconvolution
    UI->>ED: Calibration / Resolution / Efficiency / Deconvolution action
    ED->>NUM: calibration::energy (ODR) / curve_fitting (FWHM · Efficiency · P-Spline) / deconvolution (RL · ML-EM)
    NUM-->>ED: CalibrationResult / CalibrationCurveFit / Deconvolved Spectrum
    ED->>IOM: apply_to_instruments -> persist updated curves to InstrumentLibrary & FileIndex
    ED->>SM: Re-calibrate active Spectrum energy axis

    Note over UI,NLIB: 4. Export & Library Persistence
    UI->>ED: AppCommand::Export (N42 / CSV / XLSX / ZIP / Report)
    ED->>IOM: Exporter dispatches to luracs-io
    IOM->>IO: n42_writer / n42_report_writer / export::{csv,xlsx} / library_zip / save_to_internal
    IO-->>IOM: Written file(s) (on Android: staged -> SAF or Share Sheet)
    IOM-->>ED: IoManagerEvent::ExportComplete
    ED-->>UI: Toast / StatusStrip confirmation
```
