//! Core Fyre bridge data types for VML 2.0 (`text/iced+vml`) and VSS 1.0 (`text/iced+vss`).

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::env;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::json::JsonValue;
use crate::profile::FyreColorScheme;
use crate::sha256::sha256_hex;
use crate::{FYRE_DIALECT, VML_MEDIA_TYPE, VSS_MEDIA_TYPE};

/// Maximum UTF-8 JSON bytes persisted per origin for Tier 2 lifecycle templates (128 KiB).
pub const MAX_LIFECYCLE_CACHE_BYTES_PER_ORIGIN: usize = 128 * 1024;
/// Maximum number of origins retained in the Tier 2 lifecycle LRU cache.
pub const MAX_LIFECYCLE_CACHED_ORIGINS: usize = 32;
/// On-disk JSON schema version for Tier 2 lifecycle caches.
pub const LIFECYCLE_CACHE_SCHEMA_VERSION: u32 = 1;
/// Maximum deduplicated diagnostic keys retained in [`FyreDiagnosticLog`].
pub const MAX_DIAGNOSTIC_DEDUPE_KEYS: usize = 1024;
/// Maximum byte size of an encoded [`FyreRestorableSessionState`] (64 KiB).
pub const MAX_RESTORABLE_SESSION_BYTES: usize = 65_536;
/// Current schema version for [`FyreRestorableSessionState`].
pub const RESTORABLE_SESSION_SCHEMA_VERSION: u32 = 1;

/// All 22 normative `FYRE-*` diagnostic code constants (`SPEC.md` §11.1).
pub mod diag_codes {
    pub const TAG_UNKNOWN: &str = "FYRE-TAG-001";
    pub const TAG_CASING: &str = "FYRE-TAG-002";
    pub const TAG_CONTEXT: &str = "FYRE-TAG-003";
    pub const MOD_UNKNOWN: &str = "FYRE-MOD-001";
    pub const MOD_INVALID_ARG: &str = "FYRE-MOD-002";
    pub const MOD_CONTEXT_MISMATCH: &str = "FYRE-MOD-003";
    pub const MOD_LIMIT_EXCEEDED: &str = "FYRE-MOD-004";
    pub const ATTR_SANITIZED: &str = "FYRE-ATTR-001";
    pub const VIEW_FAULT: &str = "FYRE-VIEW-001";
    pub const VIEW_CONSTRAINT: &str = "FYRE-VIEW-002";
    pub const EVT_INVALID_JSON: &str = "FYRE-EVT-001";
    pub const EVT_SUPPRESSED: &str = "FYRE-EVT-002";
    pub const BRIDGE_ERROR: &str = "FYRE-BRIDGE-001";
    pub const ENV_MISSING: &str = "FYRE-ENV-001";
    pub const NAV_MOUNT_TIMEOUT: &str = "FYRE-NAV-001";
    pub const NAV_STALE_MOUNT: &str = "FYRE-NAV-002";
    pub const NAV_ERROR: &str = "FYRE-NAV-003";
    pub const LIFECYCLE_CACHE: &str = "FYRE-LIFECYCLE-001";
    pub const FONT_LOAD: &str = "FYRE-FONT-001";
    pub const FONT_WOFF_UNSUPPORTED: &str = "FYRE-FONT-002";
    pub const CONSOLE_MESSAGE: &str = "FYRE-CONSOLE-001";
    pub const DEVTOOLS_ERROR: &str = "FYRE-DEVTOOLS-001";

    /// Complete catalog of all 22 normative diagnostic codes.
    pub const ALL: &[&str] = &[
        TAG_UNKNOWN,
        TAG_CASING,
        TAG_CONTEXT,
        MOD_UNKNOWN,
        MOD_INVALID_ARG,
        MOD_CONTEXT_MISMATCH,
        MOD_LIMIT_EXCEEDED,
        ATTR_SANITIZED,
        VIEW_FAULT,
        VIEW_CONSTRAINT,
        EVT_INVALID_JSON,
        EVT_SUPPRESSED,
        BRIDGE_ERROR,
        ENV_MISSING,
        NAV_MOUNT_TIMEOUT,
        NAV_STALE_MOUNT,
        NAV_ERROR,
        LIFECYCLE_CACHE,
        FONT_LOAD,
        FONT_WOFF_UNSUPPORTED,
        CONSOLE_MESSAGE,
        DEVTOOLS_ERROR,
    ];
}

/// Unique identifier for a DOM/VML node within a tab's document tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct FyreNodeId(pub u64);

impl fmt::Display for FyreNodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "node#{}", self.0)
    }
}

/// Unique identifier for a tab managed by a Fyre host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct FyreTabId(pub u64);

impl fmt::Display for FyreTabId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "tab#{}", self.0)
    }
}

/// Structural kind of a node in a [`FyreSubtreeNode`] tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FyreNodeKind {
    Element,
    Text,
    Fragment,
}

/// Bitmask of interactive and pseudo-class states currently active on a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FyreInteractionStates(u32);

impl FyreInteractionStates {
    pub const NONE: Self = Self(0);
    pub const HOVER: Self = Self(1 << 0);
    pub const ACTIVE: Self = Self(1 << 1);
    pub const FOCUS: Self = Self(1 << 2);
    pub const FOCUS_VISIBLE: Self = Self(1 << 3);
    pub const DISABLED: Self = Self(1 << 4);
    pub const CHECKED: Self = Self(1 << 5);

    #[must_use]
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits & 0x3f)
    }

    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }

    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[must_use]
    pub const fn contains(self, flag: Self) -> bool {
        (self.0 & flag.0) == flag.0
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub fn insert(&mut self, flag: Self) {
        self.0 |= flag.0;
    }

    pub fn remove(&mut self, flag: Self) {
        self.0 &= !flag.0;
    }

    pub fn set(&mut self, flag: Self, enabled: bool) {
        if enabled {
            self.insert(flag);
        } else {
            self.remove(flag);
        }
    }
}

/// All 8 normative wire `ControlState` schemas (`SPEC.md` §4.2).
#[derive(Debug, Clone, PartialEq)]
pub enum FyreControlState {
    None,
    Text {
        value: String,
        selection_start: Option<i32>,
        selection_end: Option<i32>,
    },
    Checked(bool),
    Selection(Vec<String>),
    Numeric {
        value: f64,
        min: Option<f64>,
        max: Option<f64>,
        step: Option<f64>,
    },
    Date(String),
    MultiDate(Vec<String>),
    Color(String),
}

impl FyreControlState {
    #[must_use]
    pub fn text(value: impl Into<String>) -> Self {
        Self::Text { value: value.into(), selection_start: None, selection_end: None }
    }

    #[must_use]
    pub fn text_with_selection(
        value: impl Into<String>,
        selection_start: Option<i32>,
        selection_end: Option<i32>,
    ) -> Self {
        Self::Text { value: value.into(), selection_start, selection_end }
    }

    #[must_use]
    pub const fn numeric(
        value: f64,
        min: Option<f64>,
        max: Option<f64>,
        step: Option<f64>,
    ) -> Self {
        Self::Numeric { value, min, max, step }
    }

    #[must_use]
    pub fn selection_single(value: impl Into<String>) -> Self {
        let s = value.into();
        if s.is_empty() { Self::Selection(Vec::new()) } else { Self::Selection(vec![s]) }
    }

