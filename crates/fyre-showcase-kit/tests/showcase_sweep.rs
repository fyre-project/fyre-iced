//! Conformance Test Category 9: 16-Route Zero-Diagnostic Showcase Sweep + Honest Interactive Flows.

use fyre_bridge::{
    FyreColorScheme, FyreControlState, FyreDesktopTarget, FyreDialogResponse, FyreHost, FyreNodeId,
};
use fyre_iced::{FyreMessage, is_radio_selected};
use fyre_showcase_kit::{
    SHOWCASE_ROUTES, ShowcaseApp, ShowcaseController, ShowcaseMessage, ShowcaseOptions,
    highlight_vml_line, run_headless_check,
};
use iced::Size;
use iced::widget::text_editor;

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

    // 2. Navigate to `/desktop-native`, switch to macOS Quartz preset, and toggle Light/Dark theme.
    ctrl.navigate("/desktop-native");
    let mac_btn = ctrl
        .engine
        .tab(tab)
        .and_then(|s| s.store.find_by_attr_id("preset-macos"))
        .expect("preset-macos button");
    let _ = ctrl.handle_fyre_message(FyreMessage::Activate(mac_btn));
    assert_eq!(ctrl.engine.host().client_profile().target, FyreDesktopTarget::Macos);
    assert!(ctrl.active_vml.contains("target=macos"));

    let scheme_before = ctrl.engine.host().client_profile().color_scheme;
    ctrl.toggle_color_scheme();
    let scheme_after = ctrl.engine.host().client_profile().color_scheme;
    assert_ne!(scheme_before, scheme_after);
    assert!(
        ctrl.active_vml.contains(scheme_after.as_str()),
        "/desktop-native should refresh on theme toggle"
    );

    // 3. Copy source via `fyre.clipboard`.
    ctrl.copy_to_clipboard("<Column/>").expect("copy via fyre.clipboard");
    assert_eq!(ctrl.engine.clipboard().read_text(), "<Column/>");
}

