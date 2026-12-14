//! Layer 2 Fyre Native Client Runtime for Iced (`iced 0.14.0`).
//!
//! Implements `text/iced+vml`, `text/iced+vss`, and `text/vss` over `fyre-bridge` (`crane-mock`
//! `v0.2.0`) with zero dependency on Layer-3 opt-in privacy crates or Layer-4 showcase crates.

pub mod capabilities;
#[cfg(debug_assertions)]
pub mod devtools;
pub mod engine;
pub mod media;
pub mod message;
pub mod navigation;
pub mod registry;
pub mod renderer;
pub mod safe_attrs;
pub mod store;
pub mod style;

pub use capabilities::{
    ClipboardWriteAdapter, FilePickerAdapter, FyreCapabilityRegistry, IcedClipboardCapability,
    IcedFilePickerCapability, IcedShareCapability, ShareAdapter, SharePayload,
};
#[cfg(debug_assertions)]
pub use devtools::{
    DevToolsServer, FyreDiagnosticsOverlay, FyreNodeHighlightOverlay, McpToolDispatcher,
};
pub use engine::{FyreEngine, FyreReachabilityMonitor, FyreTabSession};
pub use media::{
    AsyncImagePhase, DEFAULT_IMAGE_CACHE_ENTRIES, FetchedResource, FontLoadOutcome,
    FyreFontRegistry, FyreFontResourceFetcher, FyreImageLoader, FyreImageResourceFetcher,
    MAX_FONT_BYTES, MAX_IMAGE_BYTES, MAX_IMAGE_DIMENSION_PX, RegisteredFontFace, decode_base64,
    intern_font_family, is_valid_sfnt, is_woff_or_woff2,
};
pub use message::{FyreLifecycleContext, FyreMessage};
pub use navigation::{
    FyreWindowCoordinator, MAX_FROZEN_SNAPSHOTS, MAX_HISTORY_DELTA, ModalPresentation, ModalStyle,
    NavigationCoordinator, NavigationErrorBanner, NavigationStackEntry,
};
pub use registry::{
    CustomViewBuilder, CustomViewContext, FyreElementRegistry, NativeFunctionHandler,
    ThrowingCustomViewBuilder, builtin_iced_element_specs,
};
pub use renderer::{
    FyreRenderState, GeometryProbe, MAX_TABLE_COLUMNS, NodeTreeView, RenderOptions,
    is_radio_selected, render_tree, widget_id_for_node,
};
pub use safe_attrs::{FyreAriaMetadata, SafeAttributes};
pub use store::{ApplyCommitOutcome, FyreNode, FyreNodeSnapshot, FyreNodeStore, PendingScrollCommand};
pub use style::{
    BUILTIN_MODIFIER_NAMES, CustomModifierHandler, IcedComputedStyle, IcedStyleRegistry,
    LRU_CACHE_CAPACITY, MAX_AST_NODES, MAX_EXPR_DEPTH, MAX_MODIFIERS_PER_STYLE, MAX_PARSE_ISSUES,
    MAX_STYLE_BYTES, ModifierArg, ModifierCall, ModifierContext, ModifierParser,
    ParsedModifierChain, builtin_modifier_context, parse_color,
};