    #[must_use]
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { value, .. } | Self::Date(value) | Self::Color(value) => {
                Some(value.as_str())
            }
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Checked(b) => Some(*b),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_number(&self) -> Option<f64> {
        match self {
            Self::Numeric { value, .. } => Some(*value),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_selection(&self) -> Option<&str> {
        match self {
            Self::Selection(items) => items.first().map(String::as_str),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_selection_list(&self) -> Option<&[String]> {
        match self {
            Self::Selection(items) | Self::MultiDate(items) => Some(items.as_slice()),
            _ => None,
        }
    }
}

/// Immutable snapshot of a VML node and its descendant subtree.
#[derive(Debug, Clone, PartialEq)]
pub struct FyreSubtreeNode {
    pub id: FyreNodeId,
    pub kind: FyreNodeKind,
    pub tag: String,
    pub text: String,
    pub attributes: BTreeMap<String, String>,
    pub children: Vec<FyreSubtreeNode>,
    pub inline_style: Option<String>,
    pub resolved_styles: Vec<String>,
    pub control_state: Option<FyreControlState>,
    pub interaction_states: FyreInteractionStates,
}

impl FyreSubtreeNode {
    #[must_use]
    pub fn element(id: FyreNodeId, tag: impl Into<String>) -> Self {
        Self {
            id,
            kind: FyreNodeKind::Element,
            tag: tag.into(),
            text: String::new(),
            attributes: BTreeMap::new(),
            children: Vec::new(),
            inline_style: None,
            resolved_styles: Vec::new(),
            control_state: None,
            interaction_states: FyreInteractionStates::NONE,
        }
    }

    #[must_use]
    pub fn text(id: FyreNodeId, text: impl Into<String>) -> Self {
        Self {
            id,
            kind: FyreNodeKind::Text,
            tag: String::new(),
            text: text.into(),
            attributes: BTreeMap::new(),
            children: Vec::new(),
            inline_style: None,
            resolved_styles: Vec::new(),
            control_state: None,
            interaction_states: FyreInteractionStates::NONE,
        }
    }

    #[must_use]
    pub fn fragment(id: FyreNodeId, children: Vec<FyreSubtreeNode>) -> Self {
        Self {
            id,
            kind: FyreNodeKind::Fragment,
            tag: String::new(),
            text: String::new(),
            attributes: BTreeMap::new(),
            children,
            inline_style: None,
            resolved_styles: Vec::new(),
            control_state: None,
            interaction_states: FyreInteractionStates::NONE,
        }
    }

    #[must_use]
    pub fn with_attr(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        let key = name.into();
        let val = value.into();
        if key == "style" {
            self.inline_style = Some(val.clone());
        }
        self.attributes.insert(key, val);
        self
    }

    #[must_use]
    pub fn with_children(mut self, children: Vec<FyreSubtreeNode>) -> Self {
        self.children = children;
        self
    }

    #[must_use]
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes.get(name).map(String::as_str)
    }

    #[must_use]
    pub fn id_attr(&self) -> Option<&str> {
        self.attr("id")
    }

    pub fn classes(&self) -> impl Iterator<Item = &str> {
        self.attr("class").into_iter().flat_map(str::split_whitespace)
    }

    #[must_use]
    pub fn has_class(&self, class_name: &str) -> bool {
        self.classes().any(|c| c == class_name)
    }

    /// Collects concatenated descendant text content iteratively (2,000+ depth safe).
    #[must_use]
    pub fn text_content(&self) -> String {
        let mut out = String::new();
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            if node.kind == FyreNodeKind::Text {
                out.push_str(&node.text);
            }
            for child in node.children.iter().rev() {
                stack.push(child);
            }
        }
        out
    }

    /// Finds a node in this subtree by its [`FyreNodeId`] iteratively.
    #[must_use]
    pub fn find_by_id(&self, id: FyreNodeId) -> Option<&Self> {
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            if node.id == id {
                return Some(node);
            }
            for child in node.children.iter().rev() {
                stack.push(child);
            }
        }
        None
    }

    /// Finds the first element node whose XML `id` attribute matches `attr_id` iteratively.
    #[must_use]
    pub fn find_by_attr_id(&self, attr_id: &str) -> Option<&Self> {
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            if node.kind == FyreNodeKind::Element && node.id_attr() == Some(attr_id) {
                return Some(node);
            }
            for child in node.children.iter().rev() {
                stack.push(child);
            }
        }
        None
    }

    /// Counts all nodes in this subtree iteratively.
    #[must_use]
    pub fn node_count(&self) -> usize {
        let mut count = 0usize;
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            count += 1;
            for child in &node.children {
                stack.push(child);
            }
        }
        count
    }

    /// Returns the maximum [`FyreNodeId`] anywhere in this subtree iteratively.
    #[must_use]
    pub fn max_node_id(&self) -> FyreNodeId {
        let mut max_id = self.id.0;
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            if node.id.0 > max_id {
                max_id = node.id.0;
            }
            for child in &node.children {
                stack.push(child);
            }
        }
        FyreNodeId(max_id)
    }

    /// Iteratively validates that every node in this subtree has a non-zero unique [`FyreNodeId`].
    /// Returns `Err(duplicate_or_zero_id)` on duplicate/DAG reuse or `FyreNodeId(0)`.
    pub fn validate_unique_ids(&self) -> Result<usize, FyreNodeId> {
        let mut seen = HashSet::new();
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            if node.id.0 == 0 || !seen.insert(node.id) {
                return Err(node.id);
            }
            for child in &node.children {
                stack.push(child);
            }
        }
        Ok(seen.len())
    }

    /// Iteratively clones this subtree with fresh sequential [`FyreNodeId`]s (2,000+ depth safe).
    #[must_use]
    pub fn clone_with_fresh_ids(&self, next_id: &mut u64) -> Self {
        enum Task<'a> {
            Visit(&'a FyreSubtreeNode),
            Build(&'a FyreSubtreeNode, u64, usize),
        }
        let mut stack = vec![Task::Visit(self)];
        let mut built: Vec<Self> = Vec::new();
        while let Some(task) = stack.pop() {
            match task {
                Task::Visit(node) => {
                    let assigned = *next_id;
                    *next_id = next_id.saturating_add(1);
                    stack.push(Task::Build(node, assigned, node.children.len()));
                    for child in node.children.iter().rev() {
                        stack.push(Task::Visit(child));
                    }
                }
                Task::Build(node, assigned, count) => {
                    let children = built.split_off(built.len() - count);
                    built.push(Self {
                        id: FyreNodeId(assigned),
                        kind: node.kind,
                        tag: node.tag.clone(),
                        text: node.text.clone(),
                        attributes: node.attributes.clone(),
                        children,
                        inline_style: node.inline_style.clone(),
                        resolved_styles: node.resolved_styles.clone(),
                        control_state: node.control_state.clone(),
                        interaction_states: node.interaction_states,
                    });
                }
            }
        }
        built.pop().expect("root always yields one node")
    }

    /// Iterative JSON serialization (safe at 2,000+ depth).
    pub(crate) fn to_json_value(&self) -> JsonValue {
        enum Task<'a> {
            Visit(&'a FyreSubtreeNode),
            Build(&'a FyreSubtreeNode, usize),
        }
        let mut stack = vec![Task::Visit(self)];
        let mut built: Vec<JsonValue> = Vec::new();
        while let Some(task) = stack.pop() {
            match task {
                Task::Visit(node) => {
                    stack.push(Task::Build(node, node.children.len()));
                    for child in node.children.iter().rev() {
                        stack.push(Task::Visit(child));
                    }
                }
                Task::Build(node, count) => {
                    let kids = built.split_off(built.len() - count);
                    let mut map = BTreeMap::new();
                    #[allow(clippy::cast_precision_loss)]
                    map.insert("id".to_owned(), JsonValue::Number(node.id.0 as f64));
                    let kind_str = match node.kind {
                        FyreNodeKind::Element => "element",
                        FyreNodeKind::Text => "text",
                        FyreNodeKind::Fragment => "fragment",
                    };
                    map.insert("kind".to_owned(), JsonValue::String(kind_str.to_owned()));
                    if !node.tag.is_empty() {
                        map.insert("tag".to_owned(), JsonValue::String(node.tag.clone()));
                    }
                    if !node.text.is_empty() {
                        map.insert("text".to_owned(), JsonValue::String(node.text.clone()));
                    }
                    if !node.attributes.is_empty() {
                        let attrs = node
                            .attributes
                            .iter()
                            .map(|(k, v)| (k.clone(), JsonValue::String(v.clone())))
                            .collect();
                        map.insert("attributes".to_owned(), JsonValue::Object(attrs));
                    }
                    if !node.resolved_styles.is_empty() {
                        let styles =
                            node.resolved_styles.iter().cloned().map(JsonValue::String).collect();
                        map.insert("resolvedStyles".to_owned(), JsonValue::Array(styles));
                    }
                    if !kids.is_empty() {
                        map.insert("children".to_owned(), JsonValue::Array(kids));
                    }
                    built.push(JsonValue::Object(map));
                }
            }
        }
        built.pop().unwrap_or(JsonValue::Null)
    }

    pub(crate) fn from_json_value(val: &JsonValue) -> Option<Self> {
        let obj = val.as_object()?;
        let id = FyreNodeId(obj.get("id").and_then(JsonValue::as_u64).unwrap_or(1));
        let kind = match obj.get("kind").and_then(JsonValue::as_str).unwrap_or("element") {
            "text" => FyreNodeKind::Text,
            "fragment" => FyreNodeKind::Fragment,
            _ => FyreNodeKind::Element,
        };
        let tag = obj.get("tag").and_then(JsonValue::as_str).unwrap_or("").to_owned();
        let text = obj.get("text").and_then(JsonValue::as_str).unwrap_or("").to_owned();
        let mut attributes = BTreeMap::new();
        if let Some(attr_obj) = obj.get("attributes").and_then(JsonValue::as_object) {
            for (k, v) in attr_obj {
                if let Some(s) = v.as_str() {
                    attributes.insert(k.clone(), s.to_owned());
                }
            }
        }
        let inline_style = attributes.get("style").cloned();
        let resolved_styles = obj
            .get("resolvedStyles")
            .and_then(JsonValue::as_array)
            .map(|arr| arr.iter().filter_map(JsonValue::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let children = obj
            .get("children")
            .and_then(JsonValue::as_array)
            .map(|arr| arr.iter().filter_map(Self::from_json_value).collect())
            .unwrap_or_default();
        let control_state = (kind == FyreNodeKind::Element)
            .then(|| crate::vml_parser::infer_control_state(&tag, &attributes))
            .flatten();
        let interaction_states = if kind == FyreNodeKind::Element {
            crate::vml_parser::infer_interaction_states(&attributes, control_state.as_ref())
        } else {
            FyreInteractionStates::NONE
        };
        Some(Self {
            id,
            kind,
            tag,
            text,
            attributes,
            children,
            inline_style,
            resolved_styles,
            control_state,
            interaction_states,
        })
    }
}

/// Alignment anchor for [`RenderOp::ScrollIntoView`] (`0..=5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum FyreScrollAnchor {
    #[default]
    Top = 0,
    Center = 1,
    Bottom = 2,
    Leading = 3,
    Trailing = 4,
    Nearest = 5,
}

impl FyreScrollAnchor {
    #[must_use]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Top),
            1 => Some(Self::Center),
            2 => Some(Self::Bottom),
            3 => Some(Self::Leading),
            4 => Some(Self::Trailing),
            5 => Some(Self::Nearest),
            _ => None,
        }
    }
}

