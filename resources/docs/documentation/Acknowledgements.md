# Acknowledgements

This application is written in Rust and uses the following direct open-source crates:

| Crate | Purpose | License |
|---|---|---|
| eframe / egui | Immediate-mode GUI framework | MIT OR Apache-2.0 |
| egui_commonmark | Markdown viewer for egui | MIT OR Apache-2.0 |
| walkers | Slippy map widget (MVT / PMTiles) | MIT |
| tokio | Asynchronous runtime | MIT |
| ndarray / ndarray-npy | N-dimensional arrays & `.npy`/`.npz` I/O | MIT OR Apache-2.0 |
| nalgebra | Linear algebra | Apache-2.0 |
| rslmfit | Nonlinear least-squares, Poisson Cash & ODR fitting | GPL-3.0-only |
| ricemath-uncertain | Correlated first-order GUM uncertainty propagation | MIT OR Apache-2.0 |
| iridium (`nuclide`) | Nuclide identifiers, decay chains & emission database | MIT |
| btleplug | Cross-platform Bluetooth Low Energy | MIT OR Apache-2.0 OR BSD-3-Clause |
| nusb | USB device enumeration and I/O | MIT OR Apache-2.0 |
| serialport | Serial port communication (GPS) | MPL-2.0 |
| nucleo-matcher | Fuzzy matching for command/nuclide search | MPL-2.0 |
| reqwest / rustls | HTTP & TLS client | MIT OR Apache-2.0 / Apache-2.0 OR ISC OR MIT |
| rusqlite | Embedded SQLite database | MIT |
| rust_xlsxwriter | Excel `.xlsx` export | MIT OR Apache-2.0 |
| serde / serde_json / toml | Serialization & configuration formats | MIT OR Apache-2.0 |
| jiff / walkdir | Date/time handling & directory traversal | Unlicense OR MIT |
| rayon | Data parallelism | MIT OR Apache-2.0 |
| zip / flate2 | Archive & compression | MIT / MIT OR Apache-2.0 |
| clap / rustyline / textplots | Headless CLI & REPL interface | MIT OR Apache-2.0 / MIT |
| tracing / tracing-subscriber | Structured logging & diagnostics | MIT |
| directories / thiserror / uuid / base64 / shlex | Platform paths, errors, UUIDs & encoding | MIT OR Apache-2.0 |
| craft-* (`craft-libs`) | Workbench shell, dialogs, theming, settings, keymap & XML/CSV/ZIP I/O | MIT OR Apache-2.0 |

It also uses the companion crates `rsplot` (GPU-accelerated `wgpu` plotting, MIT OR Apache-2.0) and `egui_histogram_lut` (MIT OR Apache-2.0). Transitive dependencies include crates under permissive licenses (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0, CC0-1.0, BSL-1.0, CDLA-Permissive-2.0), bundled `egui` default fonts (`OFL-1.1`, `Ubuntu-font-1.0`), and weak-copyleft `MPL-2.0` utilities.

### Mobile Frontend (`luracs-mobile`)

| Library | Purpose | License |
|---|---|---|
| Tauri v2 (`tauri`, `@tauri-apps/api`) | Cross-platform native/Android app runtime | MIT OR Apache-2.0 |
| Svelte 5 | Reactive UI framework | MIT |
| Tailwind CSS | Utility-first styling | MIT |
| uPlot | High-performance 1D spectrum & time-series plotting | MIT |
| MapLibre GL JS | Interactive vector & raster mapping | BSD-3-Clause |
| PMTiles | Offline single-file tile archive protocol | BSD-3-Clause |
| Lucide (`@lucide/svelte`) | Mobile UI icon set | ISC |
| marked | Markdown documentation rendering | MIT |
| AndroidX (`core-ktx`, `appcompat`) | Android native plugin & UI integration | Apache-2.0 |

We gratefully acknowledge the maintainers and contributors of these projects.

The following projects inspired or provided protocol/format references used in this project:

- [pmtiles](https://github.com/protomaps/PMTiles)
- [radiacode](https://github.com/cdump/radiacode/tree/master)
- [maplibre](https://github.com/maplibre/maplibre-gl-js)
- [InterSpec](https://sandialabs.github.io/InterSpec/) (optional benchmark test spectra via `scripts/download_benchmark_spectra.sh`)

## Nuclear Data, Map Data, Colour Schemes, and Icons

- **Nuclear Decay Data**: Sourced primarily from the *Laboratoire National Henri Becquerel* ([LNHB Nuclear Data Table](http://www.lnhb.fr/home/nuclear-data/nuclear-data-table/)) and the embedded `iridium` (`nuclide`) evaluation database (LNHB/DDEP, IAEA LiveChart / NNDC ENSDF, NUBASE2020 / AME2020). See [Bibliography](../bibliography.md) for full references.
- **Map Tiles**: Online basemap presets use [OpenStreetMap](https://www.openstreetmap.org/copyright) (ODbL), [OpenTopoMap](https://opentopomap.org/) (CC-BY-SA), Esri World Imagery, and CARTO; offline `.pmtiles` archives display their embedded TileJSON attribution.
- **Colour Schemes & Colormaps**: Uses the [Catppuccin](https://catppuccin.com/) colour scheme (MIT), Matplotlib perceptually uniform colormaps (`Viridis`, `Inferno`, `Plasma`, `Magma`, CC0), and Google's `Turbo` colormap (Apache-2.0).
- **Icons**: Desktop uses [Material Design Icons](https://pictogrammers.com/library/mdi/) (Apache-2.0); mobile uses [Lucide](https://lucide.dev/) (ISC).

## Project License

The LuRaCs source code is licensed under the GNU General Public License v3.0 (GPL-3.0). Documentation and images are licensed under CC BY-SA 4.0.
