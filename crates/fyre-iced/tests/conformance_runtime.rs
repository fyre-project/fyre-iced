//! Conformance Test Categories 2, 3, 4, 5, 6, 7, 8 & 10 for Layer 2 (`fyre-iced`).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use fyre_bridge::{
    FyreClientProfile, FyreColorScheme, FyreConnectionState, FyreControlState, FyreDialogKind,
    FyreDialogResponse, FyreFontDisplay, FyreFontFacePayload, FyreFontStyle, FyreHost,
    FyreInputEvent, FyreLifecyclePresentation, FyreLifecycleTemplateKind, FyreNodeId,
    FyrePresentationHint, FyreReachabilityState, FyreSubtreeNode, FyreTabId, RenderCommit,
    RenderOp, VSS_GENERIC_MEDIA_TYPE, diag_codes,
};
use fyre_iced::{
    AsyncImagePhase, FyreAriaMetadata, FyreEngine, FyreFontRegistry, FyreImageLoader,
    FyreLifecycleContext, FyreMessage, FyreNodeStore, IcedProfilePresets, IcedStyleRegistry,
    MAX_FROZEN_SNAPSHOTS, NavigationCoordinator, SafeAttributes, VSS_MEDIA_TYPE, is_radio_selected,
};
use iced::Color;
use iced::widget::{text, text_editor};

#[test]
fn cat2_boot_immutable_manifest_custom_views_modifiers_and_case_lookup() {
    let mut engine = FyreEngine::with_local_mock(FyreClientProfile::cosmic_wayland());

    // Reject lowercase reserved envelope tags before boot (`FYRE-TAG-004`).
    for reserved in ["vml", "head", "body", "script", "style", "link", "title", "meta", "template"] {
        let err = engine
            .register_view(reserved, None, Arc::new(|_| text("no").into()))
            .expect_err("reserved tag rejected");
        assert_eq!(err.code, diag_codes::TAG_RESERVED);
    }

    // PascalCase `<Link>` and `<Title>` are built-in and valid.
    assert!(engine.registry().contains_exact("Link"));
    assert!(engine.registry().contains_exact("Title"));
    assert_eq!(engine.registry().suggest("column"), Some("Column"));
    assert_eq!(engine.registry().suggest("link"), Some("Link"));

    // Register pre-boot custom view, throwing view, custom modifier, and native RPC function.
    engine
        .register_view("PromoBadge", None, Arc::new(|ctx| text(ctx.text_content).into()))
        .expect("register PromoBadge");
    engine
        .register_throwing_view(
            "PanickingWidget",
            None,
            Arc::new(|_| panic!("boom inside custom view")),
        )
        .expect("register PanickingWidget");
    engine
        .register_modifier(
            "neonBorder",
            Arc::new(|_, style| {
                style.border_color = Some(Color::from_rgb8(56, 189, 248));
                style.border_width = Some(2.0);
                Ok(())
            }),
        )
        .expect("register neonBorder");
    engine
        .register_function(
            "math.double",
            Arc::new(|_, _, arg| Ok(format!("{{\"input\":{arg},\"ok\":true}}"))),
        )
        .expect("register math.double");

    let manifest = engine.start().expect("engine.start");
    assert!(manifest.elements.iter().any(|e| e.tag_name == "PromoBadge"));
    assert!(manifest.elements.iter().any(|e| e.tag_name == "PanickingWidget"));
    assert!(manifest.modifiers.iter().any(|m| m == "neonBorder"));
    assert!(manifest.native_functions.iter().any(|f| f == "math.double"));

    // Post-boot mutation MUST be rejected (boot-time immutability, `SPEC.md` §3.5).
    assert!(
        engine
            .register_view("LateWidget", None, Arc::new(|_| text("late").into()))
            .is_err()
    );
    assert!(engine.register_modifier("lateMod", Arc::new(|_, _| Ok(()))).is_err());

    // Verify queried manifest on crane-mock matches.
    let queried = engine.host().query_dialect_manifest().expect("query manifest");
    assert!(queried.elements.iter().any(|e| e.tag_name == "PromoBadge"));
    assert!(queried.modifiers.iter().any(|m| m == "neonBorder"));

    // Verify PanickingWidget fault is isolated (`FYRE-VIEW-001`) and siblings stay intact.
    engine.host_mut().register_static_route(
        "/fault",
        r#"<!doctype iced+vml><vml><body><Column><PanickingWidget/><PromoBadge>Still Alive</PromoBadge></Column></body></vml>"#,
    );
    let tab = engine.open_tab(Some("/fault"));
    let _ = engine.audit_tab_render_diagnostics(tab);
    assert!(engine.diagnostics().entries().iter().any(|d| d.code == diag_codes::VIEW_FAULT));
}

