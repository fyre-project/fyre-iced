//! End-to-end `fyre-tck` conformance & adversarial hardening test suite for `fyre-iced`.
//!
//! Loads every golden fixture from `${FYRE_TCK_DIR}/fixtures/` (`wire/`, `store/`, `security/`,
//! `capabilities/`, `vss/`) and verifies all `client-spec v1.2.0` + `crane-mock v0.3.0` +
//! `fyre-bridge v0.3.0` + strict unidirectional data flow guarantees.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

use fyre_bridge::{
    FyreCapabilityProvider, FyreClientProfile, FyreControlState, FyreDialectCapabilities,
    FyreFontDisplay, FyreFontFacePayload, FyreFontStyle, FyreHost, FyreInputEvent, FyreNodeId,
    FyreScrollMetrics, FyreSubtreeNode, FyreTabId, FyreViewportMetrics, GeometrySnapshot,
    JsonValue, LocalVmlParser, LocalVssEngine, RenderCommit, RenderOp, UrlContext,
    VssStylesheetSource, WireError, capability_ids, decode_css_env, decode_dialect_manifest,
    decode_font_face, decode_input_event, decode_input_event_bundle, decode_render_commit,
    diag_codes, encode_css_env, encode_dialect_manifest, encode_font_face, encode_input_event,
    encode_render_commit, sanitize_font_extension, sanitize_url, sha256_hex,
};
use fyre_iced::{
    AsyncImagePhase, FetchedResource, FyreElementRegistry, FyreEngine, FyreFontRegistry,
    FyreImageLoader, FyreImageResourceFetcher, FyreMessage, FyreNodeStore, FyreRenderState,
    IcedProfilePresets, IcedShareCapability, IcedStyleRegistry, MAX_INTERNED_FONT_FAMILIES,
    PickedFile, RenderOptions, SafeAttributes, inspect_image_dimensions, intern_font_family,
    interned_font_family_count, parse_color, render_tree_detailed,
};

fn tck_fixtures_dir() -> PathBuf {
    if let Ok(dir) = env::var("FYRE_TCK_DIR") {
        let p = PathBuf::from(dir).join("fixtures");
        if p.is_dir() {
            return p;
        }
    }
    let fallback = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("fyre-tck")
        .join("fixtures");
    assert!(
        fallback.is_dir(),
        "FYRE_TCK_DIR fixtures directory not found at {}",
        fallback.display()
    );
    fallback
}

fn read_json(path: &PathBuf) -> JsonValue {
    let raw = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    JsonValue::parse(&raw).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn wire_error_name(err: &WireError) -> &'static str {
    match err {
        WireError::InvalidMagic => "InvalidMagic",
        WireError::InvalidTag => "InvalidTag",
        WireError::InvalidUtf8 => "InvalidUtf8",
        WireError::LimitExceeded => "LimitExceeded",
        WireError::UnexpectedEof => "UnexpectedEof",
        WireError::TrailingBytes => "TrailingBytes",
        WireError::DuplicateNodeId(_) => "DuplicateNodeId",
    }
}

fn parse_url_context(name: &str) -> UrlContext {
    match name {
        "navigation" => UrlContext::Navigation,
        "link" => UrlContext::Link,
        "share" => UrlContext::Share,
        "image" => UrlContext::Image,
        "font" => UrlContext::Font,
        "deep_link" => UrlContext::DeepLink,
        other => panic!("unexpected URL context in TCK fixture: {other}"),
    }
}

fn json_u64(v: &JsonValue, key: &str) -> u64 {
    let str_key = format!("{key}_str");
    if let Some(s) = v.get(&str_key).and_then(JsonValue::as_str) {
        return s.parse::<u64>().unwrap_or_else(|e| panic!("parse {str_key}='{s}': {e}"));
    }
    v.get(key)
        .and_then(JsonValue::as_u64)
        .unwrap_or_else(|| panic!("missing u64 field '{key}'"))
}

fn parse_subtree_from_json(v: &JsonValue) -> FyreSubtreeNode {
    let id = FyreNodeId(json_u64(v, "id"));
    let kind_raw = v.get("kind").and_then(JsonValue::as_u64).unwrap_or(1);
    let tag = v.get("tag_name").and_then(JsonValue::as_str).unwrap_or("").to_owned();
    let text = v.get("text_value").and_then(JsonValue::as_str).unwrap_or("").to_owned();
    let children: Vec<FyreSubtreeNode> = v
        .get("children")
        .and_then(JsonValue::as_array)
        .map(|arr| arr.iter().map(parse_subtree_from_json).collect())
        .unwrap_or_default();

    let mut node = match kind_raw {
        2 => FyreSubtreeNode::text(id, text),
        4 => FyreSubtreeNode::fragment(id, children),
        _ => FyreSubtreeNode::element(id, tag).with_children(children),
    };
    if let Some(arr) = v.get("attributes").and_then(JsonValue::as_array) {
        for kv in arr {
            if let (Some(k), Some(val)) = (
                kv.get("key").and_then(JsonValue::as_str),
                kv.get("value").and_then(JsonValue::as_str),
            ) {
                node.attributes.insert(k.to_owned(), val.to_owned());
            }
        }
    }
    node
}

fn parse_control_state_from_json(v: &JsonValue) -> FyreControlState {
    match v.get("kind").and_then(JsonValue::as_str).unwrap_or("none") {
        "text" => FyreControlState::Text {
            value: v.get("value").and_then(JsonValue::as_str).unwrap_or("").to_owned(),
            selection_start: v
                .get("selection_start")
                .and_then(JsonValue::as_i64)
                .and_then(|n| i32::try_from(n).ok()),
            selection_end: v
                .get("selection_end")
                .and_then(JsonValue::as_i64)
                .and_then(|n| i32::try_from(n).ok()),
        },
        "checked" => {
            FyreControlState::Checked(v.get("value").and_then(JsonValue::as_bool).unwrap_or(false))
        }
        "numeric" => FyreControlState::Numeric {
            value: v.get("value").and_then(JsonValue::as_f64).unwrap_or(0.0),
            min: v.get("min").and_then(JsonValue::as_f64),
            max: v.get("max").and_then(JsonValue::as_f64),
            step: v.get("step").and_then(JsonValue::as_f64),
        },
        _ => FyreControlState::None,
    }
}

fn parse_op_from_json(v: &JsonValue) -> RenderOp {
    match v.get("op").and_then(JsonValue::as_str).unwrap_or("") {
        "reset_document" => RenderOp::ReplaceRoot {
            root: parse_subtree_from_json(v.get("root").expect("reset_document.root")),
        },
        "insert_subtree" => RenderOp::InsertSubtree {
            parent_id: FyreNodeId(json_u64(v, "parent_id")),
            previous_sibling_id: v
                .get("previous_sibling_id")
                .and_then(JsonValue::as_u64)
                .map(FyreNodeId),
            node: parse_subtree_from_json(v.get("node").expect("insert_subtree.node")),
        },
        "remove_node" => RenderOp::RemoveNode { node_id: FyreNodeId(json_u64(v, "node_id")) },
        "set_attribute" => RenderOp::SetAttribute {
            node_id: FyreNodeId(json_u64(v, "node_id")),
            name: v.get("name").and_then(JsonValue::as_str).unwrap_or("").to_owned(),
            value: v.get("value").and_then(JsonValue::as_str).unwrap_or("").to_owned(),
        },
        "set_control_state" => RenderOp::SetControlState {
            node_id: FyreNodeId(json_u64(v, "node_id")),
            state: parse_control_state_from_json(v.get("state").expect("set_control_state.state")),
            acknowledged_edit_revision: json_u64(v, "acknowledged_edit_revision"),
        },
        other => panic!("unexpected op kind in store TCK fixture: {other}"),
    }
}