/// All 13 normative `RenderOp` wire mutations (`SPEC.md` §4.2).
#[derive(Debug, Clone, PartialEq)]
pub enum RenderOp {
    /// Tag `0`: replace entire document root.
    ResetDocument { root: FyreSubtreeNode },
    /// Tag `1`: insert subtree under `parent_id` immediately after `previous_sibling_id` (or at 0).
    InsertSubtree {
        parent_id: FyreNodeId,
        previous_sibling_id: Option<FyreNodeId>,
        node: FyreSubtreeNode,
    },
    /// Tag `2`: remove node and its entire descendant subtree.
    RemoveNode { node_id: FyreNodeId },
    /// Tag `3`: set or update an exact-case attribute.
    SetAttribute { node_id: FyreNodeId, name: String, value: String },
    /// Tag `4`: remove an exact-case attribute.
    RemoveAttribute { node_id: FyreNodeId, name: String },
    /// Tag `5`: replace text value on a node.
    SetText { node_id: FyreNodeId, text: String },
    /// Tag `6`: update authoritative live control state.
    SetControlState { node_id: FyreNodeId, state: FyreControlState },
    /// Tag `7`: move keyboard focus to `node_id` (or blur if `None`).
    SetFocus { node_id: Option<FyreNodeId> },
    /// Tag `8`: replace interaction state bitmask.
    SetInteractionStates { node_id: FyreNodeId, states: FyreInteractionStates },
    /// Tag `9`: scroll container to `(x, y)`.
    ScrollTo { node_id: FyreNodeId, x: f64, y: f64, animated: bool },
    /// Tag `10`: scroll node into view aligned to `anchor`.
    ScrollIntoView { node_id: FyreNodeId, anchor: FyreScrollAnchor, animated: bool },
    /// Tag `11`: set resolved VSS modifier statements (`None` clears to fallback inline style).
    SetResolvedStyles { node_id: FyreNodeId, statements: Option<Vec<String>> },
    /// Tag `12`: set interned styles by indexing into `RenderCommit.style_table`.
    SetInternedStyles { node_id: FyreNodeId, indices: Vec<u32> },
}

/// Diagnostic category per `SPEC.md` §11.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FyreDiagnosticCategory {
    Tag,
    Modifier,
    Attribute,
    View,
    Event,
    Bridge,
    Environment,
    Navigation,
    Network,
    Media,
    Console,
    General,
}

impl FyreDiagnosticCategory {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tag => "tag",
            Self::Modifier => "modifier",
            Self::Attribute => "attribute",
            Self::View => "view",
            Self::Event => "event",
            Self::Bridge => "bridge",
            Self::Environment => "environment",
            Self::Navigation => "navigation",
            Self::Network => "network",
            Self::Media => "media",
            Self::Console => "console",
            Self::General => "general",
        }
    }

    #[must_use]
    pub fn from_code(code: &str) -> Self {
        if code.starts_with("FYRE-TAG-") {
            Self::Tag
        } else if code.starts_with("FYRE-MOD-") {
            Self::Modifier
        } else if code.starts_with("FYRE-ATTR-") {
            Self::Attribute
        } else if code.starts_with("FYRE-VIEW-") {
            Self::View
        } else if code.starts_with("FYRE-EVT-") {
            Self::Event
        } else if code.starts_with("FYRE-BRIDGE-") {
            Self::Bridge
        } else if code.starts_with("FYRE-ENV-") {
            Self::Environment
        } else if code.starts_with("FYRE-NAV-") {
            Self::Navigation
        } else if code.starts_with("FYRE-LIFECYCLE-") {
            Self::Network
        } else if code.starts_with("FYRE-FONT-") {
            Self::Media
        } else if code.starts_with("FYRE-CONSOLE-") {
            Self::Console
        } else {
            Self::General
        }
    }
}

/// Severity level for structured `FYRE-*` diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FyreDiagnosticSeverity {
    Info = 0,
    Warning = 1,
    Error = 2,
}

impl FyreDiagnosticSeverity {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warning => "WARNING",
            Self::Error => "ERROR",
        }
    }
}

/// Structured diagnostic event (`SPEC.md` §11.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FyreDiagnostic {
    pub id: u64,
    pub timestamp_ms: u64,
    pub severity: FyreDiagnosticSeverity,
    pub category: FyreDiagnosticCategory,
    pub code: String,
    pub node_id: Option<FyreNodeId>,
    pub node_summary: Option<String>,
    pub message: String,
    pub hint: Option<String>,
}

impl FyreDiagnostic {
    #[must_use]
    pub fn new(
        severity: FyreDiagnosticSeverity,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        let code_str = code.into();
        let category = FyreDiagnosticCategory::from_code(&code_str);
        Self {
            id: 0,
            timestamp_ms: now_unix_ms(),
            severity,
            category,
            code: code_str,
            node_id: None,
            node_summary: None,
            message: message.into(),
            hint: None,
        }
    }

    #[must_use]
    pub fn info(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(FyreDiagnosticSeverity::Info, code, message)
    }

    #[must_use]
    pub fn warning(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(FyreDiagnosticSeverity::Warning, code, message)
    }

    #[must_use]
    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(FyreDiagnosticSeverity::Error, code, message)
    }

    #[must_use]
    pub fn with_node(mut self, node_id: FyreNodeId) -> Self {
        self.node_id = Some(node_id);
        if self.node_summary.is_none() {
            self.node_summary = Some(node_id.to_string());
        }
        self
    }

    #[must_use]
    pub fn with_node_summary(mut self, summary: impl Into<String>) -> Self {
        self.node_summary = Some(summary.into());
        self
    }

    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    #[must_use]
    pub fn dedupe_key(&self) -> (String, Option<String>, String) {
        (
            self.code.clone(),
            self.node_summary.clone().or_else(|| self.node_id.map(|id| id.to_string())),
            self.message.clone(),
        )
    }
}

/// Callback invoked whenever a new non-deduplicated diagnostic is recorded.
pub type DiagnosticObserver = Arc<dyn Fn(&FyreDiagnostic) + Send + Sync>;

/// Unified diagnostic collector with a 1,024-key FIFO deduplication ring, observer hub,
/// and Debug/Release severity & stderr defaults (`SPEC.md` §11.2).
pub struct FyreDiagnosticLog {
    next_id: u64,
    entries: Vec<FyreDiagnostic>,
    ring_order: VecDeque<(String, Option<String>, String)>,
    ring_set: HashSet<(String, Option<String>, String)>,
    max_keys: usize,
    minimum_severity: FyreDiagnosticSeverity,
    mirror_to_stderr: bool,
    observers: Vec<(u64, DiagnosticObserver)>,
    next_observer_token: u64,
}

impl fmt::Debug for FyreDiagnosticLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FyreDiagnosticLog")
            .field("entries", &self.entries.len())
            .field("dedupe_ring_len", &self.ring_set.len())
            .field("minimum_severity", &self.minimum_severity)
            .field("mirror_to_stderr", &self.mirror_to_stderr)
            .finish()
    }
}

impl Clone for FyreDiagnosticLog {
    fn clone(&self) -> Self {
        Self {
            next_id: self.next_id,
            entries: self.entries.clone(),
            ring_order: self.ring_order.clone(),
            ring_set: self.ring_set.clone(),
            max_keys: self.max_keys,
            minimum_severity: self.minimum_severity,
            mirror_to_stderr: self.mirror_to_stderr,
            observers: self.observers.clone(),
            next_observer_token: self.next_observer_token,
        }
    }
}

impl Default for FyreDiagnosticLog {
    fn default() -> Self {
        Self::new()
    }
}

impl FyreDiagnosticLog {
    #[must_use]
    pub fn new() -> Self {
        let default_stderr = if cfg!(debug_assertions) {
            env::var("FYRE_DIAGNOSTICS_STDERR")
                .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no"))
                .unwrap_or(true)
        } else {
            env::var("FYRE_DIAGNOSTICS_STDERR")
                .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
        };
        let minimum_severity = if cfg!(debug_assertions) {
            FyreDiagnosticSeverity::Warning
        } else {
            FyreDiagnosticSeverity::Error
        };
        Self {
            next_id: 1,
            entries: Vec::new(),
            ring_order: VecDeque::with_capacity(MAX_DIAGNOSTIC_DEDUPE_KEYS),
            ring_set: HashSet::with_capacity(MAX_DIAGNOSTIC_DEDUPE_KEYS),
            max_keys: MAX_DIAGNOSTIC_DEDUPE_KEYS,
            minimum_severity,
            mirror_to_stderr: default_stderr,
            observers: Vec::new(),
            next_observer_token: 1,
        }
    }

