//! CONNECTIONS-32 ASCII command adapter (`DigiDart::send_ascii`).
//!
//! Exposes:
//! - [`tables`]: Complete 320 USB and 311 RS-232 `NIMCMD` rows and `NIMWORD` tables.
//! - [`parser`]: CONNECTIONS-32 command parser with per-word abbreviation and optional trailing checksum.
//! - [`mod@format`]: CONNECTIONS-32 `$`/labeled/`%` response formatters and 8-bit wrapping checksum.
//! - [`AsciiResponse`]: Combined optional `$`/labeled response line plus `%aaabbbccc\r` status.

pub mod format;
pub mod parser;
pub mod tables;

mod commands;
mod exchange;
mod lists;
mod queries;

use crate::device::DigiDart;
use crate::error::{DigiDartError, FirmwareWarnings, PowerUpAlert, classify_status};
use crate::protocol::ProtocolClient;
use crate::transport::Transport;

const VALUE_ROUNDED_BIT: u8 = 0x40;

/// Result returned by [`DigiDart::send_ascii`].
///
/// Syntax (`%129`), checksum/record-length (`%130`), `MINMAX`/arg-count/unsupported-stub (`%131`),
/// and firmware execution errors (`macro_code >= 128`) all return `Ok(AsciiResponse)` with
/// `dollar: None` and the formatted `%aaabbbccc\r` record. Only transport/I/O/timeout/desync
/// failures return `Err(DigiDartError)`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct AsciiResponse {
    /// Optional `$`/labeled data line (`\n`-terminated), present on successful queries/lists.
    pub dollar: Option<String>,
    /// Raw macro status code (`0`, `1`, `3`, `4`, `129`, `130`, `131`, etc.).
    pub macro_code: u8,
    /// Raw micro status/warning code.
    pub micro_code: u8,
    /// Status record (`"%aaabbbccc\r"`).
    pub percent: String,
    /// Power-up alert when `macro_code` is `1` or `3`.
    pub power_up_alert: Option<PowerUpAlert>,
    /// Decoded non-fatal warnings when `macro_code` is `0`, `1`, or `3` (empty on errors).
    pub warnings: FirmwareWarnings,
}

impl AsciiResponse {
    fn apply_rounded<T: Transport>(mut self, proto: &mut ProtocolClient<T>, rounded: bool) -> Self {
        if rounded && classify_status(self.macro_code, self.micro_code).is_ok() {
            proto.add_warning_bits(VALUE_ROUNDED_BIT);
            self.micro_code |= VALUE_ROUNDED_BIT;
            self.warnings = FirmwareWarnings::from_raw(self.micro_code);
            self.percent = format::format_percent(self.macro_code, self.micro_code);
        }
        self
    }

    fn from_status(macro_code: u8, micro_code: u8, dollar: Option<String>) -> Self {
        let (warnings, power_up_alert) = match classify_status(macro_code, micro_code) {
            Ok(outcome) => (outcome.warnings, outcome.power_up_alert),
            Err(_) => (FirmwareWarnings::empty(), None),
        };
        Self {
            dollar,
            macro_code,
            micro_code,
            percent: format::format_percent(macro_code, micro_code),
            power_up_alert,
            warnings,
        }
    }

    fn ok_local(dollar: Option<String>) -> Self {
        Self::from_status(0, 0, dollar)
    }

    fn percent_only(macro_code: u8, micro_code: u8) -> Self {
        Self::from_status(macro_code, micro_code, None)
    }
}

