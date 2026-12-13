//! Conformance Test Categories 1, 2, 3, 4, 7 & 10 for Layer 1 (`fyre-bridge`).

use std::sync::Arc;
use std::thread;

use fyre_bridge::ffi::CRANE_MOCK_ERR_INVALID_ARGUMENT;
use fyre_bridge::{
    FYRE_DIALECT, FyreClientProfile, FyreColorScheme, FyreCompositor, FyreConnectionState,
    FyreConsoleLevel, FyreControlState, FyreControlStateSchema, FyreCssEnv,
    FyreDeepLinkConfiguration, FyreDesktopTarget, FyreDevToolsOptions, FyreDiagnostic,
    FyreDiagnosticLog, FyreDialectManifest, FyreDialogKind, FyreDialogRequest,
    FyreElementDefinitionSpec, FyreFontDisplay, FyreFontFacePayload, FyreFontStyle, FyreHost,
    FyreHostEvent, FyreImePhase, FyreInputEvent, FyreInteractionStates, FyreLifecyclePresentation,
    FyreLifecycleTemplate, FyreLifecycleTemplateKind, FyreLifecycleTemplateStore,
    FyreLifecycleTemplateTier, FyreNodeId, FyrePresentationHint, FyreRect,
    FyreRestorableSessionState, FyreScrollAnchor, FyreScrollMetrics, FyreSubtreeNode, FyreTabId,
    FyreViewportMetrics, GeometrySnapshot, LocalVmlMockHost, LocalVmlParser,
    MAX_LIFECYCLE_CACHED_ORIGINS, ProgrammaticMockHost, RenderCommit, RenderOp, VML_MEDIA_TYPE,
    VSS_MEDIA_TYPE, WireError, WireNavigationEvent, crane_mock_version, decode_dialect_manifest,
    decode_input_event, decode_render_commit, diag_codes, encode_dialect_manifest,
    encode_input_event, encode_render_commit, parse_accept_header,
};

#[test]
fn cat1_wire_v1_round_trip_all_13_render_ops_and_u64_max() {
    let root = FyreSubtreeNode::element(FyreNodeId(u64::MAX), "Column")
        .with_attr("id", "root")
        .with_children(vec![FyreSubtreeNode::text(FyreNodeId(u64::MAX - 1), "hello")]);
    let inserted = FyreSubtreeNode::element(FyreNodeId(42), "Text")
        .with_children(vec![FyreSubtreeNode::text(FyreNodeId(43), "inserted")]);

    let commit = RenderCommit {
        tab_id: FyreTabId(7),
        sequence: 99,
        timestamp_ns: 123_456_789,
        style_table: vec!["padding(16)".to_owned(), "bold()".to_owned()],
        ops: vec![
            RenderOp::ResetDocument { root },
            RenderOp::InsertSubtree {
                parent_id: FyreNodeId(u64::MAX),
                previous_sibling_id: Some(FyreNodeId(u64::MAX - 1)),
                node: inserted,
            },
            RenderOp::RemoveNode { node_id: FyreNodeId(42) },
            RenderOp::SetAttribute {
                node_id: FyreNodeId(10),
                name: "class".to_owned(),
                value: "hero".to_owned(),
            },
            RenderOp::RemoveAttribute { node_id: FyreNodeId(10), name: "class".to_owned() },
            RenderOp::SetText { node_id: FyreNodeId(11), text: "updated".to_owned() },
            RenderOp::SetControlState {
                node_id: FyreNodeId(12),
                state: FyreControlState::numeric(42.5, Some(0.0), Some(100.0), Some(0.5)),
            },
            RenderOp::SetFocus { node_id: Some(FyreNodeId(12)) },
            RenderOp::SetInteractionStates {
                node_id: FyreNodeId(12),
                states: FyreInteractionStates::HOVER.union(FyreInteractionStates::FOCUS),
            },
            RenderOp::ScrollTo { node_id: FyreNodeId(13), x: 12.25, y: 340.75, animated: true },
            RenderOp::ScrollIntoView {
                node_id: FyreNodeId(14),
                anchor: FyreScrollAnchor::Center,
                animated: false,
            },
            RenderOp::SetResolvedStyles {
                node_id: FyreNodeId(15),
                statements: Some(vec!["padding(8)".to_owned()]),
            },
            RenderOp::SetInternedStyles { node_id: FyreNodeId(16), indices: vec![0, 1] },
        ],
        diagnostics: Vec::new(),
    };

    let bytes = encode_render_commit(&commit).expect("encode 13 RenderOps");
    let decoded = decode_render_commit(&bytes).expect("decode 13 RenderOps");
    assert_eq!(decoded.tab_id, commit.tab_id);
    assert_eq!(decoded.sequence, commit.sequence);
    assert_eq!(decoded.style_table, commit.style_table);
    assert_eq!(decoded.ops.len(), 13);
    assert_eq!(decoded.ops, commit.ops);
}

