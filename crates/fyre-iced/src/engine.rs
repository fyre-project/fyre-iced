//! Core Layer-2 Fyre runtime: [`FyreEngine`], [`FyreTabSession`], and [`FyreReachabilityMonitor`]
//! (`SPEC.md` §3, §4, §8, §9, §10, §11).
//!
//! Strictly unidirectional (`SPEC.md` §4.2): all control edits and modifier dismissals dispatch
//! upward `FyreInputEvent::EditControl` (with monotonic `edit_revision`) or `CustomEvent` —
//! never mutating DOM attributes locally. Debug-only DevTools/MCP APIs are strictly gated
//! behind `#[cfg(all(debug_assertions, not(doctest)))]` and completely stripped from Release binaries.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use fyre_bridge::{
    CRANE_MOCK_ERR_INTERNAL, FyreCapabilityProvider, FyreClientProfile, FyreColorScheme,
    FyreConnectionState, FyreControlState, FyreCssEnv, FyreDeepLinkRouter, FyreDiagnostic,
    FyreDiagnosticLog, FyreDialectManifest, FyreDialogKind, FyreDialogResponse,
    FyreElementDefinitionSpec, FyreFontFacePayload, FyreHost, FyreHostEvent, FyreInputEvent,
    FyreLifecyclePresentation, FyreLifecycleTemplate, FyreLifecycleTemplateKind,
    FyreLifecycleTemplateTier, FyreMemoryPressureLevel, FyreNavigationEvent, FyreNodeId,
    FyreNodeKind, FyrePresentationHint, FyreReachabilityState, FyreScrollAnchor, FyreTabId,
    FyreUserPreferences, FyreViewportMetrics, GeometrySnapshot, LocalVmlMockHost, UrlContext,
    diag_codes, sanitize_url, validate_custom_event_json,
};
#[cfg(all(debug_assertions, not(doctest)))]
use fyre_bridge::{FyreDevToolsInfo, FyreDevToolsOptions};
use iced::widget::{
    button, column, container, opaque, operation, row, rule, scrollable, space, stack, text,
    text_input,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, Shadow, Task, Vector};

use crate::capabilities::{
    IcedClipboardCapability, IcedFilePickerCapability, IcedHapticsCapability, IcedShareCapability,
};
use crate::media::{
    AsyncImagePhase, FyreFontRegistry, FyreImageLoader, MAX_FONT_BYTES, MAX_IMAGE_BYTES,
};
use crate::message::{FyreLifecycleContext, FyreMessage};
use crate::navigation::{FyreWindowCoordinator, NavigationCoordinator};
use crate::registry::{
    CustomViewBuilder, FyreElementRegistry, NativeFunctionHandler, ThrowingCustomViewBuilder,
};
use crate::renderer::{
    FyreRenderState, RenderOptions, VirtualWindow, render_tree_detailed, widget_id_for_node,
};
use crate::safe_attrs::FyreAccessibilityTree;
use crate::store::{FyreNodeExt, FyreNodeStore, PendingScrollCommand};
use crate::style::{CustomModifierHandler, ModifierContext};

/// Hard cap on concurrent background media/font fetch worker threads.
const MAX_MEDIA_FETCH_WORKERS: usize = 8;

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
    pub css_env: FyreCssEnv,
    pub connection_state: FyreConnectionState,
    pub active_lifecycle: Option<(FyreLifecycleTemplate, FyreLifecycleTemplateTier)>,
    pub lifecycle_store: Option<FyreNodeStore>,
    pub lifecycle_render_state: FyreRenderState,
    pub lifecycle_context: FyreLifecycleContext,
    pub render_state: FyreRenderState,
    pub last_failed_url: Option<String>,
    pub dialog_prompt_draft: String,
    awaiting_resync: bool,
    last_render_diagnostics: Mutex<Vec<FyreDiagnostic>>,
    last_accessibility: Mutex<FyreAccessibilityTree>,
    last_virtual_windows: Mutex<HashMap<FyreNodeId, VirtualWindow>>,
    focus_echo_guard: Option<Option<FyreNodeId>>,
}

impl FyreTabSession {
    #[must_use]
    pub fn new(tab_id: FyreTabId, dark_theme: bool, reduced_motion: bool) -> Self {
        let mut render_state = FyreRenderState::new();
        render_state.dark_theme = dark_theme;
        render_state.reduced_motion = reduced_motion;
        let mut lifecycle_render_state = FyreRenderState::new();
        lifecycle_render_state.dark_theme = dark_theme;
        lifecycle_render_state.reduced_motion = reduced_motion;
        Self {
            tab_id,
            store: FyreNodeStore::new(),
            navigation: NavigationCoordinator::new(),
            geometry: Arc::new(GeometrySnapshot::new()),
            css_env: FyreCssEnv::default(),
            connection_state: FyreConnectionState::Launch,
            active_lifecycle: None,
            lifecycle_store: None,
            lifecycle_render_state,
            lifecycle_context: FyreLifecycleContext::default(),
            render_state,
            last_failed_url: None,
            dialog_prompt_draft: String::new(),
            awaiting_resync: false,
            last_render_diagnostics: Mutex::new(Vec::new()),
            last_accessibility: Mutex::new(FyreAccessibilityTree::new()),
            last_virtual_windows: Mutex::new(HashMap::new()),
            focus_echo_guard: None,
        }
    }

    /// Updates the active `<head>` / tiered lifecycle template and builds its cached
    /// [`FyreNodeStore`] + [`FyreRenderState`] so `view_tab()` renders the real VML template tree.
    pub fn set_active_lifecycle(
        &mut self,
        active: Option<(FyreLifecycleTemplate, FyreLifecycleTemplateTier)>,
    ) {
        if let Some((ref tpl, _)) = active {
            let mut tpl_store = FyreNodeStore::new();
            let commit = fyre_bridge::RenderCommit {
                tab_id: self.tab_id,
                sequence: 1,
                timestamp_ns: 0,
                style_table: Vec::new(),
                ops: vec![fyre_bridge::RenderOp::ReplaceRoot { root: tpl.root.clone() }],
                diagnostics: Vec::new(),
            };
            let _ = tpl_store.apply_commit(&commit, None);
            self.lifecycle_render_state.dark_theme = self.render_state.dark_theme;
            self.lifecycle_render_state.reduced_motion = self.render_state.reduced_motion;
            self.lifecycle_render_state.sync_from_store(&tpl_store);
            self.lifecycle_store = Some(tpl_store);
        } else {
            self.lifecycle_store = None;
        }
        self.active_lifecycle = active;
    }

