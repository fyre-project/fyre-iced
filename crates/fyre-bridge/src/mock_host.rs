//! Synchronous channel-based [`FyreHost`] trait, [`LocalVmlMockHost`] (mode 0), and
//! [`ProgrammaticMockHost`] (mode 1) wrapping `crane_mock_host_t` (`v0.2.0`).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ffi::{c_int, c_void};
use std::ptr;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use crate::ffi::{
    self, CRANE_EVENT_CONNECTION_STATE, CRANE_EVENT_CONSOLE, CRANE_EVENT_DIALOG_REQUEST,
    CRANE_EVENT_FONT_FACE, CRANE_EVENT_NAVIGATION, CRANE_EVENT_NAVIGATION_FAILURE,
    CRANE_EVENT_RENDER_COMMIT, CRANE_HOST_MODE_LOCAL_VML, CRANE_HOST_MODE_PROGRAMMATIC,
    CRANE_MOCK_OK, CRANE_QUERY_CAPABILITY_IDS, CRANE_QUERY_DEVTOOLS_INFO,
    CRANE_QUERY_DIALECT_MANIFEST, CRANE_QUERY_LAST_ACCEPT_HEADER, CRANE_QUERY_TAB_HISTORY,
    CRANE_QUERY_TAB_TREE, CRANE_WIRE_KIND_DIALECT_MANIFEST, CraneBytes, CraneMockHost,
    CraneMockHostOptions, CraneOwnedBytes, OwnedBytes,
};
use crate::geometry::FyreViewportMetrics;
use crate::profile::FyreClientProfile;
use crate::types::{
    FyreConnectionState, FyreConsoleLevel, FyreConsoleMessage, FyreCssEnv, FyreDevToolsInfo,
    FyreDevToolsOptions, FyreDiagnostic, FyreDialectManifest, FyreDialogKind, FyreDialogRequest,
    FyreDialogResponse, FyreFontFacePayload, FyreInputEvent, FyreLifecycleTemplate,
    FyreLifecycleTemplateKind, FyreLifecycleTemplateStore, FyreLifecycleTemplateTier, FyreMemoryPressureLevel, FyreNavigationEvent, FyreNodeId,
    FyreNodeKind, FyrePresentationHint, FyreReachabilityState, FyreSubtreeNode, FyreTabId,
    FyreUserPreferences, RenderCommit, RenderOp, diag_codes, validate_custom_event_json,
};
use crate::vml_parser::{VmlHeadMetadata, extract_head_metadata};
use crate::vss::{FyreDialectCapabilities, SignatureProbe};
use crate::wire::{
    WireClientProfile, WireDialogRequest, WireDialogResponse, WireNavigationEvent,
    WireNavigationFailure, WireReader, WireRenderCommit, WireRenderOp, WireSubtreeNode,
    WireTabHistory, WireWriter, encode_client_profile, encode_input_event, encode_ops_list,
    encode_render_commit,
};
use crate::{FYRE_DIALECT, VML_MEDIA_TYPE};

/// Callback signature invoked when JS/host invokes a registered native capability.
pub type CapabilityHookFn =
    Arc<dyn Fn(&str, &str, &str) -> Result<String, String> + Send + Sync>;

/// Callback signature invoked when JS/host invokes a registered native function on a node.
pub type NativeFunctionHookFn =
    Arc<dyn Fn(FyreTabId, FyreNodeId, &str, &str) -> Result<String, String> + Send + Sync>;

/// Unified host event delivered over [`FyreHost::subscribe_events`].
#[derive(Debug, Clone, PartialEq)]
pub enum FyreHostEvent {
    Commit(RenderCommit),
    Navigation(FyreNavigationEvent),
    DialogRequested(FyreDialogRequest),
    ConnectionChanged { tab_id: FyreTabId, state: FyreConnectionState },
    LifecycleTemplateChanged {
        tab_id: FyreTabId,
        active: Option<(FyreLifecycleTemplate, FyreLifecycleTemplateTier)>,
    },
    Console(FyreConsoleMessage),
    FontFace { tab_id: FyreTabId, font: FyreFontFacePayload },
    Diagnostic { tab_id: Option<FyreTabId>, diagnostic: FyreDiagnostic },
}

/// Response returned by a registered dynamic route handler in [`LocalVmlMockHost`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FyreRouteResponse {
    Ok { content_type: String, body: String },
    NotFound { message: String },
    ServiceUnavailable { message: String },
    HttpError { status_code: u16, message: String },
}

impl FyreRouteResponse {
    #[must_use]
    pub fn vml(body: impl Into<String>) -> Self {
        Self::Ok { content_type: VML_MEDIA_TYPE.to_owned(), body: body.into() }
    }

    #[must_use]
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound { message: message.into() }
    }

    #[must_use]
    pub fn service_unavailable(message: impl Into<String>) -> Self {
        Self::ServiceUnavailable { message: message.into() }
    }
}

/// Core Fyre engine host contract (`SPEC.md` §4.1).
pub trait FyreHost {
    fn start(&mut self) -> Result<(), c_int> {
        Ok(())
    }
    fn shutdown(&mut self) {}
    fn create_tab(&mut self, initial_url: Option<&str>) -> FyreTabId;
    fn close_tab(&mut self, tab_id: FyreTabId);
    fn navigate(&mut self, tab_id: FyreTabId, url: &str);
    fn go_back(&mut self, tab_id: FyreTabId) -> bool;
    fn go_forward(&mut self, tab_id: FyreTabId) -> bool;
    fn go_history(&mut self, tab_id: FyreTabId, delta: i64) -> bool;
    fn reload(&mut self, tab_id: FyreTabId);
    fn pop_to_root(&mut self, tab_id: FyreTabId) -> bool;
    fn request_resync(&mut self, tab_id: FyreTabId);
    fn dispatch_input(&mut self, tab_id: FyreTabId, event: FyreInputEvent);
    fn respond_dialog(&mut self, request_id: u64, response: FyreDialogResponse) -> bool;
    fn set_client_profile(&mut self, profile: FyreClientProfile);
    fn client_profile(&self) -> &FyreClientProfile;
    fn set_dialect_capabilities(&mut self, capabilities: FyreDialectCapabilities);
    fn register_dialect_manifest(&mut self, manifest: &FyreDialectManifest) -> Result<(), c_int>;
    fn set_preferences(&mut self, prefs: FyreUserPreferences);
    fn set_css_env(&mut self, tab_id: FyreTabId, env: FyreCssEnv);
    fn notify_layout_updated(&mut self, tab_id: FyreTabId);
    fn notify_memory_pressure(&mut self, level: FyreMemoryPressureLevel);
    fn flush_storage(&mut self);
    fn set_network_reachability(&mut self, state: FyreReachabilityState);
    fn set_viewport(&mut self, tab_id: FyreTabId, metrics: FyreViewportMetrics);
    fn set_visibility(&mut self, tab_id: FyreTabId, visible: bool);
    fn register_capability_id(&mut self, capability_id: &str);
    fn unregister_capability_id(&mut self, capability_id: &str);
    fn set_capability_hook(&mut self, hook: Option<CapabilityHookFn>);
    fn invoke_capability(
        &self,
        capability_id: &str,
        method: &str,
        payload_json: &str,
    ) -> Result<String, String>;
    fn set_native_function_hook(&mut self, hook: Option<NativeFunctionHookFn>);
    fn invoke_native_function(
        &self,
        tab_id: FyreTabId,
        node_id: FyreNodeId,
        fn_name: &str,
        arg_json: &str,
    ) -> Result<String, String>;
    fn start_devtools(&mut self, options: &FyreDevToolsOptions) -> Result<FyreDevToolsInfo, String>;
    fn stop_devtools(&mut self);
    fn load_vml_with_hint(
        &mut self,
        tab_id: FyreTabId,
        url: &str,
        vml: &str,
        hint: FyrePresentationHint,
    ) -> bool;
    fn node_snapshot(&self, tab_id: FyreTabId) -> Option<FyreSubtreeNode>;
    fn connection_state(&self, tab_id: FyreTabId) -> Option<FyreConnectionState>;
    fn pending_dialogs(&self) -> Vec<FyreDialogRequest>;
    fn lifecycle_templates(&self) -> &FyreLifecycleTemplateStore;
    fn lifecycle_templates_mut(&mut self) -> &mut FyreLifecycleTemplateStore;
    fn subscribe_commits(&mut self) -> Receiver<RenderCommit>;
    fn subscribe_events(&mut self) -> Receiver<FyreHostEvent>;
}

type RouteHandler = Arc<dyn Fn(&FyreClientProfile) -> FyreRouteResponse + Send + Sync>;
type InputCallback = Box<dyn FnMut(&mut LocalVmlMockHost, FyreTabId, &FyreInputEvent) + Send>;
type DialogCallback = Box<dyn FnMut(&mut LocalVmlMockHost, u64, &FyreDialogResponse) + Send>;

#[derive(Debug, Clone)]
struct RegisteredStylesheet {
    content_type: String,
    body: String,
}

#[derive(Debug, Clone)]
enum DynamicRouteOutcome {
    Ok { url: String, vml: String },
    Error { status_code: u16, message: String },
}

struct RawZigEvent {
    kind: u32,
    tab_id: u64,
    payload: Vec<u8>,
}

struct EventSink {
    events: Mutex<VecDeque<RawZigEvent>>,
}

impl EventSink {
    fn new() -> Self {
        Self { events: Mutex::new(VecDeque::new()) }
    }

    fn drain(&self) -> Vec<RawZigEvent> {
        self.events.lock().map(|mut q| q.drain(..).collect()).unwrap_or_default()
    }
}

struct DynamicRouteCtx {
    handler: RouteHandler,
    outcome_sink: Arc<Mutex<Option<DynamicRouteOutcome>>>,
}

struct ProbeCtx {
    probe: SignatureProbe,
}

struct CapabilityHookCtx {
    hook: CapabilityHookFn,
}

struct NativeFunctionHookCtx {
    hook: NativeFunctionHookFn,
}

struct CraneHostHandle(*mut CraneMockHost);

// SAFETY: `crane_mock_host_t` is internally mutex-synchronized in Zig (`crane-mock`).
unsafe impl Send for CraneHostHandle {}
unsafe impl Sync for CraneHostHandle {}

impl Drop for CraneHostHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Detach callbacks before destroying host so no callback fires post-drop.
            unsafe {
                ffi::crane_mock_host_set_delegate(self.0, None, ptr::null_mut());
                ffi::crane_mock_host_set_capability_hook(self.0, None, ptr::null_mut(), None);
                ffi::crane_mock_host_set_native_function_hook(self.0, None, ptr::null_mut(), None);
                ffi::crane_mock_host_stop_devtools(self.0);
                ffi::crane_mock_host_destroy(self.0);
            }
            self.0 = ptr::null_mut();
        }
    }
}

unsafe extern "C" fn zig_event_trampoline(
    ctx: *mut c_void,
    kind: u32,
    tab_id: u64,
    payload: CraneBytes,
) {
    if ctx.is_null() {
        return;
    }
    // SAFETY: `ctx` points to `event_sink` which outlives `handle` via struct field order.
    let sink = unsafe { &*(ctx.cast::<EventSink>()) };
    let bytes = unsafe { payload.as_slice() };
    if let Ok(mut queue) = sink.events.lock() {
        queue.push_back(RawZigEvent { kind, tab_id, payload: bytes.to_vec() });
    }
}