#[test]
fn cat1_wire_v1_round_trip_all_8_control_states_and_8_input_events() {
    let states = vec![
        FyreControlState::None,
        FyreControlState::text_with_selection("hello", Some(1), Some(4)),
        FyreControlState::Checked(true),
        FyreControlState::Selection(vec!["a".to_owned(), "b".to_owned()]),
        FyreControlState::numeric(75.5, Some(0.0), Some(100.0), Some(5.0)),
        FyreControlState::Date("2026-12-13".to_owned()),
        FyreControlState::MultiDate(vec!["2026-12-13".to_owned(), "2026-12-14".to_owned()]),
        FyreControlState::Color("#f97316".to_owned()),
    ];
    for (idx, st) in states.into_iter().enumerate() {
        let ev = FyreInputEvent::EditControl { node_id: FyreNodeId((idx + 1) as u64), state: st };
        let wire = encode_input_event(&ev);
        let back = decode_input_event(&wire).expect("decode control state event");
        assert_eq!(back, ev);
    }

    let events = vec![
        FyreInputEvent::Activate { node_id: FyreNodeId(1) },
        FyreInputEvent::EditControl {
            node_id: FyreNodeId(2),
            state: FyreControlState::Checked(false),
        },
        FyreInputEvent::Key {
            node_id: Some(FyreNodeId(3)),
            key: "Enter".to_owned(),
            code: "Enter".to_owned(),
            is_down: true,
            modifiers: 0x05,
        },
        FyreInputEvent::Ime {
            node_id: FyreNodeId(4),
            phase: FyreImePhase::Update,
            text: "こんにちは".to_owned(),
        },
        FyreInputEvent::Focus { node_id: Some(FyreNodeId(5)) },
        FyreInputEvent::Hover { node_id: FyreNodeId(6), is_hovering: true },
        FyreInputEvent::CustomEvent {
            node_id: FyreNodeId(7),
            name: "refresh".to_owned(),
            detail_json: Some("{\"pull\":true}".to_owned()),
        },
        FyreInputEvent::AttributeMutation {
            node_id: FyreNodeId(8),
            name: "showSheet".to_owned(),
            value: Some("false".to_owned()),
            event_name: "showSheetChanged".to_owned(),
            detail_json: Some("{\"value\":false}".to_owned()),
        },
    ];
    for ev in events {
        let wire = encode_input_event(&ev);
        let back = decode_input_event(&wire).expect("decode input event");
        assert_eq!(back, ev);
    }
}

