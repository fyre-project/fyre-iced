//! End-to-end 16-route [`ShowcaseController`] driving `FyreEngine<LocalVmlMockHost>`.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Instant;

use fyre_bridge::{
    FyreClientProfile, FyreColorScheme, FyreDialogKind, FyreDialogResponse, FyreHost,
    FyreInputEvent, FyreLifecyclePresentation, FyreLifecycleTemplateKind, FyreNodeId,
    FyrePresentationHint, FyreRouteResponse, FyreSubtreeNode, FyreTabId, LocalVmlMockHost,
    RenderOp, VSS_GENERIC_MEDIA_TYPE, crane_mock_version,
};
use fyre_iced::{
    AsyncImagePhase, FetchedResource, FyreEngine, FyreFontResourceFetcher, FyreLifecycleContext,
    FyreMessage, FyreNodeExt, IcedProfilePresets, VSS_MEDIA_TYPE,
};
use iced::Task;

use crate::fixtures::{ICED_VSS, TOKENS_VSS, route_vml, vml_benchmark};
use crate::routes::SHOWCASE_ROUTES;

/// Built-in non-blocking showcase font fetcher serving a valid generated SFNT for `/typography`.
struct ShowcaseFontFetcher;

impl FyreFontResourceFetcher for ShowcaseFontFetcher {
    fn fetch_font_data(&self, url: &str, max_bytes: usize) -> Result<FetchedResource, String> {
        if url.contains("fyre-display.ttf") {
            let data = build_valid_demo_sfnt("FyreDisplay");
            if data.len() > max_bytes {
                return Err("Generated demo font exceeded max_bytes".to_owned());
            }
            Ok(FetchedResource {
                data,
                mime_type: Some("font/ttf".to_owned()),
                status_code: Some(200),
                etag: Some("\"fyre-demo-sfnt-v1\"".to_owned()),
            })
        } else {
            Err(format!("Unknown showcase font URL '{url}'"))
        }
    }
}

/// Controller owning the live [`FyreEngine`] for the 16-route Fyre Iced showcase.
pub struct ShowcaseController {
    pub engine: FyreEngine<LocalVmlMockHost>,
    pub tab_id: FyreTabId,
    pub active_route: String,
    pub active_vml: String,
    counter: Arc<AtomicI64>,
    dynamic_item_counter: usize,
    last_bench_nodes: usize,
    last_bench_ms: f64,
}

impl ShowcaseController {
    /// Boots the complete 16-route showcase engine backed by `crane-mock`.
    #[must_use]
    pub fn boot(initial_route: &str) -> Self {
        let profile = FyreClientProfile::cosmic_wayland();
        let mut engine = FyreEngine::with_local_mock(profile.clone());

        // Pre-boot custom throwing view for `/resiliency` (`SPEC.md` §3.5 & §7.1).
        engine
            .register_throwing_view(
                "ThrowingCrashCard",
                None,
                Arc::new(|_ctx| Err("Intentional fault from ThrowingCrashCard for resiliency lab".to_owned())),
            )
            .expect("register ThrowingCrashCard before boot");

        // Pre-boot sample native RPC function.
        engine
            .register_function(
                "fyre.echo",
                Arc::new(|_tab, _node, arg| Ok(format!("{{\"echo\":{arg}}}"))),
            )
            .expect("register fyre.echo before boot");

        // Install non-blocking showcase font fetcher for `/typography` `<FontFace>`.
        engine.fonts().set_fetcher(Some(Arc::new(ShowcaseFontFetcher)));

        // Pre-populate sample AsyncImage slots for `/media` (success, empty, failure).
        engine.images().insert_rgba(
            "https://fyre.dev/assets/sample-gradient.rgba",
            64,
            32,
            build_fyre_gradient_rgba(64, 32),
        );
        engine
            .images()
            .set_phase("https://fyre.dev/assets/pending-loading.png", AsyncImagePhase::Empty);
        engine.images().set_phase(
            "https://fyre.dev/assets/broken-404.png",
            AsyncImagePhase::Failure("HTTP 404 Not Found".to_owned()),
        );

        let counter = Arc::new(AtomicI64::new(0));
        let crane_ver = crane_mock_version().to_owned();

        // Register stylesheets (`text/vss` + `text/iced+vss`).
        {
            let host = engine.host_mut();
            host.register_stylesheet("/styles/tokens.vss", VSS_GENERIC_MEDIA_TYPE, TOKENS_VSS);
            host.register_stylesheet("/styles/iced.vss", VSS_MEDIA_TYPE, ICED_VSS);

            // Register dynamic RFC 9110 Accept-negotiated route (`/desktop-native` + alias `/device-native`).
            for path in ["/desktop-native", "/device-native"] {
                let ver = crane_ver.clone();
                let cnt = Arc::clone(&counter);
                host.register_route(path, move |prof, _accept| {
                    FyreRouteResponse::vml(route_vml(
                        "/desktop-native",
                        prof,
                        cnt.load(Ordering::Relaxed),
                        &ver,
                    ))
                });
            }

            // Register all remaining canonical showcase routes + sub-routes dynamically so
            // profile changes (e.g. reduced-motion) reflect live on navigation.
            for r in SHOWCASE_ROUTES {
                if r.path == "/desktop-native" {
                    continue;
                }
                let p = r.path;
                let ver = crane_ver.clone();
                let cnt = Arc::clone(&counter);
                host.register_route(p, move |prof, _accept| {
                    FyreRouteResponse::vml(route_vml(p, prof, cnt.load(Ordering::Relaxed), &ver))
                });
            }

            // Navigation sub-routes & offline-cached PWA route.
            for sub in [
                "/navigation/detail-1",
                "/navigation/detail-2",
                "/navigation/sheet",
                "/navigation/cover",
            ] {
                let s = sub.to_owned();
                let ver = crane_ver.clone();
                let cnt = Arc::clone(&counter);
                host.register_route(s.clone(), move |prof, _accept| {
                    FyreRouteResponse::vml(route_vml(&s, prof, cnt.load(Ordering::Relaxed), &ver))
                });
            }

            let cached_vml = route_vml("/lifecycle/cached", &profile, 0, &crane_ver);
            host.register_static_route("/lifecycle/cached", cached_vml.clone());
            host.mark_cached_route("/lifecycle/cached", cached_vml);
            host.register_static_route(
                "/lifecycle/uncached",
                route_vml("/lifecycle", &profile, 0, &crane_ver),
            );
        }

        // Freeze registry & publish boot-time DialectManifest once.
        engine.start().expect("FyreEngine::start failed");

        let route = if initial_route.is_empty() { "/counter" } else { initial_route };
        let tab_id = engine.open_tab(Some(route));
        let active_vml = route_vml(route, engine.host().client_profile(), 0, crane_mock_version());

        Self {
            engine,
            tab_id,
            active_route: route.to_owned(),
            active_vml,
            counter,
            dynamic_item_counter: 2,
            last_bench_nodes: 0,
            last_bench_ms: 0.0,
        }
    }

