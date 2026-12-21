//! USB binary wire protocol codec for ORTEC `Detective-X` and legacy `Detective`-family
//! spectrometers.
//!
//! Wire framing, endianness conventions, packed telemetry struct layouts, and unit-scaling
//! equations:
//! - **FS command framing header:** `[cmd_le16, rx_len_le16]` is **little-endian**.
//! - **FS arguments, scalar replies, and telemetry structs (`CoolerStatus`, `Vmon3Status`,
//!   `HprdsStatus`):** **big-endian**.
//! - **HS `QueryDataFast16`/`QueryDataFast32` requests and returned channel/list/sample words:**
//!   **little-endian**.
//! - **`Detective-X` (`PID 0x003F`) vs legacy `Detective`-family (all other 6 PIDs):** handled via
//!   [`DetectiveUsbVariant::uses_detective_x_framing`] and
//!   [`DetectiveUsbVariant::uses_high_speed_get_data`].

/// Binary USB `nCmd` opcodes for `Detective-X` and legacy `Detective`-family spectrometers.
pub mod opcodes {
    // --- Mode, Acquisition, Memory & Data Control ---
    /// Backdoor / diagnostic no-op (`0x0001`).
    pub const BACKDOOR: u16 = 0x0001;
    /// Clear spectrum counts and live/real counters (`0x0002`).
    pub const CLEAR: u16 = 0x0002;
    /// Clear spectrum, ROIs, counters, and presets (`0x0003`).
    pub const CLEAR_ALL: u16 = 0x0003;
    /// Clear live/real acquisition timers (`0x0004`).
    pub const CLEAR_COUNTER: u16 = 0x0004;
    /// Clear spectrum channel counts (`0x0005`).
    pub const CLEAR_DATA: u16 = 0x0005;
    /// Clear all acquisition presets (`0x0006`).
    pub const CLEAR_PRESETS: u16 = 0x0006;
    /// Clear hardware ROI flags over `(start, chans)` (`0x0007`).
    pub const CLEAR_ROI: u16 = 0x0007;
    /// Fill spectrum channel range with constant value (`0x002B`).
    pub const SET_DATA_FILL: u16 = 0x002B;
    /// Switch operating mode to PHA (`0x0042`).
    pub const SET_MODE_PHA: u16 = 0x0042;
    /// Switch operating mode to test mode (`0x0043`).
    pub const SET_MODE_TEST: u16 = 0x0043;
    /// Switch operating mode to Sample/InSight (`0x0044`).
    pub const SET_MODE_SAMPLE: u16 = 0x0044;
    /// Set hardware ROI flags over `(start, chans)` (`0x0048`).
    pub const SET_ROI: u16 = 0x0048;
    /// Query whether acquisition is active (`0x005D`).
    pub const SHOW_ACTIVE: u16 = 0x005D;
    /// Query gross integral over `(start, chans)` (`0x0079`).
    pub const SHOW_INTEGRAL: u16 = 0x0079;
    /// Query current operating mode (`0=PHA, 1=Sample, 2=List`) (`0x0083`).
    pub const SHOW_MODE: u16 = 0x0083;
    /// Query next ROI `(start, width)` (`0x0085`).
    pub const SHOW_NEXT: u16 = 0x0085;
    /// Query peak count in `(start, chans)` (`0x0086`).
    pub const SHOW_PEAK: u16 = 0x0086;
    /// Query peak channel index in `(start, chans)` (`0x0087`).
    pub const SHOW_PEAK_CHANNEL: u16 = 0x0087;
    /// Query current ROI `(start, width)` (`0x008C`).
    pub const SHOW_ROI: u16 = 0x008C;
    /// Query 4-word acquisition status `[live, true, active, hv_stat]` (`0x0093`).
    pub const SHOW_STATUS: u16 = 0x0093;
    /// Start acquisition (`0x00A5`).
    pub const START: u16 = 0x00A5;
    /// Stop acquisition (`0x00A9`).
    pub const STOP: u16 = 0x00A9;
    /// Full-Speed `QueryData` readout used by original `Detective` (`PID 0x0010`) (`0x00BB`).
    pub const QUERY_DATA: u16 = 0x00BB;
    /// Raw flash spectrum page readout via Full-Speed `QueryData` (`0x0126`).
    pub const SHOW_SPECTRUM_RAW: u16 = 0x0126;
    /// Query net integral (`f32`) over `(start, chans)` (`0x0144`).
    pub const SHOW_INTEGRAL_NET: u16 = 0x0144;
    /// Fixed 260-byte packet spectrum writeback (`<= 62` ch/chunk) (`0x014E`).
    pub const SET_DATA: u16 = 0x014E;
    /// Query whether MCA mode (`bInMCAMode`) is active (`0x018D`).
    pub const SHOW_MODE_MCA: u16 = 0x018D;
    /// Switch operating mode to List Mode (`0x01A8`).
    pub const SET_MODE_LIST: u16 = 0x01A8;
    /// Set List Mode preset (`0x01A9`).
    pub const SET_PRESETS_LIST: u16 = 0x01A9;
    /// Query List Mode preset (`0x01AA`).
    pub const SHOW_PRESETS_LIST: u16 = 0x01AA;
    /// Clear List Mode FIFO buffer (`0x01AB`).
    pub const CLEAR_LIST: u16 = 0x01AB;
    /// Enable List Mode counter (`0x01AC`).
    pub const ENABLE_COUNTER_LIST: u16 = 0x01AC;
    /// Disable List Mode counter (`0x01AD`).
    pub const DISABLE_COUNTER_LIST: u16 = 0x01AD;
    /// Query List Mode counter enable status (`0x01AE`).
    pub const SHOW_COUNTER_LIST: u16 = 0x01AE;
    /// Set deadtime extension (`0x01B0`).
    pub const SET_DEADTIME_EXTENSION: u16 = 0x01B0;
    /// Query deadtime extension (`0x01B1`).
    pub const SHOW_DEADTIME_EXTENSION: u16 = 0x01B1;

    // --- High Voltage ---
    /// Disable HV bias supply (`0x000C`).
    pub const DISABLE_HV: u16 = 0x000C;
    /// Enable HV bias supply (`0x0015`).
    pub const ENABLE_HV: u16 = 0x0015;
    /// Set HV target voltage in volts (`0x003B`).
    pub const SET_HV: u16 = 0x003B;
    /// Set HV shutdown mode (`0x004C`).
    pub const SET_SHUTDOWN: u16 = 0x004C;
    /// Select ORTEC HV shutdown polarity (`0x004D`).
    pub const SET_SHUTDOWN_ORTEC: u16 = 0x004D;
    /// Select TTL HV shutdown polarity (`0x004E`).
    pub const SET_SHUTDOWN_TTL: u16 = 0x004E;
    /// Query `(hv_volts, status_bits)` (`0x0076`).
    pub const SHOW_HV: u16 = 0x0076;
    /// Query actual `(hv_volts, status_bits)` (`0x0077`).
    pub const SHOW_HV_ACTUAL: u16 = 0x0077;
    /// Query target `(hv_volts, status_bits)` (`0x0078`).
    pub const SHOW_HV_TARGET: u16 = 0x0078;
    /// Query active HV shutdown state (`0x0091`).
    pub const SHOW_SHUTDOWN_ACTUAL: u16 = 0x0091;
    /// Query HV polarity (`0=NEG, non-zero=POS`) (`0x00D1`).
    pub const SHOW_HV_POLARITY: u16 = 0x00D1;
    /// Query HV health bitmask (`0x00D2`).
    pub const SHOW_HV_HEALTH: u16 = 0x00D2;
    /// Clear latched HV health flags (`0x00D3`).
    pub const CLEAR_HV_HEALTH: u16 = 0x00D3;
    /// Select Smart HV shutdown mode (`0x00D6`).
    pub const SET_SHUTDOWN_SMART: u16 = 0x00D6;
    /// Query recommended HV string (`0x00D7`).
    pub const SHOW_HV_RECOMMEND: u16 = 0x00D7;
    /// Set recommended HV string (`0x00F3`).
    pub const SET_HV_RECOMMEND: u16 = 0x00F3;
    /// Set HV polarity (`0x00F4`).
    pub const SET_HV_POLARITY: u16 = 0x00F4;
    /// Set HV thermal shutdown temperature (`f32`) (`0x00F9`).
    pub const SET_SHUTDOWN_TEMPERATURE: u16 = 0x00F9;
    /// Query HV thermal shutdown temperature (`f32`) (`0x00FA`).
    pub const SHOW_SHUTDOWN_TEMPERATURE: u16 = 0x00FA;
    /// Enable HV dim mode (`0x0113`).
    pub const ENABLE_HV_DIM: u16 = 0x0113;
    /// Disable HV dim mode (`0x0114`).
    pub const DISABLE_HV_DIM: u16 = 0x0114;
    /// Query HV dim mode (`0x0115`).
    pub const SHOW_HV_DIM: u16 = 0x0115;
    /// Configure HV polarity (`0x012D`).
    pub const CONFIGURE_HV_POLARITY: u16 = 0x012D;
    /// Set HV calibration pair (`0x0155`).
    pub const SET_HV_CALIBRATION: u16 = 0x0155;
    /// Query HV calibration word by index (`0x0156`).
    pub const SHOW_HV_CALIBRATION: u16 = 0x0156;

    // --- Amplifier, Shaping, PZ, BLR, LFR, Gate & Discriminators ---
    /// Disable automatic baseline restorer (`0x000A`).
    pub const DISABLE_BLRESTORE_AUTOMATIC: u16 = 0x000A;
    /// Clear flat-top optimization-needed flag (`0x000D`).
    pub const DISABLE_OPTIMIZE_NEEDED: u16 = 0x000D;
    /// Disable automatic pole-zero (`0x000E`).
    pub const DISABLE_PZADJUST_AUTOMATIC: u16 = 0x000E;
    /// Clear PZ-needed flag (`0x000F`).
    pub const DISABLE_PZADJUST_NEEDED: u16 = 0x000F;
    /// Enable automatic baseline restorer (`0x0013`).
    pub const ENABLE_BLRESTORE_AUTOMATIC: u16 = 0x0013;
    /// Set flat-top optimization-needed flag (`0x0016`).
    pub const ENABLE_OPTIMIZE_NEEDED: u16 = 0x0016;
    /// Enable automatic pole-zero (`0x0018`).
    pub const ENABLE_PZADJUST_AUTOMATIC: u16 = 0x0018;
    /// Set PZ-needed flag (`0x0019`).
    pub const ENABLE_PZADJUST_NEEDED: u16 = 0x0019;
    /// Set manual baseline-restorer raw code (`0x0027`).
    pub const SET_BLRESTORE: u16 = 0x0027;
    /// Set all-correction raw index (`0x0028`).
    pub const SET_CORRECTION_ALL: u16 = 0x0028;
    /// Set flat-top correction raw index (`0x0029`).
    pub const SET_CORRECTION_FLATTOP: u16 = 0x0029;
    /// Set charge-collection delay raw code (`0x0030`).
    pub const SET_DELAY_COLLECTION: u16 = 0x0030;
    /// Set coarse gain multiplier (`0x0034`).
    pub const SET_GAIN_COARSE: u16 = 0x0034;
    /// Set conversion gain (channel count) (`0x0035`).
    pub const SET_GAIN_CONVERSION: u16 = 0x0035;
    /// Set fine gain raw code (`0x0036`).
    pub const SET_GAIN_FINE: u16 = 0x0036;
    /// Select negative input gain polarity (`0x0037`).
    pub const SET_GAIN_NEGATIVE: u16 = 0x0037;
    /// Select positive input gain polarity (`0x0038`).
    pub const SET_GAIN_POSITIVE: u16 = 0x0038;
    /// Set lower-level discriminator channel (`0x0040`).
    pub const SET_LLDISCRIMINATOR: u16 = 0x0040;
    /// Set manual pole-zero DAC value (`0x0046`).
    pub const SET_PZADJUST: u16 = 0x0046;
    /// Set pole-zero delay flag (`0x0047`).
    pub const SET_PZADJUST_DELAY: u16 = 0x0047;
    /// Set shaping flat-top raw code (`0x004A`).
    pub const SET_SHAPING_FLATTOP: u16 = 0x004A;
    /// Set shaping rise-time raw code (`0x004B`).
    pub const SET_SHAPING_RISETIME: u16 = 0x004B;
    /// Set upper-level discriminator channel (`0x0058`).
    pub const SET_ULDISCRIMINATOR: u16 = 0x0058;
    /// Query automatic BLR enable state (`0x005F`).
    pub const SHOW_BLRESTORE_AUTOMATIC: u16 = 0x005F;
    /// Query BLR raw code (`0x0060`).
    pub const SHOW_BLRESTORE: u16 = 0x0060;
    /// Query flat-top correction raw code (`0x0064`).
    pub const SHOW_CORRECTION_FLATTOP: u16 = 0x0064;
    /// Query all-correction raw code (`0x0065`).
    pub const SHOW_CORRECTION_ALL: u16 = 0x0065;
    /// Query charge-collection delay raw code (`0x006B`).
    pub const SHOW_DELAY_COLLECTION: u16 = 0x006B;
    /// Query coarse gain multiplier (`0x006F`).
    pub const SHOW_GAIN_COARSE: u16 = 0x006F;
    /// Query conversion gain (channel count) (`0x0070`).
    pub const SHOW_GAIN_CONVERSION: u16 = 0x0070;
    /// Query fine gain raw code (`0x0071`).
    pub const SHOW_GAIN_FINE: u16 = 0x0071;
    /// Query input gain polarity (`0=NEG, non-zero=POS`) (`0x0072`).
    pub const SHOW_GAIN_POLARITY: u16 = 0x0072;
    /// Query lower-level discriminator channel (`0x0081`).
    pub const SHOW_LLDISCRIMINATOR: u16 = 0x0081;
    /// Query pole-zero `(auto_enabled, pz_value)` (`0x0089`).
    pub const SHOW_PZADJUST: u16 = 0x0089;
    /// Query pole-zero delay flag (`0x008B`).
    pub const SHOW_PZADJUST_DELAY: u16 = 0x008B;
    /// Query shaping flat-top raw code (`0x008E`).
    pub const SHOW_SHAPING_FLATTOP: u16 = 0x008E;
    /// Query shaping rise-time raw code (`0x008F`).
    pub const SHOW_SHAPING_RISETIME: u16 = 0x008F;
    /// Query upper-level discriminator channel (`0x009D`).
    pub const SHOW_ULDISCRIMINATOR: u16 = 0x009D;
    /// Start automatic flat-top adjustment (`0x00A6`).
    pub const START_FLATTOP_AUTOMATIC: u16 = 0x00A6;
    /// Start shaping optimization (`0x00A7`).
    pub const START_OPTIMIZE: u16 = 0x00A7;
    /// Start automatic pole-zero adjustment (`0x00A8`).
    pub const START_PZADJUST_AUTOMATIC: u16 = 0x00A8;
    /// Stop shaping optimization (`0x00AA`).
    pub const STOP_OPTIMIZE: u16 = 0x00AA;
    /// Stop automatic pole-zero adjustment (`0x00AB`).
    pub const STOP_PZADJUST_AUTOMATIC: u16 = 0x00AB;
    /// Enable gate routing (`0x00B7`).
    pub const ENABLE_GATE_ROUTE: u16 = 0x00B7;
    /// Disable gate routing (`0x00B8`).
    pub const DISABLE_GATE_ROUTE: u16 = 0x00B8;
    /// Query gate routing state (`0x00B9`).
    pub const SHOW_GATE_ROUTE: u16 = 0x00B9;
    /// Set gate mode to Off (`0x00EF`).
    pub const SET_GATE_OFF: u16 = 0x00EF;
    /// Set gate mode to Coincident (`0x00F0`).
    pub const SET_GATE_COINCIDENT: u16 = 0x00F0;
    /// Set gate mode to Anticoincident (`0x00F1`).
    pub const SET_GATE_ANTICOINCIDENT: u16 = 0x00F1;
    /// Query gate mode ASCII string (`0x00F2`).
    pub const SHOW_GATE: u16 = 0x00F2;
    /// Set gate mode to Inhibit / Mode 3 (`0x0116`).
    pub const SET_GATE_INHIBIT: u16 = 0x0116;
    /// Enable low-frequency rejecter (`0x012A`).
    pub const ENABLE_LFR: u16 = 0x012A;
    /// Disable low-frequency rejecter (`0x012B`).
    pub const DISABLE_LFR: u16 = 0x012B;
    /// Query low-frequency rejecter enable state (`0x012C`).
    pub const SHOW_LFR: u16 = 0x012C;
    /// Configure automatic pole-zero (`0x0130`).
    pub const CONFIGURE_PZADJUST_AUTOMATIC: u16 = 0x0130;
    /// Configure fine gain raw code (`0x014B`).
    pub const CONFIGURE_GAIN_FINE: u16 = 0x014B;
    /// Configure coarse gain multiplier (`0x014C`).
    pub const CONFIGURE_GAIN_COARSE: u16 = 0x014C;
    /// Set fast-channel gain (`0x01A4`).
    pub const SET_GAIN_FAST: u16 = 0x01A4;
    /// Query fast-channel gain (`0x01A5`).
    pub const SHOW_GAIN_FAST: u16 = 0x01A5;
    /// Logical CONNECTIONS-32 `SET_GATE` ID (`0x03AB`; routes to `0xEF`/`0xF0`/`0xF1`/`0x116`).
    pub const SET_GATE: u16 = 0x03AB;

    // --- Timers, Presets, Stabilizers & Peak Alignment ---
    /// Disable gain stabilizer (`0x000B`).
    pub const DISABLE_GAIN_STABILIZATION: u16 = 0x000B;
    /// Disable zero stabilizer (`0x0012`).
    pub const DISABLE_ZERO_STABILIZATION: u16 = 0x0012;
    /// Enable gain stabilizer (`0x0014`).
    pub const ENABLE_GAIN_STABILIZATION: u16 = 0x0014;
    /// Enable overflow preset (`0x0017`).
    pub const ENABLE_OVERFLOW_PRESET: u16 = 0x0017;
    /// Enable zero stabilizer (`0x001C`).
    pub const ENABLE_ZERO_STABILIZATION: u16 = 0x001C;
    /// Initialize/reset gain stabilizer (`0x001E`).
    pub const INIT_GAIN_STABILIZATION: u16 = 0x001E;
    /// Initialize/reset zero stabilizer (`0x001F`).
    pub const INIT_ZERO_STABILIZATION: u16 = 0x001F;
    /// Set gain stabilizer adjustment (`0x0032`).
    pub const SET_GAIN_ADJUSTMENT: u16 = 0x0032;
    /// Set gain stabilizer center channel (`0x0033`).
    pub const SET_GAIN_CHANNEL: u16 = 0x0033;
    /// Set gain stabilizer preset (`0x0039`).
    pub const SET_GAIN_PRESET: u16 = 0x0039;
    /// Set gain stabilizer window width (`0x003A`).
    pub const SET_GAIN_WIDTH: u16 = 0x003A;
    /// Set integral count preset (`0x003C`).
    pub const SET_INTEGRAL_PRESET: u16 = 0x003C;
    /// Set live-time counter in 20 ms ticks (`0x003E`).
    pub const SET_LIVE: u16 = 0x003E;
    /// Set live-time preset in 20 ms ticks (`0x003F`).
    pub const SET_LIVE_PRESET: u16 = 0x003F;
    /// Set peak count preset (`0x0045`).
    pub const SET_PEAK_PRESET: u16 = 0x0045;
    /// Set real-time (true-time) counter in 20 ms ticks (`0x0056`).
    pub const SET_TRUE: u16 = 0x0056;
    /// Set real-time (true-time) preset in 20 ms ticks (`0x0057`).
    pub const SET_TRUE_PRESET: u16 = 0x0057;
    /// Set zero stabilizer adjustment (`0x0059`).
    pub const SET_ZERO_ADJUSTMENT: u16 = 0x0059;
    /// Set zero stabilizer center channel (`0x005A`).
    pub const SET_ZERO_CHANNEL: u16 = 0x005A;
    /// Set zero stabilizer preset (`0x005B`).
    pub const SET_ZERO_PRESET: u16 = 0x005B;
    /// Set zero stabilizer window width (`0x005C`).
    pub const SET_ZERO_WIDTH: u16 = 0x005C;
    /// Query gain stabilizer adjustment (`0x006D`).
    pub const SHOW_GAIN_ADJUSTMENT: u16 = 0x006D;
    /// Query gain stabilizer center channel (`0x006E`).
    pub const SHOW_GAIN_CHANNEL: u16 = 0x006E;
    /// Query gain stabilizer preset (`0x0073`).
    pub const SHOW_GAIN_PRESET: u16 = 0x0073;
    /// Query gain stabilizer enable state (`0x0074`).
    pub const SHOW_GAIN_STABILIZATION: u16 = 0x0074;
    /// Query gain stabilizer window width (`0x0075`).
    pub const SHOW_GAIN_WIDTH: u16 = 0x0075;
    /// Query integral preset (`0x007A`).
    pub const SHOW_INTEGRAL_PRESET: u16 = 0x007A;
    /// Query integral remaining (`0x007B`).
    pub const SHOW_INTEGRAL_REMAINING: u16 = 0x007B;
    /// Query elapsed live time in 20 ms ticks (`0x007D`).
    pub const SHOW_LIVE: u16 = 0x007D;
    /// Query live-time preset in 20 ms ticks (`0x007F`).
    pub const SHOW_LIVE_PRESET: u16 = 0x007F;
    /// Query live time remaining in 20 ms ticks (`0x0080`).
    pub const SHOW_LIVE_REMAINING: u16 = 0x0080;
    /// Query peak preset (`0x0088`).
    pub const SHOW_PEAK_PRESET: u16 = 0x0088;
    /// Query elapsed real (true) time in 20 ms ticks (`0x009A`).
    pub const SHOW_TRUE: u16 = 0x009A;
    /// Query real-time preset in 20 ms ticks (`0x009B`).
    pub const SHOW_TRUE_PRESET: u16 = 0x009B;
    /// Query real time remaining in 20 ms ticks (`0x009C`).
    pub const SHOW_TRUE_REMAINING: u16 = 0x009C;
    /// Query zero stabilizer adjustment (`0x00A0`).
    pub const SHOW_ZERO_ADJUSTMENT: u16 = 0x00A0;
    /// Query zero stabilizer center channel (`0x00A1`).
    pub const SHOW_ZERO_CHANNEL: u16 = 0x00A1;
    /// Query zero stabilizer preset (`0x00A2`).
    pub const SHOW_ZERO_PRESET: u16 = 0x00A2;
    /// Query zero stabilizer enable state (`0x00A3`).
    pub const SHOW_ZERO_STABILIZATION: u16 = 0x00A3;
    /// Query zero stabilizer window width (`0x00A4`).
    pub const SHOW_ZERO_WIDTH: u16 = 0x00A4;
    /// Disable overflow preset (`0x00B4`).
    pub const DISABLE_OVERFLOW_PRESET: u16 = 0x00B4;
    /// Query overflow preset enable state (`0x00B5`).
    pub const SHOW_OVERFLOW_PRESET: u16 = 0x00B5;
    /// Set MDA preset (`f32, slot`) (`0x00E2`).
    pub const SET_MDA_PRESET: u16 = 0x00E2;
    /// Clear MDA preset (`slot`) (`0x00E3`).
    pub const CLEAR_MDA_PRESET: u16 = 0x00E3;
    /// Set MDA coefficients (`0x00E4`).
    pub const SET_MDA_COEF: u16 = 0x00E4;
    /// Query MDA preset (`slot`) (`0x00E5`).
    pub const SHOW_MDA_PRESET: u16 = 0x00E5;
    /// Query MDA coefficients (`0x00E6`).
    pub const SHOW_MDA_COEF: u16 = 0x00E6;
    /// Set MDA ROI (`0x00E7`).
    pub const SET_MDA_ROI: u16 = 0x00E7;
    /// Query MDA ROI (`0x00E8`).
    pub const SHOW_MDA_ROI: u16 = 0x00E8;
    /// Query live MDA value (`0x00E9`).
    pub const SHOW_MDA: u16 = 0x00E9;
    /// Set statistical uncertainty preset (`f32`) (`0x00EA`).
    pub const SET_UNCERTAINTY_PRESET: u16 = 0x00EA;
    /// Query statistical uncertainty preset (`f32`) (`0x00EB`).
    pub const SHOW_UNCERTAINTY_PRESET: u16 = 0x00EB;
    /// Set uncertainty ROI `(start, width)` (`0x00EC`).
    pub const SET_ROI_UNCERTAINTY: u16 = 0x00EC;
    /// Query uncertainty ROI `(start, width)` (`0x00ED`).
    pub const SHOW_ROI_UNCERTAINTY: u16 = 0x00ED;
    /// Query live uncertainty (`f32`) (`0x00EE`).
    pub const SHOW_UNCERTAINTY: u16 = 0x00EE;
    /// Set peak alignment mode (`0=Auto, non-zero=Manual`) (`0x0100`).
    pub const SET_PEAK_ALIGNMENT: u16 = 0x0100;
    /// Query peak alignment `(mode, value)` (`0x0101`).
    pub const SHOW_PEAK_ALIGNMENT: u16 = 0x0101;

