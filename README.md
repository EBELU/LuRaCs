![banner](docs/imgs/banner.png)
# LuRaCs - *Lund University radiation computing suite*
![License](https://img.shields.io/badge/license-GPL--3.0-blue.svg) [![Docs: CC BY-SA 4.0](https://img.shields.io/badge/docs-CC_BY_SA_4.0-lightgrey.svg)](https://creativecommons.org/licenses/by-sa/4.0/) ![Rust](https://img.shields.io/badge/rust-edition_2024-orange.svg) ![egui](https://img.shields.io/badge/GUI-egui-green.svg) ![Tauri](https://img.shields.io/badge/Mobile-Tauri_v2_%2B_Svelte_5-blue.svg) ![MapLibre](https://img.shields.io/badge/MapLibre-GL_JS-blue.svg)

Copyright (c) 2026 Erik Ewald

LuRaCs is a free, open-source application designed for the measurement and analysis of nuclear radiation with primary focus gamma spectroscopy. It provides tools for mobile gamma spectroscopy, post measurement analysis and detector characterisation.

As of version 2.0 and forward the code is written in Rust with a shared core architecture. The desktop features a native desktop GUI (`egui`) and a headless CLI for remote operation. An experimental mobile Android application (`Tauri v2` + `Svelte 5`) is also being developed.

More resources and compiled binaries can be downloaded from the Lund University website: https://lu.box.com/v/LuRaCs-Distribution

- [LuRaCs - *Lund University radiation computing suite*](#luracs---lund-university-radiation-computing-suite)
  - [Features](#features)
    - [Spectrum View](#spectrum-view)
    - [Analysis Tools](#analysis-tools)
    - [Time Series Measurements](#time-series-measurements)
    - [Area Mapping](#area-mapping)
    - [Timed Measurements](#timed-measurements)
    - [Mobile App](#mobile-app)
    - [CLI](#cli)
    - [Implemented Detectors](#implemented-detectors)
  - [Workspace Layout](#workspace-layout)
  - [Installation](#installation)
    - [Desktop & CLI](#desktop--cli)
    - [Mobile (Android)](#mobile-android)
  - [Documentation](#documentation)
  - [Licence](#licence)
  - [Acknowledgements \& Affiliation](#acknowledgements--affiliation)
    - [Citation](#citation)
    - [Third-Party Libraries \& Data Attributions](#third-party-libraries--data-attributions)

## Features
- Simultaneous measurements with multiple instruments
- Data import/export in common formats (`.n42`, `.spe`, `.xml`, `.csv`, `.xlsx`, `.geojson`, SQLite spectrograms)
- ROI selection with Gaussian peak fitting and automatic updates during measurement
- Peak search, energy calibration, and determination of detector characteristics
- Spectrum deconvolution using ML-EM
- Bundled nuclide library with decay chains and reference emission lines
- Command line interface for remote control and automation
- Time-series and spectrogram-based measurements
- Area mapping using a USB-connected GPS device or phone GPS, with offline `.pmtiles` and online basemaps
- Native Android mobile frontend with USB-OTG, BLE, and background foreground-service acquisition

### Spectrum View
The spectrum view shows a count histogram retrieved from an instrument or loaded from a file. *Regions Of Interest* (ROI) can be defined in which a Gaussian peak can be fitted and the result from the fit used in analysis tools. Multiple spectra can be inspected in tabbed or combined overlay views, with background subtraction and linear/logarithmic scaling.

### Analysis Tools
LuRaCs provides a comprehensive set of tools for analysing measured spectra. Spectra can be calibrated using known emission lines, and key instrument characteristics such as energy resolution and intrinsic efficiency can be determined, visualized, and stored for future use. Peak search, Compton/escape peak feature calculators, and ML-EM spectrum deconvolution using detector-dependent response matrices are included.

If your primary goal is the analysis of previously acquired spectra, we recommend using [InterSpec](https://sandialabs.github.io/InterSpec/), which offers broader compatibility with a wide range of spectrum file formats and analysis workflows.

### Time Series Measurements
When an instrument is connected, measurements can be recorded as a time series in the form of a *spectrogram*. A spectrogram stores the average count rate and dose rate for each acquisition interval, together with the corresponding accumulated spectrum. This enables both temporal trend analysis, row-slice 1D projections, and detailed examination of the spectral data collected throughout the measurement period.

### Area Mapping
By connecting an external GPS device via USB (or using the built-in phone GPS on Android), area mapping can be performed by extending standard spectrogram measurements with positional data. Maps can be retrieved from online tile sources or loaded from local `.pmtiles` archives for offline field use. Mapped tracks can be exported to GeoJSON, CSV, or `.rctrk` for use in common GIS applications like QGIS.

### Timed Measurements
Spectra and rates can be measured with a timer for standardized protocols with a simple and intuitive interface. Measurements can be exported as N42 reports containing both human-readable text and machine-readable data for importing into other spectrum analysis tools.

### Mobile App
LuRaCs includes a dedicated Android mobile frontend (`frontends/luracs-mobile`) built with Tauri v2, Svelte 5, and a native Kotlin plugin. It supports USB-OTG and BLE detectors, Android 14+ foreground-service acquisition, phone GPS, Storage Access Framework import/export, and offline PMTiles mapping. See [frontends/luracs-mobile/README.md](frontends/luracs-mobile/README.md) for mobile prerequisites and build instructions.

### CLI
While the graphical user interface provides the primary means of interaction, LuRaCs also supports control via a Command Line Interface. This enables efficient remote operation, for example over an SSH connection to remotely deployed instruments such as a *Raspberry Pi*.

The CLI is started by running with the `--headless` flag.

### Implemented Detectors
The following detectors are currently supported through unofficial integrations. These implementations are not affiliated with, endorsed by, or supported by the respective detector manufacturers.

The software authors and integration contributors accept no responsibility for equipment damage, data loss, erroneous measurements, or other issues arising from the use of these integrations. Users are responsible for verifying their correct operation and validating any results obtained.

- [RadiaCode-1xx series & Zero](https://www.radiacode.com/100-series) (USB, BLE)
- [Raysid](https://raysid.com/) (BLE)
- Ortec digiBase / digiBase-RH / digiBase-E (USB, NETWORK)
- Ortec digiDart / digiDart-LF (USB, RS-232)
- Ortec Detective X / Detective family (NETWORK, USB)
- FLIR identiFINDER R400 (NETWORK)

## Workspace Layout
- `crates/luracs-domain` — Domain types (spectra, ROIs, nuclides, instruments, settings)
- `crates/luracs-numerics` — Peak search, Gaussian/polynomial fitting, calibration, and ML-EM deconvolution
- `crates/luracs-io` — File parsers/writers (`.n42`, `.spe`, `.tka`, `.xml`, `.csv`, `.xlsx`, SQLite spectrograms, ZIP libraries, powered by `craft-atomic`, `craft-naming`, `craft-zip`, `craft-csv`, `craft-xml`)
- `crates/luracs-clients` — Detector drivers, BLE/USB/TCP links, GPS, and mock devices
- `crates/luracs-core` — Shared `AppCore` runtime, event dispatcher, managers, command registry, keymap (`craft-keymap`), settings (`craft-settings`), theme (`craft-theme` / `craft-theme-store`), and file indexer
- `frontends/luracs-egui` — Native desktop GUI (`egui` / `eframe` docking workbench built on `craft-ui-*`, `craft-behavior`, `craft-dialogs`, `craft-menu`, `craft-color-ui`, `craft-theme-editor`, `craft-window`, `craft-quit`)
- `frontends/luracs-headless` — Headless CLI / REPL frontend
- `frontends/luracs-mobile` — Android / mobile frontend (`Tauri v2` + `Svelte 5` + Kotlin plugin)

## Installation

### Desktop & CLI
Requires a recent [Rust toolchain](https://rustup.rs/) (edition 2024). On Linux, `pkg-config` and `libudev` development headers are required for USB/serial detector support.

Clone the repository and build from source:

```shell
git clone --recursive https://github.com/EBELU/LuRaCs.git
cd LuRaCs/

# Run the desktop GUI
cargo run --release

# Run the headless CLI
cargo run --release -- --headless

# Run the test suite (including doctests)
cargo test --workspace

# Build API documentation
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

### Mobile (Android)
See [frontends/luracs-mobile/README.md](frontends/luracs-mobile/README.md) for Android SDK/NDK, JDK, and Node.js prerequisites and build commands (`./build-android.sh`, `./build-android.sh install`).

## Documentation
LuRaCs user documentation can be found [here](resources/docs/documentation/Welcome.md) or under the *Help* / *Documentation* view in the open program.

The full reference manual can be found [here](https://github.com/EBELU/LuRaCs-UserManual), and the system architecture maps live in [docs/architecture.md](docs/architecture.md).

## Licence
The LuRaCs source code is licensed under the GPL-3.0 license (see [LICENSE](LICENSE)).

The LuRaCs documentation and images are licensed under the CC BY-SA 4.0 license.

## Acknowledgements & Affiliation
![logo](docs/imgs/Lu_logo.png)
LuRaCs is developed and maintained by the Department of Medical Radiation Physics at Lund University, Sweden.

### Citation
If you use the software or resources from LuRaCs-Xe in your research or other shared work, please cite the published report:
```text
Bernfreed Ewald E, Axner M, Bernhardsson C.
Lund University radiation computing suite (LuRaCs): a gamma spectroscopy software.
Lund University, 2026. 1 s. (MA RADFYS; 01).
```

We thank the people who have worked on and contributed to this project.
  - Erik Ewald, M.Sc. - Software Lead
  - Christian Bernhardsson, Ph.D. - Project Supervisor
  - Malte Axner - Developer
  - Sigurður Emil Pálsson, Ph.D. - Software Tester

### Third-Party Libraries & Data Attributions
- **Open-Source Libraries**: Built with Rust (`egui`/`eframe`, `walkers`, `tokio`, `nalgebra`, `ndarray`, `rslmfit`, `iridium`, `btleplug`, `nusb`, `rusqlite`) and, on mobile, `Tauri v2`, `Svelte 5`, `Tailwind CSS`, `uPlot`, `MapLibre GL JS`, `PMTiles`, `Lucide`, and `marked`. See [Acknowledgements.md](resources/docs/documentation/Acknowledgements.md) for the full dependency and license list.
- **Nuclear Decay Data**: Primarily sourced from the *Laboratoire National Henri Becquerel* ([LNHB Nuclear Data Table](http://www.lnhb.fr/home/nuclear-data/nuclear-data-table/)). See [bibliography.md](resources/docs/bibliography.md) for full references.
- **Map Data**: Online basemap presets include map data from [© OpenStreetMap contributors](https://www.openstreetmap.org/copyright) (ODbL), [OpenTopoMap](https://opentopomap.org/) (CC-BY-SA), Esri, and CARTO.
- **Hardware Trademarks & Firmware Notice**: ORTEC, AMETEK, digiDART, digiDART-LF, digiBASE, digiBASE-RH, digiBASE-E, Detective-X, MicroDetective, Detective-200, and IDM-200 are trademarks or registered trademarks of AMETEK, Inc. The vendored drivers in [vendor/ortec/](vendor/ortec/README.md) are independent, unofficial open-source interoperability crates (dual-licensed `MIT OR Apache-2.0`; see [vendor/ortec/NOTICE](vendor/ortec/NOTICE)) and are not affiliated with, endorsed by, or supported by AMETEK, Inc. or ORTEC. No ORTEC software, drivers, libraries, or FPGA bitstreams (`digiBase.rbf`, `digiBaseRH.rbf`) are included or distributed; cold-plugged USB `digiBASE` / `digiBASE-RH` units require users to supply their own legitimately obtained `.rbf` files at runtime (via *Settings -> Scanning -> ORTEC .rbf folder* or `LURACS_ORTEC_RBF_DIR`) or attach non-destructively to an already-configured unit.