unsafe extern "C" fn zig_dynamic_route_trampoline(
    ctx: *mut c_void,
    url: CraneBytes,
    _accept_header: CraneBytes,
    parsed_profile_wire: CraneBytes,
) -> CraneOwnedBytes {
    if ctx.is_null() {
        return CraneOwnedBytes::empty();
    }
    // SAFETY: `ctx` is a live `DynamicRouteCtx` freed only by `destroy_dynamic_route_ctx`.
    let route_ctx = unsafe { &*(ctx.cast::<DynamicRouteCtx>()) };
    let url_str = String::from_utf8_lossy(unsafe { url.as_slice() }).into_owned();
    let profile = WireReader::new(unsafe { parsed_profile_wire.as_slice() })
        .read_client_profile()
        .map(|w| FyreClientProfile::from_wire_profile(&w))
        .unwrap_or_default();

    let (outcome, ret) = match (route_ctx.handler)(&profile) {
        FyreRouteResponse::Ok { body, .. } => {
            let bytes = ffi::alloc_crane_bytes(body.as_bytes());
            (DynamicRouteOutcome::Ok { url: url_str, vml: body }, bytes)
        }
        FyreRouteResponse::NotFound { message } => {
            (DynamicRouteOutcome::Error { status_code: 404, message }, CraneOwnedBytes::empty())
        }
        FyreRouteResponse::ServiceUnavailable { message } => {
            (DynamicRouteOutcome::Error { status_code: 503, message }, CraneOwnedBytes::empty())
        }
        FyreRouteResponse::HttpError { status_code, message } => {
            (DynamicRouteOutcome::Error { status_code, message }, CraneOwnedBytes::empty())
        }
    };
    if let Ok(mut guard) = route_ctx.outcome_sink.lock() {
        *guard = Some(outcome);
    }
    ret
}

unsafe extern "C" fn destroy_dynamic_route_ctx(ctx: *mut c_void) {
    if !ctx.is_null() {
        // SAFETY: Allocated via `Box::into_raw(Box::new(DynamicRouteCtx { ... }))`.
        unsafe { drop(Box::from_raw(ctx.cast::<DynamicRouteCtx>())) };
    }
}

unsafe extern "C" fn zig_probe_trampoline(ctx: *mut c_void, stmt: CraneBytes) -> bool {
    if ctx.is_null() {
        return false;
    }
    // SAFETY: `ctx` is a live `ProbeCtx` freed only by `destroy_probe_ctx`.
    let probe_ctx = unsafe { &*(ctx.cast::<ProbeCtx>()) };
    std::str::from_utf8(unsafe { stmt.as_slice() }).is_ok_and(|t| (probe_ctx.probe)(t))
}

unsafe extern "C" fn destroy_probe_ctx(ctx: *mut c_void) {
    if !ctx.is_null() {
        // SAFETY: Allocated via `Box::into_raw(Box::new(ProbeCtx { ... }))`.
        unsafe { drop(Box::from_raw(ctx.cast::<ProbeCtx>())) };
    }
}

unsafe extern "C" fn zig_capability_trampoline(
    ctx: *mut c_void,
    capability_id: CraneBytes,
    method: CraneBytes,
    payload_json: CraneBytes,
) -> CraneOwnedBytes {
    if ctx.is_null() {
        return CraneOwnedBytes::empty();
    }
    // SAFETY: `ctx` is a live `CapabilityHookCtx` freed by `destroy_capability_ctx`.
    let hook_ctx = unsafe { &*(ctx.cast::<CapabilityHookCtx>()) };
    let cap_id = String::from_utf8_lossy(unsafe { capability_id.as_slice() });
    let meth = String::from_utf8_lossy(unsafe { method.as_slice() });
    let payload = String::from_utf8_lossy(unsafe { payload_json.as_slice() });
    let json = match (hook_ctx.hook)(&cap_id, &meth, &payload) {
        Ok(res) => res,
        Err(err) => {
            let mut out = String::from("{\"error\":");
            crate::json::write_json_string(&mut out, &err);
            out.push('}');
            out
        }
    };
    ffi::alloc_crane_bytes(json.as_bytes())
}

unsafe extern "C" fn destroy_capability_ctx(ctx: *mut c_void) {
    if !ctx.is_null() {
        // SAFETY: Allocated via `Box::into_raw(Box::new(CapabilityHookCtx { ... }))`.
        unsafe { drop(Box::from_raw(ctx.cast::<CapabilityHookCtx>())) };
    }
}

unsafe extern "C" fn zig_native_function_trampoline(
    ctx: *mut c_void,
    tab_id: u64,
    node_id: u64,
    fn_name: CraneBytes,
    arg_json: CraneBytes,
) -> CraneOwnedBytes {
    if ctx.is_null() {
        return CraneOwnedBytes::empty();
    }
    // SAFETY: `ctx` is a live `NativeFunctionHookCtx` freed by `destroy_native_fn_ctx`.
    let hook_ctx = unsafe { &*(ctx.cast::<NativeFunctionHookCtx>()) };
    let name = String::from_utf8_lossy(unsafe { fn_name.as_slice() });
    let arg = String::from_utf8_lossy(unsafe { arg_json.as_slice() });
    let json = match (hook_ctx.hook)(FyreTabId(tab_id), FyreNodeId(node_id), &name, &arg) {
        Ok(res) => res,
        Err(err) => {
            let mut out = String::from("{\"error\":");
            crate::json::write_json_string(&mut out, &err);
            out.push('}');
            out
        }
    };
    ffi::alloc_crane_bytes(json.as_bytes())
}

unsafe extern "C" fn destroy_native_fn_ctx(ctx: *mut c_void) {
    if !ctx.is_null() {
        // SAFETY: Allocated via `Box::into_raw(Box::new(NativeFunctionHookCtx { ... }))`.
        unsafe { drop(Box::from_raw(ctx.cast::<NativeFunctionHookCtx>())) };
    }
}

struct TabMeta {
    sequence: u64,
    history: Vec<String>,
    history_index: Option<usize>,
    last_requested_url: Option<String>,
    connection_state: FyreConnectionState,
    active_lifecycle: Option<(FyreLifecycleTemplate, FyreLifecycleTemplateTier)>,
    last_commit: Option<RenderCommit>,
    has_rendered_body: bool,
}

impl TabMeta {
    fn new() -> Self {
        Self {
            sequence: 0,
            history: Vec::new(),
            history_index: None,
            last_requested_url: None,
            connection_state: FyreConnectionState::Launch,
            active_lifecycle: None,
            last_commit: None,
            has_rendered_body: false,
        }
    }

    fn current_url(&self) -> Option<&str> {
        self.history_index
            .and_then(|idx| self.history.get(idx))
            .map(String::as_str)
            .or(self.last_requested_url.as_deref())
    }

    fn can_go_back(&self) -> bool {
        self.history_index.is_some_and(|idx| idx > 0)
    }

    fn can_go_forward(&self) -> bool {
        self.history_index.is_some_and(|idx| idx + 1 < self.history.len())
    }

    fn next_sequence(&mut self) -> u64 {
        self.sequence = if self.sequence == u64::MAX { 1 } else { self.sequence + 1 };
        self.sequence
    }
}

/// Full local VML 2.0 + VSS 1.0 mock host (`CRANE_HOST_MODE_LOCAL_VML = 0`) backed by `crane-mock`.
pub struct LocalVmlMockHost {
    /// Declared before `event_sink` so `CraneHostHandle::drop` runs before `event_sink` is freed.
    handle: CraneHostHandle,
    event_sink: Box<EventSink>,
    outcome_sink: Arc<Mutex<Option<DynamicRouteOutcome>>>,
    profile: FyreClientProfile,
    capabilities: FyreDialectCapabilities,
    lifecycle_store: FyreLifecycleTemplateStore,
    next_dialog_id: u64,
    tabs: BTreeMap<FyreTabId, TabMeta>,
    static_route_vml: BTreeMap<String, String>,
    dynamic_routes: BTreeMap<String, RouteHandler>,
    stylesheets: BTreeMap<String, RegisteredStylesheet>,
    cached_routes: HashSet<String>,
    simulated_route_status: BTreeMap<String, u16>,
    global_simulated_status: Option<u16>,
    pending_dialogs: BTreeMap<u64, FyreDialogRequest>,
    commit_subscribers: Vec<Sender<RenderCommit>>,
    event_subscribers: Vec<Sender<FyreHostEvent>>,
    input_callbacks: Vec<InputCallback>,
    dialog_callbacks: Vec<DialogCallback>,
}

impl Default for LocalVmlMockHost {
    fn default() -> Self {
        Self::new(FyreClientProfile::default())
    }
}

impl LocalVmlMockHost {
    #[must_use]
    pub fn new(profile: FyreClientProfile) -> Self {
        let event_sink = Box::new(EventSink::new());
        let sink_ptr: *mut c_void = (&raw const *event_sink).cast_mut().cast();
        let opts = CraneMockHostOptions {
            struct_size: u32::try_from(std::mem::size_of::<CraneMockHostOptions>())
                .expect("options struct fits in u32"),
            mode: CRANE_HOST_MODE_LOCAL_VML,
            dialect: CraneBytes::from_str(FYRE_DIALECT),
            on_event: Some(zig_event_trampoline),
            event_ctx: sink_ptr,
        };
        // SAFETY: `opts` is valid for the call and `event_sink` outlives `handle`.
        let raw_host = unsafe { ffi::crane_mock_host_create(&opts) };
        assert!(!raw_host.is_null(), "crane_mock_host_create returned NULL");
        // SAFETY: `raw_host` is a newly created valid `CraneMockHost`.
        unsafe {
            let _ = ffi::crane_mock_host_start(raw_host);
        }

        let capabilities = FyreDialectCapabilities::iced_default();
        let host = Self {
            handle: CraneHostHandle(raw_host),
            event_sink,
            outcome_sink: Arc::new(Mutex::new(None)),
            profile: profile.clone(),
            capabilities: capabilities.clone(),
            lifecycle_store: FyreLifecycleTemplateStore::new(),
            next_dialog_id: 1,
            tabs: BTreeMap::new(),
            static_route_vml: BTreeMap::new(),
            dynamic_routes: BTreeMap::new(),
            stylesheets: BTreeMap::new(),
            cached_routes: HashSet::new(),
            simulated_route_status: BTreeMap::new(),
            global_simulated_status: None,
            pending_dialogs: BTreeMap::new(),
            commit_subscribers: Vec::new(),
            event_subscribers: Vec::new(),
            input_callbacks: Vec::new(),
            dialog_callbacks: Vec::new(),
        };
        host.push_profile_to_zig(&profile);
        host.push_capabilities_to_zig(&capabilities);
        let _ = host.event_sink.drain();
        host
    }

    pub fn register_route<F>(&mut self, path: impl Into<String>, handler: F)
    where
        F: Fn(&FyreClientProfile) -> FyreRouteResponse + Send + Sync + 'static,
    {
        let key = path.into();
        let arc_handler: RouteHandler = Arc::new(handler);
        self.static_route_vml.remove(&key);
        self.dynamic_routes.insert(key.clone(), Arc::clone(&arc_handler));
        let ctx = Box::into_raw(Box::new(DynamicRouteCtx {
            handler: arc_handler,
            outcome_sink: Arc::clone(&self.outcome_sink),
        }));
        // SAFETY: `destroy_dynamic_route_ctx` frees `ctx` on eviction or host destruction.
        let status = unsafe {
            ffi::crane_mock_host_register_dynamic_route(
                self.handle.0,
                CraneBytes::from_str(&key),
                Some(zig_dynamic_route_trampoline),
                ctx.cast::<c_void>(),
                Some(destroy_dynamic_route_ctx),
                false,
            )
        };
        if status != CRANE_MOCK_OK {
            // SAFETY: Registration failed before Zig took ownership of `ctx`.
            unsafe { destroy_dynamic_route_ctx(ctx.cast::<c_void>()) };
        }
    }

    pub fn register_static_route(&mut self, path: impl Into<String>, vml: impl Into<String>) {
        let key = path.into();
        let body = vml.into();
        self.dynamic_routes.remove(&key);
        self.static_route_vml.insert(key.clone(), body.clone());
        // SAFETY: `self.handle.0` and string slices are valid for the call.
        unsafe {
            let _ = ffi::crane_mock_host_register_route(
                self.handle.0,
                CraneBytes::from_str(&key),
                CraneBytes::from_str(&body),
                false,
            );
        }
    }

    pub fn register_stylesheet(
        &mut self,
        path: impl Into<String>,
        content_type: impl Into<String>,
        body: impl Into<String>,
    ) {
        let (key, ct, text) = (path.into(), content_type.into(), body.into());
        self.stylesheets
            .insert(key.clone(), RegisteredStylesheet { content_type: ct.clone(), body: text.clone() });
        // SAFETY: Register in both online and offline stylesheet maps for PWA support.
        unsafe {
            for cached in [false, true] {
                let _ = ffi::crane_mock_host_register_stylesheet(
                    self.handle.0,
                    CraneBytes::from_str(&key),
                    CraneBytes::from_str(&ct),
                    CraneBytes::from_str(&text),
                    cached,
                );
            }
        }
    }