pub(crate) async fn dispatch_ascii<T: Transport>(
    digi: &DigiDart<T>,
    cmd: &str,
) -> Result<AsciiResponse, DigiDartError> {
    let kind = digi.transport_kind();
    let model = digi.model();
    let parsed = match parser::parse_command_for(cmd, kind) {
        Ok(parsed_cmd) => parsed_cmd,
        Err(err) => return Ok(AsciiResponse::percent_only(err.macro_code, err.micro_code)),
    };

    if parsed.unsupported_stub {
        return Ok(AsciiResponse::percent_only(131, 133));
    }

    if let Some(resp) = lists::dispatch_transport_collisions(digi, kind, &parsed).await? {
        return Ok(resp);
    }
    if let Some(resp) = lists::dispatch_local_lists(digi, kind, model, &parsed).await? {
        return Ok(resp);
    }
    if let Some(resp) = lists::dispatch_remote_lists_and_window(digi, kind, model, &parsed).await? {
        return Ok(resp);
    }
    if let Some(resp) = commands::dispatch_scaled_setters(digi, kind, &parsed).await? {
        return Ok(resp);
    }
    if let Some(resp) = commands::dispatch_multi_and_special_cmds(digi, kind, &parsed).await? {
        return Ok(resp);
    }
    if let Some(resp) = commands::dispatch_simple_commands(digi, &parsed).await? {
        return Ok(resp);
    }
    if let Some(resp) = queries::dispatch_dollar_queries(digi, kind, &parsed).await? {
        return Ok(resp);
    }
    if let Some(resp) = queries::dispatch_enum_and_text_queries(digi, kind, &parsed).await? {
        return Ok(resp);
    }
    if let Some(resp) = queries::dispatch_labeled_queries(digi, kind, &parsed).await? {
        return Ok(resp);
    }

    Ok(AsciiResponse::percent_only(131, 133))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ascii::format::{
        checksum, format_a, format_bool, format_c, format_c_g15_8, format_d, format_f,
        format_float, format_g, format_j, format_long, format_m, format_n, format_percent,
        format_short, format_ulong, format_ulong2, format_ulong4,
    };
    use crate::ascii::parser::{PercentError, parse_command, parse_command_for};
    use crate::ascii::tables::{
        CommandEntry, CommandTable, SERIAL_C1, SERIAL_C2, SERIAL_C3, SERIAL_MODS, SERIAL_NOUNS,
        USB_C1, USB_C2, USB_C3, USB_MODS, USB_NOUNS, VERBS, WordEntry, commands_for, mods_for,
        nouns_for,
    };
    use crate::protocol::status::DeviceStatus;
    use crate::protocol::{opcodes, scaling};
    use crate::transport::mock::{MockTransport, RecordedExchange};
    use crate::transport::{DigiDartModel, RetryPolicy, TransportKind};

    fn padded_cstr(text: &str, len: usize) -> Vec<u8> {
        let mut buf = vec![0_u8; len];
        let bytes = text.as_bytes();
        if let Some(dst) = buf.get_mut(..bytes.len()) {
            dst.copy_from_slice(bytes);
        }
        buf
    }

    fn exchange_at(log: &[RecordedExchange], idx: usize) -> &RecordedExchange {
        log.get(idx).expect("expected recorded exchange at index")
    }

    #[test]
    fn percent_checksum_matches_manual_vectors() {
        assert_eq!(format_percent(0, 0), "%000000069\r");
        assert_eq!(format_percent(0, 5), "%000005074\r");
        assert_eq!(format_percent(0, 16), "%000016076\r");
        assert_eq!(format_percent(0, 32), "%000032074\r");
        assert_eq!(format_percent(0, 48), "%000048081\r");
        assert_eq!(format_percent(0, 64), "%000064079\r");
        assert_eq!(format_percent(1, 0), "%001000070\r");
        assert_eq!(format_percent(3, 0), "%003000072\r");
        assert_eq!(format_percent(129, 1), "%129001082\r");
        assert_eq!(format_percent(130, 128), "%130128084\r");
        assert_eq!(format_percent(130, 129), "%130129085\r");
        assert_eq!(format_percent(131, 128), "%131128085\r");
        assert_eq!(format_percent(131, 132), "%131132080\r");
        assert_eq!(format_percent(131, 133), "%131133081\r");
        assert_eq!(format_percent(131, 135), "%131135083\r");
    }

    #[test]
    fn dollar_formatters_match_connections32_specs() {
        assert_eq!(format_a(0), "$A000245\n");
        assert_eq!(format_a(1), "$A001246\n");
        assert_eq!(format_c(50), "$C00050092\n");
        let d_body = "$D0010000250";
        assert_eq!(
            format_d(100, 250),
            format!("{d_body}{:03}\n", checksum(d_body.as_bytes()))
        );
        assert_eq!(format_f("PHA"), "$FPHA\n");
        assert_eq!(format_g(1), "$G0000000001076\n");
        assert_eq!(format_bool(true), "$IT\n");
        assert_eq!(format_bool(false), "$IF\n");
        // $J always checksums "$J" + rx across both USB and RS-232
        let j_body = "$JCFG=1";
        assert_eq!(
            format_j("CFG=1"),
            format!("{j_body}{:03}\n", checksum(j_body.as_bytes()))
        );
        assert_eq!(
            format_m(&DeviceStatus::default()),
            "$M000000000000000000000000000000017\n"
        );
        assert_eq!(format_n(10, 54, 17), "$N010054017052\n");
    }

    #[test]
    fn float_and_labeled_formatters_match_connections32_specs() {
        assert_eq!(format_ulong("VAL", 42), "VAL 00000000042\n");
        assert_eq!(
            format_ulong2("CONF_MASK", 0x7FFF_FFFF, 0x8000_0000),
            "CONF_MASK 02147483647 02147483648\n"
        );
        assert_eq!(
            format_ulong4("FEATURES", [0x8739_F93F, 0x409E_500C, 0x1FA0_1510, 0]),
            "FEATURES 02268723519 01084117004 00530584848 00000000000\n"
        );
        assert_eq!(format_long("CRM", -5), "CRM -0000000005\n");
        assert_eq!(format_short("IDX", 12), "IDX 000012\n");
        assert_eq!(
            format_float("SHAP_RISE", 4.0),
            "SHAP_RISE 000000000000004\n"
        );
        assert_eq!(format_c_g15_8(0.0), "000000000000000");
        assert_eq!(format_c_g15_8(0.5), "0000000000000.5");
        assert_eq!(format_c_g15_8(-5.0), "-00000000000005");
        assert_eq!(format_c_g15_8(1.0 / 128.0), "0000000.0078125");
        assert_eq!(format_c_g15_8(123_456_789.0), "001.2345679e+08");
        assert_eq!(format_c_g15_8(1e-5), "00000000001e-05");
        assert_eq!(format_c_g15_8(f64::NAN), "            nan");
        assert_eq!(format_c_g15_8(f64::INFINITY), "            inf");
        assert_eq!(format_c_g15_8(f64::NEG_INFINITY), "           -inf");
    }

    fn verify_table_entry(
        transport: TransportKind,
        nouns: &[WordEntry],
        mods: &[WordEntry],
        entry: &CommandEntry,
    ) {
        let verb = VERBS
            .iter()
            .find(|word| word.id == entry.verb)
            .expect("missing verb in VERBS table");
        let mut reconstructed = verb.name.to_owned();
        if entry.noun != 0 {
            let noun = nouns
                .iter()
                .find(|word| word.id == entry.noun)
                .expect("missing noun in nouns table");
            reconstructed.push('_');
            reconstructed.push_str(noun.name);
        }
        if entry.modifier != 0 {
            let modifier = mods
                .iter()
                .find(|word| word.id == entry.modifier)
                .expect("missing modifier in mods table");
            reconstructed.push('_');
            reconstructed.push_str(modifier.name);
        }
        assert_eq!(
            reconstructed, entry.name,
            "{transport:?} table mismatch for {}",
            entry.name
        );

        // Round-trip through parser with exact name (supplying min_args valid values)
        let mut sample = entry.name.to_owned();
        for (idx, &mm_idx) in entry
            .mm
            .iter()
            .enumerate()
            .take(usize::from(entry.min_args))
        {
            let &(lo, _hi) = scaling::MINMAX
                .get(usize::from(mm_idx))
                .expect("valid MINMAX index");
            sample.push(if idx == 0 { ' ' } else { ',' });
            sample.push_str(&lo.to_string());
        }
        let parsed = parse_command_for(&sample, transport).expect("command sample must parse");
        assert_eq!(parsed.cmd_id, entry.cmd_id, "{transport:?} {sample:?}");
    }

    #[test]
    fn tables_counts_and_self_consistency() {
        assert_eq!(VERBS.len(), 24);
        assert_eq!(USB_NOUNS.len(), 66);
        assert_eq!(SERIAL_NOUNS.len(), 64);
        assert_eq!(USB_MODS.len(), 68);
        assert_eq!(SERIAL_MODS.len(), 66);
        assert_eq!(USB_C1.len(), 92);
        assert_eq!(USB_C2.len(), 133);
        assert_eq!(USB_C3.len(), 95);
        assert_eq!(
            USB_C1
                .len()
                .saturating_add(USB_C2.len())
                .saturating_add(USB_C3.len()),
            320
        );
        assert_eq!(SERIAL_C1.len(), 89);
        assert_eq!(SERIAL_C2.len(), 128);
        assert_eq!(SERIAL_C3.len(), 94);
        assert_eq!(
            SERIAL_C1
                .len()
                .saturating_add(SERIAL_C2.len())
                .saturating_add(SERIAL_C3.len()),
            311
        );

        for transport in [TransportKind::Usb, TransportKind::Serial] {
            let nouns = nouns_for(transport);
            let mods = mods_for(transport);
            for table in [CommandTable::Set, CommandTable::Show, CommandTable::Other] {
                for entry in commands_for(transport, table) {
                    verify_table_entry(transport, nouns, mods, entry);
                }
            }
        }
    }

    #[tokio::test]
    async fn abbreviated_command_and_optional_checksum() {
        let parsed = parse_command("ENAB_OVER_PRES").unwrap();
        assert_eq!(parsed.name, "ENABLE_OVERFLOW_PRESET");
        assert_eq!(parsed.cmd_id, 23);

        let min_len = parse_command("sh_stat").unwrap();
        assert_eq!(min_len.name, "SHOW_STATUS");
        // Per-word min_len: SET(2), WINDOW(3) — "s_w" is rejected (%129003), "se_win" passes!
        assert_eq!(parse_command("s_w"), Err(PercentError::new(129, 3)));
        let sw = parse_command("se_win").unwrap();
        assert_eq!(sw.name, "SET_WINDOW");

        // USB allows 1-char VERSION modifier; RS-232 requires 3 chars
        assert_eq!(
            parse_command_for("SHOW_DET_V", TransportKind::Usb)
                .unwrap()
                .name,
            "SHOW_DETECTOR_VERSION"
        );
        assert_eq!(
            parse_command_for("SHOW_DET_V", TransportKind::Serial),
            Err(PercentError::new(129, 4))
        );
        assert_eq!(
            parse_command_for("SHOW_DET_VER", TransportKind::Serial)
                .unwrap()
                .name,
            "SHOW_DETECTOR_VERSION"
        );

        // Both spelling variants work on USB (prefix match) and RS-232 uses short names
        for cmd in [
            "SET_NUCLIDE_COEF 1.0,0",
            "SHOW_UNCERT",
            "SET_GATE_ANTI",
            "SET_GATE_COIN",
            "SHOW_NUCLIDE_DESC 0",
        ] {
            assert!(
                parse_command_for(cmd, TransportKind::Usb).is_ok(),
                "USB {cmd}"
            );
            assert!(
                parse_command_for(cmd, TransportKind::Serial).is_ok(),
                "Serial {cmd}"
            );
        }

        // Optional checksum: SET_WINDOW 0,16384,209 passes, 210 fails with %130128084\r and zero I/O
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        let dart = DigiDart::from_transport(mock);

        let ok = dart.send_ascii("SET_WINDOW 0,16384,209").await.unwrap();
        assert_eq!(ok.dollar, None);
        assert_eq!(ok.percent, "%000000069\r");
        assert_eq!(dart.window().await.unwrap().length, 0x4000);

        let bad = dart.send_ascii("SET_WINDOW 0,16384,210").await.unwrap();
        assert_eq!(bad.dollar, None);
        assert_eq!(bad.percent, "%130128084\r");
        assert_eq!(bad.macro_code, 130);
        assert_eq!(bad.micro_code, 128);
        assert_eq!(handle.recorded_exchanges().len(), 0);

        // 2-arg parameter-index validation for SET_WINDOW and CLEAR_ROI
        for (cmd, expected) in [
            ("SET_WINDOW 32768,1", format_percent(131, 128)),
            ("SET_WINDOW 0,32769", format_percent(131, 129)),
            ("SET_WINDOW 0,0", format_percent(131, 129)),
            ("SET_WINDOW 100,32700", format_percent(131, 129)),
            ("CLEAR_ROI 32768,1", format_percent(131, 128)),
            ("CLEAR_ROI 0,0", format_percent(131, 129)),
            ("CLEAR_ROI 100,32700", format_percent(131, 129)),
        ] {
            assert_eq!(
                dart.send_ascii(cmd).await.unwrap().percent,
                expected,
                "{cmd}"
            );
        }
        assert_eq!(handle.recorded_exchanges().len(), 0);
    }

    #[tokio::test]
    async fn syntax_and_minmax_errors_return_ok_percent_record() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(131, 135, vec![]);
        let dart = DigiDart::from_transport(mock);

        // Unknown verb -> %129001082\r
        let bad_verb = dart.send_ascii("FOOBAR").await.unwrap();
        assert_eq!(bad_verb.dollar, None);
        assert_eq!(bad_verb.percent, "%129001082\r");

        // Unknown noun/modifier bitmask
        assert_eq!(
            dart.send_ascii("SET_NOPE_NOPE").await.unwrap().percent,
            format_percent(129, 6)
        );
        // Valid words, invalid combination -> %129132087\r
        assert_eq!(
            dart.send_ascii("START_WINDOW").await.unwrap().percent,
            format_percent(129, 132)
        );
        // Out-of-range arg -> %131128085\r
        let bad_arg = dart.send_ascii("SET_HV 9999").await.unwrap();
        assert_eq!(bad_arg.dollar, None);
        assert_eq!(bad_arg.percent, "%131128085\r");
        // Unsupported command stub -> %131133081\r
        let stub = dart.send_ascii("SHOW_MARKER").await.unwrap();
        assert_eq!(stub.dollar, None);
        assert_eq!(stub.percent, "%131133081\r");
        // Zero transport I/O for all local errors above
        assert_eq!(handle.recorded_exchanges().len(), 0);

        // Firmware execution error (131, 135) -> Ok(AsciiResponse)
        let fw = dart.send_ascii("CLEAR_ALL").await.unwrap();
        assert_eq!(fw.dollar, None);
        assert_eq!(fw.percent, "%131135083\r");
        assert_eq!(fw.macro_code, 131);
        assert_eq!(fw.micro_code, 135);
    }

    #[tokio::test]
    async fn transport_io_error_returns_err() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_err(DigiDartError::Transport("usb disconnected".into()));

        let dart = DigiDart::from_transport(mock);
        let err = dart.send_ascii("SHOW_LIVE").await.unwrap_err();
        assert_eq!(err, DigiDartError::Transport("usb disconnected".into()));
    }

    #[tokio::test]
    async fn local_list_verify_and_features_commands() {
        // Standard DigiDart (USB)
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let uh = usb.handle();
        uh.push_exchange_raw(0, 0, 0_u32.to_be_bytes().to_vec()); // SHOW_CGAIN_SPECIAL = 0
        uh.push_exchange_raw(0, 0, 1_u32.to_be_bytes().to_vec()); // SHOW_CGAIN_SPECIAL = 1
        let dart = DigiDart::from_transport(usb);

        assert_eq!(
            dart.send_ascii("LIST_GAIN_CONV")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("GAIN_CONV 512 1024 2048 4096 8192 16384\n")
        );
        assert_eq!(
            dart.send_ascii("LIST_GAIN_CONV")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("GAIN_CONV 512 1024 2048 4096 8192 16384 32768\n")
        );
        assert_eq!(
            dart.send_ascii("VERIFY_SHAP_RISE 4.0")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("SHAP_RISE 000000000000004\n")
        );
        assert_eq!(
            dart.send_ascii("SHOW_FEAT")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("FEATURES 02268723519 01084117004 00530584848 00000000000\n")
        );

        // DigiDartLf (USB)
        let lf = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDartLf);
        let lfh = lf.handle();
        let lf_dart = DigiDart::from_transport(lf);
        assert_eq!(
            lf_dart
                .send_ascii("LIST_GAIN_CONV")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("GAIN_CONV 512 1024 2048\n")
        );
        assert_eq!(
            lf_dart
                .send_ascii("SHOW_FEAT")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("FEATURES 02235160895 01100877836 00530584848 00000000000\n")
        );
        assert_eq!(lfh.recorded_exchanges().len(), 0);

        // RS-232
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let s_dart = DigiDart::from_transport(ser);
        assert_eq!(
            s_dart
                .send_ascii("SHOW_FEAT")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("FEATURES 02268723519 01084117005 00530584848 00000000000\n")
        );
    }

    #[tokio::test]
    async fn usb_command_differences() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let uh = usb.handle();
        uh.push_exchange_raw(0, 0, vec![]); // STOP_OPTIMIZE 0x00AA
        uh.push_exchange_raw(0, 0, vec![]); // STOP_PZADJUST_AUTOMATIC 0x00AB
        uh.push_exchange_raw(0, 0, vec![]); // SET_DELAY_COLLECTION 0.5 -> 5
        uh.push_exchange_raw(0, 0, 5_u32.to_be_bytes().to_vec()); // SHOW_DELAY_COLLECTION -> 0.5
        uh.push_exchange_raw(0, 0, vec![]); // SET_GAIN_ADJUSTMENT 10 -> -10
        uh.push_exchange_raw(0, 0, vec![]); // SET_ZERO_ADJUSTMENT -5 -> 5
        uh.push_exchange_raw(0, 0, vec![]); // SET_THRESHOLD_NEGATIVE -100 -> 100
        uh.push_exchange_raw(0, 0, vec![]); // SET_GAIN_FINE 0.1 -> clamped 88437
        uh.push_exchange_raw(0, 0, vec![]); // SET_GATE_INHIBIT 0x0116
        uh.push_exchange_raw(0, 0, padded_cstr("CFG", 128)); // SHOW_CONFIGURATION arg0=0, 128 B
        let mut raw_block = vec![0_u8; 2 + opcodes::RAW_SPECTRUM_BLOCK_BYTES];
        if let Some(dst) = raw_block.get_mut(2..4) {
            dst.copy_from_slice(&[0xAB, 0xCD]);
        }
        uh.push_exchange_raw(0, 0, raw_block); // SHOW_SPECTRUM_RAW 0,0
        let mut roi_mda_payload = Vec::new();
        roi_mda_payload.extend_from_slice(&100_u32.to_be_bytes());
        roi_mda_payload.extend_from_slice(&250_u32.to_be_bytes());
        uh.push_exchange_raw(0, 0, roi_mda_payload); // SHOW_ROI_MDA 0-arg (USB: empty payload)

        let u_dart = DigiDart::from_transport(usb);
        u_dart.send_ascii("STOP_OPTIMIZE").await.unwrap();
        u_dart.send_ascii("SET_DELAY_COLLECTION 0.5").await.unwrap();
        assert!(
            u_dart
                .send_ascii("SHOW_DELAY_COLLECTION")
                .await
                .unwrap()
                .dollar
                .unwrap()
                .contains("0.5")
        );
        u_dart.send_ascii("SET_GAIN_ADJUSTMENT 10").await.unwrap();
        u_dart.send_ascii("SET_ZERO_ADJUSTMENT -5").await.unwrap();
        u_dart
            .send_ascii("SET_THRESHOLD_NEGATIVE -100")
            .await
            .unwrap();
        let fg = u_dart.send_ascii("SET_GAIN_FINE 0.1").await.unwrap();
        assert!(fg.warnings.value_rounded());
        assert!(u_dart.last_warnings().await.value_rounded());
        assert_eq!(fg.percent, "%000064079\r");
        u_dart.send_ascii("SET_GATE_INHIBIT").await.unwrap();
        let cfg = u_dart.send_ascii("SHOW_CONFIGURATION").await.unwrap();
        assert_eq!(cfg.dollar.as_deref(), Some(format_j("CFG").as_str()));
        let raw = u_dart.send_ascii("SHOW_SPECTRUM_RAW 0,0").await.unwrap();
        assert!(raw.dollar.unwrap().starts_with("$FABCD"));
        let u_roi_mda = u_dart.send_ascii("SHOW_ROI_MDA").await.unwrap();
        assert_eq!(
            u_roi_mda.dollar.as_deref(),
            Some(format_d(100, 250).as_str())
        );

        let ulog = uh.recorded_exchanges();
        assert_eq!(exchange_at(&ulog, 0).opcode, opcodes::STOP_OPTIMIZE);
        assert_eq!(
            exchange_at(&ulog, 1).opcode,
            opcodes::STOP_PZADJUST_AUTOMATIC
        );
        assert_eq!(exchange_at(&ulog, 2).payload, 5_u32.to_be_bytes().to_vec());
        assert_eq!(
            exchange_at(&ulog, 4).payload,
            (-10_i32).to_be_bytes().to_vec()
        );
        assert_eq!(exchange_at(&ulog, 5).payload, 5_i32.to_be_bytes().to_vec());
        assert_eq!(
            exchange_at(&ulog, 6).payload,
            100_i32.to_be_bytes().to_vec()
        );
        assert_eq!(
            exchange_at(&ulog, 7).payload,
            88_437_u32.to_be_bytes().to_vec()
        );
        assert_eq!(exchange_at(&ulog, 8).opcode, opcodes::SET_GATE_INHIBIT_USB);
        assert_eq!(exchange_at(&ulog, 9).opcode, opcodes::SHOW_CONFIGURATION);
        assert_eq!(exchange_at(&ulog, 9).payload, 0_u32.to_be_bytes().to_vec());
        assert_eq!(exchange_at(&ulog, 9).expected_rx_payload_len, 128);
        assert_eq!(exchange_at(&ulog, 10).opcode, opcodes::SHOW_SPECTRUM_RAW);
        assert_eq!(exchange_at(&ulog, 11).opcode, opcodes::SHOW_ROI_MDA);
        assert_eq!(exchange_at(&ulog, 11).payload.len(), 0);
    }

    #[tokio::test]
    async fn serial_command_differences() {
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let sh = ser.handle();
        sh.push_exchange_raw(0, 0, vec![]); // STOP_OPTIMIZE 0x00AA ONLY
        sh.push_exchange_raw(0, 0, vec![]); // SET_DELAY_COLLECTION 0.5 -> 5
        sh.push_exchange_raw(0, 0, 5_u32.to_be_bytes().to_vec()); // SHOW_DELAY_COLLECTION -> 0.25
        sh.push_exchange_raw(0, 0, vec![]); // SET_GAIN_ADJUSTMENT 10 -> +10
        sh.push_exchange_raw(0, 0, vec![]); // SET_ZERO_ADJUSTMENT -5 -> -5
        sh.push_exchange_raw(0, 0, vec![]); // SET_THRESHOLD_NEGATIVE -100 -> -100
        sh.push_exchange_raw(0, 0, vec![]); // SET_GAIN_FINE 0.1 -> < min_gain
        sh.push_exchange_raw(0, 0, vec![]); // SET_GATE_INHIBIT 0x0122
        sh.push_exchange_raw(0, 0, padded_cstr("SCFG", 96)); // SHOW_CONFIGURATION no arg, 96 B
        sh.push_exchange_raw(0, 0, vec![]); // START_DOIDENT
        let mut roi_mda_payload = Vec::new();
        roi_mda_payload.extend_from_slice(&100_u32.to_be_bytes());
        roi_mda_payload.extend_from_slice(&250_u32.to_be_bytes());
        sh.push_exchange_raw(0, 0, roi_mda_payload); // SHOW_ROI_MDA 0-arg (RS-232: peak=0 u32_be)

        let s_dart = DigiDart::from_transport(ser);
        s_dart.send_ascii("STOP_OPTIMIZE").await.unwrap();
        s_dart.send_ascii("SET_DELAY_COLLECTION 0.5").await.unwrap();
        assert!(
            s_dart
                .send_ascii("SHOW_DELAY_COLLECTION")
                .await
                .unwrap()
                .dollar
                .unwrap()
                .contains("0.25")
        );
        s_dart.send_ascii("SET_GAIN_ADJUSTMENT 10").await.unwrap();
        s_dart.send_ascii("SET_ZERO_ADJUSTMENT -5").await.unwrap();
        s_dart
            .send_ascii("SET_THRESHOLD_NEGATIVE -100")
            .await
            .unwrap();
        s_dart.send_ascii("SET_GAIN_FINE 0.1").await.unwrap();
        s_dart.send_ascii("SET_GATE_INHIBIT").await.unwrap();
        let scfg = s_dart.send_ascii("SHOW_CONFIGURATION").await.unwrap();
        assert_eq!(scfg.dollar.as_deref(), Some(format_j("SCFG").as_str()));
        // USB-only SHOW_SPECTRUM_RAW rejected as unknown modifier on RS-232
        assert_eq!(
            s_dart
                .send_ascii("SHOW_SPECTRUM_RAW 0,0")
                .await
                .unwrap()
                .percent,
            format_percent(129, 4)
        );
        // RS-232-only START_DOIDENT works
        assert_eq!(
            s_dart.send_ascii("START_DOIDENT").await.unwrap().percent,
            "%000000069\r"
        );
        let s_roi_mda = s_dart.send_ascii("SHOW_ROI_MDA").await.unwrap();
        assert_eq!(
            s_roi_mda.dollar.as_deref(),
            Some(format_d(100, 250).as_str())
        );

        let slog = sh.recorded_exchanges();
        assert_eq!(slog.len(), 11);
        assert_eq!(exchange_at(&slog, 0).opcode, opcodes::STOP_OPTIMIZE);
        assert_eq!(exchange_at(&slog, 1).opcode, opcodes::SET_DELAY_COLLECTION);
        assert_eq!(exchange_at(&slog, 1).payload, 5_u32.to_be_bytes().to_vec());
        assert_eq!(exchange_at(&slog, 3).payload, 10_i32.to_be_bytes().to_vec());
        assert_eq!(
            exchange_at(&slog, 4).payload,
            (-5_i32).to_be_bytes().to_vec()
        );
        assert_eq!(
            exchange_at(&slog, 5).payload,
            (-100_i32).to_be_bytes().to_vec()
        );
        let serial_fg =
            u32::from_be_bytes(exchange_at(&slog, 6).payload.as_slice().try_into().unwrap());
        assert!(serial_fg < 88_437);
        assert_eq!(
            exchange_at(&slog, 7).opcode,
            opcodes::SET_GATE_INHIBIT_SERIAL
        );
        assert_eq!(exchange_at(&slog, 8).opcode, opcodes::SHOW_CONFIGURATION);
        assert_eq!(exchange_at(&slog, 8).payload.len(), 0);
        assert_eq!(exchange_at(&slog, 8).expected_rx_payload_len, 96);
        assert_eq!(exchange_at(&slog, 9).opcode, opcodes::START_DOIDENT);
        assert_eq!(exchange_at(&slog, 10).opcode, opcodes::SHOW_ROI_MDA);
        assert_eq!(exchange_at(&slog, 10).payload, 0_u32.to_be_bytes().to_vec());
    }

    #[tokio::test]
    async fn zero_arg_clear_roi_targets_local_window_and_destructive_uses_never_retry() {
        let mock = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let handle = mock.handle();
        handle.push_exchange_raw(0, 0, 8_192_u32.to_be_bytes().to_vec()); // SHOW_GAIN_CONVERSION
        handle.push_exchange_raw(0, 0, vec![]); // CLEAR_ROI (0, 8192)
        handle.push_exchange_raw(0, 0, vec![]); // CLEAR_ROI (256, 1024)
        handle.push_exchange_raw(0, 0, vec![]); // INITIALIZE
        handle.push_exchange_raw(0, 0, vec![]); // ERASE_FLASH_FULL

        let dart = DigiDart::from_transport(mock);
        // Unset window queries SHOW_GAIN_CONVERSION (0x0070) first
        let r1 = dart.send_ascii("CLEAR_ROI").await.unwrap();
        assert_eq!(r1.percent, "%000000069\r");

        // Set local window -> CLEAR_ROI targets (256, 1024) with zero extra query
        dart.set_window(256, 1_024).await.unwrap();
        let r2 = dart.send_ascii("CLEAR_ROI").await.unwrap();
        assert_eq!(r2.percent, "%000000069\r");

        // Destructive commands use RetryPolicy::Never and clear sample_block_cache
        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xAA; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        dart.send_ascii("INITIALIZE").await.unwrap();
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xBB; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        dart.send_ascii("ERASE_FLASH_FULL").await.unwrap();
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        let log = handle.recorded_exchanges();
        assert_eq!(log.len(), 5);
        assert_eq!(exchange_at(&log, 0).opcode, opcodes::SHOW_GAIN_CONVERSION);
        assert_eq!(exchange_at(&log, 1).opcode, opcodes::CLEAR_ROI);
        let mut exp1 = Vec::new();
        exp1.extend_from_slice(&0_u32.to_be_bytes());
        exp1.extend_from_slice(&8_192_u32.to_be_bytes());
        assert_eq!(exchange_at(&log, 1).payload, exp1);

        assert_eq!(exchange_at(&log, 2).opcode, opcodes::CLEAR_ROI);
        let mut exp2 = Vec::new();
        exp2.extend_from_slice(&256_u32.to_be_bytes());
        exp2.extend_from_slice(&1_024_u32.to_be_bytes());
        assert_eq!(exchange_at(&log, 2).payload, exp2);

        assert_eq!(exchange_at(&log, 3).opcode, opcodes::INITIALIZE);
        assert_eq!(exchange_at(&log, 3).retry, RetryPolicy::Never);
        assert_eq!(exchange_at(&log, 4).opcode, opcodes::ERASE_FLASH_FULL);
        assert_eq!(exchange_at(&log, 4).retry, RetryPolicy::Never);
    }

    #[tokio::test]
    async fn additional_dispatch_edges_usb() {
        let mut usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        usb.set_serial_number(Some("DD-42".into()));
        let uh = usb.handle();
        uh.push_exchange_raw(0, 0, padded_cstr("DV1.2", 128)); // SHOW_DETECTOR_VERSION
        uh.push_exchange_raw(0, 0, padded_cstr("ANT", 128)); // SHOW_GATE
        uh.push_exchange_raw(0, 0, padded_cstr("ORT TTL", 32)); // LIST_SHUTDOWN
        uh.push_exchange_raw(0, 0, vec![]); // SET_DATA_APPLICATION
        uh.push_exchange_raw(0, 0, vec![]); // SET_MODE_PHA: CLEAR_ALL
        uh.push_exchange_raw(0, 0, vec![]); // SET_MODE_PHA: SET_MODE_PHA
        uh.push_exchange_raw(0, 0, vec![]); // SET_DATA 3-arg
        uh.push_exchange_raw(0, 0, 0x1234_5678_u32.to_be_bytes().to_vec()); // BACKDOOR USB

        let u_dart = DigiDart::from_transport(usb);
        assert_eq!(
            u_dart
                .send_ascii("SHOW_SNUM")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("$FDD-42\n")
        );
        assert_eq!(
            u_dart
                .send_ascii("SHOW_DETECTOR_VERSION")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("DV1.2\n")
        );
        assert_eq!(
            u_dart
                .send_ascii("SHOW_GATE")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("$F2ANT\n")
        );
        assert_eq!(
            u_dart
                .send_ascii("LIST_SHUTDOWN")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("ORT TTL\n")
        );
        assert_eq!(
            u_dart
                .send_ascii("SET_DATA_APPLICATION \"k1\",\"a\\nb\\$\\\\\"")
                .await
                .unwrap()
                .percent,
            "%000000069\r"
        );
        assert_eq!(
            u_dart.send_ascii("SET_MODE_PHA").await.unwrap().percent,
            "%000000069\r"
        );
        assert_eq!(
            u_dart
                .send_ascii("SET_DATA 10,20,30")
                .await
                .unwrap()
                .percent,
            "%000000069\r"
        );
        assert_eq!(
            u_dart.send_ascii("SET_DATA 10,20").await.unwrap().percent,
            format_percent(131, 132)
        );
        let bd = u_dart.send_ascii("BACKDOOR 1,2").await.unwrap();
        assert_eq!(bd.dollar.as_deref(), Some(format_g(0x1234_5678).as_str()));
        // Record too long (>512 B)
        let too_long = format!("SET_ID \"{}\"", "A".repeat(600));
        assert_eq!(
            u_dart.send_ascii(&too_long).await.unwrap().percent,
            "%130129085\r"
        );
        let ulog = uh.recorded_exchanges();
        assert_eq!(exchange_at(&ulog, 3).opcode, opcodes::SET_DATA_APPLICATION);
        assert_eq!(exchange_at(&ulog, 3).payload, b"k1\0a\nb\x1b\\\0".to_vec());
        assert_eq!(exchange_at(&ulog, 4).opcode, opcodes::CLEAR_ALL);
        assert_eq!(exchange_at(&ulog, 5).opcode, opcodes::SET_MODE_PHA);
        assert_eq!(exchange_at(&ulog, 7).opcode, opcodes::BACKDOOR);
        assert_eq!(exchange_at(&ulog, 7).retry, RetryPolicy::Never);
        assert_eq!(exchange_at(&ulog, 7).payload.len(), 8);
    }

    #[tokio::test]
    async fn additional_dispatch_edges_serial() {
        // RS-232: SHOW_SNUM remote (8 B), SHOW_DETECTOR_VERSION has $F (32 B), BACKDOOR 3 args status-only
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let sh = ser.handle();
        sh.push_exchange_raw(0, 0, padded_cstr("S12345", 8));
        sh.push_exchange_raw(0, 0, padded_cstr("SDV1", 32));
        sh.push_exchange_raw(0, 0, vec![]);

        let s_dart = DigiDart::from_transport(ser);
        assert_eq!(
            s_dart
                .send_ascii("SHOW_SNUM")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("$FS12345\n")
        );
        assert_eq!(
            s_dart
                .send_ascii("SHOW_DETECTOR_VERSION")
                .await
                .unwrap()
                .dollar
                .as_deref(),
            Some("$FSDV1\n")
        );
        let sbd = s_dart.send_ascii("BACKDOOR 1,2,3").await.unwrap();
        assert_eq!(sbd.dollar, None);
        assert_eq!(sbd.percent, "%000000069\r");

        let slog = sh.recorded_exchanges();
        assert_eq!(exchange_at(&slog, 0).opcode, opcodes::SHOW_SNUM_SERIAL);
        assert_eq!(exchange_at(&slog, 0).expected_rx_payload_len, 8);
        assert_eq!(exchange_at(&slog, 1).opcode, opcodes::SHOW_DETECTOR_VERSION);
        assert_eq!(exchange_at(&slog, 1).expected_rx_payload_len, 32);
        assert_eq!(exchange_at(&slog, 2).opcode, opcodes::BACKDOOR);
        assert_eq!(exchange_at(&slog, 2).payload.len(), 12);
        assert_eq!(exchange_at(&slog, 2).retry, RetryPolicy::Never);
    }

    #[tokio::test]
    async fn ascii_cache_invalidation_on_clears_and_set_data() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let uh = usb.handle();
        let dart = DigiDart::from_transport(usb);

        // CLEAR, CLEAR_ALL, CLEAR_DATA, SET_DATA (3-arg), SET_DATA (1-arg), SET_MODE_PHA, SET_MODE_SAMPLE
        for cmd in ["CLEAR", "CLEAR_ALL", "CLEAR_DATA", "SET_DATA 0,10,5"] {
            uh.push_exchange_raw(0, 0, vec![]);
            dart.lock_protocol()
                .await
                .set_sample_block_cache(0, vec![0xAA; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
            assert_eq!(dart.send_ascii(cmd).await.unwrap().percent, "%000000069\r");
            assert!(
                dart.lock_protocol().await.sample_block_cache().is_none(),
                "expected {cmd} to invalidate sample_block_cache"
            );
        }

        // 1-arg SET_DATA (uses cached window)
        dart.set_window(10, 20).await.unwrap();
        uh.push_exchange_raw(0, 0, vec![]);
        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xAA; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        assert_eq!(
            dart.send_ascii("SET_DATA 42").await.unwrap().percent,
            "%000000069\r"
        );
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        // SET_MODE_PHA (66) and SET_MODE_SAMPLE (68) invalidate cache on both ok and error
        for cmd in ["SET_MODE_PHA", "SET_MODE_SAMPLE"] {
            uh.push_exchange_raw(0, 0, vec![]); // CLEAR_ALL
            uh.push_exchange_raw(0, 0, vec![]); // target mode
            dart.lock_protocol()
                .await
                .set_sample_block_cache(0, vec![0xAA; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
            assert_eq!(dart.send_ascii(cmd).await.unwrap().percent, "%000000069\r");
            assert!(
                dart.lock_protocol().await.sample_block_cache().is_none(),
                "expected {cmd} to invalidate sample_block_cache"
            );

            uh.push_exchange_err(DigiDartError::Timeout);
            dart.lock_protocol()
                .await
                .set_sample_block_cache(0, vec![0xBB; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
            assert_eq!(dart.send_ascii(cmd).await, Err(DigiDartError::Timeout));
            assert!(
                dart.lock_protocol().await.sample_block_cache().is_none(),
                "expected {cmd} to invalidate sample_block_cache on error"
            );
        }
    }

    #[tokio::test]
    async fn ascii_cache_invalidation_on_transport_errors() {
        let usb = MockTransport::new(TransportKind::Usb, DigiDartModel::DigiDart);
        let uh = usb.handle();
        let dart = DigiDart::from_transport(usb);

        // 1-arg SET_DATA invalidates cache on error too
        dart.set_window(10, 20).await.unwrap();
        uh.push_exchange_err(DigiDartError::Timeout);
        dart.lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xBB; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        assert_eq!(
            dart.send_ascii("SET_DATA 42").await,
            Err(DigiDartError::Timeout)
        );
        assert!(dart.lock_protocol().await.sample_block_cache().is_none());

        // Firmware error on rounded setter must NOT mirror VALUE_ROUNDED into last_warnings
        uh.push_exchange_raw(0, 0x20, vec![]); // seed last_warnings = 0x20
        uh.push_exchange_raw(131, 135, vec![]); // SET_GAIN_FINE fails
        assert_eq!(
            dart.send_ascii("START").await.unwrap().percent,
            "%000032074\r"
        );
        let fg_err = dart.send_ascii("SET_GAIN_FINE 0.1").await.unwrap();
        assert_eq!(fg_err.percent, "%131135083\r");
        assert_eq!(dart.last_warnings().await.raw(), 0x20);

        // Unconditional invalidation on transport error across mutating/destructive commands
        for cmd in [
            "CLEAR",
            "CLEAR_ALL",
            "CLEAR_DATA",
            "SET_DATA 0,10,5",
            "SAMPLE",
            "CLEAR_SPECTRUM_ALL",
            "WRITE_SPECTRUM",
            "INITIALIZE",
            "RESET",
            "ERASE_FLASH_FULL",
            "OFF",
            "MOVE 0",
            "CLOSE_FILE_FLASH 0",
            "TEST 0",
            "READ_CONFIGURATION 0",
            "BACKDOOR 1,2",
        ] {
            uh.push_exchange_err(DigiDartError::Timeout);
            dart.lock_protocol()
                .await
                .set_sample_block_cache(0, vec![0xBB; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
            assert_eq!(dart.send_ascii(cmd).await, Err(DigiDartError::Timeout));
            assert!(
                dart.lock_protocol().await.sample_block_cache().is_none(),
                "expected {cmd} to invalidate sample_block_cache even on error"
            );
        }

        // Serial BACKDOOR error path also invalidates cache
        let ser = MockTransport::new(TransportKind::Serial, DigiDartModel::DigiDart);
        let sh = ser.handle();
        let s_dart = DigiDart::from_transport(ser);
        sh.push_exchange_err(DigiDartError::Timeout);
        s_dart
            .lock_protocol()
            .await
            .set_sample_block_cache(0, vec![0xCC; opcodes::RAW_SPECTRUM_BLOCK_BYTES]);
        assert_eq!(
            s_dart.send_ascii("BACKDOOR 1,2,3").await,
            Err(DigiDartError::Timeout)
        );
        assert!(s_dart.lock_protocol().await.sample_block_cache().is_none());
    }

    #[cfg(feature = "serde")]
    #[test]
    fn ascii_response_and_percent_error_serde_round_trip() {
        let resp = AsciiResponse::from_status(1, 48, Some("$A001246\n".to_owned()));
        let json = serde_json::to_string(&resp).unwrap();
        assert_eq!(serde_json::from_str::<AsciiResponse>(&json).unwrap(), resp);

        let pe = PercentError::new(130, 128);
        let pe_json = serde_json::to_string(&pe).unwrap();
        assert_eq!(serde_json::from_str::<PercentError>(&pe_json).unwrap(), pe);
    }
}
