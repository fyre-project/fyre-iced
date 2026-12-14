//! Layer 2 Fyre Native Client Runtime for Iced (`iced 0.14.0`).
//!
//! Implements `text/iced+vml` (VML 2.1.0), `text/iced+vss` (VSS 1.1.0), and `text/vss`
//! over the shared hardened `fyre-bridge` `v0.3.0` (`crane-mock` `v0.3.0`) with strict
//! unidirectional data flow and zero dependency on Layer-3 opt-in privacy crates or Layer-4
//! showcase crates.

use fyre_bridge::{
    FyreClientProfile, FyreColorScheme, FyreCompositor, FyreContrast, FyreGpuBackend,
    FyreInputModality, FyreLayoutDirection, FyreTarget,
};

/// Canonical Fyre dialect token for Iced (`SPEC.md` §2.1).
pub const FYRE_DIALECT: &str = "iced";
/// Primary VML 2.1 media type for the Iced dialect (`text/iced+vml`).
pub const VML_MEDIA_TYPE: &str = "text/iced+vml";
/// Primary VSS 1.1 media type for the Iced dialect (`text/iced+vss`).
pub const VSS_MEDIA_TYPE: &str = "text/iced+vss";

/// Desktop profile presets for the `iced` Fyre dialect (`SPEC.md` §2.2).
pub trait IcedProfilePresets {
    /// COSMIC / Wayland Linux desktop preset (`target=linux; compositor=wayland; tiling=true`).
    #[must_use]
    fn cosmic_wayland() -> Self;
    /// Generic Linux X11 desktop preset (`target=linux; compositor=x11; tiling=false`).
    #[must_use]
    fn linux_x11() -> Self;
    /// macOS Quartz / Metal desktop preset (`target=macos; compositor=quartz; scale=2`).
    #[must_use]
    fn macos_quartz() -> Self;
    /// Windows DWM / DirectX 12 desktop preset (`target=windows; compositor=dwm; scale=1.25`).
    #[must_use]
    fn windows_dwm() -> Self;
}

impl IcedProfilePresets for FyreClientProfile {
    fn cosmic_wayland() -> Self {
        let mut p = Self::new(FYRE_DIALECT);
        p.target = FyreTarget::Linux;
        p.os = "24.04".to_owned();
        p.input = FyreInputModality::Pointer;
        p.color_scheme = FyreColorScheme::Dark;
        p.contrast = FyreContrast::Standard;
        p.reduced_motion = false;
        p.locale = "en-US".to_owned();
        p.dir = FyreLayoutDirection::Ltr;
        p.scale = 1.0;
        p.width = 1280;
        p.height = 800;
        p.compositor = Some(FyreCompositor::Wayland);
        p.theme = Some("cosmic-dark".to_owned());
        p.tiling = Some(true);
        p.gpu = Some(FyreGpuBackend::Vulkan);
        p.refresh_rate = Some(60);
        p
    }

    fn linux_x11() -> Self {
        let mut p = Self::new(FYRE_DIALECT);
        p.target = FyreTarget::Linux;
        p.os = "24.04".to_owned();
        p.input = FyreInputModality::Pointer;
        p.color_scheme = FyreColorScheme::Dark;
        p.contrast = FyreContrast::Standard;
        p.reduced_motion = false;
        p.locale = "en-US".to_owned();
        p.dir = FyreLayoutDirection::Ltr;
        p.scale = 1.0;
        p.width = 1280;
        p.height = 800;
        p.compositor = Some(FyreCompositor::X11);
        p.theme = Some("adwaita-dark".to_owned());
        p.tiling = Some(false);
        p.gpu = Some(FyreGpuBackend::Vulkan);
        p.refresh_rate = Some(60);
        p
    }