#[test]
fn showcase_interactive_forms_text_editor_radio_combobox_slider_and_echo() {
    let mut ctrl = ShowcaseController::boot("/forms");
    let tab = ctrl.tab_id;

    let wgpu_id = ctrl.engine.tab(tab).unwrap().store.find_by_attr_id("form-radio-wgpu").unwrap();
    let skia_id = ctrl.engine.tab(tab).unwrap().store.find_by_attr_id("form-radio-skia").unwrap();
    let dis_id =
        ctrl.engine.tab(tab).unwrap().store.find_by_attr_id("form-radio-disabled").unwrap();
    let combo_id = ctrl.engine.tab(tab).unwrap().store.find_by_attr_id("form-combo").unwrap();
    let slider_id = ctrl.engine.tab(tab).unwrap().store.find_by_attr_id("form-slider").unwrap();
    let notes_id = ctrl.engine.tab(tab).unwrap().store.find_by_attr_id("form-notes").unwrap();
    let echo_id = ctrl.engine.tab(tab).unwrap().store.find_by_attr_id("form-echo").unwrap();

    // 1. Radio initial selection: ONLY wgpu is selected, NEVER both!
    {
        let store = &ctrl.engine.tab(tab).unwrap().store;
        assert!(is_radio_selected(store.node(wgpu_id).unwrap()));
        assert!(!is_radio_selected(store.node(skia_id).unwrap()));
        assert!(!is_radio_selected(store.node(dis_id).unwrap()));
    }

    // Select skia -> wgpu MUST be deselected and #form-echo MUST update!
    let _ = ctrl.handle_fyre_message(FyreMessage::RadioSelected(skia_id, "skia".to_owned()));
    {
        let store = &ctrl.engine.tab(tab).unwrap().store;
        assert!(!is_radio_selected(store.node(wgpu_id).unwrap()));
        assert!(is_radio_selected(store.node(skia_id).unwrap()));
        assert!(store.text_content(echo_id).contains("skia"));
    }

    // Disabled radio MUST NOT steal selection!
    let _ = ctrl.handle_fyre_message(FyreMessage::RadioSelected(dis_id, "gl".to_owned()));
    {
        let store = &ctrl.engine.tab(tab).unwrap().store;
        assert!(is_radio_selected(store.node(skia_id).unwrap()));
        assert!(!is_radio_selected(store.node(dis_id).unwrap()));
    }

    // 2. ComboBox selection updates state & echo cleanly.
    let _ = ctrl.handle_fyre_message(FyreMessage::SelectionChanged(combo_id, "Quartz".to_owned()));
    {
        let store = &ctrl.engine.tab(tab).unwrap().store;
        assert_eq!(
            store.node(combo_id).unwrap().control_state.as_ref().and_then(FyreControlState::as_selection),
            Some("Quartz")
        );
        assert!(store.text_content(echo_id).contains("Quartz"));
    }

    // 3. Slider numeric update updates state & echo cleanly.
    let _ = ctrl.handle_fyre_message(FyreMessage::NumericChanged(slider_id, 85.0));
    {
        let store = &ctrl.engine.tab(tab).unwrap().store;
        assert_eq!(
            store.node(slider_id).unwrap().control_state.as_ref().and_then(FyreControlState::as_number),
            Some(85.0)
        );
        assert!(store.text_content(echo_id).contains("85"));
    }

    // 4. TextEditor multi-keystroke typing preserves forward order & cursor!
    let _ = ctrl.handle_fyre_message(FyreMessage::TextEditorAction(
        notes_id,
        text_editor::Action::SelectAll,
    ));
    let _ = ctrl.handle_fyre_message(FyreMessage::TextEditorAction(
        notes_id,
        text_editor::Action::Edit(text_editor::Edit::Backspace),
    ));
    for ch in ['h', 'e', 'l', 'l', 'o'] {
        let _ = ctrl.handle_fyre_message(FyreMessage::TextEditorAction(
            notes_id,
            text_editor::Action::Edit(text_editor::Edit::Insert(ch)),
        ));
    }
    let rev_before_move = ctrl.engine.tab(tab).unwrap().store.node(notes_id).unwrap().revision;
    let _ = ctrl.handle_fyre_message(FyreMessage::TextEditorAction(
        notes_id,
        text_editor::Action::Move(text_editor::Motion::Left),
    ));
    {
        let session = ctrl.engine.tab(tab).unwrap();
        let (_, content) = session.render_state.text_editors.get(&notes_id).unwrap();
        assert_eq!(content.text(), "hello");
        assert_eq!(content.cursor().position.column, 4);
        assert_eq!(session.store.node(notes_id).unwrap().revision, rev_before_move);
    }
}

