//! Layer 1 Fyre bridge crate implementing VML 2.0 (`text/iced+vml`) and VSS 1.0
//! (`text/iced+vss` & `text/vss`) over the shared Zig `crane-mock` (`v0.2.0`) engine.
//!
//! Maintains **0 external crate dependencies** — only Rust `std` + vendored `libcrane_mock.a` FFI.

/// Canonical Fyre dialect identifier for Iced.
pub const FYRE_DIALECT: &str = "iced";
/// Primary VML 2.0 MIME media type for Iced.
pub const VML_MEDIA_TYPE: &str = "text/iced+vml";
/// Legacy VML 2.0 MIME media type alias accepted on parse.
pub const VML_LEGACY_MEDIA_TYPE: &str = "application/iced+vml";
/// Canonical VML doctype preamble for Iced.
pub const VML_DOCTYPE: &str = "<!doctype iced+vml>";
/// Primary VSS 1.0 MIME media type for Iced.
pub const VSS_MEDIA_TYPE: &str = "text/iced+vss";
/// Legacy VSS 1.0 MIME media type alias.
pub const VSS_LEGACY_MEDIA_TYPE: &str = "application/iced+vss";
/// Shared dialect-agnostic VSS token sheet MIME media type.
pub const VSS_GENERIC_MEDIA_TYPE: &str = "text/vss";

pub mod ffi;
pub mod geometry;
pub mod json;
pub mod mock_host;
pub mod profile;
pub mod sha256;
pub mod types;
pub mod vml_parser;
pub mod vss;
pub mod wire;

/// Returns the version string reported by the linked shared Zig `crane-mock` static library.
#[must_use]
pub fn crane_mock_version() -> &'static str {
    ffi::mock_version()
}

pub use geometry::{FyreRect, FyreScrollMetrics, FyreViewportMetrics, GeometrySnapshot};
pub use json::{JsonValue, map_to_json, write_json_string};
pub use mock_host::{
    CapabilityHookFn, FyreHost, FyreHostEvent, FyreRouteResponse, LocalVmlMockHost,
    NativeFunctionHookFn, ProgrammaticMockHost, is_reserved_envelope_tag,
    validate_dialect_tag_name,
};
pub use profile::{
    FyreClientProfile, FyreColorScheme, FyreCompositor, FyreContrast, FyreDesktopTarget,
    FyreLayoutDirection, parse_accept_header,
};
pub use sha256::{sha256, sha256_hex};
pub use types::{
    DiagnosticObserver, FyreCapabilityProvider, FyreConnectionState, FyreConsoleLevel,
    FyreConsoleMessage, FyreControlState, FyreControlStateSchema, FyreCssEnv, FyreDeepLinkConfiguration,
    FyreDeepLinkRouter, FyreDevToolsInfo, FyreDevToolsOptions, FyreDiagnostic,
    FyreDiagnosticCategory, FyreDiagnosticLog, FyreDiagnosticSeverity, FyreDialectManifest,
    FyreDialogKind, FyreDialogRequest, FyreDialogResponse,
    FyreElementDefinitionSpec, FyreFontDisplay, FyreFontFacePayload, FyreFontStyle, FyreImePhase,
    FyreInputEvent, FyreInteractionStates, FyreLifecyclePresentation, FyreLifecycleTemplate,
    FyreLifecycleTemplateKind, FyreLifecycleTemplateStore, FyreLifecycleTemplateTier,
    FyreMemoryPressureLevel, FyreNavigationEvent, FyreNavigationKind, FyreNodeId, FyreNodeKind,
    FyrePresentationHint, FyreReachabilityState, FyreRestorableSessionState, FyreScrollAnchor,
    FyreSubtreeNode, FyreTabId, FyreUserPreferences, LIFECYCLE_CACHE_SCHEMA_VERSION,
    MAX_DIAGNOSTIC_DEDUPE_KEYS, MAX_LIFECYCLE_CACHE_BYTES_PER_ORIGIN, MAX_LIFECYCLE_CACHED_ORIGINS,
    MAX_RESTORABLE_SESSION_BYTES, RESTORABLE_SESSION_SCHEMA_VERSION, RenderCommit, RenderOp,
    diag_codes, validate_custom_event_json,
};
pub use vml_parser::{
    LocalVmlParser, MAX_VML_NESTING_DEPTH, ParsedVmlDocument, VmlHeadMetadata,
    VmlInlineStyleSheet, VmlMetaTag, VmlParseError, VmlStylesheetLink,
};
pub use vss::{
    FyreDialectCapabilities, LocalVssEngine, MAX_IMPORT_DEPTH, MAX_NESTING_DEPTH,
    MAX_STYLESHEET_BYTES, MAX_VAR_EXPANDED_BYTES, MAX_VAR_EXPANSION_DEPTH, SignatureProbe,
    VssResolutionResult, VssStylesheetSource,
};
pub use wire::{
    WIRE_MAGIC, WireError, WireNavigationEvent, WireReader, WireWriter, decode_dialect_manifest,
    decode_input_event, decode_render_commit, encode_dialect_manifest, encode_input_event,
    encode_render_commit,
};
