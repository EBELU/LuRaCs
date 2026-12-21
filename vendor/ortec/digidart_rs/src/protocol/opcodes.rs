//! Complete digiDART / digiDART-LF binary firmware opcodes across USB and RS-232 transports.

// --- Transport framing & spectrum geometry constants ---

/// Maximum channels requested per USB bulk spectrum read (`0x00BB`) transfer.
pub const USB_MAX_SPECTRUM_CHUNK: u32 = 8_192;
/// Fixed channel count returned per RS-232 spectrum read (`0x00BB`) transfer.
pub const SERIAL_MAX_SPECTRUM_CHUNK: u32 = 128;
/// Full 32K-channel span sent by `CLEAR`, `CLEAR_ALL`, and `CLEAR_DATA`.
pub const SPECTRUM_FULL_RANGE: u32 = 0x8000;
/// Number of `u32` words fetched per `SHOW_SPECTRUM_RAW` block.
pub const RAW_SPECTRUM_BLOCK_WORDS: u32 = 1_024;
/// Number of raw bytes cached per `SHOW_SPECTRUM_RAW` block.
pub const RAW_SPECTRUM_BLOCK_BYTES: usize = 4_096;

// --- String response payload lengths (excluding 2-byte status header) ---

/// `SHOW_DATA_APPLICATION` / `SHOW_DETECTOR_CMD` max string length on USB.
pub const STRING_LEN_APP_DATA_USB: usize = 180;
/// `SHOW_DATA_APPLICATION` / `SHOW_DETECTOR_CMD` max string length on RS-232.
pub const STRING_LEN_APP_DATA_SERIAL: usize = 126;
/// Standard string query length on USB (`VERSION`, `ID`, `NUCLIDE_*`, `DETECTOR_*`, `HV_RECOMMEND`, `CONFIGURATION_*`).
pub const STRING_LEN_STD_USB: usize = 128;
/// Standard string query length on RS-232 (`VERSION`, `ID`, `NUCLIDE_UNITS`, `DETECTOR_*`, `HV_RECOMMEND`, `CONFIGURATION_LABEL/UART/ID`, `GATE`).
pub const STRING_LEN_STD_SERIAL: usize = 32;
/// `SHOW_CONFIGURATION` string length on RS-232.
pub const STRING_LEN_CONFIG_SERIAL: usize = 96;
/// `SHOW_SPECTRUM_ID` / `SHOW_NUCLIDE_DESC` string length on RS-232.
pub const STRING_LEN_SHORT_SERIAL: usize = 20;
/// `SHOW_MONITOR_LABEL` / `SHOW_MONITOR_VALUE` string length on RS-232.
pub const STRING_LEN_MONITOR_SERIAL: usize = 64;
/// `SHOW_SNUM` remote query string length on RS-232 (local USB descriptor on USB).
pub const STRING_LEN_SNUM_SERIAL: usize = 8;
/// `LIST_SHUTDOWN` remote query string length on both USB and RS-232.
pub const STRING_LEN_LIST_SHUTDOWN: usize = 32;
/// `SHOW_DOIDENT` remote query string length on RS-232.
pub const STRING_LEN_DOIDENT_SERIAL: usize = 128;

// --- Acquisition, spectrum & core control ---

/// `BACKDOOR` diagnostic opcode (`USB`: 2x `u32` -> `u32`; `RS-232`: 3x `u32` -> status).
pub const BACKDOOR: u16 = 0x0001;
/// `CLEAR` (payload: `0u32_be, 0x8000u32_be`).
pub const CLEAR: u16 = 0x0002;
/// `CLEAR_ALL` (payload: `0u32_be, 0x8000u32_be`).
pub const CLEAR_ALL: u16 = 0x0003;
/// `CLEAR_COUNTER`.
pub const CLEAR_COUNTER: u16 = 0x0004;
/// `CLEAR_DATA` (payload: `0u32_be, 0x8000u32_be`).
pub const CLEAR_DATA: u16 = 0x0005;
/// `CLEAR_PRESETS`.
pub const CLEAR_PRESETS: u16 = 0x0006;
/// `CLEAR_ROI` (payload: `start_be, len_be`).
pub const CLEAR_ROI: u16 = 0x0007;
/// `MOVE` (recall stored spectrum by index).
pub const MOVE: u16 = 0x0020;
/// `SAMPLE` (trigger oscilloscope sample capture).
pub const SAMPLE: u16 = 0x0026;
/// `SET_DATA` (payload: `start_be, len_be, val_be`).
pub const SET_DATA: u16 = 0x002B;
/// `SET_ROI` (payload: `start_be, len_be`).
pub const SET_ROI: u16 = 0x0048;
/// `SHOW_ACTIVE` / `SHOW_ACTIVE_DEVICES`.
pub const SHOW_ACTIVE: u16 = 0x005D;
/// `SHOW_NEXT` (2x `u32_be`).
pub const SHOW_NEXT: u16 = 0x0085;
/// `SHOW_ROI` (2x `u32_be`).
pub const SHOW_ROI: u16 = 0x008C;
/// `SHOW_STATUS` (`$M`, 4x `u32_be`: `live, true, active, hw_status`).
pub const SHOW_STATUS: u16 = 0x0093;
/// `START` acquisition.
pub const START: u16 = 0x00A5;
/// `STOP` acquisition.
pub const STOP: u16 = 0x00A9;
/// Spectrum bulk read opcode (`READ_DATA`, `0x00BB`).
pub const READ_DATA: u16 = 0x00BB;
/// `SHOW_SPECTRUM_COUNT`.
pub const SHOW_SPECTRUM_COUNT: u16 = 0x00DC;
/// `CLEAR_SPECTRUM_ALL`.
pub const CLEAR_SPECTRUM_ALL: u16 = 0x00DD;
/// `WRITE_SPECTRUM` (store live spectrum).
pub const WRITE_SPECTRUM: u16 = 0x00DF;
/// `SHOW_SPECTRUM_ID` (arg: index `u32_be`).
pub const SHOW_SPECTRUM_ID: u16 = 0x00FB;
/// `OFF` (power off unit).
pub const OFF: u16 = 0x0112;
/// `SHOW_SPECTRUM_DIR` (USB only, arg: index `u32_be`).
pub const SHOW_SPECTRUM_DIR: u16 = 0x0125;
/// `SHOW_SPECTRUM_RAW` (USB only, via 4 KiB raw block cache).
pub const SHOW_SPECTRUM_RAW: u16 = 0x0126;

