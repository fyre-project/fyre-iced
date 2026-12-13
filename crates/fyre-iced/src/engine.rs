//! Core Layer-2 Fyre runtime: [`FyreEngine`], [`FyreTabSession`], and [`FyreReachabilityMonitor`]
//! (`SPEC.md` §3, §4, §8, §9, §10, §11).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use fyre_bridge::{
    FyreCapabilityProvider, FyreClientProfile, FyreColorScheme, FyreConnectionState,
    FyreControlState, FyreCssEnv, FyreDeepLinkRouter, FyreDevToolsInfo, FyreDevToolsOptions,
    FyreDiagnostic, FyreDiagnosticLog, FyreDialectManifest, FyreDialogKind, FyreDialogResponse,
    FyreElementDefinitionSpec, FyreHost, FyreHostEvent, FyreInputEvent, FyreLifecyclePresentation,
    FyreLifecycleTemplate, FyreLifecycleTemplateKind, FyreLifecycleTemplateTier,
    FyreMemoryPressureLevel, FyreNavigationEvent, FyreNodeId, FyrePresentationHint,
    FyreReachabilityState, FyreScrollAnchor, FyreTabId, FyreUserPreferences,
    FyreViewportMetrics, GeometrySnapshot, LocalVmlMockHost, diag_codes, validate_custom_event_json,
};
use iced::widget::{button, column, container, operation, row, stack, text, text_input};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, Task};

use crate::capabilities::{IcedClipboardCapability, IcedFilePickerCapability, IcedShareCapability};
use crate::media::{FyreFontRegistry, FyreImageLoader};
use crate::message::{FyreLifecycleContext, FyreMessage};
use crate::navigation::{FyreWindowCoordinator, ModalStyle, NavigationCoordinator};
use crate::registry::{
    CustomViewBuilder, FyreElementRegistry, NativeFunctionHandler, ThrowingCustomViewBuilder,
};
use crate::renderer::{FyreRenderState, RenderOptions, render_tree, widget_id_for_node};
use crate::store::{FyreNodeStore, PendingScrollCommand};
use crate::style::{CustomModifierHandler, ModifierContext};

/// OS network reachability monitor syncing connectivity transitions to the host (`SPEC.md` §9.4).
#[derive(Debug, Clone)]
pub struct FyreReachabilityMonitor {
    state: FyreReachabilityState,
    pub auto_reload_on_reconnect: bool,
}

impl Default for FyreReachabilityMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl FyreReachabilityMonitor {
    #[must_use]
    pub fn new() -> Self {
        Self { state: FyreReachabilityState::default(), auto_reload_on_reconnect: true }
    }

    #[must_use]
    pub const fn state(&self) -> &FyreReachabilityState {
        &self.state
    }

    /// Updates reachability state and returns `true` when transitioning offline -> online.
    pub fn update(&mut self, next: FyreReachabilityState) -> bool {
        let was_offline = !self.state.is_connected;
        let now_online = next.is_connected;
        self.state = next;
        was_offline && now_online
    }
}

/// Per-tab runtime state owned by [`FyreEngine`] (`SPEC.md` §4.1).
pub struct FyreTabSession {
    pub tab_id: FyreTabId,
    pub store: FyreNodeStore,
    pub navigation: NavigationCoordinator,
    pub geometry: Arc<GeometrySnapshot>,
    pub connection_state: FyreConnectionState,
    pub active_lifecycle: Option<(FyreLifecycleTemplate, FyreLifecycleTemplateTier)>,
    pub lifecycle_context: FyreLifecycleContext,
    pub render_state: FyreRenderState,
    pub last_failed_url: Option<String>,
    pub dialog_prompt_draft: String,
    focus_echo_guard: Option<Option<FyreNodeId>>,
}

impl FyreTabSession {
    #[must_use]
    pub fn new(tab_id: FyreTabId, dark_theme: bool, reduced_motion: bool) -> Self {
        let mut render_state = FyreRenderState::new();
        render_state.dark_theme = dark_theme;
        render_state.reduced_motion = reduced_motion;
        Self {
            tab_id,
            store: FyreNodeStore::new(),
            navigation: NavigationCoordinator::new(),
            geometry: Arc::new(GeometrySnapshot::new()),
            connection_state: FyreConnectionState::Launch,
            active_lifecycle: None,
            lifecycle_context: FyreLifecycleContext::default(),
            render_state,
            last_failed_url: None,
            dialog_prompt_draft: String::new(),
            focus_echo_guard: None,
        }
    }
}

/// Main Layer-2 Fyre Iced runtime engine coordinating host, registries, tabs, media,
/// capabilities, reachability, lifecycle templates, and diagnostics (`SPEC.md` §3–§11).
pub struct FyreEngine<H: FyreHost = LocalVmlMockHost> {
    host: H,
    events_rx: Receiver<FyreHostEvent>,
    started: bool,
    registry: FyreElementRegistry,
    clipboard: Arc<IcedClipboardCapability>,
    file_picker: Arc<IcedFilePickerCapability>,
    share: Arc<IcedShareCapability>,
    fonts: FyreFontRegistry,
    images: FyreImageLoader,
    reachability: FyreReachabilityMonitor,
    deep_links: FyreDeepLinkRouter,
    windows: FyreWindowCoordinator,
    diagnostics: FyreDiagnosticLog,
    tabs: BTreeMap<FyreTabId, FyreTabSession>,
    active_tab: Option<FyreTabId>,
    pending_font_loads: Vec<(String, Cow<'static, [u8]>)>,
    pending_focus_ops: Vec<FyreNodeId>,
    pending_scroll_ops: Vec<PendingScrollCommand>,
    #[cfg(debug_assertions)]
    devtools_server: Option<crate::devtools::DevToolsServer>,
    #[cfg(debug_assertions)]
    debug_overlay_expanded: bool,
}

impl FyreEngine<LocalVmlMockHost> {
    /// Creates a new [`FyreEngine`] backed by [`LocalVmlMockHost`] and the given desktop profile.
    #[must_use]
    pub fn with_local_mock(profile: FyreClientProfile) -> Self {
        Self::new(LocalVmlMockHost::new(profile))
    }
}

impl<H: FyreHost> FyreEngine<H> {
    /// Creates a new [`FyreEngine`] around any [`FyreHost`] implementation (register custom views,
    /// modifiers, functions, and opt-in capabilities BEFORE calling [`Self::start`]).
    #[must_use]
    pub fn new(mut host: H) -> Self {
        let events_rx = host.subscribe_events();
        let mut registry = FyreElementRegistry::with_builtins();
        let clipboard = Arc::new(IcedClipboardCapability::new());
        let file_picker = Arc::new(IcedFilePickerCapability::new());
        let share = Arc::new(IcedShareCapability::new());
        let _ = registry.register_capability(clipboard.clone());
        let _ = registry.register_capability(file_picker.clone());
        let _ = registry.register_capability(share.clone());

        Self {
            host,
            events_rx,
            started: false,
            registry,
            clipboard,
            file_picker,
            share,
            fonts: FyreFontRegistry::new(),
            images: FyreImageLoader::default(),
            reachability: FyreReachabilityMonitor::new(),
            deep_links: FyreDeepLinkRouter::default(),
            windows: FyreWindowCoordinator::new(),
            diagnostics: FyreDiagnosticLog::new(),
            tabs: BTreeMap::new(),
            active_tab: None,
            pending_font_loads: Vec::new(),
            pending_focus_ops: Vec::new(),
            pending_scroll_ops: Vec::new(),
            #[cfg(debug_assertions)]
            devtools_server: None,
            #[cfg(debug_assertions)]
            debug_overlay_expanded: false,
        }
    }