    #[must_use]
    pub fn with_capacity(max_keys: usize) -> Self {
        let cap = max_keys.max(1);
        Self {
            next_id: 1,
            entries: Vec::new(),
            ring_order: VecDeque::with_capacity(cap),
            ring_set: HashSet::with_capacity(cap),
            max_keys: cap,
            minimum_severity: FyreDiagnosticSeverity::Info,
            mirror_to_stderr: false,
            observers: Vec::new(),
            next_observer_token: 1,
        }
    }

    pub fn set_minimum_severity(&mut self, severity: FyreDiagnosticSeverity) {
        self.minimum_severity = severity;
    }

    pub fn set_stderr_sink(&mut self, enabled: bool) {
        self.mirror_to_stderr = enabled;
    }

    #[must_use]
    pub const fn stderr_sink_enabled(&self) -> bool {
        self.mirror_to_stderr
    }

    pub fn add_observer(&mut self, observer: DiagnosticObserver) -> u64 {
        let token = self.next_observer_token;
        self.next_observer_token = self.next_observer_token.saturating_add(1);
        self.observers.push((token, observer));
        token
    }

    pub fn remove_observer(&mut self, token: u64) {
        self.observers.retain(|(t, _)| *t != token);
    }

    /// Records `diag` if its dedupe key is not currently in the 1,024-key FIFO ring.
    pub fn record(&mut self, mut diag: FyreDiagnostic) -> bool {
        let key = diag.dedupe_key();
        if self.ring_set.contains(&key) {
            return false;
        }
        if self.ring_order.len() >= self.max_keys
            && let Some(evicted) = self.ring_order.pop_front()
        {
            self.ring_set.remove(&evicted);
        }
        self.ring_order.push_back(key.clone());
        self.ring_set.insert(key);
        diag.id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);

        if self.mirror_to_stderr && diag.severity >= self.minimum_severity {
            let sev = diag.severity.as_str();
            let cat = diag.category.as_str();
            if let Some(ref summary) = diag.node_summary {
                eprintln!("[Fyre {sev}][{}][{cat}] {summary}: {}", diag.code, diag.message);
            } else {
                eprintln!("[Fyre {sev}][{}][{cat}] {}", diag.code, diag.message);
            }
        }
        for (_, obs) in &self.observers {
            obs(&diag);
        }
        self.entries.push(diag);
        true
    }

    pub fn record_all(&mut self, diags: impl IntoIterator<Item = FyreDiagnostic>) -> usize {
        let mut added = 0usize;
        for d in diags {
            if self.record(d) {
                added += 1;
            }
        }
        added
    }

    #[must_use]
    pub fn entries(&self) -> &[FyreDiagnostic] {
        &self.entries
    }

    #[must_use]
    pub fn dedupe_ring_len(&self) -> usize {
        self.ring_set.len()
    }

    pub fn reset_deduplication(&mut self) {
        self.ring_order.clear();
        self.ring_set.clear();
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.reset_deduplication();
    }
}

/// Ordered, atomic batch of [`RenderOp`] mutations emitted for a tab.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderCommit {
    pub tab_id: FyreTabId,
    pub sequence: u64,
    pub timestamp_ns: u64,
    pub style_table: Vec<String>,
    pub ops: Vec<RenderOp>,
    pub diagnostics: Vec<FyreDiagnostic>,
}

impl RenderCommit {
    /// Resolves interned `indices` against `self.style_table`, returning resolved slices and
    /// any out-of-bounds indices.
    #[must_use]
    pub fn resolve_styles<'a>(&'a self, indices: &[u32]) -> (Vec<&'a str>, Vec<u32>) {
        let mut resolved = Vec::with_capacity(indices.len());
        let mut invalid = Vec::new();
        for &idx in indices {
            if let Some(stmt) = self.style_table.get(idx as usize) {
                resolved.push(stmt.as_str());
            } else {
                invalid.push(idx);
            }
        }
        (resolved, invalid)
    }
}

/// Composition phase for [`FyreInputEvent::Ime`] (`0=start`, `1=update`, `2=end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FyreImePhase {
    Start = 0,
    Update = 1,
    End = 2,
}

impl FyreImePhase {
    #[must_use]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Start),
            1 => Some(Self::Update),
            2 => Some(Self::End),
            _ => None,
        }
    }
}

/// All 8 normative `FyreInputEvent` wire payloads (`SPEC.md` §4.2).
#[derive(Debug, Clone, PartialEq)]
pub enum FyreInputEvent {
    /// Tag `0`
    Activate { node_id: FyreNodeId },
    /// Tag `1`
    EditControl { node_id: FyreNodeId, state: FyreControlState },
    /// Tag `2`
    Key {
        node_id: Option<FyreNodeId>,
        key: String,
        code: String,
        is_down: bool,
        modifiers: u32,
    },
    /// Tag `3`
    Ime { node_id: FyreNodeId, phase: FyreImePhase, text: String },
    /// Tag `4`
    Focus { node_id: Option<FyreNodeId> },
    /// Tag `5`
    Hover { node_id: FyreNodeId, is_hovering: bool },
    /// Tag `6`
    CustomEvent { node_id: FyreNodeId, name: String, detail_json: Option<String> },
    /// Tag `7`
    AttributeMutation {
        node_id: FyreNodeId,
        name: String,
        value: Option<String>,
        event_name: String,
        detail_json: Option<String>,
    },
}

/// Validates a `CustomEvent` or `AttributeMutation` JSON payload per RFC 8259 (finite numbers only).
pub fn validate_custom_event_json(
    node_id: FyreNodeId,
    event_name: &str,
    json: &str,
) -> Result<(), Box<FyreDiagnostic>> {
    JsonValue::validate(json).map_err(|err| {
        Box::new(
            FyreDiagnostic::warning(
                diag_codes::EVT_INVALID_JSON,
                format!("Invalid JSON payload for CustomEvent '{event_name}': {err}"),
            )
            .with_node(node_id),
        )
    })
}

/// Modal dialog kind (`0=alert`, `1=confirm`, `2=prompt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FyreDialogKind {
    Alert(String),
    Confirm(String),
    Prompt { message: String, default_text: String },
}

/// Modal dialog request awaiting a [`FyreDialogResponse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FyreDialogRequest {
    pub id: u64,
    pub tab_id: FyreTabId,
    pub kind: FyreDialogKind,
}

/// User response resolving a [`FyreDialogRequest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FyreDialogResponse {
    Accepted(Option<String>),
    Dismissed,
}

/// Console log severity forwarded from `CRANE_EVENT_CONSOLE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FyreConsoleLevel {
    Debug = 0,
    Log = 1,
    Info = 2,
    Warning = 3,
    Error = 4,
}

impl FyreConsoleLevel {
    #[must_use]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Debug,
            1 => Self::Log,
            2 => Self::Info,
            3 => Self::Warning,
            4 => Self::Error,
            _ => Self::Log,
        }
    }

    #[must_use]
    pub const fn to_diagnostic_severity(self) -> FyreDiagnosticSeverity {
        match self {
            Self::Debug | Self::Log | Self::Info => FyreDiagnosticSeverity::Info,
            Self::Warning => FyreDiagnosticSeverity::Warning,
            Self::Error => FyreDiagnosticSeverity::Error,
        }
    }
}

/// Console event surfaced from `crane-mock` (`FYRE-CONSOLE-001`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FyreConsoleMessage {
    pub level: FyreConsoleLevel,
    pub message: String,
}

impl FyreConsoleMessage {
    #[must_use]
    pub fn to_diagnostic(&self) -> FyreDiagnostic {
        FyreDiagnostic::new(
            self.level.to_diagnostic_severity(),
            diag_codes::CONSOLE_MESSAGE,
            self.message.clone(),
        )
    }
}

/// Font slant (`0=normal`, `1=italic`, `2=oblique`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum FyreFontStyle {
    #[default]
    Normal = 0,
    Italic = 1,
    Oblique = 2,
}

impl FyreFontStyle {
    #[must_use]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Normal),
            1 => Some(Self::Italic),
            2 => Some(Self::Oblique),
            _ => None,
        }
    }

    #[must_use]
    pub fn from_str_token(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "italic" => Self::Italic,
            "oblique" => Self::Oblique,
            _ => Self::Normal,
        }
    }
}

/// CSS `font-display` policy (`0=auto..4=optional`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum FyreFontDisplay {
    #[default]
    Auto = 0,
    Block = 1,
    Swap = 2,
    Fallback = 3,
    Optional = 4,
}

impl FyreFontDisplay {
    #[must_use]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Auto),
            1 => Some(Self::Block),
            2 => Some(Self::Swap),
            3 => Some(Self::Fallback),
            4 => Some(Self::Optional),
            _ => None,
        }
    }

    #[must_use]
    pub fn from_str_token(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "block" => Self::Block,
            "swap" => Self::Swap,
            "fallback" => Self::Fallback,
            "optional" => Self::Optional,
            _ => Self::Auto,
        }
    }
}

/// Remote or embedded `@font-face` / `<FontFace>` payload (`CRANE_EVENT_FONT_FACE = 7`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FyreFontFacePayload {
    pub family: String,
    pub source_url: Option<String>,
    pub weight: u16,
    pub style: FyreFontStyle,
    pub display: FyreFontDisplay,
    pub data: Option<String>,
    pub file_extension: Option<String>,
}