    pub fn set_simulated_offline(&mut self, offline: bool) {
        // SAFETY: `self.handle.0` is valid.
        unsafe { ffi::crane_mock_host_set_simulated_offline(self.handle.0, offline) };
    }

    #[must_use]
    pub fn is_simulated_offline(&self) -> bool {
        // SAFETY: `self.handle.0` is valid.
        unsafe { ffi::crane_mock_host_is_simulated_offline(self.handle.0) }
    }

    pub fn set_simulated_status(&mut self, path: impl Into<String>, status_code: Option<u16>) {
        let key = path.into();
        if let Some(code) = status_code {
            self.simulated_route_status.insert(key, code);
        } else {
            self.simulated_route_status.remove(&key);
        }
    }

    pub fn set_global_simulated_status(&mut self, status_code: Option<u16>) {
        self.global_simulated_status = status_code;
    }

    pub fn mark_cached_route(&mut self, path: impl Into<String>, vml: impl Into<String>) {
        let key = path.into();
        let body = vml.into();
        self.cached_routes.insert(key.clone());
        // SAFETY: `self.handle.0` and slices are valid.
        unsafe {
            let _ = ffi::crane_mock_host_register_route(
                self.handle.0,
                CraneBytes::from_str(&key),
                CraneBytes::from_str(&body),
                true,
            );
        }
    }

    #[must_use]
    pub fn is_route_cached(&self, path: &str) -> bool {
        self.cached_routes.contains(path)
    }

    pub fn clear_cache(&mut self) {
        self.cached_routes.clear();
        for (path, sheet) in &self.stylesheets {
            // SAFETY: Unregister then re-register online-only so offline lookup misses.
            unsafe {
                ffi::crane_mock_host_unregister_stylesheet(self.handle.0, CraneBytes::from_str(path));
                let _ = ffi::crane_mock_host_register_stylesheet(
                    self.handle.0,
                    CraneBytes::from_str(path),
                    CraneBytes::from_str(&sheet.content_type),
                    CraneBytes::from_str(&sheet.body),
                    false,
                );
            }
        }
    }

    pub fn on_input<F>(&mut self, callback: F)
    where
        F: FnMut(&mut Self, FyreTabId, &FyreInputEvent) + Send + 'static,
    {
        self.input_callbacks.push(Box::new(callback));
    }

    pub fn on_dialog_response<F>(&mut self, callback: F)
    where
        F: FnMut(&mut Self, u64, &FyreDialogResponse) + Send + 'static,
    {
        self.dialog_callbacks.push(Box::new(callback));
    }

    pub fn request_dialog(&mut self, tab_id: FyreTabId, kind: FyreDialogKind) -> FyreDialogRequest {
        let id = self.next_dialog_id;
        self.next_dialog_id = self.next_dialog_id.saturating_add(1);
        let req = FyreDialogRequest { id, tab_id, kind: kind.clone() };
        let (wire_kind, message, default_text) = match kind {
            FyreDialogKind::Alert(m) => (0u8, m, String::new()),
            FyreDialogKind::Confirm(m) => (1u8, m, String::new()),
            FyreDialogKind::Prompt { message, default_text } => (2u8, message, default_text),
        };
        let mut w = WireWriter::new();
        w.write_dialog_request(&WireDialogRequest {
            id,
            tab_id: tab_id.0,
            kind: wire_kind,
            message,
            default_text,
        });
        let bytes = w.into_bytes();
        // SAFETY: `self.handle.0` and wire bytes are valid for the call.
        unsafe { ffi::crane_mock_host_emit_dialog(self.handle.0, CraneBytes::from_slice(&bytes)) };
        self.drain_and_dispatch_zig_events(None);
        if let std::collections::btree_map::Entry::Vacant(entry) = self.pending_dialogs.entry(id) {
            entry.insert(req.clone());
            self.broadcast_event(FyreHostEvent::DialogRequested(req.clone()));
        }
        req
    }

    pub fn emit_console(&mut self, level: FyreConsoleLevel, message: &str) {
        // SAFETY: `self.handle.0` and slice are valid.
        unsafe {
            ffi::crane_mock_host_emit_console(self.handle.0, level as u8, CraneBytes::from_str(message));
        }
        self.drain_and_dispatch_zig_events(None);
    }

    pub fn emit_font_face(&mut self, font: &FyreFontFacePayload) {
        let mut w = WireWriter::new();
        w.write_font_face(font);
        let bytes = w.into_bytes();
        // SAFETY: `self.handle.0` and wire bytes are valid.
        unsafe { ffi::crane_mock_host_emit_font_face(self.handle.0, CraneBytes::from_slice(&bytes)) };
        self.drain_and_dispatch_zig_events(None);
    }

    pub fn simulate_connection_state(&mut self, tab_id: FyreTabId, state: FyreConnectionState) {
        let mut w = WireWriter::new();
        w.write_connection_state(tab_id.0, &state);
        let bytes = w.into_bytes();
        // SAFETY: `self.handle.0` and wire bytes are valid.
        unsafe {
            ffi::crane_mock_host_simulate_connection_state(
                self.handle.0,
                tab_id.0,
                CraneBytes::from_slice(&bytes),
            );
        }
        self.drain_and_dispatch_zig_events(None);
    }

    #[must_use]
    pub fn query_dialect_manifest(&self) -> Option<FyreDialectManifest> {
        let mut out = CraneOwnedBytes::empty();
        // SAFETY: `self.handle.0` and out-pointer are valid.
        let status = unsafe {
            ffi::crane_mock_host_query(self.handle.0, CRANE_QUERY_DIALECT_MANIFEST, 0, &mut out)
        };
        let guard = OwnedBytes::from_raw(out);
        (status == CRANE_MOCK_OK && !guard.as_slice().is_empty())
            .then(|| WireReader::new(guard.as_slice()).read_dialect_manifest().ok())
            .flatten()
    }

    #[must_use]
    pub fn dialect_manifest_to_json(manifest: &FyreDialectManifest) -> Option<String> {
        let mut w = WireWriter::new();
        w.write_dialect_manifest(manifest);
        let bytes = w.into_bytes();
        ffi::wire_to_json(CRANE_WIRE_KIND_DIALECT_MANIFEST, &bytes).ok()
    }

    #[must_use]
    pub fn query_devtools_info(&self) -> Option<FyreDevToolsInfo> {
        let mut out = CraneOwnedBytes::empty();
        // SAFETY: `self.handle.0` and out-pointer are valid.
        let status = unsafe {
            ffi::crane_mock_host_query(self.handle.0, CRANE_QUERY_DEVTOOLS_INFO, 0, &mut out)
        };
        let guard = OwnedBytes::from_raw(out);
        (status == CRANE_MOCK_OK && !guard.as_slice().is_empty())
            .then(|| WireReader::new(guard.as_slice()).read_devtools_info().ok())
            .flatten()
    }

    #[must_use]
    pub fn query_capability_ids(&self) -> Vec<String> {
        let mut out = CraneOwnedBytes::empty();
        // SAFETY: `self.handle.0` and out-pointer are valid.
        let status = unsafe {
            ffi::crane_mock_host_query(self.handle.0, CRANE_QUERY_CAPABILITY_IDS, 0, &mut out)
        };
        let guard = OwnedBytes::from_raw(out);
        if status == CRANE_MOCK_OK && !guard.as_slice().is_empty() {
            WireReader::new(guard.as_slice()).read_str_list().unwrap_or_default()
        } else {
            Vec::new()
        }
    }

    #[must_use]
    pub fn query_last_accept_header(&self) -> Option<String> {
        let mut out = CraneOwnedBytes::empty();
        // SAFETY: `self.handle.0` and out-pointer are valid.
        let status = unsafe {
            ffi::crane_mock_host_query(self.handle.0, CRANE_QUERY_LAST_ACCEPT_HEADER, 0, &mut out)
        };
        let guard = OwnedBytes::from_raw(out);
        (status == CRANE_MOCK_OK && !guard.as_slice().is_empty())
            .then(|| WireReader::new(guard.as_slice()).read_str().ok())
            .flatten()
    }

    #[must_use]
    pub fn allocate_node_ids(&mut self, tab_id: FyreTabId, count: u64) -> Option<FyreNodeId> {
        if !self.tabs.contains_key(&tab_id) || count == 0 {
            return None;
        }
        let mut base_id = 0u64;
        // SAFETY: `self.handle.0` and stack out-pointer are valid.
        let status = unsafe {
            ffi::crane_mock_host_allocate_node_ids(self.handle.0, tab_id.0, count, &mut base_id)
        };
        (status == CRANE_MOCK_OK && base_id > 0).then_some(FyreNodeId(base_id))
    }

    /// Applies `ops` atomically to `tab_id`'s live DOM via `crane_mock_host_emit_ops`.
    pub fn emit_ops(&mut self, tab_id: FyreTabId, ops: Vec<RenderOp>) -> Option<RenderCommit> {
        self.emit_ops_inner(tab_id, ops, None)
    }

    /// Applies `ops` with an explicit commit sequence number (for sequence-gap/wrap testing).
    pub fn emit_ops_with_sequence(
        &mut self,
        tab_id: FyreTabId,
        ops: Vec<RenderOp>,
        explicit_sequence: u64,
    ) -> Option<RenderCommit> {
        self.emit_ops_inner(tab_id, ops, Some(explicit_sequence))
    }

    fn emit_ops_inner(
        &mut self,
        tab_id: FyreTabId,
        ops: Vec<RenderOp>,
        explicit_seq: Option<u64>,
    ) -> Option<RenderCommit> {
        if !self.tabs.contains_key(&tab_id) {
            return None;
        }
        let wire_ops: Vec<WireRenderOp> = ops.iter().map(WireRenderOp::from_fyre).collect();
        let ops_bytes = encode_ops_list(&wire_ops).ok()?;
        let _ = self.event_sink.drain();
        let (has_explicit, seq_val) = match explicit_seq {
            Some(s) => (true, s),
            None => (false, 0),
        };
        // SAFETY: `self.handle.0` and `ops_bytes` are valid for the call.
        let status = unsafe {
            ffi::crane_mock_host_emit_ops(
                self.handle.0,
                tab_id.0,
                CraneBytes::from_slice(&ops_bytes),
                has_explicit,
                seq_val,
                ptr::null_mut(),
            )
        };
        if status != CRANE_MOCK_OK {
            return None;
        }
        let mut style_table: Vec<String> = Vec::new();
        let mut merged_ops: Vec<RenderOp> = ops;
        for ev in self.event_sink.drain() {
            if ev.kind == CRANE_EVENT_RENDER_COMMIT
                && ev.tab_id == tab_id.0
                && let Ok(wire_commit) = WireReader::new(&ev.payload).read_render_commit()
            {
                let is_style_only = !wire_commit.ops.is_empty()
                    && wire_commit.ops.iter().all(|o| {
                        matches!(
                            o,
                            WireRenderOp::SetInternedStyles { .. }
                                | WireRenderOp::SetResolvedStyles { .. }
                        )
                    });
                if is_style_only {
                    merge_style_commit(&wire_commit, &mut style_table, &mut merged_ops);
                }
            }
        }
        let commit = {
            let tab = self.tabs.get_mut(&tab_id)?;
            let sequence = match explicit_seq {
                Some(s) => {
                    tab.sequence = s;
                    s
                }
                None => tab.next_sequence(),
            };
            let commit = RenderCommit {
                tab_id,
                sequence,
                timestamp_ns: 0,
                style_table,
                ops: merged_ops,
                diagnostics: Vec::new(),
            };
            tab.last_commit = Some(commit.clone());
            commit
        };
        self.broadcast_commit(commit.clone());
        Some(commit)
    }

    #[must_use]
    pub fn history(&self, tab_id: FyreTabId) -> Option<&[String]> {
        self.tabs.get(&tab_id).map(|t| t.history.as_slice())
    }