    // --- Cooler, Telemetry (VMON/HPRDS), Neutron, Dose, Audio, Nuclide ID & Calibration ---
    /// Query count-rate meter channel `idx` (`idx=3` only on `DetectiveX`/`DetectiveXBoard`) (`0x0066`).
    pub const SHOW_CRM: u16 = 0x0066;
    /// Clear all nuclide library entries (`0x00D0`).
    pub const CLEAR_NUCLIDE_ALL: u16 = 0x00D0;
    /// Query HPGe detector temperature (`f32`) (`0x00FC`).
    pub const SHOW_DETECTOR_TEMPERATURE: u16 = 0x00FC;
    /// Set headphone volume (`0..=3`) (`0x0131`).
    pub const SET_HEADPHONE_VOLUME: u16 = 0x0131;
    /// Query headphone volume (`0..=3`) (`0x0132`).
    pub const SHOW_HEADPHONE_VOLUME: u16 = 0x0132;
    /// List headphone volume range (`0x0133`).
    pub const LIST_HEADPHONE_VOLUME: u16 = 0x0133;
    /// Set speaker volume (`0..=3`) (`0x0134`).
    pub const SET_SPEAKER_VOLUME: u16 = 0x0134;
    /// Query speaker volume (`0..=3`) (`0x0135`).
    pub const SHOW_SPEAKER_VOLUME: u16 = 0x0135;
    /// List speaker volume range (`0x0136`).
    pub const LIST_SPEAKER_VOLUME: u16 = 0x0136;
    /// Enable audio clicker (`0x0137`).
    pub const ENABLE_CLICKER: u16 = 0x0137;
    /// Disable audio clicker (`0x0138`).
    pub const DISABLE_CLICKER: u16 = 0x0138;
    /// Query audio clicker enable state (`0x0139`).
    pub const SHOW_CLICKER: u16 = 0x0139;
    /// Set clicker sensitivity (`0..=3`) (`0x013A`).
    pub const SET_CLICKER_SENSITIVITY: u16 = 0x013A;
    /// Query clicker sensitivity (`0..=3`) (`0x013B`).
    pub const SHOW_CLICKER_SENSITIVITY: u16 = 0x013B;
    /// List clicker sensitivity range (`0x013C`).
    pub const LIST_CLICKER_SENSITIVITY: u16 = 0x013C;
    /// Query nuclide identifier version string (`0x0145`).
    pub const SHOW_VERSION_IDENTIFIER: u16 = 0x0145;
    /// Query nuclide line identifier 3 floats (`0x0146`).
    pub const SHOW_LINE_IDENTIFIER: u16 = 0x0146;
    /// Query nuclide boolean identifier flag (`0x0147`).
    pub const SHOW_BOOLEAN_IDENTIFIER: u16 = 0x0147;
    /// Query nuclide integral identifier 3 floats (`0x0148`).
    pub const SHOW_INTEGRAL_IDENTIFIER: u16 = 0x0148;
    /// Query nuclide ratio identifier 3 floats (`0x0149`).
    pub const SHOW_RATIO_IDENTIFIER: u16 = 0x0149;
    /// Query instantaneous dose rate (`f32`) (`0x014A`).
    pub const SHOW_DOSE: u16 = 0x014A;
    /// Restore factory calibration (`0x014D`).
    pub const SET_CALIBRATION_FACTORY: u16 = 0x014D;
    /// Set maximum dose threshold (`f32`) (`0x014F`).
    pub const SET_DOSE_MAXIMUM: u16 = 0x014F;
    /// Query maximum dose threshold (`f32`) (`0x0150`).
    pub const SHOW_DOSE_MAXIMUM: u16 = 0x0150;
    /// Query calibration mode (`0x0157`).
    pub const SHOW_MODE_CALIBRATION: u16 = 0x0157;
    /// Query ASCII VMON string (`0x0158`).
    pub const SHOW_VMON: u16 = 0x0158;
    /// Enable automatic calibration (`0x0159`).
    pub const ENABLE_CALIBRATION_AUTOMATIC: u16 = 0x0159;
    /// Disable automatic calibration (`0x015A`).
    pub const DISABLE_CALIBRATION_AUTOMATIC: u16 = 0x015A;
    /// Query automatic calibration enable state (`0x015B`).
    pub const SHOW_CALIBRATION_AUTOMATIC: u16 = 0x015B;
    /// Query calibration interval enum (`0..=3`) (`0x015C`).
    pub const SHOW_CALIBRATION_INTERVAL: u16 = 0x015C;
    /// Set calibration interval enum (`0..=3`) (`0x015D`).
    pub const SET_CALIBRATION_INTERVAL: u16 = 0x015D;
    /// List calibration interval range (`0x015E`).
    pub const LIST_CALIBRATION_INTERVAL: u16 = 0x015E;
    /// Set cryocooler setpoint (`0x015F`).
    pub const SET_SETPOINT_COOLER: u16 = 0x015F;
    /// Set cryocooler controller parameter (`0x0160`).
    pub const SET_PARAMETER_COOLER: u16 = 0x0160;
    /// Query cryocooler enable state (`0x0167`).
    pub const SHOW_COOLER: u16 = 0x0167;
    /// Enable cryocooler power (`0x0168`).
    pub const ENABLE_COOLER: u16 = 0x0168;
    /// Disable cryocooler power (`0x0169`).
    pub const DISABLE_COOLER: u16 = 0x0169;
    /// Query battery life (`0x016A`).
    pub const SHOW_BATTERY_LIFE: u16 = 0x016A;
    /// Trigger nuclide identification (`0x016B`).
    pub const DO_ID: u16 = 0x016B;
    /// Query nuclide report line by index (`0x016C`).
    pub const SHOW_REPORT: u16 = 0x016C;
    /// Query number of nuclide report lines (`0x016D`).
    pub const SHOW_REPORT_LINES: u16 = 0x016D;
    /// Restore calibration (`0x017B`).
    pub const RESTORE_CALIBRATION: u16 = 0x017B;
    /// Set calibration adjustment (`0x017E`).
    pub const SET_CALIBRATION_ADJUSTMENT: u16 = 0x017E;
    /// Query neutron count (`0x0180`).
    pub const SHOW_NEUTRON_COUNT: u16 = 0x0180;
    /// Query ASCII cooler status (`0x0189`).
    pub const SHOW_STATUS_COOLER: u16 = 0x0189;
    /// Set cooler status text (`0x018A`).
    pub const SET_STATUS_COOLER: u16 = 0x018A;
    /// Disable cooler status reporting (`0x018B`).
    pub const DISABLE_STATUS_COOLER: u16 = 0x018B;
    /// Enable cooler status reporting (`0x018C`).
    pub const ENABLE_STATUS_COOLER: u16 = 0x018C;
    /// Query ASCII HPRDS string (`0x0193`).
    pub const SHOW_HPRDS: u16 = 0x0193;
    /// Query cooler controller type (`0x0194`).
    pub const SHOW_CONTROLLER_COOLER: u16 = 0x0194;
    /// Set cooler controller type (`0x0195`).
    pub const SET_CONTROLLER_COOLER: u16 = 0x0195;
    /// List cooler controller types (`0x0196`).
    pub const LIST_CONTROLLER_COOLER: u16 = 0x0196;
    /// Query cooler controller parameter (`0x019A`).
    pub const SHOW_PARAMETER_COOLER: u16 = 0x019A;
    /// Restore energy calibration (`0x019C`).
    pub const RESTORE_CALIBRATION_ENERGY: u16 = 0x019C;
    /// Query identified isotope count (`0x01A1`).
    pub const SHOW_ISOTOPE_COUNT: u16 = 0x01A1;
    /// Query identified isotope name by index (`0x01A2`).
    pub const SHOW_ISOTOPE: u16 = 0x01A2;
    /// Set manual cooler drive voltage in millivolts (`0..=12500` mV) (`0x01A7`).
    pub const SET_VOLTAGE_COOLER: u16 = 0x01A7;
    /// Set auxiliary discriminator threshold (`0..=255`, `ch`) (`0x01B2`).
    pub const SET_AUX_THRESHOLD: u16 = 0x01B2;
    /// Query auxiliary discriminator threshold (`0x01B3`).
    pub const SHOW_AUX_THRESHOLD: u16 = 0x01B3;
    /// Query cooler controller firmware version string (`0x01BB`).
    pub const SHOW_VERSION_COOLER: u16 = 0x01BB;
    /// Query GPS coordinates string (`0x01BC`).
    pub const SHOW_GPS: u16 = 0x01BC;
    /// Query neutron HV bias (`f32`) (`0x01C1`).
    pub const SHOW_HV_NEUTRON: u16 = 0x01C1;
    /// Query neutron detector temperature (`f32`) (`0x01C2`).
    pub const SHOW_TEMPERATURE_NEUTRON: u16 = 0x01C2;
    /// Set nuclide identifier mode (`0x01C9`).
    pub const SET_MODE_IDENTIFIER: u16 = 0x01C9;
    /// Query nuclide identifier mode (`0x01CA`).
    pub const SHOW_MODE_IDENTIFIER: u16 = 0x01CA;
    /// Query packed binary VMON telemetry (`arg 9 = CoolerStatus 196 B`, `arg 3 = VMON3 94 B`) (`0x01CB`).
    pub const SHOW_VMON_BINARY: u16 = 0x01CB;
    /// Query packed binary HPRDS telemetry (`47 B`) (`0x01CC`).
    pub const SHOW_HPRDS_BINARY: u16 = 0x01CC;
    /// Write raw binary cooler payload (`0x01D1`).
    pub const SET_COOLER_BINARY: u16 = 0x01D1;
    /// Read raw binary cooler payload (`0x01D2`).
    pub const SHOW_COOLER_BINARY: u16 = 0x01D2;

    // --- System, Clock, Stored Spectra & InSight/Sample ---
    /// Disable automatic sample threshold (`0x0011`).
    pub const DISABLE_THRESHOLD_AUTOMATIC: u16 = 0x0011;
    /// Enable automatic sample threshold (`0x001B`).
    pub const ENABLE_THRESHOLD_AUTOMATIC: u16 = 0x001B;
    /// Trigger an InSight/Sample waveform capture (`0x0026`).
    pub const SAMPLE: u16 = 0x0026;
    /// Write key/value application data string (`0x002C`).
    pub const SET_DATA_APPLICATION: u16 = 0x002C;
    /// Set instrument RTC date `(day, month, year_2digit)` (`0x002D`).
    pub const SET_DATE: u16 = 0x002D;
    /// Set acquisition start date (`0x002E`).
    pub const SET_DATE_START: u16 = 0x002E;
    /// Set InSight/Sample delay (`0x0031`).
    pub const SET_DELAY_SAMPLE: u16 = 0x0031;
    /// Set InSight/Sample waveform length (`0x003D`).
    pub const SET_LENGTH_SAMPLE: u16 = 0x003D;
    /// Set InSight/Sample ROI (`0x0049`).
    pub const SET_ROI_SAMPLE: u16 = 0x0049;
    /// Set instrument serial number string (`0x004F`).
    pub const SET_SNUM: u16 = 0x004F;
    /// Set negative sample threshold (`0x0050`).
    pub const SET_THRESHOLD_NEGATIVE: u16 = 0x0050;
    /// Set positive sample threshold (`0x0051`).
    pub const SET_THRESHOLD_POSITIVE: u16 = 0x0051;
    /// Set sample trigger threshold (`0x0052`).
    pub const SET_THRESHOLD_SAMPLE: u16 = 0x0052;
    /// Set instrument RTC time `(hour, min, sec)` (`0x0053`).
    pub const SET_TIME: u16 = 0x0053;
    /// Set acquisition start time (`0x0054`).
    pub const SET_TIME_START: u16 = 0x0054;
    /// Set InSight/Sample trigger mode (`0x0055`).
    pub const SET_TRIGGER_SAMPLE: u16 = 0x0055;
    /// Query instrument configuration string (`0x0061`).
    pub const SHOW_CONFIGURATION: u16 = 0x0061;
    /// Query application data value by key (`0x0067`).
    pub const SHOW_DATA_APPLICATION: u16 = 0x0067;
    /// Query instrument RTC date `(day, month, year_2digit)` (`0x0068`).
    pub const SHOW_DATE: u16 = 0x0068;
    /// Query acquisition start date (`0x0069`).
    pub const SHOW_DATE_START: u16 = 0x0069;
    /// Query InSight/Sample delay (`0x006C`).
    pub const SHOW_DELAY_SAMPLE: u16 = 0x006C;
    /// Query InSight/Sample waveform length (`0x007C`).
    pub const SHOW_LENGTH_SAMPLE: u16 = 0x007C;
    /// Query InSight/Sample ROI (`0x008D`).
    pub const SHOW_ROI_SAMPLE: u16 = 0x008D;
    /// Query serial number string (`0x0092`).
    pub const SHOW_SNUM: u16 = 0x0092;
    /// Query automatic sample threshold enable state (`0x0094`).
    pub const SHOW_THRESHOLD_AUTOMATIC: u16 = 0x0094;
    /// Query negative sample threshold (`0x0095`).
    pub const SHOW_THRESHOLD_NEGATIVE: u16 = 0x0095;
    /// Query positive sample threshold (`0x0096`).
    pub const SHOW_THRESHOLD_POSITIVE: u16 = 0x0096;
    /// Query sample threshold `(auto_enabled, raw_val)` (`0x0097`).
    pub const SHOW_THRESHOLD_SAMPLE: u16 = 0x0097;
    /// Query instrument RTC time `(hour, min, sec)` (`0x0098`).
    pub const SHOW_TIME: u16 = 0x0098;
    /// Query acquisition start time (`0x0099`).
    pub const SHOW_TIME_START: u16 = 0x0099;
    /// Query firmware version string (begins with `"DET"`) (`0x009E`).
    pub const SHOW_VERSION: u16 = 0x009E;
    /// Query FPGA/logic version string (`0x009F`).
    pub const SHOW_VERSION_LOGIC: u16 = 0x009F;
    /// Query InSight/Sample trigger mode (`0x00BA`).
    pub const SHOW_TRIGGER_SAMPLE: u16 = 0x00BA;
    /// Set smart-detector serial number (`0x00D4`).
    pub const SET_DETECTOR_SNUM: u16 = 0x00D4;
    /// Query smart-detector serial number (`0x00D5`).
    pub const SHOW_DETECTOR_SNUM: u16 = 0x00D5;
    /// Query on-board stored spectrum count (`0x00DC`).
    pub const SHOW_SPECTRUM_COUNT: u16 = 0x00DC;
    /// Clear all stored spectra (`0x00DD`).
    pub const CLEAR_SPECTRUM_ALL: u16 = 0x00DD;
    /// Save current spectrum to on-board storage (`0x00DF`).
    pub const WRITE_SPECTRUM: u16 = 0x00DF;
    /// Set smart-detector model string (`0x00F7`).
    pub const SET_DETECTOR_MODEL: u16 = 0x00F7;
    /// Query smart-detector model string (`0x00F8`).
    pub const SHOW_DETECTOR_MODEL: u16 = 0x00F8;
    /// Query smart-detector firmware version string (`0x0109`).
    pub const SHOW_DETECTOR_VERSION: u16 = 0x0109;
    /// Query 128-bit `SHOW_FEATURES` capability bitmask (`4 x u32`) (`0x039E`).
    pub const SHOW_FEATURES: u16 = 0x039E;
}

use std::time::Duration;

use tracing::{debug, trace};

use crate::error::{DetectiveXError, Result};
use crate::transport::{DEV_SEG_DETECTIVE_X, DetectiveUsbVariant, UsbTransport};
use crate::types::{AcquisitionMode, RetryPolicy, RoundedOutcome};

/// Packed byte length of `CoolerStatus` (`SHOW_VMON_BINARY 9`, `0xC4` bytes).
pub const COOLER_STATUS_BYTES: usize = 196;

/// Packed byte length of `VMON3RESPONSE` (`SHOW_VMON_BINARY 3`, `0x5E` bytes).
pub const VMON3_STATUS_BYTES: usize = 94;

/// Packed byte length of `HPRDSRESP` (`SHOW_HPRDS_BINARY`, `0x2F` bytes).
pub const HPRDS_STATUS_BYTES: usize = 47;

/// Maximum retry attempts executed by [`check_for_usb`].
pub const CHECK_FOR_USB_MAX_ATTEMPTS: u8 = 10;

/// Raw Bulk IN read buffer size used by [`check_for_usb`] (`256` bytes).
pub const CHECK_FOR_USB_READ_LEN: usize = 256;

/// Maximum automatic retries for [`RetryPolicy::Idempotent`] USBFS/HS transfers on
/// retryable errors (`2` retries = up to `3` total attempts).
pub const DEFAULT_USB_MAX_RETRIES: usize = 2;

/// Default minimum raw fine-gain code (`88_437` ≈ `0.45`).
pub const DEFAULT_FINE_GAIN_MIN_RAW: u32 = 88_437;

/// Maximum raw fine-gain code (`196_607`, corresponding to `196607 / 196608 ≈ 0.999995`).
pub const FINE_GAIN_MAX_RAW: u32 = 196_607;

/// Fine-gain discrete hardware step (`1 / 196608 = 5.086263020833333e-6`).
pub const FINE_GAIN_STEP: f64 = 1.0 / 196_608.0;

/// Valid discrete coarse-gain multipliers (`1, 2, 4, 8, 16, 32`).
pub const VALID_COARSE_GAINS: [u32; 6] = [1, 2, 4, 8, 16, 32];

/// Valid discrete conversion-gain channel counts (`512..=16384`).
pub const VALID_CONVERSION_GAINS: [u32; 6] = [512, 1_024, 2_048, 4_096, 8_192, 0x4000];

/// Maximum high-voltage target setpoint in volts (`5000 V`, `MINMAX[18]`).
pub const MAX_HV_TARGET_VOLTS: u32 = 5_000;

/// Live/real timer tick resolution in milliseconds (`20 ms` = `50 ticks/s`).
pub const TIMER_TICK_MS: u64 = 20;

/// Maximum `QueryData` (`0x00BB` / `0x0126`) channel count per FS transfer (`0x2000` = `8,192`).
pub const MAX_QUERY_DATA_FS_CHANNELS: usize = 0x2000;

/// Maximum `QueryDataFast32` channel count permitted by its `u16` byte-length bound
/// (`0xFFFE / 4 = 0x3FFF = 16,383`).
pub const MAX_QUERY_DATA_FAST32_WORDS: usize = 0x3FFF;

/// Maximum `QueryDataFast16` 16-bit word count permitted by its `u16` byte-length bound
/// (`0xFFFE / 2 = 0x7FFF = 32,767`).
pub const MAX_QUERY_DATA_FAST16_WORDS: usize = 0x7FFF;

/// Bit `120` (`0x0100_0000` in `SHOW_FEATURES` word 3) = `MIOFEAT_PINGPONG`.
pub const MIOFEAT_PINGPONG_W3_BIT: u32 = 0x0100_0000;

/// Bit `15` (`0x0000_8000` in `SHOW_FEATURES` word 0) = `MIOFEAT_MANPZ`.
pub const MIOFEAT_MANPZ_W0_BIT: u32 = 0x0000_8000;

/// Bit `92` (`0x1000_0000` in `SHOW_FEATURES` word 2) = `MIOFEAT_ADVSTOREDSPECTRA`.
pub const MIOFEAT_ADVSTOREDSPECTRA_W2_BIT: u32 = 0x1000_0000;

/// Bit `113` (`0x0002_0000` in `SHOW_FEATURES` word 3) = `MIOFEAT_IDREPORTS`.
pub const MIOFEAT_IDREPORTS_W3_BIT: u32 = 0x0002_0000;

/// Hardware coincidence/anticoincidence gate input mode (`SET_GATE` `0x03AB`).
///
/// Maps directly to the four distinct hardware opcodes (`0x00EF`, `0x00F0`, `0x00F1`, `0x0116`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum GateMode {
    /// Anticoincident gating (`0x00F1`, `"2ANT"`).
    Anticoincident,
    /// Coincident gating (`0x00F0`, `"1COI"`).
    Coincident,
    /// Inhibit / Mode 3 gating (`0x0116`, `"3INH"`).
    Inhibit,
    /// Gate input disabled (`0x00EF`, `"0OFF"`).
    Off,
}

impl GateMode {
    /// Returns the CONNECTIONS-32 `SHOW_GATE` formatted token (`"0OFF"`, `"1COI"`, `"2ANT"`, `"3INH"`).
    #[must_use]
    pub const fn as_connections_str(self) -> &'static str {
        match self {
            Self::Off => "0OFF",
            Self::Coincident => "1COI",
            Self::Anticoincident => "2ANT",
            Self::Inhibit => "3INH",
        }
    }

    /// Converts a CONNECTIONS-32 `SET_GATE <n>` numeric index (`0..=3`) into a [`GateMode`].
    ///
    /// # Errors
    /// Returns [`DetectiveXError::InvalidParameter`] if `index > 3`.
    pub fn from_mode_index(index: u32) -> Result<Self> {
        match index {
            0 => Ok(Self::Off),
            1 => Ok(Self::Coincident),
            2 => Ok(Self::Anticoincident),
            3 => Ok(Self::Inhibit),
            _ => Err(DetectiveXError::invalid_parameter(
                "gate_mode",
                format!("must be 0..=3, got {index}"),
            )),
        }
    }

    /// Parses a `SHOW_GATE` (`0x00F2`) wire string (`"OFF"`, `"COI"`, `"ANT"`, `"INH"` or
    /// prefixed CONNECTIONS-32 `"0OFF"`..`"3INH"`) into a [`GateMode`].
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Protocol`] if the device returns an unrecognized gate mode token.
    pub fn from_wire_str(raw: &str) -> Result<Self> {
        let token = raw.trim().to_ascii_uppercase();
        if token.starts_with("OFF") || token.starts_with("0OFF") {
            Ok(Self::Off)
        } else if token.starts_with("COI") || token.starts_with("1COI") {
            Ok(Self::Coincident)
        } else if token.starts_with("ANT") || token.starts_with("2ANT") {
            Ok(Self::Anticoincident)
        } else if token.starts_with("INH") || token.starts_with("3INH") {
            Ok(Self::Inhibit)
        } else {
            Err(DetectiveXError::Protocol(format!(
                "unrecognized SHOW_GATE response: {raw:?}"
            )))
        }
    }

    /// Returns the single binary USB opcode for this gate mode (`0x00EF`/`0x00F0`/`0x00F1`/`0x0116`).
    #[must_use]
    pub const fn to_opcode(self) -> u16 {
        match self {
            Self::Off => opcodes::SET_GATE_OFF,
            Self::Coincident => opcodes::SET_GATE_COINCIDENT,
            Self::Anticoincident => opcodes::SET_GATE_ANTICOINCIDENT,
            Self::Inhibit => opcodes::SET_GATE_INHIBIT,
        }
    }
}

/// Discrete audio output volume setting for headphone and speaker outputs (`0..=3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum AudioVolume {
    /// Loud volume (`3`).
    Loud = 3,
    /// Medium volume (`2`).
    Medium = 2,
    /// Muted (`0`).
    Mute = 0,
    /// Soft volume (`1`).
    Soft = 1,
}