// --- Mode, debug, selftest & lifecycle ---

/// `INITIALIZE` instrument.
pub const INITIALIZE: u16 = 0x001D;
/// `RESET` instrument.
pub const RESET: u16 = 0x0025;
/// `SET_DEBUG`.
pub const SET_DEBUG: u16 = 0x002F;
/// `SET_MARKER`.
pub const SET_MARKER: u16 = 0x0041;
/// `SET_MODE_PHA` (`USB`/`RS-232` send `CLEAR_ALL` `0x0003` first).
pub const SET_MODE_PHA: u16 = 0x0042;
/// `SET_MODE_TEST`.
pub const SET_MODE_TEST: u16 = 0x0043;
/// `SET_MODE_SAMPLE` (`USB`/`RS-232` send `CLEAR_ALL` `0x0003` first).
pub const SET_MODE_SAMPLE: u16 = 0x0044;
/// `SHOW_DEBUG`.
pub const SHOW_DEBUG: u16 = 0x006A;
/// `SHOW_MODE` (`0 => PHA`, `1 => SAM`).
pub const SHOW_MODE: u16 = 0x0083;
/// `SHOW_MODE_TEST`.
pub const SHOW_MODE_TEST: u16 = 0x0084;
/// `TEST` selftest mask.
pub const TEST: u16 = 0x00AC;

// --- Amplifier, shaping, BLR, pole-zero, optimize, sample mode & PUR ---