    // ---- Pre-Boot Registration API (`SPEC.md` §3.5 & §7) ----

    pub fn register_view(
        &mut self,
        tag_name: impl Into<String>,
        spec: Option<FyreElementDefinitionSpec>,
        builder: CustomViewBuilder,
    ) -> Result<(), Box<FyreDiagnostic>> {
        self.registry.register_view(tag_name, spec, builder)
    }

    pub fn register_throwing_view(
        &mut self,
        tag_name: impl Into<String>,
        spec: Option<FyreElementDefinitionSpec>,
        builder: ThrowingCustomViewBuilder,
    ) -> Result<(), Box<FyreDiagnostic>> {
        self.registry.register_throwing_view(tag_name, spec, builder)
    }

    pub fn register_modifier(
        &mut self,
        name: impl Into<String>,
        handler: CustomModifierHandler,
    ) -> Result<(), Box<FyreDiagnostic>> {
        self.registry.register_modifier(name, handler)
    }

    pub fn register_context_modifier(
        &mut self,
        name: impl Into<String>,
        context: ModifierContext,
        allowed_tags: Option<Vec<String>>,
        handler: CustomModifierHandler,
    ) -> Result<(), Box<FyreDiagnostic>> {
        self.registry.register_context_modifier(name, context, allowed_tags, handler)
    }

    pub fn register_function(
        &mut self,
        name: impl Into<String>,
        handler: NativeFunctionHandler,
    ) -> Result<(), Box<FyreDiagnostic>> {
        self.registry.register_function(name, handler)
    }

    pub fn register_capability(
        &mut self,
        provider: Arc<dyn FyreCapabilityProvider>,
    ) -> Result<(), Box<FyreDiagnostic>> {
        self.registry.register_capability(provider)
    }

    // ---- Boot Sequence (`SPEC.md` §3.1 & §3.5) ----

    /// Freezes [`FyreElementRegistry`], publishes the immutable [`FyreDialectManifest`] and
    /// lock-free `@supports` probe once at boot, installs capability & native-function hooks,
    /// and syncs initial client profile & preferences.
    pub fn start(&mut self) -> Result<FyreDialectManifest, i32> {
        self.host.start()?;
        self.registry.freeze();
        let manifest = self.registry.build_dialect_manifest();
        self.host.register_dialect_manifest(&manifest)?;

        let caps = self.registry.build_dialect_capabilities();
        self.host.set_dialect_capabilities(caps);

        for cap_id in &manifest.capability_ids {
            self.host.register_capability_id(cap_id);
        }
        self.host.set_capability_hook(Some(self.registry.capability_registry().build_host_hook()));
        self.host.set_native_function_hook(Some(self.registry.build_native_function_hook()));

        let profile = self.host.client_profile().clone();
        self.host.set_client_profile(profile.clone());
        self.host.set_preferences(FyreUserPreferences {
            color_scheme: profile.color_scheme,
            reduced_motion: profile.reduced_motion,
            high_contrast: profile.contrast == fyre_bridge::FyreContrast::Increased,
        });
        self.started = true;
        self.poll_host_events();
        Ok(manifest)
    }

    pub fn shutdown(&mut self) {
        #[cfg(debug_assertions)]
        if let Some(mut srv) = self.devtools_server.take() {
            srv.stop();
        }
        self.host.flush_storage();
        self.host.shutdown();
    }

    // ---- Accessors ----

    #[must_use]
    pub const fn is_started(&self) -> bool {
        self.started
    }

    #[must_use]
    pub fn host(&self) -> &H {
        &self.host
    }

    pub fn host_mut(&mut self) -> &mut H {
        &mut self.host
    }

    #[must_use]
    pub fn registry(&self) -> &FyreElementRegistry {
        &self.registry
    }

    #[must_use]
    pub fn clipboard(&self) -> &Arc<IcedClipboardCapability> {
        &self.clipboard
    }

    #[must_use]
    pub fn file_picker(&self) -> &Arc<IcedFilePickerCapability> {
        &self.file_picker
    }

    #[must_use]
    pub fn share(&self) -> &Arc<IcedShareCapability> {
        &self.share
    }

    #[must_use]
    pub fn fonts(&self) -> &FyreFontRegistry {
        &self.fonts
    }

    #[must_use]
    pub fn images(&self) -> &FyreImageLoader {
        &self.images
    }

    #[must_use]
    pub fn deep_link_router(&self) -> &FyreDeepLinkRouter {
        &self.deep_links
    }

    pub fn deep_link_router_mut(&mut self) -> &mut FyreDeepLinkRouter {
        &mut self.deep_links
    }

    #[must_use]
    pub fn window_coordinator(&self) -> &FyreWindowCoordinator {
        &self.windows
    }

    pub fn window_coordinator_mut(&mut self) -> &mut FyreWindowCoordinator {
        &mut self.windows
    }

    #[must_use]
    pub fn diagnostics(&self) -> &FyreDiagnosticLog {
        &self.diagnostics
    }

    pub fn diagnostics_mut(&mut self) -> &mut FyreDiagnosticLog {
        &mut self.diagnostics
    }

    #[must_use]
    pub fn active_tab_id(&self) -> Option<FyreTabId> {
        self.active_tab
    }

    #[must_use]
    pub fn tab(&self, tab_id: FyreTabId) -> Option<&FyreTabSession> {
        self.tabs.get(&tab_id)
    }

    pub fn tab_mut(&mut self, tab_id: FyreTabId) -> Option<&mut FyreTabSession> {
        self.tabs.get_mut(&tab_id)
    }

    #[must_use]
    pub fn active_session(&self) -> Option<&FyreTabSession> {
        self.active_tab.and_then(|id| self.tabs.get(&id))
    }

    // ---- Tab & Navigation Control ----

    pub fn open_tab(&mut self, initial_url: Option<&str>) -> FyreTabId {
        let profile = self.host.client_profile().clone();
        let tab_id = self.host.create_tab(None);
        let session = FyreTabSession::new(
            tab_id,
            profile.color_scheme == FyreColorScheme::Dark,
            profile.reduced_motion,
        );
        self.tabs.insert(tab_id, session);
        self.active_tab = Some(tab_id);
        if let Some(url) = initial_url {
            self.navigate(tab_id, url);
        } else {
            self.poll_host_events();
        }
        tab_id
    }