impl AudioVolume {
    /// Decodes a raw wire code (`0..=3`) into an [`AudioVolume`].
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Protocol`] if `raw > 3`.
    pub fn from_wire(raw: u32) -> Result<Self> {
        match raw {
            0 => Ok(Self::Mute),
            1 => Ok(Self::Soft),
            2 => Ok(Self::Medium),
            3 => Ok(Self::Loud),
            _ => Err(DetectiveXError::Protocol(format!(
                "unrecognized audio volume wire code: {raw}"
            ))),
        }
    }

    /// Returns the raw wire code (`0..=3`).
    #[must_use]
    pub const fn to_wire(self) -> u32 {
        self as u32
    }
}

/// Discrete audio clicker sensitivity level (`0..=3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ClickerSensitivity {
    /// High sensitivity (`1`).
    High = 1,
    /// Low sensitivity (`3`).
    Low = 3,
    /// Maximum sensitivity (`0`).
    Maximum = 0,
    /// Medium sensitivity (`2`).
    Medium = 2,
}

impl ClickerSensitivity {
    /// Decodes a raw wire code (`0..=3`) into a [`ClickerSensitivity`].
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Protocol`] if `raw > 3`.
    pub fn from_wire(raw: u32) -> Result<Self> {
        match raw {
            0 => Ok(Self::Maximum),
            1 => Ok(Self::High),
            2 => Ok(Self::Medium),
            3 => Ok(Self::Low),
            _ => Err(DetectiveXError::Protocol(format!(
                "unrecognized clicker sensitivity wire code: {raw}"
            ))),
        }
    }

    /// Returns the raw wire code (`0..=3`).
    #[must_use]
    pub const fn to_wire(self) -> u32 {
        self as u32
    }
}

/// Discrete automatic calibration interval (`0..=3`, `30..=120` minutes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CalibrationInterval {
    /// Every 120 minutes (`3`).
    Minutes120 = 3,
    /// Every 30 minutes (`0`).
    Minutes30 = 0,
    /// Every 60 minutes (`1`).
    Minutes60 = 1,
    /// Every 90 minutes (`2`).
    Minutes90 = 2,
}

impl CalibrationInterval {
    /// Returns the interval as a [`Duration`].
    #[must_use]
    pub const fn as_duration(self) -> Duration {
        match self {
            Self::Minutes30 => Duration::from_secs(30 * 60),
            Self::Minutes60 => Duration::from_secs(60 * 60),
            Self::Minutes90 => Duration::from_secs(90 * 60),
            Self::Minutes120 => Duration::from_secs(120 * 60),
        }
    }

    /// Decodes a raw wire code (`0..=3`) into a [`CalibrationInterval`].
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Protocol`] if `raw > 3`.
    pub fn from_wire(raw: u32) -> Result<Self> {
        match raw {
            0 => Ok(Self::Minutes30),
            1 => Ok(Self::Minutes60),
            2 => Ok(Self::Minutes90),
            3 => Ok(Self::Minutes120),
            _ => Err(DetectiveXError::Protocol(format!(
                "unrecognized calibration interval wire code: {raw}"
            ))),
        }
    }

    /// Returns the raw wire code (`0..=3`).
    #[must_use]
    pub const fn to_wire(self) -> u32 {
        self as u32
    }
}

/// Decoded 196-byte big-endian cryocooler telemetry & controller block
/// (`SHOW_VMON_BINARY 9`, opcode `0x01CB`).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CoolerStatus {
    /// `0x8C`: Battery maximum power (`BatMax * 0.001`).
    pub bat_max: f64,
    /// `0x00`: Cooler status block flag (`bBlockCoolerStatus`).
    pub block_cooler_status: bool,
    /// `0x60`: Instrument body temperature (`lBodyTemp * 0.001`).
    pub body_temp: f64,
    /// `0x1A`: Cold-tip temperature (`lColdTipTemp * 0.001`).
    pub cold_tip_temp: f64,
    /// `0x32`: Commanded cooler power in watts (`lCommandPower * 0.001`).
    pub command_power: f64,
    /// `0x7F`: Control sensor single ASCII character (`ControlSensor`).
    pub control_sensor: char,
    /// `0x22`: Cooler controller temperature (`lControllerTemp * 0.001`).
    pub controller_temp: f64,
    /// `0x01`: Cooler controller type enum (`bControllerType`).
    pub controller_type: u8,
    /// `0x2E`: Cooler drive voltage in volts (`lCoolerDriveVoltage * 0.001`).
    pub cooler_drive_voltage: f64,
    /// `0x65`: Cooler power enabled flag (`bCoolerEnabled`).
    pub cooler_enabled: bool,
    /// `0x5A`: Raw unscaled cooler fan speed (`lCoolerFanSpeed`, RPM).
    pub cooler_fan_speed: i32,
    /// `0x02..0x1A`: ASCII cooler fault string (`CoolerFaults`).
    pub cooler_faults: String,
    /// `0x2A`: Cooler supply voltage in volts (`lCoolerPowerVoltage * 0.001`).
    pub cooler_power_voltage: f64,
    /// `0x56`: Cooler temperature setpoint (`lCoolerSetPoint * 0.001`).
    pub cooler_set_point: f64,
    /// `0x1E`: HPGe crystal detector temperature (`lDetectorTemp * 0.001`).
    pub detector_temp: f64,
    /// `0x5E`: DS error code (`uDSErrorCode`).
    pub ds_error_code: u16,
    /// `0x26`: Cumulative cooler run hours (`lElapsedCoolerHours * 0.001`).
    pub elapsed_cooler_hours: f64,
    /// `0xA4..0xA8`: Fan mode ASCII string (`Fan`).
    pub fan: String,
    /// `0x4E`: Fan drive level (`lFanDrive * 0.001`).
    pub fan_drive: f64,
    /// `0x3A`: Cooler drive frequency in hertz (`lFrequency * 0.001`).
    pub frequency: f64,
    /// `0x46`: Phase-A RMS current (`lIaRMS * 0.001`).
    pub ia_rms: f64,
    /// `0x4A`: Phase-B RMS current (`lIbRMS * 0.001`).
    pub ib_rms: f64,
    /// `0x67..0x6F`: Controller ID ASCII string (`ID`).
    pub id: String,
    /// `0x64`: Manual cooler drive override flag (`bManualCoolerDriveEnabled`).
    pub manual_cooler_drive_enabled: bool,
    /// `0x36`: Measured cooler power in watts (`lMeasuredPower * 0.001`).
    pub measured_power: f64,
    /// `0x77..0x7F`: Controller operating mode ASCII string (`Mode`).
    pub mode: String,
    /// `0x52`: Battery-powered indicator (`lOnBattery * 0.001`).
    pub on_battery: f64,
    /// `0x80`: Controller power parameter (`Power * 0.001`).
    pub power: f64,
    /// `0xB0..0xB4`: Reject latch ASCII string (`RLatch`).
    pub r_latch: String,
    /// `0xA8`: Reject-temperature target (`RTarget * 0.001`).
    pub r_target: f64,
    /// `0xAC`: Reject-temperature proportional gain (`RejectKP * 0.001`).
    pub reject_kp: f64,
    /// `0xB4..0xC4`: Cooler serial number ASCII string (`Serial`).
    pub serial: String,
    /// `0x94`: Temperature deadband (`TBand * 0.001`).
    pub t_band: f64,
    /// `0x90`: Target temperature (`TTarget * 0.001`).
    pub t_target: f64,
    /// `0xA0`: Temperature PID derivative gain (`TempKD * 0.001`).
    pub temp_kd: f64,
    /// `0x9C`: Temperature PID integral gain (`TempKI * 0.001`).
    pub temp_ki: f64,
    /// `0x98`: Temperature PID proportional gain (`TempKP * 0.001`).
    pub temp_kp: f64,
    /// `0x84`: User maximum power (`UserMax * 0.001`).
    pub user_max: f64,
    /// `0x88`: User minimum power (`UserMin * 0.001`).
    pub user_min: f64,
    /// `0x66`: Cooler controller user mode (`UserMode`).
    pub user_mode: u8,
    /// `0x3E`: Phase-A RMS voltage (`lVaRMS * 0.001`).
    pub va_rms: f64,
    /// `0x42`: Phase-B RMS voltage (`lVbRMS * 0.001`).
    pub vb_rms: f64,
    /// `0x6F..0x77`: Controller firmware version ASCII string (`Version`).
    pub version: String,
}

impl CoolerStatus {
    /// Parses a 196-byte big-endian `CoolerStatus` binary buffer (`SHOW_VMON_BINARY 9`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Protocol`] if `bytes.len() != 196`.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != COOLER_STATUS_BYTES {
            return Err(DetectiveXError::Protocol(format!(
                "CoolerStatus requires exact {COOLER_STATUS_BYTES} bytes, got {}",
                bytes.len()
            )));
        }

        Ok(Self {
            bat_max: read_milli_i32_be(bytes, 0x8C)?,
            block_cooler_status: read_byte(bytes, 0x00)? != 0,
            body_temp: read_milli_i32_be(bytes, 0x60)?,
            cold_tip_temp: read_milli_i32_be(bytes, 0x1A)?,
            command_power: read_milli_i32_be(bytes, 0x32)?,
            control_sensor: char::from(read_byte(bytes, 0x7F)?),
            controller_temp: read_milli_i32_be(bytes, 0x22)?,
            controller_type: read_byte(bytes, 0x01)?,
            cooler_drive_voltage: read_milli_i32_be(bytes, 0x2E)?,
            cooler_enabled: read_byte(bytes, 0x65)? != 0,
            cooler_fan_speed: read_i32_be(bytes, 0x5A)?,
            cooler_faults: parse_ascii_field(slice_range(bytes, 0x02, 0x1A)?),
            cooler_power_voltage: read_milli_i32_be(bytes, 0x2A)?,
            cooler_set_point: read_milli_i32_be(bytes, 0x56)?,
            detector_temp: read_milli_i32_be(bytes, 0x1E)?,
            ds_error_code: read_u16_be(bytes, 0x5E)?,
            elapsed_cooler_hours: read_milli_i32_be(bytes, 0x26)?,
            fan: parse_ascii_field(slice_range(bytes, 0xA4, 0xA8)?),
            fan_drive: read_milli_i32_be(bytes, 0x4E)?,
            frequency: read_milli_i32_be(bytes, 0x3A)?,
            ia_rms: read_milli_i32_be(bytes, 0x46)?,
            ib_rms: read_milli_i32_be(bytes, 0x4A)?,
            id: parse_ascii_field(slice_range(bytes, 0x67, 0x6F)?),
            manual_cooler_drive_enabled: read_byte(bytes, 0x64)? != 0,
            measured_power: read_milli_i32_be(bytes, 0x36)?,
            mode: parse_ascii_field(slice_range(bytes, 0x77, 0x7F)?),
            on_battery: read_milli_i32_be(bytes, 0x52)?,
            power: read_milli_i32_be(bytes, 0x80)?,
            r_latch: parse_ascii_field(slice_range(bytes, 0xB0, 0xB4)?),
            r_target: read_milli_i32_be(bytes, 0xA8)?,
            reject_kp: read_milli_i32_be(bytes, 0xAC)?,
            serial: parse_ascii_field(slice_range(bytes, 0xB4, 0xC4)?),
            t_band: read_milli_i32_be(bytes, 0x94)?,
            t_target: read_milli_i32_be(bytes, 0x90)?,
            temp_kd: read_milli_i32_be(bytes, 0xA0)?,
            temp_ki: read_milli_i32_be(bytes, 0x9C)?,
            temp_kp: read_milli_i32_be(bytes, 0x98)?,
            user_max: read_milli_i32_be(bytes, 0x84)?,
            user_min: read_milli_i32_be(bytes, 0x88)?,
            user_mode: read_byte(bytes, 0x66)?,
            va_rms: read_milli_i32_be(bytes, 0x3E)?,
            vb_rms: read_milli_i32_be(bytes, 0x42)?,
            version: parse_ascii_field(slice_range(bytes, 0x6F, 0x77)?),
        })
    }
}

/// Decoded 94-byte big-endian health/voltage/neutron telemetry block
/// (`SHOW_VMON_BINARY 3`, opcode `0x01CB`).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Vmon3Status {
    /// `0x00`: Battery remaining life / percentage (`BattLife`).
    pub batt_life: u16,
    /// `0x29`: Battery state code (`BatteryState`).
    pub battery_state: u8,
    /// `0x1F`: Instrument body temperature (`BodyTemperature * 0.001`).
    pub body_temp: f64,
    /// `0x1B`: Cold-tip temperature (`ColdTipTemperature * 0.001`).
    pub cold_tip_temp: f64,
    /// `0x06`: Cooler drive voltage in volts (`CoolerDrive * 0.001`).
    pub cooler_drive_volts: f64,
    /// `0x10`: Cooler enabled flag (`CoolerOn`).
    pub cooler_on: bool,
    /// `0x17`: HPGe crystal detector temperature (`DetectorTemperature * 0.001`).
    pub detector_temp: f64,
    /// `0x02`: Dose rate (`Dose`, IEEE-754 `f32`).
    pub dose: f32,
    /// `0x34`: Cooling fan speed in RPM (`FanSpeed`).
    pub fan_speed_rpm: u16,
    /// `0x27`: Gain stabilizer adjustment (`GainStabAdj`).
    pub gain_stab_adj: i16,
    /// `0x2A`: Gain stabilizer enabled flag (`GainStabEnabled`).
    pub gain_stab_enabled: bool,
    /// `0x0A`: Actual HV output in volts (`HVActual`).
    pub hv_actual_volts: i16,
    /// `0x0E`: HV status bitmask (`HVStatus`).
    pub hv_status: u16,
    /// `0x0C`: Target HV setpoint in volts (`HVTarget`).
    pub hv_target_volts: i16,
    /// `0x25`: Ion pump current (`IonPumpI`).
    pub ion_pump_i: u16,
    /// `0x23`: Ion pump voltage (`IonPumpV`).
    pub ion_pump_v: u16,
    /// `0x15`: -12 V supply rail in millivolts (`N12`).
    pub n12_mv: i16,
    /// `0x30`: Neutron detector bias voltage (`NeutronBias`, `f32`).
    pub neutron_bias: f32,
    /// `0x36..0x56`: Printable ASCII neutron detector description (`NeutronDescription`).
    pub neutron_description: String,
    /// `0x56..0x5E`: Printable ASCII neutron detector serial number (`NeutronSerNo`).
    pub neutron_serial: String,
    /// `0x2B`: Neutron detector status code (`NeutronStatus`).
    pub neutron_status: u8,
    /// `0x2C`: Neutron detector temperature (`NeutronTemperature`, `f32`).
    pub neutron_temperature: f32,
    /// `0x13`: +12 V supply rail in millivolts (`P12`).
    pub p12_mv: i16,
    /// `0x11`: +3.3 V supply rail in millivolts (`P3r3`).
    pub p3r3_mv: u16,
}

impl Vmon3Status {
    /// Parses a 94-byte big-endian `VMON3RESPONSE` binary buffer (`SHOW_VMON_BINARY 3`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Protocol`] if `bytes.len() != 94`.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != VMON3_STATUS_BYTES {
            return Err(DetectiveXError::Protocol(format!(
                "Vmon3Status requires exact {VMON3_STATUS_BYTES} bytes, got {}",
                bytes.len()
            )));
        }

        Ok(Self {
            batt_life: read_u16_be(bytes, 0x00)?,
            battery_state: read_byte(bytes, 0x29)?,
            body_temp: read_milli_i32_be(bytes, 0x1F)?,
            cold_tip_temp: read_milli_i32_be(bytes, 0x1B)?,
            cooler_drive_volts: read_milli_i32_be(bytes, 0x06)?,
            cooler_on: read_byte(bytes, 0x10)? != 0,
            detector_temp: read_milli_i32_be(bytes, 0x17)?,
            dose: read_f32_be(bytes, 0x02)?,
            fan_speed_rpm: read_u16_be(bytes, 0x34)?,
            gain_stab_adj: read_i16_be(bytes, 0x27)?,
            gain_stab_enabled: read_byte(bytes, 0x2A)? != 0,
            hv_actual_volts: read_i16_be(bytes, 0x0A)?,
            hv_status: read_u16_be(bytes, 0x0E)?,
            hv_target_volts: read_i16_be(bytes, 0x0C)?,
            ion_pump_i: read_u16_be(bytes, 0x25)?,
            ion_pump_v: read_u16_be(bytes, 0x23)?,
            n12_mv: read_i16_be(bytes, 0x15)?,
            neutron_bias: read_f32_be(bytes, 0x30)?,
            neutron_description: parse_printable_ascii(slice_range(bytes, 0x36, 0x56)?),
            neutron_serial: parse_printable_ascii(slice_range(bytes, 0x56, 0x5E)?),
            neutron_status: read_byte(bytes, 0x2B)?,
            neutron_temperature: read_f32_be(bytes, 0x2C)?,
            p12_mv: read_i16_be(bytes, 0x13)?,
            p3r3_mv: read_u16_be(bytes, 0x11)?,
        })
    }
}

/// Decoded 47-byte big-endian high-priority radiation detection telemetry block
/// (`SHOW_HPRDS_BINARY`, opcode `0x01CC`).
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HprdsStatus {
    /// `0x20`: Count-rate meter reading (`crm`).
    pub crm: u32,
    /// `0x28`: Dose rate (`Dose`, IEEE-754 `f32`).
    pub dose: f32,
    /// `0x14`: External counter 1 (`ExtCnts`).
    pub ext_cnts: u32,
    /// `0x18`: External counter 2 (`ExtCnts2`).
    pub ext_cnts2: u32,
    /// `0x2E`: External digital input bitmask (`ExternalInputs`).
    pub external_inputs: u8,
    /// `0x2C`: Gain stabilizer adjustment (`GainAdj`).
    pub gain_adj: i16,
    /// `0x10`: Gamma counts (`gammas`).
    pub gammas: u32,
    /// `0x08`: Primary GM tube counts (`gm`).
    pub gm: u32,
    /// `0x1C`: Secondary GM tube counts (`gm2`).
    pub gm2: u32,
    /// `0x04`: Elapsed live time in `20 ms` ticks (`livetime`).
    pub live_time_ticks: u32,
    /// `0x0C`: Neutron counts (`neutrons`).
    pub neutrons: u32,
    /// `0x24`: Packet sequence number (`SequenceNumber`).
    pub sequence_number: u32,
    /// `0x00`: Elapsed real (true) time in `20 ms` ticks (`truetime`).
    pub true_time_ticks: u32,
}

impl HprdsStatus {
    /// Parses a 47-byte big-endian `HPRDSRESP` binary buffer (`SHOW_HPRDS_BINARY`).
    ///
    /// # Errors
    /// Returns [`DetectiveXError::Protocol`] if `bytes.len() != 47`.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != HPRDS_STATUS_BYTES {
            return Err(DetectiveXError::Protocol(format!(
                "HprdsStatus requires exact {HPRDS_STATUS_BYTES} bytes, got {}",
                bytes.len()
            )));
        }

        Ok(Self {
            crm: read_u32_be(bytes, 0x20)?,
            dose: read_f32_be(bytes, 0x28)?,
            ext_cnts: read_u32_be(bytes, 0x14)?,
            ext_cnts2: read_u32_be(bytes, 0x18)?,
            external_inputs: read_byte(bytes, 0x2E)?,
            gain_adj: read_i16_be(bytes, 0x2C)?,
            gammas: read_u32_be(bytes, 0x10)?,
            gm: read_u32_be(bytes, 0x08)?,
            gm2: read_u32_be(bytes, 0x1C)?,
            live_time_ticks: read_u32_be(bytes, 0x04)?,
            neutrons: read_u32_be(bytes, 0x0C)?,
            sequence_number: read_u32_be(bytes, 0x24)?,
            true_time_ticks: read_u32_be(bytes, 0x00)?,
        })
    }

    /// Returns [`Self::live_time_ticks`] converted to a [`Duration`] (`20 ms` per tick).
    #[must_use]
    pub const fn live_time(&self) -> Duration {
        ticks_to_duration(self.live_time_ticks)
    }

    /// Returns [`Self::true_time_ticks`] converted to a [`Duration`] (`20 ms` per tick).
    #[must_use]
    pub const fn true_time(&self) -> Duration {
        ticks_to_duration(self.true_time_ticks)
    }
}

// ============================================================================
// Link Synchronization: CheckForUSB
// ============================================================================

/// Builds the raw Full-Speed Bulk OUT probe packet for `CheckForUSB` at `attempt` (`0..10`).
///
/// - `Detective-X` (`PID 0x003F`): 5 bytes `[0x01, 0x9E, 0x00, 0xFF - attempt, 0x00]`.
/// - Legacy `Detective`-family (all other 6 PIDs): 10 bytes
///   `[0x9E, 0x00, 0xFF - attempt, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]`.
#[must_use]
pub fn build_check_for_usb_probe(variant: DetectiveUsbVariant, attempt: u8) -> Vec<u8> {
    let expected_len = 0xFF_u8.wrapping_sub(attempt);
    if variant.uses_detective_x_framing() {
        vec![DEV_SEG_DETECTIVE_X, 0x9E, 0x00, expected_len, 0x00]
    } else {
        vec![0x9E, 0x00, expected_len, 0x00, 0, 0, 0, 0, 0, 0]
    }
}

/// Synchronizes the Full-Speed USB command pipes (`CheckForUSB`) and returns the trimmed ASCII
/// firmware version string (prefixed with `"DET"`).
///
/// Retries up to [`CHECK_FOR_USB_MAX_ATTEMPTS`] (`10`) times, draining stale RX packets on
/// mismatch and succeeding only when `rx.len() == 0xFF - attempt` and `&rx[2..5] == b"DET"`.
///
/// # Errors
/// Returns transport errors on non-retryable failures, or [`DetectiveXError::Protocol`] if all 10
/// attempts fail to synchronize.
pub async fn check_for_usb<T: UsbTransport + ?Sized>(transport: &mut T) -> Result<String> {
    let variant = transport.variant();
    for attempt in 0..CHECK_FOR_USB_MAX_ATTEMPTS {
        if let Some(version) = check_for_usb_attempt(transport, variant, attempt).await? {
            return Ok(version);
        }
    }

    Err(DetectiveXError::Protocol(format!(
        "CheckForUSB failed to synchronize with {} after {CHECK_FOR_USB_MAX_ATTEMPTS} attempts",
        variant.model_name()
    )))
}

async fn check_for_usb_attempt<T: UsbTransport + ?Sized>(
    transport: &mut T,
    variant: DetectiveUsbVariant,
    attempt: u8,
) -> Result<Option<String>> {
    let expected_len = usize::from(0xFF_u8.saturating_sub(attempt));
    let probe = build_check_for_usb_probe(variant, attempt);
    let has_more_attempts = attempt.saturating_add(1) < CHECK_FOR_USB_MAX_ATTEMPTS;
    trace!(?variant, attempt, expected_len, "CheckForUSB probe TX");

    if let Err(err) = transport.raw_fs_write(&probe).await {
        return retry_or_propagate_check_for_usb_error(err, attempt, has_more_attempts, "TX");
    }

    match transport.raw_fs_read(CHECK_FOR_USB_READ_LEN).await {
        Ok(rx) => {
            if let Some(version) = parse_check_for_usb_reply(&rx, expected_len) {
                debug!(?variant, attempt, %version, "CheckForUSB synchronized");
                return Ok(Some(version));
            }
            handle_check_for_usb_mismatch(
                transport,
                variant,
                attempt,
                expected_len,
                rx.len(),
                has_more_attempts,
            )
            .await;
            Ok(None)
        }
        Err(err) => retry_or_propagate_check_for_usb_error(err, attempt, has_more_attempts, "RX"),
    }
}

async fn handle_check_for_usb_mismatch<T: UsbTransport + ?Sized>(
    transport: &mut T,
    variant: DetectiveUsbVariant,
    attempt: u8,
    expected_len: usize,
    got_len: usize,
    has_more_attempts: bool,
) {
    if has_more_attempts {
        debug!(
            ?variant,
            attempt, expected_len, got_len, "CheckForUSB mismatch; draining stale RX packet"
        );
        drop(transport.raw_fs_read(CHECK_FOR_USB_READ_LEN).await);
    } else {
        debug!(
            ?variant,
            attempt, expected_len, got_len, "CheckForUSB mismatch on final attempt"
        );
    }
}

