//! Dynamic settings schema construction and `VSFR` cache-to-settings map population.

use std::collections::HashMap;

use super::RadiacodeDriver;
use super::vsfr::{
    IDX_CR_LEV1, IDX_CR_LEV2, IDX_CR_UNITS, IDX_DEVICE_LANG, IDX_DISP_BRT, IDX_DISP_DIR,
    IDX_DISP_OFF_TIME, IDX_DR_LEV1, IDX_DR_LEV2, IDX_DS_LEV1, IDX_DS_LEV2, IDX_DS_UNITS,
    IDX_LEDS_ON, IDX_SOUND_CTRL, IDX_SOUND_ON, IDX_USE_NSV_H, IDX_VIBRO_CTRL, IDX_VIBRO_ON,
    PROBED_VSFRS,
};
use crate::device_wrapper_base::{SettingDescriptor, SettingKind, SettingValue};
use crate::devices::radiacode::protocol::ctrl_flags;
use crate::driver::calibration_poly_schema;

pub(super) fn build_settings_schema(has_spec: bool, mask: u32) -> Vec<SettingDescriptor> {
    let mut schema = Vec::new();
    push_audio_haptics_schema(mask, &mut schema);
    push_display_schema(mask, &mut schema);
    push_alarms_units_schema(mask, &mut schema);

    // One-shot hardware actions (exposed whenever control VSFRs are active on the device)
    if (mask & !1) != 0 {
        schema.push(SettingDescriptor {
            id: "locate_beep",
            group: "Device Actions",
            label: "Find Device (Beep / Vibrate)",
            kind: SettingKind::Action,
            default_value: SettingValue::Action,
            live_apply: false,
        });
        schema.push(SettingDescriptor {
            id: "reset_dose",
            group: "Device Actions",
            label: "Reset Accumulated Dose",
            kind: SettingKind::Action,
            default_value: SettingValue::Action,
            live_apply: false,
        });
        schema.push(SettingDescriptor {
            id: "power_off",
            group: "Device Actions",
            label: "Power Off Detector",
            kind: SettingKind::Action,
            default_value: SettingValue::Action,
            live_apply: false,
        });
    }

    if has_spec {
        schema.push(calibration_poly_schema(2));
    }

    schema
}

pub(super) fn populate_vsfr_settings_map(
    cache: &[Option<u32>; PROBED_VSFRS.len()],
    out: &mut HashMap<String, SettingValue>,
) {
    populate_vsfr_device_settings(cache, out);
    populate_vsfr_alarm_unit_settings(cache, out);
}

fn populate_vsfr_alarm_unit_settings(
    cache: &[Option<u32>; PROBED_VSFRS.len()],
    out: &mut HashMap<String, SettingValue>,
) {
    if let Some(val) = cache[IDX_DS_UNITS] {
        out.insert(
            "dose_units".to_owned(),
            SettingValue::Choice(if val != 0 { "Sv" } else { "R" }.to_owned()),
        );
    }
    if let Some(val) = cache[IDX_CR_UNITS] {
        out.insert(
            "count_rate_units".to_owned(),
            SettingValue::Choice(if val != 0 { "CPM" } else { "CPS" }.to_owned()),
        );
    }
    if let Some(val) = cache[IDX_USE_NSV_H] {
        out.insert("use_nsv_h".to_owned(), SettingValue::Bool(val != 0));
    }
    if let Some(val) = cache[IDX_DR_LEV1] {
        out.insert(
            "alarm_dr_l1_usv_h".to_owned(),
            SettingValue::Float(f64::from(val) / 100.0_f64),
        );
    }
    if let Some(val) = cache[IDX_DR_LEV2] {
        out.insert(
            "alarm_dr_l2_usv_h".to_owned(),
            SettingValue::Float(f64::from(val) / 100.0_f64),
        );
    }
    if let Some(val) = cache[IDX_DS_LEV1] {
        out.insert(
            "alarm_dose_l1_usv".to_owned(),
            SettingValue::Float(f64::from(val) / 100.0_f64),
        );
    }
    if let Some(val) = cache[IDX_DS_LEV2] {
        out.insert(
            "alarm_dose_l2_usv".to_owned(),
            SettingValue::Float(f64::from(val) / 100.0_f64),
        );
    }
    if let Some(val) = cache[IDX_CR_LEV1] {
        out.insert(
            "alarm_cr_l1_cps".to_owned(),
            SettingValue::Float(f64::from(val) / 10.0_f64),
        );
    }
    if let Some(val) = cache[IDX_CR_LEV2] {
        out.insert(
            "alarm_cr_l2_cps".to_owned(),
            SettingValue::Float(f64::from(val) / 10.0_f64),
        );
    }
}

