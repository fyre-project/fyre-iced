//! Strict case-preserving VML 2.0 (`text/iced+vml`) XML parser and serializer with XXE/DTD
//! security guards, delegating parsing and serialization strictly to `crane-mock`.

use std::collections::BTreeMap;
use std::fmt;

use crate::ffi;
use crate::types::{
    FyreControlState, FyreDiagnostic, FyreFontDisplay, FyreFontFacePayload, FyreFontStyle,
    FyreInteractionStates, FyreLifecyclePresentation, FyreLifecycleTemplate,
    FyreLifecycleTemplateKind, FyreNodeId, FyreNodeKind, FyreSubtreeNode,
};
use crate::wire::{WireNodeKind, WireReader, WireSubtreeNode, encode_subtree_node};

/// Maximum XML element nesting depth permitted by [`LocalVmlParser`].
pub const MAX_VML_NESTING_DEPTH: usize = 512;

/// Error returned when VML markup cannot be parsed securely or cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VmlParseError {
    EmptyInput,
    DisallowedDtd { line: usize, column: usize, detail: String },
    XmlError { detail: String, position: u64 },
    UnclosedTag { tag: String },
    MismatchedTag { expected: String, found: String },
    MissingRootElement,
    MaxDepthExceeded { limit: usize },
}

impl fmt::Display for VmlParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyInput => write!(f, "VML input is empty"),
            Self::DisallowedDtd { line, column, detail } => {
                write!(f, "Disallowed XML DTD or declaration at line {line}, column {column}: {detail}")
            }
            Self::XmlError { detail, position } => {
                write!(f, "VML XML parse error at byte {position}: {detail}")
            }
            Self::UnclosedTag { tag } => write!(f, "Unclosed VML element <{tag}>"),
            Self::MismatchedTag { expected, found } => {
                write!(f, "Mismatched VML closing tag: expected </{expected}>, found </{found}>")
            }
            Self::MissingRootElement => write!(f, "VML document did not contain a root element"),
            Self::MaxDepthExceeded { limit } => {
                write!(f, "VML element nesting depth exceeded limit ({limit})")
            }
        }
    }
}

impl std::error::Error for VmlParseError {}

/// External stylesheet `<link>` declaration extracted from `<head>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmlStylesheetLink {
    pub rel: String,
    pub href: String,
    pub content_type: Option<String>,
    pub media: Option<String>,
}

/// Inline `<style>` block extracted from `<head>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmlInlineStyleSheet {
    pub content_type: Option<String>,
    pub media: Option<String>,
    pub css: String,
}

/// `<meta>` entry extracted from `<head>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmlMetaTag {
    pub name: Option<String>,
    pub content: Option<String>,
    pub attributes: BTreeMap<String, String>,
}

/// Structured `<head>` metadata extracted from a `<vml>` document.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VmlHeadMetadata {
    pub title: Option<String>,
    pub stylesheet_links: Vec<VmlStylesheetLink>,
    pub inline_styles: Vec<VmlInlineStyleSheet>,
    pub meta: Vec<VmlMetaTag>,
    pub font_faces: Vec<FyreFontFacePayload>,
    pub lifecycle_templates: Vec<FyreLifecycleTemplate>,
}

/// Result of parsing a VML 2.0 document or view fragment.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedVmlDocument {
    pub doctype: Option<String>,
    pub is_fragment: bool,
    pub head: VmlHeadMetadata,
    pub root: FyreSubtreeNode,
    pub document_root: FyreSubtreeNode,
    pub next_node_id: FyreNodeId,
    pub diagnostics: Vec<FyreDiagnostic>,
}

/// Strict case-preserving XML parser and serializer for Fyre VML 2.0 (`text/iced+vml`),
/// delegating strictly to `crane-mock`.
pub struct LocalVmlParser;

impl LocalVmlParser {
    pub fn parse(vml: &str) -> Result<ParsedVmlDocument, VmlParseError> {
        Self::parse_with_start_id(vml, FyreNodeId(1))
    }