fn parse_check_for_usb_reply(rx: &[u8], expected_len: usize) -> Option<String> {
    (rx.len() == expected_len && rx.get(2..5) == Some(b"DET"))
        .then(|| parse_ascii_field(rx.get(2..).unwrap_or_default()))
}

fn retry_or_propagate_check_for_usb_error(
    err: DetectiveXError,
    attempt: u8,
    has_more_attempts: bool,
    phase: &str,
) -> Result<Option<String>> {
    if has_more_attempts && err.is_retryable() {
        debug!(attempt, error = %err, "CheckForUSB {phase} retryable error; retrying");
        Ok(None)
    } else {
        Err(err)
    }
}

// ============================================================================
// Low-Level USB Framing & Retry Helpers
// ============================================================================

/// Executes a Full-Speed command dialog with explicit [`RetryPolicy`] gating.
///
/// Only [`RetryPolicy::Idempotent`] requests are retried on [`DetectiveXError::is_retryable`] errors
/// (up to [`DEFAULT_USB_MAX_RETRIES`] retries).
pub(crate) async fn fs_dialog_with_retry<T: UsbTransport + ?Sized>(
    transport: &mut T,
    tx: &[u8],
    expected_rx_len: usize,
    retry: RetryPolicy,
) -> Result<Vec<u8>> {
    let max_attempts = match retry {
        RetryPolicy::Idempotent => 1_usize.saturating_add(DEFAULT_USB_MAX_RETRIES),
        RetryPolicy::NonIdempotent => 1,
    };

    let mut attempt = 0_usize;
    loop {
        attempt = attempt.saturating_add(1);
        match transport.fs_dialog(tx, expected_rx_len).await {
            Ok(rx) => return Ok(rx),
            Err(err) if attempt < max_attempts && err.is_retryable() => {
                debug!(attempt, max_attempts, error = %err, "retrying idempotent USB FS dialog");
            }
            Err(err) => return Err(err),
        }
    }
}

/// Executes a High-Speed data dialog with explicit [`RetryPolicy`] gating.
pub(crate) async fn hs_dialog_with_retry<T: UsbTransport + ?Sized>(
    transport: &mut T,
    tx: &[u8],
    max_rx_len: usize,
    retry: RetryPolicy,
) -> Result<Vec<u8>> {
    let max_attempts = match retry {
        RetryPolicy::Idempotent => 1_usize.saturating_add(DEFAULT_USB_MAX_RETRIES),
        RetryPolicy::NonIdempotent => 1,
    };

    let mut attempt = 0_usize;
    loop {
        attempt = attempt.saturating_add(1);
        match transport.hs_dialog(tx, max_rx_len).await {
            Ok(rx) => return Ok(rx),
            Err(err) if attempt < max_attempts && err.is_retryable() => {
                debug!(attempt, max_attempts, error = %err, "retrying idempotent USB HS dialog");
            }
            Err(err) => return Err(err),
        }
    }
}

/// Validates the 2-byte `[ucErrMac, ucErrMic]` status header and returns the remaining payload.
pub(crate) fn parse_status_reply(rx: &[u8], min_len: usize, cmd: u16) -> Result<&[u8]> {
    let Some(([macro_code, micro_code], rest)) =
        rx.split_first_chunk::<2>().map(|(&hdr, rest)| (hdr, rest))
    else {
        return Err(DetectiveXError::Protocol(format!(
            "USB reply for opcode 0x{cmd:04X} too short: got {} bytes, need at least 2",
            rx.len()
        )));
    };
    if macro_code != 0 {
        return Err(DetectiveXError::CommandRejected {
            macro_code,
            micro_code,
        });
    }
    if rx.len() < min_len {
        return Err(DetectiveXError::Protocol(format!(
            "USB reply for opcode 0x{cmd:04X} truncated: got {} bytes, expected at least {min_len}",
            rx.len()
        )));
    }
    Ok(rest)
}

/// Builds a Full-Speed bulk command request frame `[cmd_le16, rx_len_le16, payload...]`.
#[must_use]
pub fn build_fs_frame(cmd: u16, rx_len: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4_usize.saturating_add(payload.len()));
    out.extend_from_slice(&cmd.to_le_bytes());
    out.extend_from_slice(&rx_len.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Sends a 0-argument binary USB command (`4 B TX -> 2 B RX`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn usb_cmd<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    retry: RetryPolicy,
) -> Result<()> {
    let tx = build_fs_frame(cmd, 2, &[]);
    let rx = fs_dialog_with_retry(transport, &tx, 2, retry).await?;
    let _ = parse_status_reply(&rx, 2, cmd)?;
    Ok(())
}

/// Sends a binary USB command with a big-endian `u32` argument (`8 B TX -> 2 B RX`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn set_u32<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    arg1: u32,
    retry: RetryPolicy,
) -> Result<()> {
    let tx = build_fs_frame(cmd, 2, &arg1.to_be_bytes());
    let rx = fs_dialog_with_retry(transport, &tx, 2, retry).await?;
    let _ = parse_status_reply(&rx, 2, cmd)?;
    Ok(())
}

/// Sends a binary USB command with two big-endian `u32` arguments (`12 B TX -> 2 B RX`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn set_u32x2<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    arg1: u32,
    arg2: u32,
    retry: RetryPolicy,
) -> Result<()> {
    let mut payload = [0_u8; 8];
    payload[0..4].copy_from_slice(&arg1.to_be_bytes());
    payload[4..8].copy_from_slice(&arg2.to_be_bytes());
    let tx = build_fs_frame(cmd, 2, &payload);
    let rx = fs_dialog_with_retry(transport, &tx, 2, retry).await?;
    let _ = parse_status_reply(&rx, 2, cmd)?;
    Ok(())
}

/// Sends a binary USB command with three big-endian `u32` arguments (`16 B TX -> 2 B RX`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn set_u32x3<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    arg1: u32,
    arg2: u32,
    arg3: u32,
    retry: RetryPolicy,
) -> Result<()> {
    let mut payload = [0_u8; 12];
    payload[0..4].copy_from_slice(&arg1.to_be_bytes());
    payload[4..8].copy_from_slice(&arg2.to_be_bytes());
    payload[8..12].copy_from_slice(&arg3.to_be_bytes());
    let tx = build_fs_frame(cmd, 2, &payload);
    let rx = fs_dialog_with_retry(transport, &tx, 2, retry).await?;
    let _ = parse_status_reply(&rx, 2, cmd)?;
    Ok(())
}

/// Sends a binary USB command with a signed big-endian `i32` argument (`8 B TX -> 2 B RX`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn set_i32<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    arg1: i32,
    retry: RetryPolicy,
) -> Result<()> {
    set_u32(
        transport,
        cmd,
        u32::from_be_bytes(arg1.to_be_bytes()),
        retry,
    )
    .await
}

/// Sends a binary USB command with a big-endian IEEE-754 `f32` argument (`8 B TX -> 2 B RX`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `arg1` is non-finite, or transport/protocol errors.
pub async fn set_f32<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    arg1: f32,
    retry: RetryPolicy,
) -> Result<()> {
    if !arg1.is_finite() {
        return Err(DetectiveXError::invalid_parameter(
            "value",
            "must be finite",
        ));
    }
    set_u32(transport, cmd, arg1.to_bits(), retry).await
}

/// Sends a binary USB command with a big-endian `f32` and `u32` argument (`12 B TX -> 2 B RX`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `arg1` is non-finite, or transport/protocol errors.
pub async fn set_f32_u32<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    arg1: f32,
    arg2: u32,
    retry: RetryPolicy,
) -> Result<()> {
    if !arg1.is_finite() {
        return Err(DetectiveXError::invalid_parameter(
            "value",
            "must be finite",
        ));
    }
    set_u32x2(transport, cmd, arg1.to_bits(), arg2, retry).await
}

/// Sends a binary USB command with three big-endian `f32` arguments (`16 B TX -> 2 B RX`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if any float is non-finite, or transport/protocol errors.
pub async fn set_f32x3<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    arg1: f32,
    arg2: f32,
    arg3: f32,
    retry: RetryPolicy,
) -> Result<()> {
    if !arg1.is_finite() || !arg2.is_finite() || !arg3.is_finite() {
        return Err(DetectiveXError::invalid_parameter(
            "values",
            "all floats must be finite",
        ));
    }
    set_u32x3(
        transport,
        cmd,
        arg1.to_bits(),
        arg2.to_bits(),
        arg3.to_bits(),
        retry,
    )
    .await
}

/// Sends a binary USB command with a NUL-terminated ASCII string (`4 + len + 1 B TX -> 2 B RX`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `value` contains an interior NUL byte, or
/// transport/protocol/device errors.
pub async fn set_cstr<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    value: &str,
    retry: RetryPolicy,
) -> Result<()> {
    if value.as_bytes().contains(&0) {
        return Err(DetectiveXError::invalid_parameter(
            "value",
            "string must not contain interior NUL bytes",
        ));
    }
    let mut payload = Vec::with_capacity(value.len().saturating_add(1));
    payload.extend_from_slice(value.as_bytes());
    payload.push(0x00);
    set_bytes(transport, cmd, &payload, retry).await
}

/// Sends a binary USB command with two NUL-terminated ASCII strings.
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if either string contains an interior NUL byte, or
/// transport/protocol/device errors.
pub async fn set_cstr2<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    first: &str,
    second: &str,
    retry: RetryPolicy,
) -> Result<()> {
    if first.as_bytes().contains(&0) || second.as_bytes().contains(&0) {
        return Err(DetectiveXError::invalid_parameter(
            "value",
            "strings must not contain interior NUL bytes",
        ));
    }
    let mut payload =
        Vec::with_capacity(first.len().saturating_add(second.len()).saturating_add(2));
    payload.extend_from_slice(first.as_bytes());
    payload.push(0x00);
    payload.extend_from_slice(second.as_bytes());
    payload.push(0x00);
    set_bytes(transport, cmd, &payload, retry).await
}

/// Sends a binary USB command with arbitrary raw payload bytes (`4 + payload.len() B TX -> 2 B RX`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn set_bytes<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    payload: &[u8],
    retry: RetryPolicy,
) -> Result<()> {
    let tx = build_fs_frame(cmd, 2, payload);
    let rx = fs_dialog_with_retry(transport, &tx, 2, retry).await?;
    let _ = parse_status_reply(&rx, 2, cmd)?;
    Ok(())
}

/// Queries a single big-endian `u32` (`4 B TX -> 6 B RX`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_u32<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    retry: RetryPolicy,
) -> Result<u32> {
    let tx = build_fs_frame(cmd, 6, &[]);
    let rx = fs_dialog_with_retry(transport, &tx, 6, retry).await?;
    let body = parse_status_reply(&rx, 6, cmd)?;
    read_u32_be(body, 0)
}

/// Queries a single big-endian `u32` with one big-endian `u32` argument (`8 B TX -> 6 B RX`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_u32_with_arg<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    arg1: u32,
    retry: RetryPolicy,
) -> Result<u32> {
    let tx = build_fs_frame(cmd, 6, &arg1.to_be_bytes());
    let rx = fs_dialog_with_retry(transport, &tx, 6, retry).await?;
    let body = parse_status_reply(&rx, 6, cmd)?;
    read_u32_be(body, 0)
}

/// Queries a single big-endian `u32` with two big-endian `u32` arguments (`12 B TX -> 6 B RX`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_u32_with_args2<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    arg1: u32,
    arg2: u32,
    retry: RetryPolicy,
) -> Result<u32> {
    let mut payload = [0_u8; 8];
    payload[0..4].copy_from_slice(&arg1.to_be_bytes());
    payload[4..8].copy_from_slice(&arg2.to_be_bytes());
    let tx = build_fs_frame(cmd, 6, &payload);
    let rx = fs_dialog_with_retry(transport, &tx, 6, retry).await?;
    let body = parse_status_reply(&rx, 6, cmd)?;
    read_u32_be(body, 0)
}

/// Queries two big-endian `u32` words (`4 B TX -> 10 B RX`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_u32x2<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    retry: RetryPolicy,
) -> Result<(u32, u32)> {
    let tx = build_fs_frame(cmd, 10, &[]);
    let rx = fs_dialog_with_retry(transport, &tx, 10, retry).await?;
    let body = parse_status_reply(&rx, 10, cmd)?;
    Ok((read_u32_be(body, 0)?, read_u32_be(body, 4)?))
}

/// Queries three big-endian `u32` words (`4 B TX -> 14 B RX`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_u32x3<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    retry: RetryPolicy,
) -> Result<[u32; 3]> {
    let tx = build_fs_frame(cmd, 14, &[]);
    let rx = fs_dialog_with_retry(transport, &tx, 14, retry).await?;
    let body = parse_status_reply(&rx, 14, cmd)?;
    Ok([
        read_u32_be(body, 0)?,
        read_u32_be(body, 4)?,
        read_u32_be(body, 8)?,
    ])
}

/// Queries four big-endian `u32` words (`4 B TX -> 18 B RX`).
///
/// Used by `SHOW_FEATURES` (`0x039E`) and `SHOW_STATUS` (`0x0093`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_u32x4<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    retry: RetryPolicy,
) -> Result<[u32; 4]> {
    let tx = build_fs_frame(cmd, 18, &[]);
    let rx = fs_dialog_with_retry(transport, &tx, 18, retry).await?;
    let body = parse_status_reply(&rx, 18, cmd)?;
    Ok([
        read_u32_be(body, 0)?,
        read_u32_be(body, 4)?,
        read_u32_be(body, 8)?,
        read_u32_be(body, 12)?,
    ])
}

/// Queries a single signed big-endian `i32` (`4 B TX -> 6 B RX`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_i32<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    retry: RetryPolicy,
) -> Result<i32> {
    query_u32(transport, cmd, retry)
        .await
        .map(|raw| i32::from_be_bytes(raw.to_be_bytes()))
}

/// Queries a single big-endian IEEE-754 `f32` (`4 B TX -> 6 B RX`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_f32<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    retry: RetryPolicy,
) -> Result<f32> {
    query_u32(transport, cmd, retry).await.map(f32::from_bits)
}

/// Queries a single big-endian `f32` with one `u32` argument (`8 B TX -> 6 B RX`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_f32_with_arg<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    arg1: u32,
    retry: RetryPolicy,
) -> Result<f32> {
    query_u32_with_arg(transport, cmd, arg1, retry)
        .await
        .map(f32::from_bits)
}

/// Queries a single big-endian `f32` with two `u32` arguments (`12 B TX -> 6 B RX`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_f32_with_args2<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    arg1: u32,
    arg2: u32,
    retry: RetryPolicy,
) -> Result<f32> {
    query_u32_with_args2(transport, cmd, arg1, arg2, retry)
        .await
        .map(f32::from_bits)
}

/// Queries three big-endian `f32` values with one `u32` argument (`8 B TX -> 14 B RX`).
///
/// Used by `SHOW_LINE_IDENTIFIER` (`0x0146`), `SHOW_INTEGRAL_IDENTIFIER` (`0x0148`), and
/// `SHOW_RATIO_IDENTIFIER` (`0x0149`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_f32x3_with_arg<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    arg1: u32,
    retry: RetryPolicy,
) -> Result<[f32; 3]> {
    let tx = build_fs_frame(cmd, 14, &arg1.to_be_bytes());
    let rx = fs_dialog_with_retry(transport, &tx, 14, retry).await?;
    let body = parse_status_reply(&rx, 14, cmd)?;
    Ok([
        read_f32_be(body, 0)?,
        read_f32_be(body, 4)?,
        read_f32_be(body, 8)?,
    ])
}

/// Queries `payload_len` raw bytes via a Full-Speed bulk command dialog.
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `payload_len + 2 > u16::MAX`, or transport/protocol errors.
pub async fn query_bytes<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    payload_len: usize,
    retry: RetryPolicy,
) -> Result<Vec<u8>> {
    let rx_len_u16 = rx_len_with_status(payload_len)?;
    let rx_len = usize::from(rx_len_u16);
    let tx = build_fs_frame(cmd, rx_len_u16, &[]);
    let rx = fs_dialog_with_retry(transport, &tx, rx_len, retry).await?;
    let body = parse_status_reply(&rx, rx_len, cmd)?;
    slice_range(body, 0, payload_len).map(<[u8]>::to_vec)
}

/// Queries `payload_len` raw bytes with one `u32` argument via a Full-Speed bulk command dialog.
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `payload_len + 2 > u16::MAX`, or transport/protocol errors.
pub async fn query_bytes_with_arg<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    arg1: u32,
    payload_len: usize,
    retry: RetryPolicy,
) -> Result<Vec<u8>> {
    let rx_len_u16 = rx_len_with_status(payload_len)?;
    let rx_len = usize::from(rx_len_u16);
    let tx = build_fs_frame(cmd, rx_len_u16, &arg1.to_be_bytes());
    let rx = fs_dialog_with_retry(transport, &tx, rx_len, retry).await?;
    let body = parse_status_reply(&rx, rx_len, cmd)?;
    slice_range(body, 0, payload_len).map(<[u8]>::to_vec)
}

/// Queries `payload_len` raw bytes with a NUL-terminated string argument via a Full-Speed bulk
/// command dialog.
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `key` contains an interior NUL or `payload_len + 2 > u16::MAX`.
pub async fn query_bytes_with_cstr<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    key: &str,
    payload_len: usize,
    retry: RetryPolicy,
) -> Result<Vec<u8>> {
    if key.as_bytes().contains(&0) {
        return Err(DetectiveXError::invalid_parameter(
            "key",
            "string must not contain interior NUL bytes",
        ));
    }
    let rx_len_u16 = rx_len_with_status(payload_len)?;
    let rx_len = usize::from(rx_len_u16);
    let mut arg = Vec::with_capacity(key.len().saturating_add(1));
    arg.extend_from_slice(key.as_bytes());
    arg.push(0x00);
    let tx = build_fs_frame(cmd, rx_len_u16, &arg);
    let rx = fs_dialog_with_retry(transport, &tx, rx_len, retry).await?;
    let body = parse_status_reply(&rx, rx_len, cmd)?;
    slice_range(body, 0, payload_len).map(<[u8]>::to_vec)
}

/// Queries a NUL/whitespace-trimmed ASCII string via a Full-Speed bulk command dialog.
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_string<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    max_len: usize,
    retry: RetryPolicy,
) -> Result<String> {
    let raw = query_bytes(transport, cmd, max_len, retry).await?;
    Ok(parse_ascii_field(&raw))
}

/// Queries a NUL/whitespace-trimmed ASCII string with one `u32` argument.
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_string_with_arg<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    arg1: u32,
    max_len: usize,
    retry: RetryPolicy,
) -> Result<String> {
    let raw = query_bytes_with_arg(transport, cmd, arg1, max_len, retry).await?;
    Ok(parse_ascii_field(&raw))
}

/// Queries a NUL/whitespace-trimmed ASCII string with a NUL-terminated string key.
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_string_with_cstr<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    key: &str,
    max_len: usize,
    retry: RetryPolicy,
) -> Result<String> {
    let raw = query_bytes_with_cstr(transport, cmd, key, max_len, retry).await?;
    Ok(parse_ascii_field(&raw))
}

/// Queries the 196-byte [`CoolerStatus`] telemetry struct (`SHOW_VMON_BINARY 9`, `0x01CB`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_cooler_status<T: UsbTransport + ?Sized>(
    transport: &mut T,
    retry: RetryPolicy,
) -> Result<CoolerStatus> {
    let raw = query_bytes_with_arg(
        transport,
        opcodes::SHOW_VMON_BINARY,
        9,
        COOLER_STATUS_BYTES,
        retry,
    )
    .await?;
    CoolerStatus::from_bytes(&raw)
}

/// Queries the 94-byte [`Vmon3Status`] telemetry struct (`SHOW_VMON_BINARY 3`, `0x01CB`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_vmon3<T: UsbTransport + ?Sized>(
    transport: &mut T,
    retry: RetryPolicy,
) -> Result<Vmon3Status> {
    let raw = query_bytes_with_arg(
        transport,
        opcodes::SHOW_VMON_BINARY,
        3,
        VMON3_STATUS_BYTES,
        retry,
    )
    .await?;
    Vmon3Status::from_bytes(&raw)
}

/// Queries the 47-byte [`HprdsStatus`] telemetry struct (`SHOW_HPRDS_BINARY`, `0x01CC`).
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_hprds<T: UsbTransport + ?Sized>(
    transport: &mut T,
    index: u32,
    retry: RetryPolicy,
) -> Result<HprdsStatus> {
    let raw = query_bytes_with_arg(
        transport,
        opcodes::SHOW_HPRDS_BINARY,
        index,
        HPRDS_STATUS_BYTES,
        retry,
    )
    .await?;
    HprdsStatus::from_bytes(&raw)
}

/// Sends a single hardware gate-mode command (`0x00EF` / `0x00F0` / `0x00F1` / `0x0116`).
///
/// Emits strictly one Full-Speed binary command frame.
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn set_gate<T: UsbTransport + ?Sized>(
    transport: &mut T,
    mode: GateMode,
    retry: RetryPolicy,
) -> Result<()> {
    usb_cmd(transport, mode.to_opcode(), retry).await
}

/// Queries the active gate mode via `SHOW_GATE` (`0x00F2`) and parses the wire string.
///
/// # Errors
/// Returns transport, protocol, or [`DetectiveXError::CommandRejected`] errors.
pub async fn query_gate<T: UsbTransport + ?Sized>(
    transport: &mut T,
    retry: RetryPolicy,
) -> Result<GateMode> {
    let raw = query_string(transport, opcodes::SHOW_GATE, 0x80, retry).await?;
    GateMode::from_wire_str(&raw)
}

/// Queries the current operating mode (`SHOW_MODE`, `0x0083`) non-destructively.
///
/// # Errors
/// Returns transport, protocol (if the returned mode code is not `0..=2`), or device errors.
pub async fn query_operating_mode<T: UsbTransport + ?Sized>(
    transport: &mut T,
    retry: RetryPolicy,
) -> Result<AcquisitionMode> {
    let raw = query_u32(transport, opcodes::SHOW_MODE, retry).await?;
    match raw {
        0 => Ok(AcquisitionMode::Pha),
        1 => Ok(AcquisitionMode::Sample),
        2 => Ok(AcquisitionMode::List),
        _ => Err(DetectiveXError::Protocol(format!(
            "unrecognized SHOW_MODE (0x0083) code: {raw}"
        ))),
    }
}

/// Executes a Full-Speed `QueryData(cmd, start, count)` transfer (used with `0x00BB` on
/// original `Detective` `PID 0x0010` and `0x0126` for raw flash pages).
///
/// Sends `12` bytes `[cmd_le16, (count * 4 + 4)_le16, start_be32, count_be32]` and reads
/// `count * 4 + 4` bytes `[mac, mic, pad2, data...]`. Supports both normal 32-bit LE words
/// (`mac == 0 && mic == 0`) and packed 16-bit + bit-15 ROI words (`mac == 0 && mic == 1`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `count > 0x2000`, or transport/protocol/device errors.
pub async fn query_data_fs<T: UsbTransport + ?Sized>(
    transport: &mut T,
    cmd: u16,
    start: u32,
    count: usize,
    retry: RetryPolicy,
) -> Result<Vec<u32>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if count > MAX_QUERY_DATA_FS_CHANNELS {
        return Err(DetectiveXError::invalid_parameter(
            "count",
            format!("QueryData FS transfer exceeds {MAX_QUERY_DATA_FS_CHANNELS} words: {count}"),
        ));
    }

    let rx_len = count.saturating_mul(4).saturating_add(4);
    let rx_len_u16 = u16::try_from(rx_len).map_err(|_err| {
        DetectiveXError::invalid_parameter(
            "count",
            format!("QueryData FS length overflow: {rx_len}"),
        )
    })?;
    let count_u32 = u32::try_from(count).map_err(|_err| {
        DetectiveXError::invalid_parameter("count", format!("QueryData FS count overflow: {count}"))
    })?;
    let mut payload = [0_u8; 8];
    payload[0..4].copy_from_slice(&start.to_be_bytes());
    payload[4..8].copy_from_slice(&count_u32.to_be_bytes());
    let tx = build_fs_frame(cmd, rx_len_u16, &payload);

    let rx = fs_dialog_with_retry(transport, &tx, rx_len, retry).await?;
    let Some(([mac, mic, _, _], data)) =
        rx.split_first_chunk::<4>().map(|(&hdr, data)| (hdr, data))
    else {
        return Err(DetectiveXError::Protocol(format!(
            "QueryData (0x{cmd:04X}) reply too short: {} bytes",
            rx.len()
        )));
    };
    if mac != 0 {
        return Err(DetectiveXError::CommandRejected {
            macro_code: mac,
            micro_code: mic,
        });
    }

    if mic == 1 {
        decode_query_data_fs_packed16(cmd, count, data)
    } else {
        decode_query_data_fs_u32(cmd, count, data)
    }
}