/// CSS environment variables pushed to `crane_mock_host_set_css_env`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FyreCssEnv {
    pub safe_area_top: f64,
    pub safe_area_bottom: f64,
    pub safe_area_leading: f64,
    pub safe_area_trailing: f64,
    pub keyboard_inset_bottom: f64,
    pub preferred_text_scale: f64,
}

impl Default for FyreCssEnv {
    fn default() -> Self {
        Self {
            safe_area_top: 0.0,
            safe_area_bottom: 0.0,
            safe_area_leading: 0.0,
            safe_area_trailing: 0.0,
            keyboard_inset_bottom: 0.0,
            preferred_text_scale: 1.0,
        }
    }
}

/// Presentation hint carried on navigation commits (`0..=5`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum FyrePresentationHint {
    #[default]
    None = 0,
    Push = 1,
    Replace = 2,
    Sheet = 3,
    FullScreenCover = 4,
    PopToRoot = 5,
}

impl FyrePresentationHint {
    #[must_use]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Push,
            2 => Self::Replace,
            3 => Self::Sheet,
            4 => Self::FullScreenCover,
            5 => Self::PopToRoot,
            _ => Self::None,
        }
    }
}

/// Kind of navigation transition (`0..=3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum FyreNavigationKind {
    #[default]
    Committed = 0,
    SameDocumentPush = 1,
    SameDocumentReplace = 2,
    SameDocumentTraverse = 3,
}

impl FyreNavigationKind {
    #[must_use]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::SameDocumentPush,
            2 => Self::SameDocumentReplace,
            3 => Self::SameDocumentTraverse,
            _ => Self::Committed,
        }
    }
}

/// Navigation lifecycle event emitted by a Fyre host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FyreNavigationEvent {
    Started {
        tab_id: FyreTabId,
        url: String,
    },
    Committed {
        tab_id: FyreTabId,
        url: String,
        title: Option<String>,
        entry_index: i32,
        entry_key: String,
        can_go_back: bool,
        can_go_forward: bool,
        presentation_hint: FyrePresentationHint,
        navigation_kind: FyreNavigationKind,
    },
    Failed {
        tab_id: FyreTabId,
        url: String,
        status_code: Option<u16>,
        message: String,
        is_offline: bool,
    },
}

/// Connection state for a tab (`0..=4`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FyreConnectionState {
    Launch,
    Connecting,
    Connected,
    Disconnected { reason: Option<String> },
    Error { status_code: Option<u16>, message: String, failed_url: Option<String> },
}

/// User appearance and accessibility preferences pushed to `crane_mock_host_set_preferences`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FyreUserPreferences {
    pub color_scheme: FyreColorScheme,
    pub reduced_motion: bool,
    pub high_contrast: bool,
}

/// Network reachability snapshot pushed to `crane_mock_host_set_network_reachability`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FyreReachabilityState {
    pub is_connected: bool,
    pub is_expensive: bool,
    pub is_constrained: bool,
    pub interface_kind: String,
}

impl Default for FyreReachabilityState {
    fn default() -> Self {
        Self {
            is_connected: true,
            is_expensive: false,
            is_constrained: false,
            interface_kind: "wifi".to_owned(),
        }
    }
}

/// Memory pressure severity (`0 = warning`, `1 = critical` per `SPEC.md` §4.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FyreMemoryPressureLevel {
    Warning = 0,
    Critical = 1,
}

/// Control state schema identifier for [`FyreElementDefinitionSpec`] (wire `0..=7`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum FyreControlStateSchema {
    #[default]
    None = 0,
    Text = 1,
    Checked = 2,
    Selection = 3,
    Numeric = 4,
    Date = 5,
    MultiDate = 6,
    Color = 7,
}

impl FyreControlStateSchema {
    #[must_use]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::None),
            1 => Some(Self::Text),
            2 => Some(Self::Checked),
            3 => Some(Self::Selection),
            4 => Some(Self::Numeric),
            5 => Some(Self::Date),
            6 => Some(Self::MultiDate),
            7 => Some(Self::Color),
            _ => None,
        }
    }
}

/// Custom or built-in VML element metadata exported in [`FyreDialectManifest`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FyreElementDefinitionSpec {
    pub tag_name: String,
    pub observed_attributes: Vec<String>,
    pub form_associated: bool,
    pub control_state_schema: FyreControlStateSchema,
    pub default_aria_role: String,
    pub template_slots: Vec<String>,
    pub context_specific_modifiers: bool,
    pub js_properties: Vec<String>,
    pub js_methods: Vec<String>,
    pub dispatched_events: Vec<String>,
}

/// Complete dialect capability & custom-element manifest (`FYRE_WIRE_V1` magic `0x46595201`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FyreDialectManifest {
    pub dialect: String,
    pub content_type: String,
    pub vss_media_type: String,
    pub elements: Vec<FyreElementDefinitionSpec>,
    pub modifiers: Vec<String>,
    pub native_functions: Vec<String>,
    pub capability_ids: Vec<String>,
}

impl Default for FyreDialectManifest {
    fn default() -> Self {
        Self {
            dialect: FYRE_DIALECT.to_owned(),
            content_type: VML_MEDIA_TYPE.to_owned(),
            vss_media_type: VSS_MEDIA_TYPE.to_owned(),
            elements: Vec::new(),
            modifiers: Vec::new(),
            native_functions: Vec::new(),
            capability_ids: Vec::new(),
        }
    }
}

/// DevTools & MCP startup options (`crane_mock_host_start_devtools`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FyreDevToolsOptions {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub enable_mcp: bool,
    pub mcp_port: u16,
}

impl Default for FyreDevToolsOptions {
    fn default() -> Self {
        Self {
            enabled: true,
            host: "127.0.0.1".to_owned(),
            port: 9222,
            enable_mcp: true,
            mcp_port: 0,
        }
    }
}

/// Active DevTools & MCP endpoint info (`CRANE_QUERY_DEVTOOLS_INFO = 15`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FyreDevToolsInfo {
    pub active: bool,
    pub inspector_url: String,
    pub frontend_url: String,
    pub mcp_url: String,
    pub port: u16,
}

/// Layer-1 capability provider trait implemented by Layer-2 built-in capabilities
/// (`fyre.clipboard`, `fyre.filePicker`, `fyre.share`) AND Layer-3 privacy-isolated opt-in
/// crates (`fyre-location`, `fyre-motion`, `fyre-notifications`).
pub trait FyreCapabilityProvider: Send + Sync {
    /// Canonical capability identifier (e.g., `"fyre.clipboard"`, `"fyre.geolocation"`).
    fn capability_id(&self) -> &'static str;

    /// Handles a JS/RPC capability invocation, returning a JSON string or an error string.
    fn invoke(&self, method: &str, payload_json: &str) -> Result<String, String>;
}

// ============================================================================
// 4-Tier `<head>` Lifecycle Templates & Per-Origin SHA-256 Disk Cache (§9.3)
// ============================================================================

/// VML 2.0 §5 lifecycle template kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FyreLifecycleTemplateKind {
    Launch,
    Connecting,
    Disconnected,
    Error,
    NotFound,
}

impl FyreLifecycleTemplateKind {
    #[must_use]
    pub fn from_name(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "launch" | "splash" => Some(Self::Launch),
            "connecting" => Some(Self::Connecting),
            "disconnected" | "offline" => Some(Self::Disconnected),
            "error" => Some(Self::Error),
            "not-found" | "not_found" | "notfound" | "404" => Some(Self::NotFound),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Launch => "launch",
            Self::Connecting => "connecting",
            Self::Disconnected => "disconnected",
            Self::Error => "error",
            Self::NotFound => "not-found",
        }
    }
}

/// Presentation strategy for rendering a lifecycle template (`SPEC.md` §9.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FyreLifecyclePresentation {
    #[default]
    Automatic,
    Overlay,
    Replace,
}

impl FyreLifecyclePresentation {
    #[must_use]
    pub fn from_name(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "automatic" | "auto" => Some(Self::Automatic),
            "overlay" => Some(Self::Overlay),
            "replace" => Some(Self::Replace),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Overlay => "overlay",
            Self::Replace => "replace",
        }
    }
}

/// Parsed lifecycle template definition (VML 2.0 §5).
#[derive(Debug, Clone, PartialEq)]
pub struct FyreLifecycleTemplate {
    pub kind: FyreLifecycleTemplateKind,
    pub presentation: FyreLifecyclePresentation,
    pub root: FyreSubtreeNode,
}

impl FyreLifecycleTemplate {
    fn to_json_value(&self) -> JsonValue {
        let mut map = BTreeMap::new();
        map.insert("kind".to_owned(), JsonValue::String(self.kind.as_str().to_owned()));
        map.insert(
            "presentation".to_owned(),
            JsonValue::String(self.presentation.as_str().to_owned()),
        );
        map.insert("root".to_owned(), self.root.to_json_value());
        JsonValue::Object(map)
    }