    #[must_use]
    pub fn current_url(&self, tab_id: FyreTabId) -> Option<&str> {
        self.tabs.get(&tab_id).and_then(TabMeta::current_url)
    }

    #[must_use]
    pub fn can_go_back(&self, tab_id: FyreTabId) -> bool {
        self.tabs.get(&tab_id).is_some_and(TabMeta::can_go_back)
    }

    #[must_use]
    pub fn can_go_forward(&self, tab_id: FyreTabId) -> bool {
        self.tabs.get(&tab_id).is_some_and(TabMeta::can_go_forward)
    }

    #[must_use]
    pub fn last_commit(&self, tab_id: FyreTabId) -> Option<&RenderCommit> {
        self.tabs.get(&tab_id).and_then(|t| t.last_commit.as_ref())
    }

    #[must_use]
    pub fn active_lifecycle_template(
        &self,
        tab_id: FyreTabId,
    ) -> Option<(&FyreLifecycleTemplate, FyreLifecycleTemplateTier)> {
        self.tabs.get(&tab_id).and_then(|t| t.active_lifecycle.as_ref()).map(|(t, tier)| (t, *tier))
    }

    fn push_profile_to_zig(&self, profile: &FyreClientProfile) {
        let bytes = encode_client_profile(&WireClientProfile::from_fyre(profile));
        // SAFETY: `self.handle.0` and wire bytes are valid for the call.
        unsafe {
            ffi::crane_mock_host_set_client_profile(self.handle.0, CraneBytes::from_slice(&bytes));
        }
    }

    fn push_capabilities_to_zig(&self, capabilities: &FyreDialectCapabilities) {
        let mut w = WireWriter::new();
        w.write_dialect_capabilities(&capabilities.to_wire());
        let bytes = w.into_bytes();
        if let Some(probe) = capabilities.memoized_probe_arc() {
            let ctx = Box::into_raw(Box::new(ProbeCtx { probe }));
            // SAFETY: `destroy_probe_ctx` frees `ctx` on replacement or host destroy.
            unsafe {
                ffi::crane_mock_host_set_dialect_capabilities(
                    self.handle.0,
                    CraneBytes::from_slice(&bytes),
                    Some(zig_probe_trampoline),
                    ctx.cast::<c_void>(),
                    Some(destroy_probe_ctx),
                );
            }
        } else {
            // SAFETY: `self.handle.0` and wire bytes are valid.
            unsafe {
                ffi::crane_mock_host_set_dialect_capabilities(
                    self.handle.0,
                    CraneBytes::from_slice(&bytes),
                    None,
                    ptr::null_mut(),
                    None,
                );
            }
        }
    }

    fn query_tab_tree_raw(&self, tab_id: FyreTabId) -> Option<WireSubtreeNode> {
        let mut out = CraneOwnedBytes::empty();
        // SAFETY: `self.handle.0` and out-pointer are valid.
        let status = unsafe {
            ffi::crane_mock_host_query(self.handle.0, CRANE_QUERY_TAB_TREE, tab_id.0, &mut out)
        };
        let guard = OwnedBytes::from_raw(out);
        (status == CRANE_MOCK_OK && !guard.as_slice().is_empty())
            .then(|| WireReader::new(guard.as_slice()).read_subtree_node().ok())
            .flatten()
    }

    fn query_tab_history(&self, tab_id: FyreTabId) -> Option<WireTabHistory> {
        let mut out = CraneOwnedBytes::empty();
        // SAFETY: `self.handle.0` and out-pointer are valid.
        let status = unsafe {
            ffi::crane_mock_host_query(self.handle.0, CRANE_QUERY_TAB_HISTORY, tab_id.0, &mut out)
        };
        let guard = OwnedBytes::from_raw(out);
        (status == CRANE_MOCK_OK && !guard.as_slice().is_empty())
            .then(|| WireReader::new(guard.as_slice()).read_tab_history().ok())
            .flatten()
    }

    fn refresh_tab_history(&mut self, tab_id: FyreTabId) {
        if let Some(hist) = self.query_tab_history(tab_id)
            && let Some(tab) = self.tabs.get_mut(&tab_id)
        {
            tab.history = hist.urls;
            tab.history_index =
                usize::try_from(hist.current_index).ok().filter(|&i| i < tab.history.len());
        }
    }

    fn emit_simulated_failure(
        &mut self,
        tab_id: FyreTabId,
        url: &str,
        status_code: Option<u16>,
        message: String,
        is_offline: bool,
    ) {
        let mut w = WireWriter::new();
        w.write_navigation_failure(&WireNavigationFailure {
            tab_id: tab_id.0,
            url: url.to_owned(),
            message,
            status_code: status_code.map(i32::from),
            is_offline,
        });
        let bytes = w.into_bytes();
        // SAFETY: `self.handle.0` and wire bytes are valid.
        unsafe {
            ffi::crane_mock_host_emit_navigation_failure(
                self.handle.0,
                tab_id.0,
                CraneBytes::from_slice(&bytes),
            );
        }
        self.drain_and_dispatch_zig_events(Some(url));
    }

    fn drain_and_dispatch_zig_events(&mut self, navigated_url: Option<&str>) {
        let raw_events = self.event_sink.drain();
        let dyn_outcome = self.outcome_sink.lock().ok().and_then(|mut g| g.take());
        let is_offline = self.is_simulated_offline();

        let mut pending_commits: BTreeMap<FyreTabId, RenderCommit> = BTreeMap::new();
        let mut commit_order: Vec<FyreTabId> = Vec::new();
        let mut nav_events: Vec<WireNavigationEvent> = Vec::new();
        let mut nav_failures: Vec<WireNavigationFailure> = Vec::new();
        let mut dialog_requests: Vec<FyreDialogRequest> = Vec::new();
        let mut console_events: Vec<FyreConsoleMessage> = Vec::new();
        let mut font_events: Vec<(FyreTabId, FyreFontFacePayload)> = Vec::new();
        let mut conn_changes: Vec<(FyreTabId, FyreConnectionState)> = Vec::new();
        let mut had_reset: HashSet<FyreTabId> = HashSet::new();

        if let Some(url) = navigated_url {
            self.lifecycle_store.set_origin_from_url(url);
        }

        for ev in raw_events {
            let tab_id = FyreTabId(ev.tab_id);
            match ev.kind {
                CRANE_EVENT_RENDER_COMMIT => {
                    let Ok(wire_commit) = WireReader::new(&ev.payload).read_render_commit() else {
                        continue;
                    };
                    if let Some(WireRenderOp::ResetDocument(wire_root)) = wire_commit.ops.first() {
                        had_reset.insert(tab_id);
                        let (root, head_meta, diagnostics) = unwrap_zig_document_node(wire_root);
                        self.lifecycle_store
                            .set_live_templates(head_meta.lifecycle_templates.clone(), true);
                        for ff in head_meta.font_faces {
                            font_events.push((tab_id, ff));
                        }
                        let mut ops = Vec::with_capacity(wire_commit.ops.len());
                        ops.push(RenderOp::ResetDocument { root });
                        for extra_op in wire_commit.ops.iter().skip(1) {
                            ops.push(extra_op.to_fyre());
                        }
                        if let Some(tab) = self.tabs.get_mut(&tab_id) {
                            let seq = tab.next_sequence();
                            tab.has_rendered_body = true;
                            let commit = RenderCommit {
                                tab_id,
                                sequence: seq,
                                timestamp_ns: wire_commit.timestamp_ns,
                                style_table: wire_commit.style_table,
                                ops,
                                diagnostics,
                            };
                            tab.last_commit = Some(commit.clone());
                            if !pending_commits.contains_key(&tab_id) {
                                commit_order.push(tab_id);
                            }
                            pending_commits.insert(tab_id, commit);
                        }
                    } else if let Some(existing) = pending_commits.get_mut(&tab_id) {
                        merge_style_commit(&wire_commit, &mut existing.style_table, &mut existing.ops);
                        if let Some(tab) = self.tabs.get_mut(&tab_id) {
                            tab.last_commit = Some(existing.clone());
                        }
                    } else if let Some(tab) = self.tabs.get_mut(&tab_id) {
                        let ops: Vec<RenderOp> =
                            wire_commit.ops.iter().map(WireRenderOp::to_fyre).collect();
                        if !ops.is_empty() {
                            let seq = tab.next_sequence();
                            let commit = RenderCommit {
                                tab_id,
                                sequence: seq,
                                timestamp_ns: wire_commit.timestamp_ns,
                                style_table: wire_commit.style_table,
                                ops,
                                diagnostics: Vec::new(),
                            };
                            tab.last_commit = Some(commit.clone());
                            commit_order.push(tab_id);
                            pending_commits.insert(tab_id, commit);
                        }
                    }
                }
                CRANE_EVENT_NAVIGATION => {
                    if let Ok(nav) = WireReader::new(&ev.payload).read_navigation_event() {
                        nav_events.push(nav);
                    }
                }
                CRANE_EVENT_NAVIGATION_FAILURE => {
                    if let Ok(fail) = WireReader::new(&ev.payload).read_navigation_failure() {
                        nav_failures.push(fail);
                    }
                }
                CRANE_EVENT_DIALOG_REQUEST => {
                    if let Ok(wire_req) = WireReader::new(&ev.payload).read_dialog_request() {
                        let kind = match wire_req.kind {
                            1 => FyreDialogKind::Confirm(wire_req.message),
                            2 => FyreDialogKind::Prompt {
                                message: wire_req.message,
                                default_text: wire_req.default_text,
                            },
                            _ => FyreDialogKind::Alert(wire_req.message),
                        };
                        dialog_requests.push(FyreDialogRequest {
                            id: wire_req.id,
                            tab_id: FyreTabId(wire_req.tab_id),
                            kind,
                        });
                    }
                }
                CRANE_EVENT_CONSOLE => {
                    if let Ok(msg) = WireReader::new(&ev.payload).read_console_event() {
                        console_events.push(msg);
                    }
                }
                CRANE_EVENT_CONNECTION_STATE => {
                    if let Ok(state) = WireReader::new(&ev.payload).read_connection_state() {
                        conn_changes.push((tab_id, state));
                    }
                }
                CRANE_EVENT_FONT_FACE => {
                    if let Ok(ff) = WireReader::new(&ev.payload).read_font_face() {
                        font_events.push((tab_id, ff));
                    }
                }
                _ => {}
            }
        }

        // Flush any Tier-2 disk-cache diagnostics.
        for diag in self.lifecycle_store.take_diagnostics() {
            self.broadcast_event(FyreHostEvent::Diagnostic { tab_id: None, diagnostic: diag });
        }

        // Automatic PWA cache-on-fetch when online navigation succeeds.
        if !is_offline && !had_reset.is_empty() {
            let cache_entry = match dyn_outcome.as_ref() {
                Some(DynamicRouteOutcome::Ok { url, vml }) => Some((url.clone(), vml.clone())),
                _ => navigated_url
                    .and_then(|u| self.static_route_vml.get(u).map(|v| (u.to_owned(), v.clone()))),
            };
            if let Some((url, vml)) = cache_entry {
                self.cached_routes.insert(url.clone());
                // SAFETY: Cache route in Zig's offline map without disturbing online routes.
                unsafe {
                    let _ = ffi::crane_mock_host_register_route(
                        self.handle.0,
                        CraneBytes::from_str(&url),
                        CraneBytes::from_str(&vml),
                        true,
                    );
                }
            }
        }

        for tab_id in commit_order {
            if let Some(commit) = pending_commits.remove(&tab_id) {
                if had_reset.contains(&tab_id)
                    && self.tabs.get_mut(&tab_id).and_then(|t| t.active_lifecycle.take()).is_some()
                {
                    self.broadcast_event(FyreHostEvent::LifecycleTemplateChanged {
                        tab_id,
                        active: None,
                    });
                }
                self.broadcast_commit(commit);
            }
        }

        for nav in nav_events {
            let tab_id = FyreTabId(nav.tab_id);
            self.refresh_tab_history(tab_id);
            // Per SPEC.md §9.4: a route served successfully from PWA offline cache stays Connected!
            let conn_state = FyreConnectionState::Connected;
            let (can_go_back, can_go_forward) = if let Some(tab) = self.tabs.get_mut(&tab_id) {
                tab.connection_state = conn_state.clone();
                (tab.can_go_back(), tab.can_go_forward())
            } else {
                (false, false)
            };
            self.broadcast_event(FyreHostEvent::ConnectionChanged { tab_id, state: conn_state });
            self.broadcast_event(FyreHostEvent::Navigation(FyreNavigationEvent::Committed {
                tab_id,
                url: nav.url,
                title: nav.title,
                entry_index: nav.entry_index,
                entry_key: nav.entry_key,
                can_go_back,
                can_go_forward,
                presentation_hint: nav.presentation_hint,
                navigation_kind: nav.kind,
            }));
        }

        for req in dialog_requests {
            self.next_dialog_id = self.next_dialog_id.max(req.id.saturating_add(1));
            self.pending_dialogs.insert(req.id, req.clone());
            self.broadcast_event(FyreHostEvent::DialogRequested(req));
        }

        for msg in console_events {
            let diag = msg.to_diagnostic();
            self.broadcast_event(FyreHostEvent::Console(msg));
            self.broadcast_event(FyreHostEvent::Diagnostic { tab_id: None, diagnostic: diag });
        }

        for (tab_id, font) in font_events {
            self.broadcast_event(FyreHostEvent::FontFace { tab_id, font });
        }

        for (tab_id, state) in conn_changes {
            if let Some(tab) = self.tabs.get_mut(&tab_id) {
                tab.connection_state = state.clone();
            }
            self.broadcast_event(FyreHostEvent::ConnectionChanged { tab_id, state });
        }

        for fail in nav_failures {
            let tab_id = FyreTabId(fail.tab_id);
            let (status_code, message, template_kind, conn_state, offline_flag) = if fail.is_offline
            {
                let state = FyreConnectionState::Disconnected { reason: Some(fail.message.clone()) };
                (None, fail.message, FyreLifecycleTemplateKind::Disconnected, state, true)
            } else if let Some(DynamicRouteOutcome::Error { status_code, message }) =
                dyn_outcome.as_ref()
            {
                let kind = if *status_code == 404 {
                    FyreLifecycleTemplateKind::NotFound
                } else {
                    FyreLifecycleTemplateKind::Error
                };
                let state = FyreConnectionState::Error {
                    status_code: Some(*status_code),
                    message: message.clone(),
                    failed_url: Some(fail.url.clone()),
                };
                (Some(*status_code), message.clone(), kind, state, false)
            } else {
                let code = fail.status_code.and_then(|c| u16::try_from(c).ok()).or_else(|| {
                    (fail.message.contains("No VML route registered")
                        || fail.message.contains("No route registered"))
                    .then_some(404)
                });
                let kind = if code == Some(404) {
                    FyreLifecycleTemplateKind::NotFound
                } else {
                    FyreLifecycleTemplateKind::Error
                };
                let state = FyreConnectionState::Error {
                    status_code: code,
                    message: fail.message.clone(),
                    failed_url: Some(fail.url.clone()),
                };
                (code, fail.message, kind, state, false)
            };

            let resolved_tpl =
                self.lifecycle_store.resolve(template_kind).map(|(tpl, tier)| (tpl.clone(), tier));
            if let Some(tab) = self.tabs.get_mut(&tab_id) {
                tab.connection_state = conn_state.clone();
                tab.active_lifecycle.clone_from(&resolved_tpl);
            }
            self.broadcast_event(FyreHostEvent::ConnectionChanged { tab_id, state: conn_state });
            self.broadcast_event(FyreHostEvent::LifecycleTemplateChanged {
                tab_id,
                active: resolved_tpl,
            });
            self.broadcast_event(FyreHostEvent::Navigation(FyreNavigationEvent::Failed {
                tab_id,
                url: fail.url,
                status_code,
                message,
                is_offline: offline_flag,
            }));
        }
    }