fn decode_query_data_fs_packed16(cmd: u16, count: usize, data: &[u8]) -> Result<Vec<u32>> {
    let needed = count.saturating_mul(2);
    let Some(packed_slice) = data.get(..needed) else {
        return Err(DetectiveXError::Protocol(format!(
            "QueryData (0x{cmd:04X}) packed 16-bit reply truncated: got {} bytes, need {needed}",
            data.len()
        )));
    };
    let mut words = Vec::with_capacity(count);
    for chunk in packed_slice.chunks_exact(2) {
        if let &[b0, b1] = chunk {
            let raw16 = u16::from_le_bytes([b0, b1]);
            let mut word = u32::from(raw16 & 0x7FFF);
            if (raw16 & 0x4000) != 0 {
                word |= 0x7FFF_8000;
            }
            if (raw16 & 0x8000) != 0 {
                word |= crate::types::ROI_BIT;
            }
            words.push(word);
        }
    }
    Ok(words)
}

fn decode_query_data_fs_u32(cmd: u16, count: usize, data: &[u8]) -> Result<Vec<u32>> {
    let needed = count.saturating_mul(4);
    let Some(word_slice) = data.get(..needed) else {
        return Err(DetectiveXError::Protocol(format!(
            "QueryData (0x{cmd:04X}) 32-bit reply truncated: got {} bytes, need {needed}",
            data.len()
        )));
    };
    let mut words = Vec::with_capacity(count);
    for chunk in word_slice.chunks_exact(4) {
        if let &[b0, b1, b2, b3] = chunk {
            words.push(u32::from_le_bytes([b0, b1, b2, b3]));
        }
    }
    Ok(words)
}

/// Executes a High-Speed `QueryDataFast32(start, words)` bulk transfer.
///
/// Sends 8 little-endian bytes `[start_le32, words_le32]` (prefixed with `dev_seg = 1` on
/// `Detective-X` transports) and decodes returned little-endian `u32` words.
///
/// # Errors
/// Returns [`DetectiveXError::UnsupportedFeature`] on `Detective` (`PID 0x0010`),
/// [`DetectiveXError::InvalidParameter`] if `words > 0x3FFF`, or transport/protocol errors.
pub async fn query_data_fast32<T: UsbTransport + ?Sized>(
    transport: &mut T,
    start: u32,
    words: usize,
    retry: RetryPolicy,
) -> Result<Vec<u32>> {
    let variant = transport.variant();
    if !variant.uses_high_speed_get_data() {
        return Err(DetectiveXError::UnsupportedFeature {
            model: variant.model_name(),
            feature: "High-Speed QueryDataFast32",
        });
    }
    if words == 0 {
        return Ok(Vec::new());
    }
    if words > MAX_QUERY_DATA_FAST32_WORDS {
        return Err(DetectiveXError::invalid_parameter(
            "words",
            format!("QueryDataFast32 exceeds {MAX_QUERY_DATA_FAST32_WORDS} words: {words}"),
        ));
    }
    let words_u32 = u32::try_from(words).map_err(|_err| {
        DetectiveXError::invalid_parameter("words", format!("QueryDataFast32 overflow: {words}"))
    })?;

    let mut req = [0_u8; 8];
    req[0..4].copy_from_slice(&start.to_le_bytes());
    req[4..8].copy_from_slice(&words_u32.to_le_bytes());
    let max_rx_len = words.saturating_mul(4);
    let rx = hs_dialog_with_retry(transport, &req, max_rx_len, retry).await?;

    let aligned_bytes = rx.len() & !3;
    let mut out = Vec::with_capacity(aligned_bytes / 4);
    for chunk in rx.get(..aligned_bytes).unwrap_or_default().chunks_exact(4) {
        if let &[b0, b1, b2, b3] = chunk {
            out.push(u32::from_le_bytes([b0, b1, b2, b3]));
        }
    }
    Ok(out)
}

/// Executes a High-Speed `QueryDataFast16(start, words16)` bulk transfer, sending 8 little-endian
/// bytes `[start_le32, words16_le32]` and returning the raw received bytes.
///
/// # Errors
/// Returns [`DetectiveXError::UnsupportedFeature`] on `Detective` (`PID 0x0010`),
/// [`DetectiveXError::InvalidParameter`] if `words16 > 0x7FFF`, or transport/protocol errors.
pub async fn query_data_fast16<T: UsbTransport + ?Sized>(
    transport: &mut T,
    start: u32,
    words16: usize,
    retry: RetryPolicy,
) -> Result<Vec<u8>> {
    let variant = transport.variant();
    if !variant.uses_high_speed_get_data() {
        return Err(DetectiveXError::UnsupportedFeature {
            model: variant.model_name(),
            feature: "High-Speed QueryDataFast16",
        });
    }
    if words16 == 0 {
        return Ok(Vec::new());
    }
    if words16 > MAX_QUERY_DATA_FAST16_WORDS {
        return Err(DetectiveXError::invalid_parameter(
            "words16",
            format!(
                "QueryDataFast16 exceeds {MAX_QUERY_DATA_FAST16_WORDS} 16-bit words: {words16}"
            ),
        ));
    }
    let words16_u32 = u32::try_from(words16).map_err(|_err| {
        DetectiveXError::invalid_parameter(
            "words16",
            format!("QueryDataFast16 overflow: {words16}"),
        )
    })?;

    let mut req = [0_u8; 8];
    req[0..4].copy_from_slice(&start.to_le_bytes());
    req[4..8].copy_from_slice(&words16_u32.to_le_bytes());
    let max_rx_len = words16.saturating_mul(2);
    hs_dialog_with_retry(transport, &req, max_rx_len, retry).await
}

// ============================================================================
// Exact Unit Conversions & Per-Variant Bounds Validation (§2.6)
// ============================================================================

fn f64_to_u64_saturating(val: f64) -> u64 {
    if val.is_nan() || val <= 0.0_f64 {
        return 0_u64;
    }
    let bits = val.to_bits();
    let biased_exp = (bits >> 52_u32) & 0x7FF_u64;
    if biased_exp < 1023_u64 {
        return 0_u64;
    }
    let exp = biased_exp.saturating_sub(1023_u64);
    if exp >= 64_u64 {
        return u64::MAX;
    }
    let mantissa = (bits & 0x000F_FFFF_FFFF_FFFF_u64) | (1_u64 << 52_u32);
    if exp >= 52_u64 {
        mantissa << u32::try_from(exp.saturating_sub(52_u64)).unwrap_or(0)
    } else {
        mantissa >> u32::try_from(52_u64.saturating_sub(exp)).unwrap_or(0)
    }
}

fn f64_to_u32_saturating(val: f64) -> u32 {
    u32::try_from(f64_to_u64_saturating(val)).unwrap_or(u32::MAX)
}

/// Quantizes `requested` onto `[min, max]` with discrete `step`, returning `(index, RoundedOutcome)`.
///
/// Flags `rounded = true` when `|applied - requested| > 0.01 * step`.
fn quantize_stepped(
    name: &'static str,
    requested: f64,
    min: f64,
    max: f64,
    step: f64,
    max_idx: u32,
) -> Result<(u32, RoundedOutcome<f64>)> {
    if !requested.is_finite() {
        return Err(DetectiveXError::invalid_parameter(name, "must be finite"));
    }
    let tol = step * 1e-6_f64;
    if requested < min - tol || requested > max + tol {
        return Err(DetectiveXError::invalid_parameter(
            name,
            format!("must be in {min}..={max}, got {requested}"),
        ));
    }
    let clamped = requested.clamp(min, max);
    let raw_idx = ((clamped - min) / step).round();
    let idx = f64_to_u32_saturating(raw_idx.clamp(0.0_f64, f64::from(max_idx)));
    let applied = f64::mul_add(f64::from(idx), step, min);
    let rounded = (applied - requested).abs() > 0.01_f64 * step;
    Ok((idx, RoundedOutcome::new(requested, applied, rounded)))
}

/// Validates and quantizes fine gain (`SET_GAIN_FINE` `0x0036`) using step `1 / 196608` and
/// lower bound `min_raw` (default [`DEFAULT_FINE_GAIN_MIN_RAW`] = `88_437` ≈ `0.45`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `gain` is non-finite or outside `[min_raw/196608, 1.0]`.
pub fn encode_fine_gain(gain: f64, min_raw: u32) -> Result<(u32, RoundedOutcome<f64>)> {
    let min_raw = min_raw.min(FINE_GAIN_MAX_RAW);
    let min_val = f64::from(min_raw) * FINE_GAIN_STEP;
    if !gain.is_finite() {
        return Err(DetectiveXError::invalid_parameter(
            "fine_gain",
            "must be finite",
        ));
    }
    // Allow callers requesting exactly 1.0 (which rounds down by 1 LSB to 196607/196608).
    if gain < FINE_GAIN_STEP.mul_add(-0.5_f64, min_val)
        || gain > FINE_GAIN_STEP.mul_add(0.5_f64, 1.0_f64)
    {
        return Err(DetectiveXError::invalid_parameter(
            "fine_gain",
            format!("must be in {min_val:.6}..=1.0, got {gain}"),
        ));
    }
    let raw = f64_to_u32_saturating(
        (gain / FINE_GAIN_STEP)
            .round()
            .clamp(f64::from(min_raw), f64::from(FINE_GAIN_MAX_RAW)),
    );
    let applied = decode_fine_gain(raw);
    let rounded = (applied - gain).abs() > 0.01_f64 * FINE_GAIN_STEP;
    Ok((raw, RoundedOutcome::new(gain, applied, rounded)))
}

/// Decodes a raw `SHOW_GAIN_FINE` (`0x0071`) code into the linear fine-gain factor.
#[must_use]
pub fn decode_fine_gain(raw: u32) -> f64 {
    f64::from(raw) * FINE_GAIN_STEP
}

/// Validates a discrete coarse-gain multiplier (`1, 2, 4, 8, 16, 32`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `gain` is not one of [`VALID_COARSE_GAINS`].
pub fn validate_coarse_gain(gain: u32) -> Result<u32> {
    if VALID_COARSE_GAINS.contains(&gain) {
        Ok(gain)
    } else {
        Err(DetectiveXError::invalid_parameter(
            "coarse_gain",
            format!("must be one of {VALID_COARSE_GAINS:?}, got {gain}"),
        ))
    }
}

/// Validates a discrete conversion-gain channel count (`512, 1024, 2048, 4096, 8192, 16384`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `channels` is not one of [`VALID_CONVERSION_GAINS`].
pub fn validate_conversion_gain(channels: u32) -> Result<u32> {
    if VALID_CONVERSION_GAINS.contains(&channels) {
        Ok(channels)
    } else {
        Err(DetectiveXError::invalid_parameter(
            "conversion_gain",
            format!("must be one of {VALID_CONVERSION_GAINS:?}, got {channels}"),
        ))
    }
}

/// Validates an HV target setpoint in volts (`0..=5000` V).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `volts > 5000`.
pub fn validate_hv_target_volts(volts: u32) -> Result<u32> {
    if volts <= MAX_HV_TARGET_VOLTS {
        Ok(volts)
    } else {
        Err(DetectiveXError::invalid_parameter(
            "hv_target_volts",
            format!("must be in 0..={MAX_HV_TARGET_VOLTS}, got {volts}"),
        ))
    }
}

/// Returns the minimum allowed shaping rise time in microseconds for `variant` and `version`.
///
/// Returns `3.2 us` for `IDM-200` with `version[3] == 'M'`, and `0.8 us` for all other
/// Detective-family units (per §1.3 #8).
#[must_use]
pub fn shaping_risetime_min_us(variant: DetectiveUsbVariant, version: Option<&str>) -> f64 {
    if variant == DetectiveUsbVariant::Idm200 {
        if let Some(ver) = version {
            if ver.as_bytes().get(3) == Some(&b'M') {
                return 3.2;
            }
        }
    }
    0.8
}

/// Validates and encodes a trapezoidal shaping rise time in microseconds (`SET_SHAPING_RISETIME`
/// `0x004B`, step `0.2 us`, max `23.0 us`, wire code `4..=115` or `16..=115` for `IDM-200` `'M'`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `rise_time_us` is non-finite or outside the
/// variant's valid range.
pub fn encode_shaping_risetime_us(
    rise_time_us: f64,
    variant: DetectiveUsbVariant,
    version: Option<&str>,
) -> Result<(u32, RoundedOutcome<f64>)> {
    let min_us = shaping_risetime_min_us(variant, version);
    let min_raw: u32 = if (min_us - 3.2).abs() < 1e-6 { 16 } else { 4 };
    let max_raw: u32 = 115;
    let max_idx = max_raw.saturating_sub(min_raw);
    let (idx, outcome) = quantize_stepped(
        "shaping_risetime_us",
        rise_time_us,
        min_us,
        23.0,
        0.2,
        max_idx,
    )?;
    let raw = min_raw.saturating_add(idx);
    let applied = decode_shaping_risetime_us(raw);
    Ok((
        raw,
        RoundedOutcome::new(outcome.requested, applied, outcome.rounded),
    ))
}

/// Decodes a raw `SHOW_SHAPING_RISETIME` (`0x008F`) wire code into microseconds.
#[must_use]
pub fn decode_shaping_risetime_us(raw: u32) -> f64 {
    (f64::from(raw) * 0.2 * 10.0).round() / 10.0
}

/// Validates and encodes a trapezoidal shaping flat-top duration in microseconds
/// (`SET_SHAPING_FLATTOP` `0x004A`, `0.3..=2.4 us`, step `0.1 us`, wire code `3..=24`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `flattop_us` is non-finite or outside `0.3..=2.4`.
pub fn encode_shaping_flattop_us(flattop_us: f64) -> Result<(u32, RoundedOutcome<f64>)> {
    let (idx, outcome) = quantize_stepped("shaping_flattop_us", flattop_us, 0.3, 2.4, 0.1, 21)?;
    let raw = idx.saturating_add(3);
    let applied = decode_shaping_flattop_us(raw);
    Ok((
        raw,
        RoundedOutcome::new(outcome.requested, applied, outcome.rounded),
    ))
}

/// Decodes a raw `SHOW_SHAPING_FLATTOP` (`0x008E`) wire code into microseconds.
#[must_use]
pub fn decode_shaping_flattop_us(raw: u32) -> f64 {
    (f64::from(raw) * 0.1 * 10.0).round() / 10.0
}

/// Validates and encodes a flat-top / all correction factor (`SET_CORRECTION_FLATTOP` `0x0029`,
/// `-1.0..=0.9921875`, step `1/128 = 0.0078125`, wire index `0..=255`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `correction` is non-finite or outside `-1.0..=0.9921875`.
pub fn encode_flattop_correction(correction: f64) -> Result<(u32, RoundedOutcome<f64>)> {
    quantize_stepped(
        "flattop_correction",
        correction,
        -1.0,
        0.992_187_5,
        1.0 / 128.0,
        255,
    )
}

/// Decodes a `SHOW_CORRECTION_FLATTOP` (`0x0064`) wire word per §2.6
/// (`(raw as i32) as f64 * 0.0078125`).
#[must_use]
pub fn decode_flattop_correction(raw: u32) -> f64 {
    f64::from(i32::from_be_bytes(raw.to_be_bytes())) * (1.0 / 128.0)
}

/// Validates and encodes charge-collection delay in microseconds (`SET_DELAY_COLLECTION` `0x0030`,
/// `0.2..=6.3 us`, step `0.1 us`, wire code `2..=63`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `delay_us` is non-finite or outside `0.2..=6.3`.
pub fn encode_collection_delay_us(delay_us: f64) -> Result<(u32, RoundedOutcome<f64>)> {
    let (idx, outcome) = quantize_stepped("collection_delay_us", delay_us, 0.2, 6.3, 0.1, 61)?;
    let raw = idx.saturating_add(2);
    let applied = decode_collection_delay_us(raw);
    Ok((
        raw,
        RoundedOutcome::new(outcome.requested, applied, outcome.rounded),
    ))
}

/// Decodes a raw `SHOW_DELAY_COLLECTION` (`0x006B`) wire code into microseconds.
#[must_use]
pub fn decode_collection_delay_us(raw: u32) -> f64 {
    (f64::from(raw) * 0.1 * 10.0).round() / 10.0
}

/// Validates and encodes a manual baseline-restorer time constant (`SET_BLRESTORE` `0x0027`,
/// `10.0..=100.0`, step `1.0`) using the wire exponential formula:
///
/// `raw = floor((1.0 - exp(-0.1 / verified_tc)) * 2048.0 + 0.5)`.
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `tc` is non-finite or outside `10.0..=100.0`.
pub fn encode_blrestore(tc: f64) -> Result<(u32, RoundedOutcome<f64>)> {
    let (_idx, outcome) = quantize_stepped("blrestore_tc", tc, 10.0, 100.0, 1.0, 90)?;
    let raw = f64_to_u32_saturating(
        (1.0_f64 - (-0.1_f64 / outcome.applied).exp())
            .mul_add(2048.0_f64, 0.5_f64)
            .floor(),
    );
    Ok((raw, outcome))
}

/// Decodes a raw `SHOW_BLRESTORE` (`0x0060`) wire code back to the BLR time constant
/// (`floor((0.1 / -ln(1.0 - raw / 2048.0)) + 0.5)`).
///
/// # Errors
/// Returns [`DetectiveXError::Protocol`] if `raw == 0 || raw >= 2048` (outside the domain of `ln`).
pub fn decode_blrestore(raw: u32) -> Result<f64> {
    if raw == 0 || raw >= 2048 {
        return Err(DetectiveXError::Protocol(format!(
            "SHOW_BLRESTORE raw value out of valid domain (1..2048): {raw}"
        )));
    }
    let ratio = 1.0_f64 - f64::from(raw) / 2048.0_f64;
    let tc = (0.1 / -ratio.ln() + 0.5).floor();
    Ok(tc)
}

/// Validates and encodes manual cooler drive voltage (`SET_VOLTAGE_COOLER` `0x01A7`, `0.0..=12.5 V`
/// -> `0..=12_500` mV).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `volts` is non-finite or outside `0.0..=12.5`.
pub fn encode_cooler_drive_volts(volts: f64) -> Result<(u32, RoundedOutcome<f64>)> {
    if !volts.is_finite() {
        return Err(DetectiveXError::invalid_parameter(
            "cooler_drive_volts",
            "must be finite",
        ));
    }
    if !(0.0_f64..=12.5_f64).contains(&volts) {
        return Err(DetectiveXError::invalid_parameter(
            "cooler_drive_volts",
            format!("must be in 0.0..=12.5 V, got {volts}"),
        ));
    }
    let mv = f64_to_u32_saturating((volts * 1_000.0_f64).trunc()).min(12_500);
    let applied = f64::from(mv) / 1_000.0_f64;
    let rounded = (applied - volts).abs() > 1e-6_f64;
    Ok((mv, RoundedOutcome::new(volts, applied, rounded)))
}

/// Validates and encodes an auxiliary discriminator threshold (`SET_AUX_THRESHOLD` `0x01B2`,
/// `0.0..=4.98046875`, step `5/256 = 0.01953125`, wire code `0..=255`).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `volts` is non-finite or outside `0.0..=4.98046875`.
pub fn encode_aux_threshold(volts: f64) -> Result<(u32, RoundedOutcome<f64>)> {
    quantize_stepped(
        "aux_threshold",
        volts,
        0.0,
        255.0 * (5.0 / 256.0),
        5.0 / 256.0,
        255,
    )
}

/// Decodes a raw `SHOW_AUX_THRESHOLD` (`0x01B3`) wire code (`raw * 5/256`).
#[must_use]
pub fn decode_aux_threshold(raw: u32) -> f64 {
    f64::from(raw) * (5.0 / 256.0)
}

/// Converts a [`Duration`] into hardware `20 ms` timer ticks (`50 ticks/s`), reporting whether
/// rounding occurred.
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if the rounded tick count exceeds `u32::MAX`.
pub fn duration_to_ticks(duration: Duration) -> Result<(u32, RoundedOutcome<Duration>)> {
    let total_ns = duration.as_nanos();
    let tick_ns: u128 = u128::from(TIMER_TICK_MS) * 1_000_000;
    let rounded_ticks = total_ns
        .saturating_add(tick_ns.checked_div(2).unwrap_or(0))
        .checked_div(tick_ns)
        .unwrap_or(0);
    let ticks = u32::try_from(rounded_ticks).map_err(|_err| {
        DetectiveXError::invalid_parameter(
            "duration",
            format!("duration {duration:?} exceeds 32-bit 20 ms tick limit"),
        )
    })?;
    let applied = ticks_to_duration(ticks);
    let rounded = applied != duration;
    Ok((ticks, RoundedOutcome::new(duration, applied, rounded)))
}

/// Converts hardware `20 ms` timer ticks (`50 ticks/s`) into a [`Duration`].
#[must_use]
pub const fn ticks_to_duration(ticks: u32) -> Duration {
    Duration::from_millis((ticks as u64) * TIMER_TICK_MS)
}

/// Validates an LLD or ULD discriminator channel against the active `conversion_gain`.
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `conversion_gain == 0` or `channel >= conversion_gain`.
pub fn validate_discriminator_channel(
    name: &'static str,
    channel: u32,
    conversion_gain: u32,
) -> Result<u32> {
    if conversion_gain == 0 || channel >= conversion_gain {
        return Err(DetectiveXError::invalid_parameter(
            name,
            format!("channel {channel} must be < conversion_gain ({conversion_gain})"),
        ));
    }
    Ok(channel)
}

/// Validates a raw 24-bit signed Sample/InSight threshold (`-8_388_608..=8_388_607`, §2.6).
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `raw` is outside `-8_388_608..=8_388_607`.
pub fn validate_sample_threshold_raw(raw: i32) -> Result<i32> {
    if (-0x0080_0000..=0x007F_FFFF).contains(&raw) {
        Ok(raw)
    } else {
        Err(DetectiveXError::invalid_parameter(
            "sample_threshold",
            format!("must be in -8388608..=8388607, got {raw}"),
        ))
    }
}

/// Validates gain/zero stabilizer window `(center, width)` against `conversion_gain`.
///
/// # Errors
/// Returns [`DetectiveXError::InvalidParameter`] if `center >= conversion_gain`, `width == 0`, or
/// `width > conversion_gain`.
pub fn validate_stabilizer_window(center: u16, width: u16, conversion_gain: u32) -> Result<()> {
    if conversion_gain == 0 || u32::from(center) >= conversion_gain {
        return Err(DetectiveXError::invalid_parameter(
            "center_channel",
            format!("center {center} must be < conversion_gain ({conversion_gain})"),
        ));
    }
    if width == 0 || u32::from(width) > conversion_gain {
        return Err(DetectiveXError::invalid_parameter(
            "width_channels",
            format!("width {width} must be in 1..={conversion_gain}"),
        ));
    }
    Ok(())
}

/// Validates a `SHOW_CRM` (`0x0066`) channel index for `variant`.
///
/// Index `3` is supported only on [`DetectiveUsbVariant::DetectiveX`] and
/// [`DetectiveUsbVariant::DetectiveXBoard`] (§2.3, §2.7.4).
///
/// # Errors
/// Returns [`DetectiveXError::UnsupportedFeature`] for index `3` on legacy variants, or
/// [`DetectiveXError::InvalidParameter`] for index `> 3`.
pub fn validate_crm_index(variant: DetectiveUsbVariant, index: u32) -> Result<u32> {
    match index {
        0..=2 => Ok(index),
        3 => {
            if matches!(
                variant,
                DetectiveUsbVariant::DetectiveX | DetectiveUsbVariant::DetectiveXBoard
            ) {
                Ok(3)
            } else {
                Err(DetectiveXError::UnsupportedFeature {
                    model: variant.model_name(),
                    feature: "SHOW_CRM index 3",
                })
            }
        }
        _ => Err(DetectiveXError::invalid_parameter(
            "crm_index",
            format!("must be in 0..=3, got {index}"),
        )),
    }
}