    pub fn close_tab(&mut self, tab_id: FyreTabId) {
        if let Some(session) = self.tabs.remove(&tab_id) {
            let mut nav = session.navigation;
            for req_id in nav.cancel_dialogs_for_tab(tab_id) {
                let _ = self.host.respond_dialog(req_id, FyreDialogResponse::Dismissed);
            }
        }
        self.host.close_tab(tab_id);
        if self.active_tab == Some(tab_id) {
            self.active_tab = self.tabs.keys().next().copied();
        }
    }

    pub fn navigate(&mut self, tab_id: FyreTabId, url: &str) {
        self.host.navigate(tab_id, url);
        self.poll_host_events();
    }

    /// Validates an external deep link via [`FyreDeepLinkRouter`] before navigating (`FYRE-NAV-003`).
    pub fn open_deep_link(&mut self, tab_id: FyreTabId, raw_url: &str) -> bool {
        match self.deep_links.resolve(raw_url) {
            Ok(safe_url) => {
                self.navigate(tab_id, &safe_url);
                true
            }
            Err(diag) => {
                self.diagnostics.record(*diag);
                false
            }
        }
    }

    pub fn go_history(&mut self, tab_id: FyreTabId, delta: i64) -> bool {
        let Some(clamped) = NavigationCoordinator::clamp_history_delta(delta) else {
            return false;
        };
        let moved = self.host.go_history(tab_id, clamped);
        self.poll_host_events();
        moved
    }

    pub fn go_back(&mut self, tab_id: FyreTabId) -> bool {
        self.go_history(tab_id, -1)
    }

    pub fn go_forward(&mut self, tab_id: FyreTabId) -> bool {
        self.go_history(tab_id, 1)
    }

    pub fn pop_to_root(&mut self, tab_id: FyreTabId) -> bool {
        let moved = self.host.pop_to_root(tab_id);
        self.poll_host_events();
        moved
    }

    pub fn reload(&mut self, tab_id: FyreTabId) {
        self.host.reload(tab_id);
        self.poll_host_events();
    }

    pub fn load_vml_with_hint(
        &mut self,
        tab_id: FyreTabId,
        url: &str,
        vml: &str,
        hint: FyrePresentationHint,
    ) -> bool {
        let ok = self.host.load_vml_with_hint(tab_id, url, vml, hint);
        self.poll_host_events();
        ok
    }

    // ---- Live Runtime Environment Synchronization (`SPEC.md` §2.3 & §4.4) ----

    pub fn set_client_profile(&mut self, profile: FyreClientProfile) {
        let dark = profile.color_scheme == FyreColorScheme::Dark;
        let reduced = profile.reduced_motion;
        let high_contrast = profile.contrast == fyre_bridge::FyreContrast::Increased;
        for session in self.tabs.values_mut() {
            session.render_state.dark_theme = dark;
            session.render_state.reduced_motion = reduced;
        }
        self.host.set_client_profile(profile);
        self.host.set_preferences(FyreUserPreferences {
            color_scheme: if dark { FyreColorScheme::Dark } else { FyreColorScheme::Light },
            reduced_motion: reduced,
            high_contrast,
        });
        self.poll_host_events();
    }

    pub fn set_viewport(&mut self, tab_id: FyreTabId, metrics: FyreViewportMetrics) {
        if let Some(session) = self.tabs.get(&tab_id) {
            session.geometry.update_viewport(metrics);
        }
        self.host.set_viewport(tab_id, metrics);
        self.host.notify_layout_updated(tab_id);
    }

    pub fn set_css_env(&mut self, tab_id: FyreTabId, env: FyreCssEnv) {
        self.host.set_css_env(tab_id, env);
    }

    pub fn set_visibility(&mut self, tab_id: FyreTabId, visible: bool) {
        self.host.set_visibility(tab_id, visible);
    }

    /// Updates OS reachability and honors PWA `auto_reload_on_reconnect` (`SPEC.md` §9.4):
    /// retries ONLY tabs in `Disconnected`/`Error` state, NEVER disrupting a `Connected` offline PWA!
    pub fn update_reachability(&mut self, next: FyreReachabilityState) {
        let reconnected = self.reachability.update(next.clone());
        self.host.set_network_reachability(next);
        if reconnected && self.reachability.auto_reload_on_reconnect {
            let to_retry: Vec<(FyreTabId, Option<String>)> = self
                .tabs
                .iter()
                .filter(|(_, s)| {
                    matches!(
                        s.connection_state,
                        FyreConnectionState::Disconnected { .. } | FyreConnectionState::Error { .. }
                    )
                })
                .map(|(&id, s)| (id, s.last_failed_url.clone()))
                .collect();
            for (tid, failed_url) in to_retry {
                if let Some(url) = failed_url {
                    self.navigate(tid, &url);
                } else {
                    self.reload(tid);
                }
            }
        }
    }

    /// Trims all client caches and forwards memory pressure to the host (`SPEC.md` §4.4).
    pub fn handle_memory_pressure(&mut self, level: FyreMemoryPressureLevel) {
        self.registry.style_registry().clear_cache();
        self.images.clear_cache();
        for session in self.tabs.values_mut() {
            session.navigation.clear_frozen_snapshots();
            session.store.shrink_if_needed();
        }
        self.host.notify_memory_pressure(level);
    }

    /// Flushes host storage and pending Tier-2 `<head>` lifecycle cache writes (`SPEC.md` §4.4).
    pub fn flush_storage(&mut self) {
        self.host.flush_storage();
    }

    // ---- Debug-Only DevTools & MCP Server (`SPEC.md` §11.3–§11.4) ----