/// `DISABLE_BLRESTORE_AUTOMATIC`.
pub const DISABLE_BLRESTORE_AUTOMATIC: u16 = 0x000A;
/// `DISABLE_OPTIMIZE_NEEDED`.
pub const DISABLE_OPTIMIZE_NEEDED: u16 = 0x000D;
/// `DISABLE_PZADJUST_AUTOMATIC`.
pub const DISABLE_PZADJUST_AUTOMATIC: u16 = 0x000E;
/// `DISABLE_PZADJUST_NEEDED`.
pub const DISABLE_PZADJUST_NEEDED: u16 = 0x000F;
/// `DISABLE_THRESHOLD_SAMPLE`.
pub const DISABLE_THRESHOLD_SAMPLE: u16 = 0x0010;
/// `DISABLE_THRESHOLD_AUTOMATIC`.
pub const DISABLE_THRESHOLD_AUTOMATIC: u16 = 0x0011;
/// `ENABLE_BLRESTORE_AUTOMATIC`.
pub const ENABLE_BLRESTORE_AUTOMATIC: u16 = 0x0013;
/// `ENABLE_OPTIMIZE_NEEDED`.
pub const ENABLE_OPTIMIZE_NEEDED: u16 = 0x0016;
/// `ENABLE_PZADJUST_AUTOMATIC`.
pub const ENABLE_PZADJUST_AUTOMATIC: u16 = 0x0018;
/// `ENABLE_PZADJUST_NEEDED`.
pub const ENABLE_PZADJUST_NEEDED: u16 = 0x0019;
/// `ENABLE_THRESHOLD_SAMPLE`.
pub const ENABLE_THRESHOLD_SAMPLE: u16 = 0x001A;
/// `ENABLE_THRESHOLD_AUTOMATIC`.
pub const ENABLE_THRESHOLD_AUTOMATIC: u16 = 0x001B;
/// `SET_BLRESTORE`.
pub const SET_BLRESTORE: u16 = 0x0027;
/// `SET_CORRECTION_ALL`.
pub const SET_CORRECTION_ALL: u16 = 0x0028;
/// `SET_CORRECTION_FLATTOP`.
pub const SET_CORRECTION_FLATTOP: u16 = 0x0029;
/// `SET_DELAY_COLLECTION` (USB: `idx + 2`, RS-232: `idx`).
pub const SET_DELAY_COLLECTION: u16 = 0x0030;
/// `SET_DELAY_SAMPLE`.
pub const SET_DELAY_SAMPLE: u16 = 0x0031;
/// `SET_GAIN_COARSE`.
pub const SET_GAIN_COARSE: u16 = 0x0034;
/// `SET_GAIN_FINE`.
pub const SET_GAIN_FINE: u16 = 0x0036;
/// `SET_GAIN_NEGATIVE`.
pub const SET_GAIN_NEGATIVE: u16 = 0x0037;
/// `SET_GAIN_POSITIVE`.
pub const SET_GAIN_POSITIVE: u16 = 0x0038;
/// `SET_LENGTH_SAMPLE`.
pub const SET_LENGTH_SAMPLE: u16 = 0x003D;
/// `SET_PZADJUST`.
pub const SET_PZADJUST: u16 = 0x0046;
/// `SET_PZADJUST_DELAY`.
pub const SET_PZADJUST_DELAY: u16 = 0x0047;
/// `SET_ROI_SAMPLE`.
pub const SET_ROI_SAMPLE: u16 = 0x0049;
/// `SET_SHAPING_FLATTOP`.
pub const SET_SHAPING_FLATTOP: u16 = 0x004A;
/// `SET_SHAPING_RISETIME`.
pub const SET_SHAPING_RISETIME: u16 = 0x004B;
/// `SET_THRESHOLD_NEGATIVE` (USB negates `i32`, RS-232 does not).
pub const SET_THRESHOLD_NEGATIVE: u16 = 0x0050;
/// `SET_THRESHOLD_POSITIVE`.
pub const SET_THRESHOLD_POSITIVE: u16 = 0x0051;
/// `SET_THRESHOLD_SAMPLE`.
pub const SET_THRESHOLD_SAMPLE: u16 = 0x0052;
/// `SET_TRIGGER_SAMPLE`.
pub const SET_TRIGGER_SAMPLE: u16 = 0x0055;
/// `SHOW_BLRESTORE_AUTOMATIC`.
pub const SHOW_BLRESTORE_AUTOMATIC: u16 = 0x005F;
/// `SHOW_BLRESTORE`.
pub const SHOW_BLRESTORE: u16 = 0x0060;
/// `SHOW_CORRECTION_FLATTOP`.
pub const SHOW_CORRECTION_FLATTOP: u16 = 0x0064;
/// `SHOW_CORRECTION_ALL` (no-arg status-only command on both USB and RS-232).
pub const SHOW_CORRECTION_ALL: u16 = 0x0065;
/// `SHOW_DELAY_COLLECTION` (USB: `raw * 0.1`, RS-232: `raw * 0.05`).
pub const SHOW_DELAY_COLLECTION: u16 = 0x006B;
/// `SHOW_DELAY_SAMPLE`.
pub const SHOW_DELAY_SAMPLE: u16 = 0x006C;
/// `SHOW_GAIN_COARSE`.
pub const SHOW_GAIN_COARSE: u16 = 0x006F;
/// `SHOW_GAIN_FINE`.
pub const SHOW_GAIN_FINE: u16 = 0x0071;
/// `SHOW_GAIN_POLARITY`.
pub const SHOW_GAIN_POLARITY: u16 = 0x0072;
/// `SHOW_LENGTH_SAMPLE`.
pub const SHOW_LENGTH_SAMPLE: u16 = 0x007C;
/// `SHOW_PZADJUST`.
pub const SHOW_PZADJUST: u16 = 0x0089;
/// `SHOW_PZADJUST_AUTOMATIC`.
pub const SHOW_PZADJUST_AUTOMATIC: u16 = 0x008A;
/// `SHOW_PZADJUST_DELAY`.
pub const SHOW_PZADJUST_DELAY: u16 = 0x008B;
/// `SHOW_ROI_SAMPLE`.
pub const SHOW_ROI_SAMPLE: u16 = 0x008D;
/// `SHOW_SHAPING_FLATTOP`.
pub const SHOW_SHAPING_FLATTOP: u16 = 0x008E;
/// `SHOW_SHAPING_RISETIME`.
pub const SHOW_SHAPING_RISETIME: u16 = 0x008F;
/// `SHOW_THRESHOLD_AUTOMATIC`.
pub const SHOW_THRESHOLD_AUTOMATIC: u16 = 0x0094;
/// `SHOW_THRESHOLD_NEGATIVE`.
pub const SHOW_THRESHOLD_NEGATIVE: u16 = 0x0095;
/// `SHOW_THRESHOLD_POSITIVE`.
pub const SHOW_THRESHOLD_POSITIVE: u16 = 0x0096;
/// `SHOW_THRESHOLD_SAMPLE`.
pub const SHOW_THRESHOLD_SAMPLE: u16 = 0x0097;
/// `START_FLATTOP_AUTOMATIC`.
pub const START_FLATTOP_AUTOMATIC: u16 = 0x00A6;
/// `START_OPTIMIZE`.
pub const START_OPTIMIZE: u16 = 0x00A7;
/// `START_PZADJUST_AUTOMATIC`.
pub const START_PZADJUST_AUTOMATIC: u16 = 0x00A8;
/// `STOP_OPTIMIZE` (USB sends `0x00AA` followed by `STOP_PZADJUST_AUTOMATIC` `0x00AB`).
pub const STOP_OPTIMIZE: u16 = 0x00AA;
/// `STOP_PZADJUST_AUTOMATIC`.
pub const STOP_PZADJUST_AUTOMATIC: u16 = 0x00AB;
/// `SHOW_TRIGGER_SAMPLE`.
pub const SHOW_TRIGGER_SAMPLE: u16 = 0x00BA;
/// `SET_FRONTEND_BYPASS`.
pub const SET_FRONTEND_BYPASS: u16 = 0x00BC;
/// `SHOW_FRONTEND_BYPASS`.
pub const SHOW_FRONTEND_BYPASS: u16 = 0x00BF;
/// `SHOW_PUR` (USB only).
pub const SHOW_PUR: u16 = 0x0129;
/// `DISABLE_PUR` (USB only).
pub const DISABLE_PUR: u16 = 0x012A;
/// `ENABLE_PUR` (USB only).
pub const ENABLE_PUR: u16 = 0x012B;

