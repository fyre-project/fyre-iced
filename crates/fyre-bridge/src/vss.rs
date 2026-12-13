//! Framework-agnostic VSS 1.0 Core (`text/iced+vss` & `text/vss`) bridge delegating
//! comment stripping, URL sanitization, parsing, and cascade evaluation to `crane-mock`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, RwLock};

use crate::ffi;
use crate::profile::FyreClientProfile;
use crate::types::{
    FyreDiagnostic, FyreDiagnosticSeverity, FyreFontFacePayload, FyreNodeId, FyreSubtreeNode,
};
use crate::wire::{
    WireClientProfile, WireDialectCapabilities, WireReader, WireSubtreeNode, WireVssDiagnostic,
    WireVssInlineStyle, WireVssParsedSummary, WireVssResolveRequest, WireVssResolveResult,
    WireVssStylesheetSource, WireWriter,
};
use crate::FYRE_DIALECT;

pub const MAX_STYLESHEET_BYTES: usize = 512_000;
pub const MAX_NESTING_DEPTH: usize = 64;
pub const MAX_IMPORT_DEPTH: usize = 8;
pub const MAX_VAR_EXPANSION_DEPTH: usize = 32;
pub const MAX_VAR_EXPANDED_BYTES: usize = 4_096;

pub type SignatureProbe = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Capability manifest describing the Iced VML elements, modifiers, and features supported
/// by the active renderer, used to evaluate `@supports (...)` queries with memoization.
#[derive(Clone)]
pub struct FyreDialectCapabilities {
    pub dialect: String,
    pub supported_elements: HashSet<String>,
    pub supported_modifiers: HashSet<String>,
    pub supported_features: HashSet<String>,
    signature_probe: Option<SignatureProbe>,
    supports_cache: Arc<RwLock<HashMap<String, bool>>>,
}

impl std::fmt::Debug for FyreDialectCapabilities {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FyreDialectCapabilities")
            .field("dialect", &self.dialect)
            .field("supported_elements", &self.supported_elements.len())
            .field("supported_modifiers", &self.supported_modifiers.len())
            .field("supported_features", &self.supported_features.len())
            .finish()
    }
}

impl Default for FyreDialectCapabilities {
    fn default() -> Self {
        Self::iced_default()
    }
}

