# End-to-End Flow: Spectrogram Recording, Waterfall & Offline Map Tracking

Traces live detector telemetry and GPS fixes into `SpectrogramManager` (SQLite + rolling deque), `SpectrogramScreen`, `MapScreen`, and Spectrogram ROI extraction.

```mermaid
sequenceDiagram
    participant DEV as Detector + GPS (RunManager)
    participant ED as EventDispatcher
    participant SGM as SpectrogramManager
    participant SG as Spectrogram (SQLite DB + Deque)
    participant IO as luracs-io (DbParser · DbWriter)
    participant UI as SpectrogramScreen & MapScreen

    Note over DEV,UI: 1. Start Recording or Load Historical DB
    UI->>ED: AppCommand::StartSpectrogram (device_key, interval, concat)
    ED->>SGM: Create Spectrogram (connection_key = device_key, display device_id = instr.name)
    SGM->>SG: Open SQLite DB + initialize tables (compressed spectra + telemetry + GPS)

    Note over DEV,UI: 2. Live Time-Series Ingestion
    loop Each interval tick
        DEV-->>ED: RunManagerEvent::RealTimeUpdated / SpectrumUpdated / GpsData
        ED->>SGM: Route by connection_key
        SGM->>SG: Append row (compress_spectrum -> SQLite, push to rolling deque, accumulate dose)
        SGM-->>UI: SpectrogramEvent::Updated
    end
    UI->>UI: Docked SpectrogramScreen (Survey/Analysis presets) renders resizable Split (Sidebar | nested Bar/Waterfall) + TimeSel/LUT + Inspector properties
    UI->>UI: Docked MapScreen plots GPS track points colored by CPS/DR over walkers + PMTiles (synced with Inspector)

    Note over DEV,UI: 3. Spectrogram ROI Extraction & Export
    UI->>ED: Select time/energy ROI in Spectrogram -> Extract Spectrum or Export
    ED->>SGM: Sum spectrum slices in selected time window -> SpectrumManager
    UI->>ED: Export Spectrogram DB to XLSX / N42 Report
    ED->>IO: DbParser (decompress_spectrum) -> DbWriter::export_full_xlsx / N42ReportWriter
```