    /// Navigates the showcase tab to `path` and updates the Source Inspector VML buffer.
    pub fn navigate(&mut self, path: &str) {
        let norm = if path == "/device-native" { "/desktop-native" } else { path };
        self.engine.clear_lifecycle_preview(self.tab_id);
        self.engine.navigate(self.tab_id, norm);
        self.active_route = norm.to_owned();
        if self.active_route == "/lifecycle" {
            self.sync_lifecycle_offline_badge();
        }
        self.refresh_active_vml();
    }

    pub fn refresh_active_vml(&mut self) {
        self.active_vml = if self.active_route == "/benchmark" {
            vml_benchmark(self.last_bench_nodes, self.last_bench_ms)
        } else {
            route_vml(
                &self.active_route,
                self.engine.host().client_profile(),
                self.counter.load(Ordering::Relaxed),
                crane_mock_version(),
            )
        };
    }

    /// Toggles dark/light color scheme live via `set_client_profile` (re-evaluating VSS `@media`)
    /// and refreshes `/desktop-native` so the Accept header & Color Scheme card update live.
    pub fn toggle_color_scheme(&mut self) {
        let mut prof = self.engine.host().client_profile().clone();
        prof.color_scheme = match prof.color_scheme {
            FyreColorScheme::Dark => FyreColorScheme::Light,
            FyreColorScheme::Light => FyreColorScheme::Dark,
        };
        self.engine.set_client_profile(prof);
        if self.active_route == "/desktop-native" {
            self.navigate("/desktop-native");
        } else {
            self.refresh_active_vml();
        }
    }

    /// Handles an Iced [`FyreMessage`], intercepting showcase control IDs to drive real
    /// `crane-mock` `RenderOp` diffs, profile presets, modals, dialogs, and incremental benchmarks.
    pub fn handle_fyre_message(&mut self, msg: FyreMessage) -> Task<FyreMessage> {
        // Intercept showcase button IDs by looking up `id` attribute in the live FyreNodeStore.
        if let FyreMessage::Activate(node_id) = &msg
            && let Some(attr_id) = self.node_attr_id(*node_id)
            && self.handle_showcase_button(&attr_id)
        {
            return self.engine.drain_iced_tasks();
        }

        // Capture lightweight showcase feedback intent before moving `msg` into `engine.handle_message`.
        let prev_route = self.active_route.clone();
        let feedback_update = self.compute_interaction_feedback(&msg);

        if let FyreMessage::Navigate(ref path) = msg {
            self.active_route = path.clone();
        }
        let task = self.engine.handle_message(msg);

        if let Some((target_id, status_text)) = feedback_update {
            self.emit_text_update(&target_id, status_text);
        }

        // Only refresh the Source Inspector VML string when the route actually changed
        // (NEVER on keystrokes, cursor moves, hovers, scrolls, or 30 FPS animation ticks!).
        if let Some(cur) = self.engine.host().current_url(self.tab_id).map(str::to_owned)
            && cur != prev_route
        {
            self.active_route = cur;
            if self.active_route == "/lifecycle" {
                self.sync_lifecycle_offline_badge();
            }
            self.refresh_active_vml();
        }
        task
    }