    fn broadcast_commit(&mut self, commit: RenderCommit) {
        self.commit_subscribers.retain(|tx| tx.send(commit.clone()).is_ok());
        self.broadcast_event(FyreHostEvent::Commit(commit));
    }

    fn broadcast_event(&mut self, event: FyreHostEvent) {
        self.event_subscribers.retain(|tx| tx.send(event.clone()).is_ok());
    }
}

impl FyreHost for LocalVmlMockHost {
    fn start(&mut self) -> Result<(), c_int> {
        // SAFETY: `self.handle.0` is valid.
        let status = unsafe { ffi::crane_mock_host_start(self.handle.0) };
        if status == CRANE_MOCK_OK { Ok(()) } else { Err(status) }
    }

    fn shutdown(&mut self) {
        // SAFETY: `self.handle.0` is valid.
        unsafe { ffi::crane_mock_host_shutdown(self.handle.0) };
    }

    fn create_tab(&mut self, initial_url: Option<&str>) -> FyreTabId {
        let mut raw_tab_id = 0u64;
        // SAFETY: `self.handle.0` and out-pointer are valid.
        let status = unsafe {
            ffi::crane_mock_host_create_tab(self.handle.0, CraneBytes::empty(), &mut raw_tab_id)
        };
        assert_eq!(status, CRANE_MOCK_OK, "crane_mock_host_create_tab failed");
        let tab_id = FyreTabId(raw_tab_id);
        self.tabs.insert(tab_id, TabMeta::new());
        if let Some(url) = initial_url {
            self.navigate(tab_id, url);
        }
        tab_id
    }

    fn close_tab(&mut self, tab_id: FyreTabId) {
        // Auto-cancel pending dialogs belonging to `tab_id` (`SPEC.md` §9.2).
        let to_cancel: Vec<u64> = self
            .pending_dialogs
            .iter()
            .filter(|(_, req)| req.tab_id == tab_id)
            .map(|(&id, _)| id)
            .collect();
        for req_id in to_cancel {
            let _ = self.respond_dialog(req_id, FyreDialogResponse::Dismissed);
        }
        // SAFETY: `self.handle.0` is valid.
        unsafe { ffi::crane_mock_host_close_tab(self.handle.0, tab_id.0) };
        let _ = self.event_sink.drain();
        self.tabs.remove(&tab_id);
    }

    fn navigate(&mut self, tab_id: FyreTabId, url: &str) {
        if !self.tabs.contains_key(&tab_id) {
            return;
        }
        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.last_requested_url = Some(url.to_owned());
            tab.connection_state = FyreConnectionState::Connecting;
        }
        self.broadcast_event(FyreHostEvent::Navigation(FyreNavigationEvent::Started {
            tab_id,
            url: url.to_owned(),
        }));
        self.broadcast_event(FyreHostEvent::ConnectionChanged {
            tab_id,
            state: FyreConnectionState::Connecting,
        });