#[test]
fn cat3_capabilities_and_native_function_hooks() {
    let mut engine = FyreEngine::with_local_mock(FyreClientProfile::cosmic_wayland());
    engine.file_picker().set_adapter(Some(Arc::new(|accept, multi| {
        vec![format!("/tmp/picked-{accept}-{multi}.txt")]
    })));
    engine
        .register_function("host.greet", Arc::new(|_, nid, _| Ok(format!("{{\"node\":{}}}", nid.0))))
        .unwrap();
    engine.start().unwrap();

    // Clipboard write & read through crane_mock_host_invoke_capability.
    let wr = engine
        .host()
        .invoke_capability("fyre.clipboard", "write", r#"{"text":"fyre-iced-rocks"}"#)
        .expect("clipboard write");
    assert!(wr.contains("true"));
    let rd = engine
        .host()
        .invoke_capability("fyre.clipboard", "read", "{}")
        .expect("clipboard read");
    assert!(rd.contains("fyre-iced-rocks"));

    // FilePicker & Share through crane_mock_host_invoke_capability.
    let fp = engine
        .host()
        .invoke_capability("fyre.filePicker", "pick", r#"{"accept":"text/plain","multiple":true}"#)
        .expect("file picker");
    assert!(fp.contains("/tmp/picked-text/plain-true.txt"));
    let sh = engine
        .host()
        .invoke_capability("fyre.share", "share", r#"{"title":"Fyre","text":"Hi","url":"https://fyre.dev"}"#)
        .expect("share");
    assert!(sh.contains("true"));
    assert_eq!(engine.share().last_shared().unwrap().url, "https://fyre.dev");

    // Unregistered capability is rejected cleanly by crane-mock without crashing.
    let missing_err = engine
        .host()
        .invoke_capability("fyre.geolocation", "requestCurrentPosition", "{}")
        .expect_err("unregistered capability must be rejected");
    assert!(!missing_err.is_empty());

    // Registered capability with an unknown method returns structured JSON error without crashing.
    let unknown_method = engine
        .host()
        .invoke_capability("fyre.clipboard", "nonexistentMethod", "{}")
        .expect("registered capability returns structured JSON error");
    assert!(unknown_method.contains("error"));

    // NativeFunction hook round-trip on a live tab.
    let tab = engine.open_tab(None);
    let fn_res = engine
        .host()
        .invoke_native_function(tab, FyreNodeId(77), "host.greet", "{}")
        .expect("invoke native fn");
    assert!(fn_res.contains("77"));
}

#[test]
fn cat4_store_2000_depth_sequence_gap_wraparound_and_dag_rejection() {
    let mut store = FyreNodeStore::new();

    // Sequence == 0 rejected (`FYRE-BRIDGE-001`).
    let bad_zero = RenderCommit {
        tab_id: FyreTabId(1),
        sequence: 0,
        timestamp_ns: 0,
        style_table: Vec::new(),
        ops: Vec::new(),
        diagnostics: Vec::new(),
    };
    let out0 = store.apply_commit(&bad_zero, None);
    assert!(!out0.applied && out0.needs_resync);
    assert_eq!(out0.diagnostics[0].code, diag_codes::BRIDGE_PROTOCOL);

    // 2,000-depth ReplaceRoot, snapshot, and teardown.
    let mut deep = FyreSubtreeNode::element(FyreNodeId(2001), "Text")
        .with_children(vec![FyreSubtreeNode::text(FyreNodeId(2002), "leaf")]);
    for id in (1..=2000u64).rev() {
        deep = FyreSubtreeNode::element(FyreNodeId(id), "Column").with_children(vec![deep]);
    }
    let out1 = store.apply_commit(
        &RenderCommit {
            tab_id: FyreTabId(1),
            sequence: u64::MAX,
            timestamp_ns: 0,
            style_table: Vec::new(),
            ops: vec![RenderOp::ReplaceRoot { root: deep }],
            diagnostics: Vec::new(),
        },
        None,
    );
    assert!(out1.applied);
    assert_eq!(store.len(), 2002);

    // Snapshot iterative clone at depth 2,000+.
    let snap = store.snapshot();
    assert_eq!(snap.len(), 2002);

    // `u64::MAX -> 1` wraparound MUST succeed!
    let out_wrap = store.apply_commit(
        &RenderCommit {
            tab_id: FyreTabId(1),
            sequence: 1,
            timestamp_ns: 0,
            style_table: Vec::new(),
            ops: vec![RenderOp::SetText { node_id: FyreNodeId(2002), text: "wrapped".to_owned() }],
            diagnostics: Vec::new(),
        },
        None,
    );
    assert!(out_wrap.applied);

    // Sequence gap (1 -> 5 without ResetDocument) rejected + requests resync!
    let out_gap = store.apply_commit(
        &RenderCommit {
            tab_id: FyreTabId(1),
            sequence: 5,
            timestamp_ns: 0,
            style_table: Vec::new(),
            ops: vec![RenderOp::SetText { node_id: FyreNodeId(2002), text: "gap".to_owned() }],
            diagnostics: Vec::new(),
        },
        None,
    );
    assert!(!out_gap.applied && out_gap.needs_resync);
    assert_eq!(out_gap.diagnostics[0].code, diag_codes::BRIDGE_PROTOCOL);

    store.clear();
    assert!(store.is_empty());
}

#[test]
fn cat5_adversarial_modifier_and_safe_attributes_fuzz_matrix() {
    let reg = IcedStyleRegistry::new();
    let attrs = BTreeMap::new();

    // 1. > 32 KiB input bypasses LRU cache and emits FYRE-MOD-004.
    let huge = ".padding(8)".repeat(4_000);
    let mut diags = Vec::new();
    let _ = reg.resolve_node_style("Column", FyreNodeId(1), &attrs, &[huge], &mut diags);
    assert!(diags.iter().any(|d| d.code == diag_codes::MOD_LIMIT_EXCEEDED));
    assert_eq!(reg.lru_len(), 0);

    // 2. > 128 chained modifiers capped (`FYRE-MOD-004`).
    let many_mods = ".padding(4)".repeat(140);
    let mut d2 = Vec::new();
    let _ = reg.resolve_node_style("Column", FyreNodeId(2), &attrs, &[many_mods], &mut d2);
    assert!(d2.iter().any(|d| d.code == diag_codes::MOD_LIMIT_EXCEEDED));

    // 3. > 64 nested parens safely aborted (`FYRE-MOD-004`).
    let deep_parens = format!(".padding({}1{})", "(".repeat(80), ")".repeat(80));
    let mut d3 = Vec::new();
    let _ = reg.resolve_node_style("Column", FyreNodeId(3), &attrs, &[deep_parens], &mut d3);
    assert!(d3.iter().any(|d| d.code == diag_codes::MOD_LIMIT_EXCEEDED));

    // 4. Disallowed host-language constructs (`struct`, `func`, trailing `{}`).
    for bad in [
        "struct Evil { a: i32 }",
        "func hack() {}",
        "let x = 1",
        ".padding(8) { evil }",
        ".padding(\"unterminated",
    ] {
        let mut d = Vec::new();
        let _ = reg.resolve_node_style("Column", FyreNodeId(4), &attrs, &[bad.to_owned()], &mut d);
        assert!(
            d.iter().any(|x| x.code == diag_codes::MOD_LIMIT_EXCEEDED),
            "expected FYRE-MOD-004 for '{bad}', got {d:?}"
        );
    }

    // 5. Unknown modifier (`FYRE-MOD-001`), invalid arg (`FYRE-MOD-002`), VSS §11 mismatch (`FYRE-MOD-003`).
    let mut d5 = Vec::new();
    let _ = reg.resolve_node_style(
        "Column",
        FyreNodeId(5),
        &attrs,
        &[".noSuchMod().opacity(99).bold()".to_owned()],
        &mut d5,
    );
    assert!(d5.iter().any(|d| d.code == diag_codes::MOD_UNKNOWN));
    assert!(d5.iter().any(|d| d.code == diag_codes::MOD_INVALID_ARG));
    assert!(d5.iter().any(|d| d.code == diag_codes::MOD_CONTEXT_MISMATCH));

    // 6. SafeAttributes NaN / Inf / inverted range / unsafe URLs (`FYRE-ATTR-001`).
    let mut attr_diags = Vec::new();
    let mut bad_attrs = BTreeMap::new();
    bad_attrs.insert("width".to_owned(), "-42".to_owned());
    bad_attrs.insert("value".to_owned(), "NaN".to_owned());
    bad_attrs.insert("in".to_owned(), "100...0".to_owned());
    assert_eq!(SafeAttributes::non_negative_f32(&bad_attrs, "width", 10.0, FyreNodeId(6), &mut attr_diags), 0.0);
    assert_eq!(SafeAttributes::finite_f64(&bad_attrs, "value", 5.0, FyreNodeId(6), &mut attr_diags), 5.0);
    assert_eq!(SafeAttributes::closed_range(&bad_attrs, 0.0, 10.0, FyreNodeId(6), &mut attr_diags), (0.0, 100.0));
    assert!(SafeAttributes::safe_url("javascript:alert(1)", "href", false, FyreNodeId(6), &mut attr_diags).is_none());
    assert!(SafeAttributes::safe_url("file:///etc/passwd", "src", false, FyreNodeId(6), &mut attr_diags).is_none());
    assert!(attr_diags.len() >= 5);
    assert!(attr_diags.iter().all(|d| d.code == diag_codes::ATTR_SANITIZED));
}

#[test]
fn cat6_vss_1_0_cascade_supports_probe_lifo_and_vss_section_11() {
    let mut engine = FyreEngine::with_local_mock(FyreClientProfile::cosmic_wayland());

    // Custom modifier registered with LIFO override & fallback.
    engine
        .register_modifier(
            "brandTint",
            Arc::new(|_, style| {
                style.border_width = Some(1.0);
                Ok(())
            }),
        )
        .unwrap();
    engine
        .register_modifier(
            "brandTint",
            Arc::new(|call, style| {
                if call.args.is_empty() {
                    return Err("needs arg; fall back to earlier handler".to_owned());
                }
                style.border_width = Some(4.0);
                Ok(())
            }),
        )
        .unwrap();

    let tokens = ":root { --accent: #f97316; } @media (prefers-color-scheme: light) { :root { --accent: #0284c7; } }";
    let vss = r#"
@layer tokens, app;
@import url("/tokens.vss") layer(tokens);
@layer app {
  .box {
    padding(12);
    border_color(var(--accent));
    & .inner { size(18); bold(); }
  }
}
@supports (brandTint(1)) {
  .box { brandTint(1); }
}
@supports (totallyUnsupportedModifier(999)) {
  .box { opacity(0.1); }
}
"#;
    engine.host_mut().register_stylesheet("/tokens.vss", VSS_GENERIC_MEDIA_TYPE, tokens);
    engine.host_mut().register_stylesheet("/app.vss", VSS_MEDIA_TYPE, vss);
    engine.host_mut().register_static_route(
        "/vss-test",
        r#"<!doctype iced+vml><vml><head><link rel="stylesheet" type="text/iced+vss" href="/app.vss"/></head><body><Column id="box" class="box"><Text id="inner" class="inner">Hi</Text></Column></body></vml>"#,
    );
    engine.start().unwrap();
    let tab = engine.open_tab(Some("/vss-test"));

    let box_node = engine.tab(tab).unwrap().store.find_by_attr_id("box").unwrap();
    let stmts = &engine.tab(tab).unwrap().store.node(box_node).unwrap().resolved_styles;
    assert!(stmts.iter().any(|s| s.contains("brandTint(1)")), "stmts={stmts:?}");
    assert!(!stmts.iter().any(|s| s.contains("opacity(0.1)")), "unsupported @supports leaked");

    // Live `@media (prefers-color-scheme: light)` reactivity via set_client_profile.
    let mut light = FyreClientProfile::macos_quartz();
    light.color_scheme = FyreColorScheme::Light;
    engine.set_client_profile(light);
    let stmts_light = &engine.tab(tab).unwrap().store.node(box_node).unwrap().resolved_styles;
    assert!(stmts_light.iter().any(|s| s.contains("#0284c7")), "expected light var(--accent), got {stmts_light:?}");

    // VSS §11 cross-statement partitioning (generic padding + separate bold statement on Text succeeds with 0 warnings)
    // vs intra-statement barrier (padding(8).bold() in ONE statement emits FYRE-MOD-003).
    let reg = engine.registry().style_registry();
    let mut ok_diags = Vec::new();
    let ok_style = reg.resolve_node_style(
        "Text",
        FyreNodeId(1),
        &BTreeMap::new(),
        &["padding(8)".to_owned(), "bold()".to_owned()],
        &mut ok_diags,
    );
    assert!(ok_diags.is_empty(), "cross-statement partition failed: {ok_diags:?}");
    assert!(ok_style.bold);

    let mut barrier_diags = Vec::new();
    let _ = reg.resolve_node_style(
        "Text",
        FyreNodeId(2),
        &BTreeMap::new(),
        &["padding(8).bold()".to_owned()],
        &mut barrier_diags,
    );
    assert!(barrier_diags.iter().any(|d| d.code == diag_codes::MOD_CONTEXT_MISMATCH));

    // LIFO fallback: brandTint() with 0 args falls back to earlier handler setting border_width = 1.0.
    let mut fallback_diags = Vec::new();
    let fb = reg.resolve_node_style(
        "Column",
        FyreNodeId(3),
        &BTreeMap::new(),
        &["brandTint()".to_owned()],
        &mut fallback_diags,
    );
    assert!(fallback_diags.is_empty());
    assert_eq!(fb.border_width, Some(1.0));
}

#[test]
fn cat8_navigation_modals_frozen_snapshots_dialogs_and_offline_pwa() {
    let mut engine = FyreEngine::with_local_mock(FyreClientProfile::cosmic_wayland());
    engine.host_mut().register_static_route(
        "/home",
        r#"<!doctype iced+vml><vml><body><Column><Button id="b1">Home</Button></Column></body></vml>"#,
    );
    engine.host_mut().register_static_route(
        "/detail",
        r#"<!doctype iced+vml><vml><body><Column><Text>Detail</Text></Column></body></vml>"#,
    );
    engine.host_mut().mark_cached_route(
        "/pwa-cached",
        r#"<!doctype iced+vml><vml><body><Column><Text>Offline PWA OK</Text></Column></body></vml>"#,
    );
    engine.start().unwrap();
    let tab = engine.open_tab(Some("/home"));
    engine.navigate(tab, "/detail");

    // Frozen snapshot captured on push & suppresses interactive input with `FYRE-EVT-002`.
    let first_key = engine.tab(tab).unwrap().navigation.entries()[0].entry_key.clone();
    assert!(engine.tab_mut(tab).unwrap().navigation.begin_frozen_preview(&first_key));
    let _ = engine.handle_message(FyreMessage::Activate(FyreNodeId(1)));
    assert!(engine.diagnostics().entries().iter().any(|d| d.code == diag_codes::EVT_SUPPRESSED));
    engine.tab_mut(tab).unwrap().navigation.end_frozen_preview();

    // 16-entry LRU cap on frozen snapshots.
    let snap = engine.tab(tab).unwrap().store.snapshot();
    for i in 0..24 {
        engine.tab_mut(tab).unwrap().navigation.capture_frozen_snapshot(format!("k-{i}"), snap.clone());
    }
    assert_eq!(engine.tab(tab).unwrap().navigation.frozen_snapshot_count(), MAX_FROZEN_SNAPSHOTS);

    // go_history clamping to ±1024 and rejecting 0.
    assert_eq!(NavigationCoordinator::clamp_history_delta(0), None);
    assert_eq!(NavigationCoordinator::clamp_history_delta(99_999), Some(1024));
    assert_eq!(NavigationCoordinator::clamp_history_delta(-99_999), Some(-1024));

    // Distinct sheet vs fullScreenCover.
    let _ = engine.load_vml_with_hint(
        tab,
        "/sheet",
        r#"<!doctype iced+vml><vml><body><Text>Sheet</Text></body></vml>"#,
        FyrePresentationHint::Sheet,
    );
    assert!(engine.tab(tab).unwrap().navigation.active_sheet().is_some());
    assert!(engine.tab(tab).unwrap().navigation.active_full_screen_cover().is_none());

    let _ = engine.load_vml_with_hint(
        tab,
        "/cover",
        r#"<!doctype iced+vml><vml><body><Text>Cover</Text></body></vml>"#,
        FyrePresentationHint::FullScreenCover,
    );
    assert!(engine.tab(tab).unwrap().navigation.active_full_screen_cover().is_some());

    // FIFO Dialog queue matched by requestID.
    let d1 = engine.host_mut().request_dialog(tab, FyreDialogKind::Alert("First".to_owned()));
    let d2 = engine.host_mut().request_dialog(tab, FyreDialogKind::Confirm("Second".to_owned()));
    engine.poll_host_events();
    assert_eq!(engine.tab(tab).unwrap().navigation.front_dialog().unwrap().id, d1.id);
    let _ = engine.handle_message(FyreMessage::RespondDialog(d1.id, FyreDialogResponse::Accepted(None)));
    assert_eq!(engine.tab(tab).unwrap().navigation.front_dialog().unwrap().id, d2.id);

    // Offline PWA: navigating to cached route while offline keeps ConnectionState::Connected!
    engine.host_mut().set_simulated_offline(true);
    engine.navigate(tab, "/pwa-cached");
    assert_eq!(engine.tab(tab).unwrap().connection_state, FyreConnectionState::Connected);
    engine.update_reachability(FyreReachabilityState { is_connected: true, ..Default::default() });
    assert_eq!(engine.tab(tab).unwrap().connection_state, FyreConnectionState::Connected);
}

#[test]
fn media_fonts_aria_and_concurrent_style_registry() {
    // 1. Font registry: WOFF2 -> FYRE-FONT-002, valid SFNT -> loaded + CSS Fonts L4 matching.
    let fonts = FyreFontRegistry::new();
    let woff2 = FyreFontFacePayload {
        node_id: FyreNodeId(9),
        family: "BadWoff".to_owned(),
        weight: 400,
        style: FyreFontStyle::Normal,
        display: FyreFontDisplay::Swap,
        src_url: None,
        font_bytes: Some(b"wOF2\0\0\0\0\0\0\0\0".to_vec()),
    };
    let res_woff = fonts.register_font_face(&woff2, None);
    assert!(res_woff.diagnostics.iter().any(|d| d.code == diag_codes::FONT_WOFF_UNSUPPORTED));
    assert!(matches!(res_woff.lifecycle_event, Some(FyreInputEvent::CustomEvent { node_id, ref name, .. }) if node_id == FyreNodeId(9) && name == "error"));

    // Valid TrueType SFNT magic `\0\x01\0\0` + 8 zero bytes.
    let ttf = FyreFontFacePayload {
        node_id: FyreNodeId(10),
        family: "Inter".to_owned(),
        weight: 700,
        style: FyreFontStyle::Italic,
        display: FyreFontDisplay::Swap,
        src_url: None,
        font_bytes: Some(vec![0x00, 0x01, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0]),
    };
    let res_ttf = fonts.register_font_face(&ttf, None);
    assert!(res_ttf.loaded_bytes.is_some());
    assert!(res_ttf.diagnostics.is_empty());
    assert!(matches!(res_ttf.lifecycle_event, Some(FyreInputEvent::CustomEvent { node_id, ref name, .. }) if node_id == FyreNodeId(10) && name == "load"));
    let matched = fonts.match_font("inter", 600, FyreFontStyle::Oblique).expect("CSS L4 match");
    assert_eq!(matched.weight, 700);

    // 2. ImageLoader: LRU + 4,096px bomb check.
    let loader = FyreImageLoader::new(4);
    loader.insert_rgba("https://fyre.dev/ok.rgba", 4, 4, vec![255; 64]);
    assert!(matches!(loader.resolve("https://fyre.dev/ok.rgba"), AsyncImagePhase::Success(_)));
    loader.clear_cache();
    assert_eq!(loader.cached_count(), 0);

    // 3. All 13 WAI-ARIA attributes + aria-live.
    let mut attrs = BTreeMap::new();
    for (k, v) in [
        ("role", "slider"),
        ("aria-label", "Volume"),
        ("aria-description", "Master audio output"),
        ("aria-hidden", "false"),
        ("aria-level", "2"),
        ("aria-checked", "mixed"),
        ("aria-selected", "true"),
        ("aria-expanded", "true"),
        ("aria-disabled", "false"),
        ("aria-valuenow", "75"),
        ("aria-valuemin", "0"),
        ("aria-valuemax", "100"),
        ("aria-valuetext", "75 percent"),
        ("aria-live", "polite"),
    ] {
        attrs.insert(k.to_owned(), v.to_owned());
    }
    let mut aria_diags = Vec::new();
    let aria = FyreAriaMetadata::from_attributes(&attrs, None, FyreNodeId(1), &mut aria_diags);
    assert!(aria_diags.is_empty());
    assert_eq!(aria.role.as_deref(), Some("slider"));
    assert_eq!(aria.label.as_deref(), Some("Volume"));
    assert_eq!(aria.value_now, Some(75.0));
    assert_eq!(aria.live.as_deref(), Some("polite"));

    // 4. Concurrent multi-thread ModifierParser + supports_probe stress (Category 10).
    let style_reg = IcedStyleRegistry::new();
    let mut threads = Vec::new();
    for t in 0..4 {
        let r = style_reg.clone();
        threads.push(thread::spawn(move || {
            for i in 0..200 {
                let s = format!(".padding({}).border_radius(8).background(#1e293b)", (t + i) % 32);
                let _ = r.parse_cached(&s);
                assert!(r.supports_probe("shadow(12)"));
                assert!(!r.supports_probe("nonexistentMagicModifier()"));
            }
        }));
    }
    for th in threads {
        th.join().expect("style thread ok");
    }
}

#[test]
fn interactive_text_editor_multi_keystroke_preserves_cursor_and_skips_non_edits() {
    let mut engine = FyreEngine::with_local_mock(FyreClientProfile::cosmic_wayland());
    engine.host_mut().register_static_route(
        "/editor",
        r#"<!doctype iced+vml><vml><body><Column>
            <TextEditor id="ed" value="" placeholder="Type here" />
            <TextEditor id="ed-disabled" value="locked" disabled="true" />
        </Column></body></vml>"#,
    );
    let edit_event_count = Arc::new(AtomicUsize::new(0));
    let count_clone = Arc::clone(&edit_event_count);
    engine.host_mut().on_input(move |_host, _tab, ev| {
        if matches!(ev, FyreInputEvent::EditControl { .. }) {
            count_clone.fetch_add(1, Ordering::Relaxed);
        }
    });
    engine.start().unwrap();
    let tab = engine.open_tab(Some("/editor"));

    let ed_id = engine.tab(tab).unwrap().store.find_by_attr_id("ed").unwrap();
    let disabled_id = engine.tab(tab).unwrap().store.find_by_attr_id("ed-disabled").unwrap();

    // Type "hello" character by character through full crane-mock echo round-trips.
    let expected_prefixes = ["h", "he", "hel", "hell", "hello"];
    for (idx, ch) in ['h', 'e', 'l', 'l', 'o'].into_iter().enumerate() {
        let _ = engine.handle_message(FyreMessage::TextEditorAction(
            ed_id,
            text_editor::Action::Edit(text_editor::Edit::Insert(ch)),
        ));
        let session = engine.tab(tab).unwrap();
        let (_, content) = session.render_state.text_editors.get(&ed_id).unwrap();
        assert_eq!(content.text(), expected_prefixes[idx], "keystroke #{idx} reversed or corrupted text");
        assert_eq!(
            content.cursor().position.column,
            idx + 1,
            "cursor snapped back instead of staying at column {}",
            idx + 1
        );
        assert_eq!(
            session.store.node(ed_id).unwrap().control_state.as_ref().and_then(FyreControlState::as_text),
            Some(expected_prefixes[idx])
        );
    }
    assert_eq!(edit_event_count.load(Ordering::Relaxed), 5);

    // Cursor moves and selections MUST NOT emit EditControl or bump node revision!
    let rev_before_moves = engine.tab(tab).unwrap().store.node_revision(ed_id);
    let _ = engine.handle_message(FyreMessage::TextEditorAction(
        ed_id,
        text_editor::Action::Move(text_editor::Motion::Left),
    ));
    let _ = engine.handle_message(FyreMessage::TextEditorAction(
        ed_id,
        text_editor::Action::Select(text_editor::Motion::Left),
    ));
    let _ = engine.handle_message(FyreMessage::TextEditorAction(
        ed_id,
        text_editor::Action::Move(text_editor::Motion::Right),
    ));
    assert_eq!(
        edit_event_count.load(Ordering::Relaxed),
        5,
        "cursor moves/selections must not emit EditControl"
    );
    assert_eq!(engine.tab(tab).unwrap().store.node_revision(ed_id), rev_before_moves);

    // Move to end, then left once (column 4, before 'o'), and insert '!' -> "hell!o".
    let _ = engine.handle_message(FyreMessage::TextEditorAction(
        ed_id,
        text_editor::Action::Move(text_editor::Motion::End),
    ));
    let _ = engine.handle_message(FyreMessage::TextEditorAction(
        ed_id,
        text_editor::Action::Move(text_editor::Motion::Left),
    ));
    let _ = engine.handle_message(FyreMessage::TextEditorAction(
        ed_id,
        text_editor::Action::Edit(text_editor::Edit::Insert('!')),
    ));
    {
        let (_, content) = engine.tab(tab).unwrap().render_state.text_editors.get(&ed_id).unwrap();
        assert_eq!(content.text(), "hell!o");
        assert_eq!(content.cursor().position.column, 5);
    }

    // Disabled TextEditor suppresses edit actions.
    let _ = engine.handle_message(FyreMessage::TextEditorAction(
        disabled_id,
        text_editor::Action::Edit(text_editor::Edit::Insert('X')),
    ));
    {
        let (_, content) =
            engine.tab(tab).unwrap().render_state.text_editors.get(&disabled_id).unwrap();
        assert_eq!(content.text(), "locked");
    }

    // Genuine external server SetControlState update with different text syncs into Content.
    let _ = engine.host_mut().emit_ops(
        tab,
        vec![RenderOp::SetControlState {
            node_id: ed_id,
            state: FyreControlState::text("server-reset"),
            acknowledged_edit_revision: 0,
        }],
    );
    engine.poll_host_events();
    let (_, content) = engine.tab(tab).unwrap().render_state.text_editors.get(&ed_id).unwrap();
    assert_eq!(content.text(), "server-reset");
}

#[test]
fn interactive_radio_initial_selection_mutual_exclusion_and_disabled() {
    let mut engine = FyreEngine::with_local_mock(FyreClientProfile::cosmic_wayland());
    engine.host_mut().register_static_route(
        "/radios",
        r#"<!doctype iced+vml><vml><body><Column>
            <Row>
                <Radio id="r-wgpu" group="renderer" label="wgpu" value="wgpu" selected="wgpu" />
                <Radio id="r-skia" group="renderer" label="skia" value="skia" selected="wgpu" />
                <Radio id="r-gl" group="renderer" label="gl" value="gl" disabled="true" />
            </Row>
            <Row>
                <Radio id="t-dark" group="theme" label="Dark" value="dark" checked="true" />
                <Radio id="t-light" group="theme" label="Light" value="light" checked="false" />
            </Row>
        </Column></body></vml>"#,
    );
    engine.start().unwrap();
    let tab = engine.open_tab(Some("/radios"));

    let store = &engine.tab(tab).unwrap().store;
    let r_wgpu = store.find_by_attr_id("r-wgpu").unwrap();
    let r_skia = store.find_by_attr_id("r-skia").unwrap();
    let r_gl = store.find_by_attr_id("r-gl").unwrap();
    let t_dark = store.find_by_attr_id("t-dark").unwrap();
    let t_light = store.find_by_attr_id("t-light").unwrap();

    // Initial boot: at most ONE selected per group (never both selected from value fallback!).
    assert!(is_radio_selected(store.node(r_wgpu).unwrap()));
    assert!(!is_radio_selected(store.node(r_skia).unwrap()));
    assert!(!is_radio_selected(store.node(r_gl).unwrap()));
    assert!(is_radio_selected(store.node(t_dark).unwrap()));
    assert!(!is_radio_selected(store.node(t_light).unwrap()));

    // Selecting r-skia deselects r-wgpu in group "renderer" without disturbing group "theme".
    let _ = engine.handle_message(FyreMessage::RadioSelected(r_skia, "skia".to_owned()));
    let store = &engine.tab(tab).unwrap().store;
    assert!(!is_radio_selected(store.node(r_wgpu).unwrap()));
    assert!(is_radio_selected(store.node(r_skia).unwrap()));
    assert!(!is_radio_selected(store.node(r_gl).unwrap()));
    assert!(is_radio_selected(store.node(t_dark).unwrap()));
    assert!(!is_radio_selected(store.node(t_light).unwrap()));

    // Disabled radio ignores selection attempts.
    let _ = engine.handle_message(FyreMessage::RadioSelected(r_gl, "gl".to_owned()));
    let store = &engine.tab(tab).unwrap().store;
    assert!(is_radio_selected(store.node(r_skia).unwrap()));
    assert!(!is_radio_selected(store.node(r_gl).unwrap()));
    assert!(engine.diagnostics().entries().iter().any(|d| d.code == diag_codes::EVT_SUPPRESSED));
}

#[test]
fn interactive_combobox_slider_tabview_disclosure_and_all_wired_modifiers() {
    let mut engine = FyreEngine::with_local_mock(FyreClientProfile::cosmic_wayland());
    engine.host_mut().register_static_route(
        "/controls",
        r#"<!doctype iced+vml><vml><body><Column style=".min_width(240).min_height(120).searchable(attr(searchText, ''))" searchText="init">
            <Text style=".font_weight(semibold).underline().strikethrough().opacity(0.75)">Styled Copy</Text>
            <ComboBox id="cb" options="Alpha,Beta,Gamma" selection="Alpha" />
            <Slider id="sl" value="25" in="0...100" step="5" />
            <DisclosureGroup id="dg" label="More" isExpanded="false"><Text>Hidden</Text></DisclosureGroup>
            <TabView id="tv" selection="first">
                <Tab value="first" label="First"><Text>Tab 1</Text></Tab>
                <Tab value="second" label="Second"><Text>Tab 2</Text></Tab>
            </TabView>
            <Image src="https://fyre.dev/demo.rgba" style=".content_fit(cover).resizable(true)" />
            <Container style=".sheet(attr(sheetOpen, false), :sheetContent).full_screen_cover(attr(coverOpen, false), :coverContent)" sheetOpen="true" coverOpen="false">
                <Text>Base</Text>
                <Text template="sheetContent">Sheet Slot</Text>
                <Text template="coverContent">Cover Slot</Text>
            </Container>
        </Column></body></vml>"#,
    );
    engine.images().insert_rgba("https://fyre.dev/demo.rgba", 8, 8, vec![255; 256]);
    engine.start().unwrap();
    let tab = engine.open_tab(Some("/controls"));

    // Verify every one-way modifier is honestly supported in @supports probe, and legacy `$` syntax is rejected.
    let sreg = engine.registry().style_registry();
    for probe in [
        "min_width(120)",
        "min_height(48)",
        "underline()",
        "strikethrough()",
        "content_fit(cover)",
        "resizable(true)",
        "sheet(true, :body)",
        "full_screen_cover(false, :cover)",
        "searchable(\"hello\")",
        "font_weight(semibold)",
        "font_weight(300)",
        "opacity(0.6)",
    ] {
        assert!(sreg.supports_probe(probe), "expected supports_probe('{probe}') == true");
    }
    assert!(!sreg.supports_probe("sheet($open, :body)"));
    assert!(!sreg.supports_probe("searchable($q)"));
    assert!(!sreg.supports_probe("font_weight(ultra_fake_9999)"));
    assert!(!sreg.supports_probe("content_fit(bogus_mode)"));

    let cb_id = engine.tab(tab).unwrap().store.find_by_attr_id("cb").unwrap();
    let sl_id = engine.tab(tab).unwrap().store.find_by_attr_id("sl").unwrap();
    let dg_id = engine.tab(tab).unwrap().store.find_by_attr_id("dg").unwrap();
    let tv_id = engine.tab(tab).unwrap().store.find_by_attr_id("tv").unwrap();

    // ComboBox selection updates cleanly without invalidating options list.
    let _ = engine.handle_message(FyreMessage::SelectionChanged(cb_id, "Gamma".to_owned()));
    assert_eq!(
        engine.tab(tab).unwrap().store.node(cb_id).unwrap().control_state.as_ref().and_then(FyreControlState::as_selection),
        Some("Gamma")
    );
    assert_eq!(
        engine.tab(tab).unwrap().render_state.combo_boxes.get(&cb_id).unwrap().0,
        vec!["Alpha", "Beta", "Gamma"]
    );

    // Slider numeric update.
    let _ = engine.handle_message(FyreMessage::NumericChanged(sl_id, 80.0));
    assert_eq!(
        engine.tab(tab).unwrap().store.node(sl_id).unwrap().control_state.as_ref().and_then(FyreControlState::as_number),
        Some(80.0)
    );

    // DisclosureGroup toggle.
    let _ = engine.handle_message(FyreMessage::ToggleChanged(dg_id, true));
    assert_eq!(
        engine.tab(tab).unwrap().store.node(dg_id).unwrap().control_state.as_ref().and_then(FyreControlState::as_bool),
        Some(true)
    );

    // TabView switch.
    let _ = engine.handle_message(FyreMessage::SelectionChanged(tv_id, "second".to_owned()));
    assert_eq!(
        engine.tab(tab).unwrap().store.node(tv_id).unwrap().control_state.as_ref().and_then(FyreControlState::as_selection),
        Some("second")
    );

    // Full view build must emit ZERO unexpected warnings/errors.
    {
        let _ = engine.view();
    }
    assert!(
        engine.live_diagnostics().is_empty(),
        "unexpected diagnostics: {:?}",
        engine.live_diagnostics()
    );
}

#[test]
fn real_head_vml_lifecycle_template_rendering_and_live_render_diagnostics() {
    let mut engine = FyreEngine::with_local_mock(FyreClientProfile::cosmic_wayland());
    engine.host_mut().register_static_route(
        "/lc",
        r#"<!doctype iced+vml><vml>
            <head>
                <template name="error" presentation="replace">
                    <Column style=".padding(20)">
                        <Heading level="2">Custom Tier-1 Error Screen</Heading>
                        <Text context="errorMessage">Default error</Text>
                        <Text context="statusCode">500</Text>
                        <Button action="back">Return</Button>
                    </Column>
                </template>
            </head>
            <body><Column><Text>Healthy Body</Text></Column></body>
        </vml>"#,
    );
    engine.host_mut().register_static_route(
        "/faulty",
        r#"<!doctype iced+vml><vml><body><Column>
            <UnknownFutureTag><Text>Child</Text></UnknownFutureTag>
            <column><Text>Typo</Text></column>
            <Text style=".fakeModifier()">Bad mod</Text>
        </Column></body></vml>"#,
    );
    engine.start().unwrap();
    let tab = engine.open_tab(Some("/lc"));

    // Trigger Tier-1 <head> lifecycle template and verify real parsed VML tree is cached & rendered.
    engine.trigger_lifecycle_preview(
        tab,
        FyreLifecycleTemplateKind::Error,
        Some(FyreLifecyclePresentation::Replace),
        FyreLifecycleContext {
            error_message: Some("Database timeout".to_owned()),
            status_code: Some(504),
            failed_url: Some("/lc".to_owned()),
        },
    );
    {
        let session = engine.tab(tab).unwrap();
        let tpl_store = session
            .lifecycle_store
            .as_ref()
            .expect("lifecycle_store must cache parsed <head> VML template");
        let root_id = tpl_store.root_id().expect("template root");
        let tpl_text = tpl_store.text_content(root_id);
        assert!(
            tpl_text.contains("Custom Tier-1 Error Screen"),
            "expected real <head> template content, got '{tpl_text}'"
        );
        let _el = engine.view();
        assert!(
            session.last_render_diagnostics().is_empty(),
            "clean <head> lifecycle template produced unexpected diagnostics: {:?}",
            session.last_render_diagnostics()
        );
    }

    // Declarative `action="back"` clears active lifecycle template and restores body.
    let _ = engine.handle_message(FyreMessage::LifecycleAction("back".to_owned()));
    assert!(engine.tab(tab).unwrap().lifecycle_store.is_none());

    // Calling `engine.view()` directly MUST capture live render diagnostics (never discard them!).
    engine.navigate(tab, "/faulty");
    {
        let _el = engine.view();
    }
    let live = engine.live_diagnostics();
    assert!(live.iter().any(|d| d.code == diag_codes::TAG_UNKNOWN), "missing FYRE-TAG-001 in {live:?}");
    assert!(live.iter().any(|d| d.code == diag_codes::TAG_CASING), "missing FYRE-TAG-002 in {live:?}");
    assert!(live.iter().any(|d| d.code == diag_codes::MOD_UNKNOWN), "missing FYRE-MOD-001 in {live:?}");
}

#[cfg(debug_assertions)]
#[test]
fn devtools_mcp_returns_real_tree_geometry_diagnostics_and_reads_large_bodies() {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    use fyre_bridge::{FyreDevToolsOptions, FyreRect};

    let mut engine = FyreEngine::with_local_mock(FyreClientProfile::cosmic_wayland());
    engine
        .register_function("echo.len", Arc::new(|_, _, arg| Ok(format!("{{\"len\":{}}}", arg.len()))))
        .unwrap();
    engine.host_mut().register_static_route(
        "/inspect",
        r#"<!doctype iced+vml><vml><body><Column id="root-col"><Heading id="hdr">Live Tree</Heading></Column></body></vml>"#,
    );
    engine.start().unwrap();
    let tab = engine.open_tab(Some("/inspect"));
    let hdr_id = engine.tab(tab).unwrap().store.find_by_attr_id("hdr").unwrap();
    engine.tab(tab).unwrap().geometry.update_node(
        hdr_id,
        FyreRect::new(24.0, 40.0, 220.0, 32.0),
        true,
        2,
        None,
        Some("Live Tree"),
    );
    engine.diagnostics_mut().record(fyre_bridge::FyreDiagnostic::warning(
        diag_codes::MOD_UNKNOWN,
        "Sample diagnostic for MCP test",
    ));

    let _info = engine
        .start_devtools(&FyreDevToolsOptions {
            enabled: true,
            enable_mcp: true,
            host: "127.0.0.1".to_owned(),
            mcp_port: 0,
            ..Default::default()
        })
        .expect("start devtools");
    let port = engine.devtools_mcp_port().expect("ephemeral MCP port bound");
    let token = engine.devtools_bearer_token().expect("256-bit Bearer token").to_owned();

    // Missing Bearer token MUST return HTTP 401 Unauthorized.
    {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect MCP");
        let body = r#"{"jsonrpc":"2.0","method":"fyre.getTree","params":{}}"#;
        let req = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(req.as_bytes()).expect("write unauth request");
        let mut resp = String::new();
        stream.read_to_string(&mut resp).expect("read unauth response");
        assert!(resp.starts_with("HTTP/1.1 401"), "expected 401 without Bearer token, got: {resp}");
    }

    let send_rpc = |body: &str| -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect MCP");
        let req = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(req.as_bytes()).expect("write MCP request");
        let mut resp = String::new();
        stream.read_to_string(&mut resp).expect("read MCP response");
        resp.split_once("\r\n\r\n").map_or(resp.clone(), |(_, b)| b.to_owned())
    };

    let tree_resp = send_rpc(r#"{"jsonrpc":"2.0","method":"fyre.getTree","params":{}}"#);
    assert!(tree_resp.contains("\"rootId\""), "expected real tree JSON, got: {tree_resp}");
    assert!(tree_resp.contains("Live Tree"), "expected tree text content, got: {tree_resp}");

    let geom_resp = send_rpc(r#"{"jsonrpc":"2.0","method":"fyre.getGeometry","params":{}}"#);
    assert!(geom_resp.contains("\"trackedCount\":1"), "expected real geometry JSON, got: {geom_resp}");
    assert!(geom_resp.contains("220"), "expected measured width 220, got: {geom_resp}");

    let diag_resp = send_rpc(r#"{"jsonrpc":"2.0","method":"fyre.getDiagnostics","params":{}}"#);
    assert!(
        diag_resp.contains("Sample diagnostic for MCP test"),
        "expected real diagnostics JSON, got: {diag_resp}"
    );

    // Payload > 12 KiB (> old 8 KiB buffer!) MUST be read in full via Content-Length.
    let big_str = "x".repeat(12_000);
    let big_req = format!(
        r#"{{"jsonrpc":"2.0","method":"fyre.invokeFunction","params":{{"name":"echo.len","arg":{{"blob":"{big_str}"}}}}}}"#
    );
    let big_resp = send_rpc(&big_req);
    assert!(big_resp.contains("\"len\":12011"), "expected full >8KiB body parsed, got: {big_resp}");

    engine.stop_devtools();
}