    pub fn parse_with_start_id(
        vml: &str,
        start_id: FyreNodeId,
    ) -> Result<ParsedVmlDocument, VmlParseError> {
        if vml.trim().is_empty() {
            return Err(VmlParseError::EmptyInput);
        }

        let doctype = extract_and_validate_iced_doctype(vml)?;

        let mut next_id = if start_id.0 == 0 { 1 } else { start_id.0 };
        let allocate_id = |id_counter: &mut u64| -> FyreNodeId {
            let id = FyreNodeId(*id_counter);
            *id_counter = id_counter.saturating_add(1);
            id
        };

        let parsed_raw = ffi::vml_parse_ex(vml, &mut next_id, false);
        let wire_doc = match parsed_raw {
            Ok(bytes) => {
                let mut reader = WireReader::new(bytes.as_slice());
                reader.read_subtree_node().map_err(|e| VmlParseError::XmlError {
                    detail: format!("Failed to decode crane-mock VML wire payload: {e:?}"),
                    position: 0,
                })?
            }
            Err(raw_err) => {
                if raw_err.message.contains("Malformed XML") {
                    let mut frag_next = next_id;
                    if let Ok(env_bytes) = ffi::vml_parse_ex(vml, &mut frag_next, true) {
                        let mut reader = WireReader::new(env_bytes.as_slice());
                        if let Ok(env_root) = reader.read_envelope_root()
                            && env_root.kind == WireNodeKind::Element
                            && env_root.tag_name == "Group"
                            && env_root.children.len() > 1
                        {
                            let children: Vec<FyreSubtreeNode> =
                                env_root.children.iter().map(WireSubtreeNode::to_fyre).collect();
                            enforce_depth_limit(&children, 1)?;
                            next_id = frag_next;
                            let root = FyreSubtreeNode::fragment(FyreNodeId(env_root.id), children);
                            return Ok(ParsedVmlDocument {
                                doctype,
                                is_fragment: true,
                                head: VmlHeadMetadata::default(),
                                document_root: root.clone(),
                                root,
                                next_node_id: FyreNodeId(next_id),
                                diagnostics: Vec::new(),
                            });
                        }
                    }
                }
                return Err(classify_ffi_error(vml, raw_err));
            }
        };

        let mut top_level: Vec<FyreSubtreeNode> = wire_doc
            .children
            .iter()
            .filter(|c| !matches!(c.kind, WireNodeKind::Comment | WireNodeKind::DocumentType))
            .map(WireSubtreeNode::to_fyre)
            .collect();

        enforce_depth_limit(&top_level, 0)?;

        if !top_level.iter().any(|n| n.kind == FyreNodeKind::Element) {
            return Err(VmlParseError::MissingRootElement);
        }

        let mut diagnostics = Vec::new();
        let is_vml_envelope = top_level.len() == 1
            && top_level[0].kind == FyreNodeKind::Element
            && top_level[0].tag == "vml";

        if is_vml_envelope {
            let document_root = top_level.pop().expect("checked len == 1");
            let mut head = VmlHeadMetadata::default();
            let mut body_node: Option<FyreSubtreeNode> = None;
            let mut fallback_view_children: Vec<FyreSubtreeNode> = Vec::new();

            for child in &document_root.children {
                if child.kind == FyreNodeKind::Element && child.tag == "head" {
                    extract_head_metadata(child, &mut head, &mut diagnostics, &mut next_id);
                } else if child.kind == FyreNodeKind::Element && child.tag == "body" {
                    body_node = Some(child.clone());
                } else if child.kind == FyreNodeKind::Element {
                    fallback_view_children.push(child.clone());
                }
            }

            let root = if let Some(body) = body_node {
                body
            } else if fallback_view_children.len() == 1 {
                fallback_view_children.pop().expect("checked len == 1")
            } else if !fallback_view_children.is_empty() {
                FyreSubtreeNode::fragment(allocate_id(&mut next_id), fallback_view_children)
            } else {
                FyreSubtreeNode::fragment(allocate_id(&mut next_id), Vec::new())
            };

            Ok(ParsedVmlDocument {
                doctype,
                is_fragment: false,
                head,
                root,
                document_root,
                next_node_id: FyreNodeId(next_id),
                diagnostics,
            })
        } else {
            let root = if top_level.len() == 1 {
                top_level.pop().expect("checked len == 1")
            } else {
                FyreSubtreeNode::fragment(allocate_id(&mut next_id), top_level)
            };
            let document_root = root.clone();
            Ok(ParsedVmlDocument {
                doctype,
                is_fragment: true,
                head: VmlHeadMetadata::default(),
                root,
                document_root,
                next_node_id: FyreNodeId(next_id),
                diagnostics,
            })
        }
    }