// --- ADC, timing, gate, ZDT, CRM & TCCOMP ---

/// `SET_GAIN_CONVERSION`.
pub const SET_GAIN_CONVERSION: u16 = 0x0035;
/// `SET_LIVE`.
pub const SET_LIVE: u16 = 0x003E;
/// `SET_LLDISCRIMINATOR`.
pub const SET_LLDISCRIMINATOR: u16 = 0x0040;
/// `SET_TRUE`.
pub const SET_TRUE: u16 = 0x0056;
/// `SET_ULDISCRIMINATOR`.
pub const SET_ULDISCRIMINATOR: u16 = 0x0058;
/// `SHOW_ADC_CONVERSION`.
pub const SHOW_ADC_CONVERSION: u16 = 0x005E;
/// `SHOW_CRM` (count-rate monitor, signed `i32_be`).
pub const SHOW_CRM: u16 = 0x0066;
/// `SHOW_GAIN_CONVERSION` (also queried by `SET_DEVICE`/`SET_SEGMENT`/`SET_WINDOW` 0-arg).
pub const SHOW_GAIN_CONVERSION: u16 = 0x0070;
/// `SHOW_INTEGRAL` (payload: `start_be, len_be`).
pub const SHOW_INTEGRAL: u16 = 0x0079;
/// `SHOW_LIVE` (20 ms ticks).
pub const SHOW_LIVE: u16 = 0x007D;
/// `SHOW_LIVE_ADJUSTMENT`.
pub const SHOW_LIVE_ADJUSTMENT: u16 = 0x007E;
/// `SHOW_LLDISCRIMINATOR`.
pub const SHOW_LLDISCRIMINATOR: u16 = 0x0081;
/// `SHOW_PEAK` (payload: `start_be, len_be`).
pub const SHOW_PEAK: u16 = 0x0086;
/// `SHOW_PEAK_CHANNEL` (payload: `start_be, len_be`).
pub const SHOW_PEAK_CHANNEL: u16 = 0x0087;
/// `SHOW_TRUE` (20 ms ticks).
pub const SHOW_TRUE: u16 = 0x009A;
/// `SHOW_ULDISCRIMINATOR`.
pub const SHOW_ULDISCRIMINATOR: u16 = 0x009D;
/// `ENABLE_GATE_ROUTE`.
pub const ENABLE_GATE_ROUTE: u16 = 0x00B7;
/// `DISABLE_GATE_ROUTE`.
pub const DISABLE_GATE_ROUTE: u16 = 0x00B8;
/// `SHOW_GATE_ROUTE`.
pub const SHOW_GATE_ROUTE: u16 = 0x00B9;
/// `SHOW_ZDT`.
pub const SHOW_ZDT: u16 = 0x00C0;
/// `SET_TCCOMP`.
pub const SET_TCCOMP: u16 = 0x00DA;
/// `SHOW_TCCOMP`.
pub const SHOW_TCCOMP: u16 = 0x00DB;
/// `SET_GATE_OFF`.
pub const SET_GATE_OFF: u16 = 0x00EF;
/// `SET_GATE_COINCIDENT`.
pub const SET_GATE_COINCIDENT: u16 = 0x00F0;
/// `SET_GATE_ANTICOINCIDENT`.
pub const SET_GATE_ANTICOINCIDENT: u16 = 0x00F1;
/// `SHOW_GATE`.
pub const SHOW_GATE: u16 = 0x00F2;
/// `SET_GATE_INHIBIT` on USB (`0x0116`; RS-232 uses [`SET_GATE_INHIBIT_SERIAL`]).
pub const SET_GATE_INHIBIT_USB: u16 = 0x0116;
/// `SET_GATE_INHIBIT` on RS-232 (`0x0122`; note USB assigns `0x0122` to [`SHOW_WAIT`]).
pub const SET_GATE_INHIBIT_SERIAL: u16 = 0x0122;