impl FyreDialectCapabilities {
    #[must_use]
    pub fn empty(dialect: impl Into<String>) -> Self {
        Self {
            dialect: dialect.into(),
            supported_elements: HashSet::new(),
            supported_modifiers: HashSet::new(),
            supported_features: HashSet::new(),
            signature_probe: None,
            supports_cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Default capability set for Fyre's native Iced (`iced 0.14.0`) desktop renderer.
    #[must_use]
    pub fn iced_default() -> Self {
        const ELEMENTS: &[&str] = &[
            "Column",
            "VStack",
            "Row",
            "HStack",
            "Stack",
            "ZStack",
            "Container",
            "Card",
            "GroupBox",
            "Section",
            "Scrollable",
            "ScrollView",
            "List",
            "Grid",
            "Form",
            "DisclosureGroup",
            "TabView",
            "Tab",
            "NavigationStack",
            "NavigationSplitView",
            "NavigationLink",
            "Modal",
            "Dialog",
            "Tooltip",
            "Space",
            "Spacer",
            "Rule",
            "Divider",
            "Text",
            "Heading",
            "Label",
            "Badge",
            "Button",
            "Link",
            "Checkbox",
            "Toggler",
            "Toggle",
            "Radio",
            "Slider",
            "VerticalSlider",
            "Stepper",
            "PickList",
            "Picker",
            "ComboBox",
            "TextInput",
            "TextField",
            "SecureField",
            "TextEditor",
            "ProgressBar",
            "ProgressView",
            "Gauge",
            "Canvas",
            "Rectangle",
            "RoundedRectangle",
            "Circle",
            "Capsule",
            "Image",
            "AsyncImage",
            "Svg",
            "FontFace",
            "ContentUnavailableView",
            "Table",
            "TableColumn",
            "TableRow",
            "TableCell",
            "PaneGrid",
            "Markdown",
            "MouseArea",
            "KeyedColumn",
            "PhaseAnimator",
            "KeyframeAnimator",
            "Title",
        ];
        const MODIFIERS: &[&str] = &[
            "padding",
            "spacing",
            "gap",
            "width",
            "height",
            "min_width",
            "max_width",
            "min_height",
            "max_height",
            "fill_width",
            "fill_height",
            "background",
            "bg",
            "color",
            "fg",
            "foreground",
            "border_radius",
            "corner_radius",
            "border_width",
            "border_color",
            "border",
            "shadow",
            "size",
            "font_size",
            "font",
            "font_weight",
            "bold",
            "italic",
            "underline",
            "strikethrough",
            "line_height",
            "align_x",
            "align_y",
            "align",
            "center",
            "opacity",
            "clip",
            "fill",
            "stroke",
            "stroke_width",
            "content_fit",
            "resizable",
            "on_press",
            "on_hover",
            "sheet",
            "full_screen_cover",
            "overlay",
            "tooltip",
            "searchable",
            "disabled",
            "hidden",
        ];
        const FEATURES: &[&str] = &[
            "iced",
            "wayland",
            "cosmic",
            "tiling",
            "canvas",
            "svg",
            "image",
            "markdown",
            "fonts",
            "shadow",
        ];
        Self {
            dialect: FYRE_DIALECT.to_owned(),
            supported_elements: ELEMENTS.iter().copied().map(str::to_owned).collect(),
            supported_modifiers: MODIFIERS.iter().copied().map(str::to_owned).collect(),
            supported_features: FEATURES.iter().copied().map(str::to_owned).collect(),
            signature_probe: None,
            supports_cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    #[must_use]
    pub fn with_element(mut self, tag: impl Into<String>) -> Self {
        self.supported_elements.insert(tag.into());
        self.clear_cache();
        self
    }

    #[must_use]
    pub fn with_modifier(mut self, modifier: impl Into<String>) -> Self {
        self.supported_modifiers.insert(modifier.into());
        self.clear_cache();
        self
    }

    #[must_use]
    pub fn with_feature(mut self, feature: impl Into<String>) -> Self {
        self.supported_features.insert(feature.into());
        self.clear_cache();
        self
    }

    #[must_use]
    pub fn with_signature_probe(
        mut self,
        probe: impl Fn(&str) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.signature_probe = Some(Arc::new(probe));
        self.clear_cache();
        self
    }

    #[must_use]
    pub fn with_signature_probe_arc(mut self, probe: SignatureProbe) -> Self {
        self.signature_probe = Some(probe);
        self.clear_cache();
        self
    }

    pub fn clear_cache(&self) {
        if let Ok(mut guard) = self.supports_cache.write() {
            guard.clear();
        }
    }

    pub(crate) fn to_wire(&self) -> WireDialectCapabilities {
        let mut supported_elements: Vec<String> = self.supported_elements.iter().cloned().collect();
        supported_elements.sort();
        let mut supported_modifiers: Vec<String> = self
            .supported_modifiers
            .iter()
            .chain(self.supported_features.iter())
            .cloned()
            .collect();
        supported_modifiers.sort();
        supported_modifiers.dedup();
        WireDialectCapabilities {
            dialect: self.dialect.clone(),
            supported_elements,
            supported_modifiers,
            has_signature_probe: self.signature_probe.is_some(),
        }
    }

    pub(crate) fn memoized_probe_arc(&self) -> Option<SignatureProbe> {
        let probe = self.signature_probe.as_ref()?.clone();
        let cache = Arc::clone(&self.supports_cache);
        Some(Arc::new(move |stmt: &str| {
            let key = format!("sig:{stmt}");
            if let Ok(guard) = cache.read()
                && let Some(&cached) = guard.get(&key)
            {
                return cached;
            }
            let val = probe(stmt);
            if let Ok(mut guard) = cache.write() {
                guard.insert(key, val);
            }
            val
        }))
    }
}

/// Source stylesheet passed to [`LocalVssEngine::resolve`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VssStylesheetSource {
    pub url: String,
    pub content_type: Option<String>,
    pub body: String,
}

/// Result of resolving VSS 1.0 stylesheets against a VML subtree via `crane_vss_resolve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VssResolutionResult {
    pub style_table: Vec<String>,
    pub node_style_indices: BTreeMap<FyreNodeId, Vec<u32>>,
    pub resolved_by_node: BTreeMap<FyreNodeId, Vec<String>>,
    pub font_faces: Vec<FyreFontFacePayload>,
    pub diagnostics: Vec<FyreDiagnostic>,
}

/// Stateless VSS 1.0 Core facade backed directly by `crane-mock`.
pub struct LocalVssEngine;

impl LocalVssEngine {
    pub fn strip_comments(css: &str) -> Result<String, i32> {
        ffi::vss_strip_comments(css)
    }

    #[must_use]
    pub fn resolve_url(raw_url: &str, base_url: &str, allow_data: bool) -> Option<String> {
        ffi::vss_resolve_url_ex(raw_url, base_url, allow_data)
    }

    pub fn parse(css: &str, base_url: &str) -> Result<WireVssParsedSummary, String> {
        let bytes =
            ffi::vss_parse(css, base_url).map_err(|c| format!("crane_vss_parse failed ({c})"))?;
        WireReader::new(bytes.as_slice())
            .read_vss_parsed_summary()
            .map_err(|e| format!("Failed decoding VSS parse summary: {e:?}"))
    }

    pub fn parse_inline_style(style_text: &str) -> Result<WireVssInlineStyle, String> {
        let bytes = ffi::vss_parse_inline_style(style_text)
            .map_err(|c| format!("crane_vss_parse_inline_style failed ({c})"))?;
        WireReader::new(bytes.as_slice())
            .read_vss_inline_style()
            .map_err(|e| format!("Failed decoding inline style: {e:?}"))
    }

    /// Runs the full VSS 1.0 two-pass cascade engine inside `crane-mock`.
    pub fn resolve(
        root: &FyreSubtreeNode,
        stylesheets: &[VssStylesheetSource],
        import_registry: &[(String, VssStylesheetSource)],
        inline_blocks: &[(Option<String>, String)],
        profile: &FyreClientProfile,
        capabilities: &FyreDialectCapabilities,
    ) -> Result<VssResolutionResult, String> {
        let req = WireVssResolveRequest {
            root: WireSubtreeNode::from_fyre(root),
            stylesheets: stylesheets
                .iter()
                .map(|s| WireVssStylesheetSource {
                    url: s.url.clone(),
                    content_type: s.content_type.clone(),
                    body: s.body.clone(),
                })
                .collect(),
            registry: import_registry
                .iter()
                .map(|(k, s)| {
                    (
                        k.clone(),
                        WireVssStylesheetSource {
                            url: s.url.clone(),
                            content_type: s.content_type.clone(),
                            body: s.body.clone(),
                        },
                    )
                })
                .collect(),
            inline_blocks: inline_blocks.to_vec(),
            viewport_width: f64::from(profile.width),
            viewport_height: f64::from(profile.height),
            scale_factor: profile.scale,
            color_scheme: profile.color_scheme,
            reduced_motion: profile.reduced_motion,
            high_contrast: profile.contrast == crate::profile::FyreContrast::Increased,
            profile: Some(WireClientProfile::from_fyre(profile)),
            capabilities: capabilities.to_wire(),
        };
        let mut writer = WireWriter::new();
        writer
            .write_vss_resolve_request(&req)
            .map_err(|e| format!("Failed encoding VSS resolve request: {e:?}"))?;
        let req_bytes = writer.into_bytes();

        let probe_arc = capabilities.memoized_probe_arc();
        let probe_ref: Option<&dyn Fn(&str) -> bool> =
            probe_arc.as_ref().map(|p| p.as_ref() as &dyn Fn(&str) -> bool);
        let out_bytes = ffi::vss_resolve(&req_bytes, probe_ref)
            .map_err(|c| format!("crane_vss_resolve failed ({c})"))?;
        let wire_res: WireVssResolveResult = WireReader::new(out_bytes.as_slice())
            .read_vss_resolve_result()
            .map_err(|e| format!("Failed decoding VSS resolve result: {e:?}"))?;

        let mut node_style_indices = BTreeMap::new();
        let mut resolved_by_node = BTreeMap::new();
        for (nid, indices) in wire_res.node_style_indices {
            let stmts: Vec<String> = indices
                .iter()
                .filter_map(|&i| wire_res.style_table.get(i as usize).cloned())
                .collect();
            node_style_indices.insert(FyreNodeId(nid), indices);
            resolved_by_node.insert(FyreNodeId(nid), stmts);
        }

        let diagnostics = wire_res.diagnostics.into_iter().map(wire_diag_to_fyre).collect();
        Ok(VssResolutionResult {
            style_table: wire_res.style_table,
            node_style_indices,
            resolved_by_node,
            font_faces: wire_res.font_faces,
            diagnostics,
        })
    }
}

fn wire_diag_to_fyre(d: WireVssDiagnostic) -> FyreDiagnostic {
    let sev = match d.severity {
        0 => FyreDiagnosticSeverity::Info,
        1 => FyreDiagnosticSeverity::Warning,
        _ => FyreDiagnosticSeverity::Error,
    };
    FyreDiagnostic::new(sev, crate::types::diag_codes::MOD_INVALID_ARG, d.message)
}