fn parse_commit_from_json(v: &JsonValue) -> RenderCommit {
    let sequence = json_u64(v, "sequence");
    let ops = v
        .get("ops")
        .and_then(JsonValue::as_array)
        .map(|arr| arr.iter().map(parse_op_from_json).collect())
        .unwrap_or_default();
    RenderCommit {
        tab_id: FyreTabId(1),
        sequence,
        timestamp_ns: 0,
        style_table: Vec::new(),
        ops,
        diagnostics: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// 1. FYRE_WIRE_V1 Binary Fixtures (all 7 valid + all 8 invalid from manifest)
// ---------------------------------------------------------------------------

#[test]
fn tck_wire_all_valid_and_invalid_fixtures() {
    let wire_dir = tck_fixtures_dir().join("wire");
    let manifest = read_json(&wire_dir.join("manifest.json"));

    let valid = manifest.get("valid").and_then(JsonValue::as_array).expect("manifest.valid");
    assert_eq!(valid.len(), 7, "expected 7 valid wire fixtures");

    for entry in valid {
        let name = entry.get("name").and_then(JsonValue::as_str).unwrap();
        let bin_name = entry.get("bin").and_then(JsonValue::as_str).unwrap();
        let json_name = entry.get("json").and_then(JsonValue::as_str).unwrap();
        let kind = entry.get("record_kind").and_then(JsonValue::as_str).unwrap();
        let expected_sha = entry.get("sha256").and_then(JsonValue::as_str).unwrap();
        let expected_len = entry.get("byte_length").and_then(JsonValue::as_u64).unwrap() as usize;

        let raw = fs::read(wire_dir.join(bin_name)).expect("read wire bin");
        assert_eq!(raw.len(), expected_len, "{name}: byte_length mismatch");
        assert_eq!(sha256_hex(&raw), expected_sha, "{name}: sha256 mismatch");
        let expected = read_json(&wire_dir.join(json_name));

        match kind {
            "RenderCommit" => {
                let decoded = decode_render_commit(&raw)
                    .unwrap_or_else(|e| panic!("{name}: decode_render_commit failed: {e}"));
                assert_eq!(decoded.tab_id.0, json_u64(&expected, "tab_id"), "{name}: tab_id");
                assert_eq!(decoded.sequence, json_u64(&expected, "sequence"), "{name}: sequence");
                if name == "deep_tree_2000" {
                    let Some(RenderOp::ReplaceRoot { root }) = decoded.ops.first() else {
                        panic!("deep_tree_2000 missing ReplaceRoot");
                    };
                    let mut cur = root;
                    let mut depth = 0usize;
                    while let Some(child) = cur.children.first() {
                        cur = child;
                        depth += 1;
                    }
                    assert_eq!(depth, 2000);
                    assert_eq!(cur.id, FyreNodeId(2001));
                    assert_eq!(cur.text, "deep-leaf-2000");
                } else {
                    let exp_ops = expected.get("ops").and_then(JsonValue::as_array).unwrap();
                    assert_eq!(decoded.ops.len(), exp_ops.len(), "{name}: op count");
                }
                let reencoded = encode_render_commit(&decoded);
                assert_eq!(reencoded, raw, "{name}: RenderCommit wire round-trip mismatch");
            }
            "InputEventBundle" => {
                let events = decode_input_event_bundle(&raw)
                    .unwrap_or_else(|e| panic!("{name}: decode_input_event_bundle failed: {e}"));
                let exp_events = expected.get("events").and_then(JsonValue::as_array).unwrap();
                assert_eq!(events.len(), exp_events.len());
                for (i, (ev, exp_ev)) in events.iter().zip(exp_events.iter()).enumerate() {
                    let reencoded = encode_input_event(ev);
                    let exp_hex = exp_ev.get("hex").and_then(JsonValue::as_str).unwrap();
                    assert_eq!(bytes_to_hex(&reencoded), exp_hex, "{name}[{i}] wire hex mismatch");
                    let exp_tag = exp_ev.get("tag").and_then(JsonValue::as_u64).unwrap() as u8;
                    assert_eq!(reencoded[0], exp_tag, "{name}[{i}] tag byte mismatch");
                }
            }
            "FontFacePayload" => {
                let ff = decode_font_face(&raw)
                    .unwrap_or_else(|e| panic!("{name}: decode_font_face failed: {e}"));
                assert_eq!(ff.node_id.0, json_u64(&expected, "node_id"));
                assert_eq!(ff.family, expected.get("family").and_then(JsonValue::as_str).unwrap());
                assert_eq!(
                    u64::from(ff.weight),
                    expected.get("weight").and_then(JsonValue::as_u64).unwrap()
                );
                let raw_font = ff.font_bytes.as_deref().expect("binary font_bytes present");
                assert_eq!(
                    bytes_to_hex(raw_font),
                    expected.get("font_bytes_hex").and_then(JsonValue::as_str).unwrap()
                );
                assert!(std::str::from_utf8(raw_font).is_err(), "fixture verifies raw non-UTF-8");
                assert_eq!(encode_font_face(&ff), raw, "{name}: FontFacePayload round-trip");
            }
            "CSSEnv" => {
                let env = decode_css_env(&raw)
                    .unwrap_or_else(|e| panic!("{name}: decode_css_env failed: {e}"));
                assert_eq!(
                    env.safe_area_top,
                    expected.get("safe_area_top").and_then(JsonValue::as_f64).unwrap()
                );
                assert_eq!(
                    env.safe_area_right,
                    expected.get("safe_area_right").and_then(JsonValue::as_f64).unwrap()
                );
                assert_eq!(
                    env.safe_area_bottom,
                    expected.get("safe_area_bottom").and_then(JsonValue::as_f64).unwrap()
                );
                assert_eq!(
                    env.safe_area_left,
                    expected.get("safe_area_left").and_then(JsonValue::as_f64).unwrap()
                );
                assert_eq!(
                    env.keyboard_height,
                    expected.get("keyboard_height").and_then(JsonValue::as_f64).unwrap()
                );
                assert_eq!(encode_css_env(&env), raw, "{name}: CSSEnv round-trip");
            }
            "DialectManifest" => {
                let dm = decode_dialect_manifest(&raw)
                    .unwrap_or_else(|e| panic!("{name}: decode_dialect_manifest failed: {e}"));
                assert_eq!(dm.dialect, expected.get("dialect").and_then(JsonValue::as_str).unwrap());
                assert_eq!(
                    dm.elements.len(),
                    expected.get("elements").and_then(JsonValue::as_array).unwrap().len()
                );
                assert_eq!(encode_dialect_manifest(&dm), raw, "{name}: DialectManifest round-trip");
            }
            other => panic!("unexpected valid wire record_kind: {other}"),
        }
    }

    let invalid = manifest.get("invalid").and_then(JsonValue::as_array).expect("manifest.invalid");
    assert_eq!(invalid.len(), 8, "expected 8 invalid wire fixtures");

    for entry in invalid {
        let name = entry.get("name").and_then(JsonValue::as_str).unwrap();
        let bin_name = entry.get("bin").and_then(JsonValue::as_str).unwrap();
        let kind = entry.get("record_kind").and_then(JsonValue::as_str).unwrap();
        let expected_sha = entry.get("sha256").and_then(JsonValue::as_str).unwrap();
        let expected_errs: Vec<&str> = entry
            .get("expected_errors")
            .and_then(JsonValue::as_array)
            .unwrap()
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();

        let raw = fs::read(wire_dir.join(bin_name)).expect("read invalid wire bin");
        assert_eq!(sha256_hex(&raw), expected_sha, "{name}: sha256 mismatch");

        let err = match kind {
            "RenderCommit" => decode_render_commit(&raw).expect_err(&format!("{name} must fail")),
            "InputEvent" => decode_input_event(&raw).expect_err(&format!("{name} must fail")),
            other => panic!("unexpected invalid wire record_kind: {other}"),
        };
        let actual_name = wire_error_name(&err);
        assert!(
            expected_errs.contains(&actual_name),
            "{name}: got WireError::{actual_name} ({err}), expected one of {expected_errs:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// 2. Store Sequence, u64::MAX -> 1 Wraparound, Atomic Rollback & Unidirectional
// ---------------------------------------------------------------------------

#[test]
fn tck_store_sequence_atomicity_and_unidirectional_reconciliation() {
    let fixture = read_json(&tck_fixtures_dir().join("store").join("sequence_and_atomicity.json"));
    let cases = fixture.get("cases").and_then(JsonValue::as_array).expect("store cases");
    assert_eq!(cases.len(), 7);

    for case in cases {
        let id = case.get("id").and_then(JsonValue::as_str).unwrap();
        match id {
            "seq_zero_rejected" => {
                let mut store = FyreNodeStore::new();
                let commit = parse_commit_from_json(&case.get("commits").unwrap().as_array().unwrap()[0]);
                let out = store.apply_commit(&commit, None);
                assert!(!out.applied && out.needs_resync);
                assert_eq!(out.diagnostics[0].code, diag_codes::BRIDGE_PROTOCOL);
                assert_eq!(store.last_applied_sequence(), 0);
                assert!(store.root_id().is_none() && store.is_empty());
            }
            "seq_duplicate_ignored" => {
                let mut store = FyreNodeStore::new();
                let commits = case.get("commits").unwrap().as_array().unwrap();
                let out1 = store.apply_commit(&parse_commit_from_json(&commits[0]), None);
                assert!(out1.applied);
                let out2 = store.apply_commit(&parse_commit_from_json(&commits[1]), None);
                assert!(!out2.applied && !out2.needs_resync);
                assert_eq!(store.last_applied_sequence(), 1);
                assert_eq!(store.node(FyreNodeId(1)).unwrap().attr("title"), Some("first"));
            }
            "seq_gap_rejected_no_mutation" => {
                let mut store = FyreNodeStore::new();
                let commits = case.get("commits").unwrap().as_array().unwrap();
                assert!(store.apply_commit(&parse_commit_from_json(&commits[0]), None).applied);
                let out2 = store.apply_commit(&parse_commit_from_json(&commits[1]), None);
                assert!(!out2.applied && out2.needs_resync);
                assert_eq!(out2.diagnostics[0].code, diag_codes::BRIDGE_PROTOCOL);
                assert_eq!(store.last_applied_sequence(), 1);
                assert_eq!(store.node(FyreNodeId(1)).unwrap().attr("state"), Some("clean"));

                // Also verify ReplaceRoot CANNOT bypass a sequence gap without explicit resync!
                let gap_reset = RenderCommit {
                    tab_id: FyreTabId(1),
                    sequence: 3,
                    timestamp_ns: 0,
                    style_table: Vec::new(),
                    ops: vec![RenderOp::ReplaceRoot {
                        root: FyreSubtreeNode::element(FyreNodeId(99), "Column"),
                    }],
                    diagnostics: Vec::new(),
                };
                let out_gap_reset = store.apply_commit(&gap_reset, None);
                assert!(!out_gap_reset.applied && out_gap_reset.needs_resync);
                assert_eq!(store.root_id(), Some(FyreNodeId(1)));
            }
            "seq_u64_max_wraps_to_1" => {
                let mut store = FyreNodeStore::new();
                let init_seq = json_u64(case, "initial_last_sequence");
                assert_eq!(init_seq, u64::MAX);
                let init_root = parse_subtree_from_json(case.get("initial_tree").unwrap());
                assert!(
                    store
                        .apply_commit(
                            &RenderCommit {
                                tab_id: FyreTabId(1),
                                sequence: init_seq,
                                timestamp_ns: 0,
                                style_table: Vec::new(),
                                ops: vec![RenderOp::ReplaceRoot { root: init_root }],
                                diagnostics: Vec::new(),
                            },
                            None,
                        )
                        .applied
                );
                let steps = case.get("steps").unwrap().as_array().unwrap();
                // Step 0: wrap to 0 rejected
                let out_zero =
                    store.apply_commit(&parse_commit_from_json(steps[0].get("commit").unwrap()), None);
                assert!(!out_zero.applied);
                assert_eq!(out_zero.diagnostics[0].code, diag_codes::BRIDGE_PROTOCOL);
                assert_eq!(store.last_applied_sequence(), u64::MAX);
                assert_eq!(store.node(FyreNodeId(1)).unwrap().attr("step"), Some("max"));
                // Step 1: wrap to 1 accepted
                let out_one =
                    store.apply_commit(&parse_commit_from_json(steps[1].get("commit").unwrap()), None);
                assert!(out_one.applied);
                assert_eq!(store.last_applied_sequence(), 1);
                assert_eq!(store.node(FyreNodeId(1)).unwrap().attr("step"), Some("wrapped-1"));
            }
            "atomic_batch_rollback_duplicate_id" => {
                let mut store = FyreNodeStore::new();
                assert!(
                    store
                        .apply_commit(&parse_commit_from_json(case.get("setup_commit").unwrap()), None)
                        .applied
                );
                let out = store.apply_commit(
                    &parse_commit_from_json(case.get("failing_commit").unwrap()),
                    None,
                );
                assert!(!out.applied && out.needs_resync);
                assert_eq!(out.diagnostics[0].code, diag_codes::BRIDGE_PROTOCOL);
                assert_eq!(store.last_applied_sequence(), 1);
                assert!(store.node(FyreNodeId(1)).unwrap().attr("k").is_none());
                assert_eq!(store.node(FyreNodeId(1)).unwrap().child_ids.len(), 0);
            }
            "atomic_batch_rollback_cycle" => {
                for sub in case.get("subcases").unwrap().as_array().unwrap() {
                    let sub_name = sub.get("name").and_then(JsonValue::as_str).unwrap();
                    let mut store = FyreNodeStore::new();
                    assert!(
                        store
                            .apply_commit(
                                &parse_commit_from_json(case.get("setup_commit").unwrap()),
                                None,
                            )
                            .applied
                    );
                    let out = store.apply_commit(
                        &parse_commit_from_json(sub.get("failing_commit").unwrap()),
                        None,
                    );
                    assert!(!out.applied && out.needs_resync, "{sub_name} must fail atomically");
                    assert_eq!(out.diagnostics[0].code, diag_codes::BRIDGE_PROTOCOL);
                    assert_eq!(store.last_applied_sequence(), 1);
                    assert!(
                        store.node(FyreNodeId(2)).unwrap().attr("mutated").is_none(),
                        "{sub_name}: SetAttribute was not rolled back!"
                    );
                    assert!(store.node(FyreNodeId(3)).is_none());
                    assert!(store.node(FyreNodeId(10)).is_none());
                }
            }
            "unidirectional_no_local_attr_mutation" => {
                let mut store = FyreNodeStore::new();
                let nid = FyreNodeId(json_u64(case, "node_id"));
                let root = FyreSubtreeNode::element(FyreNodeId(1), "Column").with_children(vec![
                    FyreSubtreeNode::element(nid, "TextInput")
                        .with_attr("value", "initial")
                        .with_attr("data-open", "false"),
                ]);
                assert!(
                    store
                        .apply_commit(
                            &RenderCommit {
                                tab_id: FyreTabId(1),
                                sequence: 1,
                                timestamp_ns: 0,
                                style_table: Vec::new(),
                                ops: vec![RenderOp::ReplaceRoot { root }],
                                diagnostics: Vec::new(),
                            },
                            None,
                        )
                        .applied
                );

                for edit in case.get("local_edits").unwrap().as_array().unwrap() {
                    let expected_rev = json_u64(edit, "edit_revision");
                    let txt = edit.get("text").and_then(JsonValue::as_str).unwrap();
                    let sel = edit.get("selection_utf16").and_then(JsonValue::as_array).unwrap();
                    let s0 = i32::try_from(sel[0].as_i64().unwrap()).unwrap();
                    let s1 = i32::try_from(sel[1].as_i64().unwrap()).unwrap();
                    let rev = store.record_text_edit(nid, txt.to_owned(), Some(s0), Some(s1));
                    assert_eq!(rev, expected_rev);
                    let wire = encode_input_event(&FyreInputEvent::EditControl {
                        node_id: nid,
                        state: FyreControlState::text_with_selection(txt, Some(s0), Some(s1)),
                        edit_revision: rev,
                    });
                    assert_eq!(wire[0], 1, "must emit EditControl tag 1");
                }

                // DOM attributes MUST remain untouched after local edits!
                assert_eq!(store.node(nid).unwrap().attr("value"), Some("initial"));
                assert_eq!(store.node(nid).unwrap().attr("data-open"), Some("false"));

                let mut seq = 2u64;
                for step in case.get("reconciliation_steps").unwrap().as_array().unwrap() {
                    let step_name = step.get("name").and_then(JsonValue::as_str).unwrap();
                    let op = parse_op_from_json(step.get("incoming_op").unwrap());
                    assert!(
                        store
                            .apply_commit(
                                &RenderCommit {
                                    tab_id: FyreTabId(1),
                                    sequence: seq,
                                    timestamp_ns: 0,
                                    style_table: Vec::new(),
                                    ops: vec![op],
                                    diagnostics: Vec::new(),
                                },
                                None,
                            )
                            .applied
                    );
                    seq += 1;
                    let expected_txt =
                        step.get("expected_displayed_text").and_then(JsonValue::as_str).unwrap();
                    assert_eq!(
                        store.display_text_for(nid),
                        expected_txt,
                        "reconciliation step '{step_name}' failed"
                    );
                }
            }
            other => panic!("unhandled store TCK case: {other}"),
        }
    }
}

// ---------------------------------------------------------------------------
// 3. Security: All 26 URL Vectors + Font Extension Allowlist
// ---------------------------------------------------------------------------

#[test]
fn tck_security_all_26_url_vectors_and_font_extensions() {
    let fixture = read_json(&tck_fixtures_dir().join("security").join("url_and_injection.json"));
    let vectors = fixture.get("url_vectors").and_then(JsonValue::as_array).expect("url_vectors");
    assert_eq!(vectors.len(), 26, "expected all 26 canonical URL security vectors");

    let share = IcedShareCapability::new();

    for vec_entry in vectors {
        let url = vec_entry.get("url").and_then(JsonValue::as_str).unwrap();
        let category = vec_entry.get("category").and_then(JsonValue::as_str).unwrap();

        for ctx_val in vec_entry.get("allowed_contexts").unwrap().as_array().unwrap() {
            let ctx_name = ctx_val.as_str().unwrap();
            let ctx = parse_url_context(ctx_name);
            assert!(
                sanitize_url(url, ctx).is_ok(),
                "vector '{category}' ({url:?}) MUST be allowed in {ctx_name}"
            );
            let mut diags = Vec::new();
            assert!(
                SafeAttributes::safe_url_for_context(url, "href", ctx, FyreNodeId(1), &mut diags)
                    .is_some(),
                "SafeAttributes must allow '{category}' in {ctx_name}"
            );
            assert!(diags.is_empty());

            if ctx == UrlContext::Share {
                let mut payload = String::from("{\"url\":");
                fyre_bridge::write_json_string(&mut payload, url);
                payload.push('}');
                let res = share.invoke("share", &payload);
                assert!(res.is_ok(), "IcedShareCapability must allow '{category}' ({url:?}): {res:?}");
            }
            if ctx == UrlContext::Font {
                assert!(
                    FyreFontRegistry::validate_font_url(url).is_ok(),
                    "FyreFontRegistry must allow '{category}' ({url:?})"
                );
            }
        }

        for ctx_val in vec_entry.get("denied_contexts").unwrap().as_array().unwrap() {
            let ctx_name = ctx_val.as_str().unwrap();
            let ctx = parse_url_context(ctx_name);
            assert!(
                sanitize_url(url, ctx).is_err(),
                "vector '{category}' ({url:?}) MUST be denied in {ctx_name}"
            );
            let mut diags = Vec::new();
            assert!(
                SafeAttributes::safe_url_for_context(url, "href", ctx, FyreNodeId(1), &mut diags)
                    .is_none(),
                "SafeAttributes must deny '{category}' in {ctx_name}"
            );
            assert!(diags.iter().any(|d| d.code == diag_codes::ATTR_SANITIZED));

            if ctx == UrlContext::Share {
                let mut payload = String::from("{\"url\":");
                fyre_bridge::write_json_string(&mut payload, url);
                payload.push('}');
                assert!(
                    share.invoke("share", &payload).is_err(),
                    "IcedShareCapability MUST reject '{category}' ({url:?})"
                );
            }
            if ctx == UrlContext::Font {
                assert!(
                    FyreFontRegistry::validate_font_url(url).is_err(),
                    "FyreFontRegistry MUST reject '{category}' ({url:?})"
                );
            }
        }
    }

    let font_allow = fixture.get("font_extension_allowlist").expect("font_extension_allowlist");
    for ext_v in font_allow.get("allowed").unwrap().as_array().unwrap() {
        let ext = ext_v.as_str().unwrap();
        assert_eq!(sanitize_font_extension(ext), Some(ext));
        assert!(FyreFontRegistry::validate_font_url(&format!("https://cdn.fyre.dev/f.{ext}")).is_ok());
    }
    for ext_v in font_allow.get("denied").unwrap().as_array().unwrap() {
        let ext = ext_v.as_str().unwrap();
        assert!(sanitize_font_extension(ext).is_none(), "denied font ext '{ext:?}' leaked");
        if !ext.is_empty() && !ext.contains('/') && !ext.contains('\\') {
            assert!(
                FyreFontRegistry::validate_font_url(&format!("https://cdn.fyre.dev/f.{ext}"))
                    .is_err(),
                "validate_font_url must reject disallowed extension '{ext:?}'"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 4. Capabilities: Canonical 7 IDs, Tier-A Schemas, Forbidden Methods & Isolation
// ---------------------------------------------------------------------------

#[test]
fn tck_capabilities_tier_a_schemas_and_privacy_isolation() {
    let fixture = read_json(&tck_fixtures_dir().join("capabilities").join("schemas.json"));
    let caps = fixture.get("capabilities").unwrap();
    let forbidden_aliases = fixture.get("forbidden_alias_ids").unwrap().as_array().unwrap();

    let mut engine = FyreEngine::with_local_mock(FyreClientProfile::cosmic_wayland());
    engine.file_picker().set_picked_file_adapter(Some(Arc::new(|_accept, _multi| {
        vec![PickedFile {
            name: "spec.txt".to_owned(),
            uri: "file:///sandbox/spec.txt".to_owned(),
            mime_type: Some("text/plain".to_owned()),
            size: Some(42),
        }]
    })));
    let manifest = engine.start().expect("engine.start");

    // All 4 Tier-A canonical IDs MUST be registered; ZERO Tier-B privacy IDs and ZERO aliases!
    for tier_a in [
        capability_ids::CLIPBOARD,
        capability_ids::FILE_PICKER,
        capability_ids::SHARE,
        capability_ids::HAPTICS,
    ] {
        assert!(
            manifest.capability_ids.iter().any(|id| id == tier_a),
            "missing Tier-A capability {tier_a}"
        );
    }
    for tier_b in [
        capability_ids::GEOLOCATION,
        capability_ids::MOTION,
        capability_ids::NOTIFICATIONS,
    ] {
        assert!(
            !manifest.capability_ids.iter().any(|id| id == tier_b),
            "privacy violation: Tier-B capability {tier_b} registered by default!"
        );
    }
    for alias in forbidden_aliases {
        let alias_str = alias.as_str().unwrap();
        assert!(
            !manifest.capability_ids.iter().any(|id| id == alias_str),
            "forbidden capability alias '{alias_str}' registered!"
        );
    }

    // fyre.clipboard: read -> {"text": null}, write -> {"ok": true}, read -> {"text": "..."}
    let rd0 = JsonValue::parse(
        &engine.host().invoke_capability("fyre.clipboard", "read", "{}").unwrap(),
    )
    .unwrap();
    assert!(matches!(rd0.get("text"), Some(JsonValue::Null)));
    let wr = JsonValue::parse(
        &engine.host().invoke_capability("fyre.clipboard", "write", r#"{"text":"tck-ok"}"#).unwrap(),
    )
    .unwrap();
    assert_eq!(wr.get("ok").and_then(JsonValue::as_bool), Some(true));
    let rd1 = JsonValue::parse(
        &engine.host().invoke_capability("fyre.clipboard", "read", "{}").unwrap(),
    )
    .unwrap();
    assert_eq!(rd1.get("text").and_then(JsonValue::as_str), Some("tck-ok"));

    // fyre.filePicker: pick schema + ALL forbidden directory-listing methods rejected!
    let fp = JsonValue::parse(
        &engine
            .host()
            .invoke_capability("fyre.filePicker", "pick", r#"{"accept":["text/plain"],"multiple":false}"#)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(fp.get("cancelled").and_then(JsonValue::as_bool), Some(false));
    let files = fp.get("files").and_then(JsonValue::as_array).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].get("name").and_then(JsonValue::as_str), Some("spec.txt"));
    assert_eq!(files[0].get("uri").and_then(JsonValue::as_str), Some("file:///sandbox/spec.txt"));
    assert_eq!(files[0].get("mimeType").and_then(JsonValue::as_str), Some("text/plain"));
    assert_eq!(files[0].get("size").and_then(JsonValue::as_u64), Some(42));

    let forbidden_fp = caps
        .get("fyre.filePicker")
        .unwrap()
        .get("forbidden_methods")
        .unwrap()
        .as_array()
        .unwrap();
    for m in forbidden_fp {
        let method = m.as_str().unwrap();
        let resp = engine.host().invoke_capability("fyre.filePicker", method, "{}").unwrap();
        let parsed = JsonValue::parse(&resp).unwrap();
        assert!(
            parsed.get("error").is_some(),
            "fyre.filePicker.{method} MUST return structured error, got: {resp}"
        );
    }

    // fyre.share: https allowed, ALL url_forbidden_schemes rejected!
    let sh_ok = JsonValue::parse(
        &engine
            .host()
            .invoke_capability("fyre.share", "share", r#"{"title":"Fyre","url":"https://fyre.dev"}"#)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(sh_ok.get("shared").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(sh_ok.get("cancelled").and_then(JsonValue::as_bool), Some(false));

    let forbidden_schemes = caps
        .get("fyre.share")
        .unwrap()
        .get("url_forbidden_schemes")
        .unwrap()
        .as_array()
        .unwrap();
    for sch in forbidden_schemes {
        let scheme = sch.as_str().unwrap();
        let payload = format!(r#"{{"url":"{scheme}://evil/payload"}}"#);
        let resp = engine.host().invoke_capability("fyre.share", "share", &payload).unwrap();
        let parsed = JsonValue::parse(&resp).unwrap();
        assert!(
            parsed.get("error").is_some(),
            "fyre.share MUST reject scheme '{scheme}://', got: {resp}"
        );
    }

    // fyre.haptics: ALL 7 allowed_styles succeed, bogus style returns error!
    let styles = caps
        .get("fyre.haptics")
        .unwrap()
        .get("methods")
        .unwrap()
        .get("trigger")
        .unwrap()
        .get("allowed_styles")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(styles.len(), 7);
    for st in styles {
        let style = st.as_str().unwrap();
        let resp = JsonValue::parse(
            &engine
                .host()
                .invoke_capability("fyre.haptics", "trigger", &format!(r#"{{"style":"{style}"}}"#))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(resp.get("ok").and_then(JsonValue::as_bool), Some(true));
    }
    let bad_haptic = JsonValue::parse(
        &engine
            .host()
            .invoke_capability("fyre.haptics", "trigger", r#"{"style":"nuclear"}"#)
            .unwrap(),
    )
    .unwrap();
    assert!(bad_haptic.get("error").is_some());
}

// ---------------------------------------------------------------------------
// 5. VSS 1.1 Conformance Fixtures + IcedStyleRegistry One-Way attr()
// ---------------------------------------------------------------------------

fn find_node_by_attr_id<'a>(root: &'a FyreSubtreeNode, target_id: &str) -> Option<&'a FyreSubtreeNode> {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.attributes.get("id").map(String::as_str) == Some(target_id) {
            return Some(node);
        }
        for c in node.children.iter().rev() {
            stack.push(c);
        }
    }
    None
}

#[test]
fn tck_vss_conformance_fixtures_and_one_way_attr() {
    let fixture = read_json(&tck_fixtures_dir().join("vss").join("vss_conformance.json"));
    let cases = fixture.get("cases").and_then(JsonValue::as_array).expect("vss cases");
    assert_eq!(cases.len(), 5);

    let profile = FyreClientProfile::new("swiftui");
    let default_caps = FyreDialectCapabilities::empty("swiftui");

    for case in cases {
        let id = case.get("id").and_then(JsonValue::as_str).unwrap();
        match id {
            "pascal_case_link_and_title_styled" => {
                let vml = case.get("vml").and_then(JsonValue::as_str).unwrap();
                let vss = case.get("vss").and_then(JsonValue::as_str).unwrap();
                let parsed = LocalVmlParser::parse(vml).expect("parse vml");
                assert_eq!(parsed.head.title.as_deref(), Some("Envelope Title"));
                assert_eq!(parsed.head.stylesheet_links.len(), 1);
                assert_eq!(parsed.head.stylesheet_links[0].href, "/styles/app.vss");
                let compiled = LocalVssEngine::compile(
                    &[VssStylesheetSource::new(vss)
                        .with_url("/styles/app.vss")
                        .with_content_type("text/swiftui+vss")],
                    "swiftui",
                    None,
                );
                let res = LocalVssEngine::resolve(&parsed.root, &compiled, &profile, &default_caps);
                let title_node = find_node_by_attr_id(&parsed.root, "card-title").expect("Title");
                let link_node = find_node_by_attr_id(&parsed.root, "docs-link").expect("Link");
                assert_eq!(title_node.tag, "Title");
                assert_eq!(link_node.tag, "Link");
                assert_eq!(
                    res.resolved_by_node.get(&title_node.id).map(Vec::as_slice),
                    Some(&["font(.headline)".to_owned()][..])
                );
                assert_eq!(
                    res.resolved_by_node.get(&link_node.id).map(Vec::as_slice),
                    Some(&["foregroundStyle(#007AFF)".to_owned()][..])
                );
            }
            "boolean_attr_false_and_zero" | "attr_one_way_read_and_fallback" => {
                let vml = case.get("vml").and_then(JsonValue::as_str).unwrap();
                let vss = case.get("vss").and_then(JsonValue::as_str).unwrap();
                let parsed = LocalVmlParser::parse(vml).expect("parse vml");
                let compiled = LocalVssEngine::compile(
                    &[VssStylesheetSource::new(vss).with_content_type("text/swiftui+vss")],
                    "swiftui",
                    None,
                );
                let res = LocalVssEngine::resolve(&parsed.root, &compiled, &profile, &default_caps);
                let expected_map = case
                    .get("expected")
                    .unwrap()
                    .get("resolved_styles_by_id")
                    .unwrap()
                    .as_object()
                    .unwrap();
                for (attr_id, exp_arr) in expected_map {
                    let node = find_node_by_attr_id(&parsed.root, attr_id)
                        .unwrap_or_else(|| panic!("{id}: missing node #{attr_id}"));
                    let exp_vec: Vec<String> = exp_arr
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|s| s.as_str().unwrap().to_owned())
                        .collect();
                    assert_eq!(
                        res.resolved_by_node.get(&node.id).cloned().unwrap_or_default(),
                        exp_vec,
                        "{id}: style mismatch on #{attr_id}"
                    );
                }
            }
            "var_cycle_and_bomb_cap" => {
                for sub in case.get("subcases").unwrap().as_array().unwrap() {
                    let sub_name = sub.get("name").and_then(JsonValue::as_str).unwrap();
                    let vml = sub.get("vml").and_then(JsonValue::as_str).unwrap();
                    let vss = sub.get("vss").and_then(JsonValue::as_str).unwrap();
                    let parsed = LocalVmlParser::parse(vml).expect("parse vml");
                    let compiled = LocalVssEngine::compile(
                        &[VssStylesheetSource::new(vss).with_content_type("text/swiftui+vss")],
                        "swiftui",
                        None,
                    );
                    let res =
                        LocalVssEngine::resolve(&parsed.root, &compiled, &profile, &default_caps);
                    assert!(
                        !res.diagnostics.is_empty(),
                        "{sub_name}: expected var cycle/bomb diagnostic"
                    );
                    let expected_map = sub
                        .get("expected")
                        .unwrap()
                        .get("resolved_styles_by_id")
                        .unwrap()
                        .as_object()
                        .unwrap();
                    for (attr_id, exp_arr) in expected_map {
                        let node = find_node_by_attr_id(&parsed.root, attr_id).unwrap();
                        let exp_vec: Vec<String> = exp_arr
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|s| s.as_str().unwrap().to_owned())
                            .collect();
                        assert_eq!(
                            res.resolved_by_node.get(&node.id).cloned().unwrap_or_default(),
                            exp_vec,
                            "{sub_name}: fallback/surviving styles mismatch on #{attr_id}"
                        );
                    }
                }
            }
            "supports_modifier_probe" => {
                let vml = case.get("vml").and_then(JsonValue::as_str).unwrap();
                let vss = case.get("vss").and_then(JsonValue::as_str).unwrap();
                let parsed = LocalVmlParser::parse(vml).expect("parse vml");
                let compiled = LocalVssEngine::compile(
                    &[VssStylesheetSource::new(vss).with_content_type("text/swiftui+vss")],
                    "swiftui",
                    None,
                );
                let caps = FyreDialectCapabilities::new(
                    "swiftui",
                    ["VStack", "Text"],
                    ["padding", "cornerRadius", "opacity"],
                )
                .with_signature_probe(|sig| sig.trim() == "padding(12)");
                let res = LocalVssEngine::resolve(&parsed.root, &compiled, &profile, &caps);
                let node = find_node_by_attr_id(&parsed.root, "box").unwrap();
                assert_eq!(
                    res.resolved_by_node.get(&node.id).cloned().unwrap_or_default(),
                    vec!["padding(12)".to_owned(), "cornerRadius(8)".to_owned()]
                );
            }
            other => panic!("unhandled VSS TCK case: {other}"),
        }
    }

    // Also verify IcedStyleRegistry supports one-way `attr(name type(<type>), fallback)` and rejects `$` bindings.
    let reg = IcedStyleRegistry::new();
    let mut attrs = BTreeMap::new();
    attrs.insert("accent".to_owned(), "#38bdf8".to_owned());
    let mut diags = Vec::new();
    let style = reg.resolve_node_style(
        "Column",
        FyreNodeId(1),
        &attrs,
        &["border_color(attr(accent type(<color>), #007aff))".to_owned()],
        &mut diags,
    );
    assert!(diags.is_empty(), "one-way attr() emitted unexpected diags: {diags:?}");
    assert!(style.border_color.is_some());

    let mut bad_diags = Vec::new();
    let _ = reg.resolve_node_style(
        "Column",
        FyreNodeId(2),
        &attrs,
        &[".sheet($open, :sheetBody)".to_owned()],
        &mut bad_diags,
    );
    assert!(
        bad_diags.iter().any(|d| d.code == diag_codes::MOD_LIMIT_EXCEEDED),
        "legacy `$` binding MUST be rejected with FYRE-MOD-004, got: {bad_diags:?}"
    );
}

// ---------------------------------------------------------------------------
// 6. Hardened UTF-8 Safety & Bounded Font Family Interner
// ---------------------------------------------------------------------------

#[test]
fn hardened_utf8_safety_and_bounded_font_family_interner() {
    let reg = IcedStyleRegistry::new();
    let attrs = BTreeMap::new();

    // Multi-byte UTF-8 sequences inside quotes, escapes, hex colors, and tokens MUST NEVER panic!
    for sample in [
        ".background(#☃)",
        ".background(#🔥12345)",
        ".background(#éééééé)",
        ".font(\"\\é\")",
        ".font(\"\\🦀\")",
        ".font(\"café\\🚀日本語\")",
        ".padding(🚀)",
        ".searchable(\"日本語\\☃\")",
        "日本語.padding(8)",
    ] {
        let mut diags = Vec::new();
        let _ = reg.resolve_node_style("Column", FyreNodeId(1), &attrs, &[sample.to_owned()], &mut diags);
        let _ = parse_color(sample);
    }
    assert!(parse_color("#☃").is_none());
    assert!(parse_color("#🔥12345").is_none());

    // Oversized & control-char font family names MUST be rejected.
    assert!(intern_font_family("").is_none());
    assert!(intern_font_family(&"a".repeat(200)).is_none());
    assert!(intern_font_family("Evil\nFont").is_none());
    assert!(intern_font_family("Evil\0Font").is_none());

    // Flooding distinct font families MUST cap at MAX_INTERNED_FONT_FAMILIES (256) with zero unbounded leak!
    for i in 0..(MAX_INTERNED_FONT_FAMILIES + 150) {
        let _ = intern_font_family(&format!("UntrustedFontFamily-{i}"));
    }
    assert!(
        interned_font_family_count() <= MAX_INTERNED_FONT_FAMILIES,
        "font interner exceeded cap: {}",
        interned_font_family_count()
    );
}

// ---------------------------------------------------------------------------
// 7. Hardened <AsyncImage> phase.empty & Pre-Decode <= 4096x4096 Bomb Guard
// ---------------------------------------------------------------------------

fn make_fake_png_header(w: u32, h: u32) -> Vec<u8> {
    let mut b = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    b.extend_from_slice(&13u32.to_be_bytes());
    b.extend_from_slice(b"IHDR");
    b.extend_from_slice(&w.to_be_bytes());
    b.extend_from_slice(&h.to_be_bytes());
    b.extend_from_slice(&[8, 6, 0, 0, 0]);
    b
}

fn make_fake_jpeg_sof0(w: u16, h: u16) -> Vec<u8> {
    let mut b = vec![0xFF, 0xD8, 0xFF, 0xC0];
    b.extend_from_slice(&11u16.to_be_bytes());
    b.push(8);
    b.extend_from_slice(&h.to_be_bytes());
    b.extend_from_slice(&w.to_be_bytes());
    b.extend_from_slice(&[1, 1, 0x11, 0]);
    b
}

fn make_fake_gif(w: u16, h: u16) -> Vec<u8> {
    let mut b = b"GIF89a".to_vec();
    b.extend_from_slice(&w.to_le_bytes());
    b.extend_from_slice(&h.to_le_bytes());
    b
}

fn make_fake_bmp(w: i32, h: i32) -> Vec<u8> {
    let mut b = vec![0u8; 26];
    b[0] = b'B';
    b[1] = b'M';
    b[14..18].copy_from_slice(&40u32.to_le_bytes());
    b[18..22].copy_from_slice(&w.to_le_bytes());
    b[22..26].copy_from_slice(&h.to_le_bytes());
    b
}

fn make_fake_webp_vp8x(w: u32, h: u32) -> Vec<u8> {
    let mut b = vec![0u8; 30];
    b[0..4].copy_from_slice(b"RIFF");
    b[8..12].copy_from_slice(b"WEBP");
    b[12..16].copy_from_slice(b"VP8X");
    let wm1 = w - 1;
    let hm1 = h - 1;
    b[24] = (wm1 & 0xFF) as u8;
    b[25] = ((wm1 >> 8) & 0xFF) as u8;
    b[26] = ((wm1 >> 16) & 0xFF) as u8;
    b[27] = (hm1 & 0xFF) as u8;
    b[28] = ((hm1 >> 8) & 0xFF) as u8;
    b[29] = ((hm1 >> 16) & 0xFF) as u8;
    b
}

struct StubImageFetcher;

impl FyreImageResourceFetcher for StubImageFetcher {
    fn fetch_image_data(&self, _url: &str, _max_bytes: usize) -> Result<FetchedResource, String> {
        Ok(FetchedResource {
            data: make_fake_png_header(5000, 5000),
            mime_type: Some("image/png".to_owned()),
            status_code: Some(200),
            etag: None,
        })
    }
}

#[test]
fn hardened_async_image_phase_empty_and_predecode_4096_bomb_guard() {
    // 1. Pre-decode header dimension inspection across PNG, JPEG, GIF, BMP (pos & neg height), WebP!
    assert_eq!(inspect_image_dimensions(&make_fake_png_header(64, 32)), Ok((64, 32)));
    assert_eq!(inspect_image_dimensions(&make_fake_png_header(4096, 4096)), Ok((4096, 4096)));
    assert_eq!(inspect_image_dimensions(&make_fake_png_header(4097, 100)), Ok((4097, 100)));
    assert_eq!(inspect_image_dimensions(&make_fake_jpeg_sof0(1024, 768)), Ok((1024, 768)));
    assert_eq!(inspect_image_dimensions(&make_fake_jpeg_sof0(5000, 5000)), Ok((5000, 5000)));
    assert_eq!(inspect_image_dimensions(&make_fake_gif(320, 240)), Ok((320, 240)));
    assert_eq!(inspect_image_dimensions(&make_fake_bmp(128, -64)), Ok((128, 64)));
    assert_eq!(inspect_image_dimensions(&make_fake_bmp(100, -5000)), Ok((100, 5000)));
    assert_eq!(inspect_image_dimensions(&make_fake_webp_vp8x(800, 600)), Ok((800, 600)));

    // decode_fetched_bytes MUST reject ALL >4096x4096 or 0-px image bombs BEFORE pixel decoding!
    for (label, bomb) in [
        ("png 4097x100", make_fake_png_header(4097, 100)),
        ("png 100x4097", make_fake_png_header(100, 4097)),
        ("png 0x100", make_fake_png_header(0, 100)),
        ("jpeg 5000x5000", make_fake_jpeg_sof0(5000, 5000)),
        ("gif 5000x100", make_fake_gif(5000, 100)),
        ("bmp 5000x100", make_fake_bmp(5000, 100)),
        ("bmp 100x-5000", make_fake_bmp(100, -5000)),
        ("webp 4097x10", make_fake_webp_vp8x(4097, 10)),
    ] {
        let phase = FyreImageLoader::decode_fetched_bytes(bomb);
        assert!(
            matches!(phase, AsyncImagePhase::Failure(_)),
            "{label}: expected pre-decode Failure, got {phase:?}"
        );
    }

    // 2. <AsyncImage> MUST start cleanly in `phase.empty` while proactively queueing fetch!
    let mut engine = FyreEngine::with_local_mock(FyreClientProfile::cosmic_wayland());
    engine.images().set_fetcher(Some(Arc::new(StubImageFetcher)));
    engine.host_mut().register_static_route(
        "/img-test",
        r#"<!doctype iced+vml><vml><body><Column>
            <AsyncImage id="hero" src="https://cdn.fyre.dev/hero.png" alt="Hero">
                <Text template="phase.empty">Loading Hero...</Text>
                <Text template="phase.failure">Failed Hero</Text>
            </AsyncImage>
        </Column></body></vml>"#,
    );
    engine.start().unwrap();
    let tab = engine.open_tab(Some("/img-test"));

    // Before fetch completes, image MUST be in Empty phase AND queued for background fetch!
    assert!(matches!(
        engine.images().resolve_non_blocking("https://cdn.fyre.dev/hero.png"),
        AsyncImagePhase::Empty
    ));
    let pending = engine.images().take_pending_fetches();
    assert_eq!(pending, vec!["https://cdn.fyre.dev/hero.png".to_owned()]);
    {
        let _el = engine.view_tab(tab);
    }

    // Completing fetch with ImageLoaded transitions cleanly to Success.
    let _ = engine.handle_message(FyreMessage::ImageLoaded(
        "https://cdn.fyre.dev/hero.png".to_owned(),
        AsyncImagePhase::Success(iced::widget::image::Handle::from_rgba(2, 2, vec![255; 16])),
    ));
    assert!(matches!(
        engine.images().resolve_non_blocking("https://cdn.fyre.dev/hero.png"),
        AsyncImagePhase::Success(_)
    ));
}

// ---------------------------------------------------------------------------
// 8. Hardened WAI-ARIA: All 14 Standard Attributes & Accessibility Tree
// ---------------------------------------------------------------------------

#[test]
fn hardened_wai_aria_all_14_attributes_and_accessibility_tree() {
    let mut engine = FyreEngine::with_local_mock(FyreClientProfile::cosmic_wayland());
    engine.host_mut().register_static_route(
        "/a11y",
        r#"<!doctype iced+vml><vml><body><Column>
            <Text id="desc-src">Adjusts master speaker output</Text>
            <Slider id="vol"
                role="slider"
                aria-label="Master Volume"
                aria-describedby="desc-src"
                aria-valuenow="70"
                aria-valuemin="0"
                aria-valuemax="100"
                aria-valuetext="70 percent"
                aria-disabled="false"
                value="70" min="0" max="100" />
            <Heading id="hdr" role="heading" aria-level="3" aria-description="Section header">Audio</Heading>
            <Checkbox id="chk" role="checkbox" aria-checked="mixed" aria-selected="true" aria-expanded="false" label="Mute" />
            <Badge id="live-status" role="status" aria-live="polite">Saved</Badge>
            <Button id="aria-dis-btn" aria-disabled="true">Locked Action</Button>
            <Column id="hidden-region" aria-hidden="true">
                <Text id="hidden-leaf">Decorative Only</Text>
            </Column>
        </Column></body></vml>"#,
    );
    engine.start().unwrap();
    let tab = engine.open_tab(Some("/a11y"));
    let _ = engine.audit_tab_render_diagnostics(tab);

    let a11y = engine.accessibility_tree(tab).expect("accessibility tree captured");
    let store = &engine.tab(tab).unwrap().store;
    let vol_id = store.find_by_attr_id("vol").unwrap();
    let hdr_id = store.find_by_attr_id("hdr").unwrap();
    let chk_id = store.find_by_attr_id("chk").unwrap();
    let status_id = store.find_by_attr_id("live-status").unwrap();
    let dis_btn_id = store.find_by_attr_id("aria-dis-btn").unwrap();
    let hidden_id = store.find_by_attr_id("hidden-region").unwrap();
    let hidden_leaf_id = store.find_by_attr_id("hidden-leaf").unwrap();

    let vol = a11y.get(vol_id).expect("vol in a11y tree");
    assert_eq!(vol.role.as_deref(), Some("slider"));
    assert_eq!(vol.label.as_deref(), Some("Master Volume"));
    assert_eq!(vol.description.as_deref(), Some("Adjusts master speaker output"));
    assert_eq!(vol.value_now, Some(70.0));
    assert_eq!(vol.value_min, Some(0.0));
    assert_eq!(vol.value_max, Some(100.0));
    assert_eq!(vol.value_text.as_deref(), Some("70 percent"));
    assert!(!vol.disabled);

    let hdr = a11y.get(hdr_id).expect("hdr in a11y tree");
    assert_eq!(hdr.role.as_deref(), Some("heading"));
    assert_eq!(hdr.level, Some(3));
    assert_eq!(hdr.description.as_deref(), Some("Section header"));

    let chk = a11y.get(chk_id).expect("chk in a11y tree");
    assert_eq!(chk.checked.as_deref(), Some("mixed"));
    assert_eq!(chk.selected, Some(true));
    assert_eq!(chk.expanded, Some(false));

    let live = a11y.get(status_id).expect("live status in a11y tree");
    assert_eq!(live.live.as_deref(), Some("polite"));
    assert!(a11y.live_announcements.iter().any(|(nid, mode, _)| *nid == status_id && mode == "polite"));

    // aria-hidden="true" MUST exclude both parent & descendants from a11y tree!
    assert!(a11y.is_excluded_hidden(hidden_id));
    assert!(a11y.is_excluded_hidden(hidden_leaf_id));
    assert!(a11y.get(hidden_id).is_none());
    assert!(a11y.get(hidden_leaf_id).is_none());

    // aria-disabled="true" MUST suppress interaction!
    let dis_node = a11y.get(dis_btn_id).expect("disabled btn in a11y tree");
    assert!(dis_node.disabled);
    let _ = engine.handle_message(FyreMessage::Activate(dis_btn_id));
    assert!(engine.diagnostics().entries().iter().any(|d| d.code == diag_codes::EVT_SUPPRESSED));

    // JSON serialization succeeds cleanly.
    let json_str = a11y.to_json();
    let parsed = JsonValue::parse(&json_str).expect("valid a11y JSON");
    assert!(parsed.get("nodeCount").and_then(JsonValue::as_u64).unwrap_or(0) >= 5);
}

// ---------------------------------------------------------------------------
// 9. Hardened 2,000-Depth Iterative Rendering & 10,000-Row Virtualization
// ---------------------------------------------------------------------------

#[test]
fn hardened_2000_depth_iterative_render_no_truncation_and_10000_row_virtualization() {
    // Part A: Render `deep_tree_2000.bin` on a constrained 1 MiB stack with ZERO truncation!
    let deep_bin = fs::read(tck_fixtures_dir().join("wire").join("deep_tree_2000.bin"))
        .expect("read deep_tree_2000.bin");
    let handle = thread::Builder::new()
        .name("fyre-deep-2000".to_owned())
        .stack_size(1024 * 1024)
        .spawn(move || {
            let commit = decode_render_commit(&deep_bin).expect("decode 2000-depth commit");
            let mut store = FyreNodeStore::new();
            assert!(store.apply_commit(&commit, None).applied);
            assert_eq!(store.len(), 2001);

            let reg = FyreElementRegistry::with_builtins();
            let mut state = FyreRenderState::new();
            state.sync_from_store(&store);
            let images = FyreImageLoader::default();
            let geom = Arc::new(GeometrySnapshot::new());

            let out = render_tree_detailed(&store, &reg, &state, &images, geom, RenderOptions::default());
            assert!(
                !out.diagnostics.iter().any(|d| d.code == diag_codes::VIEW_CONSTRAINT),
                "depth-2000 tree MUST NOT emit premature FYRE-VIEW-002 truncation: {:?}",
                out.diagnostics
            );
            assert_eq!(
                out.accessibility.len(),
                2000,
                "all 2,000 nested VStack elements must be visited iteratively without truncation"
            );
            assert!(
                out.accessibility.get(FyreNodeId(2000)).is_some(),
                "depth-2000 container node 2000 must be reached by iterative traversal"
            );
            assert_eq!(store.text_content(FyreNodeId(2000)), "deep-leaf-2000");
            drop(out);
            store.clear();
        })
        .expect("spawn deep render thread");
    handle.join().expect("2000-depth iterative render thread succeeded without stack overflow");

    // Part B: 10,000-row <List>, <LazyVStack>, and <Table> viewport row windowing!
    let reg = FyreElementRegistry::with_builtins();
    let images = FyreImageLoader::default();

    for (tag, row_tag) in [("List", "Text"), ("LazyVStack", "Text"), ("Table", "TableRow")] {
        let mut children = Vec::with_capacity(10_002);
        let mut next_id = 10u64;
        if tag == "Table" {
            children.push(
                FyreSubtreeNode::element(FyreNodeId(2), "TableColumn").with_attr("title", "Row"),
            );
            children.push(
                FyreSubtreeNode::element(FyreNodeId(3), "TableColumn").with_attr("title", "Value"),
            );
        }
        for i in 0..10_000usize {
            let rid = FyreNodeId(next_id);
            next_id += 1;
            if row_tag == "TableRow" {
                let c1 = FyreNodeId(next_id);
                let t1 = FyreNodeId(next_id + 1);
                let c2 = FyreNodeId(next_id + 2);
                let t2 = FyreNodeId(next_id + 3);
                next_id += 4;
                children.push(FyreSubtreeNode::element(rid, "TableRow").with_children(vec![
                    FyreSubtreeNode::element(c1, "TableCell")
                        .with_children(vec![FyreSubtreeNode::text(t1, format!("#{i}"))]),
                    FyreSubtreeNode::element(c2, "TableCell")
                        .with_children(vec![FyreSubtreeNode::text(t2, format!("Item {i}"))]),
                ]));
            } else {
                let tid = FyreNodeId(next_id);
                next_id += 1;
                children.push(
                    FyreSubtreeNode::element(rid, "Text")
                        .with_children(vec![FyreSubtreeNode::text(tid, format!("Row {i}"))]),
                );
            }
        }
        let container_id = FyreNodeId(1);
        let root = FyreSubtreeNode::element(container_id, tag)
            .with_attr("height", "600")
            .with_children(children);

        let mut store = FyreNodeStore::new();
        assert!(
            store
                .apply_commit(
                    &RenderCommit {
                        tab_id: FyreTabId(1),
                        sequence: 1,
                        timestamp_ns: 0,
                        style_table: Vec::new(),
                        ops: vec![RenderOp::ReplaceRoot { root }],
                        diagnostics: Vec::new(),
                    },
                    None,
                )
                .applied
        );

        let mut state = FyreRenderState::new();
        state.sync_from_store(&store);
        let geom = Arc::new(GeometrySnapshot::new());

        // Initial viewport at y=0
        let out_top = render_tree_detailed(
            &store,
            &reg,
            &state,
            &images,
            Arc::clone(&geom),
            RenderOptions::default(),
        );
        let win_top = out_top
            .virtual_windows
            .get(&container_id)
            .unwrap_or_else(|| panic!("{tag}: missing VirtualWindow stats"));
        assert_eq!(win_top.total_items, 10_000, "{tag}: total_items");
        assert_eq!(win_top.start_index, 0, "{tag}: initial start_index");
        assert!(
            win_top.rendered_items < 64,
            "{tag}: expected <64 rendered widgets for 10,000 rows, got {}",
            win_top.rendered_items
        );
        assert!(win_top.bottom_spacer_px > 0, "{tag}: expected bottom spacer");
        drop(out_top);

        // Scroll far down (y = 180_000px) -> window shifts smoothly and still renders < 64 items!
        state.scroll_metrics.insert(
            container_id,
            FyreScrollMetrics {
                offset_x: 0.0,
                offset_y: 180_000.0,
                content_width: 800.0,
                content_height: 440_000.0,
                viewport_width: 800.0,
                viewport_height: 600.0,
            },
        );
        let out_mid = render_tree_detailed(
            &store,
            &reg,
            &state,
            &images,
            Arc::clone(&geom),
            RenderOptions::default(),
        );
        let win_mid = out_mid.virtual_windows.get(&container_id).unwrap();
        assert_eq!(win_mid.total_items, 10_000);
        assert!(win_mid.start_index > 3_500, "{tag}: start_index did not advance: {win_mid:?}");
        assert!(win_mid.rendered_items < 64, "{tag}: mid rendered_items={}", win_mid.rendered_items);
        assert!(win_mid.top_spacer_px > 0 && win_mid.bottom_spacer_px > 0);
    }
}

// ---------------------------------------------------------------------------
// 10. Binary CRANE_EVENT_FONT_FACE (node_id load/error) & Physical TRBL CSSEnv
// ---------------------------------------------------------------------------

#[test]
fn hardened_binary_font_face_node_id_and_physical_css_env() {
    let ff_bin = fs::read(tck_fixtures_dir().join("wire").join("font_face_binary.bin")).unwrap();
    let ff = decode_font_face(&ff_bin).expect("decode font_face_binary.bin");
    assert_eq!(ff.node_id, FyreNodeId(77));

    let fonts = FyreFontRegistry::new();
    let ok_outcome = fonts.register_font_face(&ff, None);
    assert!(ok_outcome.loaded_bytes.is_some());
    assert!(ok_outcome.diagnostics.is_empty());
    assert!(matches!(
        ok_outcome.lifecycle_event,
        Some(FyreInputEvent::CustomEvent { node_id, ref name, .. })
            if node_id == FyreNodeId(77) && name == "load"
    ));

    // Invalid bytes with non-zero node_id MUST dispatch `"error"` on that exact node_id.
    let bad_ff = FyreFontFacePayload {
        node_id: FyreNodeId(88),
        family: "BrokenFont".to_owned(),
        weight: 400,
        style: FyreFontStyle::Normal,
        display: FyreFontDisplay::Swap,
        src_url: None,
        font_bytes: Some(b"not-a-valid-sfnt".to_vec()),
    };
    let err_outcome = fonts.register_font_face(&bad_ff, None);
    assert!(err_outcome.loaded_bytes.is_none());
    assert!(matches!(
        err_outcome.lifecycle_event,
        Some(FyreInputEvent::CustomEvent { node_id, ref name, .. })
            if node_id == FyreNodeId(88) && name == "error"
    ));

    // node_id == 0 emits NO CustomEvent.
    let zero_ff = FyreFontFacePayload { node_id: FyreNodeId(0), ..ff };
    assert!(fonts.register_font_face(&zero_ff, None).lifecycle_event.is_none());

    // Physical TRBL FyreCssEnv pushed through engine.set_css_env & geometry update.
    let env_bin = fs::read(tck_fixtures_dir().join("wire").join("css_env_physical.bin")).unwrap();
    let env = decode_css_env(&env_bin).expect("decode css_env_physical.bin");
    let mut engine = FyreEngine::with_local_mock(FyreClientProfile::cosmic_wayland());
    engine.start().unwrap();
    let tab = engine.open_tab(None);
    engine.set_css_env(tab, env);
    engine.set_viewport(
        tab,
        FyreViewportMetrics {
            width: 1024.0,
            height: 768.0,
            scale_factor: 2.0,
            refresh_rate_hz: 60.0,
        },
    );
    assert_eq!(engine.tab(tab).unwrap().css_env, env);
    assert_eq!(engine.tab(tab).unwrap().css_env.safe_area_top, 59.0);
    assert_eq!(engine.tab(tab).unwrap().css_env.safe_area_right, 0.0);
    assert_eq!(engine.tab(tab).unwrap().css_env.safe_area_bottom, 34.0);
    assert_eq!(engine.tab(tab).unwrap().css_env.safe_area_left, 12.5);
    assert_eq!(engine.tab(tab).unwrap().css_env.keyboard_height, 336.25);
}

// ---------------------------------------------------------------------------
// 11. Debug-Only Hardened DevTools: Loopback, Bearer 401, Origin/Host 403,
//     Dynamic Tab/Root IDs (NO hardcoded 1!), and Non-Hanging stop()!
// ---------------------------------------------------------------------------

#[cfg(debug_assertions)]
#[test]
fn hardened_devtools_security_dynamic_ids_and_non_hanging_stop() {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use fyre_bridge::{FyreDevToolsOptions, ProgrammaticMockHost};

    let mut engine = FyreEngine::new(ProgrammaticMockHost::new(FyreClientProfile::cosmic_wayland()));
    let observed_tab = Arc::new(AtomicUsize::new(0));
    let observed_node = Arc::new(AtomicUsize::new(0));
    let ot = Arc::clone(&observed_tab);
    let on = Arc::clone(&observed_node);
    engine
        .register_function(
            "inspect.ctx",
            Arc::new(move |tid, nid, _arg| {
                ot.store(tid.0 as usize, Ordering::SeqCst);
                on.store(nid.0 as usize, Ordering::SeqCst);
                Ok(format!("{{\"tabId\":{},\"nodeId\":{}}}", tid.0, nid.0))
            }),
        )
        .unwrap();
    engine.start().unwrap();

    // Create TWO tabs so active tab != 1 AND root node != 1!
    let _tab1 = engine.open_tab(None);
    let tab2 = engine.open_tab(None);
    assert_ne!(tab2.0, 1, "second tab must have non-1 ID");
    engine.host_mut().emit_raw_commit(&RenderCommit {
        tab_id: tab2,
        sequence: 1,
        timestamp_ns: 0,
        style_table: Vec::new(),
        ops: vec![RenderOp::ReplaceRoot {
            root: FyreSubtreeNode::element(FyreNodeId(777), "Column")
                .with_children(vec![FyreSubtreeNode::element(FyreNodeId(778), "Text")
                    .with_attr("role", "status")
                    .with_children(vec![FyreSubtreeNode::text(FyreNodeId(779), "Tab 2 Active")])]),
        }],
        diagnostics: Vec::new(),
    });
    engine.poll_host_events();
    let _ = engine.audit_tab_render_diagnostics(tab2);

    // 1. Non-loopback bind MUST be rejected!
    for bad_host in ["0.0.0.0", "::", "192.168.1.50", "example.com"] {
        let res = engine.start_devtools(&FyreDevToolsOptions {
            enabled: true,
            enable_mcp: true,
            host: bad_host.to_owned(),
            mcp_port: 0,
            ..Default::default()
        });
        assert!(res.is_err(), "DevTools MUST reject non-loopback host '{bad_host}'");
    }

    // 2. Bind loopback 127.0.0.1:0
    engine
        .start_devtools(&FyreDevToolsOptions {
            enabled: true,
            enable_mcp: true,
            host: "127.0.0.1".to_owned(),
            mcp_port: 0,
            ..Default::default()
        })
        .expect("loopback start_devtools succeeds");
    let port = engine.devtools_mcp_port().expect("ephemeral port");
    let token = engine.devtools_bearer_token().expect("256-bit Bearer token").to_owned();
    assert_eq!(token.len(), 64, "256-bit hex Bearer token must be 64 hex chars");

    let raw_http = |req: &str| -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let mut resp = String::new();
        let _ = s.read_to_string(&mut resp);
        resp
    };

    let body = r#"{"jsonrpc":"2.0","id":1,"method":"fyre.getTree","params":{}}"#;

    // Missing Bearer -> 401
    let r401_missing = raw_http(&format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ));
    assert!(r401_missing.starts_with("HTTP/1.1 401"), "got: {r401_missing}");
    assert!(!r401_missing.contains("Access-Control-Allow-Origin"));

    // Wrong Bearer -> 401
    let r401_wrong = raw_http(&format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer deadbeef\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ));
    assert!(r401_wrong.starts_with("HTTP/1.1 401"), "got: {r401_wrong}");

    // Cross-origin Origin -> 403
    let r403_origin = raw_http(&format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ));
    assert!(r403_origin.starts_with("HTTP/1.1 403"), "got: {r403_origin}");

    // DNS rebinding Host -> 403
    let r403_host = raw_http(&format!(
        "POST /mcp HTTP/1.1\r\nHost: attacker.evil.example:{port}\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ));
    assert!(r403_host.starts_with("HTTP/1.1 403"), "got: {r403_host}");

    // OPTIONS preflight -> 403 with zero CORS wildcard
    let r403_opt = raw_http(&format!(
        "OPTIONS /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nConnection: close\r\n\r\n"
    ));
    assert!(r403_opt.starts_with("HTTP/1.1 403"), "got: {r403_opt}");
    assert!(!r403_opt.contains("Access-Control-Allow-Origin"));

    // Dynamic active tab & root node IDs (NOT hardcoded TabId(1) / NodeId(1)!)
    let invoke_body = r#"{"jsonrpc":"2.0","id":2,"method":"fyre.invokeFunction","params":{"name":"inspect.ctx","arg":{}}}"#;
    let r200_fn = raw_http(&format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{invoke_body}",
        invoke_body.len()
    ));
    assert!(r200_fn.starts_with("HTTP/1.1 200"), "got: {r200_fn}");
    assert_eq!(observed_tab.load(Ordering::SeqCst), tab2.0 as usize);
    assert_eq!(observed_node.load(Ordering::SeqCst), 777);

    // Accessibility tree via MCP
    let a11y_body = r#"{"jsonrpc":"2.0","id":3,"method":"fyre.getAccessibilityTree","params":{}}"#;
    let r200_a11y = raw_http(&format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{a11y_body}",
        a11y_body.len()
    ));
    assert!(r200_a11y.starts_with("HTTP/1.1 200") && r200_a11y.contains("Tab 2 Active"));

    // Slow-loris open TCP connection MUST NOT cause `stop_devtools()` to hang!
    let mut slow_client = TcpStream::connect(("127.0.0.1", port)).expect("slow-loris connect");
    slow_client.write_all(b"POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\n").unwrap();
    let t0 = Instant::now();
    engine.stop_devtools();
    assert!(
        t0.elapsed() < Duration::from_secs(3),
        "stop_devtools() hung for {:?} with slow-loris client!",
        t0.elapsed()
    );
    drop(slow_client);
}