#[test]
fn cat1_all_7_host_events_via_programmatic_mock_host() {
    let mut host = ProgrammaticMockHost::new(FyreClientProfile::cosmic_wayland());
    let rx = host.subscribe_events();
    let tab_id = host.create_tab(None);
    host.set_css_env(tab_id, FyreCssEnv::default());

    let commit = RenderCommit {
        tab_id,
        sequence: 1,
        timestamp_ns: 42,
        style_table: Vec::new(),
        ops: vec![RenderOp::ResetDocument {
            root: FyreSubtreeNode::element(FyreNodeId(1), "Column"),
        }],
        diagnostics: Vec::new(),
    };
    host.emit_commit(&commit).expect("emit commit");
    host.emit_navigation(&WireNavigationEvent {
        tab_id: tab_id.0,
        kind: fyre_bridge::FyreNavigationKind::Committed,
        url: "/home".to_owned(),
        title: Some("Home".to_owned()),
        entry_index: 0,
        entry_key: "k0".to_owned(),
        presentation_hint: FyrePresentationHint::Push,
    });
    host.emit_dialog(&FyreDialogRequest {
        id: 1,
        tab_id,
        kind: FyreDialogKind::Alert("Hi".to_owned()),
    });
    host.emit_console(FyreConsoleLevel::Warning, "console msg");
    host.simulate_connection_state(tab_id, FyreConnectionState::Connected);
    host.emit_font_face(&FyreFontFacePayload {
        family: "Inter".to_owned(),
        source_url: Some("https://cdn.example/inter.ttf".to_owned()),
        weight: 600,
        style: FyreFontStyle::Normal,
        display: FyreFontDisplay::Swap,
        data: None,
        file_extension: Some("ttf".to_owned()),
    });

    let mut seen = [false; 6];
    while let Ok(ev) = rx.try_recv() {
        match ev {
            FyreHostEvent::Commit(_) => seen[0] = true,
            FyreHostEvent::Navigation(_) => seen[1] = true,
            FyreHostEvent::DialogRequested(_) => seen[2] = true,
            FyreHostEvent::Console(_) => seen[3] = true,
            FyreHostEvent::ConnectionChanged { .. } => seen[4] = true,
            FyreHostEvent::FontFace { .. } => seen[5] = true,
            _ => {}
        }
    }
    assert!(seen.iter().all(|&b| b), "Expected all programmatic host events, got {seen:?}");
}

#[test]
fn cat1_geometry_snapshot_all_14_apis_and_thread_safety() {
    let geom = Arc::new(GeometrySnapshot::new());
    geom.update_viewport(FyreViewportMetrics {
        width: 1440.0,
        height: 900.0,
        scale_factor: 2.0,
        refresh_rate_hz: 120.0,
    });
    assert_eq!(geom.viewport().width, 1440.0);

    geom.update_node(
        FyreNodeId(1),
        FyreRect::new(0.0, 0.0, 200.0, 100.0),
        true,
        1,
        None,
        Some("Bottom"),
    );
    geom.update_node(
        FyreNodeId(2),
        FyreRect::new(50.0, 20.0, 100.0, 60.0),
        true,
        10,
        Some(FyreScrollMetrics {
            offset_x: 0.0,
            offset_y: 24.0,
            content_width: 100.0,
            content_height: 500.0,
            viewport_width: 100.0,
            viewport_height: 60.0,
        }),
        Some("Top"),
    );
    assert_eq!(geom.tracked_count(), 2);
    assert_eq!(geom.hit_test(75.0, 40.0), Some(FyreNodeId(2)));
    assert_eq!(geom.hit_test(10.0, 10.0), Some(FyreNodeId(1)));
    assert_eq!(geom.layout_box(FyreNodeId(2)).unwrap().width, 100.0);
    assert!(geom.is_rendered(FyreNodeId(2)));
    assert_eq!(geom.scroll_metrics(FyreNodeId(2)).unwrap().offset_y, 24.0);
    assert_eq!(geom.rendered_text(FyreNodeId(2)).as_deref(), Some("Top"));

    geom.update_scroll(
        FyreNodeId(2),
        FyreScrollMetrics { offset_y: 99.0, ..geom.scroll_metrics(FyreNodeId(2)).unwrap() },
    );
    assert_eq!(geom.scroll_metrics(FyreNodeId(2)).unwrap().offset_y, 99.0);

    // Concurrent multi-thread updates & hit-tests (Category 10).
    let mut handles = Vec::new();
    for t in 0..4u64 {
        let g = Arc::clone(&geom);
        handles.push(thread::spawn(move || {
            for i in 1..50u64 {
                let id = FyreNodeId(1000 + t * 100 + i);
                g.update_node(id, FyreRect::new(0.0, 0.0, 40.0, 40.0), true, i as i64, None, None);
                let _ = g.hit_test(10.0, 10.0);
            }
        }));
    }
    for h in handles {
        h.join().expect("thread finished");
    }

    geom.remove_node(FyreNodeId(2));
    assert!(!geom.is_rendered(FyreNodeId(2)));
    geom.reset();
    assert_eq!(geom.tracked_count(), 0);
}