// --- Presets, MDA, uncertainty & wait ---

/// `ENABLE_OVERFLOW_PRESET`.
pub const ENABLE_OVERFLOW_PRESET: u16 = 0x0017;
/// `SET_INTEGRAL_PRESET`.
pub const SET_INTEGRAL_PRESET: u16 = 0x003C;
/// `SET_LIVE_PRESET`.
pub const SET_LIVE_PRESET: u16 = 0x003F;
/// `SET_PEAK_PRESET`.
pub const SET_PEAK_PRESET: u16 = 0x0045;
/// `SET_TRUE_PRESET`.
pub const SET_TRUE_PRESET: u16 = 0x0057;
/// `SHOW_INTEGRAL_PRESET`.
pub const SHOW_INTEGRAL_PRESET: u16 = 0x007A;
/// `SHOW_INTEGRAL_REMAINING`.
pub const SHOW_INTEGRAL_REMAINING: u16 = 0x007B;
/// `SHOW_LIVE_PRESET`.
pub const SHOW_LIVE_PRESET: u16 = 0x007F;
/// `SHOW_LIVE_REMAINING`.
pub const SHOW_LIVE_REMAINING: u16 = 0x0080;
/// `SHOW_PEAK_PRESET`.
pub const SHOW_PEAK_PRESET: u16 = 0x0088;
/// `SHOW_TRUE_PRESET`.
pub const SHOW_TRUE_PRESET: u16 = 0x009B;
/// `SHOW_TRUE_REMAINING`.
pub const SHOW_TRUE_REMAINING: u16 = 0x009C;
/// `DISABLE_OVERFLOW_PRESET`.
pub const DISABLE_OVERFLOW_PRESET: u16 = 0x00B4;
/// `SHOW_OVERFLOW_PRESET`.
pub const SHOW_OVERFLOW_PRESET: u16 = 0x00B5;
/// `SET_MDA_PRESET`.
pub const SET_MDA_PRESET: u16 = 0x00E2;
/// `CLEAR_MDA_PRESET`.
pub const CLEAR_MDA_PRESET: u16 = 0x00E3;
/// `SET_MDA_COEFFICIENT`.
pub const SET_MDA_COEFFICIENT: u16 = 0x00E4;
/// `SHOW_MDA_PRESET`.
pub const SHOW_MDA_PRESET: u16 = 0x00E5;
/// `SHOW_MDA_COEFFICIENT`.
pub const SHOW_MDA_COEFFICIENT: u16 = 0x00E6;
/// `SET_ROI_MDA`.
pub const SET_ROI_MDA: u16 = 0x00E7;
/// `SHOW_ROI_MDA`.
pub const SHOW_ROI_MDA: u16 = 0x00E8;
/// `SHOW_MDA`.
pub const SHOW_MDA: u16 = 0x00E9;
/// `SET_UNCERTAINTY_PRESET`.
pub const SET_UNCERTAINTY_PRESET: u16 = 0x00EA;
/// `SHOW_UNCERTAINTY_PRESET`.
pub const SHOW_UNCERTAINTY_PRESET: u16 = 0x00EB;
/// `SET_ROI_UNCERTAINTY`.
pub const SET_ROI_UNCERTAINTY: u16 = 0x00EC;
/// `SHOW_ROI_UNCERTAINTY`.
pub const SHOW_ROI_UNCERTAINTY: u16 = 0x00ED;
/// `SHOW_UNCERTAINTY`.
pub const SHOW_UNCERTAINTY: u16 = 0x00EE;
/// `SET_WAIT_PRESET` (USB only).
pub const SET_WAIT_PRESET: u16 = 0x0120;
/// `SHOW_WAIT_PRESET` (USB only).
pub const SHOW_WAIT_PRESET: u16 = 0x0121;
/// `SHOW_WAIT` (USB only; note RS-232 assigns `0x0122` to [`SET_GATE_INHIBIT_SERIAL`]).
pub const SHOW_WAIT: u16 = 0x0122;
/// `SET_WAIT` (USB only).
pub const SET_WAIT: u16 = 0x0123;

// --- Gain/zero stabilizers, peak alignment & NaI mode ---