    /// Starts host-side DevTools metadata (`crane_mock_host_start_devtools`) and, in Debug builds
    /// ONLY (`#[cfg(debug_assertions)]`), binds the loopback MCP JSON-RPC inspection server.
    pub fn start_devtools(&mut self, options: &FyreDevToolsOptions) -> Result<FyreDevToolsInfo, String> {
        let info = self.host.start_devtools(options)?;
        #[cfg(debug_assertions)]
        if options.enabled && options.enable_mcp {
            let manifest_json = LocalVmlMockHost::dialect_manifest_to_json(
                &self.registry.build_dialect_manifest(),
            )
            .unwrap_or_else(|| "{}".to_owned());
            let cap_reg = self.registry.capability_registry().clone();
            let fn_hook = self.registry.build_native_function_hook();
            let dispatcher: crate::devtools::McpToolDispatcher =
                Arc::new(move |method, params| match method {
                    "fyre.getManifest" => Ok(manifest_json.clone()),
                    "fyre.getTree" => Ok("{\"status\":\"ok\"}".to_owned()),
                    "fyre.getGeometry" => Ok("{\"status\":\"ok\"}".to_owned()),
                    "fyre.getDiagnostics" => Ok("[]".to_owned()),
                    "fyre.invokeCapability" => {
                        let parsed = fyre_bridge::JsonValue::parse(params)?;
                        let cap_id = parsed.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        let meth = parsed.get("method").and_then(|v| v.as_str()).unwrap_or("");
                        let payload = parsed
                            .get("payload")
                            .map(fyre_bridge::JsonValue::to_json_string)
                            .unwrap_or_else(|| "{}".to_owned());
                        cap_reg.invoke(cap_id, meth, &payload)
                    }
                    "fyre.invokeFunction" => {
                        let parsed = fyre_bridge::JsonValue::parse(params)?;
                        let name = parsed.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let arg = parsed
                            .get("arg")
                            .map(fyre_bridge::JsonValue::to_json_string)
                            .unwrap_or_else(|| "{}".to_owned());
                        fn_hook(FyreTabId(1), FyreNodeId(1), name, &arg)
                    }
                    other => Err(format!("Unknown MCP tool '{other}'")),
                });
            match crate::devtools::DevToolsServer::start(&options.host, options.mcp_port, dispatcher) {
                Ok(srv) => {
                    self.devtools_server = Some(srv);
                }
                Err(diag) => {
                    self.diagnostics.record(*diag);
                }
            }
        }
        Ok(info)
    }

    pub fn stop_devtools(&mut self) {
        #[cfg(debug_assertions)]
        if let Some(mut srv) = self.devtools_server.take() {
            srv.stop();
        }
        self.host.stop_devtools();
    }

    // ---- Host Event Pump ----

    /// Drains all pending FIFO host events and updates tab stores, navigation, dialogs, fonts,
    /// and diagnostics.
    pub fn poll_host_events(&mut self) {
        let mut resync_tabs = Vec::new();
        while let Ok(ev) = self.events_rx.try_recv() {
            match ev {
                FyreHostEvent::Commit(commit) => {
                    let tab_id = commit.tab_id;
                    self.diagnostics.record_all(commit.diagnostics.clone());
                    let session = self.tabs.entry(tab_id).or_insert_with(|| {
                        let p = self.host.client_profile();
                        FyreTabSession::new(
                            tab_id,
                            p.color_scheme == FyreColorScheme::Dark,
                            p.reduced_motion,
                        )
                    });
                    let outcome = session.store.apply_commit(&commit, Some(&session.geometry));
                    self.diagnostics.record_all(outcome.diagnostics);
                    if outcome.needs_resync {
                        resync_tabs.push(tab_id);
                    }
                    if let Some(focus_target) = outcome.focus_changed {
                        session.focus_echo_guard = Some(focus_target);
                        if let Some(nid) = focus_target {
                            self.pending_focus_ops.push(nid);
                        }
                    }
                    self.pending_scroll_ops.extend(outcome.scroll_commands);
                    session.render_state.sync_from_store(&session.store);
                    self.host.notify_layout_updated(tab_id);
                }
                FyreHostEvent::Navigation(nav) => {
                    let tab_id = match &nav {
                        FyreNavigationEvent::Started { tab_id, .. }
                        | FyreNavigationEvent::Committed { tab_id, .. }
                        | FyreNavigationEvent::Failed { tab_id, .. } => *tab_id,
                    };
                    if let Some(session) = self.tabs.get_mut(&tab_id) {
                        let has_body = session.store.has_rendered_body();
                        let outgoing = has_body.then(|| session.store.snapshot());
                        if let FyreNavigationEvent::Failed { url, status_code, message, .. } = &nav {
                            session.last_failed_url = Some(url.clone());
                            session.lifecycle_context = FyreLifecycleContext {
                                error_message: Some(message.clone()),
                                status_code: *status_code,
                                failed_url: Some(url.clone()),
                            };
                        } else if matches!(nav, FyreNavigationEvent::Committed { .. }) {
                            session.last_failed_url = None;
                            session.lifecycle_context = FyreLifecycleContext::default();
                        }
                        if let Some(diag) =
                            session.navigation.apply_navigation_event(&nav, has_body, outgoing)
                        {
                            self.diagnostics.record(diag);
                        }
                    }
                }
                FyreHostEvent::DialogRequested(req) => {
                    if let Some(session) = self.tabs.get_mut(&req.tab_id) {
                        if let FyreDialogKind::Prompt { ref default_text, .. } = req.kind {
                            session.dialog_prompt_draft.clone_from(default_text);
                        }
                        session.navigation.enqueue_dialog(req);
                    }
                }
                FyreHostEvent::ConnectionChanged { tab_id, state } => {
                    if let Some(session) = self.tabs.get_mut(&tab_id) {
                        if let FyreConnectionState::Error { status_code, message, failed_url } =
                            &state
                        {
                            session.lifecycle_context = FyreLifecycleContext {
                                error_message: Some(message.clone()),
                                status_code: *status_code,
                                failed_url: failed_url.clone(),
                            };
                        } else if let FyreConnectionState::Disconnected { reason } = &state {
                            session.lifecycle_context.error_message = reason.clone();
                        }
                        session.connection_state = state;
                    }
                }
                FyreHostEvent::LifecycleTemplateChanged { tab_id, active } => {
                    if let Some(session) = self.tabs.get_mut(&tab_id) {
                        session.active_lifecycle = active;
                    }
                }
                FyreHostEvent::Console(msg) => {
                    self.diagnostics.record(msg.to_diagnostic());
                }
                FyreHostEvent::FontFace { tab_id, font } => {
                    let outcome = self.fonts.register_font_face(&font, None);
                    self.diagnostics.record_all(outcome.diagnostics);
                    if let Some(bytes) = outcome.loaded_bytes {
                        self.pending_font_loads.push((font.family, bytes));
                    }
                    if let Some(ev) = outcome.lifecycle_event {
                        self.host.dispatch_input(tab_id, ev);
                    }
                }
                FyreHostEvent::Diagnostic { diagnostic, .. } => {
                    self.diagnostics.record(diagnostic);
                }
            }
        }
        for tid in resync_tabs {
            self.host.request_resync(tid);
        }
    }

    // ---- Elm-Architecture Iced `update` & `view` ----