    fn from_json_value(val: &JsonValue) -> Option<Self> {
        let obj = val.as_object()?;
        let kind = FyreLifecycleTemplateKind::from_name(obj.get("kind")?.as_str()?)?;
        let presentation = obj
            .get("presentation")
            .and_then(JsonValue::as_str)
            .and_then(FyreLifecyclePresentation::from_name)
            .unwrap_or(FyreLifecyclePresentation::Automatic);
        let root = FyreSubtreeNode::from_json_value(obj.get("root")?)?;
        Some(Self { kind, presentation, root })
    }
}

/// Resolution tier in the 4-tier lifecycle template cascade (`SPEC.md` §9.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FyreLifecycleTemplateTier {
    LiveHead,
    PersistedHead,
    AppBundled,
    BuiltIn,
}

/// 4-tier `<head>` lifecycle template store with SHA-256 per-origin on-disk JSON persistence
/// (`schemaVersion = 1`, `<= 128 KiB` per origin, `<= 32` origins LRU, non-destructive merge).
#[derive(Debug, Clone)]
pub struct FyreLifecycleTemplateStore {
    active_origin: String,
    live_head: BTreeMap<FyreLifecycleTemplateKind, FyreLifecycleTemplate>,
    persisted_by_origin: BTreeMap<String, BTreeMap<FyreLifecycleTemplateKind, FyreLifecycleTemplate>>,
    origin_lru: VecDeque<String>,
    app_bundled: BTreeMap<FyreLifecycleTemplateKind, FyreLifecycleTemplate>,
    built_in: BTreeMap<FyreLifecycleTemplateKind, FyreLifecycleTemplate>,
    cache_dir: Option<PathBuf>,
    last_diagnostics: Vec<FyreDiagnostic>,
}

impl Default for FyreLifecycleTemplateStore {
    fn default() -> Self {
        Self::new()
    }
}