    /// Returns render-time diagnostics captured during the most recent `view_tab()` pass.
    #[must_use]
    pub fn last_render_diagnostics(&self) -> Vec<FyreDiagnostic> {
        self.last_render_diagnostics
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Returns the 14-attribute [`FyreAccessibilityTree`] captured during the most recent render pass.
    #[must_use]
    pub fn last_accessibility_tree(&self) -> FyreAccessibilityTree {
        self.last_accessibility
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// Returns viewport virtualization metrics captured during the most recent render pass.
    #[must_use]
    pub fn last_virtual_windows(&self) -> HashMap<FyreNodeId, VirtualWindow> {
        self.last_virtual_windows
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

#[cfg(all(debug_assertions, not(doctest)))]
#[derive(Default)]
struct DevToolsInspectSnapshot {
    active_tab_id: Option<FyreTabId>,
    root_node_id: Option<FyreNodeId>,
    tree_json: String,
    accessibility_json: String,
    diagnostics_json: String,
    geometry: Option<Arc<GeometrySnapshot>>,
    node_ids: Vec<FyreNodeId>,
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
    haptics: Arc<IcedHapticsCapability>,
    fonts: FyreFontRegistry,
    images: FyreImageLoader,
    reachability: FyreReachabilityMonitor,
    deep_links: FyreDeepLinkRouter,
    windows: FyreWindowCoordinator,
    diagnostics: FyreDiagnosticLog,
    tabs: BTreeMap<FyreTabId, FyreTabSession>,
    active_tab: Option<FyreTabId>,
    pending_font_loads: Vec<(String, Cow<'static, [u8]>)>,
    pending_font_fetches: Vec<(FyreTabId, FyreFontFacePayload)>,
    pending_focus_ops: Vec<FyreNodeId>,
    pending_scroll_ops: Vec<PendingScrollCommand>,
    active_fetch_workers: Arc<AtomicUsize>,
    #[cfg(all(debug_assertions, not(doctest)))]
    devtools_server: Option<crate::devtools::DevToolsServer>,
    #[cfg(all(debug_assertions, not(doctest)))]
    devtools_inspect: Arc<Mutex<DevToolsInspectSnapshot>>,
    #[cfg(all(debug_assertions, not(doctest)))]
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
        let haptics = Arc::new(IcedHapticsCapability::new());
        let _ = registry.register_capability(clipboard.clone());
        let _ = registry.register_capability(file_picker.clone());
        let _ = registry.register_capability(share.clone());
        let _ = registry.register_capability(haptics.clone());

        Self {
            host,
            events_rx,
            started: false,
            registry,
            clipboard,
            file_picker,
            share,
            haptics,
            fonts: FyreFontRegistry::new(),
            images: FyreImageLoader::default(),
            reachability: FyreReachabilityMonitor::new(),
            deep_links: FyreDeepLinkRouter::default(),
            windows: FyreWindowCoordinator::new(),
            diagnostics: FyreDiagnosticLog::new(),
            tabs: BTreeMap::new(),
            active_tab: None,
            pending_font_loads: Vec::new(),
            pending_font_fetches: Vec::new(),
            pending_focus_ops: Vec::new(),
            pending_scroll_ops: Vec::new(),
            active_fetch_workers: Arc::new(AtomicUsize::new(0)),
            #[cfg(all(debug_assertions, not(doctest)))]
            devtools_server: None,
            #[cfg(all(debug_assertions, not(doctest)))]
            devtools_inspect: Arc::new(Mutex::new(DevToolsInspectSnapshot {
                active_tab_id: None,
                root_node_id: None,
                tree_json: "null".to_owned(),
                accessibility_json: "{\"nodeCount\":0,\"excludedHiddenCount\":0,\"nodes\":[]}"
                    .to_owned(),
                diagnostics_json: "[]".to_owned(),
                geometry: None,
                node_ids: Vec::new(),
            })),
            #[cfg(all(debug_assertions, not(doctest)))]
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
        if !self.host.start() {
            return Err(CRANE_MOCK_ERR_INTERNAL);
        }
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
        #[cfg(all(debug_assertions, not(doctest)))]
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
    pub fn haptics(&self) -> &Arc<IcedHapticsCapability> {
        &self.haptics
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

    /// Returns the most recently built 14-attribute [`FyreAccessibilityTree`] for `tab_id`.
    #[must_use]
    pub fn accessibility_tree(&self, tab_id: FyreTabId) -> Option<FyreAccessibilityTree> {
        self.tabs.get(&tab_id).map(FyreTabSession::last_accessibility_tree)
    }

    /// Returns the most recently computed viewport [`VirtualWindow`] telemetry for `tab_id`.
    #[must_use]
    pub fn virtualization_stats(&self, tab_id: FyreTabId) -> HashMap<FyreNodeId, VirtualWindow> {
        self.tabs
            .get(&tab_id)
            .map(FyreTabSession::last_virtual_windows)
            .unwrap_or_default()
    }

    /// Returns `true` when the active tab contains mounted animated widgets.
    #[must_use]
    pub fn has_active_animations(&self) -> bool {
        self.active_session().is_some_and(|s| {
            s.render_state.has_active_animations
                || (s.lifecycle_store.is_some() && s.lifecycle_render_state.has_active_animations)
        })
    }

    /// Returns merged host + most-recent render diagnostics (deduplicated) for live telemetry.
    #[must_use]
    pub fn live_diagnostics(&self) -> Vec<FyreDiagnostic> {
        let mut combined: Vec<FyreDiagnostic> = self.diagnostics.entries().to_vec();
        if let Some(session) = self.active_session() {
            for d in session.last_render_diagnostics() {
                if !combined.iter().any(|existing| {
                    existing.code == d.code
                        && existing.node_id == d.node_id
                        && existing.message == d.message
                }) {
                    combined.push(d);
                }
            }
        }
        combined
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
        let initial_env = session.css_env;
        self.tabs.insert(tab_id, session);
        self.active_tab = Some(tab_id);
        self.host.set_css_env(tab_id, initial_env);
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

    /// Navigates `tab_id` to `url` after validating against [`UrlContext::Navigation`].
    pub fn navigate(&mut self, tab_id: FyreTabId, url: &str) {
        match sanitize_url(url, UrlContext::Navigation) {
            Ok(safe_url) => {
                self.host.navigate(tab_id, &safe_url);
                self.poll_host_events();
            }
            Err(err) => {
                self.diagnostics.record(err.to_diagnostic(url));
            }
        }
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
        let Ok(delta_isize) = isize::try_from(clamped) else {
            return false;
        };
        let moved = self.host.go_history(tab_id, delta_isize);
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
            session.render_state.clear_canvas_caches();
            session.lifecycle_render_state.dark_theme = dark;
            session.lifecycle_render_state.reduced_motion = reduced;
            session.lifecycle_render_state.clear_canvas_caches();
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
        let css_env = if let Some(session) = self.tabs.get(&tab_id) {
            session.geometry.update_viewport(metrics);
            session.css_env
        } else {
            FyreCssEnv::default()
        };
        self.host.set_viewport(tab_id, metrics);
        self.host.set_css_env(tab_id, css_env);
        self.host.notify_layout_updated(tab_id);
    }

    /// Updates physical TRBL CSS Environment Variables (`safe-area-inset-*`, `keyboard-inset-height`)
    /// and forwards them immediately to the Fyre host (`SPEC.md` §4.2).
    pub fn set_css_env(&mut self, tab_id: FyreTabId, env: FyreCssEnv) {
        if let Some(session) = self.tabs.get_mut(&tab_id) {
            session.css_env = env;
        }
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

    // ---- Debug-Only Hardened DevTools & MCP Server (`SPEC.md` §11.3–§11.4) ----
    // Completely absent from Release builds!

    /// Starts host-side DevTools metadata (`crane_mock_host_start_devtools`) and binds the
    /// hardened loopback-only, 256-bit Bearer-authenticated MCP JSON-RPC server (Debug ONLY).
    #[cfg(all(debug_assertions, not(doctest)))]
    pub fn start_devtools(
        &mut self,
        options: &FyreDevToolsOptions,
    ) -> Result<FyreDevToolsInfo, String> {
        if options.enabled
            && options.enable_mcp
            && let Err(err) =
                fyre_bridge::devtools_guard::validate_loopback_bind(&options.host, options.mcp_port)
        {
            let diag = err.to_diagnostic();
            let msg = diag.message.clone();
            self.diagnostics.record(diag);
            return Err(msg);
        }
        let info = self.host.start_devtools(options)?;
        if options.enabled && options.enable_mcp {
            self.sync_devtools_snapshot();
            let manifest_json = LocalVmlMockHost::dialect_manifest_to_json(
                &self.registry.build_dialect_manifest(),
            )
            .unwrap_or_else(|| "{}".to_owned());
            let cap_reg = self.registry.capability_registry().clone();
            let fn_hook = self.registry.build_native_function_hook();
            let inspect = Arc::clone(&self.devtools_inspect);
            let dispatcher: crate::devtools::McpToolDispatcher =
                Arc::new(move |method, params| match method {
                    "fyre.getManifest" => Ok(manifest_json.clone()),
                    "fyre.getTree" => Ok(inspect
                        .lock()
                        .map(|g| g.tree_json.clone())
                        .unwrap_or_else(|_| "null".to_owned())),
                    "fyre.getAccessibilityTree" => Ok(inspect
                        .lock()
                        .map(|g| g.accessibility_json.clone())
                        .unwrap_or_else(|_| {
                            "{\"nodeCount\":0,\"excludedHiddenCount\":0,\"nodes\":[]}".to_owned()
                        })),
                    "fyre.getGeometry" => {
                        let req_node_id = fyre_bridge::JsonValue::parse(params)
                            .ok()
                            .and_then(|v| v.get("nodeId").and_then(fyre_bridge::JsonValue::as_u64))
                            .map(FyreNodeId);
                        let guard = inspect
                            .lock()
                            .map_err(|_| "DevTools inspect lock poisoned".to_owned())?;
                        Ok(serialize_geometry_json(
                            guard.geometry.as_deref(),
                            &guard.node_ids,
                            req_node_id,
                        ))
                    }
                    "fyre.getDiagnostics" => Ok(inspect
                        .lock()
                        .map(|g| g.diagnostics_json.clone())
                        .unwrap_or_else(|_| "[]".to_owned())),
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
                        let guard = inspect
                            .lock()
                            .map_err(|_| "DevTools inspect lock poisoned".to_owned())?;
                        let tab_id = parsed
                            .get("tabId")
                            .and_then(fyre_bridge::JsonValue::as_u64)
                            .map(FyreTabId)
                            .or(guard.active_tab_id)
                            .ok_or_else(|| "No active Fyre tab for fyre.invokeFunction".to_owned())?;
                        let node_id = parsed
                            .get("nodeId")
                            .and_then(fyre_bridge::JsonValue::as_u64)
                            .map(FyreNodeId)
                            .or(guard.root_node_id)
                            .ok_or_else(|| {
                                "No active document root node for fyre.invokeFunction".to_owned()
                            })?;
                        drop(guard);
                        fn_hook(tab_id, node_id, name, &arg)
                    }
                    other => Err(format!("Unknown MCP tool '{other}'")),
                });
            match crate::devtools::DevToolsServer::start(&options.host, options.mcp_port, dispatcher)
            {
                Ok(srv) => {
                    self.devtools_server = Some(srv);
                }
                Err(diag) => {
                    let msg = diag.message.clone();
                    self.diagnostics.record(*diag);
                    return Err(msg);
                }
            }
        }
        Ok(info)
    }

    #[cfg(all(debug_assertions, not(doctest)))]
    #[must_use]
    pub fn devtools_mcp_port(&self) -> Option<u16> {
        self.devtools_server.as_ref().map(crate::devtools::DevToolsServer::port)
    }

    #[cfg(all(debug_assertions, not(doctest)))]
    #[must_use]
    pub fn devtools_bearer_token(&self) -> Option<&str> {
        self.devtools_server.as_ref().map(crate::devtools::DevToolsServer::bearer_token)
    }

    #[cfg(all(debug_assertions, not(doctest)))]
    #[must_use]
    pub fn devtools_bind_addr(&self) -> Option<std::net::SocketAddr> {
        self.devtools_server.as_ref().map(crate::devtools::DevToolsServer::bind_addr)
    }

    #[cfg(all(debug_assertions, not(doctest)))]
    fn sync_devtools_snapshot(&self) {
        let Ok(mut snap) = self.devtools_inspect.lock() else {
            return;
        };
        snap.active_tab_id = self.active_tab;
        if let Some(session) = self.active_session() {
            snap.root_node_id = session.store.root_id();
            snap.tree_json = serialize_store_tree_json(&session.store);
            snap.accessibility_json = session.last_accessibility_tree().to_json();
            snap.geometry = Some(Arc::clone(&session.geometry));
            snap.node_ids = session.store.pre_order_ids();
        } else {
            snap.root_node_id = None;
            snap.tree_json = "null".to_owned();
            snap.accessibility_json =
                "{\"nodeCount\":0,\"excludedHiddenCount\":0,\"nodes\":[]}".to_owned();
            snap.geometry = None;
            snap.node_ids.clear();
        }
        snap.diagnostics_json = serialize_diagnostics_json(&self.live_diagnostics());
    }

    #[cfg(all(debug_assertions, not(doctest)))]
    pub fn stop_devtools(&mut self) {
        if let Some(mut srv) = self.devtools_server.take() {
            srv.stop();
        }
        self.host.stop_devtools();
    }

    // ---- Host Event Pump ----

    /// Drains all pending FIFO host events and updates tab stores, navigation, dialogs, fonts,
    /// proactive remote image fetches, and diagnostics.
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
                    let outcome = if session.awaiting_resync
                        && matches!(
                            commit.ops.first(),
                            Some(fyre_bridge::RenderOp::ReplaceRoot { .. })
                        ) {
                        session.awaiting_resync = false;
                        session.store.apply_resync_commit(&commit, Some(&session.geometry))
                    } else {
                        session.store.apply_commit(&commit, Some(&session.geometry))
                    };
                    if outcome.applied
                        && matches!(
                            session.connection_state,
                            FyreConnectionState::Launch | FyreConnectionState::Connecting
                        )
                    {
                        session.connection_state = FyreConnectionState::Connected;
                    }
                    self.diagnostics.record_all(outcome.diagnostics);
                    if outcome.needs_resync {
                        session.awaiting_resync = true;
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

                    // Proactively enqueue sanitized remote `<Image>` / `<AsyncImage>` fetches so
                    // initial frames render `phase.empty` AND `drain_iced_tasks()` immediately
                    // launches background fetches!
                    if self.images.fetcher().is_some() {
                        for nid in session.store.pre_order_ids() {
                            if let Some(node) = session.store.node(nid)
                                && node.kind == FyreNodeKind::Element
                                && matches!(node.tag.as_str(), "Image" | "AsyncImage")
                                && let Some(src) = node.attr("src")
                                && !src.trim().is_empty()
                            {
                                let _ = self.images.queue_remote_fetch(src);
                            }
                        }
                    }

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
                            session.set_active_lifecycle(None);
                            session.connection_state = FyreConnectionState::Connected;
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
                        session.set_active_lifecycle(active);
                    }
                }
                FyreHostEvent::Console(msg) => {
                    self.diagnostics.record(msg.to_diagnostic());
                }
                FyreHostEvent::FontFace { tab_id, font } => {
                    let target_tab = if tab_id.0 != 0 {
                        tab_id
                    } else {
                        self.active_tab.unwrap_or(tab_id)
                    };
                    let originating_node = (font.node_id.0 != 0).then_some(font.node_id);
                    if FyreFontRegistry::needs_remote_fetch(&font) && self.fonts.fetcher().is_some()
                    {
                        if let Some(raw_url) = font.src_url.as_deref() {
                            match FyreFontRegistry::validate_font_url(raw_url) {
                                Ok(safe_url) => {
                                    let mut clean_font = font;
                                    clean_font.src_url = Some(safe_url);
                                    self.pending_font_fetches.push((target_tab, clean_font));
                                }
                                Err(err) => {
                                    let diag = FyreDiagnostic::warning(diag_codes::FONT_LOAD, err);
                                    let diag = if let Some(nid) = originating_node {
                                        diag.with_node(nid)
                                    } else {
                                        diag
                                    };
                                    self.diagnostics.record(diag);
                                    if let Some(nid) = originating_node {
                                        self.host.dispatch_input(
                                            target_tab,
                                            FyreInputEvent::CustomEvent {
                                                node_id: nid,
                                                name: "error".to_owned(),
                                                detail_json: Some(format!(
                                                    "{{\"family\":{}}}",
                                                    quote_json_str(&font.family)
                                                )),
                                            },
                                        );
                                    }
                                }
                            }
                        }
                    } else {
                        let outcome = self.fonts.register_font_face(&font, originating_node);
                        self.diagnostics.record_all(outcome.diagnostics);
                        if let Some(bytes) = outcome.loaded_bytes {
                            self.pending_font_loads.push((font.family, bytes));
                        }
                        if let Some(ev) = outcome.lifecycle_event {
                            self.host.dispatch_input(target_tab, ev);
                        }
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
        #[cfg(all(debug_assertions, not(doctest)))]
        if self.devtools_server.is_some() {
            self.sync_devtools_snapshot();
        }
    }

    // ---- Elm-Architecture Iced `update` & `view` ----

    /// Processes a [`FyreMessage`] from the Iced UI strictly unidirectionally, suppressing stale
    /// inputs on frozen snapshots (`FYRE-EVT-002`), validating `CustomEvent` JSON
    /// (`FYRE-EVT-001`), and returning any Iced [`Task<FyreMessage>`].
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
                if self.is_node_disabled(tab_id, node_id) {
                    self.record_disabled_suppression(node_id, "Activate");
                } else {
                    self.host.dispatch_input(tab_id, FyreInputEvent::Activate { node_id });
                }
            }
            FyreMessage::TextInputChanged(node_id, val) => {
                if self.is_node_disabled(tab_id, node_id) {
                    self.record_disabled_suppression(node_id, "TextInputChanged");
                } else {
                    let edit_revision = self
                        .tabs
                        .get_mut(&tab_id)
                        .map_or(1, |s| s.store.record_text_edit(node_id, val.clone(), None, None));
                    let state = FyreControlState::text(val);
                    self.host.dispatch_input(
                        tab_id,
                        FyreInputEvent::EditControl { node_id, state, edit_revision },
                    );
                }
            }
            FyreMessage::TextInputSubmitted(node_id) => {
                if self.is_node_disabled(tab_id, node_id) {
                    self.record_disabled_suppression(node_id, "TextInputSubmitted");
                } else {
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
            }
            FyreMessage::TextEditorAction(node_id, action) => {
                let is_edit = action.is_edit();
                if is_edit && self.is_node_disabled(tab_id, node_id) {
                    self.record_disabled_suppression(node_id, "TextEditorAction");
                } else {
                    let mut edited: Option<(String, u64)> = None;
                    if let Some(s) = self.tabs.get_mut(&tab_id)
                        && let Some((_, content)) = s.render_state.text_editors.get_mut(&node_id)
                    {
                        let before = if is_edit { Some(content.text()) } else { None };
                        content.perform(action);
                        if is_edit {
                            let after = content.text();
                            if before.as_deref() != Some(after.as_str()) {
                                let rev = s
                                    .store
                                    .record_text_edit(node_id, after.clone(), None, None);
                                edited = Some((after, rev));
                            }
                        }
                    }
                    // Only emit EditControl on text-mutating Action::Edit(...) actions,
                    // NEVER on cursor moves, arrow keys, clicks, or selections!
                    if let Some((txt, edit_revision)) = edited {
                        self.host.dispatch_input(
                            tab_id,
                            FyreInputEvent::EditControl {
                                node_id,
                                state: FyreControlState::text(txt),
                                edit_revision,
                            },
                        );
                    }
                }
            }
            FyreMessage::ToggleChanged(node_id, checked) => {
                if self.is_node_disabled(tab_id, node_id) {
                    self.record_disabled_suppression(node_id, "ToggleChanged");
                } else {
                    let edit_revision = self
                        .tabs
                        .get_mut(&tab_id)
                        .map_or(1, |s| s.store.next_edit_revision(node_id));
                    let state = FyreControlState::Checked(checked);
                    self.host.dispatch_input(
                        tab_id,
                        FyreInputEvent::EditControl { node_id, state, edit_revision },
                    );
                }
            }
            FyreMessage::RadioSelected(node_id, _val) => {
                if self.is_node_disabled(tab_id, node_id) {
                    self.record_disabled_suppression(node_id, "RadioSelected");
                } else {
                    let mut sibling_edits: Vec<(FyreNodeId, u64)> = Vec::new();
                    let selected_rev = if let Some(s) = self.tabs.get_mut(&tab_id) {
                        let group_key = s
                            .store
                            .node(node_id)
                            .and_then(|n| n.attr("group"))
                            .filter(|g| !g.trim().is_empty())
                            .map(str::to_owned);
                        let parent_id = s.store.node(node_id).and_then(|n| n.parent_id);

                        let mut to_deselect = Vec::new();
                        for cid in s.store.pre_order_ids() {
                            if cid == node_id {
                                continue;
                            }
                            let Some(other) = s.store.node(cid) else {
                                continue;
                            };
                            if other.kind != FyreNodeKind::Element || other.tag != "Radio" {
                                continue;
                            }
                            let same_group = if let Some(ref g) = group_key {
                                other.attr("group") == Some(g.as_str())
                            } else {
                                parent_id.is_some() && other.parent_id == parent_id
                            };
                            if same_group {
                                to_deselect.push(cid);
                            }
                        }
                        for sib_id in to_deselect {
                            let rev = s.store.next_edit_revision(sib_id);
                            sibling_edits.push((sib_id, rev));
                        }
                        s.store.next_edit_revision(node_id)
                    } else {
                        1
                    };

                    for (sib_id, edit_revision) in sibling_edits {
                        self.host.dispatch_input(
                            tab_id,
                            FyreInputEvent::EditControl {
                                node_id: sib_id,
                                state: FyreControlState::Checked(false),
                                edit_revision,
                            },
                        );
                    }
                    self.host.dispatch_input(
                        tab_id,
                        FyreInputEvent::EditControl {
                            node_id,
                            state: FyreControlState::Checked(true),
                            edit_revision: selected_rev,
                        },
                    );
                }
            }
            FyreMessage::SelectionChanged(node_id, val) => {
                if self.is_node_disabled(tab_id, node_id) {
                    self.record_disabled_suppression(node_id, "SelectionChanged");
                } else {
                    let edit_revision = self
                        .tabs
                        .get_mut(&tab_id)
                        .map_or(1, |s| s.store.next_edit_revision(node_id));
                    let state = FyreControlState::single_selection(val);
                    self.host.dispatch_input(
                        tab_id,
                        FyreInputEvent::EditControl { node_id, state, edit_revision },
                    );
                }
            }
            FyreMessage::NumericChanged(node_id, value) => {
                if self.is_node_disabled(tab_id, node_id) {
                    self.record_disabled_suppression(node_id, "NumericChanged");
                } else if value.is_finite() {
                    let edit_revision = self
                        .tabs
                        .get_mut(&tab_id)
                        .map_or(1, |s| s.store.next_edit_revision(node_id));
                    let state = FyreControlState::number(value);
                    self.host.dispatch_input(
                        tab_id,
                        FyreInputEvent::EditControl { node_id, state, edit_revision },
                    );
                }
            }
            FyreMessage::HoverChanged(node_id, is_hovering) => {
                self.host.dispatch_input(tab_id, FyreInputEvent::Hover { node_id, is_hovering });
            }
            FyreMessage::FocusChanged(node_id) => {
                if let Some(s) = self.tabs.get_mut(&tab_id) {
                    if s.focus_echo_guard == Some(node_id) {
                        s.focus_echo_guard = None;
                    } else {
                        s.store.set_local_focus(node_id);
                        self.host.dispatch_input(tab_id, FyreInputEvent::Focus { node_id });
                    }
                }
            }
            FyreMessage::Scrolled(node_id, metrics) => {
                if let Some(s) = self.tabs.get_mut(&tab_id) {
                    s.geometry.update_scroll(node_id, metrics);
                    s.render_state.scroll_metrics.insert(node_id, metrics);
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
                match sanitize_url(&href, UrlContext::Link) {
                    Ok(safe_href) => {
                        if safe_href.starts_with('/') {
                            self.navigate(tab_id, &safe_href);
                        } else {
                            self.host.dispatch_input(
                                tab_id,
                                FyreInputEvent::CustomEvent {
                                    node_id,
                                    name: "linkClick".to_owned(),
                                    detail_json: Some(format!(
                                        "{{\"href\":{}}}",
                                        quote_json_str(&safe_href)
                                    )),
                                },
                            );
                        }
                    }
                    Err(err) => {
                        self.diagnostics.record(err.to_diagnostic(&href).with_node(node_id));
                    }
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
            FyreMessage::LifecycleAction(action) => match action.trim().to_ascii_lowercase().as_str()
            {
                "retry" => {
                    let retry_url =
                        self.tabs.get(&tab_id).and_then(|s| s.last_failed_url.clone());
                    if let Some(url) = retry_url {
                        self.navigate(tab_id, &url);
                    } else {
                        self.reload(tab_id);
                    }
                }
                "reload" => self.reload(tab_id),
                "back" => {
                    let has_body =
                        self.tabs.get(&tab_id).is_some_and(|s| s.store.has_rendered_body());
                    if has_body {
                        if let Some(s) = self.tabs.get_mut(&tab_id) {
                            s.set_active_lifecycle(None);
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
                    self.diagnostics.record(diag);
                    return Task::none();
                }
                self.host.dispatch_input(
                    tab_id,
                    FyreInputEvent::CustomEvent { node_id, name, detail_json },
                );
            }
            FyreMessage::AnimationTick => {
                if let Some(s) = self.tabs.get_mut(&tab_id) {
                    s.render_state.advance_animation_phase();
                    s.lifecycle_render_state.advance_animation_phase();
                }
                return self.drain_iced_tasks();
            }
            FyreMessage::AnimationStep => {
                if let Some(s) = self.tabs.get_mut(&tab_id) {
                    s.render_state.step_animation_phase();
                    s.lifecycle_render_state.step_animation_phase();
                }
                return self.drain_iced_tasks();
            }
            FyreMessage::WindowResized { width, height } => {
                if width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0 {
                    let mut prof = self.host.client_profile().clone();
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    {
                        prof.width = width.round().max(1.0) as u32;
                        prof.height = height.round().max(1.0) as u32;
                    }
                    let metrics = FyreViewportMetrics {
                        width: f64::from(width),
                        height: f64::from(height),
                        scale_factor: prof.scale,
                        refresh_rate_hz: f64::from(prof.refresh_rate.unwrap_or(60)),
                    };
                    self.set_viewport(tab_id, metrics);
                    self.set_client_profile(prof);
                }
            }
            FyreMessage::FontFetched { tab_id: ftab, payload, result } => {
                let originating_node = (payload.node_id.0 != 0).then_some(payload.node_id);
                let target_tab = if ftab.0 != 0 { ftab } else { tab_id };
                match result {
                    Ok(bytes) => {
                        let outcome =
                            self.fonts.register_font_bytes(&payload, bytes, originating_node);
                        self.diagnostics.record_all(outcome.diagnostics);
                        if let Some(loaded) = outcome.loaded_bytes {
                            self.pending_font_loads.push((payload.family, loaded));
                        }
                        if let Some(ev) = outcome.lifecycle_event {
                            self.host.dispatch_input(target_tab, ev);
                        }
                    }
                    Err(err) => {
                        let diag = FyreDiagnostic::warning(
                            diag_codes::FONT_LOAD,
                            format!("Async font fetch failed for '{}': {err}", payload.family),
                        );
                        let diag = if let Some(nid) = originating_node {
                            diag.with_node(nid)
                        } else {
                            diag
                        };
                        self.diagnostics.record(diag);
                        if let Some(nid) = originating_node {
                            self.host.dispatch_input(
                                target_tab,
                                FyreInputEvent::CustomEvent {
                                    node_id: nid,
                                    name: "error".to_owned(),
                                    detail_json: Some(format!(
                                        "{{\"family\":{}}}",
                                        quote_json_str(&payload.family)
                                    )),
                                },
                            );
                        }
                    }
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
            FyreMessage::ImageLoaded(url, phase) => {
                self.images.complete_fetch(url, phase);
            }
            #[cfg(all(debug_assertions, not(doctest)))]
            FyreMessage::ToggleDebugDiagnosticsOverlay => {
                self.debug_overlay_expanded = !self.debug_overlay_expanded;
            }
            FyreMessage::NoOp => {}
        }

        self.poll_host_events();
        self.drain_iced_tasks()
    }

    fn is_node_disabled(&self, tab_id: FyreTabId, node_id: FyreNodeId) -> bool {
        self.tabs
            .get(&tab_id)
            .and_then(|s| s.store.node(node_id))
            .is_some_and(FyreNodeExt::is_disabled)
    }

    fn record_disabled_suppression(&mut self, node_id: FyreNodeId, kind: &str) {
        self.diagnostics.record(
            FyreDiagnostic::info(
                diag_codes::EVT_SUPPRESSED,
                format!("Suppressed {kind} event on disabled node"),
            )
            .with_node(node_id),
        );
    }

    /// Converts pending async font/image fetches (with bounded worker concurrency), font loads,
    /// focus ops, scroll ops, and clipboard writes into non-blocking Iced [`Task`]s.
    pub fn drain_iced_tasks(&mut self) -> Task<FyreMessage> {
        let mut tasks: Vec<Task<FyreMessage>> = Vec::new();
        let mut deferred_fonts = Vec::new();
        for (ftab, payload) in self.pending_font_fetches.drain(..) {
            if let Some(fetcher) = self.fonts.fetcher()
                && let Some(url) = payload.src_url.clone()
            {
                if self.active_fetch_workers.load(Ordering::Acquire) >= MAX_MEDIA_FETCH_WORKERS {
                    deferred_fonts.push((ftab, payload));
                    continue;
                }
                self.active_fetch_workers.fetch_add(1, Ordering::AcqRel);
                let workers = Arc::clone(&self.active_fetch_workers);
                let payload_for_msg = payload.clone();
                tasks.push(Task::perform(
                    async move {
                        let (tx, rx) = iced::futures::channel::oneshot::channel();
                        std::thread::spawn(move || {
                            let res =
                                fetcher.fetch_font_data(&url, MAX_FONT_BYTES).map(|r| r.data);
                            workers.fetch_sub(1, Ordering::AcqRel);
                            let _ = tx.send(res);
                        });
                        rx.await.unwrap_or_else(|_| Err("Font fetch worker canceled".to_owned()))
                    },
                    move |result| FyreMessage::FontFetched {
                        tab_id: ftab,
                        payload: payload_for_msg.clone(),
                        result,
                    },
                ));
            }
        }
        self.pending_font_fetches = deferred_fonts;

        let mut requeue_images = Vec::new();
        for url in self.images.take_pending_fetches() {
            if let Some(fetcher) = self.images.fetcher() {
                if self.active_fetch_workers.load(Ordering::Acquire) >= MAX_MEDIA_FETCH_WORKERS {
                    requeue_images.push(url);
                    continue;
                }
                self.active_fetch_workers.fetch_add(1, Ordering::AcqRel);
                let workers = Arc::clone(&self.active_fetch_workers);
                let url_for_msg = url.clone();
                tasks.push(Task::perform(
                    async move {
                        let (tx, rx) = iced::futures::channel::oneshot::channel();
                        std::thread::spawn(move || {
                            let phase = match fetcher.fetch_image_data(&url, MAX_IMAGE_BYTES) {
                                Ok(res) => FyreImageLoader::decode_fetched_bytes(res.data),
                                Err(err) => AsyncImagePhase::Failure(err),
                            };
                            workers.fetch_sub(1, Ordering::AcqRel);
                            let _ = tx.send(phase);
                        });
                        rx.await.unwrap_or_else(|_| {
                            AsyncImagePhase::Failure("Image fetch worker canceled".to_owned())
                        })
                    },
                    move |phase| FyreMessage::ImageLoaded(url_for_msg.clone(), phase),
                ));
            }
        }
        for url in requeue_images {
            let _ = self.images.queue_remote_fetch(&url);
        }

        for (family, bytes) in self.pending_font_loads.drain(..) {
            tasks.push(
                iced::font::load(bytes)
                    .map(move |res| FyreMessage::FontLoaded(family.clone(), res)),
            );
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

    /// Renders the active tab into a pure composable Iced [`Element<'_, FyreMessage>`].
    pub fn view(&self) -> Element<'_, FyreMessage> {
        let Some(tab_id) = self.active_tab else {
            return container(text("No active Fyre tab").size(14)).padding(20).into();
        };
        self.view_tab(tab_id)
    }

    /// Renders `tab_id` into a real composable Iced [`Element<'_, FyreMessage>`] (pure `&self`
    /// view function matching Iced's Elm `ViewFn` signature).
    #[allow(clippy::too_many_lines)]
    pub fn view_tab(&self, tab_id: FyreTabId) -> Element<'_, FyreMessage> {
        let Some(session) = self.tabs.get(&tab_id) else {
            return container(text("Tab not found").size(14)).padding(16).into();
        };

        let dark = session.render_state.dark_theme;
        let has_body = session.store.has_rendered_body();
        let render_out = if let Some(frozen) = session.navigation.active_frozen_snapshot() {
            render_tree_detailed(
                frozen,
                &self.registry,
                &session.render_state,
                &self.images,
                Arc::clone(&session.geometry),
                RenderOptions { is_frozen_snapshot: true, ..Default::default() },
            )
        } else {
            render_tree_detailed(
                &session.store,
                &self.registry,
                &session.render_state,
                &self.images,
                Arc::clone(&session.geometry),
                RenderOptions::default(),
            )
        };
        let base_element = render_out.element;
        let mut extra_diags = render_out.diagnostics;
        if let Ok(mut guard) = session.last_accessibility.lock() {
            *guard = render_out.accessibility;
        }
        if let Ok(mut guard) = session.last_virtual_windows.lock() {
            *guard = render_out.virtual_windows;
        }

        let mut layers: Vec<Element<'_, FyreMessage>> = Vec::new();

        // Check active lifecycle template (`overlay` vs `replace`, `SPEC.md` §9.4).
        let lifecycle_meta = session
            .active_lifecycle
            .as_ref()
            .map(|(tpl, tier)| (tpl.presentation, tpl.kind, *tier));
        let lifecycle_replace = matches!(
            lifecycle_meta.map(|(p, _, _)| p),
            Some(FyreLifecyclePresentation::Replace)
        ) || (lifecycle_meta.is_some() && !has_body);

        // Layer 1: Base scrollable document OR distinct Sheet / FullScreenCover presentation.
        if !lifecycle_replace {
            if let Some(cover) = session.navigation.active_full_screen_cover() {
                let title = cover.title.as_deref().unwrap_or(&cover.url).to_owned();
                let cover_bg = if dark {
                    Color::from_rgb8(15, 23, 42)
                } else {
                    Color::from_rgb8(248, 250, 252)
                };
                let bar_bg = if dark {
                    Color::from_rgb8(30, 41, 59)
                } else {
                    Color::from_rgb8(226, 232, 240)
                };
                let fg = if dark { Color::WHITE } else { Color::from_rgb8(15, 23, 42) };
                let border_c = if dark {
                    Color::from_rgb8(51, 65, 85)
                } else {
                    Color::from_rgb8(203, 213, 225)
                };
                let header = container(
                    row![
                        container(text("Full-Screen Cover").size(11).color(Color::WHITE))
                            .padding(Padding::from([3, 8]))
                            .style(|_| container::Style {
                                background: Some(Background::Color(Color::from_rgb8(194, 65, 12))),
                                border: Border { radius: 999.0.into(), ..Default::default() },
                                ..Default::default()
                            }),
                        text(title).size(14).color(fg),
                        space::horizontal(),
                        button(text("Dismiss").size(12))
                            .padding(Padding::from([5, 12]))
                            .style(button::secondary)
                            .on_press(FyreMessage::DismissModal),
                    ]
                    .spacing(10)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding(Padding::from([10, 16]))
                .style(move |_| container::Style {
                    background: Some(Background::Color(bar_bg)),
                    border: Border { color: border_c, width: 1.0, radius: 0.0.into() },
                    ..Default::default()
                });
                let cover_body = scrollable(container(base_element).width(Length::Fill))
                    .width(Length::Fill)
                    .height(Length::Fill);
                let cover_layer = opaque(
                    container(
                        column![header, cover_body]
                            .width(Length::Fill)
                            .height(Length::Fill),
                    )
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(cover_bg)),
                        ..Default::default()
                    }),
                );
                layers.push(cover_layer);
            } else if let Some(sheet) = session.navigation.active_sheet() {
                if let Some(bg_key) = sheet.background_entry_key.as_deref()
                    && let Some(bg_snap) = session.navigation.frozen_snapshot(bg_key)
                {
                    let bg_out = render_tree_detailed(
                        bg_snap,
                        &self.registry,
                        &session.render_state,
                        &self.images,
                        Arc::clone(&session.geometry),
                        RenderOptions { is_frozen_snapshot: true, ..Default::default() },
                    );
                    layers.push(
                        scrollable(container(bg_out.element).width(Length::Fill))
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .into(),
                    );
                }
                let title = sheet.title.as_deref().unwrap_or(&sheet.url).to_owned();
                let card_bg = if dark { Color::from_rgb8(24, 33, 51) } else { Color::WHITE };
                let fg = if dark { Color::WHITE } else { Color::from_rgb8(15, 23, 42) };
                let border_c = if dark {
                    Color::from_rgb8(56, 189, 248)
                } else {
                    Color::from_rgb8(3, 105, 161)
                };
                let sheet_header = row![
                    container(text("Sheet").size(11).color(Color::WHITE))
                        .padding(Padding::from([3, 8]))
                        .style(|_| container::Style {
                            background: Some(Background::Color(Color::from_rgb8(3, 105, 161))),
                            border: Border { radius: 999.0.into(), ..Default::default() },
                            ..Default::default()
                        }),
                    text(title).size(14).color(fg),
                    space::horizontal(),
                    button(text("Dismiss").size(12))
                        .padding(Padding::from([4, 10]))
                        .style(button::secondary)
                        .on_press(FyreMessage::DismissModal),
                ]
                .spacing(10)
                .align_y(Alignment::Center);
                let sheet_card = container(
                    column![
                        sheet_header,
                        rule::horizontal(1),
                        scrollable(container(base_element).width(Length::Fill))
                            .width(Length::Fill)
                            .height(Length::Shrink),
                    ]
                    .spacing(10)
                    .width(Length::Fill),
                )
                .max_width(640.0)
                .max_height(560.0)
                .padding(18)
                .style(move |_| container::Style {
                    background: Some(Background::Color(card_bg)),
                    border: Border { color: border_c, width: 1.5, radius: 16.0.into() },
                    shadow: Shadow {
                        color: Color::from_rgba(0.0, 0.0, 0.0, 0.45),
                        offset: Vector::new(0.0, 12.0),
                        blur_radius: 28.0,
                    },
                    ..Default::default()
                });
                let sheet_scrim = opaque(
                    container(sheet_card)
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .center_x(Length::Fill)
                        .center_y(Length::Fill)
                        .padding(24)
                        .style(|_| container::Style {
                            background: Some(Background::Color(Color::from_rgba8(2, 6, 23, 0.62))),
                            ..Default::default()
                        }),
                );
                layers.push(sheet_scrim);
            } else {
                let base_scrollable: Element<'_, FyreMessage> =
                    scrollable(container(base_element).width(Length::Fill))
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .into();
                layers.push(base_scrollable);
            }
        }

        // Layer 2: Real parsed `<head>` / tiered VML Lifecycle Template (`overlay` vs `replace`).
        if let (Some((presentation, kind, tier)), Some(tpl_store)) =
            (lifecycle_meta, session.lifecycle_store.as_ref())
        {
            let tpl_out = render_tree_detailed(
                tpl_store,
                &self.registry,
                &session.lifecycle_render_state,
                &self.images,
                Arc::clone(&session.geometry),
                RenderOptions {
                    is_lifecycle_template: true,
                    lifecycle_context: Some(&session.lifecycle_context),
                    ..Default::default()
                },
            );
            extra_diags.extend(tpl_out.diagnostics);

            let tier_label = match tier {
                FyreLifecycleTemplateTier::LiveHead => "Tier 1 · Live <head> VML",
                FyreLifecycleTemplateTier::PersistedHead => "Tier 2 · Persisted SHA-256 Cache",
                FyreLifecycleTemplateTier::AppBundled => "Tier 3 · App-Bundled VML",
                FyreLifecycleTemplateTier::BuiltIn => "Tier 4 · Built-In VML",
            };
            let bg = if presentation == FyreLifecyclePresentation::Replace || !has_body {
                if dark {
                    Color::from_rgb8(15, 23, 42)
                } else {
                    Color::from_rgb8(241, 245, 249)
                }
            } else {
                Color::from_rgba8(15, 23, 42, 0.82)
            };
            let card_bg = if dark { Color::from_rgb8(30, 41, 59) } else { Color::WHITE };
            let tier_badge = container(
                text(format!("{tier_label} · {} / {}", kind.as_str(), presentation.as_str()))
                    .size(11)
                    .color(Color::WHITE),
            )
            .padding(Padding::from([3, 10]))
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgb8(194, 65, 12))),
                border: Border { radius: 999.0.into(), ..Default::default() },
                ..Default::default()
            });

            let lifecycle_card = container(
                column![tier_badge, tpl_out.element]
                    .spacing(10)
                    .width(Length::Fill),
            )
            .max_width(560.0)
            .padding(20)
            .style(move |_| container::Style {
                background: Some(Background::Color(card_bg)),
                border: Border {
                    color: Color::from_rgb8(249, 115, 22),
                    width: 1.5,
                    radius: 14.0.into(),
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.4),
                    offset: Vector::new(0.0, 10.0),
                    blur_radius: 24.0,
                },
                ..Default::default()
            });

            let lifecycle_layer = opaque(
                container(lifecycle_card)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .center_x(Length::Fill)
                    .center_y(Length::Fill)
                    .padding(24)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(bg)),
                        ..Default::default()
                    }),
            );
            layers.push(lifecycle_layer);
        }

        // Layer 3: Non-blocking error banner if navigation failed while a healthy `<body>` is visible.
        if let Some(banner) = session.navigation.error_banner() {
            let status_txt = banner
                .status_code
                .map_or_else(String::new, |c| format!(" (HTTP {c})"));
            let bar = container(
                row![
                    text(format!(
                        "Navigation failed for {}{status_txt}: {}",
                        banner.url, banner.message
                    ))
                    .size(13)
                    .color(Color::WHITE),
                    space::horizontal(),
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
            layers.push(
                container(bar)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_bottom(Length::Fill)
                    .padding(12)
                    .into(),
            );
        }

        // Layer 4: FIFO Pending Dialog (`alert` / `confirm` / `prompt`) outside scrollable.
        if let Some(dlg) = session.navigation.front_dialog() {
            layers.push(build_dialog_modal(dlg, &session.dialog_prompt_draft, dark));
        }

        // Persist captured render diagnostics on the session.
        if let Ok(mut guard) = session.last_render_diagnostics.lock() {
            *guard = extra_diags.clone();
        }

        // Layer 5: Debug-only inspection overlays (`#[cfg(all(debug_assertions, not(doctest)))]` — absent in Release!).
        #[cfg(all(debug_assertions, not(doctest)))]
        {
            if let Some(ref srv) = self.devtools_server
                && let Some(hl_id) = srv.highlighted_node()
                && let Some(rect) = session.geometry.layout_box(hl_id)
            {
                let tag = session.store.node(hl_id).map_or("Node", |n| n.tag.as_str());
                layers.push(crate::devtools::FyreNodeHighlightOverlay::view(hl_id, tag, rect));
            }
            let mut combined: Vec<FyreDiagnostic> = self.diagnostics.entries().to_vec();
            for d in extra_diags {
                if !combined.iter().any(|existing| {
                    existing.code == d.code
                        && existing.node_id == d.node_id
                        && existing.message == d.message
                }) {
                    combined.push(d);
                }
            }
            if !combined.is_empty() || self.debug_overlay_expanded {
                layers.push(crate::devtools::FyreDiagnosticsOverlay::view(
                    &combined,
                    self.debug_overlay_expanded,
                    FyreMessage::ToggleDebugDiagnosticsOverlay,
                ));
            }
        }

        if layers.len() == 1 {
            layers.into_iter().next().expect("len == 1")
        } else {
            stack(layers).width(Length::Fill).height(Length::Fill).into()
        }
    }

    /// Performs a pure render pass for `tab_id` and records all render-time `FYRE-*`
    /// diagnostics, accessibility metadata, and virtualization stats.
    pub fn audit_tab_render_diagnostics(&mut self, tab_id: FyreTabId) -> usize {
        let Some(session) = self.tabs.get(&tab_id) else {
            return 0;
        };
        let out = if let Some(frozen) = session.navigation.active_frozen_snapshot() {
            render_tree_detailed(
                frozen,
                &self.registry,
                &session.render_state,
                &self.images,
                Arc::clone(&session.geometry),
                RenderOptions { is_frozen_snapshot: true, ..Default::default() },
            )
        } else {
            render_tree_detailed(
                &session.store,
                &self.registry,
                &session.render_state,
                &self.images,
                Arc::clone(&session.geometry),
                RenderOptions::default(),
            )
        };
        let mut diags = out.diagnostics;
        if let Ok(mut guard) = session.last_accessibility.lock() {
            *guard = out.accessibility;
        }
        if let Ok(mut guard) = session.last_virtual_windows.lock() {
            *guard = out.virtual_windows;
        }
        if let Some(ref tpl_store) = session.lifecycle_store {
            let tpl_out = render_tree_detailed(
                tpl_store,
                &self.registry,
                &session.lifecycle_render_state,
                &self.images,
                Arc::clone(&session.geometry),
                RenderOptions {
                    is_lifecycle_template: true,
                    lifecycle_context: Some(&session.lifecycle_context),
                    ..Default::default()
                },
            );
            diags.extend(tpl_out.diagnostics);
        }
        if let Ok(mut guard) = session.last_render_diagnostics.lock() {
            *guard = diags.clone();
        }
        let added = self.diagnostics.record_all(diags);
        #[cfg(all(debug_assertions, not(doctest)))]
        if self.devtools_server.is_some() {
            self.sync_devtools_snapshot();
        }
        added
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
        let origin = self
            .tabs
            .get(&tab_id)
            .and_then(|s| s.navigation.current_url())
            .unwrap_or("");
        let resolved = self
            .host
            .lifecycle_templates()
            .resolve_for_origin(origin, kind)
            .map(|(tpl, tier)| {
                let mut t = tpl.clone();
                if let Some(p) = presentation_override {
                    t.presentation = p;
                }
                (t, tier)
            });
        if let Some(session) = self.tabs.get_mut(&tab_id) {
            session.lifecycle_context = context;
            session.set_active_lifecycle(resolved);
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
            session.set_active_lifecycle(None);
            session.connection_state = FyreConnectionState::Connected;
        }
    }
}

fn build_dialog_modal<'a>(
    req: &fyre_bridge::FyreDialogRequest,
    draft: &'a str,
    dark: bool,
) -> Element<'a, FyreMessage> {
    let req_id = req.id;
    let title_col = if dark { Color::WHITE } else { Color::from_rgb8(15, 23, 42) };
    let body_col =
        if dark { Color::from_rgb8(226, 232, 240) } else { Color::from_rgb8(51, 65, 85) };
    let card_bg = if dark { Color::from_rgb8(30, 41, 59) } else { Color::WHITE };

    let body: Element<'a, FyreMessage> = match &req.kind {
        FyreDialogKind::Alert(msg) => column![
            text("Alert").size(16).color(title_col),
            text(msg.clone()).size(14).color(body_col),
            button(text("OK").size(13))
                .on_press(FyreMessage::RespondDialog(req_id, FyreDialogResponse::Accepted(None))),
        ]
        .spacing(12)
        .into(),
        FyreDialogKind::Confirm(msg) => column![
            text("Confirm").size(16).color(title_col),
            text(msg.clone()).size(14).color(body_col),
            row![
                button(text("Cancel").size(13))
                    .style(button::secondary)
                    .on_press(FyreMessage::RespondDialog(req_id, FyreDialogResponse::Dismissed)),
                button(text("Confirm").size(13)).on_press(FyreMessage::RespondDialog(
                    req_id,
                    FyreDialogResponse::Accepted(None)
                )),
            ]
            .spacing(10),
        ]
        .spacing(12)
        .into(),
        FyreDialogKind::Prompt { message, .. } => {
            let accepted_val = draft.to_owned();
            column![
                text("Prompt").size(16).color(title_col),
                text(message.clone()).size(14).color(body_col),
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
    opaque(
        container(
            container(body)
                .width(Length::Fixed(400.0))
                .padding(20)
                .style(move |_| container::Style {
                    background: Some(Background::Color(card_bg)),
                    border: Border {
                        color: Color::from_rgb8(249, 115, 22),
                        width: 1.5,
                        radius: 12.0.into(),
                    },
                    shadow: Shadow {
                        color: Color::from_rgba(0.0, 0.0, 0.0, 0.45),
                        offset: Vector::new(0.0, 10.0),
                        blur_radius: 24.0,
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
        }),
    )
}

#[cfg(all(debug_assertions, not(doctest)))]
fn serialize_store_tree_json(store: &FyreNodeStore) -> String {
    let Some(root_id) = store.root_id() else {
        return "null".to_owned();
    };
    let mut out = String::new();
    out.push_str("{\"rootId\":");
    out.push_str(&root_id.0.to_string());
    out.push_str(",\"nodeCount\":");
    out.push_str(&store.len().to_string());
    out.push_str(",\"nodes\":[");
    for (idx, id) in store.pre_order_ids().into_iter().enumerate() {
        let Some(node) = store.node(id) else {
            continue;
        };
        if idx > 0 {
            out.push(',');
        }
        out.push_str("{\"id\":");
        out.push_str(&node.id.0.to_string());
        out.push_str(",\"kind\":");
        let kind_str = match node.kind {
            FyreNodeKind::Element => "element",
            FyreNodeKind::Text => "text",
            FyreNodeKind::Fragment => "fragment",
        };
        fyre_bridge::write_json_string(&mut out, kind_str);
        out.push_str(",\"tag\":");
        fyre_bridge::write_json_string(&mut out, &node.tag);
        if !node.text.is_empty() {
            out.push_str(",\"text\":");
            fyre_bridge::write_json_string(&mut out, &node.text);
        }
        if !node.attributes.is_empty() {
            out.push_str(",\"attributes\":{");
            for (ai, (k, v)) in node.attributes.iter().enumerate() {
                if ai > 0 {
                    out.push(',');
                }
                fyre_bridge::write_json_string(&mut out, k);
                out.push(':');
                fyre_bridge::write_json_string(&mut out, v);
            }
            out.push('}');
        }
        out.push_str(",\"childIds\":[");
        for (ci, cid) in node.child_ids.iter().enumerate() {
            if ci > 0 {
                out.push(',');
            }
            out.push_str(&cid.0.to_string());
        }
        out.push_str("]}");
    }
    out.push_str("]}");
    out
}

#[cfg(all(debug_assertions, not(doctest)))]
fn serialize_geometry_json(
    geometry: Option<&GeometrySnapshot>,
    node_ids: &[FyreNodeId],
    requested_node: Option<FyreNodeId>,
) -> String {
    let Some(geom) = geometry else {
        return "{\"trackedCount\":0,\"nodes\":[]}".to_owned();
    };
    let vp = geom.viewport();
    let mut out = format!(
        "{{\"viewport\":{{\"width\":{},\"height\":{},\"scaleFactor\":{},\"refreshRateHz\":{}}},\"trackedCount\":{},\"nodes\":[",
        vp.width,
        vp.height,
        vp.scale_factor,
        vp.refresh_rate_hz,
        geom.tracked_count()
    );
    let targets: Vec<FyreNodeId> = match requested_node {
        Some(id) => vec![id],
        None => node_ids.to_vec(),
    };
    let mut written = 0usize;
    for nid in targets {
        if let Some(rect) = geom.layout_box(nid) {
            if written > 0 {
                out.push(',');
            }
            written += 1;
            out.push_str(&format!(
                "{{\"nodeId\":{},\"x\":{},\"y\":{},\"width\":{},\"height\":{},\"isRendered\":{}",
                nid.0,
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                geom.is_rendered(nid)
            ));
            if let Some(txt) = geom.rendered_text(nid) {
                out.push_str(",\"renderedText\":");
                fyre_bridge::write_json_string(&mut out, &txt);
            }
            out.push('}');
        }
    }
    out.push_str("]}");
    out
}

#[cfg(all(debug_assertions, not(doctest)))]
fn serialize_diagnostics_json(diags: &[FyreDiagnostic]) -> String {
    let mut out = String::from("[");
    for (idx, d) in diags.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let sev = match d.severity {
            fyre_bridge::FyreDiagnosticSeverity::Info => "info",
            fyre_bridge::FyreDiagnosticSeverity::Warning => "warning",
            fyre_bridge::FyreDiagnosticSeverity::Error => "error",
        };
        out.push_str("{\"code\":");
        fyre_bridge::write_json_string(&mut out, &d.code);
        out.push_str(",\"severity\":");
        fyre_bridge::write_json_string(&mut out, sev);
        out.push_str(",\"message\":");
        fyre_bridge::write_json_string(&mut out, &d.message);
        if let Some(nid) = d.node_id {
            out.push_str(",\"nodeId\":");
            out.push_str(&nid.0.to_string());
        }
        if let Some(ref hint) = d.hint {
            out.push_str(",\"hint\":");
            fyre_bridge::write_json_string(&mut out, hint);
        }
        out.push('}');
    }
    out.push(']');
    out
}

fn quote_json_str(s: &str) -> String {
    let mut out = String::new();
    fyre_bridge::write_json_string(&mut out, s);
    out
}