/// `DISABLE_GAIN_STABILIZATION`.
pub const DISABLE_GAIN_STABILIZATION: u16 = 0x000B;
/// `DISABLE_ZERO_STABILIZATION`.
pub const DISABLE_ZERO_STABILIZATION: u16 = 0x0012;
/// `ENABLE_GAIN_STABILIZATION`.
pub const ENABLE_GAIN_STABILIZATION: u16 = 0x0014;
/// `ENABLE_ZERO_STABILIZATION`.
pub const ENABLE_ZERO_STABILIZATION: u16 = 0x001C;
/// `INITIALIZE_GAIN_STABILIZATION`.
pub const INITIALIZE_GAIN_STABILIZATION: u16 = 0x001E;
/// `INITIALIZE_ZERO_STABILIZATION`.
pub const INITIALIZE_ZERO_STABILIZATION: u16 = 0x001F;
/// `SET_GAIN_ADJUSTMENT` (USB negates `i32`, RS-232 does not).
pub const SET_GAIN_ADJUSTMENT: u16 = 0x0032;
/// `SET_GAIN_CHANNEL`.
pub const SET_GAIN_CHANNEL: u16 = 0x0033;
/// `SET_GAIN_PRESET`.
pub const SET_GAIN_PRESET: u16 = 0x0039;
/// `SET_GAIN_WIDTH`.
pub const SET_GAIN_WIDTH: u16 = 0x003A;
/// `SET_ZERO_ADJUSTMENT` (USB negates `i32`, RS-232 does not).
pub const SET_ZERO_ADJUSTMENT: u16 = 0x0059;
/// `SET_ZERO_CHANNEL`.
pub const SET_ZERO_CHANNEL: u16 = 0x005A;
/// `SET_ZERO_PRESET`.
pub const SET_ZERO_PRESET: u16 = 0x005B;
/// `SET_ZERO_WIDTH`.
pub const SET_ZERO_WIDTH: u16 = 0x005C;
/// `SHOW_GAIN_ADJUSTMENT`.
pub const SHOW_GAIN_ADJUSTMENT: u16 = 0x006D;
/// `SHOW_GAIN_CHANNEL`.
pub const SHOW_GAIN_CHANNEL: u16 = 0x006E;
/// `SHOW_GAIN_PRESET`.
pub const SHOW_GAIN_PRESET: u16 = 0x0073;
/// `SHOW_GAIN_STABILIZATION`.
pub const SHOW_GAIN_STABILIZATION: u16 = 0x0074;
/// `SHOW_GAIN_WIDTH`.
pub const SHOW_GAIN_WIDTH: u16 = 0x0075;
/// `SHOW_ZERO_ADJUSTMENT`.
pub const SHOW_ZERO_ADJUSTMENT: u16 = 0x00A0;
/// `SHOW_ZERO_CHANNEL`.
pub const SHOW_ZERO_CHANNEL: u16 = 0x00A1;
/// `SHOW_ZERO_PRESET`.
pub const SHOW_ZERO_PRESET: u16 = 0x00A2;
/// `SHOW_ZERO_STABILIZATION`.
pub const SHOW_ZERO_STABILIZATION: u16 = 0x00A3;
/// `SHOW_ZERO_WIDTH`.
pub const SHOW_ZERO_WIDTH: u16 = 0x00A4;
/// `SET_PEAK_ALIGNMENT`.
pub const SET_PEAK_ALIGNMENT: u16 = 0x0100;
/// `SHOW_PEAK_ALIGNMENT`.
pub const SHOW_PEAK_ALIGNMENT: u16 = 0x0101;
/// `ENABLE_NAI`.
pub const ENABLE_NAI: u16 = 0x0104;
/// `DISABLE_NAI`.
pub const DISABLE_NAI: u16 = 0x0105;
/// `SHOW_NAI`.
pub const SHOW_NAI: u16 = 0x0106;

// --- High voltage, shutdown & SMART-1 detector ---