impl FyreLifecycleTemplateStore {
    #[must_use]
    pub fn default_cache_dir() -> PathBuf {
        if let Ok(explicit) = env::var("FYRE_LIFECYCLE_CACHE_DIR")
            && !explicit.trim().is_empty()
        {
            return PathBuf::from(explicit);
        }
        if let Ok(xdg) = env::var("XDG_CACHE_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("fyre-iced").join("lifecycle");
        }
        if let Ok(home) = env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home).join(".cache").join("fyre-iced").join("lifecycle");
        }
        env::temp_dir().join("fyre-iced-lifecycle-cache")
    }

    #[must_use]
    pub fn new() -> Self {
        let mut built_in = BTreeMap::new();
        built_in.insert(
            FyreLifecycleTemplateKind::Launch,
            build_builtin_template(
                FyreLifecycleTemplateKind::Launch,
                FyreLifecyclePresentation::Replace,
                "Launching Fyre...",
                "Initializing Iced text/iced+vml desktop runtime.",
            ),
        );
        built_in.insert(
            FyreLifecycleTemplateKind::Connecting,
            build_builtin_template(
                FyreLifecycleTemplateKind::Connecting,
                FyreLifecyclePresentation::Overlay,
                "Connecting...",
                "Loading VML document over text/iced+vml.",
            ),
        );
        built_in.insert(
            FyreLifecycleTemplateKind::Disconnected,
            build_builtin_template(
                FyreLifecycleTemplateKind::Disconnected,
                FyreLifecyclePresentation::Automatic,
                "Offline",
                "The connection is offline. Retry or return to a cached screen.",
            ),
        );
        built_in.insert(
            FyreLifecycleTemplateKind::Error,
            build_builtin_template(
                FyreLifecycleTemplateKind::Error,
                FyreLifecyclePresentation::Overlay,
                "Unable to Load Route",
                "A navigation error occurred. Click Retry to try again.",
            ),
        );
        built_in.insert(
            FyreLifecycleTemplateKind::NotFound,
            build_builtin_template(
                FyreLifecycleTemplateKind::NotFound,
                FyreLifecyclePresentation::Replace,
                "404 Not Found",
                "The requested VML route could not be found.",
            ),
        );

        Self {
            active_origin: "local".to_owned(),
            live_head: BTreeMap::new(),
            persisted_by_origin: BTreeMap::new(),
            origin_lru: VecDeque::new(),
            app_bundled: BTreeMap::new(),
            built_in,
            cache_dir: None,
            last_diagnostics: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_default_disk_cache() -> Self {
        Self::with_cache_dir(Self::default_cache_dir())
    }

    #[must_use]
    pub fn with_cache_dir(dir: impl Into<PathBuf>) -> Self {
        let mut store = Self::new();
        store.set_cache_dir(Some(dir.into()));
        store
    }

    pub fn set_cache_dir(&mut self, dir: Option<PathBuf>) {
        self.cache_dir = dir;
        if self.cache_dir.is_some() {
            let origin = self.active_origin.clone();
            self.load_origin_from_disk(&origin);
        }
    }

    #[must_use]
    pub fn cache_dir(&self) -> Option<&Path> {
        self.cache_dir.as_deref()
    }

    /// Computes the deterministic SHA-256 JSON file path for `origin` inside `dir`.
    #[must_use]
    pub fn cache_path_for_origin(dir: &Path, origin: &str) -> PathBuf {
        let hash = sha256_hex(origin.as_bytes());
        dir.join(format!("{hash}.json"))
    }

    /// Drains any `FYRE-LIFECYCLE-001` diagnostics produced by recent disk cache operations.
    pub fn take_diagnostics(&mut self) -> Vec<FyreDiagnostic> {
        std::mem::take(&mut self.last_diagnostics)
    }

    #[must_use]
    pub fn active_origin(&self) -> &str {
        &self.active_origin
    }

    #[must_use]
    pub fn origin_from_url(url: &str) -> String {
        let trimmed = url.trim();
        if let Some((scheme, rest)) = trimmed.split_once("://") {
            let authority = rest.split('/').next().unwrap_or("");
            if !scheme.is_empty() && !authority.is_empty() {
                return format!(
                    "{}://{}",
                    scheme.to_ascii_lowercase(),
                    authority.to_ascii_lowercase()
                );
            }
        }
        "local".to_owned()
    }

    pub fn set_active_origin(&mut self, origin: impl Into<String>) {
        let norm = origin.into();
        let key = if norm.trim().is_empty() { "local".to_owned() } else { norm };
        self.active_origin.clone_from(&key);
        if !self.persisted_by_origin.contains_key(&key) {
            self.load_origin_from_disk(&key);
        } else {
            self.touch_origin_lru(&key);
        }
    }

    pub fn set_origin_from_url(&mut self, url: &str) {
        self.set_active_origin(Self::origin_from_url(url));
    }

    #[must_use]
    pub fn cached_origin_count(&self) -> usize {
        self.persisted_by_origin.len()
    }

    /// Replaces Tier 1 live `<head>` templates for the active document.
    /// Per `SPEC.md` §9.3 Non-Destructive Merge Rule, an empty `templates` slice clears Tier 1
    /// WITHOUT wiping previously persisted Tier 2 templates for the origin!
    pub fn set_live_templates(&mut self, templates: Vec<FyreLifecycleTemplate>, persist: bool) {
        self.live_head.clear();
        if templates.is_empty() {
            return;
        }
        let origin = self.active_origin.clone();
        let mut persisted_any = false;
        for template in templates {
            if persist {
                self.persisted_by_origin
                    .entry(origin.clone())
                    .or_default()
                    .insert(template.kind, template.clone());
                persisted_any = true;
            }
            self.live_head.insert(template.kind, template);
        }
        if persisted_any {
            self.touch_origin_lru(&origin);
            self.evict_excess_origins();
            self.save_origin_to_disk(&origin);
        }
    }

    pub fn clear_live_templates(&mut self) {
        self.live_head.clear();
    }

    pub fn set_persisted_template(&mut self, template: FyreLifecycleTemplate) {
        let origin = self.active_origin.clone();
        self.set_persisted_template_for_origin(&origin, template);
    }

    pub fn set_persisted_template_for_origin(
        &mut self,
        origin: &str,
        template: FyreLifecycleTemplate,
    ) {
        let key = if origin.trim().is_empty() { "local" } else { origin };
        self.persisted_by_origin
            .entry(key.to_owned())
            .or_default()
            .insert(template.kind, template);
        self.touch_origin_lru(key);
        self.evict_excess_origins();
        self.save_origin_to_disk(key);
    }

    pub fn clear_persisted_templates(&mut self) {
        let origins: Vec<String> = self.persisted_by_origin.keys().cloned().collect();
        self.persisted_by_origin.clear();
        self.origin_lru.clear();
        if let Some(ref dir) = self.cache_dir {
            for origin in origins {
                let _ = fs::remove_file(Self::cache_path_for_origin(dir, &origin));
            }
        }
    }

    /// Registers a Tier-3 app-bundled lifecycle template.
    pub fn set_app_bundled_template(&mut self, template: FyreLifecycleTemplate) {
        self.app_bundled.insert(template.kind, template);
    }

    /// Registers Tier-3 app-bundled templates parsed from a bundled VML document via `crane_vml_parse_ex`.
    pub fn register_bundled_vml(&mut self, vml: &str) -> Result<usize, crate::vml_parser::VmlParseError> {
        let parsed = crate::vml_parser::LocalVmlParser::parse(vml)?;
        let count = parsed.head.lifecycle_templates.len();
        for tpl in parsed.head.lifecycle_templates {
            self.app_bundled.insert(tpl.kind, tpl);
        }
        Ok(count)
    }

    pub fn clear_app_bundled_templates(&mut self) {
        self.app_bundled.clear();
    }

    /// Flushes all in-memory Tier-2 persisted templates to disk.
    pub fn flush_to_disk(&mut self) {
        let origins: Vec<String> = self.persisted_by_origin.keys().cloned().collect();
        for origin in origins {
            self.save_origin_to_disk(&origin);
        }
    }

    /// Resolves `kind` in strict priority: Tier 1 (`LiveHead`) -> Tier 2 (`PersistedHead`)
    /// -> Tier 3 (`AppBundled`) -> Tier 4 (`BuiltIn`).
    #[must_use]
    pub fn resolve(
        &self,
        kind: FyreLifecycleTemplateKind,
    ) -> Option<(&FyreLifecycleTemplate, FyreLifecycleTemplateTier)> {
        if let Some(tpl) = self.live_head.get(&kind) {
            return Some((tpl, FyreLifecycleTemplateTier::LiveHead));
        }
        if let Some(tpl) =
            self.persisted_by_origin.get(&self.active_origin).and_then(|m| m.get(&kind))
        {
            return Some((tpl, FyreLifecycleTemplateTier::PersistedHead));
        }
        if let Some(tpl) = self.app_bundled.get(&kind) {
            return Some((tpl, FyreLifecycleTemplateTier::AppBundled));
        }
        self.built_in.get(&kind).map(|tpl| (tpl, FyreLifecycleTemplateTier::BuiltIn))
    }

    fn touch_origin_lru(&mut self, origin: &str) {
        if let Some(pos) = self.origin_lru.iter().position(|o| o == origin) {
            self.origin_lru.remove(pos);
        }
        self.origin_lru.push_back(origin.to_owned());
    }

    fn evict_excess_origins(&mut self) {
        while self.origin_lru.len() > MAX_LIFECYCLE_CACHED_ORIGINS {
            if let Some(oldest) = self.origin_lru.pop_front() {
                self.persisted_by_origin.remove(&oldest);
                if let Some(ref dir) = self.cache_dir {
                    let _ = fs::remove_file(Self::cache_path_for_origin(dir, &oldest));
                }
            }
        }
    }

    fn save_origin_to_disk(&mut self, origin: &str) {
        let Some(ref dir) = self.cache_dir else {
            return;
        };
        let Some(templates) = self.persisted_by_origin.get(origin) else {
            return;
        };
        if let Err(err) = fs::create_dir_all(dir) {
            self.last_diagnostics.push(FyreDiagnostic::warning(
                diag_codes::LIFECYCLE_CACHE,
                format!("Failed to create lifecycle cache dir '{}': {err}", dir.display()),
            ));
            return;
        }
        let mut root_map = BTreeMap::new();
        root_map.insert(
            "schemaVersion".to_owned(),
            JsonValue::Number(f64::from(LIFECYCLE_CACHE_SCHEMA_VERSION)),
        );
        root_map.insert("origin".to_owned(), JsonValue::String(origin.to_owned()));
        #[allow(clippy::cast_precision_loss)]
        root_map.insert("updatedAt".to_owned(), JsonValue::Number(now_unix_ms() as f64));
        let arr: Vec<JsonValue> = templates.values().map(FyreLifecycleTemplate::to_json_value).collect();
        root_map.insert("templates".to_owned(), JsonValue::Array(arr));
        let json = JsonValue::Object(root_map).to_json_string();
        if json.len() > MAX_LIFECYCLE_CACHE_BYTES_PER_ORIGIN {
            self.last_diagnostics.push(FyreDiagnostic::warning(
                diag_codes::LIFECYCLE_CACHE,
                format!(
                    "Tier-2 lifecycle cache for '{origin}' exceeded 128 KiB budget ({} bytes); skipping write",
                    json.len()
                ),
            ));
            return;
        }
        let path = Self::cache_path_for_origin(dir, origin);
        if let Err(err) = fs::write(&path, json.as_bytes()) {
            self.last_diagnostics.push(FyreDiagnostic::warning(
                diag_codes::LIFECYCLE_CACHE,
                format!("Failed writing Tier-2 lifecycle cache '{}': {err}", path.display()),
            ));
        }
    }

    fn load_origin_from_disk(&mut self, origin: &str) {
        let Some(ref dir) = self.cache_dir else {
            return;
        };
        let path = Self::cache_path_for_origin(dir, origin);
        if !path.exists() {
            return;
        }
        let Ok(bytes) = fs::read(&path) else {
            self.last_diagnostics.push(FyreDiagnostic::warning(
                diag_codes::LIFECYCLE_CACHE,
                format!("Failed reading Tier-2 lifecycle cache for '{origin}'"),
            ));
            return;
        };
        if bytes.len() > MAX_LIFECYCLE_CACHE_BYTES_PER_ORIGIN {
            let _ = fs::remove_file(&path);
            self.last_diagnostics.push(FyreDiagnostic::warning(
                diag_codes::LIFECYCLE_CACHE,
                format!(
                    "Discarding oversized Tier-2 lifecycle cache for '{origin}' ({} bytes > 128 KiB)",
                    bytes.len()
                ),
            ));
            return;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            let _ = fs::remove_file(&path);
            self.last_diagnostics.push(FyreDiagnostic::warning(
                diag_codes::LIFECYCLE_CACHE,
                format!("Discarding non-UTF-8 Tier-2 lifecycle cache for '{origin}'"),
            ));
            return;
        };
        let Ok(parsed) = JsonValue::parse(text) else {
            let _ = fs::remove_file(&path);
            self.last_diagnostics.push(FyreDiagnostic::warning(
                diag_codes::LIFECYCLE_CACHE,
                format!("Discarding corrupt JSON Tier-2 lifecycle cache for '{origin}'"),
            ));
            return;
        };
        let version = parsed.get("schemaVersion").and_then(JsonValue::as_u64);
        if version != Some(u64::from(LIFECYCLE_CACHE_SCHEMA_VERSION)) {
            let _ = fs::remove_file(&path);
            self.last_diagnostics.push(FyreDiagnostic::warning(
                diag_codes::LIFECYCLE_CACHE,
                format!(
                    "Discarding Tier-2 lifecycle cache for '{origin}' with unsupported schemaVersion {version:?}"
                ),
            ));
            return;
        }
        let Some(arr) = parsed.get("templates").and_then(JsonValue::as_array) else {
            let _ = fs::remove_file(&path);
            self.last_diagnostics.push(FyreDiagnostic::warning(
                diag_codes::LIFECYCLE_CACHE,
                format!("Discarding Tier-2 lifecycle cache for '{origin}': missing templates array"),
            ));
            return;
        };
        let mut map = BTreeMap::new();
        for item in arr {
            if let Some(tpl) = FyreLifecycleTemplate::from_json_value(item) {
                map.insert(tpl.kind, tpl);
            }
        }
        if !map.is_empty() {
            self.persisted_by_origin.insert(origin.to_owned(), map);
            self.touch_origin_lru(origin);
            self.evict_excess_origins();
        }
    }
}

fn build_builtin_template(
    kind: FyreLifecycleTemplateKind,
    presentation: FyreLifecyclePresentation,
    heading: &str,
    body: &str,
) -> FyreLifecycleTemplate {
    let root = FyreSubtreeNode::element(FyreNodeId(1), "Column")
        .with_attr("class", "lifecycle-card")
        .with_attr("style", ".padding(24).spacing(12)")
        .with_children(vec![
            FyreSubtreeNode::element(FyreNodeId(2), "Heading")
                .with_children(vec![FyreSubtreeNode::text(FyreNodeId(3), heading)]),
            FyreSubtreeNode::element(FyreNodeId(4), "Text")
                .with_attr("context", "errorMessage")
                .with_children(vec![FyreSubtreeNode::text(FyreNodeId(5), body)]),
            FyreSubtreeNode::element(FyreNodeId(6), "Row")
                .with_attr("style", ".spacing(10)")
                .with_children(vec![
                    FyreSubtreeNode::element(FyreNodeId(7), "Button")
                        .with_attr("action", "retry")
                        .with_children(vec![FyreSubtreeNode::text(FyreNodeId(8), "Retry")]),
                    FyreSubtreeNode::element(FyreNodeId(9), "Button")
                        .with_attr("action", "back")
                        .with_children(vec![FyreSubtreeNode::text(FyreNodeId(10), "Back")]),
                ]),
        ]);
    FyreLifecycleTemplate { kind, presentation, root }
}

// ============================================================================
// Deep-Link Sanitization & Bounded Restorable Session State (§4.4)
// ============================================================================

/// Security policy for validating incoming Universal Links, App Links, and custom URL schemes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FyreDeepLinkConfiguration {
    pub allowed_schemes: Vec<String>,
    pub allowed_hosts: Vec<String>,
    pub custom_scheme_to_origin: BTreeMap<String, String>,
}

