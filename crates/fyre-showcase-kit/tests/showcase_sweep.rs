//! Conformance Test Category 9: 16-Route Zero-Diagnostic Showcase Sweep + Interactive Flows.

use fyre_bridge::{FyreDesktopTarget, FyreHost, FyreNodeId};
use fyre_iced::FyreMessage;
use fyre_showcase_kit::{SHOWCASE_ROUTES, ShowcaseController, run_headless_check};

#[test]
fn cat9_all_16_routes_zero_unexpected_diagnostics() {
    assert_eq!(SHOWCASE_ROUTES.len(), 16);
    let report = run_headless_check(None).expect("16-route headless sweep passed");
    assert_eq!(report.routes_checked, 16);
    assert!(report.total_nodes_rendered > 100);
    assert!(report.resiliency_diagnostics >= 5);
    assert!(report.unexpected_diagnostics.is_empty());
}

#[test]
fn showcase_interactive_counter_accept_negotiation_and_clipboard() {
    let mut ctrl = ShowcaseController::boot("/counter");
    let tab = ctrl.tab_id;

    // 1. Click Increment button on `/counter` -> live RenderOp::SetText update.
    let inc_id: FyreNodeId = ctrl
        .engine
        .tab(tab)
        .and_then(|s| s.store.find_by_attr_id("counter-inc"))
        .expect("counter-inc button");
    let _ = ctrl.handle_fyre_message(FyreMessage::Activate(inc_id));
    let val_id = ctrl
        .engine
        .tab(tab)
        .and_then(|s| s.store.find_by_attr_id("counter-value"))
        .expect("counter-value heading");
    assert_eq!(ctrl.engine.tab(tab).unwrap().store.text_content(val_id), "Count: 1");

    // 2. Navigate to `/desktop-native` and switch to macOS Quartz preset.
    ctrl.navigate("/desktop-native");
    let mac_btn = ctrl
        .engine
        .tab(tab)
        .and_then(|s| s.store.find_by_attr_id("preset-macos"))
        .expect("preset-macos button");
    let _ = ctrl.handle_fyre_message(FyreMessage::Activate(mac_btn));
    assert_eq!(ctrl.engine.host().client_profile().target, FyreDesktopTarget::Macos);
    assert!(ctrl.active_vml.contains("target=macos"));

    // 3. Copy source via `fyre.clipboard`.
    ctrl.copy_to_clipboard("<Column/>").expect("copy via fyre.clipboard");
    assert_eq!(ctrl.engine.clipboard().read_text(), "<Column/>");
}
