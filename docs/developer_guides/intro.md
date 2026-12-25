# LuRaCs Developer Guide
These documents intend to give an overview of the structure of the LuRaCs code. It is advised to first read the manual to become familiar with the terminology and look of the program.

## Backend-Frontend
The LuRaCs code is structured into a backend, located in `crates/`, which serve a frontend, located in `frontends/`. This allows the same logic be used for both the desktop GUI built with *EGUI* and the mobile GUI build with *Tauri v2* and *Svelte 5* while keeping the GUIs separate.

### Workspace Layout
- `crates/luracs-domain` — Domain types and data container structs (spectra, ROIs, nuclides, instruments, settings)
- `crates/luracs-numerics` — Peak search, Gaussian/polynomial fitting, calibration, and ML-EM deconvolution
- `crates/luracs-io` — File parsers/writers (`.n42`, `.spe`, `.tka`, `.xml`, `.csv`, `.xlsx`, SQLite spectrograms, ZIP libraries, powered by `craft-atomic`, `craft-naming`, `craft-zip`, `craft-csv`, `craft-xml`)
- `crates/luracs-clients` — Detector drivers, BLE/USB/TCP links, GPS, and mock devices
- `crates/luracs-core` — Shared `AppCore` runtime, event dispatcher, managers, command registry, keymap (`craft-keymap`), settings (`craft-settings`), theme (`craft-theme` / `craft-theme-store`), and file indexer
- `frontends/luracs-egui` — Native desktop GUI (`egui` / `eframe` docking workbench built on `craft-ui-*`, `craft-behavior`, `craft-dialogs`, `craft-menu`, `craft-color-ui`, `craft-theme-editor`, `craft-window`, `craft-quit`)
- `frontends/luracs-headless` — Headless CLI / REPL frontend
- `frontends/luracs-mobile` — Android / mobile frontend (`Tauri v2` + `Svelte 5` + Kotlin plugin)

## Event driven architecture
The backend utilises an event driven architecture to facilitate communication between the Managers. The events are split into *commands* and *events*. Commands are events created by a frontend that request an action from the backend, ex. import a spectrum from a file. The backend then creates an Event that enables other parts of the backend to perform actions as a response, ex. fit the current ROIs to the new spectrum.

The events are at the start of each render frame collected by the *dispatcher* from each Manager's and Widget's event queues and appended to the vectors *command_inbox* or *event_inbox* respectively. The dispatcher then processes each event and distributes calls to appropriate functions and methods. At the start of processing the event queues are copied to a buffer and the inboxes cleared. This avoids event cascades as the the handling of one event may result in a new event being created, this new event is placed in the empty inbox and handled in the next render frame.

## GUI Widget structure
The widgets are written to be self contained and communication is done through events. A widget should have a `New` methods for instantiation and setting default values. It should provide a `render` methods called by the GUI to show the widget. Events are collected from the widget with the `drain` method. A widget does not require a full event queue, vents can be stored in a single variable, this is abstracted away behind the `drain` method.

## Conventions
- Polynomials are stored in descending order, i.e. [a_n, ..., a_1, a_0]
- Durations, both measurements and half lives, are stored in seconds (s)

## Compiler directives