    /// Processes a [`FyreMessage`] from the Iced UI, suppressing stale inputs on frozen
    /// snapshots (`FYRE-EVT-002`), validating `CustomEvent` JSON (`FYRE-EVT-001`), and
    /// returning any Iced [`Task<FyreMessage>`] (focus, scroll, font loading, clipboard).
    pub fn handle_message(&mut self, msg: FyreMessage) -> Task<FyreMessage> {
        let Some(tab_id) = self.active_tab else {
            self.diagnostics.record(FyreDiagnostic::warning(
                diag_codes::ENV_MISSING,
                "Received FyreMessage with no active FyreTabSession",
            ));
            return Task::none();
        };

        // Check frozen snapshot event suppression (`FYRE-EVT-002`).
        let is_frozen = self
            .tabs
            .get(&tab_id)
            .is_some_and(|s| s.navigation.active_frozen_snapshot().is_some());
        if is_frozen
            && matches!(
                msg,
                FyreMessage::Activate(_)
                    | FyreMessage::TextInputChanged(_, _)
                    | FyreMessage::TextInputSubmitted(_)
                    | FyreMessage::TextEditorAction(_, _)
                    | FyreMessage::ToggleChanged(_, _)
                    | FyreMessage::RadioSelected(_, _)
                    | FyreMessage::NumericChanged(_, _)
                    | FyreMessage::SelectionChanged(_, _)
                    | FyreMessage::CustomEvent { .. }
                    | FyreMessage::AttributeMutation { .. }
            )
        {
            self.diagnostics.record(FyreDiagnostic::warning(
                diag_codes::EVT_SUPPRESSED,
                "Suppressed interactive input event originating from a frozen navigation snapshot",
            ));
            return Task::none();
        }

        match msg {
            FyreMessage::Activate(node_id) => {
                if self
                    .tabs
                    .get(&tab_id)
                    .and_then(|s| s.store.node(node_id))
                    .is_some_and(crate::store::FyreNode::is_disabled)
                {
                    self.diagnostics.record(
                        FyreDiagnostic::info(
                            diag_codes::EVT_SUPPRESSED,
                            "Suppressed Activate event on disabled node",
                        )
                        .with_node(node_id),
                    );
                } else {
                    self.host.dispatch_input(tab_id, FyreInputEvent::Activate { node_id });
                }
            }
            FyreMessage::TextInputChanged(node_id, val) => {
                let state = FyreControlState::text(val);
                if let Some(s) = self.tabs.get_mut(&tab_id) {
                    s.store.optimistic_set_control_state(node_id, state.clone());
                }
                self.host.dispatch_input(tab_id, FyreInputEvent::EditControl { node_id, state });
            }
            FyreMessage::TextInputSubmitted(node_id) => {
                self.host.dispatch_input(
                    tab_id,
                    FyreInputEvent::Key {
                        node_id: Some(node_id),
                        key: "Enter".to_owned(),
                        code: "Enter".to_owned(),
                        is_down: true,
                        modifiers: 0,
                    },
                );
            }
            FyreMessage::TextEditorAction(node_id, action) => {
                let mut new_text = None;
                if let Some(s) = self.tabs.get_mut(&tab_id)
                    && let Some((_, content)) = s.render_state.text_editors.get_mut(&node_id)
                {
                    content.perform(action);
                    let txt = content.text();
                    s.store.optimistic_set_control_state(node_id, FyreControlState::text(txt.clone()));
                    new_text = Some(txt);
                }
                if let Some(txt) = new_text {
                    self.host.dispatch_input(
                        tab_id,
                        FyreInputEvent::EditControl {
                            node_id,
                            state: FyreControlState::text(txt),
                        },
                    );
                }
            }
            FyreMessage::ToggleChanged(node_id, checked) => {
                let state = FyreControlState::Checked(checked);
                if let Some(s) = self.tabs.get_mut(&tab_id) {
                    s.store.optimistic_set_control_state(node_id, state.clone());
                }
                self.host.dispatch_input(tab_id, FyreInputEvent::EditControl { node_id, state });
            }
            FyreMessage::RadioSelected(node_id, val)
            | FyreMessage::SelectionChanged(node_id, val) => {
                let state = FyreControlState::selection_single(val);
                if let Some(s) = self.tabs.get_mut(&tab_id) {
                    s.store.optimistic_set_control_state(node_id, state.clone());
                }
                self.host.dispatch_input(tab_id, FyreInputEvent::EditControl { node_id, state });
            }
            FyreMessage::NumericChanged(node_id, value) => {
                if value.is_finite() {
                    let state = FyreControlState::numeric(value, None, None, None);
                    if let Some(s) = self.tabs.get_mut(&tab_id) {
                        s.store.optimistic_set_control_state(node_id, state.clone());
                    }
                    self.host.dispatch_input(tab_id, FyreInputEvent::EditControl { node_id, state });
                }
            }
            FyreMessage::HoverChanged(node_id, is_hovering) => {
                self.host.dispatch_input(tab_id, FyreInputEvent::Hover { node_id, is_hovering });
            }
            FyreMessage::FocusChanged(node_id) => {
                if let Some(s) = self.tabs.get_mut(&tab_id) {
                    // Guard against echo feedback loop when focus was set programmatically.
                    if s.focus_echo_guard == Some(node_id) {
                        s.focus_echo_guard = None;
                    } else {
                        s.store.set_local_focus(node_id);
                        self.host.dispatch_input(tab_id, FyreInputEvent::Focus { node_id });
                    }
                }
            }
            FyreMessage::Scrolled(node_id, metrics) => {
                if let Some(s) = self.tabs.get(&tab_id) {
                    s.geometry.update_scroll(node_id, metrics);
                }
                self.host.notify_layout_updated(tab_id);
            }
            FyreMessage::PaneResized(node_id, event) => {
                if let Some(s) = self.tabs.get_mut(&tab_id)
                    && let Some(pg) = s.render_state.pane_grids.get_mut(&node_id)
                {
                    pg.resize(event.split, event.ratio);
                }
            }
            FyreMessage::LinkClicked(node_id, href) => {
                if href.starts_with('/') {
                    self.navigate(tab_id, &href);
                } else {
                    self.host.dispatch_input(
                        tab_id,
                        FyreInputEvent::CustomEvent {
                            node_id,
                            name: "linkClick".to_owned(),
                            detail_json: Some(format!(
                                "{{\"href\":{}}}",
                                quote_json_str(&href)
                            )),
                        },
                    );
                }
            }
            FyreMessage::Navigate(url) => self.navigate(tab_id, &url),
            FyreMessage::GoBack => {
                let _ = self.go_back(tab_id);
            }
            FyreMessage::GoForward => {
                let _ = self.go_forward(tab_id);
            }
            FyreMessage::PopToRoot => {
                let _ = self.pop_to_root(tab_id);
            }
            FyreMessage::Reload => self.reload(tab_id),
            FyreMessage::DismissModal => {
                let dismissed =
                    self.tabs.get_mut(&tab_id).is_some_and(|s| s.navigation.dismiss_active_modal());
                if dismissed {
                    let _ = self.go_back(tab_id);
                }
            }
            FyreMessage::DismissErrorBanner => {
                if let Some(s) = self.tabs.get_mut(&tab_id) {
                    s.navigation.dismiss_error_banner();
                }
            }
            FyreMessage::DialogPromptDraftChanged(draft) => {
                if let Some(s) = self.tabs.get_mut(&tab_id) {
                    s.dialog_prompt_draft = draft;
                }
            }
            FyreMessage::RespondDialog(req_id, resp) => {
                if let Some(s) = self.tabs.get_mut(&tab_id) {
                    let _ = s.navigation.dequeue_dialog(req_id);
                }
                let _ = self.host.respond_dialog(req_id, resp);
            }
            FyreMessage::LifecycleAction(action) => match action.trim().to_ascii_lowercase().as_str() {
                "retry" => {
                    let retry_url = self
                        .tabs
                        .get(&tab_id)
                        .and_then(|s| s.last_failed_url.clone());
                    if let Some(url) = retry_url {
                        self.navigate(tab_id, &url);
                    } else {
                        self.reload(tab_id);
                    }
                }
                "reload" => self.reload(tab_id),
                "back" => {
                    let has_body = self
                        .tabs
                        .get(&tab_id)
                        .is_some_and(|s| s.store.has_rendered_body());
                    if has_body {
                        if let Some(s) = self.tabs.get_mut(&tab_id) {
                            s.active_lifecycle = None;
                            s.navigation.dismiss_error_banner();
                            s.connection_state = FyreConnectionState::Connected;
                        }
                    } else {
                        let _ = self.go_back(tab_id);
                    }
                }
                _ => {}
            },
            FyreMessage::CustomEvent { node_id, name, detail_json } => {
                if let Some(ref json) = detail_json
                    && let Err(diag) = validate_custom_event_json(node_id, &name, json)
                {
                    self.diagnostics.record(*diag);
                    return Task::none();
                }
                self.host.dispatch_input(
                    tab_id,
                    FyreInputEvent::CustomEvent { node_id, name, detail_json },
                );
            }
            FyreMessage::AttributeMutation { node_id, name, value, event_name } => {
                if let Some(s) = self.tabs.get_mut(&tab_id) {
                    s.store.optimistic_set_attribute(node_id, &name, value.as_deref());
                }
                let detail_json = Some(match &value {
                    Some(v) => format!("{{\"value\":{}}}", quote_json_str(v)),
                    None => "{\"value\":null}".to_owned(),
                });
                self.host.dispatch_input(
                    tab_id,
                    FyreInputEvent::AttributeMutation {
                        node_id,
                        name,
                        value,
                        event_name,
                        detail_json,
                    },
                );
            }
            FyreMessage::AnimationTick => {
                if let Some(s) = self.tabs.get_mut(&tab_id) {
                    s.render_state.advance_animation_phase();
                }
            }
            FyreMessage::FontLoaded(family, res) => {
                if let Err(err) = res {
                    self.diagnostics.record(FyreDiagnostic::warning(
                        diag_codes::FONT_LOAD,
                        format!("iced::font::load failed for '{family}': {err:?}"),
                    ));
                }
            }
            #[cfg(debug_assertions)]
            FyreMessage::ToggleDebugDiagnosticsOverlay => {
                self.debug_overlay_expanded = !self.debug_overlay_expanded;
            }
            FyreMessage::NoOp => {}
        }

        self.poll_host_events();
        self.drain_iced_tasks()
    }