/// `DISABLE_HV`.
pub const DISABLE_HV: u16 = 0x000C;
/// `ENABLE_HV`.
pub const ENABLE_HV: u16 = 0x0015;
/// `SET_HV`.
pub const SET_HV: u16 = 0x003B;
/// `SET_SHUTDOWN`.
pub const SET_SHUTDOWN: u16 = 0x004C;
/// `SET_SHUTDOWN_ORTEC`.
pub const SET_SHUTDOWN_ORTEC: u16 = 0x004D;
/// `SET_SHUTDOWN_TTL`.
pub const SET_SHUTDOWN_TTL: u16 = 0x004E;
/// `SHOW_HV`.
pub const SHOW_HV: u16 = 0x0076;
/// `SHOW_HV_ACTUAL`.
pub const SHOW_HV_ACTUAL: u16 = 0x0077;
/// `SHOW_HV_TARGET`.
pub const SHOW_HV_TARGET: u16 = 0x0078;
/// `SHOW_SHUTDOWN`.
pub const SHOW_SHUTDOWN: u16 = 0x0090;
/// `SHOW_SHUTDOWN_ACTUAL`.
pub const SHOW_SHUTDOWN_ACTUAL: u16 = 0x0091;
/// `SHOW_HV_POLARITY`.
pub const SHOW_HV_POLARITY: u16 = 0x00D1;
/// `SHOW_HV_HEALTH`.
pub const SHOW_HV_HEALTH: u16 = 0x00D2;
/// `CLEAR_HV_HEALTH`.
pub const CLEAR_HV_HEALTH: u16 = 0x00D3;
/// `SET_DETECTOR_SNUM`.
pub const SET_DETECTOR_SNUM: u16 = 0x00D4;
/// `SHOW_DETECTOR_SNUM`.
pub const SHOW_DETECTOR_SNUM: u16 = 0x00D5;
/// `SET_SHUTDOWN_SMART`.
pub const SET_SHUTDOWN_SMART: u16 = 0x00D6;
/// `SHOW_HV_RECOMMEND`.
pub const SHOW_HV_RECOMMEND: u16 = 0x00D7;
/// `SET_HV_RECOMMEND`.
pub const SET_HV_RECOMMEND: u16 = 0x00F3;
/// `SET_HV_POLARITY`.
pub const SET_HV_POLARITY: u16 = 0x00F4;
/// `SET_DETECTOR_MODEL`.
pub const SET_DETECTOR_MODEL: u16 = 0x00F7;
/// `SHOW_DETECTOR_MODEL`.
pub const SHOW_DETECTOR_MODEL: u16 = 0x00F8;
/// `SET_SHUTDOWN_TEMPERATURE`.
pub const SET_SHUTDOWN_TEMPERATURE: u16 = 0x00F9;
/// `SHOW_SHUTDOWN_TEMPERATURE`.
pub const SHOW_SHUTDOWN_TEMPERATURE: u16 = 0x00FA;
/// `SHOW_DETECTOR_TEMPERATURE`.
pub const SHOW_DETECTOR_TEMPERATURE: u16 = 0x00FC;
/// `SET_DETECTOR_CMD`.
pub const SET_DETECTOR_CMD: u16 = 0x00FD;
/// `SHOW_DETECTOR_CMD`.
pub const SHOW_DETECTOR_CMD: u16 = 0x00FE;
/// `SHOW_DETECTOR_VERSION` (arg: `u32_be`, default `0`).
pub const SHOW_DETECTOR_VERSION: u16 = 0x0109;
/// `ENABLE_HV_DIM`.
pub const ENABLE_HV_DIM: u16 = 0x0113;
/// `DISABLE_HV_DIM`.
pub const DISABLE_HV_DIM: u16 = 0x0114;
/// `SHOW_HV_DIM`.
pub const SHOW_HV_DIM: u16 = 0x0115;
/// `LIST_SHUTDOWN` (`916` = remote query, NOT local).
pub const LIST_SHUTDOWN: u16 = 0x0394;

// --- Nuclide report & sample ID ---

/// `SHOW_ID`.
pub const SHOW_ID: u16 = 0x00C4;
/// `SET_ID`.
pub const SET_ID: u16 = 0x00C5;
/// `SET_NUCLIDE_COEFFICIENT`.
pub const SET_NUCLIDE_COEFFICIENT: u16 = 0x00C6;
/// `SET_ROI_NUCLIDE`.
pub const SET_ROI_NUCLIDE: u16 = 0x00C7;
/// `SHOW_ROI_NUCLIDE`.
pub const SHOW_ROI_NUCLIDE: u16 = 0x00C8;
/// `SHOW_NUCLIDE`.
pub const SHOW_NUCLIDE: u16 = 0x00C9;
/// `CLEAR_NUCLIDE`.
pub const CLEAR_NUCLIDE: u16 = 0x00CA;
/// `SET_NUCLIDE_UNITS`.
pub const SET_NUCLIDE_UNITS: u16 = 0x00CB;
/// `SHOW_NUCLIDE_UNITS`.
pub const SHOW_NUCLIDE_UNITS: u16 = 0x00CC;
/// `SET_NUCLIDE_DESCRIPTION`.
pub const SET_NUCLIDE_DESCRIPTION: u16 = 0x00CD;
/// `SHOW_NUCLIDE_DESCRIPTION`.
pub const SHOW_NUCLIDE_DESCRIPTION: u16 = 0x00CE;
/// `SHOW_NUCLIDE_COEFFICIENT`.
pub const SHOW_NUCLIDE_COEFFICIENT: u16 = 0x00CF;
/// `CLEAR_NUCLIDE_ALL`.
pub const CLEAR_NUCLIDE_ALL: u16 = 0x00D0;

// --- System, clock, monitors, configuration, flash & special ---