    fn node_attr_id(&self, node_id: FyreNodeId) -> Option<String> {
        self.engine
            .tab(self.tab_id)
            .and_then(|s| s.store.node(node_id))
            .and_then(|n| n.attr("id"))
            .map(str::to_owned)
    }

    fn compute_interaction_feedback(&self, msg: &FyreMessage) -> Option<(String, String)> {
        match msg {
            FyreMessage::TextInputChanged(nid, val) => {
                let id = self.node_attr_id(*nid)?;
                if id.starts_with("form-") {
                    let preview = if id == "form-secret" {
                        format!("{} chars (masked)", val.chars().count())
                    } else {
                        val.clone()
                    };
                    Some(("form-echo".to_owned(), format!("Updated {id} -> \"{preview}\"")))
                } else {
                    None
                }
            }
            FyreMessage::TextEditorAction(nid, action) if action.is_edit() => {
                let id = self.node_attr_id(*nid)?;
                if id.starts_with("form-") {
                    Some(("form-echo".to_owned(), format!("Edited {id} (cursor & buffer synced)")))
                } else {
                    None
                }
            }
            FyreMessage::ToggleChanged(nid, checked) => {
                let id = self.node_attr_id(*nid)?;
                if id.starts_with("form-") {
                    Some(("form-echo".to_owned(), format!("Updated {id} -> {checked}")))
                } else {
                    None
                }
            }
            FyreMessage::RadioSelected(nid, val) => {
                if self
                    .engine
                    .tab(self.tab_id)
                    .and_then(|s| s.store.node(*nid))
                    .is_some_and(FyreNodeExt::is_disabled)
                {
                    return None;
                }
                let id = self.node_attr_id(*nid)?;
                if id.starts_with("form-") {
                    Some((
                        "form-echo".to_owned(),
                        format!("Selected radio group \"renderer\" -> \"{val}\" ({id})"),
                    ))
                } else {
                    None
                }
            }
            FyreMessage::NumericChanged(nid, val) => {
                let id = self.node_attr_id(*nid)?;
                if id.starts_with("form-") {
                    Some(("form-echo".to_owned(), format!("Updated {id} -> {val:.0}")))
                } else {
                    None
                }
            }
            FyreMessage::SelectionChanged(nid, val) => {
                let id = self.node_attr_id(*nid)?;
                if id.starts_with("form-") {
                    Some(("form-echo".to_owned(), format!("Selected {id} -> \"{val}\"")))
                } else if id == "collections-list" {
                    Some((
                        "list-selection-status".to_owned(),
                        format!("Selected compositor: {val}"),
                    ))
                } else {
                    None
                }
            }
            FyreMessage::RespondDialog(req_id, resp) => {
                let summary = match resp {
                    FyreDialogResponse::Accepted(Some(txt)) => {
                        format!("Dialog #{req_id} submitted: \"{txt}\"")
                    }
                    FyreDialogResponse::Accepted(None) => {
                        format!("Dialog #{req_id} accepted (OK / Confirmed)")
                    }
                    FyreDialogResponse::Dismissed => format!("Dialog #{req_id} dismissed / canceled"),
                };
                Some(("dlg-result".to_owned(), summary))
            }
            FyreMessage::LinkClicked(nid, href) => {
                if !href.starts_with('/') {
                    let id = self.node_attr_id(*nid).unwrap_or_else(|| "link".to_owned());
                    if id == "docs-link" || self.active_route == "/buttons" {
                        return Some((
                            "btn-status".to_owned(),
                            format!("Activated <Link> -> {href}"),
                        ));
                    }
                }
                None
            }
            FyreMessage::HoverChanged(nid, hovering) => {
                if self.node_attr_id(*nid).as_deref() == Some("hover-area") {
                    let msg = if *hovering {
                        "MouseArea hovered (HoverChanged: true)"
                    } else {
                        "MouseArea exited (HoverChanged: false)"
                    };
                    Some(("hover-status".to_owned(), msg.to_owned()))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn sync_lifecycle_offline_badge(&mut self) {
        let offline = self.engine.host().is_simulated_offline();
        let label = if offline { "Network: Simulated Offline" } else { "Network: Online" };
        self.emit_text_update("lc-offline-badge", label.to_owned());
    }

    fn handle_showcase_button(&mut self, attr_id: &str) -> bool {
        match attr_id {
            "counter-inc" => {
                let next = self.counter.fetch_add(1, Ordering::Relaxed) + 1;
                self.emit_text_update("counter-value", format!("Count: {next}"));
                self.refresh_active_vml();
                true
            }
            "counter-dec" => {
                let next = self.counter.fetch_sub(1, Ordering::Relaxed) - 1;
                self.emit_text_update("counter-value", format!("Count: {next}"));
                self.refresh_active_vml();
                true
            }
            "counter-reset" => {
                self.counter.store(0, Ordering::Relaxed);
                self.emit_text_update("counter-value", "Count: 0".to_owned());
                self.refresh_active_vml();
                true
            }
            "preset-cosmic" => {
                self.engine.set_client_profile(FyreClientProfile::cosmic_wayland());
                self.navigate("/desktop-native");
                true
            }
            "preset-linux" => {
                self.engine.set_client_profile(FyreClientProfile::linux_x11());
                self.navigate("/desktop-native");
                true
            }
            "preset-macos" => {
                self.engine.set_client_profile(FyreClientProfile::macos_quartz());
                self.navigate("/desktop-native");
                true
            }
            "preset-windows" => {
                self.engine.set_client_profile(FyreClientProfile::windows_dwm());
                self.navigate("/desktop-native");
                true
            }
            "preset-toggle-tiling" => {
                let mut prof = self.engine.host().client_profile().clone();
                prof.tiling = Some(!prof.tiling.unwrap_or(false));
                self.engine.set_client_profile(prof);
                self.navigate("/desktop-native");
                true
            }
            "btn-primary" | "btn-secondary" | "btn-success" | "btn-danger" => {
                self.emit_text_update("btn-status", format!("Activated '{attr_id}' via InputEvent::Activate"));
                true
            }
            "hover-area" => {
                self.emit_text_update(
                    "hover-status",
                    "MouseArea pressed (InputEvent::Activate)".to_owned(),
                );
                true
            }
            "list-add" => {
                self.dynamic_item_counter += 1;
                let n = self.dynamic_item_counter;
                if let Some(list_id) = self
                    .engine
                    .tab(self.tab_id)
                    .and_then(|s| s.store.find_by_attr_id("dynamic-list"))
                    && let Some(base) = self.engine.host_mut().allocate_node_ids(self.tab_id, 3)
                {
                    let card = FyreSubtreeNode::element(base, "Card")
                        .with_attr("title", format!("Item #{n}"))
                        .with_children(vec![
                            FyreSubtreeNode::element(FyreNodeId(base.0 + 1), "Text").with_children(
                                vec![FyreSubtreeNode::text(
                                    FyreNodeId(base.0 + 2),
                                    format!("Dynamically inserted item #{n}"),
                                )],
                            ),
                        ]);
                    let last_child = self
                        .engine
                        .tab(self.tab_id)
                        .and_then(|s| s.store.node(list_id))
                        .and_then(|node| node.child_ids.last().copied());
                    let _ = self.engine.host_mut().emit_ops(
                        self.tab_id,
                        vec![RenderOp::InsertSubtree {
                            parent_id: list_id,
                            previous_sibling_id: last_child,
                            node: card,
                        }],
                    );
                    self.engine.poll_host_events();
                }
                true
            }
            "list-remove" => {
                let last_child = self
                    .engine
                    .tab(self.tab_id)
                    .and_then(|s| s.store.find_by_attr_id("dynamic-list"))
                    .and_then(|lid| self.engine.tab(self.tab_id)?.store.node(lid)?.child_ids.last().copied());
                if let Some(cid) = last_child {
                    let _ = self
                        .engine
                        .host_mut()
                        .emit_ops(self.tab_id, vec![RenderOp::RemoveNode { node_id: cid }]);
                    self.engine.poll_host_events();
                }
                true
            }
            "anim-toggle-rm" => {
                let mut prof = self.engine.host().client_profile().clone();
                prof.reduced_motion = !prof.reduced_motion;
                self.engine.set_client_profile(prof);
                self.navigate("/animations");
                true
            }
            "anim-step" => {
                let _ = self.engine.handle_message(FyreMessage::AnimationStep);
                true
            }
            "nav-sheet" => {
                let vml = route_vml("/navigation/sheet", self.engine.host().client_profile(), 0, crane_mock_version());
                let _ = self.engine.load_vml_with_hint(
                    self.tab_id,
                    "/navigation/sheet",
                    &vml,
                    FyrePresentationHint::Sheet,
                );
                self.active_route = "/navigation/sheet".to_owned();
                self.refresh_active_vml();
                true
            }
            "nav-cover" => {
                let vml = route_vml("/navigation/cover", self.engine.host().client_profile(), 0, crane_mock_version());
                let _ = self.engine.load_vml_with_hint(
                    self.tab_id,
                    "/navigation/cover",
                    &vml,
                    FyrePresentationHint::FullScreenCover,
                );
                self.active_route = "/navigation/cover".to_owned();
                self.refresh_active_vml();
                true
            }
            "nav-back" => {
                let _ = self.engine.go_back(self.tab_id);
                if let Some(cur) = self.engine.host().current_url(self.tab_id).map(str::to_owned) {
                    self.active_route = cur;
                }
                self.refresh_active_vml();
                true
            }
            "nav-root" => {
                let _ = self.engine.pop_to_root(self.tab_id);
                if let Some(cur) = self.engine.host().current_url(self.tab_id).map(str::to_owned) {
                    self.active_route = cur;
                }
                self.refresh_active_vml();
                true
            }
            "nav-dismiss" => {
                let _ = self.engine.handle_message(FyreMessage::DismissModal);
                if let Some(cur) = self.engine.host().current_url(self.tab_id).map(str::to_owned) {
                    self.active_route = cur;
                }
                self.refresh_active_vml();
                true
            }
            "dlg-alert" => {
                let _ = self.engine.host_mut().request_dialog(
                    self.tab_id,
                    FyreDialogKind::Alert("Fyre Iced FIFO Alert Dialog".to_owned()),
                );
                self.engine.poll_host_events();
                true
            }
            "dlg-confirm" => {
                let _ = self.engine.host_mut().request_dialog(
                    self.tab_id,
                    FyreDialogKind::Confirm("Deploy COSMIC Wayland update?".to_owned()),
                );
                self.engine.poll_host_events();
                true
            }
            "dlg-prompt" => {
                let _ = self.engine.host_mut().request_dialog(
                    self.tab_id,
                    FyreDialogKind::Prompt {
                        message: "Enter custom theme name:".to_owned(),
                        default_text: "cosmic-dark".to_owned(),
                    },
                );
                self.engine.poll_host_events();
                true
            }
            "lc-launch" => {
                self.engine.trigger_lifecycle_preview(
                    self.tab_id,
                    FyreLifecycleTemplateKind::Launch,
                    Some(FyreLifecyclePresentation::Replace),
                    FyreLifecycleContext::default(),
                );
                true
            }
            "lc-connecting" => {
                self.engine.trigger_lifecycle_preview(
                    self.tab_id,
                    FyreLifecycleTemplateKind::Connecting,
                    Some(FyreLifecyclePresentation::Overlay),
                    FyreLifecycleContext::default(),
                );
                true
            }
            "lc-offline" => {
                self.engine.trigger_lifecycle_preview(
                    self.tab_id,
                    FyreLifecycleTemplateKind::Disconnected,
                    Some(FyreLifecyclePresentation::Overlay),
                    FyreLifecycleContext {
                        error_message: Some("Simulated offline reachability loss".to_owned()),
                        status_code: None,
                        failed_url: Some("/lifecycle/uncached".to_owned()),
                    },
                );
                true
            }
            "lc-error" => {
                self.engine.trigger_lifecycle_preview(
                    self.tab_id,
                    FyreLifecycleTemplateKind::Error,
                    Some(FyreLifecyclePresentation::Replace),
                    FyreLifecycleContext {
                        error_message: Some("Upstream 503 Service Unavailable".to_owned()),
                        status_code: Some(503),
                        failed_url: Some("/lifecycle".to_owned()),
                    },
                );
                true
            }
            "lc-toggle-offline" => {
                let offline = !self.engine.host().is_simulated_offline();
                self.engine.host_mut().set_simulated_offline(offline);
                self.sync_lifecycle_offline_badge();
                true
            }
            "resiliency-toggle-diag" => {
                let _ = self.engine.audit_tab_render_diagnostics(self.tab_id);
                #[cfg(all(debug_assertions, not(doctest)))]
                {
                    let _ = self
                        .engine
                        .handle_message(FyreMessage::ToggleDebugDiagnosticsOverlay);
                }
                let live = self.engine.live_diagnostics();
                let mut codes: Vec<String> = live.iter().map(|d| d.code.clone()).collect();
                codes.sort();
                codes.dedup();
                self.emit_text_update(
                    "resiliency-diag-summary",
                    format!(
                        "Captured {} live diagnostics ({})",
                        live.len(),
                        codes.join(", ")
                    ),
                );
                true
            }
            "bench-run-200" => {
                let count = 200usize;
                if let Some(list_id) = self
                    .engine
                    .tab(self.tab_id)
                    .and_then(|s| s.store.find_by_attr_id("bench-list"))
                {
                    // Clear prior benchmark rows incrementally before inserting 200 fresh rows.
                    let existing: Vec<FyreNodeId> = self
                        .engine
                        .tab(self.tab_id)
                        .and_then(|s| s.store.node(list_id))
                        .map(|n| n.child_ids.clone())
                        .unwrap_or_default();
                    if !existing.is_empty() {
                        let removals: Vec<RenderOp> = existing
                            .into_iter()
                            .map(|node_id| RenderOp::RemoveNode { node_id })
                            .collect();
                        let _ = self.engine.host_mut().emit_ops(self.tab_id, removals);
                        self.engine.poll_host_events();
                    }

                    // Run 200 real incremental RenderOp::InsertSubtree operations (NOT full reloads!).
                    let start = Instant::now();
                    if let Some(base) = self
                        .engine
                        .host_mut()
                        .allocate_node_ids(self.tab_id, (count * 5) as u64)
                    {
                        let mut ops = Vec::with_capacity(count);
                        let mut prev_sib: Option<FyreNodeId> = None;
                        for i in 0..count {
                            let idx = i + 1;
                            let offset = (i * 5) as u64;
                            let row_id = FyreNodeId(base.0 + offset);
                            let badge_id = FyreNodeId(base.0 + offset + 1);
                            let badge_txt_id = FyreNodeId(base.0 + offset + 2);
                            let text_id = FyreNodeId(base.0 + offset + 3);
                            let text_leaf_id = FyreNodeId(base.0 + offset + 4);
                            let row_node = FyreSubtreeNode::element(row_id, "Row").with_children(vec![
                                FyreSubtreeNode::element(badge_id, "Badge")
                                    .with_attr("tone", "success")
                                    .with_children(vec![FyreSubtreeNode::text(
                                        badge_txt_id,
                                        format!("#{idx}"),
                                    )]),
                                FyreSubtreeNode::element(text_id, "Text").with_children(vec![
                                    FyreSubtreeNode::text(
                                        text_leaf_id,
                                        format!("Incremental diff node #{idx}"),
                                    ),
                                ]),
                            ]);
                            ops.push(RenderOp::InsertSubtree {
                                parent_id: list_id,
                                previous_sibling_id: prev_sib,
                                node: row_node,
                            });
                            prev_sib = Some(row_id);
                        }
                        let _ = self.engine.host_mut().emit_ops(self.tab_id, ops);
                        self.engine.poll_host_events();
                        {
                            let _ = self.engine.view();
                        }
                        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                        self.last_bench_nodes = count;
                        self.last_bench_ms = elapsed_ms;
                        self.emit_text_update(
                            "bench-telemetry",
                            format!("Last Burst: {count} incremental ops in {elapsed_ms:.2} ms"),
                        );
                        self.refresh_active_vml();
                    }
                }
                true
            }
            _ => false,
        }
    }

    fn emit_text_update(&mut self, attr_id: &str, new_text: String) {
        let target_text_node = self
            .engine
            .tab(self.tab_id)
            .and_then(|s| {
                let elem_id = s.store.find_by_attr_id(attr_id)?;
                let elem = s.store.node(elem_id)?;
                elem.child_ids.first().copied().or(Some(elem_id))
            });
        if let Some(tid) = target_text_node {
            let _ = self
                .engine
                .host_mut()
                .emit_ops(self.tab_id, vec![RenderOp::SetText { node_id: tid, text: new_text }]);
            self.engine.poll_host_events();
        }
    }

    /// Invokes `fyre.clipboard.write` through `crane-mock`'s capability hook for the Inspector Copy button.
    pub fn copy_to_clipboard(&self, text: &str) -> Result<(), String> {
        let mut payload = String::from("{\"text\":");
        fyre_bridge::write_json_string(&mut payload, text);
        payload.push('}');
        self.engine
            .host()
            .invoke_capability("fyre.clipboard", "write", &payload)
            .map(|_| ())
    }

    /// Dispatches a synthetic input event (used by tests & automation).
    pub fn dispatch_input(&mut self, event: FyreInputEvent) {
        self.engine.host_mut().dispatch_input(self.tab_id, event);
        self.engine.poll_host_events();
    }
}

fn build_fyre_gradient_rgba(width: u32, height: u32) -> Vec<u8> {
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let r = (249.0 - (x as f32 / width as f32) * 190.0) as u8;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let g = (115.0 + (y as f32 / height as f32) * 80.0) as u8;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let b = (22.0 + (x as f32 / width as f32) * 226.0) as u8;
            pixels.extend_from_slice(&[r, g, b, 255]);
        }
    }
    pixels
}

/// Builds a minimal spec-valid TrueType SFNT binary (`OS/2`, `cmap`, `glyf`, `head`, `hhea`,
/// `hmtx`, `loca`, `maxp`, `name`, `post`) with valid checksums so `is_valid_sfnt` and
/// `cosmic_text::fontdb` register the custom `<FontFace>` family cleanly with zero warnings.
fn build_valid_demo_sfnt(family: &str) -> Vec<u8> {
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes()); // majorVersion=1, minorVersion=0
    head[4..8].copy_from_slice(&0x0001_0000u32.to_be_bytes()); // fontRevision
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes()); // magicNumber
    head[16..18].copy_from_slice(&0x000Bu16.to_be_bytes()); // flags
    head[18..20].copy_from_slice(&1000u16.to_be_bytes()); // unitsPerEm
    head[44..46].copy_from_slice(&0u16.to_be_bytes()); // macStyle
    head[46..48].copy_from_slice(&8u16.to_be_bytes()); // lowestRecPPEM
    head[48..50].copy_from_slice(&2i16.to_be_bytes()); // fontDirectionHint
    head[50..52].copy_from_slice(&0i16.to_be_bytes()); // indexToLocFormat = short