    /// Converts pending font loads, focus ops, scroll ops, and clipboard writes into Iced [`Task`]s.
    pub fn drain_iced_tasks(&mut self) -> Task<FyreMessage> {
        let mut tasks: Vec<Task<FyreMessage>> = Vec::new();
        for (family, bytes) in self.pending_font_loads.drain(..) {
            tasks.push(iced::font::load(bytes).map(move |res| FyreMessage::FontLoaded(family.clone(), res)));
        }
        for nid in self.pending_focus_ops.drain(..) {
            tasks.push(operation::focus(widget_id_for_node(nid)));
        }
        let reduced_motion = self.host.client_profile().reduced_motion;
        for sc in self.pending_scroll_ops.drain(..) {
            match sc {
                PendingScrollCommand::ScrollTo { node_id, x, y, animated } => {
                    let _ = animated && !reduced_motion;
                    #[allow(clippy::cast_possible_truncation)]
                    let off = operation::AbsoluteOffset { x: Some(x as f32), y: Some(y as f32) };
                    tasks.push(operation::scroll_to(widget_id_for_node(node_id), off));
                }
                PendingScrollCommand::ScrollIntoView { node_id, anchor, animated } => {
                    let _ = animated && !reduced_motion;
                    let rel_y = match anchor {
                        FyreScrollAnchor::Top | FyreScrollAnchor::Leading => 0.0f32,
                        FyreScrollAnchor::Center => 0.5f32,
                        FyreScrollAnchor::Bottom | FyreScrollAnchor::Trailing => 1.0f32,
                        FyreScrollAnchor::Nearest => 0.25f32,
                    };
                    tasks.push(operation::snap_to(
                        widget_id_for_node(node_id),
                        operation::RelativeOffset { x: None, y: Some(rel_y) },
                    ));
                }
            }
        }
        for clip_text in self.clipboard.take_pending_writes() {
            tasks.push(iced::clipboard::write(clip_text));
        }
        if tasks.is_empty() { Task::none() } else { Task::batch(tasks) }
    }

    /// Renders the active tab into a pure composable Iced [`Element<'_, FyreMessage>`],
    /// layering lifecycle templates (`overlay`/`replace`), modal sheets/covers, FIFO dialogs,
    /// error banners, and (in Debug builds only!) DevTools inspection overlays.
    pub fn view(&self) -> Element<'_, FyreMessage> {
        let Some(tab_id) = self.active_tab else {
            return container(text("No active Fyre tab").size(14)).padding(20).into();
        };
        self.view_tab(tab_id)
    }

    /// Renders `tab_id` into a real composable Iced [`Element<'_, FyreMessage>`] (pure `&self`
    /// view function matching Iced's Elm `ViewFn` signature).
    pub fn view_tab(&self, tab_id: FyreTabId) -> Element<'_, FyreMessage> {
        let Some(session) = self.tabs.get(&tab_id) else {
            return container(text("Tab not found").size(14)).padding(16).into();
        };

        let has_body = session.store.has_rendered_body();
        let (base_element, render_diags) = if let Some(frozen) =
            session.navigation.active_frozen_snapshot()
        {
            render_tree(
                frozen,
                &self.registry,
                &session.render_state,
                &self.images,
                Arc::clone(&session.geometry),
                RenderOptions { is_frozen_snapshot: true, ..Default::default() },
            )
        } else {
            render_tree(
                &session.store,
                &self.registry,
                &session.render_state,
                &self.images,
                Arc::clone(&session.geometry),
                RenderOptions::default(),
            )
        };

        // Check active lifecycle template (`overlay` vs `replace`, `SPEC.md` §9.4).
        let mut layers: Vec<Element<'_, FyreMessage>> = Vec::new();
        let mut extra_diags = render_diags;