fn populate_vsfr_device_settings(
    cache: &[Option<u32>; PROBED_VSFRS.len()],
    out: &mut HashMap<String, SettingValue>,
) {
    if let Some(val) = cache[IDX_SOUND_ON] {
        out.insert("sound_on".to_owned(), SettingValue::Bool(val != 0));
    }
    if let Some(ctrl) = cache[IDX_SOUND_CTRL] {
        out.insert(
            "sound_clicks".to_owned(),
            SettingValue::Bool((ctrl & ctrl_flags::CLICKS) != 0),
        );
        out.insert(
            "sound_buttons".to_owned(),
            SettingValue::Bool((ctrl & ctrl_flags::BUTTONS) != 0),
        );
        out.insert(
            "sound_alarms".to_owned(),
            SettingValue::Bool((ctrl & ctrl_flags::ALARMS) != 0),
        );
    }
    if let Some(val) = cache[IDX_VIBRO_ON] {
        out.insert("vibro_on".to_owned(), SettingValue::Bool(val != 0));
    }
    if let Some(ctrl) = cache[IDX_VIBRO_CTRL] {
        out.insert(
            "vibro_buttons".to_owned(),
            SettingValue::Bool((ctrl & ctrl_flags::BUTTONS) != 0),
        );
        out.insert(
            "vibro_alarms".to_owned(),
            SettingValue::Bool((ctrl & ctrl_flags::ALARMS) != 0),
        );
    }
    if let Some(val) = cache[IDX_LEDS_ON] {
        out.insert("leds_on".to_owned(), SettingValue::Bool(val != 0));
    }
    if let Some(val) = cache[IDX_DISP_BRT] {
        out.insert(
            "display_brightness".to_owned(),
            SettingValue::Int(i64::from(val.min(9))),
        );
    }
    if let Some(val) = cache[IDX_DISP_OFF_TIME] {
        out.insert(
            "display_off_time".to_owned(),
            SettingValue::Choice(RadiacodeDriver::decode_disp_off_time(val).to_owned()),
        );
    }
    if let Some(val) = cache[IDX_DISP_DIR] {
        out.insert(
            "display_direction".to_owned(),
            SettingValue::Choice(RadiacodeDriver::decode_disp_dir(val).to_owned()),
        );
    }
    if let Some(val) = cache[IDX_DEVICE_LANG] {
        out.insert(
            "device_language".to_owned(),
            SettingValue::Choice(RadiacodeDriver::decode_device_lang(val).to_owned()),
        );
    }
}

fn push_alarms_schema(mask: u32, schema: &mut Vec<SettingDescriptor>) {
    let has = |idx: usize| ((mask >> idx) & 1) != 0;
    if has(IDX_DR_LEV1) {
        schema.push(SettingDescriptor {
            id: "alarm_dr_l1_usv_h",
            group: "Alarms & Units",
            label: "Dose Rate Alarm L1",
            kind: SettingKind::Float {
                min: 0.0_f64,
                max: 100_000.0_f64,
                step: 0.05_f64,
                unit: "µSv/h",
            },
            default_value: SettingValue::Float(0.6_f64),
            live_apply: false,
        });
    }
    if has(IDX_DR_LEV2) {
        schema.push(SettingDescriptor {
            id: "alarm_dr_l2_usv_h",
            group: "Alarms & Units",
            label: "Dose Rate Alarm L2",
            kind: SettingKind::Float {
                min: 0.0_f64,
                max: 100_000.0_f64,
                step: 0.1_f64,
                unit: "µSv/h",
            },
            default_value: SettingValue::Float(1.0_f64),
            live_apply: false,
        });
    }
    if has(IDX_DS_LEV1) {
        schema.push(SettingDescriptor {
            id: "alarm_dose_l1_usv",
            group: "Alarms & Units",
            label: "Accumulated Dose Alarm L1",
            kind: SettingKind::Float {
                min: 0.0_f64,
                max: 10_000_000.0_f64,
                step: 1.0_f64,
                unit: "µSv",
            },
            default_value: SettingValue::Float(100.0_f64),
            live_apply: false,
        });
    }
    if has(IDX_DS_LEV2) {
        schema.push(SettingDescriptor {
            id: "alarm_dose_l2_usv",
            group: "Alarms & Units",
            label: "Accumulated Dose Alarm L2",
            kind: SettingKind::Float {
                min: 0.0_f64,
                max: 10_000_000.0_f64,
                step: 10.0_f64,
                unit: "µSv",
            },
            default_value: SettingValue::Float(1000.0_f64),
            live_apply: false,
        });
    }
    if has(IDX_CR_LEV1) {
        schema.push(SettingDescriptor {
            id: "alarm_cr_l1_cps",
            group: "Alarms & Units",
            label: "Count Rate Alarm L1",
            kind: SettingKind::Float {
                min: 0.0_f64,
                max: 1_000_000.0_f64,
                step: 1.0_f64,
                unit: "CPS",
            },
            default_value: SettingValue::Float(25.0_f64),
            live_apply: false,
        });
    }
    if has(IDX_CR_LEV2) {
        schema.push(SettingDescriptor {
            id: "alarm_cr_l2_cps",
            group: "Alarms & Units",
            label: "Count Rate Alarm L2",
            kind: SettingKind::Float {
                min: 0.0_f64,
                max: 1_000_000.0_f64,
                step: 5.0_f64,
                unit: "CPS",
            },
            default_value: SettingValue::Float(100.0_f64),
            live_apply: false,
        });
    }
}