/// `CLOSE_FILE_FLASH`.
pub const CLOSE_FILE_FLASH: u16 = 0x0009;
/// `OPEN_FILE_FLASH`.
pub const OPEN_FILE_FLASH: u16 = 0x0022;
/// `SET_DATA_APPLICATION`.
pub const SET_DATA_APPLICATION: u16 = 0x002C;
/// `SET_DATE`.
pub const SET_DATE: u16 = 0x002D;
/// `SET_DATE_START`.
pub const SET_DATE_START: u16 = 0x002E;
/// `SET_SNUM`.
pub const SET_SNUM: u16 = 0x004F;
/// `SET_TIME`.
pub const SET_TIME: u16 = 0x0053;
/// `SET_TIME_START`.
pub const SET_TIME_START: u16 = 0x0054;
/// `SHOW_CONFIGURATION`.
pub const SHOW_CONFIGURATION: u16 = 0x0061;
/// `SHOW_CONFIGURATION_UART`.
pub const SHOW_CONFIGURATION_UART: u16 = 0x0063;
/// `SHOW_DATA_APPLICATION`.
pub const SHOW_DATA_APPLICATION: u16 = 0x0067;
/// `SHOW_DATE`.
pub const SHOW_DATE: u16 = 0x0068;
/// `SHOW_DATE_START`.
pub const SHOW_DATE_START: u16 = 0x0069;
/// `SHOW_SNUM` remote query (RS-232 only; USB uses cached serial descriptor).
pub const SHOW_SNUM_SERIAL: u16 = 0x0092;
/// `SHOW_TIME`.
pub const SHOW_TIME: u16 = 0x0098;
/// `SHOW_TIME_START`.
pub const SHOW_TIME_START: u16 = 0x0099;
/// `SHOW_VERSION`.
pub const SHOW_VERSION: u16 = 0x009E;
/// `SHOW_VERSION_LOGIC`.
pub const SHOW_VERSION_LOGIC: u16 = 0x009F;
/// `ERASE_FLASH_FULL`.
pub const ERASE_FLASH_FULL: u16 = 0x00B6;
/// `SHOW_MONITOR_MAXIMUM`.
pub const SHOW_MONITOR_MAXIMUM: u16 = 0x00C1;
/// `SHOW_MONITOR_LABEL`.
pub const SHOW_MONITOR_LABEL: u16 = 0x00C2;
/// `SHOW_MONITOR_VALUE`.
pub const SHOW_MONITOR_VALUE: u16 = 0x00C3;
/// `DISABLE_DISPLAY`.
pub const DISABLE_DISPLAY: u16 = 0x00D8;
/// `ENABLE_DISPLAY`.
pub const ENABLE_DISPLAY: u16 = 0x00D9;
/// `SET_CGAIN_SPECIAL`.
pub const SET_CGAIN_SPECIAL: u16 = 0x00F5;
/// `SHOW_CGAIN_SPECIAL`.
pub const SHOW_CGAIN_SPECIAL: u16 = 0x00F6;
/// `SET_RS232_SPECIAL`.
pub const SET_RS232_SPECIAL: u16 = 0x0102;
/// `SHOW_RS232_SPECIAL`.
pub const SHOW_RS232_SPECIAL: u16 = 0x0103;
/// `SET_CONFIGURATION_SPECIAL`.
pub const SET_CONFIGURATION_SPECIAL: u16 = 0x0107;
/// `SHOW_CONFIGURATION_SPECIAL`.
pub const SHOW_CONFIGURATION_SPECIAL: u16 = 0x0108;
/// `SHOW_CONFIGURATION_COUNT`.
pub const SHOW_CONFIGURATION_COUNT: u16 = 0x010A;
/// `READ_CONFIGURATION`.
pub const READ_CONFIGURATION: u16 = 0x010B;
/// `WRITE_CONFIGURATION`.
pub const WRITE_CONFIGURATION: u16 = 0x010C;
/// `SHOW_CONFIGURATION_ID`.
pub const SHOW_CONFIGURATION_ID: u16 = 0x010D;
/// `ERASE_CONFIGURATION`.
pub const ERASE_CONFIGURATION: u16 = 0x010E;
/// `ERASE_CONFIGURATION_ALL`.
pub const ERASE_CONFIGURATION_ALL: u16 = 0x010F;
/// `SHOW_CONFIGURATION_LABEL`.
pub const SHOW_CONFIGURATION_LABEL: u16 = 0x0110;
/// `SET_CONFIGURATION_LABEL`.
pub const SET_CONFIGURATION_LABEL: u16 = 0x0111;
/// `SHOW_AUTOLOOP` (USB only).
pub const SHOW_AUTOLOOP: u16 = 0x0124;
/// `SHOW_AUTOLOOP_SPECIAL` (USB only).
pub const SHOW_AUTOLOOP_SPECIAL: u16 = 0x0127;
/// `SET_AUTOLOOP_SPECIAL` (USB only).
pub const SET_AUTOLOOP_SPECIAL: u16 = 0x0128;
/// `START_DOIDENT` (RS-232 only).
pub const START_DOIDENT: u16 = 0x016B;
/// `SHOW_DOIDENT` (RS-232 only).
pub const SHOW_DOIDENT: u16 = 0x016C;
/// `SHOW_DOIDENT_COUNT` (RS-232 only).
pub const SHOW_DOIDENT_COUNT: u16 = 0x016D;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spectrum_geometry_constants_match_transport_limits() {
        assert_eq!(USB_MAX_SPECTRUM_CHUNK, 8_192);
        assert_eq!(SERIAL_MAX_SPECTRUM_CHUNK, 128);
        assert_eq!(SPECTRUM_FULL_RANGE, 0x8000);
        assert_eq!(RAW_SPECTRUM_BLOCK_WORDS, 1_024);
        assert_eq!(RAW_SPECTRUM_BLOCK_BYTES, 4_096);
    }
}