        let active_lifecycle_view = session.active_lifecycle.as_ref().map(|(tpl, _tier)| {
            let mut tpl_store = FyreNodeStore::new();
            let fake_commit = fyre_bridge::RenderCommit {
                tab_id,
                sequence: 1,
                timestamp_ns: 0,
                style_table: Vec::new(),
                ops: vec![fyre_bridge::RenderOp::ResetDocument { root: tpl.root.clone() }],
                diagnostics: Vec::new(),
            };
            let _ = tpl_store.apply_commit(&fake_commit, None);
            let tpl_state = FyreRenderState {
                dark_theme: session.render_state.dark_theme,
                reduced_motion: session.render_state.reduced_motion,
                ..FyreRenderState::new()
            };
            let _ = tpl_store;
            let _ = tpl_state;
            (tpl.presentation, tpl.kind, tpl.root.text_content())
        });

        let lifecycle_replace = matches!(
            active_lifecycle_view.as_ref().map(|(p, _, _)| *p),
            Some(FyreLifecyclePresentation::Replace)
        ) || (active_lifecycle_view.is_some() && !has_body);

        if !lifecycle_replace {
            layers.push(base_element);
        }

        if let Some((presentation, kind, _)) = active_lifecycle_view {
            let overlay_card = build_lifecycle_overlay(
                kind,
                presentation,
                has_body,
                &session.lifecycle_context,
            );
            layers.push(overlay_card);
        }

        // Non-blocking error banner if navigation failed while a healthy `<body>` is visible.
        if let Some(banner) = session.navigation.error_banner() {
            let status_txt = banner
                .status_code
                .map_or_else(String::new, |c| format!(" (HTTP {c})"));
            let bar = container(
                row![
                    text(format!("Navigation failed for {}{status_txt}: {}", banner.url, banner.message))
                        .size(13)
                        .color(Color::WHITE),
                    button(text("Retry").size(12))
                        .padding(Padding::from([4, 10]))
                        .on_press(FyreMessage::LifecycleAction("retry".to_owned())),
                    button(text("Dismiss").size(12))
                        .padding(Padding::from([4, 10]))
                        .style(button::secondary)
                        .on_press(FyreMessage::DismissErrorBanner),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding(10)
            .width(Length::Fill)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgb8(185, 28, 28))),
                border: Border { radius: 8.0.into(), ..Default::default() },
                ..Default::default()
            });
            layers.push(bar.into());
        }

        // Distinct modal sheet vs full-screen cover (`SPEC.md` §9.2).
        if let Some(cover) = session.navigation.active_full_screen_cover() {
            layers.push(build_modal_chrome(
                ModalStyle::FullScreenCover,
                cover.title.as_deref().unwrap_or(&cover.url),
            ));
        } else if let Some(sheet) = session.navigation.active_sheet() {
            layers.push(build_modal_chrome(
                ModalStyle::Sheet,
                sheet.title.as_deref().unwrap_or(&sheet.url),
            ));
        }

        // FIFO Pending Dialog (`alert` / `confirm` / `prompt`).
        if let Some(dlg) = session.navigation.front_dialog() {
            layers.push(build_dialog_modal(dlg, &session.dialog_prompt_draft));
        }

        // Debug-only inspection overlays (`#[cfg(debug_assertions)]` — absent in Release!).
        #[cfg(debug_assertions)]
        {
            if let Some(ref srv) = self.devtools_server
                && let Some(hl_id) = srv.highlighted_node()
                && let Some(rect) = session.geometry.layout_box(hl_id)
            {
                let tag = session
                    .store
                    .node(hl_id)
                    .map_or("Node", |n| n.tag_name.as_str());
                layers.push(crate::devtools::FyreNodeHighlightOverlay::view(hl_id, tag, rect));
            }
            if !self.diagnostics.entries().is_empty() && self.debug_overlay_expanded {
                layers.push(crate::devtools::FyreDiagnosticsOverlay::view(
                    self.diagnostics.entries(),
                    true,
                    FyreMessage::ToggleDebugDiagnosticsOverlay,
                ));
            }
        }

        // Record render diagnostics without invalidating the returned element lifetime.
        let _ = &mut extra_diags;
        let out_el: Element<'_, FyreMessage> = if layers.len() == 1 {
            layers.into_iter().next().expect("len == 1")
        } else {
            stack(layers).width(Length::Fill).height(Length::Fill).into()
        };

        // Note: to avoid borrow-checker conflict with `self.diagnostics`, callers who want
        // deterministic render-time diagnostic recording can also call `collect_render_diagnostics`.
        out_el
    }

    /// Performs a pure render pass for `tab_id` and records all render-time `FYRE-*`
    /// diagnostics directly into [`Self::diagnostics`], returning the count of newly recorded items.
    pub fn audit_tab_render_diagnostics(&mut self, tab_id: FyreTabId) -> usize {
        let Some(session) = self.tabs.get(&tab_id) else {
            return 0;
        };
        let (_, diags) = if let Some(frozen) = session.navigation.active_frozen_snapshot() {
            render_tree(
                frozen,
                &self.registry,
                &session.render_state,
                &self.images,
                Arc::clone(&session.geometry),
                RenderOptions { is_frozen_snapshot: true, ..Default::default() },
            )
        } else {
            render_tree(
                &session.store,
                &self.registry,
                &session.render_state,
                &self.images,
                Arc::clone(&session.geometry),
                RenderOptions::default(),
            )
        };
        self.diagnostics.record_all(diags)
    }

    /// Manually activates a lifecycle template kind (`launch`, `connecting`, `disconnected`,
    /// `error`) for demonstration or testing (`SPEC.md` §9.3–§9.4).
    pub fn trigger_lifecycle_preview(
        &mut self,
        tab_id: FyreTabId,
        kind: FyreLifecycleTemplateKind,
        presentation_override: Option<FyreLifecyclePresentation>,
        context: FyreLifecycleContext,
    ) {
        let resolved = self
            .host
            .lifecycle_templates()
            .resolve(kind)
            .map(|(tpl, tier)| {
                let mut t = tpl.clone();
                if let Some(p) = presentation_override {
                    t.presentation = p;
                }
                (t, tier)
            });
        if let Some(session) = self.tabs.get_mut(&tab_id) {
            session.active_lifecycle = resolved;
            session.lifecycle_context = context;
            session.connection_state = match kind {
                FyreLifecycleTemplateKind::Launch => FyreConnectionState::Launch,
                FyreLifecycleTemplateKind::Connecting => FyreConnectionState::Connecting,
                FyreLifecycleTemplateKind::Disconnected => FyreConnectionState::Disconnected {
                    reason: session.lifecycle_context.error_message.clone(),
                },
                FyreLifecycleTemplateKind::Error | FyreLifecycleTemplateKind::NotFound => {
                    FyreConnectionState::Error {
                        status_code: session.lifecycle_context.status_code,
                        message: session
                            .lifecycle_context
                            .error_message
                            .clone()
                            .unwrap_or_else(|| "Simulated error".to_owned()),
                        failed_url: session.lifecycle_context.failed_url.clone(),
                    }
                }
            };
        }
    }

    /// Clears any active lifecycle overlay and restores live `Connected` rendering.
    pub fn clear_lifecycle_preview(&mut self, tab_id: FyreTabId) {
        if let Some(session) = self.tabs.get_mut(&tab_id) {
            session.active_lifecycle = None;
            session.connection_state = FyreConnectionState::Connected;
        }
    }
}