    fn macos_quartz() -> Self {
        let mut p = Self::new(FYRE_DIALECT);
        p.target = FyreTarget::Macos;
        p.os = "15.0".to_owned();
        p.input = FyreInputModality::Pointer;
        p.color_scheme = FyreColorScheme::Dark;
        p.contrast = FyreContrast::Standard;
        p.reduced_motion = false;
        p.locale = "en-US".to_owned();
        p.dir = FyreLayoutDirection::Ltr;
        p.scale = 2.0;
        p.width = 1440;
        p.height = 900;
        p.compositor = Some(FyreCompositor::Quartz);
        p.theme = Some("aqua-dark".to_owned());
        p.tiling = Some(false);
        p.gpu = Some(FyreGpuBackend::Metal);
        p.refresh_rate = Some(120);
        p
    }

    fn windows_dwm() -> Self {
        let mut p = Self::new(FYRE_DIALECT);
        p.target = FyreTarget::Windows;
        p.os = "11.0".to_owned();
        p.input = FyreInputModality::Pointer;
        p.color_scheme = FyreColorScheme::Dark;
        p.contrast = FyreContrast::Standard;
        p.reduced_motion = false;
        p.locale = "en-US".to_owned();
        p.dir = FyreLayoutDirection::Ltr;
        p.scale = 1.25;
        p.width = 1280;
        p.height = 800;
        p.compositor = Some(FyreCompositor::Dwm);
        p.theme = Some("fluent-dark".to_owned());
        p.tiling = Some(false);
        p.gpu = Some(FyreGpuBackend::Dx12);
        p.refresh_rate = Some(60);
        p
    }
}

pub mod capabilities;
#[cfg(all(debug_assertions, not(doctest)))]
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
    ClipboardWriteAdapter, FilePickerAdapter, FyreCapabilityRegistry, HapticsAdapter,
    IcedClipboardCapability, IcedFilePickerCapability, IcedHapticsCapability, IcedShareCapability,
    PickedFile, PickedFileAdapter, ShareAdapter, SharePayload,
};
#[cfg(all(debug_assertions, not(doctest)))]
pub use devtools::{
    DevToolsServer, FyreDiagnosticsOverlay, FyreNodeHighlightOverlay, McpToolDispatcher,
};
pub use engine::{FyreEngine, FyreReachabilityMonitor, FyreTabSession};
pub use media::{
    AsyncImagePhase, DEFAULT_IMAGE_CACHE_ENTRIES, FetchedResource, FontLoadOutcome,
    FyreFontRegistry, FyreFontResourceFetcher, FyreImageLoader, FyreImageResourceFetcher,
    MAX_FONT_BYTES, MAX_FONT_FAMILY_NAME_BYTES, MAX_IMAGE_BYTES, MAX_IMAGE_DIMENSION_PX,
    MAX_IMAGE_PIXELS, MAX_INTERNED_FONT_FAMILIES, RegisteredFontFace, decode_base64,
    inspect_image_dimensions, intern_font_family, interned_font_family_count, is_valid_sfnt,
    is_woff_or_woff2,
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
    DEFAULT_VIRTUAL_OVERSCAN, FyreRenderState, GeometryProbe, MAX_TABLE_COLUMNS, NodeTreeView,
    RenderOptions, RenderOutput, VIRTUALIZATION_THRESHOLD, VirtualWindow, compute_virtual_window,
    is_radio_selected, render_tree, render_tree_detailed, widget_id_for_node,
};
pub use safe_attrs::{
    FyreAccessibilityNode, FyreAccessibilityTree, FyreAriaMetadata, SafeAttributes,
};
pub use store::{
    ApplyCommitOutcome, CommitOutcome, CommitRejectReason, DraftReconcileAction, FyreNode,
    FyreNodeExt, FyreNodeSnapshot, FyreNodeStore, FyreTextDraftState, PendingScrollCommand,
    node_is_disabled,
};
pub use style::{
    BUILTIN_MODIFIER_NAMES, CustomModifierHandler, IcedComputedStyle, IcedStyleRegistry,
    LRU_CACHE_CAPACITY, MAX_AST_NODES, MAX_EXPR_DEPTH, MAX_MODIFIERS_PER_STYLE, MAX_PARSE_ISSUES,
    MAX_STYLE_BYTES, ModifierArg, ModifierCall, ModifierContext, ModifierParser,
    ParsedModifierChain, builtin_modifier_context, parse_color,
};
