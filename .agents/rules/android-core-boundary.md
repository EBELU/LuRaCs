## Core Crate Android Compatibility (`crates/luracs-*`)

- Keep `crates/luracs-*` free of desktop-only GUI or OS crates (`egui`, `wgpu`, `rsplot`, `rfd`, `arboard`).
- Gate desktop-only hardware crates (`serialport`, `btleplug`, `nusb::list_devices`) behind `#[cfg(not(target_os = "android"))]`.
- Keep `rusqlite` `bundled` enabled under `[target.'cfg(target_os = "android")'.dependencies]` for crates that use SQLite.
- Frontends live under `frontends/` (`luracs-egui`, `luracs-headless`, `luracs-mobile`), separate from core libraries in `crates/`.