    /// Iteratively serializes a [`FyreSubtreeNode`] back to XML/VML via `crane_vml_serialize`.
    pub fn serialize(node: &FyreSubtreeNode) -> Result<String, String> {
        let wire_node = WireSubtreeNode::from_fyre(node);
        let bytes = encode_subtree_node(&wire_node)
            .map_err(|e| format!("Failed encoding node for VML serialization: {e:?}"))?;
        ffi::vml_serialize(&bytes)
            .map_err(|code| format!("crane_vml_serialize failed with status {code}"))
    }
}

pub(crate) fn extract_head_metadata(
    head_node: &FyreSubtreeNode,
    head: &mut VmlHeadMetadata,
    diagnostics: &mut Vec<FyreDiagnostic>,
    next_id: &mut u64,
) {
    for child in &head_node.children {
        if child.kind != FyreNodeKind::Element {
            continue;
        }
        // VML 2.0 §5.3: direct child elements of `<head>` carrying `template="launch|..."`
        if let Some(tpl_attr) = child.attr("template")
            && let Some(kind) = FyreLifecycleTemplateKind::from_name(tpl_attr)
        {
            let presentation = child
                .attr("presentation")
                .and_then(FyreLifecyclePresentation::from_name)
                .unwrap_or(FyreLifecyclePresentation::Automatic);
            head.lifecycle_templates.push(FyreLifecycleTemplate {
                kind,
                presentation,
                root: child.clone(),
            });
            continue;
        }

        match child.tag.as_str() {
            "title" => {
                let t = child.text_content().trim().to_owned();
                if !t.is_empty() {
                    head.title = Some(t);
                }
            }
            "link" => {
                let rel = child.attr("rel").unwrap_or("").trim().to_owned();
                let href = child.attr("href").unwrap_or("").trim().to_owned();
                if !href.is_empty() && rel.eq_ignore_ascii_case("stylesheet") {
                    head.stylesheet_links.push(VmlStylesheetLink {
                        rel,
                        href,
                        content_type: child.attr("type").map(str::to_owned),
                        media: child.attr("media").map(str::to_owned),
                    });
                }
            }
            "style" => {
                head.inline_styles.push(VmlInlineStyleSheet {
                    content_type: child.attr("type").map(str::to_owned),
                    media: child.attr("media").map(str::to_owned),
                    css: child.text_content(),
                });
            }
            "meta" => {
                head.meta.push(VmlMetaTag {
                    name: child.attr("name").map(str::to_owned),
                    content: child.attr("content").map(str::to_owned),
                    attributes: child.attributes.clone(),
                });
            }
            "FontFace" => {
                let family = child.attr("family").unwrap_or("").trim().to_owned();
                if !family.is_empty() {
                    let weight = child
                        .attr("weight")
                        .and_then(|w| w.trim().parse::<u16>().ok())
                        .unwrap_or(400);
                    let style = child
                        .attr("style")
                        .map(FyreFontStyle::from_str_token)
                        .unwrap_or_default();
                    let display = child
                        .attr("display")
                        .map(FyreFontDisplay::from_str_token)
                        .unwrap_or_default();
                    head.font_faces.push(FyreFontFacePayload {
                        family,
                        source_url: child
                            .attr("src")
                            .or_else(|| child.attr("url"))
                            .map(str::to_owned),
                        weight,
                        style,
                        display,
                        data: child.attr("data").map(str::to_owned),
                        file_extension: child
                            .attr("extension")
                            .or_else(|| child.attr("format"))
                            .map(str::to_owned),
                    });
                }
            }
            "template" => {
                let name = child.attr("name").or_else(|| child.attr("template")).unwrap_or("");
                if let Some(kind) = FyreLifecycleTemplateKind::from_name(name) {
                    let presentation = child
                        .attr("presentation")
                        .and_then(FyreLifecyclePresentation::from_name)
                        .unwrap_or(FyreLifecyclePresentation::Automatic);
                    let elem_children: Vec<FyreSubtreeNode> = child
                        .children
                        .iter()
                        .filter(|c| c.kind == FyreNodeKind::Element)
                        .cloned()
                        .collect();
                    let root = if elem_children.len() == 1 {
                        elem_children.into_iter().next().expect("checked len == 1")
                    } else if !elem_children.is_empty() {
                        let id = FyreNodeId(*next_id);
                        *next_id = next_id.saturating_add(1);
                        FyreSubtreeNode::fragment(id, elem_children)
                    } else {
                        child.clone()
                    };
                    head.lifecycle_templates.push(FyreLifecycleTemplate { kind, presentation, root });
                } else if !name.is_empty() {
                    diagnostics.push(
                        FyreDiagnostic::warning(
                            crate::types::diag_codes::TAG_CONTEXT,
                            format!("Unknown lifecycle <template name=\"{name}\"> in <head>"),
                        )
                        .with_node(child.id),
                    );
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn infer_control_state(
    tag: &str,
    attributes: &BTreeMap<String, String>,
) -> Option<FyreControlState> {
    match tag {
        "TextInput" | "TextField" | "SecureField" | "TextEditor" => {
            let val = attributes.get("value").cloned().unwrap_or_default();
            Some(FyreControlState::text(val))
        }
        "Checkbox" | "Toggler" | "Toggle" | "DisclosureGroup" => {
            let checked = attributes
                .get("checked")
                .or_else(|| attributes.get("isOn"))
                .or_else(|| attributes.get("isExpanded"))
                .is_some_and(|v| is_truthy_attr(v));
            Some(FyreControlState::Checked(checked))
        }
        "Slider" | "VerticalSlider" | "Stepper" | "ProgressBar" | "ProgressView" | "Gauge" => {
            let value =
                attributes.get("value").and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(0.0);
            let min = attributes.get("min").and_then(|v| v.trim().parse::<f64>().ok());
            let max = attributes.get("max").and_then(|v| v.trim().parse::<f64>().ok());
            let step = attributes.get("step").and_then(|v| v.trim().parse::<f64>().ok());
            Some(FyreControlState::numeric(value, min, max, step))
        }
        "Radio" => {
            let is_checked = if let Some(chk) = attributes.get("checked") {
                is_truthy_attr(chk)
            } else if let Some(sel) = attributes.get("selected").or_else(|| attributes.get("selection")) {
                let val = attributes.get("value").map(String::as_str).unwrap_or("");
                (!val.is_empty() && sel == val) || is_truthy_attr(sel)
            } else {
                false
            };
            Some(FyreControlState::Checked(is_checked))
        }
        "PickList" | "Picker" | "ComboBox" | "TabView" | "List" | "Table" => {
            let sel = attributes
                .get("selection")
                .or_else(|| attributes.get("selected"))
                .or_else(|| attributes.get("value"))
                .cloned()
                .unwrap_or_default();
            Some(FyreControlState::selection_single(sel))
        }
        _ => None,
    }
}

pub(crate) fn infer_interaction_states(
    attributes: &BTreeMap<String, String>,
    control_state: Option<&FyreControlState>,
) -> FyreInteractionStates {
    let mut states = FyreInteractionStates::NONE;
    if let Some(v) = attributes.get("disabled")
        && is_presence_bool_true(v, "disabled")
    {
        states.insert(FyreInteractionStates::DISABLED);
    }
    if attributes
        .get("aria-disabled")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
    {
        states.insert(FyreInteractionStates::DISABLED);
    }
    if matches!(control_state, Some(FyreControlState::Checked(true))) {
        states.insert(FyreInteractionStates::CHECKED);
    }
    states
}

fn is_truthy_attr(raw: &str) -> bool {
    matches!(raw.trim().to_ascii_lowercase().as_str(), "" | "true" | "1" | "yes" | "checked" | "on")
}

fn is_presence_bool_true(raw: &str, attr_name: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower == "true"
        || lower == "1"
        || lower.eq_ignore_ascii_case(attr_name)
}

fn extract_and_validate_iced_doctype(vml: &str) -> Result<Option<String>, VmlParseError> {
    let trimmed = vml.trim_start_matches('\u{feff}').trim_start();
    let lower_prefix: String = trimmed.chars().take(16).collect::<String>().to_ascii_lowercase();
    if lower_prefix.starts_with("<!doctype") {
        let Some(close_idx) = trimmed.find('>') else {
            return Err(VmlParseError::DisallowedDtd {
                line: 1,
                column: 1,
                detail: "Unterminated <!doctype> declaration".to_owned(),
            });
        };
        let inner = trimmed[9..close_idx].trim();
        if inner.contains('[')
            || inner.to_ascii_uppercase().contains("SYSTEM")
            || inner.to_ascii_uppercase().contains("PUBLIC")
        {
            return Err(VmlParseError::DisallowedDtd {
                line: 1,
                column: 1,
                detail: "DTD subsets and external identifiers are forbidden in VML 2.0".to_owned(),
            });
        }
        let norm = inner.to_ascii_lowercase();
        if norm != "iced+vml" && norm != "vml" {
            return Err(VmlParseError::DisallowedDtd {
                line: 1,
                column: 1,
                detail: format!("Unsupported doctype '{inner}'; expected 'iced+vml' or 'vml'"),
            });
        }
        return Ok(Some(norm));
    }
    Ok(None)
}

fn enforce_depth_limit(roots: &[FyreSubtreeNode], base_depth: usize) -> Result<(), VmlParseError> {
    let mut stack: Vec<(&FyreSubtreeNode, usize)> =
        roots.iter().map(|n| (n, base_depth + 1)).collect();
    while let Some((node, depth)) = stack.pop() {
        if depth > MAX_VML_NESTING_DEPTH {
            return Err(VmlParseError::MaxDepthExceeded { limit: MAX_VML_NESTING_DEPTH });
        }
        for child in &node.children {
            stack.push((child, depth + 1));
        }
    }
    Ok(())
}

fn classify_ffi_error(vml: &str, err: ffi::VmlFfiError) -> VmlParseError {
    let msg_lower = err.message.to_ascii_lowercase();
    if msg_lower.contains("dtd")
        || msg_lower.contains("entity")
        || msg_lower.contains("doctype")
        || msg_lower.contains("attlist")
        || msg_lower.contains("notation")
    {
        return VmlParseError::DisallowedDtd {
            line: err.line.max(1) as usize,
            column: err.col.max(1) as usize,
            detail: err.message,
        };
    }
    if msg_lower.contains("depth") {
        return VmlParseError::MaxDepthExceeded { limit: MAX_VML_NESTING_DEPTH };
    }
    if vml.trim().is_empty() {
        return VmlParseError::EmptyInput;
    }
    VmlParseError::XmlError { detail: err.message, position: u64::from(err.col) }
}