        let offline = self.is_simulated_offline();
        if offline && !self.cached_routes.contains(url) {
            self.emit_simulated_failure(
                tab_id,
                url,
                None,
                "The Internet connection appears to be offline.".to_owned(),
                true,
            );
            return;
        }
        if !offline
            && let Some(status) =
                self.simulated_route_status.get(url).copied().or(self.global_simulated_status)
        {
            let msg = match status {
                404 => format!("Simulated HTTP 404 Not Found for '{url}'."),
                503 => format!("Simulated HTTP 503 Service Unavailable for '{url}'."),
                other => format!("Simulated HTTP {other} error for '{url}'."),
            };
            self.emit_simulated_failure(tab_id, url, Some(status), msg, false);
            return;
        }
        // SAFETY: `self.handle.0` and `url` slice are valid.
        unsafe { ffi::crane_mock_host_navigate(self.handle.0, tab_id.0, CraneBytes::from_str(url)) };
        self.drain_and_dispatch_zig_events(Some(url));
    }

    fn go_back(&mut self, tab_id: FyreTabId) -> bool {
        self.go_history(tab_id, -1)
    }

    fn go_forward(&mut self, tab_id: FyreTabId) -> bool {
        self.go_history(tab_id, 1)
    }

    fn go_history(&mut self, tab_id: FyreTabId, delta: i64) -> bool {
        let clamped = delta.clamp(-1024, 1024);
        if clamped == 0 {
            return false;
        }
        let target = self.tabs.get(&tab_id).and_then(|t| {
            let cur = i64::try_from(t.history_index?).ok()?;
            let next = usize::try_from(cur.checked_add(clamped)?).ok()?;
            t.history.get(next).cloned()
        });
        let Some(target_url) = target else {
            return false;
        };
        self.broadcast_event(FyreHostEvent::Navigation(FyreNavigationEvent::Started {
            tab_id,
            url: target_url.clone(),
        }));
        // SAFETY: `self.handle.0` is valid.
        unsafe { ffi::crane_mock_host_go_history(self.handle.0, tab_id.0, clamped) };
        self.drain_and_dispatch_zig_events(Some(&target_url));
        true
    }

    fn reload(&mut self, tab_id: FyreTabId) {
        let url = self.current_url(tab_id).map(str::to_owned);
        if let Some(ref u) = url {
            self.broadcast_event(FyreHostEvent::Navigation(FyreNavigationEvent::Started {
                tab_id,
                url: u.clone(),
            }));
        }
        // SAFETY: `self.handle.0` is valid.
        unsafe { ffi::crane_mock_host_reload(self.handle.0, tab_id.0) };
        self.drain_and_dispatch_zig_events(url.as_deref());
    }

    fn pop_to_root(&mut self, tab_id: FyreTabId) -> bool {
        let Some(idx) = self.tabs.get(&tab_id).and_then(|t| t.history_index) else {
            return false;
        };
        if idx == 0 {
            return false;
        }
        let delta = -i64::try_from(idx).unwrap_or(1024);
        self.go_history(tab_id, delta)
    }

    fn request_resync(&mut self, tab_id: FyreTabId) {
        // SAFETY: `self.handle.0` is valid.
        unsafe { ffi::crane_mock_host_request_resync(self.handle.0, tab_id.0) };
        self.drain_and_dispatch_zig_events(None);
    }

    fn dispatch_input(&mut self, tab_id: FyreTabId, event: FyreInputEvent) {
        // Validate CustomEvent / AttributeMutation JSON strictly (`FYRE-EVT-001`).
        match &event {
            FyreInputEvent::CustomEvent { node_id, name, detail_json: Some(json) } => {
                if let Err(diag) = validate_custom_event_json(*node_id, name, json) {
                    self.broadcast_event(FyreHostEvent::Diagnostic {
                        tab_id: Some(tab_id),
                        diagnostic: *diag,
                    });
                    return;
                }
            }
            FyreInputEvent::AttributeMutation {
                node_id,
                event_name,
                detail_json: Some(json),
                ..
            } => {
                if let Err(diag) = validate_custom_event_json(*node_id, event_name, json) {
                    self.broadcast_event(FyreHostEvent::Diagnostic {
                        tab_id: Some(tab_id),
                        diagnostic: *diag,
                    });
                    return;
                }
            }
            _ => {}
        }

        let wire = encode_input_event(&event);
        // SAFETY: `self.handle.0` and `wire` are valid.
        unsafe {
            ffi::crane_mock_host_dispatch_input(self.handle.0, tab_id.0, CraneBytes::from_slice(&wire));
        }
        self.drain_and_dispatch_zig_events(None);

        let mut callbacks = std::mem::take(&mut self.input_callbacks);
        for cb in &mut callbacks {
            cb(self, tab_id, &event);
        }
        self.input_callbacks = callbacks;
    }

    fn respond_dialog(&mut self, request_id: u64, response: FyreDialogResponse) -> bool {
        if self.pending_dialogs.remove(&request_id).is_none() {
            return false;
        }
        let wire_resp = match &response {
            FyreDialogResponse::Accepted(text) => {
                WireDialogResponse { accepted: true, text: text.clone() }
            }
            FyreDialogResponse::Dismissed => WireDialogResponse { accepted: false, text: None },
        };
        let mut w = WireWriter::new();
        w.write_dialog_response(&wire_resp);
        let bytes = w.into_bytes();
        // SAFETY: `self.handle.0` and wire bytes are valid.
        unsafe {
            ffi::crane_mock_host_respond_dialog(
                self.handle.0,
                request_id,
                CraneBytes::from_slice(&bytes),
            );
        }
        self.drain_and_dispatch_zig_events(None);
        let mut callbacks = std::mem::take(&mut self.dialog_callbacks);
        for cb in &mut callbacks {
            cb(self, request_id, &response);
        }
        self.dialog_callbacks = callbacks;
        true
    }

    fn set_client_profile(&mut self, profile: FyreClientProfile) {
        self.profile = profile.clone();
        self.push_profile_to_zig(&profile);
        self.drain_and_dispatch_zig_events(None);
    }

    fn client_profile(&self) -> &FyreClientProfile {
        &self.profile
    }

    fn set_dialect_capabilities(&mut self, capabilities: FyreDialectCapabilities) {
        self.capabilities = capabilities.clone();
        self.push_capabilities_to_zig(&capabilities);
        self.drain_and_dispatch_zig_events(None);
    }

    fn register_dialect_manifest(&mut self, manifest: &FyreDialectManifest) -> Result<(), c_int> {
        let mut w = WireWriter::new();
        w.write_dialect_manifest(manifest);
        let bytes = w.into_bytes();
        // SAFETY: `self.handle.0` and wire bytes are valid.
        let status = unsafe {
            ffi::crane_mock_host_register_dialect_manifest(
                self.handle.0,
                CraneBytes::from_slice(&bytes),
            )
        };
        if status == CRANE_MOCK_OK { Ok(()) } else { Err(status) }
    }

    fn set_preferences(&mut self, prefs: FyreUserPreferences) {
        let mut w = WireWriter::new();
        w.write_user_preferences(&prefs);
        let bytes = w.into_bytes();
        // SAFETY: `self.handle.0` and wire bytes are valid.
        unsafe {
            ffi::crane_mock_host_set_preferences(self.handle.0, CraneBytes::from_slice(&bytes));
        }
        self.drain_and_dispatch_zig_events(None);
    }

    fn set_css_env(&mut self, tab_id: FyreTabId, env: FyreCssEnv) {
        let mut w = WireWriter::new();
        w.write_css_env(&env);
        let bytes = w.into_bytes();
        // SAFETY: `self.handle.0` and wire bytes are valid.
        unsafe {
            ffi::crane_mock_host_set_css_env(
                self.handle.0,
                tab_id.0,
                CraneBytes::from_slice(&bytes),
            );
        }
    }

    fn notify_layout_updated(&mut self, tab_id: FyreTabId) {
        // SAFETY: `self.handle.0` is valid.
        unsafe { ffi::crane_mock_host_notify_layout_updated(self.handle.0, tab_id.0) };
    }

    fn notify_memory_pressure(&mut self, level: FyreMemoryPressureLevel) {
        // SAFETY: `self.handle.0` is valid.
        unsafe { ffi::crane_mock_host_notify_memory_pressure(self.handle.0, level as u8) };
    }

    fn flush_storage(&mut self) {
        self.lifecycle_store.flush_to_disk();
        // SAFETY: `self.handle.0` is valid.
        unsafe { ffi::crane_mock_host_flush_storage(self.handle.0) };
    }

    fn set_network_reachability(&mut self, state: FyreReachabilityState) {
        let mut w = WireWriter::new();
        w.write_reachability(&state);
        let bytes = w.into_bytes();
        // SAFETY: `self.handle.0` and wire bytes are valid.
        unsafe {
            ffi::crane_mock_host_set_network_reachability(
                self.handle.0,
                CraneBytes::from_slice(&bytes),
            );
        }
    }

    fn set_viewport(&mut self, tab_id: FyreTabId, metrics: FyreViewportMetrics) {
        // SAFETY: `self.handle.0` is valid.
        unsafe { ffi::crane_mock_host_set_viewport(self.handle.0, tab_id.0, metrics.to_ffi()) };
    }

    fn set_visibility(&mut self, tab_id: FyreTabId, visible: bool) {
        // SAFETY: `self.handle.0` is valid.
        unsafe { ffi::crane_mock_host_set_visibility(self.handle.0, tab_id.0, visible) };
    }

    fn register_capability_id(&mut self, capability_id: &str) {
        // SAFETY: `self.handle.0` and slice are valid.
        unsafe {
            ffi::crane_mock_host_register_capability_id(
                self.handle.0,
                CraneBytes::from_str(capability_id),
            );
        }
    }

    fn unregister_capability_id(&mut self, capability_id: &str) {
        // SAFETY: `self.handle.0` and slice are valid.
        unsafe {
            ffi::crane_mock_host_unregister_capability_id(
                self.handle.0,
                CraneBytes::from_str(capability_id),
            );
        }
    }

    fn set_capability_hook(&mut self, hook: Option<CapabilityHookFn>) {
        if let Some(h) = hook {
            let ctx = Box::into_raw(Box::new(CapabilityHookCtx { hook: h }));
            // SAFETY: `destroy_capability_ctx` frees `ctx` on replacement or drop.
            unsafe {
                ffi::crane_mock_host_set_capability_hook(
                    self.handle.0,
                    Some(zig_capability_trampoline),
                    ctx.cast::<c_void>(),
                    Some(destroy_capability_ctx),
                );
            }
        } else {
            // SAFETY: Clearing hook with null pointers.
            unsafe {
                ffi::crane_mock_host_set_capability_hook(self.handle.0, None, ptr::null_mut(), None);
            }
        }
    }

    fn invoke_capability(
        &self,
        capability_id: &str,
        method: &str,
        payload_json: &str,
    ) -> Result<String, String> {
        let mut out = CraneOwnedBytes::empty();
        // SAFETY: `self.handle.0`, slices, and out-pointer are valid.
        let status = unsafe {
            ffi::crane_mock_host_invoke_capability(
                self.handle.0,
                CraneBytes::from_str(capability_id),
                CraneBytes::from_str(method),
                CraneBytes::from_str(payload_json),
                &mut out,
            )
        };
        let guard = OwnedBytes::from_raw(out);
        if status == CRANE_MOCK_OK {
            Ok(guard.to_string_lossy())
        } else {
            Err(format!("crane_mock_host_invoke_capability failed with status {status}"))
        }
    }

    fn set_native_function_hook(&mut self, hook: Option<NativeFunctionHookFn>) {
        if let Some(h) = hook {
            let ctx = Box::into_raw(Box::new(NativeFunctionHookCtx { hook: h }));
            // SAFETY: `destroy_native_fn_ctx` frees `ctx` on replacement or drop.
            unsafe {
                ffi::crane_mock_host_set_native_function_hook(
                    self.handle.0,
                    Some(zig_native_function_trampoline),
                    ctx.cast::<c_void>(),
                    Some(destroy_native_fn_ctx),
                );
            }
        } else {
            // SAFETY: Clearing hook with null pointers.
            unsafe {
                ffi::crane_mock_host_set_native_function_hook(
                    self.handle.0,
                    None,
                    ptr::null_mut(),
                    None,
                );
            }
        }
    }

    fn invoke_native_function(
        &self,
        tab_id: FyreTabId,
        node_id: FyreNodeId,
        fn_name: &str,
        arg_json: &str,
    ) -> Result<String, String> {
        let mut out = CraneOwnedBytes::empty();
        // SAFETY: `self.handle.0`, slices, and out-pointer are valid.
        let status = unsafe {
            ffi::crane_mock_host_invoke_native_function(
                self.handle.0,
                tab_id.0,
                node_id.0,
                CraneBytes::from_str(fn_name),
                CraneBytes::from_str(arg_json),
                &mut out,
            )
        };
        let guard = OwnedBytes::from_raw(out);
        if status == CRANE_MOCK_OK {
            Ok(guard.to_string_lossy())
        } else {
            Err(format!("crane_mock_host_invoke_native_function failed with status {status}"))
        }
    }

    fn start_devtools(&mut self, options: &FyreDevToolsOptions) -> Result<FyreDevToolsInfo, String> {
        let mut w = WireWriter::new();
        w.write_devtools_options(options);
        let bytes = w.into_bytes();
        let mut out = CraneOwnedBytes::empty();
        // SAFETY: `self.handle.0`, slices, and out-pointer are valid.
        let status = unsafe {
            ffi::crane_mock_host_start_devtools(
                self.handle.0,
                CraneBytes::from_slice(&bytes),
                &mut out,
            )
        };
        let guard = OwnedBytes::from_raw(out);
        if status != CRANE_MOCK_OK {
            return Err(format!("crane_mock_host_start_devtools failed with status {status}"));
        }
        WireReader::new(guard.as_slice())
            .read_devtools_info()
            .map_err(|e| format!("Failed decoding DevToolsInfo: {e:?}"))
    }

    fn stop_devtools(&mut self) {
        // SAFETY: `self.handle.0` is valid.
        unsafe { ffi::crane_mock_host_stop_devtools(self.handle.0) };
    }

    fn load_vml_with_hint(
        &mut self,
        tab_id: FyreTabId,
        url: &str,
        vml: &str,
        hint: FyrePresentationHint,
    ) -> bool {
        if !self.tabs.contains_key(&tab_id) {
            return false;
        }
        // SAFETY: `self.handle.0` and slices are valid.
        let status = unsafe {
            ffi::crane_mock_host_load_vml_ex(
                self.handle.0,
                tab_id.0,
                CraneBytes::from_str(url),
                CraneBytes::from_str(vml),
                hint as u8,
                ptr::null_mut(),
            )
        };
        self.drain_and_dispatch_zig_events(Some(url));
        status == CRANE_MOCK_OK
    }

    fn node_snapshot(&self, tab_id: FyreTabId) -> Option<FyreSubtreeNode> {
        let raw = self.query_tab_tree_raw(tab_id)?;
        let (root, _, _) = unwrap_zig_document_node(&raw);
        Some(root)
    }

    fn connection_state(&self, tab_id: FyreTabId) -> Option<FyreConnectionState> {
        self.tabs.get(&tab_id).map(|t| t.connection_state.clone())
    }

    fn pending_dialogs(&self) -> Vec<FyreDialogRequest> {
        self.pending_dialogs.values().cloned().collect()
    }

    fn lifecycle_templates(&self) -> &FyreLifecycleTemplateStore {
        &self.lifecycle_store
    }

    fn lifecycle_templates_mut(&mut self) -> &mut FyreLifecycleTemplateStore {
        &mut self.lifecycle_store
    }

    fn subscribe_commits(&mut self) -> Receiver<RenderCommit> {
        let (tx, rx) = mpsc::channel();
        self.commit_subscribers.push(tx);
        rx
    }

    fn subscribe_events(&mut self) -> Receiver<FyreHostEvent> {
        let (tx, rx) = mpsc::channel();
        self.event_subscribers.push(tx);
        rx
    }
}

// ============================================================================
// ProgrammaticMockHost (CRANE_HOST_MODE_PROGRAMMATIC = 1)
// ============================================================================

/// Programmatic mock host (`CRANE_HOST_MODE_PROGRAMMATIC = 1`) for unit and conformance tests
/// needing direct wire emission of commits, navigation events, dialogs, fonts, and failures.
pub struct ProgrammaticMockHost {
    handle: CraneHostHandle,
    event_sink: Box<EventSink>,
    profile: FyreClientProfile,
    lifecycle_store: FyreLifecycleTemplateStore,
    pending_dialogs: BTreeMap<u64, FyreDialogRequest>,
    connection_states: BTreeMap<FyreTabId, FyreConnectionState>,
    commit_subscribers: Vec<Sender<RenderCommit>>,
    event_subscribers: Vec<Sender<FyreHostEvent>>,
}

impl Default for ProgrammaticMockHost {
    fn default() -> Self {
        Self::new(FyreClientProfile::default())
    }
}