    let mut hhea = vec![0u8; 36];
    hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    hhea[4..6].copy_from_slice(&800i16.to_be_bytes()); // ascender
    hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes()); // descender
    hhea[10..12].copy_from_slice(&500u16.to_be_bytes()); // advanceWidthMax
    hhea[34..36].copy_from_slice(&1u16.to_be_bytes()); // numberOfHMetrics

    let mut maxp = vec![0u8; 32];
    maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&1u16.to_be_bytes()); // numGlyphs = 1

    let mut os2 = vec![0u8; 78];
    os2[0..2].copy_from_slice(&1u16.to_be_bytes()); // version 1
    os2[2..4].copy_from_slice(&500i16.to_be_bytes()); // xAvgCharWidth
    os2[4..6].copy_from_slice(&700u16.to_be_bytes()); // usWeightClass (Bold)
    os2[6..8].copy_from_slice(&5u16.to_be_bytes()); // usWidthClass (Normal)
    os2[62..64].copy_from_slice(&0x0040u16.to_be_bytes()); // fsSelection = REGULAR
    os2[64..66].copy_from_slice(&0x0020u16.to_be_bytes()); // usFirstCharIndex
    os2[66..68].copy_from_slice(&0x0020u16.to_be_bytes()); // usLastCharIndex
    os2[68..70].copy_from_slice(&800i16.to_be_bytes()); // sTypoAscender
    os2[70..72].copy_from_slice(&(-200i16).to_be_bytes()); // sTypoDescender
    os2[74..76].copy_from_slice(&800u16.to_be_bytes()); // usWinAscent
    os2[76..78].copy_from_slice(&200u16.to_be_bytes()); // usWinDescent

    let mut hmtx = vec![0u8; 4];
    hmtx[0..2].copy_from_slice(&500u16.to_be_bytes());

    let loca = vec![0u8; 4];
    let glyf = vec![0u8; 4];

    let mut post = vec![0u8; 32];
    post[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());

    // Minimal Format 4 cmap mapping space (0x0020) -> glyph 0 + sentinel 0xFFFF.
    let mut cmap = Vec::new();
    cmap.extend_from_slice(&0u16.to_be_bytes()); // version
    cmap.extend_from_slice(&1u16.to_be_bytes()); // numTables
    cmap.extend_from_slice(&3u16.to_be_bytes()); // platformID (Windows)
    cmap.extend_from_slice(&1u16.to_be_bytes()); // encodingID (Unicode BMP)
    cmap.extend_from_slice(&12u32.to_be_bytes()); // offset
    // Format 4 subtable (32 bytes)
    cmap.extend_from_slice(&4u16.to_be_bytes()); // format
    cmap.extend_from_slice(&32u16.to_be_bytes()); // length
    cmap.extend_from_slice(&0u16.to_be_bytes()); // language
    cmap.extend_from_slice(&4u16.to_be_bytes()); // segCountX2 (2 segments)
    cmap.extend_from_slice(&2u16.to_be_bytes()); // searchRange
    cmap.extend_from_slice(&0u16.to_be_bytes()); // entrySelector
    cmap.extend_from_slice(&2u16.to_be_bytes()); // rangeShift
    cmap.extend_from_slice(&0x0020u16.to_be_bytes()); // endCode[0]
    cmap.extend_from_slice(&0xFFFFu16.to_be_bytes()); // endCode[1]
    cmap.extend_from_slice(&0u16.to_be_bytes()); // reservedPad
    cmap.extend_from_slice(&0x0020u16.to_be_bytes()); // startCode[0]
    cmap.extend_from_slice(&0xFFFFu16.to_be_bytes()); // startCode[1]
    cmap.extend_from_slice(&(-0x0020i16).to_be_bytes()); // idDelta[0]
    cmap.extend_from_slice(&1i16.to_be_bytes()); // idDelta[1]
    cmap.extend_from_slice(&0u16.to_be_bytes()); // idRangeOffset[0]
    cmap.extend_from_slice(&0u16.to_be_bytes()); // idRangeOffset[1]

    // `name` table with Windows Unicode BMP records for family (1), subfamily (2), full (4), PS (6).
    let name_entries: [(u16, String); 4] = [
        (1, family.to_owned()),
        (2, "Bold".to_owned()),
        (4, format!("{family} Bold")),
        (6, family.replace(' ', "")),
    ];
    let mut name_storage = Vec::new();
    let mut name_records = Vec::new();
    for (name_id, val) in &name_entries {
        let off = u16::try_from(name_storage.len()).unwrap_or(0);
        let mut encoded = Vec::new();
        for unit in val.encode_utf16() {
            encoded.extend_from_slice(&unit.to_be_bytes());
        }
        let len = u16::try_from(encoded.len()).unwrap_or(0);
        name_storage.extend_from_slice(&encoded);
        name_records.push((*name_id, len, off));
    }
    let mut name = Vec::new();
    name.extend_from_slice(&0u16.to_be_bytes()); // format 0
    name.extend_from_slice(&(u16::try_from(name_records.len()).unwrap_or(0)).to_be_bytes());
    let string_offset = 6u16 + u16::try_from(name_records.len() * 12).unwrap_or(0);
    name.extend_from_slice(&string_offset.to_be_bytes());
    for (name_id, len, off) in name_records {
        name.extend_from_slice(&3u16.to_be_bytes()); // platformID: Windows
        name.extend_from_slice(&1u16.to_be_bytes()); // encodingID: Unicode BMP
        name.extend_from_slice(&0x0409u16.to_be_bytes()); // languageID: en-US
        name.extend_from_slice(&name_id.to_be_bytes());
        name.extend_from_slice(&len.to_be_bytes());
        name.extend_from_slice(&off.to_be_bytes());
    }
    name.extend_from_slice(&name_storage);

    // Assemble sorted SFNT table directory.
    let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"OS/2", os2),
        (*b"cmap", cmap),
        (*b"glyf", glyf),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"loca", loca),
        (*b"maxp", maxp),
        (*b"name", name),
        (*b"post", post),
    ];
    tables.sort_by_key(|(tag, _)| *tag);

    let num_tables = u16::try_from(tables.len()).unwrap_or(0);
    let mut out = Vec::new();
    out.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // sfntVersion (TrueType)
    out.extend_from_slice(&num_tables.to_be_bytes());
    out.extend_from_slice(&128u16.to_be_bytes()); // searchRange
    out.extend_from_slice(&3u16.to_be_bytes()); // entrySelector
    out.extend_from_slice(&32u16.to_be_bytes()); // rangeShift

    let mut offset = 12usize + tables.len() * 16;
    let mut head_offset = 0usize;
    for (tag, data) in &tables {
        if tag == b"head" {
            head_offset = offset;
        }
        let checksum = sfnt_checksum(data);
        out.extend_from_slice(tag);
        out.extend_from_slice(&checksum.to_be_bytes());
        out.extend_from_slice(&(u32::try_from(offset).unwrap_or(0)).to_be_bytes());
        out.extend_from_slice(&(u32::try_from(data.len()).unwrap_or(0)).to_be_bytes());
        offset += (data.len() + 3) & !3;
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }
    let whole_checksum = sfnt_checksum(&out);
    let adj = 0xB1B0_AFBAu32.wrapping_sub(whole_checksum);
    if head_offset + 12 <= out.len() {
        out[head_offset + 8..head_offset + 12].copy_from_slice(&adj.to_be_bytes());
    }
    out
}

fn sfnt_checksum(bytes: &[u8]) -> u32 {
    let mut sum = 0u32;
    let mut i = 0usize;
    while i < bytes.len() {
        let b0 = u32::from(*bytes.get(i).unwrap_or(&0));
        let b1 = u32::from(*bytes.get(i + 1).unwrap_or(&0));
        let b2 = u32::from(*bytes.get(i + 2).unwrap_or(&0));
        let b3 = u32::from(*bytes.get(i + 3).unwrap_or(&0));
        sum = sum.wrapping_add((b0 << 24) | (b1 << 16) | (b2 << 8) | b3);
        i += 4;
    }
    sum
}
