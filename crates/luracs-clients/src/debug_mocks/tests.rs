//! Round-trip verification tests for all `--debug` mock clients.

use crate::device_wrapper_base::SettingValue;

use super::{DebugMockKind, connect_debug_mock};

#[test]
fn debug_mock_kind_parse_list_handles_all_and_subsets() {
    assert_eq!(
        DebugMockKind::parse_list("all").unwrap(),
        DebugMockKind::all()
    );
    assert_eq!(
        DebugMockKind::parse_list("radiacode, raysid, radiacode").unwrap(),
        vec![DebugMockKind::Radiacode, DebugMockKind::Raysid]
    );
    assert_eq!(
        DebugMockKind::parse_list("digibase-e,detective_x_usb").unwrap(),
        vec![DebugMockKind::DigiBaseEthernet, DebugMockKind::DetectiveXUsb]
    );
    drop(DebugMockKind::parse_list("unknown-device").unwrap_err());
    drop(DebugMockKind::parse_list(" , ").unwrap_err());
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
    }

    // Verify stateful settings write -> readback on RadiaCode, RaySID, and digiDART debug mocks.
    let rc = connect_debug_mock(DebugMockKind::Radiacode);
    rc.driver.on_reconnect().await.unwrap();
    rc.driver
        .apply_setting("leds_on", SettingValue::Bool(false))
        .await
        .unwrap();
    let rc_vals = rc.driver.read_settings().await.unwrap();
    assert_eq!(rc_vals.get("leds_on"), Some(&SettingValue::Bool(false)));

    let rs = connect_debug_mock(DebugMockKind::Raysid);
    rs.driver.on_reconnect().await.unwrap();
    rs.driver
        .apply_setting("ticks_scale", SettingValue::Int(42))
        .await
        .unwrap();
    let rs_vals = rs.driver.read_settings().await.unwrap();
    assert_eq!(rs_vals.get("ticks_scale"), Some(&SettingValue::Int(42)));

    let dd = connect_debug_mock(DebugMockKind::DigiDart);
    dd.driver.on_reconnect().await.unwrap();
    dd.driver
        .apply_setting("lld", SettingValue::Int(55))
        .await
        .unwrap();
    let dd_vals = dd.driver.read_settings().await.unwrap();
    assert_eq!(dd_vals.get("lld"), Some(&SettingValue::Int(55)));

    let dx_http = connect_debug_mock(DebugMockKind::DetectiveXHttp);
    dx_http.driver.on_reconnect().await.unwrap();
    let dx_spec = dx_http.driver.read_spectrum().await.unwrap();
    assert_eq!(dx_spec.y_axis.len(), dx_http.driver.info().channels);
}
