# `luracs-domain` — Subsystem Architecture

Pure domain models shared by `luracs-io`, `luracs-clients`, `luracs-core`, and all frontends. Depends on `luracs-numerics` and `iridium`.

```mermaid
flowchart TD
    subgraph SPEC_SUB["Spectrum Subsystem (spectrum.rs · converters.rs)"]
        SPEC["Spectrum (counts · live/real time · calibration · metadata · Vec<Roi>)"]
        SPECD["SpectrumData (raw channels · energies)"]
        CONV["converters.rs (convert_background_to_spectrum)"]
    end

    subgraph ROI_SUB["ROI Subsystem (roi/)"]
        ROI["Roi (roi_types.rs · bounds · CountField · Fit · Emission)"]
        ROIEV["RoiEvent (roi_event.rs)"]
        ROIVS["RoiViewState · RoiEditDraft · RoiInteraction · Edge (roi_view_state.rs)"]
    end

    subgraph INST_SUB["Instrument & Report Subsystem"]
        GIN["GenericInstrument (instrument.rs · model curves & dims)"]
        UIN["UniqueInstrument (instrument.rs · serial · calibration · curves)"]
        RPT["GroundMeasurement · MeasurementReport (report_template.rs)"]
    end

    subgraph NUC_SUB["Nuclide Subsystem (nuclide.rs)"]
        NUC["CustomNuclide · Emission · EmissionSummary · NuclideView"]
    end

    subgraph PRIM["Primitives & Formatting"]
        QTY["quantity_helper.rs (kev · percent · cm · dimensionless · serde)"]
        COL["color.rs (Color · Stroke)"]
        DT["datetime.rs (jiff::ZonedDateTime helpers)"]
    end

    subgraph EXT["Upstream Dependencies"]
        NUM["luracs-numerics (Fit · interp · polyval · EfficiencySignature · ResolutionSignature · Quantity)"]
        IRID["iridium (Nuclide & Emission DB)"]
    end

    SPEC --> SPECD
    SPEC --> UIN
    SPEC --> ROI
    SPEC --> COL
    SPEC --> DT
    CONV --> SPEC

    ROI --> NUC
    ROI --> ROIVS
    ROI --> ROIEV

    UIN --> GIN
    UIN --> QTY
    GIN --> QTY
    RPT --> SPEC
    RPT --> DT

    SPEC --> NUM
    ROI --> NUM
    UIN --> NUM
    GIN --> NUM
    QTY --> NUM
    NUC --> IRID
```
