//! End-to-end 16-route [`ShowcaseController`] driving `FyreEngine<LocalVmlMockHost>`.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Instant;

use fyre_bridge::{
    FyreClientProfile, FyreColorScheme, FyreDialogKind, FyreHost, FyreInputEvent,
    FyreLifecyclePresentation, FyreLifecycleTemplateKind, FyreNodeId, FyrePresentationHint,
    FyreRouteResponse, FyreSubtreeNode, FyreTabId, LocalVmlMockHost, RenderOp, VSS_GENERIC_MEDIA_TYPE,
    VSS_MEDIA_TYPE, crane_mock_version,
};
use fyre_iced::{AsyncImagePhase, FyreEngine, FyreLifecycleContext, FyreMessage};
use iced::Task;

use crate::fixtures::{ICED_VSS, TOKENS_VSS, route_vml, vml_benchmark};
use crate::routes::SHOWCASE_ROUTES;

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
                host.register_route(path, move |prof| {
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
                host.register_route(p, move |prof| {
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
                host.register_route(s.clone(), move |prof| {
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

    /// Toggles dark/light color scheme live via `set_client_profile` (re-evaluating VSS `@media`).
    pub fn toggle_color_scheme(&mut self) {
        let mut prof = self.engine.host().client_profile().clone();
        prof.color_scheme = match prof.color_scheme {
            FyreColorScheme::Dark => FyreColorScheme::Light,
            FyreColorScheme::Light => FyreColorScheme::Dark,
        };
        self.engine.set_client_profile(prof);
        self.refresh_active_vml();
    }

    /// Handles an Iced [`FyreMessage`], intercepting showcase control IDs to drive real
    /// `crane-mock` `RenderOp` diffs, profile presets, modals, dialogs, and benchmark bursts.
    pub fn handle_fyre_message(&mut self, msg: FyreMessage) -> Task<FyreMessage> {
        // Intercept showcase button IDs by looking up `id` attribute in the live FyreNodeStore.
        if let FyreMessage::Activate(node_id) = &msg
            && let Some(attr_id) = self
                .engine
                .tab(self.tab_id)
                .and_then(|s| s.store.node(*node_id))
                .and_then(|n| n.attr("id"))
                .map(str::to_owned)
            && self.handle_showcase_button(&attr_id)
        {
            return self.engine.drain_iced_tasks();
        }
        if let FyreMessage::Navigate(ref path) = msg {
            self.active_route = path.clone();
        }
        let task = self.engine.handle_message(msg);
        if let Some(cur) = self.engine.host().current_url(self.tab_id).map(str::to_owned) {
            self.active_route = cur;
        }
        self.refresh_active_vml();
        task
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
                prof.tiling = !prof.tiling;
                self.engine.set_client_profile(prof);
                self.navigate("/desktop-native");
                true
            }
            "btn-primary" | "btn-secondary" | "btn-success" | "btn-danger" => {
                self.emit_text_update("btn-status", format!("Activated '{attr_id}' via InputEvent::Activate"));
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
                let _ = self.engine.handle_message(FyreMessage::AnimationTick);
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
                true
            }
            "bench-run-200" => {
                let start = Instant::now();
                let count = 200usize;
                let vml = vml_benchmark(count, 0.0);
                let _ = self.engine.load_vml_with_hint(
                    self.tab_id,
                    "/benchmark",
                    &vml,
                    FyrePresentationHint::Replace,
                );
                let _ = self.engine.view();
                let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                self.last_bench_nodes = count;
                self.last_bench_ms = elapsed_ms;
                let final_vml = vml_benchmark(count, elapsed_ms);
                let _ = self.engine.load_vml_with_hint(
                    self.tab_id,
                    "/benchmark",
                    &final_vml,
                    FyrePresentationHint::Replace,
                );
                self.active_vml = final_vml;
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