impl Default for FyreDeepLinkConfiguration {
    fn default() -> Self {
        Self {
            allowed_schemes: vec!["https".to_owned(), "http".to_owned()],
            allowed_hosts: Vec::new(),
            custom_scheme_to_origin: BTreeMap::new(),
        }
    }
}

impl FyreDeepLinkConfiguration {
    /// Resolves and sanitizes an incoming deep-link URL, rejecting unsafe schemes,
    /// control/null bytes, backslashes, dot-segments, userinfo, and port overrides (`FYRE-NAV-003`).
    pub fn resolve(&self, raw_url: &str) -> Result<String, Box<FyreDiagnostic>> {
        let trimmed = raw_url.trim();
        if trimmed.is_empty() {
            return Err(Box::new(FyreDiagnostic::warning(
                diag_codes::NAV_ERROR,
                "Deep link URL is empty",
            )));
        }
        let lower = trimmed.to_ascii_lowercase();
        if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f || b == b'\\')
            || lower.contains("%00")
            || lower.contains("%5c")
        {
            return Err(Box::new(FyreDiagnostic::warning(
                diag_codes::NAV_ERROR,
                format!("Rejected deep link with control byte, NUL, or backslash: '{trimmed}'"),
            )));
        }

        let Some((raw_scheme, rest)) = trimmed.split_once(':') else {
            return Err(Box::new(FyreDiagnostic::warning(
                diag_codes::NAV_ERROR,
                format!("Rejected deep link missing scheme: '{trimmed}'"),
            )));
        };
        let scheme = raw_scheme.to_ascii_lowercase();
        if matches!(scheme.as_str(), "javascript" | "vbscript" | "data" | "file") {
            return Err(Box::new(FyreDiagnostic::warning(
                diag_codes::NAV_ERROR,
                format!("Rejected forbidden deep-link scheme '{scheme}:'"),
            )));
        }

        // Custom-scheme rewrite (`myapp://path` -> `https://origin/path`)
        let candidate = if let Some(origin) = self.custom_scheme_to_origin.get(&scheme) {
            let after_slashes = rest.strip_prefix("//").unwrap_or(rest);
            let authority_part = after_slashes.split('/').next().unwrap_or("");
            if authority_part.contains('@') || authority_part.contains(':') {
                return Err(Box::new(FyreDiagnostic::warning(
                    diag_codes::NAV_ERROR,
                    format!(
                        "Rejected custom-scheme deep link with userinfo or port override: '{trimmed}'"
                    ),
                )));
            }
            let normalized_path = after_slashes.trim_start_matches('/');
            format!("{}/{}", origin.trim_end_matches('/'), normalized_path)
        } else {
            if !self.allowed_schemes.iter().any(|s| s.eq_ignore_ascii_case(&scheme)) {
                return Err(Box::new(FyreDiagnostic::warning(
                    diag_codes::NAV_ERROR,
                    format!("Rejected disallowed deep-link scheme '{scheme}'"),
                )));
            }
            trimmed.to_owned()
        };

        // Parse scheme://authority/path
        let Some((_, after_scheme)) = candidate.split_once("://") else {
            return Err(Box::new(FyreDiagnostic::warning(
                diag_codes::NAV_ERROR,
                format!("Rejected malformed deep link '{candidate}'"),
            )));
        };
        let (authority, path_and_more) = match after_scheme.find(['/', '?', '#']) {
            Some(idx) => (&after_scheme[..idx], &after_scheme[idx..]),
            None => (after_scheme, ""),
        };
        if authority.is_empty() || authority.contains('@') {
            return Err(Box::new(FyreDiagnostic::warning(
                diag_codes::NAV_ERROR,
                format!("Rejected deep link with empty authority or userinfo: '{candidate}'"),
            )));
        }
        let host = authority.split(':').next().unwrap_or("").to_ascii_lowercase();
        if !self.allowed_hosts.is_empty()
            && !self.allowed_hosts.iter().any(|h| h.eq_ignore_ascii_case(&host))
        {
            return Err(Box::new(FyreDiagnostic::warning(
                diag_codes::NAV_ERROR,
                format!("Rejected deep link host '{host}' outside allowedHosts"),
            )));
        }
        let path_only = path_and_more.split(['?', '#']).next().unwrap_or("");
        for seg in path_only.split('/') {
            let seg_lower = seg.to_ascii_lowercase();
            if seg == "." || seg == ".." || seg_lower == "%2e" || seg_lower == "%2e%2e" {
                return Err(Box::new(FyreDiagnostic::warning(
                    diag_codes::NAV_ERROR,
                    format!("Rejected deep link containing dot-segment traversal: '{candidate}'"),
                )));
            }
        }
        Ok(candidate)
    }
}

/// Deep-link router validating incoming URLs before navigation.
#[derive(Debug, Clone, Default)]
pub struct FyreDeepLinkRouter {
    pub config: FyreDeepLinkConfiguration,
}

impl FyreDeepLinkRouter {
    #[must_use]
    pub const fn new(config: FyreDeepLinkConfiguration) -> Self {
        Self { config }
    }

    pub fn resolve(&self, raw_url: &str) -> Result<String, Box<FyreDiagnostic>> {
        self.config.resolve(raw_url)
    }
}

/// Bounded restorable session state (`<= 64 KiB`, `schemaVersion = 1`, `http`/`https` allowlist).
#[derive(Debug, Clone, PartialEq)]
pub struct FyreRestorableSessionState {
    pub schema_version: u32,
    pub url: String,
    pub title: Option<String>,
    pub scroll_offsets: BTreeMap<String, (f64, f64)>,
}

impl FyreRestorableSessionState {
    #[must_use]
    pub fn new(url: impl Into<String>, title: Option<String>) -> Self {
        Self {
            schema_version: RESTORABLE_SESSION_SCHEMA_VERSION,
            url: url.into(),
            title,
            scroll_offsets: BTreeMap::new(),
        }
    }

    /// Serializes session state to JSON, enforcing the hard 64 KiB cap (`FYRE-NAV-003`).
    pub fn to_json(&self) -> Result<String, Box<FyreDiagnostic>> {
        let mut root = BTreeMap::new();
        root.insert("schemaVersion".to_owned(), JsonValue::Number(f64::from(self.schema_version)));
        root.insert("url".to_owned(), JsonValue::String(self.url.clone()));
        if let Some(ref title) = self.title {
            root.insert("title".to_owned(), JsonValue::String(title.clone()));
        }
        let mut offsets = BTreeMap::new();
        for (k, (x, y)) in &self.scroll_offsets {
            if x.is_finite() && y.is_finite() {
                offsets.insert(
                    k.clone(),
                    JsonValue::Array(vec![JsonValue::Number(*x), JsonValue::Number(*y)]),
                );
            }
        }
        root.insert("scrollOffsets".to_owned(), JsonValue::Object(offsets));
        let encoded = JsonValue::Object(root).to_json_string();
        if encoded.len() > MAX_RESTORABLE_SESSION_BYTES {
            return Err(Box::new(FyreDiagnostic::warning(
                diag_codes::NAV_ERROR,
                format!(
                    "FyreRestorableSessionState exceeded 64 KiB limit ({} bytes)",
                    encoded.len()
                ),
            )));
        }
        Ok(encoded)
    }

    /// Restores and validates session state from JSON (`<= 64 KiB`, schema check, `http`/`https` only).
    pub fn from_json(raw: &str) -> Result<Self, Box<FyreDiagnostic>> {
        if raw.len() > MAX_RESTORABLE_SESSION_BYTES {
            return Err(Box::new(FyreDiagnostic::warning(
                diag_codes::NAV_ERROR,
                format!(
                    "Rejected oversized FyreRestorableSessionState ({} bytes > 64 KiB)",
                    raw.len()
                ),
            )));
        }
        let parsed = JsonValue::parse(raw).map_err(|err| {
            Box::new(FyreDiagnostic::warning(
                diag_codes::NAV_ERROR,
                format!("Corrupt FyreRestorableSessionState JSON: {err}"),
            ))
        })?;
        let version = parsed.get("schemaVersion").and_then(JsonValue::as_u64);
        if version != Some(u64::from(RESTORABLE_SESSION_SCHEMA_VERSION)) {
            return Err(Box::new(FyreDiagnostic::warning(
                diag_codes::NAV_ERROR,
                format!("Unsupported FyreRestorableSessionState schemaVersion: {version:?}"),
            )));
        }
        let url = parsed.get("url").and_then(JsonValue::as_str).unwrap_or("").to_owned();
        let validated_url = FyreDeepLinkConfiguration::default().resolve(&url)?;
        let title = parsed.get("title").and_then(JsonValue::as_str).map(str::to_owned);
        let mut scroll_offsets = BTreeMap::new();
        if let Some(obj) = parsed.get("scrollOffsets").and_then(JsonValue::as_object) {
            for (k, v) in obj {
                if let Some(arr) = v.as_array()
                    && arr.len() == 2
                    && let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64())
                    && x.is_finite()
                    && y.is_finite()
                {
                    scroll_offsets.insert(k.clone(), (x, y));
                }
            }
        }
        Ok(Self {
            schema_version: RESTORABLE_SESSION_SCHEMA_VERSION,
            url: validated_url,
            title,
            scroll_offsets,
        })
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}
