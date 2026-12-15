# `luracs-io` — Subsystem Architecture

All file parsing, serialization, SQLite spectrogram reading/converting, tabular export, internal library persistence, and crash-safe `atomic_write` (`atomic.rs`).

```mermaid
flowchart LR
    subgraph PARSERS["Parsers (file_io/)"]
        BASE["base_parser.rs (SpectrumParser trait · ParsedInstrument)"]
        XML["xml_parser/mod.rs (XmlParser · ParsedData · XmlHeader · PeakExtras)"]
        N42P["xml_parser/n42.rs (ANSI N42 / LRC)"]
        VEND["xml_parser/vendor.rs (DHS & Vendor XML)"]
        XMLH["xml_parser/helpers.rs"]
        SPE["spe_parser.rs (ORTEC SPE)"]
        TKA["tka_parser.rs (Canberra TKA)"]
        DBP["db_parser.rs (SQLite DbParser · DbHeader · DbSummary · DbDataColumns)"]
        NUCL["nuclide_loader.rs (load_nuclide_data · JSON/file)"]
    end

    subgraph DOMAIN["luracs-domain & luracs-numerics"]
        DOM["Spectrum · Roi · UniqueInstrument · GenericInstrument · MeasurementReport"]
        NUM["Fit · compress_spectrum · decompress_spectrum · base64"]
    end

    subgraph WRITERS["Writers & Exporters (file_io/ · save_to_internal.rs · atomic.rs)"]
        N42W["n42_writer.rs (N42Writer · write_n42_file · write_generic_instrument_xml)"]
        N42R["n42_report_writer.rs (N42ReportWriter)"]
        DBC["db_converter.rs (DbWriter::export_full_xlsx · build_spectrum_from_db)"]
        EXP["export.rs (csv::spectrum/rois · xlsx::spectrum/rois)"]
        ZIP["library_zip.rs (zip_library · unzip_library)"]
        SAVE["save_to_internal.rs (save_spectrum / instrument / rois to library)"]
        ATOM["atomic.rs (crash-safe atomic_write)"]
    end

    XML --> N42P
    XML --> VEND
    N42P --> XMLH
    VEND --> XMLH
    SPE --> BASE
    TKA --> BASE
    XML --> BASE

    BASE --> DOM
    XML --> NUM
    DBP --> NUM
    DBP --> DBC
    NUCL --> DOM

    DOM --> N42W
    DOM --> EXP
    DOM --> SAVE
    N42R --> N42W
    SAVE --> N42W
    N42W --> NUM
    DBC --> DOM
    DBC --> EXP
    ZIP --> SAVE
```