impl ProgrammaticMockHost {
    #[must_use]
    pub fn new(profile: FyreClientProfile) -> Self {
        let event_sink = Box::new(EventSink::new());
        let sink_ptr: *mut c_void = (&raw const *event_sink).cast_mut().cast();
        let opts = CraneMockHostOptions {
            struct_size: u32::try_from(std::mem::size_of::<CraneMockHostOptions>())
                .expect("options struct fits in u32"),
            mode: CRANE_HOST_MODE_PROGRAMMATIC,
            dialect: CraneBytes::from_str(FYRE_DIALECT),
            on_event: Some(zig_event_trampoline),
            event_ctx: sink_ptr,
        };
        // SAFETY: `opts` is valid and `event_sink` outlives `handle`.
        let raw_host = unsafe { ffi::crane_mock_host_create(&opts) };
        assert!(!raw_host.is_null(), "crane_mock_host_create(programmatic) returned NULL");
        // SAFETY: `raw_host` is valid.
        unsafe {
            let _ = ffi::crane_mock_host_start(raw_host);
        }
        Self {
            handle: CraneHostHandle(raw_host),
            event_sink,
            profile,
            lifecycle_store: FyreLifecycleTemplateStore::new(),
            pending_dialogs: BTreeMap::new(),
            connection_states: BTreeMap::new(),
            commit_subscribers: Vec::new(),
            event_subscribers: Vec::new(),
        }
    }

    pub fn emit_commit(&mut self, commit: &RenderCommit) -> Result<(), String> {
        let wire = encode_render_commit(commit).map_err(|e| format!("encode error: {e:?}"))?;
        // SAFETY: `self.handle.0` and `wire` are valid.
        unsafe { ffi::crane_mock_host_emit_commit(self.handle.0, CraneBytes::from_slice(&wire)) };
        self.drain_events();
        Ok(())
    }

    pub fn emit_navigation(&mut self, nav: &WireNavigationEvent) {
        let mut w = WireWriter::new();
        w.write_navigation_event(nav);
        let bytes = w.into_bytes();
        // SAFETY: `self.handle.0` and `bytes` are valid.
        unsafe { ffi::crane_mock_host_emit_navigation(self.handle.0, CraneBytes::from_slice(&bytes)) };
        self.drain_events();
    }

    pub fn emit_font_face(&mut self, font: &FyreFontFacePayload) {
        let mut w = WireWriter::new();
        w.write_font_face(font);
        let bytes = w.into_bytes();
        // SAFETY: `self.handle.0` and `bytes` are valid.
        unsafe { ffi::crane_mock_host_emit_font_face(self.handle.0, CraneBytes::from_slice(&bytes)) };
        self.drain_events();
    }

    pub fn emit_console(&mut self, level: FyreConsoleLevel, message: &str) {
        // SAFETY: `self.handle.0` and slice are valid.
        unsafe {
            ffi::crane_mock_host_emit_console(self.handle.0, level as u8, CraneBytes::from_str(message));
        }
        self.drain_events();
    }

    pub fn emit_dialog(&mut self, req: &FyreDialogRequest) {
        let (kind, message, default_text) = match &req.kind {
            FyreDialogKind::Alert(m) => (0u8, m.clone(), String::new()),
            FyreDialogKind::Confirm(m) => (1u8, m.clone(), String::new()),
            FyreDialogKind::Prompt { message, default_text } => {
                (2u8, message.clone(), default_text.clone())
            }
        };
        let mut w = WireWriter::new();
        w.write_dialog_request(&WireDialogRequest {
            id: req.id,
            tab_id: req.tab_id.0,
            kind,
            message,
            default_text,
        });
        let bytes = w.into_bytes();
        // SAFETY: `self.handle.0` and bytes are valid.
        unsafe { ffi::crane_mock_host_emit_dialog(self.handle.0, CraneBytes::from_slice(&bytes)) };
        self.drain_events();
    }

    pub fn simulate_connection_state(&mut self, tab_id: FyreTabId, state: FyreConnectionState) {
        let mut w = WireWriter::new();
        w.write_connection_state(tab_id.0, &state);
        let bytes = w.into_bytes();
        // SAFETY: `self.handle.0` and bytes are valid.
        unsafe {
            ffi::crane_mock_host_simulate_connection_state(
                self.handle.0,
                tab_id.0,
                CraneBytes::from_slice(&bytes),
            );
        }
        self.drain_events();
    }

    fn drain_events(&mut self) {
        for ev in self.event_sink.drain() {
            let tab_id = FyreTabId(ev.tab_id);
            match ev.kind {
                CRANE_EVENT_RENDER_COMMIT => {
                    if let Ok(wc) = WireReader::new(&ev.payload).read_render_commit() {
                        let commit = RenderCommit {
                            tab_id: FyreTabId(wc.tab_id),
                            sequence: wc.sequence,
                            timestamp_ns: wc.timestamp_ns,
                            style_table: wc.style_table,
                            ops: wc.ops.iter().map(WireRenderOp::to_fyre).collect(),
                            diagnostics: Vec::new(),
                        };
                        self.commit_subscribers.retain(|tx| tx.send(commit.clone()).is_ok());
                        self.broadcast(FyreHostEvent::Commit(commit));
                    }
                }
                CRANE_EVENT_NAVIGATION => {
                    if let Ok(nav) = WireReader::new(&ev.payload).read_navigation_event() {
                        self.broadcast(FyreHostEvent::Navigation(FyreNavigationEvent::Committed {
                            tab_id: FyreTabId(nav.tab_id),
                            url: nav.url,
                            title: nav.title,
                            entry_index: nav.entry_index,
                            entry_key: nav.entry_key,
                            can_go_back: nav.entry_index > 0,
                            can_go_forward: false,
                            presentation_hint: nav.presentation_hint,
                            navigation_kind: nav.kind,
                        }));
                    }
                }
                CRANE_EVENT_DIALOG_REQUEST => {
                    if let Ok(wr) = WireReader::new(&ev.payload).read_dialog_request() {
                        let kind = match wr.kind {
                            1 => FyreDialogKind::Confirm(wr.message),
                            2 => FyreDialogKind::Prompt {
                                message: wr.message,
                                default_text: wr.default_text,
                            },
                            _ => FyreDialogKind::Alert(wr.message),
                        };
                        let req = FyreDialogRequest { id: wr.id, tab_id: FyreTabId(wr.tab_id), kind };
                        self.pending_dialogs.insert(req.id, req.clone());
                        self.broadcast(FyreHostEvent::DialogRequested(req));
                    }
                }
                CRANE_EVENT_CONSOLE => {
                    if let Ok(msg) = WireReader::new(&ev.payload).read_console_event() {
                        self.broadcast(FyreHostEvent::Console(msg));
                    }
                }
                CRANE_EVENT_NAVIGATION_FAILURE => {
                    if let Ok(fail) = WireReader::new(&ev.payload).read_navigation_failure() {
                        self.broadcast(FyreHostEvent::Navigation(FyreNavigationEvent::Failed {
                            tab_id: FyreTabId(fail.tab_id),
                            url: fail.url,
                            status_code: fail.status_code.and_then(|c| u16::try_from(c).ok()),
                            message: fail.message,
                            is_offline: fail.is_offline,
                        }));
                    }
                }
                CRANE_EVENT_CONNECTION_STATE => {
                    if let Ok(state) = WireReader::new(&ev.payload).read_connection_state() {
                        self.connection_states.insert(tab_id, state.clone());
                        self.broadcast(FyreHostEvent::ConnectionChanged { tab_id, state });
                    }
                }
                CRANE_EVENT_FONT_FACE => {
                    if let Ok(font) = WireReader::new(&ev.payload).read_font_face() {
                        self.broadcast(FyreHostEvent::FontFace { tab_id, font });
                    }
                }
                _ => {}
            }
        }
    }

    fn broadcast(&mut self, event: FyreHostEvent) {
        self.event_subscribers.retain(|tx| tx.send(event.clone()).is_ok());
    }
}

impl FyreHost for ProgrammaticMockHost {
    fn start(&mut self) -> Result<(), c_int> {
        let status = unsafe { ffi::crane_mock_host_start(self.handle.0) };
        if status == CRANE_MOCK_OK { Ok(()) } else { Err(status) }
    }

    fn shutdown(&mut self) {
        unsafe { ffi::crane_mock_host_shutdown(self.handle.0) };
    }

    fn create_tab(&mut self, initial_url: Option<&str>) -> FyreTabId {
        let mut raw_tab_id = 0u64;
        let url_bytes = initial_url.map_or_else(CraneBytes::empty, CraneBytes::from_str);
        let status = unsafe { ffi::crane_mock_host_create_tab(self.handle.0, url_bytes, &mut raw_tab_id) };
        assert_eq!(status, CRANE_MOCK_OK, "create_tab failed");
        self.drain_events();
        FyreTabId(raw_tab_id)
    }

    fn close_tab(&mut self, tab_id: FyreTabId) {
        unsafe { ffi::crane_mock_host_close_tab(self.handle.0, tab_id.0) };
        self.pending_dialogs.retain(|_, r| r.tab_id != tab_id);
        self.connection_states.remove(&tab_id);
    }

    fn navigate(&mut self, tab_id: FyreTabId, url: &str) {
        unsafe { ffi::crane_mock_host_navigate(self.handle.0, tab_id.0, CraneBytes::from_str(url)) };
        self.drain_events();
    }

    fn go_back(&mut self, tab_id: FyreTabId) -> bool {
        self.go_history(tab_id, -1)
    }

    fn go_forward(&mut self, tab_id: FyreTabId) -> bool {
        self.go_history(tab_id, 1)
    }

    fn go_history(&mut self, tab_id: FyreTabId, delta: i64) -> bool {
        let clamped = delta.clamp(-1024, 1024);
        if clamped == 0 {
            return false;
        }
        unsafe { ffi::crane_mock_host_go_history(self.handle.0, tab_id.0, clamped) };
        self.drain_events();
        true
    }

    fn reload(&mut self, tab_id: FyreTabId) {
        unsafe { ffi::crane_mock_host_reload(self.handle.0, tab_id.0) };
        self.drain_events();
    }

    fn pop_to_root(&mut self, tab_id: FyreTabId) -> bool {
        self.go_history(tab_id, -1024)
    }

    fn request_resync(&mut self, tab_id: FyreTabId) {
        unsafe { ffi::crane_mock_host_request_resync(self.handle.0, tab_id.0) };
        self.drain_events();
    }

    fn dispatch_input(&mut self, tab_id: FyreTabId, event: FyreInputEvent) {
        let wire = encode_input_event(&event);
        unsafe {
            ffi::crane_mock_host_dispatch_input(self.handle.0, tab_id.0, CraneBytes::from_slice(&wire));
        }
        self.drain_events();
    }

    fn respond_dialog(&mut self, request_id: u64, response: FyreDialogResponse) -> bool {
        if self.pending_dialogs.remove(&request_id).is_none() {
            return false;
        }
        let wire_resp = match response {
            FyreDialogResponse::Accepted(text) => WireDialogResponse { accepted: true, text },
            FyreDialogResponse::Dismissed => WireDialogResponse { accepted: false, text: None },
        };
        let mut w = WireWriter::new();
        w.write_dialog_response(&wire_resp);
        let bytes = w.into_bytes();
        unsafe {
            ffi::crane_mock_host_respond_dialog(self.handle.0, request_id, CraneBytes::from_slice(&bytes));
        }
        true
    }

    fn set_client_profile(&mut self, profile: FyreClientProfile) {
        self.profile = profile.clone();
        let bytes = encode_client_profile(&WireClientProfile::from_fyre(&profile));
        unsafe { ffi::crane_mock_host_set_client_profile(self.handle.0, CraneBytes::from_slice(&bytes)) };
    }

    fn client_profile(&self) -> &FyreClientProfile {
        &self.profile
    }

    fn set_dialect_capabilities(&mut self, capabilities: FyreDialectCapabilities) {
        let mut w = WireWriter::new();
        w.write_dialect_capabilities(&capabilities.to_wire());
        let bytes = w.into_bytes();
        unsafe {
            ffi::crane_mock_host_set_dialect_capabilities(
                self.handle.0,
                CraneBytes::from_slice(&bytes),
                None,
                ptr::null_mut(),
                None,
            );
        }
    }