fn push_alarms_units_schema(mask: u32, schema: &mut Vec<SettingDescriptor>) {
    push_units_schema(mask, schema);
    push_alarms_schema(mask, schema);
}

fn push_audio_haptics_schema(mask: u32, schema: &mut Vec<SettingDescriptor>) {
    let has = |idx: usize| ((mask >> idx) & 1) != 0;
    if has(IDX_SOUND_ON) {
        schema.push(SettingDescriptor {
            id: "sound_on",
            group: "Audio & Haptics",
            label: "Sound Master",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(true),
            live_apply: true,
        });
    }
    if has(IDX_SOUND_CTRL) {
        schema.push(SettingDescriptor {
            id: "sound_clicks",
            group: "Audio & Haptics",
            label: "Particle Clicks",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(false),
            live_apply: true,
        });
        schema.push(SettingDescriptor {
            id: "sound_buttons",
            group: "Audio & Haptics",
            label: "Button Beeps",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(true),
            live_apply: true,
        });
        schema.push(SettingDescriptor {
            id: "sound_alarms",
            group: "Audio & Haptics",
            label: "Alarm Sounds",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(true),
            live_apply: true,
        });
    }
    if has(IDX_VIBRO_ON) {
        schema.push(SettingDescriptor {
            id: "vibro_on",
            group: "Audio & Haptics",
            label: "Vibration Master",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(true),
            live_apply: true,
        });
    }
    if has(IDX_VIBRO_CTRL) {
        schema.push(SettingDescriptor {
            id: "vibro_buttons",
            group: "Audio & Haptics",
            label: "Vibration on Buttons",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(false),
            live_apply: true,
        });
        schema.push(SettingDescriptor {
            id: "vibro_alarms",
            group: "Audio & Haptics",
            label: "Vibration on Alarms",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(true),
            live_apply: true,
        });
    }
    if has(IDX_LEDS_ON) {
        schema.push(SettingDescriptor {
            id: "leds_on",
            group: "Audio & Haptics",
            label: "Status LEDs",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(true),
            live_apply: true,
        });
    }
}

fn push_display_schema(mask: u32, schema: &mut Vec<SettingDescriptor>) {
    let has = |idx: usize| ((mask >> idx) & 1) != 0;
    // Display (automatically omitted on screenless RadiaCode Zero / RC-410)
    if has(IDX_DISP_BRT) {
        schema.push(SettingDescriptor {
            id: "display_brightness",
            group: "Display",
            label: "Brightness",
            kind: SettingKind::Int {
                min: 0,
                max: 9,
                unit: "",
            },
            default_value: SettingValue::Int(5),
            live_apply: false,
        });
    }
    if has(IDX_DISP_OFF_TIME) {
        schema.push(SettingDescriptor {
            id: "display_off_time",
            group: "Display",
            label: "Auto-Off Timeout",
            kind: SettingKind::Choice {
                options: vec![
                    "5 s".to_owned(),
                    "10 s".to_owned(),
                    "15 s".to_owned(),
                    "30 s".to_owned(),
                ],
            },
            default_value: SettingValue::Choice("15 s".to_owned()),
            live_apply: true,
        });
    }
    if has(IDX_DISP_DIR) {
        schema.push(SettingDescriptor {
            id: "display_direction",
            group: "Display",
            label: "Orientation",
            kind: SettingKind::Choice {
                options: vec!["Auto".to_owned(), "Right".to_owned(), "Left".to_owned()],
            },
            default_value: SettingValue::Choice("Auto".to_owned()),
            live_apply: true,
        });
    }
    if has(IDX_DEVICE_LANG) {
        schema.push(SettingDescriptor {
            id: "device_language",
            group: "Display",
            label: "Device Language",
            kind: SettingKind::Choice {
                options: vec!["English".to_owned(), "Russian".to_owned()],
            },
            default_value: SettingValue::Choice("English".to_owned()),
            live_apply: true,
        });
    }
}

fn push_units_schema(mask: u32, schema: &mut Vec<SettingDescriptor>) {
    let has = |idx: usize| ((mask >> idx) & 1) != 0;
    if has(IDX_DS_UNITS) {
        schema.push(SettingDescriptor {
            id: "dose_units",
            group: "Alarms & Units",
            label: "Dose Units",
            kind: SettingKind::Choice {
                options: vec!["Sv".to_owned(), "R".to_owned()],
            },
            default_value: SettingValue::Choice("Sv".to_owned()),
            live_apply: true,
        });
    }
    if has(IDX_CR_UNITS) {
        schema.push(SettingDescriptor {
            id: "count_rate_units",
            group: "Alarms & Units",
            label: "Count Rate Units",
            kind: SettingKind::Choice {
                options: vec!["CPS".to_owned(), "CPM".to_owned()],
            },
            default_value: SettingValue::Choice("CPS".to_owned()),
            live_apply: true,
        });
    }
    if has(IDX_USE_NSV_H) {
        schema.push(SettingDescriptor {
            id: "use_nsv_h",
            group: "Alarms & Units",
            label: "Display Dose Rate in nSv/h",
            kind: SettingKind::Bool,
            default_value: SettingValue::Bool(false),
            live_apply: true,
        });
    }
}
