//! Round-trip and statistical-convergence tests for all 18 `--debug` mock clients.

use crate::device_wrapper_base::SettingValue;

use super::synth::{NuclidePreset, NuclideSampler, SamplerConfig};
use super::{DebugMockKind, connect_debug_mock};

#[test]
fn debug_mock_kind_parse_list_handles_all_and_subsets() {
    assert_eq!(
        DebugMockKind::parse_list("all").unwrap(),
        DebugMockKind::all()
    );
    assert_eq!(DebugMockKind::all().len(), 18);
    assert_eq!(
        DebugMockKind::parse_list("radiacode, raysid, radiacode-103g").unwrap(),
        vec![DebugMockKind::Radiacode103G, DebugMockKind::Raysid]
    );
    assert_eq!(
        DebugMockKind::parse_list("digibase-rh,digidart-lf,micro-detective,r400,rc-410").unwrap(),
        vec![
            DebugMockKind::DigiBaseRh,
            DebugMockKind::DigiDartLf,
            DebugMockKind::MicroDetectiveUsb,
            DebugMockKind::Identifinder400,
            DebugMockKind::RadiacodeZero,
        ]
    );
    drop(DebugMockKind::parse_list("unknown-device").unwrap_err());
    drop(DebugMockKind::parse_list(" , ").unwrap_err());
}

#[test]
fn nuclide_sampler_statistically_converges_to_photopeak() {
    let mut sampler = NuclideSampler::new(SamplerConfig {
        calib: [0.0_f64, 2.0_f64, 0.0_f64],
        channels: 1024,
        fwhm_at_662_kev: 40.0_f64,
        mean_cps: 500.0_f64,
        nuclide: NuclidePreset::Cs137,
        seed: 0x1234_5678,
    });
    sampler.sample_dt(20.0_f64);
    let (peak_ch, &peak_cnt) = sampler
        .counts()
        .iter()
        .enumerate()
        .max_by_key(|&(_, cnt)| cnt)
        .unwrap();
    // 661.7 keV / 2.0 keV/ch ~= channel 331
    assert!(
        (320..=342).contains(&peak_ch),
        "expected Cs-137 photopeak near ch 331, got ch {peak_ch} (counts={peak_cnt})"
    );
    assert!(peak_cnt > 50);
}

#[tokio::test]
async fn every_debug_mock_connects_reads_and_applies_settings() {
    for &kind in DebugMockKind::all() {
        let connected = connect_debug_mock(kind);
        connected.driver.on_reconnect().await.unwrap();
        let info = connected.driver.info();
        assert!(
            !info.name.is_empty(),
            "{kind:?} returned an empty device name"
        );
        let values = connected.driver.read_settings().await.unwrap();
        if !info.settings_schema.is_empty() || !info.supported_settings.is_empty() {
            assert!(
                !values.is_empty(),
                "{kind:?} returned empty settings map despite non-empty settings schema"
            );
        }
        // RadiaCode Zero (RC-410) is dosimeter-only and omits Display settings.
        if kind == DebugMockKind::RadiacodeZero {
            assert_eq!(info.channels, 0);
            assert!(!info.settings_schema.iter().any(|desc| desc.id == "disp_brt"));
        }
        drop(connected.link.close().await);
    }

    // Verify stateful settings write -> readback on RadiaCode, RaySID, and digiDART debug mocks.
    let rc = connect_debug_mock(DebugMockKind::Radiacode103G);
    rc.driver.on_reconnect().await.unwrap();
    rc.driver
        .apply_setting("leds_on", SettingValue::Bool(false))
        .await
        .unwrap();
    let rc_vals = rc.driver.read_settings().await.unwrap();
    assert_eq!(rc_vals.get("leds_on"), Some(&SettingValue::Bool(false)));
    drop(rc.link.close().await);

    let rs = connect_debug_mock(DebugMockKind::Raysid);
    rs.driver.on_reconnect().await.unwrap();
    rs.driver
        .apply_setting("ticks_scale", SettingValue::Int(42))
        .await
        .unwrap();
    let rs_vals = rs.driver.read_settings().await.unwrap();
    assert_eq!(rs_vals.get("ticks_scale"), Some(&SettingValue::Int(42)));
    drop(rs.link.close().await);

    let dd = connect_debug_mock(DebugMockKind::DigiDart);
    dd.driver.on_reconnect().await.unwrap();
    dd.driver
        .apply_setting("lld", SettingValue::Int(55))
        .await
        .unwrap();
    let dd_vals = dd.driver.read_settings().await.unwrap();
    assert_eq!(dd_vals.get("lld"), Some(&SettingValue::Int(55)));
    drop(dd.link.close().await);

    let dx_http = connect_debug_mock(DebugMockKind::DetectiveXHttp);
    dx_http.driver.on_reconnect().await.unwrap();
    let dx_spec = dx_http.driver.read_spectrum().await.unwrap();
    assert_eq!(dx_spec.y_axis.len(), dx_http.driver.info().channels);
    drop(dx_http.link.close().await);
}

#[tokio::test]
async fn every_spectrometer_debug_mock_reports_live_time_and_spectrum() {
    let mut failures = Vec::new();
    for &kind in DebugMockKind::all() {
        let connected = connect_debug_mock(kind);
        connected.driver.on_reconnect().await.unwrap();
        let info = connected.driver.info();
        if kind == DebugMockKind::Identifinder400 {
            tokio::time::sleep(std::time::Duration::from_millis(650)).await;
        } else if kind == DebugMockKind::Mock || kind == DebugMockKind::Raysid {
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        }
        let rt = connected.driver.read_realtime().await.unwrap();
        let _status = connected.driver.read_status().await.unwrap();
        if info.channels > 0 {
            let spec = connected.driver.read_spectrum().await.unwrap();
            let total: f64 = spec.y_axis.iter().sum();
            if spec.y_axis.len() != info.channels {
                failures.push(format!(
                    "{kind:?}: ch {} != {}",
                    spec.y_axis.len(),
                    info.channels
                ));
            }
            if spec.live_time <= 0.0_f64 {
                failures.push(format!("{kind:?}: live_time={}", spec.live_time));
            }
            if total <= 0.0_f64 {
                failures.push(format!("{kind:?}: empty spectrum"));
            }
        } else if rt.cps <= 0.0_f64 {
            failures.push(format!("{kind:?}: dosimeter cps={}", rt.cps));
        }
        drop(connected.link.close().await);
    }
    assert!(failures.is_empty(), "failures: {failures:#?}");
}