/// Augments `mask` with `MIOFEAT_PINGPONG` (`bit 120` in word 3) for High-Speed variants and
/// original `Detective` firmware `>= 305`.
pub fn augment_pingpong_feature(
    mask: &mut [u32; 4],
    variant: DetectiveUsbVariant,
    version: Option<&str>,
) {
    if variant.uses_high_speed_get_data() {
        mask[3] |= MIOFEAT_PINGPONG_W3_BIT;
    } else if let Some(ver) = version {
        if is_detective_pingpong_version(ver) {
            mask[3] |= MIOFEAT_PINGPONG_W3_BIT;
        }
    }
}

/// Computes the fallback 128-bit `SHOW_FEATURES` mask used when `SHOW_FEATURES` (`0x039E`)
/// is unsupported by older firmware.
#[must_use]
pub fn fallback_feature_mask(
    variant: DetectiveUsbVariant,
    in_mca_mode: bool,
    has_id_reports: bool,
    has_adv_stored_spectra: bool,
    version: Option<&str>,
) -> [u32; 4] {
    let mut w0: u32 = 0x0039_1927;
    let w1: u32 = 0x408A_400C;
    let mut w2: u32 = 0x03A0_1500;
    let mut w3: u32 = 0x0004_3E09;

    if has_id_reports {
        w3 |= MIOFEAT_IDREPORTS_W3_BIT;
    }
    if in_mca_mode {
        w0 |= MIOFEAT_MANPZ_W0_BIT;
        w3 &= 0xFFFF_C5FF;
    }
    if has_adv_stored_spectra {
        w2 |= MIOFEAT_ADVSTOREDSPECTRA_W2_BIT;
    }
    let mut mask = [w0, w1, w2, w3];
    augment_pingpong_feature(&mut mask, variant, version);
    mask
}

/// Checks `Detective` (`PID 0x0010`) firmware version string for `MIOFEAT_PINGPONG` support:
/// `buf[0..3] == "DET"`, `buf[3] != 0`, `buf[4] == '-'`, and `atoi(&buf[5]) >= 305`.
fn is_detective_pingpong_version(version: &str) -> bool {
    let bytes = version.as_bytes();
    if bytes.get(0..3) != Some(b"DET")
        || bytes.get(3).copied().unwrap_or(0) == 0
        || bytes.get(4).copied() != Some(b'-')
    {
        return false;
    }
    let tail = bytes.get(5..).unwrap_or_default();
    let digits_end = tail.iter().take_while(|byte| byte.is_ascii_digit()).count();
    if digits_end == 0 {
        return false;
    }
    tail.get(..digits_end)
        .and_then(|digits| std::str::from_utf8(digits).ok())
        .and_then(|num_str| num_str.parse::<u32>().ok())
        .is_some_and(|num| num >= 305)
}

// ============================================================================
// Internal Byte-Parsing Helpers
// ============================================================================

fn rx_len_with_status(payload_len: usize) -> Result<u16> {
    let total = payload_len.checked_add(2).ok_or_else(|| {
        DetectiveXError::invalid_parameter("payload_len", "reply length overflow")
    })?;
    u16::try_from(total).map_err(|_err| {
        DetectiveXError::invalid_parameter(
            "payload_len",
            format!("payload_len ({payload_len}) + 2 exceeds u16::MAX"),
        )
    })
}

fn read_byte(buf: &[u8], offset: usize) -> Result<u8> {
    buf.get(offset).copied().ok_or_else(|| {
        DetectiveXError::Protocol(format!(
            "buffer too short at offset {offset} (len {})",
            buf.len()
        ))
    })
}

fn slice_range(buf: &[u8], start: usize, end: usize) -> Result<&[u8]> {
    buf.get(start..end).ok_or_else(|| {
        DetectiveXError::Protocol(format!(
            "buffer too short for range {start}..{end} (len {})",
            buf.len()
        ))
    })
}

fn read_u16_be(buf: &[u8], offset: usize) -> Result<u16> {
    let end = offset.saturating_add(2);
    let chunk: [u8; 2] = slice_range(buf, offset, end)?
        .try_into()
        .map_err(|_err| DetectiveXError::Protocol("u16 slice length mismatch".to_owned()))?;
    Ok(u16::from_be_bytes(chunk))
}

fn read_i16_be(buf: &[u8], offset: usize) -> Result<i16> {
    let end = offset.saturating_add(2);
    let chunk: [u8; 2] = slice_range(buf, offset, end)?
        .try_into()
        .map_err(|_err| DetectiveXError::Protocol("i16 slice length mismatch".to_owned()))?;
    Ok(i16::from_be_bytes(chunk))
}

fn read_u32_be(buf: &[u8], offset: usize) -> Result<u32> {
    let end = offset.saturating_add(4);
    let chunk: [u8; 4] = slice_range(buf, offset, end)?
        .try_into()
        .map_err(|_err| DetectiveXError::Protocol("u32 slice length mismatch".to_owned()))?;
    Ok(u32::from_be_bytes(chunk))
}

fn read_i32_be(buf: &[u8], offset: usize) -> Result<i32> {
    let end = offset.saturating_add(4);
    let chunk: [u8; 4] = slice_range(buf, offset, end)?
        .try_into()
        .map_err(|_err| DetectiveXError::Protocol("i32 slice length mismatch".to_owned()))?;
    Ok(i32::from_be_bytes(chunk))
}

fn read_milli_i32_be(buf: &[u8], offset: usize) -> Result<f64> {
    Ok(f64::from(read_i32_be(buf, offset)?) * 0.001)
}

fn read_f32_be(buf: &[u8], offset: usize) -> Result<f32> {
    Ok(f32::from_bits(read_u32_be(buf, offset)?))
}