#[test]
fn showcase_interactive_benchmark_200_ops_tabs_disclosure_lifecycle_modals_and_resize() {
    let (mut app, _) = ShowcaseApp::new(ShowcaseOptions {
        initial_route: "/benchmark".to_owned(),
        show_inspector: true,
    });
    let tab = app.controller.tab_id;

    // 1. `/benchmark` MUST insert 200 real incremental rows (NOT 24 rows via full reload!).
    let bench_btn = app
        .controller
        .engine
        .tab(tab)
        .unwrap()
        .store
        .find_by_attr_id("bench-run-200")
        .unwrap();
    let _ = app.update(ShowcaseMessage::Fyre(FyreMessage::Activate(bench_btn)));
    {
        let store = &app.controller.engine.tab(tab).unwrap().store;
        let list_id = store.find_by_attr_id("bench-list").unwrap();
        assert_eq!(
            store.node(list_id).unwrap().child_ids.len(),
            200,
            "benchmark must insert 200 real incremental rows"
        );
        let telemetry_id = store.find_by_attr_id("bench-telemetry").unwrap();
        assert!(store.text_content(telemetry_id).contains("200 incremental ops"));
    }

    // 2. `/collections` TabView switching + Selectable <List> feedback.
    let _ = app.update(ShowcaseMessage::SelectRoute("/collections".to_owned()));
    let tv_id = app
        .controller
        .engine
        .tab(tab)
        .unwrap()
        .store
        .find_by_attr_id("collections-tabs")
        .unwrap();
    let _ = app.update(ShowcaseMessage::Fyre(FyreMessage::SelectionChanged(
        tv_id,
        "selectable".to_owned(),
    )));
    let list_id = app
        .controller
        .engine
        .tab(tab)
        .unwrap()
        .store
        .find_by_attr_id("collections-list")
        .unwrap();
    let _ = app.update(ShowcaseMessage::Fyre(FyreMessage::SelectionChanged(
        list_id,
        "macOS Quartz".to_owned(),
    )));
    let status_id = app
        .controller
        .engine
        .tab(tab)
        .unwrap()
        .store
        .find_by_attr_id("list-selection-status")
        .unwrap();
    assert!(
        app.controller
            .engine
            .tab(tab)
            .unwrap()
            .store
            .text_content(status_id)
            .contains("macOS Quartz")
    );

    // 3. `/layout` DisclosureGroup toggle.
    let _ = app.update(ShowcaseMessage::SelectRoute("/layout".to_owned()));
    let dg_id = app
        .controller
        .engine
        .tab(tab)
        .unwrap()
        .store
        .find_by_attr_id("layout-disclosure")
        .unwrap();
    let _ = app.update(ShowcaseMessage::Fyre(FyreMessage::ToggleChanged(dg_id, false)));
    assert_eq!(
        app.controller
            .engine
            .tab(tab)
            .unwrap()
            .store
            .node(dg_id)
            .unwrap()
            .control_state
            .as_ref()
            .and_then(FyreControlState::as_bool),
        Some(false)
    );

    // 4. `/navigation` Prompt dialog feedback + distinct Sheet vs FullScreenCover.
    let _ = app.update(ShowcaseMessage::SelectRoute("/navigation".to_owned()));
    let prompt_btn = app
        .controller
        .engine
        .tab(tab)
        .unwrap()
        .store
        .find_by_attr_id("dlg-prompt")
        .unwrap();
    let _ = app.update(ShowcaseMessage::Fyre(FyreMessage::Activate(prompt_btn)));
    let req_id = app
        .controller
        .engine
        .tab(tab)
        .unwrap()
        .navigation
        .front_dialog()
        .expect("prompt dialog queued")
        .id;
    let _ = app.update(ShowcaseMessage::Fyre(FyreMessage::RespondDialog(
        req_id,
        FyreDialogResponse::Accepted(Some("nord-light".to_owned())),
    )));
    let dlg_res = app
        .controller
        .engine
        .tab(tab)
        .unwrap()
        .store
        .find_by_attr_id("dlg-result")
        .unwrap();
    assert!(
        app.controller
            .engine
            .tab(tab)
            .unwrap()
            .store
            .text_content(dlg_res)
            .contains("nord-light")
    );

    let sheet_btn = app
        .controller
        .engine
        .tab(tab)
        .unwrap()
        .store
        .find_by_attr_id("nav-sheet")
        .unwrap();
    let _ = app.update(ShowcaseMessage::Fyre(FyreMessage::Activate(sheet_btn)));
    assert!(app.controller.engine.tab(tab).unwrap().navigation.active_sheet().is_some());
    assert!(
        app.controller
            .engine
            .tab(tab)
            .unwrap()
            .navigation
            .active_sheet()
            .unwrap()
            .background_entry_key
            .is_some()
    );
    {
        let _ = app.view();
    }
    let _ = app.update(ShowcaseMessage::Fyre(FyreMessage::DismissModal));
    assert!(app.controller.engine.tab(tab).unwrap().navigation.active_sheet().is_none());

    // 5. `/lifecycle` renders real Tier-1 `<head>` VML templates + live offline indicator.
    let _ = app.update(ShowcaseMessage::SelectRoute("/lifecycle".to_owned()));
    let offline_btn = app
        .controller
        .engine
        .tab(tab)
        .unwrap()
        .store
        .find_by_attr_id("lc-offline")
        .unwrap();
    let _ = app.update(ShowcaseMessage::Fyre(FyreMessage::Activate(offline_btn)));
    {
        let session = app.controller.engine.tab(tab).unwrap();
        let tpl_store = session
            .lifecycle_store
            .as_ref()
            .expect("Tier-1 <head> disconnected template must be cached");
        let root_id = tpl_store.root_id().unwrap();
        assert!(tpl_store.text_content(root_id).contains("Tier-1 <head> Template"));
    }
    let _ = app.update(ShowcaseMessage::Fyre(FyreMessage::LifecycleAction("back".to_owned())));
    let toggle_off = app
        .controller
        .engine
        .tab(tab)
        .unwrap()
        .store
        .find_by_attr_id("lc-toggle-offline")
        .unwrap();
    let _ = app.update(ShowcaseMessage::Fyre(FyreMessage::Activate(toggle_off)));
    let badge_id = app
        .controller
        .engine
        .tab(tab)
        .unwrap()
        .store
        .find_by_attr_id("lc-offline-badge")
        .unwrap();
    assert!(
        app.controller
            .engine
            .tab(tab)
            .unwrap()
            .store
            .text_content(badge_id)
            .contains("Simulated Offline")
    );
    // Toggle simulated offline back off so subsequent online routes load cleanly.
    let _ = app.update(ShowcaseMessage::Fyre(FyreMessage::Activate(toggle_off)));
    assert!(
        app.controller
            .engine
            .tab(tab)
            .unwrap()
            .store
            .text_content(badge_id)
            .contains("Online")
    );

    // 6. `/animations` ticks smoothly and freezes cleanly on reduced_motion.
    let _ = app.update(ShowcaseMessage::SelectRoute("/animations".to_owned()));
    assert!(app.controller.engine.has_active_animations());
    let _ = app.update(ShowcaseMessage::AnimationTick);
    assert!(app.controller.engine.tab(tab).unwrap().render_state.animation_tick >= 1);
    let rm_btn = app
        .controller
        .engine
        .tab(tab)
        .unwrap()
        .store
        .find_by_attr_id("anim-toggle-rm")
        .unwrap();
    let _ = app.update(ShowcaseMessage::Fyre(FyreMessage::Activate(rm_btn)));
    assert!(app.controller.engine.host().client_profile().reduced_motion);
    let frozen_tick = app.controller.engine.tab(tab).unwrap().render_state.animation_tick;
    let _ = app.update(ShowcaseMessage::AnimationTick);
    assert_eq!(app.controller.engine.tab(tab).unwrap().render_state.animation_tick, frozen_tick);

    // 7. Live WindowResized updates client_profile dimensions & viewport metrics.
    let _ = app.update(ShowcaseMessage::WindowResized(Size::new(960.0, 640.0)));
    assert_eq!(app.controller.engine.host().client_profile().width, 960);
    assert_eq!(app.controller.engine.host().client_profile().height, 640);
    assert_eq!(app.controller.engine.tab(tab).unwrap().geometry.viewport().width, 960.0);

    // 8. Theme toggle flips Light/Dark cleanly.
    let _ = app.update(ShowcaseMessage::ToggleTheme);
    assert_eq!(app.controller.engine.host().client_profile().color_scheme, FyreColorScheme::Light);
    {
        let _ = app.view();
    }

    // 9. Source Inspector UTF-8 safety with multi-byte Unicode/emoji inside VML tags.
    let line = r#"<Button title=🚀 data-icon="🔥" ·>日本語 — café</Button>"#;
    let spans = highlight_vml_line(line);
    let reconstructed: String = spans.iter().map(|s| s.text.as_ref()).collect();
    assert_eq!(reconstructed, line);
}