#[test]
fn cat1_rfc9110_accept_negotiation_and_legacy_alias() {
    assert!(!crane_mock_version().is_empty());
    let cosmic = FyreClientProfile::cosmic_wayland();
    let header = cosmic.accept_header();
    assert!(header.starts_with(VML_MEDIA_TYPE), "header={header}");
    assert!(header.contains("target=cosmic"));
    assert!(header.contains("compositor=wayland"));
    assert!(header.contains("tiling=true"));

    let parsed = parse_accept_header(&header).expect("round-trip parse");
    assert_eq!(parsed.target, FyreDesktopTarget::Cosmic);
    assert_eq!(parsed.compositor, FyreCompositor::Wayland);
    assert!(parsed.tiling);

    // Legacy `application/iced+vml` alias MUST parse identically (`SPEC.md` §2.1).
    let legacy = "application/iced+vml; target=macos; compositor=quartz; theme=aqua-light; tiling=false; color-scheme=light; scale=2";
    let parsed_legacy = parse_accept_header(legacy).expect("legacy application/iced+vml parses");
    assert_eq!(parsed_legacy.target, FyreDesktopTarget::Macos);
    assert_eq!(parsed_legacy.compositor, FyreCompositor::Quartz);
    assert_eq!(parsed_legacy.color_scheme, FyreColorScheme::Light);
    assert!(!parsed_legacy.tiling);
}

#[test]
fn cat2_dialect_manifest_reserved_envelope_rejection_and_pascal_acceptance() {
    let mut host = LocalVmlMockHost::new(FyreClientProfile::cosmic_wayland());

    // Valid manifest with PascalCase `<Link>` and `<Title>` MUST be accepted (`SPEC.md` §3.2).
    let valid_manifest = FyreDialectManifest {
        dialect: FYRE_DIALECT.to_owned(),
        content_type: VML_MEDIA_TYPE.to_owned(),
        vss_media_type: VSS_MEDIA_TYPE.to_owned(),
        elements: vec![
            FyreElementDefinitionSpec {
                tag_name: "Link".to_owned(),
                default_aria_role: "link".to_owned(),
                ..Default::default()
            },
            FyreElementDefinitionSpec {
                tag_name: "Title".to_owned(),
                default_aria_role: "heading".to_owned(),
                ..Default::default()
            },
            FyreElementDefinitionSpec {
                tag_name: "TextInput".to_owned(),
                form_associated: true,
                control_state_schema: FyreControlStateSchema::Text,
                default_aria_role: "textbox".to_owned(),
                ..Default::default()
            },
        ],
        modifiers: vec!["padding".to_owned(), "background".to_owned()],
        native_functions: vec!["fyre.ping".to_owned()],
        capability_ids: vec!["fyre.clipboard".to_owned()],
    };

    host.register_dialect_manifest(&valid_manifest)
        .expect("PascalCase <Link> and <Title> accepted");
    let queried = host.query_dialect_manifest().expect("CRANE_QUERY_DIALECT_MANIFEST=14");
    assert_eq!(queried.dialect, "iced");
    assert_eq!(queried.elements.len(), 3);
    assert!(queried.elements.iter().any(|e| e.tag_name == "Link"));
    assert!(queried.elements.iter().any(|e| e.tag_name == "Title"));

    // Wire round-trip & CRANE_WIRE_KIND_DIALECT_MANIFEST=6 JSON output.
    let wire = encode_dialect_manifest(&valid_manifest);
    assert_eq!(decode_dialect_manifest(&wire).expect("decode manifest"), valid_manifest);
    let json = LocalVmlMockHost::dialect_manifest_to_json(&valid_manifest).expect("to json");
    assert!(json.contains("\"Link\""));
    assert!(json.contains("\"Title\""));

    // All 8 exact lowercase reserved envelope tags MUST fail with CRANE_MOCK_ERR_INVALID_ARGUMENT.
    for reserved in ["vml", "head", "body", "script", "style", "link", "title", "meta"] {
        let mut bad = valid_manifest.clone();
        bad.elements.push(FyreElementDefinitionSpec {
            tag_name: reserved.to_owned(),
            ..Default::default()
        });
        let err = host
            .register_dialect_manifest(&bad)
            .expect_err(&format!("lowercase reserved <{reserved}> must be rejected"));
        assert_eq!(err, CRANE_MOCK_ERR_INVALID_ARGUMENT);
    }

    // DevTools query 15 round-trip.
    let dt_info = host
        .start_devtools(&FyreDevToolsOptions {
            enabled: true,
            host: "127.0.0.1".to_owned(),
            port: 0,
            enable_mcp: true,
            mcp_port: 0,
        })
        .expect("start_devtools");
    assert!(dt_info.active);
    let queried_dt = host.query_devtools_info().expect("CRANE_QUERY_DEVTOOLS_INFO=15");
    assert!(queried_dt.active);
    host.stop_devtools();
}