fn parse_ascii_field(raw: &[u8]) -> String {
    let end = raw.iter().position(|&byte| byte == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(raw.get(..end).unwrap_or_default())
        .trim()
        .to_owned()
}

fn parse_printable_ascii(raw: &[u8]) -> String {
    let end = raw
        .iter()
        .position(|&byte| !(0x20..=0x7E).contains(&byte))
        .unwrap_or(raw.len());
    String::from_utf8_lossy(raw.get(..end).unwrap_or_default())
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use std::collections::{HashSet, VecDeque};

    use super::*;
    use crate::transport::{
        BoxFuture, MockUsbTransport, UsbExchangeKind, default_cooler_status_bytes,
        default_hprds_bytes, default_vmon3_bytes,
    };

    struct Packed16Transport;

    impl UsbTransport for Packed16Transport {
        fn fs_dialog<'transport>(
            &'transport mut self,
            _tx: &'transport [u8],
            _expected_rx_len: usize,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            // mac=0, mic=1 (packed signed 15-bit + bit-15 ROI), pad2, then 4 LE u16 words:
            //   positive (< 0x4000), positive + ROI, negative 15-bit (0x7FFF -> 0x7FFF_FFFF),
            //   negative + ROI (0xFFFF -> 0xFFFF_FFFF).
            let mut rx = vec![0x00, 0x01, 0x00, 0x00];
            rx.extend_from_slice(&100_u16.to_le_bytes());
            rx.extend_from_slice(&(0x00C8_u16 | 0x8000_u16).to_le_bytes());
            rx.extend_from_slice(&0x7FFF_u16.to_le_bytes());
            rx.extend_from_slice(&0xFFFF_u16.to_le_bytes());
            Box::pin(async move { Ok(rx) })
        }

        fn hs_dialog<'transport>(
            &'transport mut self,
            _tx: &'transport [u8],
            _max: usize,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            Box::pin(async { Err(DetectiveXError::Protocol("unused".to_owned())) })
        }

        fn raw_fs_read(&mut self, _max: usize) -> BoxFuture<'_, Result<Vec<u8>>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn raw_fs_write<'transport>(
            &'transport mut self,
            _tx: &'transport [u8],
        ) -> BoxFuture<'transport, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn serial_number(&self) -> Option<&str> {
            Some("P16")
        }

        fn variant(&self) -> DetectiveUsbVariant {
            DetectiveUsbVariant::Detective
        }
    }

    struct TimeoutOnFirstRead {
        reads: usize,
    }

    impl UsbTransport for TimeoutOnFirstRead {
        fn fs_dialog<'transport>(
            &'transport mut self,
            _tx: &'transport [u8],
            _len: usize,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            Box::pin(async { Ok(vec![0, 0]) })
        }

        fn hs_dialog<'transport>(
            &'transport mut self,
            _tx: &'transport [u8],
            _max: usize,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn raw_fs_read(&mut self, _max: usize) -> BoxFuture<'_, Result<Vec<u8>>> {
            self.reads = self.reads.saturating_add(1);
            let call = self.reads;
            Box::pin(async move {
                if call == 1 {
                    Err(DetectiveXError::Timeout(Duration::from_millis(10)))
                } else {
                    // Attempt 1 expects length 0xFE
                    let mut rx = vec![0x00; 0xFE];
                    if let Some(ver_slice) = rx.get_mut(2..10) {
                        ver_slice.copy_from_slice(b"DETX-410");
                    }
                    Ok(rx)
                }
            })
        }

        fn raw_fs_write<'transport>(
            &'transport mut self,
            _tx: &'transport [u8],
        ) -> BoxFuture<'transport, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn serial_number(&self) -> Option<&str> {
            Some("TO")
        }

        fn variant(&self) -> DetectiveUsbVariant {
            DetectiveUsbVariant::DetectiveX
        }
    }

    struct ScriptedFs {
        calls: usize,
        replies: VecDeque<Vec<u8>>,
    }

    impl UsbTransport for ScriptedFs {
        fn fs_dialog<'transport>(
            &'transport mut self,
            _tx: &'transport [u8],
            _len: usize,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            self.calls = self.calls.saturating_add(1);
            let rx = self.replies.pop_front().unwrap_or_default();
            Box::pin(async move { Ok(rx) })
        }

        fn hs_dialog<'transport>(
            &'transport mut self,
            _tx: &'transport [u8],
            _max: usize,
        ) -> BoxFuture<'transport, Result<Vec<u8>>> {
            Box::pin(async { Err(DetectiveXError::Protocol("unused".to_owned())) })
        }

        fn raw_fs_read(&mut self, _max: usize) -> BoxFuture<'_, Result<Vec<u8>>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn raw_fs_write<'transport>(
            &'transport mut self,
            _tx: &'transport [u8],
        ) -> BoxFuture<'transport, Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn serial_number(&self) -> Option<&str> {
            Some("SFS")
        }

        fn variant(&self) -> DetectiveUsbVariant {
            DetectiveUsbVariant::Detective
        }
    }

    fn write_bytes(buf: &mut [u8], start: usize, bytes: &[u8]) {
        let end = start.saturating_add(bytes.len());
        if let Some(dst) = buf.get_mut(start..end) {
            dst.copy_from_slice(bytes);
        }
    }

    #[tokio::test]
    async fn check_for_usb_syncs_detective_x_5b_and_legacy_10b_with_stale_drain() {
        // Detective-X (PID 0x003F): 5-byte probe with 2 stale packets ahead of the sync reply.
        let mut dx = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        dx.inject_stale_raw_fs_packet(vec![0xAA, 0xBB, 0xCC]);
        dx.inject_stale_raw_fs_packet(vec![0x11, 0x22]);

        let ver = check_for_usb(&mut dx).await.unwrap();
        assert_eq!(ver, "DETX-410");

        let writes: Vec<&[u8]> = dx
            .exchanges()
            .iter()
            .filter(|ex| ex.kind == UsbExchangeKind::RawFsWrite)
            .map(|ex| ex.wire_tx.as_slice())
            .collect();
        // Attempt 0 sees stale packet 1, drains stale packet 2;
        // Attempt 1 sees queued reply from attempt 0 (len 0xFF != 0xFE), drains attempt 1 reply;
        // Attempt 2 sees exact 0xFD reply!
        assert_eq!(
            writes,
            vec![
                [0x01, 0x9E, 0x00, 0xFF, 0x00].as_slice(),
                [0x01, 0x9E, 0x00, 0xFE, 0x00].as_slice(),
                [0x01, 0x9E, 0x00, 0xFD, 0x00].as_slice(),
            ]
        );

        // All 6 legacy Detective-family variants send 10-byte probes without dev_seg prefix.
        for variant in DetectiveUsbVariant::ALL {
            if variant.uses_detective_x_framing() {
                continue;
            }
            let mut mock = MockUsbTransport::new(variant);
            let det_ver = check_for_usb(&mut mock).await.unwrap();
            assert!(
                det_ver.starts_with("DET"),
                "unexpected version {det_ver:?} for {variant:?}"
            );
            let first_write = mock
                .exchanges()
                .iter()
                .find(|ex| ex.kind == UsbExchangeKind::RawFsWrite)
                .unwrap();
            assert_eq!(
                first_write.wire_tx,
                vec![0x9E, 0x00, 0xFF, 0x00, 0, 0, 0, 0, 0, 0]
            );
        }
    }

    #[tokio::test]
    async fn check_for_usb_fails_after_10_mismatched_attempts() {
        let mut dx = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        for _ in 0_i32..25_i32 {
            dx.inject_stale_raw_fs_packet(vec![0x00, 0x00, b'B', b'A', b'D']);
        }
        let err = check_for_usb(&mut dx).await.unwrap_err();
        assert!(matches!(err, DetectiveXError::Protocol(_)));
        let write_count = dx
            .exchanges()
            .iter()
            .filter(|ex| ex.kind == UsbExchangeKind::RawFsWrite)
            .count();
        assert_eq!(write_count, usize::from(CHECK_FOR_USB_MAX_ATTEMPTS));
    }

    #[tokio::test]
    async fn usb_wire_helpers_verify_golden_wire_bytes_and_retry_policy() {
        // Detective-X (PID 0x003F): dev_seg = 0x01 + nCmdLen + 2 wire framing.
        let mut dx = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);

        // Idempotent retry on transient timeout succeeds on attempt 2.
        dx.inject_next_error(DetectiveXError::Timeout(Duration::from_millis(50)));
        let conv = query_u32(
            &mut dx,
            opcodes::SHOW_GAIN_CONVERSION,
            RetryPolicy::Idempotent,
        )
        .await
        .unwrap();
        assert_eq!(conv, 0x4000);
        assert_eq!(dx.exchanges().len(), 2);
        // Unframed TX: [0x70, 0x00, 0x06, 0x00]; Detective-X wire TX: [0x01, 0x70, 0x00, 0x06, 0x00, 0x00]
        let first_ex = dx.exchanges().first().unwrap();
        assert_eq!(first_ex.tx, vec![0x70, 0x00, 0x06, 0x00]);
        assert_eq!(first_ex.wire_tx, vec![0x01, 0x70, 0x00, 0x06, 0x00, 0x00]);

        // NonIdempotent never retries on Timeout.
        dx.clear_exchanges();
        dx.inject_next_error(DetectiveXError::Timeout(Duration::from_millis(50)));
        let err = usb_cmd(&mut dx, opcodes::START, RetryPolicy::NonIdempotent)
            .await
            .unwrap_err();
        assert!(matches!(err, DetectiveXError::Timeout(_)));
        assert_eq!(dx.exchanges().len(), 1);

        // Big-endian u32/i32/f32/string round-trips.
        dx.clear_exchanges();
        set_u32(&mut dx, opcodes::SET_HV, 3_500, RetryPolicy::NonIdempotent)
            .await
            .unwrap();
        let hv_ex = dx.exchanges().first().unwrap();
        assert_eq!(
            hv_ex.tx,
            vec![0x3B, 0x00, 0x02, 0x00, 0x00, 0x00, 0x0D, 0xAC]
        );
        assert_eq!(
            hv_ex.wire_tx,
            vec![0x01, 0x3B, 0x00, 0x02, 0x00, 0x00, 0x00, 0x0D, 0xAC, 0x00]
        );
        let (target, _stat) =
            query_u32x2(&mut dx, opcodes::SHOW_HV_TARGET, RetryPolicy::Idempotent)
                .await
                .unwrap();
        assert_eq!(target, 3_500);

        set_i32(
            &mut dx,
            opcodes::SET_GAIN_ADJUSTMENT,
            -42,
            RetryPolicy::NonIdempotent,
        )
        .await
        .unwrap();
        assert_eq!(
            query_i32(
                &mut dx,
                opcodes::SHOW_GAIN_ADJUSTMENT,
                RetryPolicy::Idempotent
            )
            .await
            .unwrap(),
            -42_i32
        );

        set_f32(
            &mut dx,
            opcodes::SET_SHUTDOWN_TEMPERATURE,
            -155.5,
            RetryPolicy::NonIdempotent,
        )
        .await
        .unwrap();
        let temp = query_f32(
            &mut dx,
            opcodes::SHOW_SHUTDOWN_TEMPERATURE,
            RetryPolicy::Idempotent,
        )
        .await
        .unwrap();
        assert!((temp - (-155.5)).abs() < 1e-5);

        set_cstr2(
            &mut dx,
            opcodes::SET_DATA_APPLICATION,
            "SITE",
            "LAB-7",
            RetryPolicy::NonIdempotent,
        )
        .await
        .unwrap();
        let site = query_string_with_cstr(
            &mut dx,
            opcodes::SHOW_DATA_APPLICATION,
            "SITE",
            64,
            RetryPolicy::Idempotent,
        )
        .await
        .unwrap();
        assert_eq!(site, "LAB-7");
    }

    #[tokio::test]
    async fn detective_x_board_uses_legacy_framing() {
        // Detective-X Board (PID 0x003E) uses legacy framing (0-byte prefix!).
        let mut board = MockUsbTransport::new(DetectiveUsbVariant::DetectiveXBoard);
        let features = query_u32x4(&mut board, opcodes::SHOW_FEATURES, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_ne!(features, [0; 4]);
        assert_eq!(
            board.exchanges().first().unwrap().wire_tx,
            vec![0x9E, 0x03, 0x12, 0x00]
        );
    }

    #[tokio::test]
    async fn cstr_f32x3_and_f32_args2_wire_helpers_validate_and_round_trip() {
        let mut dx = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);

        set_f32x3(
            &mut dx,
            opcodes::SET_MDA_COEF,
            1.0_f32,
            2.5_f32,
            -0.5_f32,
            RetryPolicy::NonIdempotent,
        )
        .await
        .unwrap();
        let f32x3_tx = &dx.exchanges().last().unwrap().tx;
        assert_eq!(f32x3_tx.len(), 16);
        assert_eq!(
            f32x3_tx.get(0..2),
            Some(opcodes::SET_MDA_COEF.to_le_bytes().as_slice())
        );
        let _err = set_f32x3(
            &mut dx,
            opcodes::SET_MDA_COEF,
            f32::NAN,
            0.0_f32,
            0.0_f32,
            RetryPolicy::NonIdempotent,
        )
        .await
        .unwrap_err();

        set_cstr(
            &mut dx,
            opcodes::SET_SNUM,
            "DX-1234",
            RetryPolicy::NonIdempotent,
        )
        .await
        .unwrap();
        let cstr_tx = &dx.exchanges().last().unwrap().tx;
        assert_eq!(cstr_tx.get(4..), Some(b"DX-1234\0".as_slice()));
        drop(
            set_cstr(
                &mut dx,
                opcodes::SET_SNUM,
                "BAD\0SN",
                RetryPolicy::NonIdempotent,
            )
            .await
            .unwrap_err(),
        );

        let mut scripted = ScriptedFs {
            calls: 0,
            replies: VecDeque::from([vec![0x00, 0x00, 0x42, 0x28, 0x00, 0x00]]),
        };
        let val = query_f32_with_args2(
            &mut scripted,
            opcodes::SHOW_GAIN_FINE,
            1,
            2,
            RetryPolicy::Idempotent,
        )
        .await
        .unwrap();
        assert!((val - 42.0_f32).abs() < 1e-6_f32);
    }

    #[tokio::test]
    async fn packed_telemetry_structs_parse_golden_buffers_and_reject_bad_lengths() {
        // Golden CoolerStatus (196 B BE)
        let cooler_bytes = default_cooler_status_bytes();
        let cooler = CoolerStatus::from_bytes(&cooler_bytes).unwrap();
        assert!(!cooler.block_cooler_status);
        assert_eq!(cooler.controller_type, 2);
        assert_eq!(cooler.cooler_faults, "NONE");
        assert!((cooler.cold_tip_temp - 80.0_f64).abs() < 1e-9_f64);
        assert!((cooler.detector_temp - 85.0_f64).abs() < 1e-9_f64);
        assert!((cooler.controller_temp - 300.0_f64).abs() < 1e-9_f64);
        assert!((cooler.elapsed_cooler_hours - 1234.5_f64).abs() < 1e-9_f64);
        assert!((cooler.cooler_power_voltage - 12.0_f64).abs() < 1e-9_f64);
        assert!((cooler.cooler_drive_voltage - 6.5_f64).abs() < 1e-9_f64);
        assert!((cooler.command_power - 35.0_f64).abs() < 1e-9_f64);
        assert!((cooler.measured_power - 34.8_f64).abs() < 1e-9_f64);
        assert!((cooler.frequency - 60.0_f64).abs() < 1e-9_f64);
        assert!((cooler.cooler_set_point - 85.0_f64).abs() < 1e-9_f64);
        assert_eq!(cooler.cooler_fan_speed, 3_000_i32);
        assert_eq!(cooler.ds_error_code, 0);
        assert!((cooler.body_temp - 298.15_f64).abs() < 1e-9_f64);
        assert!(!cooler.manual_cooler_drive_enabled);
        assert!(cooler.cooler_enabled);
        assert_eq!(cooler.user_mode, 1);
        assert_eq!(cooler.id, "CL01");
        assert_eq!(cooler.version, "2.10");
        assert_eq!(cooler.mode, "NORM");
        assert_eq!(cooler.control_sensor, 'D');
        assert!((cooler.power - 35.0_f64).abs() < 1e-9_f64);
        assert!((cooler.user_max - 55.0_f64).abs() < 1e-9_f64);
        assert!((cooler.user_min - 10.0_f64).abs() < 1e-9_f64);
        assert!((cooler.bat_max - 45.0_f64).abs() < 1e-9_f64);
        assert!((cooler.t_target - 85.0_f64).abs() < 1e-9_f64);
        assert_eq!(cooler.fan, "AUT");
        assert_eq!(cooler.r_latch, "OFF");
        assert_eq!(cooler.serial, "CL-MOCK-01");
        assert!(matches!(
            CoolerStatus::from_bytes(cooler_bytes.get(..195).unwrap_or_default()),
            Err(DetectiveXError::Protocol(_))
        ));

        // Golden Vmon3Status (94 B BE)
        let vmon3_bytes = default_vmon3_bytes();
        let vmon3 = Vmon3Status::from_bytes(&vmon3_bytes).unwrap();
        assert_eq!(vmon3.batt_life, 92);
        assert!((vmon3.dose - 0.12).abs() < 1e-6);
        assert!((vmon3.cooler_drive_volts - 6.5_f64).abs() < 1e-9_f64);
        assert_eq!(vmon3.hv_actual_volts, 0);
        assert_eq!(vmon3.hv_target_volts, 3_000);
        assert_eq!(vmon3.hv_status, 0);
        assert!(vmon3.cooler_on);
        assert_eq!(vmon3.p3r3_mv, 3_300);
        assert_eq!(vmon3.p12_mv, 12_050);
        assert_eq!(vmon3.n12_mv, -12_020);
        assert!((vmon3.detector_temp - 85.0_f64).abs() < 1e-9_f64);
        assert!((vmon3.cold_tip_temp - 80.0_f64).abs() < 1e-9_f64);
        assert!((vmon3.body_temp - 298.15_f64).abs() < 1e-9_f64);
        assert_eq!(vmon3.battery_state, 1);
        assert!(!vmon3.gain_stab_enabled);
        assert_eq!(vmon3.neutron_status, 1);
        assert!((vmon3.neutron_temperature - 25.0).abs() < 1e-6);
        assert!((vmon3.neutron_bias - 1_100.0).abs() < 1e-6);
        assert_eq!(vmon3.fan_speed_rpm, 3_000);
        assert_eq!(vmon3.neutron_description, "He-3 Mock");
        assert_eq!(vmon3.neutron_serial, "N-000001");
        assert!(matches!(
            Vmon3Status::from_bytes(vmon3_bytes.get(..93).unwrap_or_default()),
            Err(DetectiveXError::Protocol(_))
        ));

        // Golden HprdsStatus (47 B BE)
        let hprds_bytes = default_hprds_bytes();
        let hprds = HprdsStatus::from_bytes(&hprds_bytes).unwrap();
        assert_eq!(hprds.true_time_ticks, 500);
        assert_eq!(hprds.live_time_ticks, 490);
        assert_eq!(hprds.true_time(), Duration::from_secs(10));
        assert_eq!(hprds.live_time(), Duration::from_millis(9_800));
        assert_eq!(hprds.gm, 12);
        assert_eq!(hprds.neutrons, 3);
        assert_eq!(hprds.gammas, 420);
        assert_eq!(hprds.crm, 42);
        assert_eq!(hprds.sequence_number, 1);
        assert!((hprds.dose - 0.15).abs() < 1e-6);
        assert_eq!(hprds.gain_adj, 0);
        assert_eq!(hprds.external_inputs, 0);
        assert!(matches!(
            HprdsStatus::from_bytes(hprds_bytes.get(..46).unwrap_or_default()),
            Err(DetectiveXError::Protocol(_))
        ));

        // End-to-end wire queries against MockUsbTransport
        let mut dx = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let q_cooler = query_cooler_status(&mut dx, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_eq!(q_cooler, cooler);
        let q_vmon3 = query_vmon3(&mut dx, RetryPolicy::Idempotent).await.unwrap();
        assert_eq!(q_vmon3, vmon3);
        let q_hprds = query_hprds(&mut dx, 0, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_eq!(q_hprds, hprds);
    }

    #[test]
    fn blrestore_formulas_are_exact() {
        // SET_BLRESTORE (0x0027) exact x86 FPU formula + inverse
        let (raw10, out10) = encode_blrestore(10.0_f64).unwrap();
        assert_eq!(raw10, 20);
        assert!(!out10.is_rounded());
        assert_eq!(decode_blrestore(raw10).unwrap(), 10.0_f64);

        let (raw50, out50) = encode_blrestore(50.4).unwrap();
        assert_eq!(raw50, 4);
        assert!(out50.is_rounded());
        assert_eq!(out50.applied, 50.0_f64);
        assert_eq!(decode_blrestore(4).unwrap(), 51.0_f64);

        let (raw100, out100) = encode_blrestore(100.0).unwrap();
        assert_eq!(raw100, 2);
        assert!(!out100.is_rounded());
        drop(encode_blrestore(9.9).unwrap_err());
        drop(encode_blrestore(100.1).unwrap_err());
        drop(decode_blrestore(0).unwrap_err());
        drop(decode_blrestore(2048).unwrap_err());
    }

    #[test]
    fn gate_mode_mappings_are_exact() {
        // SET_GATE clean mapping without fallthrough bug
        assert_eq!(GateMode::Off.to_opcode(), 0x00EF);
        assert_eq!(GateMode::Coincident.to_opcode(), 0x00F0);
        assert_eq!(GateMode::Anticoincident.to_opcode(), 0x00F1);
        assert_eq!(GateMode::Inhibit.to_opcode(), 0x0116);
        assert_eq!(GateMode::from_mode_index(0).unwrap(), GateMode::Off);
        assert_eq!(GateMode::from_mode_index(1).unwrap(), GateMode::Coincident);
        assert_eq!(
            GateMode::from_mode_index(2).unwrap(),
            GateMode::Anticoincident
        );
        assert_eq!(GateMode::from_mode_index(3).unwrap(), GateMode::Inhibit);
        drop(GateMode::from_mode_index(4).unwrap_err());
        assert_eq!(GateMode::from_wire_str("OFF").unwrap(), GateMode::Off);
        assert_eq!(
            GateMode::from_wire_str("1COI").unwrap(),
            GateMode::Coincident
        );
        assert_eq!(
            GateMode::from_wire_str("ANT").unwrap(),
            GateMode::Anticoincident
        );
        assert_eq!(GateMode::from_wire_str("3INH").unwrap(), GateMode::Inhibit);
    }

    #[test]
    fn shaping_risetime_and_flattop_formulas_are_exact() {
        // Per-variant shaping rise-time limits (IDM-200 with ver[3]=='M' uses 3.2..=23.0 us)
        assert_eq!(
            shaping_risetime_min_us(DetectiveUsbVariant::DetectiveX, Some("DETX-410")),
            0.8_f64
        );
        assert_eq!(
            shaping_risetime_min_us(DetectiveUsbVariant::Idm200, Some("DETM-350")),
            3.2_f64
        );
        assert_eq!(
            shaping_risetime_min_us(DetectiveUsbVariant::Idm200, Some("DETX-350")),
            0.8_f64
        );
        let (raw_dx, out_dx) =
            encode_shaping_risetime_us(0.8_f64, DetectiveUsbVariant::DetectiveX, Some("DETX-410"))
                .unwrap();
        assert_eq!(raw_dx, 4);
        assert!(!out_dx.is_rounded());
        assert_eq!(decode_shaping_risetime_us(raw_dx), 0.8_f64);

        drop(
            encode_shaping_risetime_us(2.0, DetectiveUsbVariant::Idm200, Some("DETM-350"))
                .unwrap_err(),
        );
        let (raw_idm, out_idm) =
            encode_shaping_risetime_us(3.25, DetectiveUsbVariant::Idm200, Some("DETM-350"))
                .unwrap();
        assert_eq!(raw_idm, 16);
        assert!(out_idm.is_rounded());
        assert_eq!(out_idm.applied, 3.2_f64);

        // Flat top 0.3..=2.4 us
        let (ft_raw, ft_out) = encode_shaping_flattop_us(0.8_f64).unwrap();
        assert_eq!(ft_raw, 8);
        assert!(!ft_out.is_rounded());
        assert_eq!(decode_shaping_flattop_us(8), 0.8_f64);
        drop(encode_shaping_flattop_us(0.2).unwrap_err());
        drop(encode_shaping_flattop_us(2.5).unwrap_err());
    }

    #[test]
    fn gain_and_hv_validators_are_exact() {
        // Fine gain, coarse gain, conversion gain, HV
        let (fg_raw, fg_out) = encode_fine_gain(0.5, DEFAULT_FINE_GAIN_MIN_RAW).unwrap();
        assert_eq!(fg_raw, 98_304);
        assert!(!fg_out.is_rounded());
        assert!((decode_fine_gain(fg_raw) - 0.5).abs() < 1e-12_f64);
        drop(encode_fine_gain(0.4, DEFAULT_FINE_GAIN_MIN_RAW).unwrap_err());

        assert_eq!(validate_coarse_gain(16).unwrap(), 16);
        drop(validate_coarse_gain(3).unwrap_err());
        assert_eq!(validate_conversion_gain(0x4000).unwrap(), 0x4000);
        drop(validate_conversion_gain(1000).unwrap_err());
        assert_eq!(validate_hv_target_volts(5_000).unwrap(), 5_000);
        drop(validate_hv_target_volts(5_001).unwrap_err());
    }

    #[test]
    fn cooler_aux_ticks_and_crm_formulas_are_exact() {
        let (mv, cv_out) = encode_cooler_drive_volts(6.5).unwrap();
        assert_eq!(mv, 6_500);
        assert!(!cv_out.is_rounded());
        drop(encode_cooler_drive_volts(12.6).unwrap_err());

        let (aux_raw, aux_out) = encode_aux_threshold(2.5).unwrap();
        assert_eq!(aux_raw, 128);
        assert!(!aux_out.is_rounded());
        assert!((decode_aux_threshold(128) - 2.5).abs() < 1e-12_f64);

        let (ticks, tick_out) = duration_to_ticks(Duration::from_millis(1_010)).unwrap();
        assert_eq!(ticks, 51);
        assert!(tick_out.is_rounded());
        assert_eq!(tick_out.applied, Duration::from_millis(1_020));

        // CRM index 3 allowed only on DetectiveX and DetectiveXBoard
        assert_eq!(
            validate_crm_index(DetectiveUsbVariant::DetectiveX, 3).unwrap(),
            3
        );
        assert_eq!(
            validate_crm_index(DetectiveUsbVariant::DetectiveXBoard, 3).unwrap(),
            3
        );
        assert!(matches!(
            validate_crm_index(DetectiveUsbVariant::MicroDetective, 3),
            Err(DetectiveXError::UnsupportedFeature { .. })
        ));
    }

    #[test]
    fn fallback_feature_mask_and_pingpong_version_rules_are_exact() {
        // Detective PID 0x0010 gets MIOFEAT_PINGPONG only if ver >= 305.
        let old = fallback_feature_mask(
            DetectiveUsbVariant::Detective,
            false,
            false,
            false,
            Some("DET0-304"),
        );
        assert_eq!(old[3] & MIOFEAT_PINGPONG_W3_BIT, 0);

        let new = fallback_feature_mask(
            DetectiveUsbVariant::Detective,
            true,
            true,
            true,
            Some("DET0-305"),
        );
        assert_ne!(new[0] & MIOFEAT_MANPZ_W0_BIT, 0);
        assert_ne!(new[2] & MIOFEAT_ADVSTOREDSPECTRA_W2_BIT, 0);
        assert_ne!(new[3] & MIOFEAT_IDREPORTS_W3_BIT, 0);
        assert_ne!(new[3] & MIOFEAT_PINGPONG_W3_BIT, 0);
        // Bit 106 (HVREADONLYPPG = 0x0400 in W3) stays set in MCA mode while 105/107/108/109 clear.
        assert_ne!(new[3] & 0x0400, 0);
        assert_eq!(new[3] & 0x3A00, 0);
    }

    #[tokio::test]
    async fn query_data_fs_decodes_both_32bit_and_packed_16bit_roi_replies() {
        let mut p16 = Packed16Transport;
        let words = query_data_fs(&mut p16, opcodes::QUERY_DATA, 0, 4, RetryPolicy::Idempotent)
            .await
            .unwrap();
        assert_eq!(
            words,
            vec![
                100,
                0x00C8 | crate::types::ROI_BIT,
                0x7FFF_FFFF,
                0xFFFF_FFFF,
            ]
        );
    }

    #[tokio::test]
    async fn check_for_usb_does_not_drain_on_timeout_or_final_attempt() {
        // Final attempt mismatch must NOT issue a trailing drain read: 10 writes + 10 reads + 9 drains = 19 reads.
        let mut dx = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        for _ in 0_i32..25_i32 {
            dx.inject_stale_raw_fs_packet(vec![0x00, 0x00, b'B', b'A', b'D']);
        }
        assert!(matches!(
            check_for_usb(&mut dx).await,
            Err(DetectiveXError::Protocol(_))
        ));
        let writes = dx
            .exchanges()
            .iter()
            .filter(|ex| ex.kind == UsbExchangeKind::RawFsWrite)
            .count();
        let reads = dx
            .exchanges()
            .iter()
            .filter(|ex| ex.kind == UsbExchangeKind::RawFsRead)
            .count();
        assert_eq!(writes, 10);
        assert_eq!(reads, 19);

        // Retryable Timeout on attempt 0 read must NOT issue an extra drain read before attempt 1.
        let mut transport = TimeoutOnFirstRead { reads: 0 };
        let ver = check_for_usb(&mut transport).await.unwrap();
        assert_eq!(ver, "DETX-410");
        assert_eq!(transport.reads, 2); // No extra drain read after Timeout!
    }

    #[tokio::test]
    async fn malformed_truncated_fs_replies_and_command_rejected_never_retry() {
        // Reply < 2 bytes -> Protocol error
        let mut scripted_short = ScriptedFs {
            calls: 0,
            replies: VecDeque::from([vec![0x00]]),
        };
        assert!(matches!(
            usb_cmd(&mut scripted_short, opcodes::START, RetryPolicy::Idempotent).await,
            Err(DetectiveXError::Protocol(_))
        ));
        assert_eq!(scripted_short.calls, 1);

        // Truncated query_u32 (< 6 bytes) -> Protocol error
        let mut scripted_u32 = ScriptedFs {
            calls: 0,
            replies: VecDeque::from([vec![0x00, 0x00, 0x01, 0x02]]),
        };
        assert!(matches!(
            query_u32(
                &mut scripted_u32,
                opcodes::SHOW_GAIN_CONVERSION,
                RetryPolicy::Idempotent
            )
            .await,
            Err(DetectiveXError::Protocol(_))
        ));
        assert_eq!(scripted_u32.calls, 1);

        // Truncated query_data_fs 32-bit reply -> Protocol error
        let mut scripted_fs32 = ScriptedFs {
            calls: 0,
            replies: VecDeque::from([vec![0x00, 0x00, 0x00, 0x00, 1, 2, 3, 4]]),
        };
        assert!(matches!(
            query_data_fs(
                &mut scripted_fs32,
                opcodes::QUERY_DATA,
                0,
                2,
                RetryPolicy::Idempotent
            )
            .await,
            Err(DetectiveXError::Protocol(_))
        ));

        // Truncated query_data_fs packed 16-bit reply -> Protocol error
        let mut scripted_fs16 = ScriptedFs {
            calls: 0,
            replies: VecDeque::from([vec![0x00, 0x01, 0x00, 0x00, 1, 2]]),
        };
        assert!(matches!(
            query_data_fs(
                &mut scripted_fs16,
                opcodes::QUERY_DATA,
                0,
                2,
                RetryPolicy::Idempotent
            )
            .await,
            Err(DetectiveXError::Protocol(_))
        ));

        // CommandRejected (non-zero mac) is NEVER retried even under RetryPolicy::Idempotent
        let mut scripted_rejected = ScriptedFs {
            calls: 0,
            replies: VecDeque::from([vec![0x83, 0x85], vec![0x00, 0x00, 0, 0, 0, 1]]),
        };
        assert!(matches!(
            query_u32(&mut scripted_rejected, 0x03FF, RetryPolicy::Idempotent).await,
            Err(DetectiveXError::CommandRejected {
                macro_code: 0x83,
                micro_code: 0x85
            })
        ));
        assert_eq!(scripted_rejected.calls, 1);
    }

    fn assert_near(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9_f64,
            "{actual} != {expected}"
        );
    }

    fn build_sample_cooler_status_bytes() -> [u8; COOLER_STATUS_BYTES] {
        let mut cb = [0_u8; COOLER_STATUS_BYTES];
        write_bytes(&mut cb, 0x00, &[1, 7]);
        write_bytes(&mut cb, 0x02, b"FAULT_OVER");
        write_bytes(&mut cb, 0x1A, &(-195_125_i32).to_be_bytes());
        write_bytes(&mut cb, 0x1E, &(-188_500_i32).to_be_bytes());
        write_bytes(&mut cb, 0x22, &28_250_i32.to_be_bytes());
        write_bytes(&mut cb, 0x26, &4_567_890_i32.to_be_bytes());
        write_bytes(&mut cb, 0x2A, &14_125_i32.to_be_bytes());
        write_bytes(&mut cb, 0x2E, &7_250_i32.to_be_bytes());
        write_bytes(&mut cb, 0x32, &41_500_i32.to_be_bytes());
        write_bytes(&mut cb, 0x36, &40_750_i32.to_be_bytes());
        write_bytes(&mut cb, 0x3A, &59_950_i32.to_be_bytes());
        write_bytes(&mut cb, 0x3E, &11_111_i32.to_be_bytes());
        write_bytes(&mut cb, 0x42, &22_222_i32.to_be_bytes());
        write_bytes(&mut cb, 0x46, &3_333_i32.to_be_bytes());
        write_bytes(&mut cb, 0x4A, &4_444_i32.to_be_bytes());
        write_bytes(&mut cb, 0x4E, &5_555_i32.to_be_bytes());
        write_bytes(&mut cb, 0x52, &1_000_i32.to_be_bytes());
        write_bytes(&mut cb, 0x56, &(-190_000_i32).to_be_bytes());
        write_bytes(&mut cb, 0x5A, &4_321_i32.to_be_bytes());
        write_bytes(&mut cb, 0x5E, &0x1234_u16.to_be_bytes());
        write_bytes(&mut cb, 0x60, &(-12_345_i32).to_be_bytes());
        write_bytes(&mut cb, 0x64, &[1, 0, 9]);
        write_bytes(&mut cb, 0x67, b"ID-9876");
        write_bytes(&mut cb, 0x6F, b"VER-3.4");
        write_bytes(&mut cb, 0x77, b"MOD-RUN");
        write_bytes(&mut cb, 0x7F, b"T");
        write_bytes(&mut cb, 0x80, &31_000_i32.to_be_bytes());
        write_bytes(&mut cb, 0x84, &52_000_i32.to_be_bytes());
        write_bytes(&mut cb, 0x88, &8_000_i32.to_be_bytes());
        write_bytes(&mut cb, 0x8C, &44_000_i32.to_be_bytes());
        write_bytes(&mut cb, 0x90, &84_500_i32.to_be_bytes());
        write_bytes(&mut cb, 0x94, &2_500_i32.to_be_bytes());
        write_bytes(&mut cb, 0x98, &1_250_i32.to_be_bytes());
        write_bytes(&mut cb, 0x9C, &(-250_i32).to_be_bytes());
        write_bytes(&mut cb, 0xA0, &750_i32.to_be_bytes());
        write_bytes(&mut cb, 0xA4, b"MAN");
        write_bytes(&mut cb, 0xA8, &65_000_i32.to_be_bytes());
        write_bytes(&mut cb, 0xAC, &(-500_i32).to_be_bytes());
        write_bytes(&mut cb, 0xB0, b"ON!");
        write_bytes(&mut cb, 0xB4, b"SN-COOLER-99999");
        cb
    }

    fn assert_cooler_temps_and_powers(cooler: &CoolerStatus) {
        assert!(cooler.block_cooler_status);
        assert_eq!(cooler.controller_type, 7);
        assert_eq!(cooler.cooler_faults, "FAULT_OVER");
        assert_near(cooler.cold_tip_temp, -195.125);
        assert_near(cooler.detector_temp, -188.5);
        assert_near(cooler.controller_temp, 28.25);
        assert_near(cooler.elapsed_cooler_hours, 4567.89);
        assert_near(cooler.cooler_power_voltage, 14.125);
        assert_near(cooler.cooler_drive_voltage, 7.25);
        assert_near(cooler.command_power, 41.5);
        assert_near(cooler.measured_power, 40.75);
        assert_near(cooler.frequency, 59.95);
        assert_near(cooler.va_rms, 11.111);
        assert_near(cooler.vb_rms, 22.222);
        assert_near(cooler.ia_rms, 3.333);
        assert_near(cooler.ib_rms, 4.444);
        assert_near(cooler.fan_drive, 5.555);
        assert_near(cooler.on_battery, 1.0);
        assert_near(cooler.cooler_set_point, -190.0);
    }

    fn assert_cooler_pid_and_identity(cooler: &CoolerStatus) {
        assert_eq!(cooler.cooler_fan_speed, 4_321_i32);
        assert_eq!(cooler.ds_error_code, 0x1234);
        assert_near(cooler.body_temp, -12.345);
        assert!(cooler.manual_cooler_drive_enabled);
        assert!(!cooler.cooler_enabled);
        assert_eq!(cooler.user_mode, 9);
        assert_eq!(cooler.id, "ID-9876");
        assert_eq!(cooler.version, "VER-3.4");
        assert_eq!(cooler.mode, "MOD-RUN");
        assert_eq!(cooler.control_sensor, 'T');
        assert_near(cooler.power, 31.0);
        assert_near(cooler.user_max, 52.0);
        assert_near(cooler.user_min, 8.0);
        assert_near(cooler.bat_max, 44.0);
        assert_near(cooler.t_target, 84.5);
        assert_near(cooler.t_band, 2.5);
        assert_near(cooler.temp_kp, 1.25);
        assert_near(cooler.temp_ki, -0.25);
        assert_near(cooler.temp_kd, 0.75);
        assert_eq!(cooler.fan, "MAN");
        assert_near(cooler.r_target, 65.0);
        assert_near(cooler.reject_kp, -0.5);
        assert_eq!(cooler.r_latch, "ON!");
        assert_eq!(cooler.serial, "SN-COOLER-99999");
    }

    #[test]
    fn cooler_status_parser_verifies_every_offset_including_negative_fields() {
        let cb = build_sample_cooler_status_bytes();
        let cooler = CoolerStatus::from_bytes(&cb).unwrap();
        assert_cooler_temps_and_powers(&cooler);
        assert_cooler_pid_and_identity(&cooler);
    }

    fn build_sample_vmon3_bytes() -> [u8; VMON3_STATUS_BYTES] {
        let mut vb = [0_u8; VMON3_STATUS_BYTES];
        write_bytes(&mut vb, 0x00, &77_u16.to_be_bytes());
        write_bytes(&mut vb, 0x02, &1.25_f32.to_be_bytes());
        write_bytes(&mut vb, 0x06, &(-500_i32).to_be_bytes());
        write_bytes(&mut vb, 0x0A, &(-3_200_i16).to_be_bytes());
        write_bytes(&mut vb, 0x0C, &(-3_500_i16).to_be_bytes());
        write_bytes(&mut vb, 0x0E, &0x00A5_u16.to_be_bytes());
        write_bytes(&mut vb, 0x10, &[0]);
        write_bytes(&mut vb, 0x11, &3_295_u16.to_be_bytes());
        write_bytes(&mut vb, 0x13, &12_100_i16.to_be_bytes());
        write_bytes(&mut vb, 0x15, &(-12_150_i16).to_be_bytes());
        write_bytes(&mut vb, 0x17, &(-185_250_i32).to_be_bytes());
        write_bytes(&mut vb, 0x1B, &(-192_750_i32).to_be_bytes());
        write_bytes(&mut vb, 0x1F, &(-5_100_i32).to_be_bytes());
        write_bytes(&mut vb, 0x23, &1_500_u16.to_be_bytes());
        write_bytes(&mut vb, 0x25, &25_u16.to_be_bytes());
        write_bytes(&mut vb, 0x27, &(-42_i16).to_be_bytes());
        write_bytes(&mut vb, 0x29, &[3, 1, 2]);
        write_bytes(&mut vb, 0x2C, &(-4.5_f32).to_be_bytes());
        write_bytes(&mut vb, 0x30, &1_250.5_f32.to_be_bytes());
        write_bytes(&mut vb, 0x34, &4_100_u16.to_be_bytes());
        write_bytes(&mut vb, 0x36, b"He-3 Tube X");
        write_bytes(&mut vb, 0x56, b"NSN12345");
        vb
    }

    fn assert_vmon3_power_and_temps(vmon3: &Vmon3Status) {
        assert_eq!(vmon3.batt_life, 77);
        assert!((vmon3.dose - 1.25).abs() < 1e-6);
        assert_near(vmon3.cooler_drive_volts, -0.5);
        assert_eq!(vmon3.hv_actual_volts, -3_200);
        assert_eq!(vmon3.hv_target_volts, -3_500);
        assert_eq!(vmon3.hv_status, 0x00A5);
        assert!(!vmon3.cooler_on);
        assert_eq!(vmon3.p3r3_mv, 3_295);
        assert_eq!(vmon3.p12_mv, 12_100);
        assert_eq!(vmon3.n12_mv, -12_150);
        assert_near(vmon3.detector_temp, -185.25);
        assert_near(vmon3.cold_tip_temp, -192.75);
        assert_near(vmon3.body_temp, -5.1);
    }

    #[test]
    fn vmon3_parser_verifies_every_offset_including_negative_fields() {
        let vb = build_sample_vmon3_bytes();
        let vmon3 = Vmon3Status::from_bytes(&vb).unwrap();
        assert_vmon3_power_and_temps(&vmon3);
        assert_eq!(vmon3.ion_pump_v, 1_500);
        assert_eq!(vmon3.ion_pump_i, 25);
        assert_eq!(vmon3.gain_stab_adj, -42);
        assert_eq!(vmon3.battery_state, 3);
        assert!(vmon3.gain_stab_enabled);
        assert_eq!(vmon3.neutron_status, 2);
        assert!((vmon3.neutron_temperature - (-4.5)).abs() < 1e-6);
        assert!((vmon3.neutron_bias - 1_250.5).abs() < 1e-6);
        assert_eq!(vmon3.fan_speed_rpm, 4_100);
        assert_eq!(vmon3.neutron_description, "He-3 Tube X");
        assert_eq!(vmon3.neutron_serial, "NSN12345");
    }

    #[test]
    fn hprds_parser_verifies_every_offset_including_negative_fields() {
        let mut hb = [0_u8; HPRDS_STATUS_BYTES];
        write_bytes(&mut hb, 0x00, &1_000_u32.to_be_bytes());
        write_bytes(&mut hb, 0x04, &950_u32.to_be_bytes());
        write_bytes(&mut hb, 0x08, &11_u32.to_be_bytes());
        write_bytes(&mut hb, 0x0C, &22_u32.to_be_bytes());
        write_bytes(&mut hb, 0x10, &33_u32.to_be_bytes());
        write_bytes(&mut hb, 0x14, &44_u32.to_be_bytes());
        write_bytes(&mut hb, 0x18, &55_u32.to_be_bytes());
        write_bytes(&mut hb, 0x1C, &66_u32.to_be_bytes());
        write_bytes(&mut hb, 0x20, &77_u32.to_be_bytes());
        write_bytes(&mut hb, 0x24, &88_u32.to_be_bytes());
        write_bytes(&mut hb, 0x28, &2.75_f32.to_be_bytes());
        write_bytes(&mut hb, 0x2C, &(-123_i16).to_be_bytes());
        write_bytes(&mut hb, 0x2E, &[0x5A]);

        let hprds = HprdsStatus::from_bytes(&hb).unwrap();
        assert_eq!(hprds.true_time_ticks, 1_000);
        assert_eq!(hprds.live_time_ticks, 950);
        assert_eq!(hprds.gm, 11);
        assert_eq!(hprds.neutrons, 22);
        assert_eq!(hprds.gammas, 33);
        assert_eq!(hprds.ext_cnts, 44);
        assert_eq!(hprds.ext_cnts2, 55);
        assert_eq!(hprds.gm2, 66);
        assert_eq!(hprds.crm, 77);
        assert_eq!(hprds.sequence_number, 88);
        assert!((hprds.dose - 2.75).abs() < 1e-6);
        assert_eq!(hprds.gain_adj, -123);
        assert_eq!(hprds.external_inputs, 0x5A);
    }

    #[tokio::test]
    async fn set_gate_emits_single_opcode_without_fallthrough_bug() {
        let mut dx = MockUsbTransport::new(DetectiveUsbVariant::DetectiveX);
        let cases = [
            (GateMode::Off, 0x00EF_u16, "0OFF"),
            (GateMode::Coincident, 0x00F0_u16, "1COI"),
            (GateMode::Anticoincident, 0x00F1_u16, "2ANT"),
            (GateMode::Inhibit, 0x0116_u16, "3INH"),
        ];

        for (mode, expected_opcode, expected_conn) in cases {
            dx.clear_exchanges();
            set_gate(&mut dx, mode, RetryPolicy::NonIdempotent)
                .await
                .unwrap();
            // Strictly ONE FS dialog sent (never a second spurious SET_VOLTAGE_COOLER 0x01A7).
            assert_eq!(dx.exchanges().len(), 1);
            assert_eq!(
                dx.exchanges().first().and_then(|ex| ex.tx.get(0..2)),
                Some(expected_opcode.to_le_bytes().as_slice())
            );
            assert_eq!(mode.as_connections_str(), expected_conn);

            let readback = query_gate(&mut dx, RetryPolicy::Idempotent).await.unwrap();
            assert_eq!(readback, mode);
        }
    }

    #[test]
    fn flattop_correction_and_collection_delay_validators() {
        let (corr_idx, corr_out) = encode_flattop_correction(-1.0).unwrap();
        assert_eq!(corr_idx, 0);
        assert!(!corr_out.is_rounded());
        let (corr_zero, _) = encode_flattop_correction(0.0).unwrap();
        assert_eq!(corr_zero, 128);
        assert!(
            (decode_flattop_correction(u32::from_be_bytes((-64_i32).to_be_bytes())) - (-0.5)).abs()
                < 1e-12_f64
        );
        drop(encode_flattop_correction(1.0).unwrap_err());

        let (delay_raw, delay_out) = encode_collection_delay_us(1.25).unwrap();
        assert_eq!(delay_raw, 13);
        assert!(delay_out.is_rounded());
        assert_eq!(delay_out.applied, 1.3_f64);
        assert_eq!(decode_collection_delay_us(13), 1.3_f64);
        drop(encode_collection_delay_us(0.1).unwrap_err());
        drop(encode_collection_delay_us(6.4).unwrap_err());
    }

    #[test]
    fn audio_and_sample_threshold_validators() {
        assert_eq!(AudioVolume::from_wire(2).unwrap(), AudioVolume::Medium);
        assert_eq!(AudioVolume::Loud.to_wire(), 3);
        assert!(matches!(
            AudioVolume::from_wire(4),
            Err(DetectiveXError::Protocol(_))
        ));

        assert_eq!(
            ClickerSensitivity::from_wire(0).unwrap(),
            ClickerSensitivity::Maximum
        );
        assert_eq!(ClickerSensitivity::Low.to_wire(), 3);
        assert!(matches!(
            ClickerSensitivity::from_wire(4),
            Err(DetectiveXError::Protocol(_))
        ));

        assert_eq!(
            CalibrationInterval::from_wire(1).unwrap().as_duration(),
            Duration::from_secs(3_600)
        );
        assert!(matches!(
            CalibrationInterval::from_wire(4),
            Err(DetectiveXError::Protocol(_))
        ));

        assert_eq!(
            validate_sample_threshold_raw(-0x0080_0000).unwrap(),
            -0x0080_0000_i32
        );
        assert_eq!(
            validate_sample_threshold_raw(0x007F_FFFF).unwrap(),
            0x007F_FFFF_i32
        );
        drop(validate_sample_threshold_raw(0x0080_0000).unwrap_err());

        validate_discriminator_channel("lld", 100, 0x4000).unwrap();
        drop(validate_discriminator_channel("lld", 0x4000, 0x4000).unwrap_err());
        validate_stabilizer_window(4_000, 20, 0x4000).unwrap();
        drop(validate_stabilizer_window(4_000, 0, 0x4000).unwrap_err());
    }

    fn opcode_group_acq_and_hv() -> &'static [u16] {
        &[
            opcodes::BACKDOOR,
            opcodes::CLEAR,
            opcodes::CLEAR_ALL,
            opcodes::CLEAR_COUNTER,
            opcodes::CLEAR_DATA,
            opcodes::CLEAR_PRESETS,
            opcodes::CLEAR_ROI,
            opcodes::SET_DATA_FILL,
            opcodes::SET_MODE_PHA,
            opcodes::SET_MODE_TEST,
            opcodes::SET_MODE_SAMPLE,
            opcodes::SET_ROI,
            opcodes::SHOW_ACTIVE,
            opcodes::SHOW_INTEGRAL,
            opcodes::SHOW_MODE,
            opcodes::SHOW_NEXT,
            opcodes::SHOW_PEAK,
            opcodes::SHOW_PEAK_CHANNEL,
            opcodes::SHOW_ROI,
            opcodes::SHOW_STATUS,
            opcodes::START,
            opcodes::STOP,
            opcodes::QUERY_DATA,
            opcodes::SHOW_SPECTRUM_RAW,
            opcodes::SHOW_INTEGRAL_NET,
            opcodes::SET_DATA,
            opcodes::SHOW_MODE_MCA,
            opcodes::SET_MODE_LIST,
            opcodes::SET_PRESETS_LIST,
            opcodes::SHOW_PRESETS_LIST,
            opcodes::CLEAR_LIST,
            opcodes::ENABLE_COUNTER_LIST,
            opcodes::DISABLE_COUNTER_LIST,
            opcodes::SHOW_COUNTER_LIST,
            opcodes::SET_DEADTIME_EXTENSION,
            opcodes::SHOW_DEADTIME_EXTENSION,
            opcodes::DISABLE_HV,
            opcodes::ENABLE_HV,
            opcodes::SET_HV,
            opcodes::SET_SHUTDOWN,
            opcodes::SET_SHUTDOWN_ORTEC,
            opcodes::SET_SHUTDOWN_TTL,
            opcodes::SHOW_HV,
            opcodes::SHOW_HV_ACTUAL,
            opcodes::SHOW_HV_TARGET,
            opcodes::SHOW_SHUTDOWN_ACTUAL,
            opcodes::SHOW_HV_POLARITY,
            opcodes::SHOW_HV_HEALTH,
            opcodes::CLEAR_HV_HEALTH,
            opcodes::SET_SHUTDOWN_SMART,
            opcodes::SHOW_HV_RECOMMEND,
            opcodes::SET_HV_RECOMMEND,
            opcodes::SET_HV_POLARITY,
            opcodes::SET_SHUTDOWN_TEMPERATURE,
            opcodes::SHOW_SHUTDOWN_TEMPERATURE,
            opcodes::ENABLE_HV_DIM,
            opcodes::DISABLE_HV_DIM,
            opcodes::SHOW_HV_DIM,
            opcodes::CONFIGURE_HV_POLARITY,
            opcodes::SET_HV_CALIBRATION,
            opcodes::SHOW_HV_CALIBRATION,
            opcodes::DISABLE_BLRESTORE_AUTOMATIC,
            opcodes::DISABLE_OPTIMIZE_NEEDED,
            opcodes::DISABLE_PZADJUST_AUTOMATIC,
            opcodes::DISABLE_PZADJUST_NEEDED,
            opcodes::ENABLE_BLRESTORE_AUTOMATIC,
            opcodes::ENABLE_OPTIMIZE_NEEDED,
            opcodes::ENABLE_PZADJUST_AUTOMATIC,
            opcodes::ENABLE_PZADJUST_NEEDED,
            opcodes::SET_BLRESTORE,
        ]
    }

    fn opcode_group_amp_and_gate() -> &'static [u16] {
        &[
            opcodes::SET_CORRECTION_ALL,
            opcodes::SET_CORRECTION_FLATTOP,
            opcodes::SET_DELAY_COLLECTION,
            opcodes::SET_GAIN_COARSE,
            opcodes::SET_GAIN_CONVERSION,
            opcodes::SET_GAIN_FINE,
            opcodes::SET_GAIN_NEGATIVE,
            opcodes::SET_GAIN_POSITIVE,
            opcodes::SET_LLDISCRIMINATOR,
            opcodes::SET_PZADJUST,
            opcodes::SET_PZADJUST_DELAY,
            opcodes::SET_SHAPING_FLATTOP,
            opcodes::SET_SHAPING_RISETIME,
            opcodes::SET_ULDISCRIMINATOR,
            opcodes::SHOW_BLRESTORE_AUTOMATIC,
            opcodes::SHOW_BLRESTORE,
            opcodes::SHOW_CORRECTION_FLATTOP,
            opcodes::SHOW_CORRECTION_ALL,
            opcodes::SHOW_DELAY_COLLECTION,
            opcodes::SHOW_GAIN_COARSE,
            opcodes::SHOW_GAIN_CONVERSION,
            opcodes::SHOW_GAIN_FINE,
            opcodes::SHOW_GAIN_POLARITY,
            opcodes::SHOW_LLDISCRIMINATOR,
            opcodes::SHOW_PZADJUST,
            opcodes::SHOW_PZADJUST_DELAY,
            opcodes::SHOW_SHAPING_FLATTOP,
            opcodes::SHOW_SHAPING_RISETIME,
            opcodes::SHOW_ULDISCRIMINATOR,
            opcodes::START_FLATTOP_AUTOMATIC,
            opcodes::START_OPTIMIZE,
            opcodes::START_PZADJUST_AUTOMATIC,
            opcodes::STOP_OPTIMIZE,
            opcodes::STOP_PZADJUST_AUTOMATIC,
            opcodes::ENABLE_GATE_ROUTE,
            opcodes::DISABLE_GATE_ROUTE,
            opcodes::SHOW_GATE_ROUTE,
            opcodes::SET_GATE_OFF,
            opcodes::SET_GATE_COINCIDENT,
            opcodes::SET_GATE_ANTICOINCIDENT,
            opcodes::SHOW_GATE,
            opcodes::SET_GATE_INHIBIT,
            opcodes::ENABLE_LFR,
            opcodes::DISABLE_LFR,
            opcodes::SHOW_LFR,
            opcodes::CONFIGURE_PZADJUST_AUTOMATIC,
            opcodes::CONFIGURE_GAIN_FINE,
            opcodes::CONFIGURE_GAIN_COARSE,
            opcodes::SET_GAIN_FAST,
            opcodes::SHOW_GAIN_FAST,
            opcodes::SET_GATE,
            opcodes::DISABLE_GAIN_STABILIZATION,
            opcodes::DISABLE_ZERO_STABILIZATION,
            opcodes::ENABLE_GAIN_STABILIZATION,
            opcodes::ENABLE_OVERFLOW_PRESET,
            opcodes::ENABLE_ZERO_STABILIZATION,
            opcodes::INIT_GAIN_STABILIZATION,
            opcodes::INIT_ZERO_STABILIZATION,
            opcodes::SET_GAIN_ADJUSTMENT,
            opcodes::SET_GAIN_CHANNEL,
            opcodes::SET_GAIN_PRESET,
            opcodes::SET_GAIN_WIDTH,
            opcodes::SET_INTEGRAL_PRESET,
            opcodes::SET_LIVE,
            opcodes::SET_LIVE_PRESET,
            opcodes::SET_PEAK_PRESET,
            opcodes::SET_TRUE,
            opcodes::SET_TRUE_PRESET,
            opcodes::SET_ZERO_ADJUSTMENT,
            opcodes::SET_ZERO_CHANNEL,
            opcodes::SET_ZERO_PRESET,
            opcodes::SET_ZERO_WIDTH,
            opcodes::SHOW_GAIN_ADJUSTMENT,
            opcodes::SHOW_GAIN_CHANNEL,
            opcodes::SHOW_GAIN_PRESET,
        ]
    }

    fn opcode_group_stab_and_telemetry() -> &'static [u16] {
        &[
            opcodes::SHOW_GAIN_STABILIZATION,
            opcodes::SHOW_GAIN_WIDTH,
            opcodes::SHOW_INTEGRAL_PRESET,
            opcodes::SHOW_INTEGRAL_REMAINING,
            opcodes::SHOW_LIVE,
            opcodes::SHOW_LIVE_PRESET,
            opcodes::SHOW_LIVE_REMAINING,
            opcodes::SHOW_PEAK_PRESET,
            opcodes::SHOW_TRUE,
            opcodes::SHOW_TRUE_PRESET,
            opcodes::SHOW_TRUE_REMAINING,
            opcodes::SHOW_ZERO_ADJUSTMENT,
            opcodes::SHOW_ZERO_CHANNEL,
            opcodes::SHOW_ZERO_PRESET,
            opcodes::SHOW_ZERO_STABILIZATION,
            opcodes::SHOW_ZERO_WIDTH,
            opcodes::DISABLE_OVERFLOW_PRESET,
            opcodes::SHOW_OVERFLOW_PRESET,
            opcodes::SET_MDA_PRESET,
            opcodes::CLEAR_MDA_PRESET,
            opcodes::SET_MDA_COEF,
            opcodes::SHOW_MDA_PRESET,
            opcodes::SHOW_MDA_COEF,
            opcodes::SET_MDA_ROI,
            opcodes::SHOW_MDA_ROI,
            opcodes::SHOW_MDA,
            opcodes::SET_UNCERTAINTY_PRESET,
            opcodes::SHOW_UNCERTAINTY_PRESET,
            opcodes::SET_ROI_UNCERTAINTY,
            opcodes::SHOW_ROI_UNCERTAINTY,
            opcodes::SHOW_UNCERTAINTY,
            opcodes::SET_PEAK_ALIGNMENT,
            opcodes::SHOW_PEAK_ALIGNMENT,
            opcodes::SHOW_CRM,
            opcodes::CLEAR_NUCLIDE_ALL,
            opcodes::SHOW_DETECTOR_TEMPERATURE,
            opcodes::SET_HEADPHONE_VOLUME,
            opcodes::SHOW_HEADPHONE_VOLUME,
            opcodes::LIST_HEADPHONE_VOLUME,
            opcodes::SET_SPEAKER_VOLUME,
            opcodes::SHOW_SPEAKER_VOLUME,
            opcodes::LIST_SPEAKER_VOLUME,
            opcodes::ENABLE_CLICKER,
            opcodes::DISABLE_CLICKER,
            opcodes::SHOW_CLICKER,
            opcodes::SET_CLICKER_SENSITIVITY,
            opcodes::SHOW_CLICKER_SENSITIVITY,
            opcodes::LIST_CLICKER_SENSITIVITY,
            opcodes::SHOW_VERSION_IDENTIFIER,
            opcodes::SHOW_LINE_IDENTIFIER,
            opcodes::SHOW_BOOLEAN_IDENTIFIER,
            opcodes::SHOW_INTEGRAL_IDENTIFIER,
            opcodes::SHOW_RATIO_IDENTIFIER,
            opcodes::SHOW_DOSE,
            opcodes::SET_CALIBRATION_FACTORY,
            opcodes::SET_DOSE_MAXIMUM,
            opcodes::SHOW_DOSE_MAXIMUM,
            opcodes::SHOW_MODE_CALIBRATION,
            opcodes::SHOW_VMON,
            opcodes::ENABLE_CALIBRATION_AUTOMATIC,
            opcodes::DISABLE_CALIBRATION_AUTOMATIC,
            opcodes::SHOW_CALIBRATION_AUTOMATIC,
            opcodes::SHOW_CALIBRATION_INTERVAL,
            opcodes::SET_CALIBRATION_INTERVAL,
            opcodes::LIST_CALIBRATION_INTERVAL,
            opcodes::SET_SETPOINT_COOLER,
            opcodes::SET_PARAMETER_COOLER,
            opcodes::SHOW_COOLER,
            opcodes::ENABLE_COOLER,
            opcodes::DISABLE_COOLER,
            opcodes::SHOW_BATTERY_LIFE,
            opcodes::DO_ID,
            opcodes::SHOW_REPORT,
            opcodes::SHOW_REPORT_LINES,
            opcodes::RESTORE_CALIBRATION,
            opcodes::SET_CALIBRATION_ADJUSTMENT,
            opcodes::SHOW_NEUTRON_COUNT,
            opcodes::SHOW_STATUS_COOLER,
            opcodes::SET_STATUS_COOLER,
            opcodes::DISABLE_STATUS_COOLER,
            opcodes::ENABLE_STATUS_COOLER,
            opcodes::SHOW_HPRDS,
            opcodes::SHOW_CONTROLLER_COOLER,
            opcodes::SET_CONTROLLER_COOLER,
            opcodes::LIST_CONTROLLER_COOLER,
            opcodes::SHOW_PARAMETER_COOLER,
            opcodes::RESTORE_CALIBRATION_ENERGY,
            opcodes::SHOW_ISOTOPE_COUNT,
            opcodes::SHOW_ISOTOPE,
            opcodes::SET_VOLTAGE_COOLER,
            opcodes::SET_AUX_THRESHOLD,
            opcodes::SHOW_AUX_THRESHOLD,
            opcodes::SHOW_VERSION_COOLER,
            opcodes::SHOW_GPS,
            opcodes::SHOW_HV_NEUTRON,
            opcodes::SHOW_TEMPERATURE_NEUTRON,
        ]
    }

    fn opcode_group_cooler_and_system() -> &'static [u16] {
        &[
            opcodes::SET_MODE_IDENTIFIER,
            opcodes::SHOW_MODE_IDENTIFIER,
            opcodes::SHOW_VMON_BINARY,
            opcodes::SHOW_HPRDS_BINARY,
            opcodes::SET_COOLER_BINARY,
            opcodes::SHOW_COOLER_BINARY,
            opcodes::DISABLE_THRESHOLD_AUTOMATIC,
            opcodes::ENABLE_THRESHOLD_AUTOMATIC,
            opcodes::SAMPLE,
            opcodes::SET_DATA_APPLICATION,
            opcodes::SET_DATE,
            opcodes::SET_DATE_START,
            opcodes::SET_DELAY_SAMPLE,
            opcodes::SET_LENGTH_SAMPLE,
            opcodes::SET_ROI_SAMPLE,
            opcodes::SET_SNUM,
            opcodes::SET_THRESHOLD_NEGATIVE,
            opcodes::SET_THRESHOLD_POSITIVE,
            opcodes::SET_THRESHOLD_SAMPLE,
            opcodes::SET_TIME,
            opcodes::SET_TIME_START,
            opcodes::SET_TRIGGER_SAMPLE,
            opcodes::SHOW_CONFIGURATION,
            opcodes::SHOW_DATA_APPLICATION,
            opcodes::SHOW_DATE,
            opcodes::SHOW_DATE_START,
            opcodes::SHOW_DELAY_SAMPLE,
            opcodes::SHOW_LENGTH_SAMPLE,
            opcodes::SHOW_ROI_SAMPLE,
            opcodes::SHOW_SNUM,
            opcodes::SHOW_THRESHOLD_AUTOMATIC,
            opcodes::SHOW_THRESHOLD_NEGATIVE,
            opcodes::SHOW_THRESHOLD_POSITIVE,
            opcodes::SHOW_THRESHOLD_SAMPLE,
            opcodes::SHOW_TIME,
            opcodes::SHOW_TIME_START,
            opcodes::SHOW_VERSION,
            opcodes::SHOW_VERSION_LOGIC,
            opcodes::SHOW_TRIGGER_SAMPLE,
            opcodes::SET_DETECTOR_SNUM,
            opcodes::SHOW_DETECTOR_SNUM,
            opcodes::SHOW_SPECTRUM_COUNT,
            opcodes::CLEAR_SPECTRUM_ALL,
            opcodes::WRITE_SPECTRUM,
            opcodes::SET_DETECTOR_MODEL,
            opcodes::SHOW_DETECTOR_MODEL,
            opcodes::SHOW_DETECTOR_VERSION,
            opcodes::SHOW_FEATURES,
        ]
    }

    #[test]
    fn opcodes_constants_are_nonzero_and_pairwise_distinct() {
        let groups = [
            opcode_group_acq_and_hv(),
            opcode_group_amp_and_gate(),
            opcode_group_stab_and_telemetry(),
            opcode_group_cooler_and_system(),
        ];
        let total_len: usize = groups.iter().map(|group| group.len()).sum();
        let mut seen = HashSet::with_capacity(total_len);
        for &opcode in groups.into_iter().flatten() {
            assert_ne!(opcode, 0);
            assert!(seen.insert(opcode), "duplicate opcode 0x{opcode:04X}");
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_round_trip_covers_usb_protocol_structs_and_enums() {
        let cooler = CoolerStatus::from_bytes(&default_cooler_status_bytes()).unwrap();
        assert_eq!(
            serde_json::from_str::<CoolerStatus>(&serde_json::to_string(&cooler).unwrap()).unwrap(),
            cooler
        );

        let vmon3 = Vmon3Status::from_bytes(&default_vmon3_bytes()).unwrap();
        assert_eq!(
            serde_json::from_str::<Vmon3Status>(&serde_json::to_string(&vmon3).unwrap()).unwrap(),
            vmon3
        );

        let hprds = HprdsStatus::from_bytes(&default_hprds_bytes()).unwrap();
        assert_eq!(
            serde_json::from_str::<HprdsStatus>(&serde_json::to_string(&hprds).unwrap()).unwrap(),
            hprds
        );

        let gate = GateMode::Anticoincident;
        assert_eq!(
            serde_json::from_str::<GateMode>(&serde_json::to_string(&gate).unwrap()).unwrap(),
            gate
        );

        let vol = AudioVolume::Soft;
        assert_eq!(
            serde_json::from_str::<AudioVolume>(&serde_json::to_string(&vol).unwrap()).unwrap(),
            vol
        );

        let click = ClickerSensitivity::High;
        assert_eq!(
            serde_json::from_str::<ClickerSensitivity>(&serde_json::to_string(&click).unwrap())
                .unwrap(),
            click
        );

        let cal = CalibrationInterval::Minutes90;
        assert_eq!(
            serde_json::from_str::<CalibrationInterval>(&serde_json::to_string(&cal).unwrap())
                .unwrap(),
            cal
        );
    }
}