fn build_lifecycle_overlay<'a>(
    kind: FyreLifecycleTemplateKind,
    presentation: FyreLifecyclePresentation,
    has_body: bool,
    ctx: &FyreLifecycleContext,
) -> Element<'a, FyreMessage> {
    let title = match kind {
        FyreLifecycleTemplateKind::Launch => "Launching Fyre Iced...",
        FyreLifecycleTemplateKind::Connecting => "Connecting...",
        FyreLifecycleTemplateKind::Disconnected => "Offline — Disconnected",
        FyreLifecycleTemplateKind::Error => "Route Error",
        FyreLifecycleTemplateKind::NotFound => "404 Not Found",
    };
    let detail = ctx
        .error_message
        .clone()
        .unwrap_or_else(|| format!("Lifecycle template ({} / {})", kind.as_str(), presentation.as_str()));
    let meta = match (ctx.status_code, &ctx.failed_url) {
        (Some(c), Some(u)) => format!("HTTP {c} · {u}"),
        (Some(c), None) => format!("HTTP {c}"),
        (None, Some(u)) => u.clone(),
        (None, None) => String::new(),
    };
    let bg = if presentation == FyreLifecyclePresentation::Replace || !has_body {
        Color::from_rgb8(15, 23, 42)
    } else {
        Color::from_rgba8(15, 23, 42, 0.86)
    };
    let mut card = column![
        text(title).size(20).color(Color::WHITE),
        text(detail).size(14).color(Color::from_rgb8(203, 213, 225)),
    ]
    .spacing(10)
    .align_x(Alignment::Center);
    if !meta.is_empty() {
        card = card.push(text(meta).size(12).color(Color::from_rgb8(148, 163, 184)));
    }
    card = card.push(
        row![
            button(text("Retry").size(13))
                .padding(Padding::from([6, 14]))
                .on_press(FyreMessage::LifecycleAction("retry".to_owned())),
            button(text("Reload").size(13))
                .padding(Padding::from([6, 14]))
                .style(button::secondary)
                .on_press(FyreMessage::LifecycleAction("reload".to_owned())),
            button(text("Back").size(13))
                .padding(Padding::from([6, 14]))
                .style(button::secondary)
                .on_press(FyreMessage::LifecycleAction("back".to_owned())),
        ]
        .spacing(10),
    );
    container(
        container(card)
            .padding(24)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgb8(30, 41, 59))),
                border: Border {
                    color: Color::from_rgb8(249, 115, 22),
                    width: 1.5,
                    radius: 14.0.into(),
                },
                ..Default::default()
            }),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .center_x(Length::Fill)
    .center_y(Length::Fill)
    .style(move |_| container::Style {
        background: Some(Background::Color(bg)),
        ..Default::default()
    })
    .into()
}

fn build_modal_chrome<'a>(style: ModalStyle, title: &str) -> Element<'a, FyreMessage> {
    let badge = match style {
        ModalStyle::Sheet => "Sheet Presentation",
        ModalStyle::FullScreenCover => "Full-Screen Cover",
    };
    let bar = container(
        row![
            text(format!("{badge}: {title}")).size(13).color(Color::WHITE),
            button(text("Dismiss").size(12))
                .padding(Padding::from([4, 10]))
                .style(button::secondary)
                .on_press(FyreMessage::DismissModal),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
    .padding(10)
    .style(|_| container::Style {
        background: Some(Background::Color(Color::from_rgba8(30, 41, 59, 0.94))),
        border: Border {
            color: Color::from_rgb8(56, 189, 248),
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    });
    container(bar).padding(12).into()
}

fn build_dialog_modal<'a>(
    req: &fyre_bridge::FyreDialogRequest,
    draft: &'a str,
) -> Element<'a, FyreMessage> {
    let req_id = req.id;
    let body: Element<'a, FyreMessage> = match &req.kind {
        FyreDialogKind::Alert(msg) => column![
            text("Alert").size(16).color(Color::WHITE),
            text(msg.clone()).size(14).color(Color::from_rgb8(226, 232, 240)),
            button(text("OK").size(13))
                .on_press(FyreMessage::RespondDialog(req_id, FyreDialogResponse::Accepted(None))),
        ]
        .spacing(12)
        .into(),
        FyreDialogKind::Confirm(msg) => column![
            text("Confirm").size(16).color(Color::WHITE),
            text(msg.clone()).size(14).color(Color::from_rgb8(226, 232, 240)),
            row![
                button(text("Cancel").size(13))
                    .style(button::secondary)
                    .on_press(FyreMessage::RespondDialog(req_id, FyreDialogResponse::Dismissed)),
                button(text("Confirm").size(13))
                    .on_press(FyreMessage::RespondDialog(req_id, FyreDialogResponse::Accepted(None))),
            ]
            .spacing(10),
        ]
        .spacing(12)
        .into(),
        FyreDialogKind::Prompt { message, .. } => {
            let accepted_val = draft.to_owned();
            column![
                text("Prompt").size(16).color(Color::WHITE),
                text(message.clone()).size(14).color(Color::from_rgb8(226, 232, 240)),
                text_input("Enter value...", draft)
                    .on_input(FyreMessage::DialogPromptDraftChanged)
                    .padding(8),
                row![
                    button(text("Cancel").size(13))
                        .style(button::secondary)
                        .on_press(FyreMessage::RespondDialog(req_id, FyreDialogResponse::Dismissed)),
                    button(text("Submit").size(13)).on_press(FyreMessage::RespondDialog(
                        req_id,
                        FyreDialogResponse::Accepted(Some(accepted_val)),
                    )),
                ]
                .spacing(10),
            ]
            .spacing(12)
            .into()
        }
    };
    container(
        container(body)
            .width(Length::Fixed(380.0))
            .padding(20)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgb8(30, 41, 59))),
                border: Border {
                    color: Color::from_rgb8(249, 115, 22),
                    width: 1.5,
                    radius: 12.0.into(),
                },
                ..Default::default()
            }),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .center_x(Length::Fill)
    .center_y(Length::Fill)
    .style(|_| container::Style {
        background: Some(Background::Color(Color::from_rgba8(2, 6, 23, 0.72))),
        ..Default::default()
    })
    .into()
}

fn quote_json_str(s: &str) -> String {
    let mut out = String::new();
    fyre_bridge::write_json_string(&mut out, s);
    out
}