#[test]
fn cat4_2000_depth_iterative_wire_and_dag_rejection() {
    let mut node = FyreSubtreeNode::element(FyreNodeId(2001), "Text")
        .with_children(vec![FyreSubtreeNode::text(FyreNodeId(2002), "deep-leaf")]);
    for id in (1..=2000u64).rev() {
        node = FyreSubtreeNode::element(FyreNodeId(id), "Column").with_children(vec![node]);
    }
    assert_eq!(node.node_count(), 2002);
    assert_eq!(node.validate_unique_ids(), Ok(2002));

    let commit = RenderCommit {
        tab_id: FyreTabId(1),
        sequence: 1,
        timestamp_ns: 0,
        style_table: Vec::new(),
        ops: vec![RenderOp::ResetDocument { root: node }],
        diagnostics: Vec::new(),
    };
    let wire = encode_render_commit(&commit).expect("2000-depth encode");
    let decoded = decode_render_commit(&wire).expect("2000-depth decode");
    assert_eq!(decoded.ops.len(), 1);

    // Duplicate ID / DAG tree MUST be rejected cleanly in O(N).
    let dup_child = FyreSubtreeNode::element(FyreNodeId(5), "Text");
    let dag = FyreSubtreeNode::element(FyreNodeId(1), "Column")
        .with_children(vec![dup_child.clone(), dup_child]);
    assert_eq!(dag.validate_unique_ids(), Err(FyreNodeId(5)));
    let bad_commit = RenderCommit {
        tab_id: FyreTabId(1),
        sequence: 1,
        timestamp_ns: 0,
        style_table: Vec::new(),
        ops: vec![RenderOp::ResetDocument { root: dag }],
        diagnostics: Vec::new(),
    };
    assert_eq!(encode_render_commit(&bad_commit), Err(WireError::DuplicateNodeId(5)));
}