    fn register_dialect_manifest(&mut self, manifest: &FyreDialectManifest) -> Result<(), c_int> {
        let mut w = WireWriter::new();
        w.write_dialect_manifest(manifest);
        let bytes = w.into_bytes();
        let status = unsafe {
            ffi::crane_mock_host_register_dialect_manifest(
                self.handle.0,
                CraneBytes::from_slice(&bytes),
            )
        };
        if status == CRANE_MOCK_OK { Ok(()) } else { Err(status) }
    }

    fn set_preferences(&mut self, prefs: FyreUserPreferences) {
        let mut w = WireWriter::new();
        w.write_user_preferences(&prefs);
        let bytes = w.into_bytes();
        unsafe { ffi::crane_mock_host_set_preferences(self.handle.0, CraneBytes::from_slice(&bytes)) };
    }

    fn set_css_env(&mut self, tab_id: FyreTabId, env: FyreCssEnv) {
        let mut w = WireWriter::new();
        w.write_css_env(&env);
        let bytes = w.into_bytes();
        unsafe {
            ffi::crane_mock_host_set_css_env(self.handle.0, tab_id.0, CraneBytes::from_slice(&bytes));
        }
    }

    fn notify_layout_updated(&mut self, tab_id: FyreTabId) {
        unsafe { ffi::crane_mock_host_notify_layout_updated(self.handle.0, tab_id.0) };
    }

    fn notify_memory_pressure(&mut self, level: FyreMemoryPressureLevel) {
        unsafe { ffi::crane_mock_host_notify_memory_pressure(self.handle.0, level as u8) };
    }

    fn flush_storage(&mut self) {
        self.lifecycle_store.flush_to_disk();
        unsafe { ffi::crane_mock_host_flush_storage(self.handle.0) };
    }

    fn set_network_reachability(&mut self, state: FyreReachabilityState) {
        let mut w = WireWriter::new();
        w.write_reachability(&state);
        let bytes = w.into_bytes();
        unsafe {
            ffi::crane_mock_host_set_network_reachability(
                self.handle.0,
                CraneBytes::from_slice(&bytes),
            );
        }
    }

    fn set_viewport(&mut self, tab_id: FyreTabId, metrics: FyreViewportMetrics) {
        unsafe { ffi::crane_mock_host_set_viewport(self.handle.0, tab_id.0, metrics.to_ffi()) };
    }

    fn set_visibility(&mut self, tab_id: FyreTabId, visible: bool) {
        unsafe { ffi::crane_mock_host_set_visibility(self.handle.0, tab_id.0, visible) };
    }

    fn register_capability_id(&mut self, capability_id: &str) {
        unsafe {
            ffi::crane_mock_host_register_capability_id(
                self.handle.0,
                CraneBytes::from_str(capability_id),
            );
        }
    }

    fn unregister_capability_id(&mut self, capability_id: &str) {
        unsafe {
            ffi::crane_mock_host_unregister_capability_id(
                self.handle.0,
                CraneBytes::from_str(capability_id),
            );
        }
    }

    fn set_capability_hook(&mut self, hook: Option<CapabilityHookFn>) {
        if let Some(h) = hook {
            let ctx = Box::into_raw(Box::new(CapabilityHookCtx { hook: h }));
            unsafe {
                ffi::crane_mock_host_set_capability_hook(
                    self.handle.0,
                    Some(zig_capability_trampoline),
                    ctx.cast::<c_void>(),
                    Some(destroy_capability_ctx),
                );
            }
        } else {
            unsafe {
                ffi::crane_mock_host_set_capability_hook(self.handle.0, None, ptr::null_mut(), None);
            }
        }
    }

    fn invoke_capability(
        &self,
        capability_id: &str,
        method: &str,
        payload_json: &str,
    ) -> Result<String, String> {
        let mut out = CraneOwnedBytes::empty();
        let status = unsafe {
            ffi::crane_mock_host_invoke_capability(
                self.handle.0,
                CraneBytes::from_str(capability_id),
                CraneBytes::from_str(method),
                CraneBytes::from_str(payload_json),
                &mut out,
            )
        };
        let guard = OwnedBytes::from_raw(out);
        if status == CRANE_MOCK_OK {
            Ok(guard.to_string_lossy())
        } else {
            Err(format!("invoke_capability failed ({status})"))
        }
    }

    fn set_native_function_hook(&mut self, hook: Option<NativeFunctionHookFn>) {
        if let Some(h) = hook {
            let ctx = Box::into_raw(Box::new(NativeFunctionHookCtx { hook: h }));
            unsafe {
                ffi::crane_mock_host_set_native_function_hook(
                    self.handle.0,
                    Some(zig_native_function_trampoline),
                    ctx.cast::<c_void>(),
                    Some(destroy_native_fn_ctx),
                );
            }
        } else {
            unsafe {
                ffi::crane_mock_host_set_native_function_hook(
                    self.handle.0,
                    None,
                    ptr::null_mut(),
                    None,
                );
            }
        }
    }

    fn invoke_native_function(
        &self,
        tab_id: FyreTabId,
        node_id: FyreNodeId,
        fn_name: &str,
        arg_json: &str,
    ) -> Result<String, String> {
        let mut out = CraneOwnedBytes::empty();
        let status = unsafe {
            ffi::crane_mock_host_invoke_native_function(
                self.handle.0,
                tab_id.0,
                node_id.0,
                CraneBytes::from_str(fn_name),
                CraneBytes::from_str(arg_json),
                &mut out,
            )
        };
        let guard = OwnedBytes::from_raw(out);
        if status == CRANE_MOCK_OK {
            Ok(guard.to_string_lossy())
        } else {
            Err(format!("invoke_native_function failed ({status})"))
        }
    }

    fn start_devtools(&mut self, options: &FyreDevToolsOptions) -> Result<FyreDevToolsInfo, String> {
        let mut w = WireWriter::new();
        w.write_devtools_options(options);
        let bytes = w.into_bytes();
        let mut out = CraneOwnedBytes::empty();
        let status = unsafe {
            ffi::crane_mock_host_start_devtools(
                self.handle.0,
                CraneBytes::from_slice(&bytes),
                &mut out,
            )
        };
        let guard = OwnedBytes::from_raw(out);
        if status != CRANE_MOCK_OK {
            return Err(format!("start_devtools failed ({status})"));
        }
        WireReader::new(guard.as_slice())
            .read_devtools_info()
            .map_err(|e| format!("decode DevToolsInfo failed: {e:?}"))
    }

    fn stop_devtools(&mut self) {
        unsafe { ffi::crane_mock_host_stop_devtools(self.handle.0) };
    }

    fn load_vml_with_hint(
        &mut self,
        tab_id: FyreTabId,
        url: &str,
        vml: &str,
        hint: FyrePresentationHint,
    ) -> bool {
        let status = unsafe {
            ffi::crane_mock_host_load_vml_ex(
                self.handle.0,
                tab_id.0,
                CraneBytes::from_str(url),
                CraneBytes::from_str(vml),
                hint as u8,
                ptr::null_mut(),
            )
        };
        self.drain_events();
        status == CRANE_MOCK_OK
    }

    fn node_snapshot(&self, tab_id: FyreTabId) -> Option<FyreSubtreeNode> {
        let mut out = CraneOwnedBytes::empty();
        let status = unsafe {
            ffi::crane_mock_host_query(self.handle.0, CRANE_QUERY_TAB_TREE, tab_id.0, &mut out)
        };
        let guard = OwnedBytes::from_raw(out);
        if status != CRANE_MOCK_OK || guard.as_slice().is_empty() {
            return None;
        }
        let raw = WireReader::new(guard.as_slice()).read_subtree_node().ok()?;
        Some(raw.to_fyre())
    }

    fn connection_state(&self, tab_id: FyreTabId) -> Option<FyreConnectionState> {
        self.connection_states.get(&tab_id).cloned()
    }

    fn pending_dialogs(&self) -> Vec<FyreDialogRequest> {
        self.pending_dialogs.values().cloned().collect()
    }

    fn lifecycle_templates(&self) -> &FyreLifecycleTemplateStore {
        &self.lifecycle_store
    }

    fn lifecycle_templates_mut(&mut self) -> &mut FyreLifecycleTemplateStore {
        &mut self.lifecycle_store
    }

    fn subscribe_commits(&mut self) -> Receiver<RenderCommit> {
        let (tx, rx) = mpsc::channel();
        self.commit_subscribers.push(tx);
        rx
    }

    fn subscribe_events(&mut self) -> Receiver<FyreHostEvent> {
        let (tx, rx) = mpsc::channel();
        self.event_subscribers.push(tx);
        rx
    }
}

// ============================================================================
// Internal Helpers
// ============================================================================

fn unwrap_zig_document_node(
    wire_root: &WireSubtreeNode,
) -> (FyreSubtreeNode, VmlHeadMetadata, Vec<FyreDiagnostic>) {
    let converted = wire_root.to_fyre();
    let mut head_meta = VmlHeadMetadata::default();
    let mut diagnostics = Vec::new();
    let mut next_id = converted.max_node_id().0.saturating_add(1);

    let vml_node = if converted.kind == FyreNodeKind::Fragment {
        converted.children.iter().find(|c| c.kind == FyreNodeKind::Element && c.tag == "vml")
    } else if converted.kind == FyreNodeKind::Element && converted.tag == "vml" {
        Some(&converted)
    } else {
        None
    };

    if let Some(vml) = vml_node {
        let mut body_node: Option<FyreSubtreeNode> = None;
        for child in &vml.children {
            if child.kind == FyreNodeKind::Element && child.tag == "head" {
                extract_head_metadata(child, &mut head_meta, &mut diagnostics, &mut next_id);
            } else if child.kind == FyreNodeKind::Element && child.tag == "body" {
                body_node = Some(child.clone());
            }
        }
        if let Some(body) = body_node {
            return (body, head_meta, diagnostics);
        }
    }

    if converted.kind == FyreNodeKind::Fragment && converted.children.len() == 1 {
        return (converted.children.into_iter().next().expect("checked len == 1"), head_meta, diagnostics);
    }

    (converted, head_meta, diagnostics)
}

fn merge_style_commit(
    wire_commit: &WireRenderCommit,
    style_table: &mut Vec<String>,
    ops: &mut Vec<RenderOp>,
) {
    let mut intern_map: HashMap<String, u32> = style_table
        .iter()
        .enumerate()
        .map(|(i, s)| (s.clone(), u32::try_from(i).unwrap_or(u32::MAX)))
        .collect();
    for op in &wire_commit.ops {
        match op {
            WireRenderOp::SetInternedStyles { node_id, indices } => {
                let mut remapped = Vec::with_capacity(indices.len());
                for &idx in indices {
                    if let Some(stmt) = wire_commit.style_table.get(idx as usize) {
                        let mapped = if let Some(&existing) = intern_map.get(stmt) {
                            existing
                        } else {
                            let new_idx = u32::try_from(style_table.len()).unwrap_or(u32::MAX);
                            style_table.push(stmt.clone());
                            intern_map.insert(stmt.clone(), new_idx);
                            new_idx
                        };
                        remapped.push(mapped);
                    }
                }
                ops.push(RenderOp::SetInternedStyles {
                    node_id: FyreNodeId(*node_id),
                    indices: remapped,
                });
            }
            other => ops.push(other.to_fyre()),
        }
    }
}

/// Validates that a tag name is NOT one of the 8 exact lowercase VML Core reserved envelope tags.
#[must_use]
pub fn is_reserved_envelope_tag(tag_name: &str) -> bool {
    matches!(tag_name, "vml" | "head" | "body" | "script" | "style" | "link" | "title" | "meta")
}

/// Returns a diagnostic if `tag_name` is an exact lowercase reserved envelope tag.
pub fn validate_dialect_tag_name(tag_name: &str) -> Result<(), Box<FyreDiagnostic>> {
    if tag_name.is_empty()
        || tag_name.as_bytes()[0].is_ascii_digit()
        || tag_name.bytes().any(|b| b <= 0x20 || b == 0x7f)
        || is_reserved_envelope_tag(tag_name)
    {
        return Err(Box::new(FyreDiagnostic::warning(
            diag_codes::TAG_CONTEXT,
            format!("Tag name '{tag_name}' is invalid or reserved as a lowercase VML envelope tag"),
        )));
    }
    Ok(())
}