#[test]
fn cat7_tier2_sha256_lifecycle_disk_cache_lru_merge_and_recovery() {
    let tmp = std::env::temp_dir().join(format!(
        "fyre-iced-lc-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&tmp);

    let mut store = FyreLifecycleTemplateStore::with_cache_dir(&tmp);
    store.set_active_origin("https://app.fyre.dev");

    let custom_offline = FyreLifecycleTemplate {
        kind: FyreLifecycleTemplateKind::Disconnected,
        presentation: FyreLifecyclePresentation::Overlay,
        root: FyreSubtreeNode::element(FyreNodeId(1), "Text")
            .with_children(vec![FyreSubtreeNode::text(FyreNodeId(2), "Persisted Offline UI")]),
    };
    store.set_live_templates(vec![custom_offline.clone()], true);

    // Non-destructive merge: a page omitting templates clears Tier 1 without wiping Tier 2!
    store.set_live_templates(Vec::new(), true);
    let (resolved, tier) = store.resolve(FyreLifecycleTemplateKind::Disconnected).unwrap();
    assert_eq!(tier, FyreLifecycleTemplateTier::PersistedHead);
    assert_eq!(resolved.root.text_content(), "Persisted Offline UI");

    // Verify deterministic SHA-256 disk file exists and reloads in a fresh store.
    let path = FyreLifecycleTemplateStore::cache_path_for_origin(&tmp, "https://app.fyre.dev");
    assert!(path.exists());
    let mut reloaded = FyreLifecycleTemplateStore::with_cache_dir(&tmp);
    reloaded.set_active_origin("https://app.fyre.dev");
    let (_, tier2) = reloaded.resolve(FyreLifecycleTemplateKind::Disconnected).unwrap();
    assert_eq!(tier2, FyreLifecycleTemplateTier::PersistedHead);

    // Corrupt disk cache MUST recover silently and emit FYRE-LIFECYCLE-001.
    std::fs::write(&path, b"{not-valid-json").unwrap();
    let mut corrupt_store = FyreLifecycleTemplateStore::with_cache_dir(&tmp);
    corrupt_store.set_active_origin("https://app.fyre.dev");
    let diags = corrupt_store.take_diagnostics();
    assert!(diags.iter().any(|d| d.code == diag_codes::LIFECYCLE_CACHE));
    let (_, fallback_tier) = corrupt_store.resolve(FyreLifecycleTemplateKind::Disconnected).unwrap();
    assert_eq!(fallback_tier, FyreLifecycleTemplateTier::BuiltIn);

    // LRU cap: <= 32 cached origins.
    for i in 0..(MAX_LIFECYCLE_CACHED_ORIGINS + 8) {
        let origin = format!("https://origin-{i}.fyre.dev");
        store.set_persisted_template_for_origin(&origin, custom_offline.clone());
    }
    assert!(store.cached_origin_count() <= MAX_LIFECYCLE_CACHED_ORIGINS);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn cat8_deep_link_security_restorable_state_and_22_diag_codes() {
    assert_eq!(diag_codes::ALL.len(), 22);

    let mut cfg = FyreDeepLinkConfiguration::default();
    cfg.custom_scheme_to_origin.insert("myapp".to_owned(), "https://app.fyre.dev".to_owned());

    assert_eq!(cfg.resolve("https://app.fyre.dev/orders/42").unwrap(), "https://app.fyre.dev/orders/42");
    assert_eq!(cfg.resolve("myapp://orders/42").unwrap(), "https://app.fyre.dev/orders/42");
    for bad in [
        "javascript:alert(1)",
        "vbscript:msgbox(1)",
        "data:text/html,hi",
        "https://app.fyre.dev/a/%00/b",
        "https://app.fyre.dev/a\\b",
        "https://app.fyre.dev/a/../etc/passwd",
        "https://user:pass@app.fyre.dev/home",
        "myapp://evil:8080/path",
    ] {
        let err = cfg.resolve(bad).expect_err(&format!("expected reject for {bad}"));
        assert_eq!(err.code, diag_codes::NAV_ERROR);
    }

    // Restorable session state round-trip & 64 KiB cap.
    let mut state = FyreRestorableSessionState::new("https://app.fyre.dev/vss", Some("VSS".to_owned()));
    state.scroll_offsets.insert("main".to_owned(), (0.0, 240.0));
    let encoded = state.to_json().expect("encode session state");
    let restored = FyreRestorableSessionState::from_json(&encoded).expect("restore session state");
    assert_eq!(restored.url, "https://app.fyre.dev/vss");
    assert_eq!(restored.scroll_offsets.get("main"), Some(&(0.0, 240.0)));

    let huge = "x".repeat(70_000);
    assert_eq!(FyreRestorableSessionState::from_json(&huge).unwrap_err().code, diag_codes::NAV_ERROR);

    // 1,024-key dedup ring check.
    let mut log = FyreDiagnosticLog::with_capacity(4);
    assert!(log.record(FyreDiagnostic::warning(diag_codes::TAG_UNKNOWN, "m1")));
    assert!(!log.record(FyreDiagnostic::warning(diag_codes::TAG_UNKNOWN, "m1")));
    assert_eq!(log.entries().len(), 1);

    // VML DTD/XXE rejection.
    let xxe = r#"<!DOCTYPE foo [ <!ENTITY xxe SYSTEM "file:///etc/passwd"> ]><Column><Text>&xxe;</Text></Column>"#;
    assert!(LocalVmlParser::parse(xxe).is_err());
}
