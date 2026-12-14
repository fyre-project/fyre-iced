//! Zero-dependency native Iced `ModifierParser`, 512-entry generation-invalidated LRU cache,
//! DoS security caps (`FYRE-MOD-004`), VSS §11 context-specific partitioning (`FYRE-MOD-003`),
//! LIFO custom modifier registry, one-way `attr(name [type(<type>)][, fallback])` resolution,
//! and lock-free `@supports` signature probe (`SPEC.md` §6 & §7.4).
//!
//! Strictly unidirectional: two-way `$binding` syntax is rejected with `FYRE-MOD-004`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use fyre_bridge::{FyreDiagnostic, FyreNodeId, diag_codes};
use iced::{Color, Length, Padding, Shadow, Vector, alignment, font};

/// Hard security & DoS caps (`SPEC.md` §6.2).
pub const MAX_STYLE_BYTES: usize = 32_768;
pub const MAX_MODIFIERS_PER_STYLE: usize = 128;
pub const MAX_EXPR_DEPTH: usize = 64;
pub const MAX_AST_NODES: usize = 1_024;
pub const MAX_PARSE_ISSUES: usize = 32;
pub const LRU_CACHE_CAPACITY: usize = 512;

/// VSS §11 modifier context category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModifierContext {
    /// Generic view modifier applicable to any element (`padding`, `background`, `width`, ...).
    View,
    /// Text-only modifier (`size`, `font`, `font_weight`, `bold`, `italic`, `line_height`, ...).
    Text,
    /// Image-only modifier (`content_fit`, `resizable`).
    Image,
    /// Shape-only modifier (`fill`, `stroke`, `stroke_width`).
    Shape,
}

impl ModifierContext {
    #[must_use]
    pub fn matches_tag(self, tag: &str) -> bool {
        match self {
            Self::View => true,
            Self::Text => matches!(
                tag,
                "Text" | "Heading" | "Label" | "Badge" | "Button" | "Link" | "Title" | "Markdown"
            ),
            Self::Image => matches!(tag, "Image" | "AsyncImage" | "Svg"),
            Self::Shape => {
                matches!(tag, "Rectangle" | "RoundedRectangle" | "Circle" | "Capsule" | "Canvas")
            }
        }
    }
}

/// Parsed modifier argument AST value (strictly unidirectional; zero two-way binding nodes).
#[derive(Debug, Clone, PartialEq)]
pub enum ModifierArg {
    Number(f64),
    String(String),
    Bool(bool),
    Color(Color),
    Ident(String),
    DotMember(String),
    Slot(String),
    Named {
        key: String,
        value: Box<Self>,
    },
    Call {
        name: String,
        args: Vec<Self>,
    },
    /// One-way dynamic attribute lookup (`attr(name [type(<type>)][, fallback])`, `SPEC.md` §7.4).
    AttrLookup {
        name: String,
        value_type: Option<String>,
        fallback: Option<String>,
    },
}

/// Single parsed native modifier invocation (e.g., `padding(16)` or `border_color(#38bdf8)`).
#[derive(Debug, Clone, PartialEq)]
pub struct ModifierCall {
    pub name: String,
    pub args: Vec<ModifierArg>,
    pub ast_nodes: usize,
}

/// Parsed modifier chain + issues (cached in the 512-entry LRU).
#[derive(Debug, Clone)]
pub struct ParsedModifierChain {
    pub calls: Vec<ModifierCall>,
    pub issues: Vec<(String, String)>,
}

/// Resolved Iced visual & layout style applied to a rendered [`iced::Element`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IcedComputedStyle {
    pub padding: Option<Padding>,
    pub spacing: Option<f32>,
    pub width: Option<Length>,
    pub height: Option<Length>,
    pub min_width: Option<f32>,
    pub max_width: Option<f32>,
    pub min_height: Option<f32>,
    pub max_height: Option<f32>,
    pub background: Option<Color>,
    pub color: Option<Color>,
    pub border_radius: Option<f32>,
    pub border_width: Option<f32>,
    pub border_color: Option<Color>,
    pub shadow: Option<Shadow>,
    pub font_size: Option<f32>,
    pub font_family: Option<String>,
    pub font_weight: Option<font::Weight>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub line_height: Option<f32>,
    pub align_x: Option<alignment::Horizontal>,
    pub align_y: Option<alignment::Vertical>,
    pub opacity: Option<f32>,
    pub clip: bool,
    pub hidden: bool,
    pub disabled: bool,
    pub shape_fill: Option<Color>,
    pub shape_stroke: Option<Color>,
    pub shape_stroke_width: Option<f32>,
    pub image_content_fit: Option<String>,
    pub image_resizable: bool,
    pub on_press_event: Option<String>,
    pub on_hover_event: Option<String>,
    pub overlay_slot: Option<String>,
    pub tooltip_text: Option<String>,
    /// One-way sheet presentation state `(is_presented, optional_slot_name)`.
    pub sheet_presentation: Option<(bool, Option<String>)>,
    /// One-way full-screen cover presentation state `(is_presented, optional_slot_name)`.
    pub full_screen_cover_presentation: Option<(bool, Option<String>)>,
    /// One-way searchable bar initial/authoritative text value.
    pub searchable_text: Option<String>,
    pub custom_flags: BTreeMap<String, String>,
}

/// Custom modifier handler signature. Returning `Err(reason)` triggers LIFO fallback to
/// earlier handlers before emitting `FYRE-MOD-002`.
pub type CustomModifierHandler =
    Arc<dyn Fn(&ModifierCall, &mut IcedComputedStyle) -> Result<(), String> + Send + Sync>;

#[derive(Clone)]
struct RegisteredCustomModifier {
    allowed_tags: Option<Vec<String>>,
    context: ModifierContext,
    handler: CustomModifierHandler,
}

struct LruCache {
    capacity: usize,
    entries: HashMap<(String, u64), Arc<ParsedModifierChain>>,
    order: VecDeque<(String, u64)>,
}

impl LruCache {
    fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: HashMap::with_capacity(capacity.min(1024)),
            order: VecDeque::with_capacity(capacity.min(1024)),
        }
    }

    fn get(&mut self, key: &(String, u64)) -> Option<Arc<ParsedModifierChain>> {
        let val = self.entries.get(key).cloned()?;
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
            self.order.push_back(key.clone());
        }
        Some(val)
    }

    fn insert(&mut self, key: (String, u64), val: Arc<ParsedModifierChain>) {
        if self.entries.contains_key(&key) {
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
        } else if self.entries.len() >= self.capacity
            && let Some(oldest) = self.order.pop_front()
        {
            self.entries.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, val);
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Native Iced modifier registry + 512-entry LRU parser cache + lock-free `@supports` probe.
#[derive(Clone)]
pub struct IcedStyleRegistry {
    generation: Arc<AtomicU64>,
    custom_modifiers: Arc<RwLock<HashMap<String, Vec<RegisteredCustomModifier>>>>,
    lru: Arc<Mutex<LruCache>>,
}

impl std::fmt::Debug for IcedStyleRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IcedStyleRegistry")
            .field("generation", &self.generation())
            .field("lru_len", &self.lru_len())
            .finish()
    }
}

impl Default for IcedStyleRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl IcedStyleRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self {
            generation: Arc::new(AtomicU64::new(1)),
            custom_modifiers: Arc::new(RwLock::new(HashMap::new())),
            lru: Arc::new(Mutex::new(LruCache::new(LRU_CACHE_CAPACITY))),
        }
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn lru_len(&self) -> usize {
        self.lru.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn clear_cache(&self) {
        if let Ok(mut guard) = self.lru.lock() {
            guard.clear();
        }
    }

    /// Registers a custom generic View modifier (LIFO order, increments `modifier_generation`).
    pub fn register_modifier(&self, name: impl Into<String>, handler: CustomModifierHandler) {
        self.register_context_modifier(name, ModifierContext::View, None, handler);
    }

    /// Registers a custom modifier with optional VSS §11 context or explicit `allowed_tags`.
    pub fn register_context_modifier(
        &self,
        name: impl Into<String>,
        context: ModifierContext,
        allowed_tags: Option<Vec<String>>,
        handler: CustomModifierHandler,
    ) {
        let key = name.into();
        if let Ok(mut map) = self.custom_modifiers.write() {
            map.entry(key).or_default().push(RegisteredCustomModifier {
                allowed_tags,
                context,
                handler,
            });
        }
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Returns all supported built-in and custom modifier names (for `DialectManifest`).
    #[must_use]
    pub fn supported_modifier_names(&self) -> Vec<String> {
        let mut names: Vec<String> =
            BUILTIN_MODIFIER_NAMES.iter().copied().map(str::to_owned).collect();
        if let Ok(map) = self.custom_modifiers.read() {
            for k in map.keys() {
                if !names.contains(k) {
                    names.push(k.clone());
                }
            }
        }
        names.sort();
        names.dedup();
        names
    }

    /// Parses a modifier chain with the 512-entry generation-invalidated LRU cache.
    /// Inputs > 32 KiB or containing `attr(` bypass the static LRU cache (`SPEC.md` §6.2).
    #[must_use]
    pub fn parse_cached(&self, input: &str) -> Arc<ParsedModifierChain> {
        if input.len() > MAX_STYLE_BYTES {
            return Arc::new(ParsedModifierChain {
                calls: Vec::new(),
                issues: vec![(
                    diag_codes::MOD_LIMIT_EXCEEDED.to_owned(),
                    format!("Style input exceeded 32 KiB DoS budget ({} bytes)", input.len()),
                )],
            });
        }
        let bypass_cache = input.contains("attr(");
        let generation = self.generation();
        let cache_key = (input.to_owned(), generation);
        if !bypass_cache
            && let Ok(mut guard) = self.lru.lock()
            && let Some(hit) = guard.get(&cache_key)
        {
            return hit;
        }
        let parsed = Arc::new(ModifierParser::parse(input));
        if !bypass_cache && let Ok(mut guard) = self.lru.lock() {
            guard.insert(cache_key, Arc::clone(&parsed));
        }
        parsed
    }

    /// Lock-free & pure `@supports (<modifier-call>)` signature probe (`SPEC.md` §6.4).
    /// Returns `true` iff the statement parses with zero issues AND every modifier call is
    /// recognized and validly decodable on this platform without emitting diagnostics.
    #[must_use]
    pub fn supports_probe(&self, statement: &str) -> bool {
        let trimmed = statement.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_STYLE_BYTES {
            return false;
        }
        let parsed = ModifierParser::parse(trimmed);
        if !parsed.issues.is_empty() || parsed.calls.is_empty() {
            return false;
        }
        let custom_snapshot = self.custom_modifiers.try_read().ok();
        let mut scratch = IcedComputedStyle::default();
        let empty_attrs = BTreeMap::new();
        for raw_call in &parsed.calls {
            let call = resolve_attr_args_for_probe(raw_call, &empty_attrs);
            let mut matched = false;
            if let Some(ref map) = custom_snapshot
                && let Some(stack) = map.get(&call.name)
            {
                for entry in stack.iter().rev() {
                    if (entry.handler)(&call, &mut scratch).is_ok() {
                        matched = true;
                        break;
                    }
                }
            }
            if !matched {
                if builtin_modifier_context(&call.name).is_none() {
                    return false;
                }
                if apply_builtin_modifier(&call, &mut scratch, None).is_err() {
                    return false;
                }
            }
        }
        true
    }

    /// Evaluates resolved VSS statements (and fallback inline `style="..."`) onto an
    /// [`IcedComputedStyle`], enforcing VSS §11 cross-statement partitioning and intra-statement
    /// context barriers (`FYRE-MOD-001`..`004`).
    pub fn resolve_node_style(
        &self,
        tag_name: &str,
        node_id: FyreNodeId,
        attrs: &BTreeMap<String, String>,
        resolved_statements: &[String],
        diags: &mut Vec<FyreDiagnostic>,
    ) -> IcedComputedStyle {
        let mut style = IcedComputedStyle::default();
        let raw_statements: Vec<&str> = if !resolved_statements.is_empty() {
            resolved_statements.iter().map(String::as_str).collect()
        } else if let Some(inline) = attrs.get("style") {
            vec![inline.as_str()]
        } else {
            return style;
        };

        // VSS §11 cross-statement partitioning: strictly context-specific statements run ahead
        // of generic View statements while preserving relative cascade order within each bucket.
        let mut context_bucket: Vec<(Arc<ParsedModifierChain>, bool)> = Vec::new();
        let mut view_bucket: Vec<(Arc<ParsedModifierChain>, bool)> = Vec::new();

        for stmt in raw_statements {
            let parsed = self.parse_cached(stmt);
            for (code, msg) in &parsed.issues {
                diags.push(FyreDiagnostic::warning(code.clone(), msg.clone()).with_node(node_id));
            }
            if parsed.calls.is_empty() {
                continue;
            }
            let all_context_specific = parsed
                .calls
                .iter()
                .all(|c| self.modifier_context(&c.name).is_some_and(|ctx| ctx != ModifierContext::View));
            if all_context_specific {
                context_bucket.push((parsed, true));
            } else {
                view_bucket.push((parsed, false));
            }
        }

        let mut total_applied = 0usize;
        for (chain, _) in context_bucket.into_iter().chain(view_bucket) {
            let mut saw_generic_view_in_stmt = false;
            for call in &chain.calls {
                if total_applied >= MAX_MODIFIERS_PER_STYLE {
                    diags.push(
                        FyreDiagnostic::warning(
                            diag_codes::MOD_LIMIT_EXCEEDED,
                            format!(
                                "Exceeded maximum of {MAX_MODIFIERS_PER_STYLE} modifiers on <{tag_name}>"
                            ),
                        )
                        .with_node(node_id),
                    );
                    return style;
                }
                total_applied += 1;

                // Evaluate one-way dynamic `attr(...)` references against the same node's attributes.
                let resolved_call = resolve_attr_args(call, attrs);

                // Check custom LIFO stack first.
                let mut handled_by_custom = false;
                let mut custom_err: Option<(String, String)> = None;
                if let Ok(map) = self.custom_modifiers.read()
                    && let Some(stack) = map.get(&resolved_call.name)
                {
                    for entry in stack.iter().rev() {
                        if let Some(ref allowed) = entry.allowed_tags
                            && !allowed.iter().any(|t| t == tag_name)
                        {
                            custom_err = Some((
                                diag_codes::MOD_CONTEXT_MISMATCH.to_owned(),
                                format!(
                                    "Modifier '{}()' is not allowed on <{tag_name}>",
                                    resolved_call.name
                                ),
                            ));
                            continue;
                        }
                        if entry.context != ModifierContext::View {
                            if !entry.context.matches_tag(tag_name) {
                                custom_err = Some((
                                    diag_codes::MOD_CONTEXT_MISMATCH.to_owned(),
                                    format!(
                                        "Context-specific modifier '{}()' cannot apply to <{tag_name}>",
                                        resolved_call.name
                                    ),
                                ));
                                continue;
                            }
                            if saw_generic_view_in_stmt {
                                custom_err = Some((
                                    diag_codes::MOD_CONTEXT_MISMATCH.to_owned(),
                                    format!(
                                        "VSS §11 barrier: context-specific modifier '{}()' appeared after generic view modifier in the same statement",
                                        resolved_call.name
                                    ),
                                ));
                                continue;
                            }
                        } else {
                            saw_generic_view_in_stmt = true;
                        }
                        match (entry.handler)(&resolved_call, &mut style) {
                            Ok(()) => {
                                handled_by_custom = true;
                                custom_err = None;
                                break;
                            }
                            Err(msg) => {
                                custom_err = Some((diag_codes::MOD_INVALID_ARG.to_owned(), msg));
                            }
                        }
                    }
                }
                if handled_by_custom {
                    continue;
                }

                // Built-in Iced modifier check & VSS §11 enforcement.
                if let Some(ctx) = builtin_modifier_context(&resolved_call.name) {
                    if ctx != ModifierContext::View {
                        if !ctx.matches_tag(tag_name) {
                            diags.push(
                                FyreDiagnostic::warning(
                                    diag_codes::MOD_CONTEXT_MISMATCH,
                                    format!(
                                        "Context-specific modifier '{}()' is incompatible with <{tag_name}>",
                                        resolved_call.name
                                    ),
                                )
                                .with_node(node_id),
                            );
                            continue;
                        }
                        if saw_generic_view_in_stmt {
                            diags.push(
                                FyreDiagnostic::warning(
                                    diag_codes::MOD_CONTEXT_MISMATCH,
                                    format!(
                                        "VSS §11 barrier: context-specific modifier '{}()' appeared after generic view modifier in single statement",
                                        resolved_call.name
                                    ),
                                )
                                .with_node(node_id),
                            );
                            continue;
                        }
                    } else {
                        saw_generic_view_in_stmt = true;
                    }
                    if let Err(err) =
                        apply_builtin_modifier(&resolved_call, &mut style, Some(attrs))
                    {
                        diags.push(
                            FyreDiagnostic::warning(diag_codes::MOD_INVALID_ARG, err)
                                .with_node(node_id),
                        );
                    }
                } else if let Some((code, msg)) = custom_err {
                    diags.push(FyreDiagnostic::warning(code, msg).with_node(node_id));
                } else {
                    diags.push(
                        FyreDiagnostic::warning(
                            diag_codes::MOD_UNKNOWN,
                            format!("Unknown Iced modifier '{}'", resolved_call.name),
                        )
                        .with_node(node_id),
                    );
                }
            }
        }

        style
    }

    fn modifier_context(&self, name: &str) -> Option<ModifierContext> {
        if let Ok(map) = self.custom_modifiers.read()
            && let Some(stack) = map.get(name)
            && let Some(last) = stack.last()
        {
            return Some(last.context);
        }
        builtin_modifier_context(name)
    }
}

fn resolve_attr_args(call: &ModifierCall, attrs: &BTreeMap<String, String>) -> ModifierCall {
    if !call.args.iter().any(arg_contains_attr) {
        return call.clone();
    }
    ModifierCall {
        name: call.name.clone(),
        args: call.args.iter().map(|a| expand_attr_arg(a, attrs, false)).collect(),
        ast_nodes: call.ast_nodes,
    }
}

fn resolve_attr_args_for_probe(
    call: &ModifierCall,
    attrs: &BTreeMap<String, String>,
) -> ModifierCall {
    if !call.args.iter().any(arg_contains_attr) {
        return call.clone();
    }
    ModifierCall {
        name: call.name.clone(),
        args: call.args.iter().map(|a| expand_attr_arg(a, attrs, true)).collect(),
        ast_nodes: call.ast_nodes,
    }
}

fn arg_contains_attr(arg: &ModifierArg) -> bool {
    match arg {
        ModifierArg::AttrLookup { .. } => true,
        ModifierArg::Named { value, .. } => arg_contains_attr(value),
        ModifierArg::Call { args, .. } => args.iter().any(arg_contains_attr),
        _ => false,
    }
}

fn expand_attr_arg(
    arg: &ModifierArg,
    attrs: &BTreeMap<String, String>,
    for_probe: bool,
) -> ModifierArg {
    match arg {
        ModifierArg::AttrLookup { name, value_type, fallback } => {
            if let Some(raw) = attrs.get(name).map(String::as_str)
                && let Some(typed) = parse_typed_scalar(raw, value_type.as_deref())
            {
                return typed;
            }
            if let Some(fb) = fallback.as_deref()
                && let Some(typed) = parse_typed_scalar(fb, value_type.as_deref())
            {
                return typed;
            }
            if for_probe {
                return probe_sentinel_for_type(value_type.as_deref());
            }
            parse_dynamic_scalar(fallback.as_deref().unwrap_or(""))
        }
        ModifierArg::Named { key, value } => ModifierArg::Named {
            key: key.clone(),
            value: Box::new(expand_attr_arg(value, attrs, for_probe)),
        },
        ModifierArg::Call { name, args } => ModifierArg::Call {
            name: name.clone(),
            args: args.iter().map(|a| expand_attr_arg(a, attrs, for_probe)).collect(),
        },
        other => other.clone(),
    }
}

fn probe_sentinel_for_type(value_type: Option<&str>) -> ModifierArg {
    match value_type.map(|t| t.trim().to_ascii_lowercase()).as_deref() {
        Some("number" | "<number>" | "length" | "<length>" | "integer" | "<integer>") => {
            ModifierArg::Number(1.0)
        }
        Some("color" | "<color>") => ModifierArg::Color(Color::WHITE),
        Some("bool" | "boolean" | "<bool>" | "<boolean>") => ModifierArg::Bool(false),
        _ => ModifierArg::String(String::new()),
    }
}

fn parse_typed_scalar(raw: &str, value_type: Option<&str>) -> Option<ModifierArg> {
    let t = raw.trim();
    match value_type.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None => Some(parse_dynamic_scalar(t)),
        Some("string" | "<string>") => Some(ModifierArg::String(t.to_owned())),
        Some("number" | "<number>" | "integer" | "<integer>") => {
            let n = t.parse::<f64>().ok()?;
            n.is_finite().then_some(ModifierArg::Number(n))
        }
        Some("length" | "<length>") => {
            let stripped = t.strip_suffix("px").unwrap_or(t);
            let n = stripped.parse::<f64>().ok()?;
            n.is_finite().then_some(ModifierArg::Number(n))
        }
        Some("color" | "<color>") => parse_color(t).map(ModifierArg::Color),
        Some("bool" | "boolean" | "<bool>" | "<boolean>") => {
            if t.eq_ignore_ascii_case("true") {
                Some(ModifierArg::Bool(true))
            } else if t.eq_ignore_ascii_case("false") {
                Some(ModifierArg::Bool(false))
            } else {
                None
            }
        }
        _ => Some(parse_dynamic_scalar(t)),
    }
}

fn parse_dynamic_scalar(raw: &str) -> ModifierArg {
    let t = raw.trim();
    if let Some(c) = parse_color(t) {
        return ModifierArg::Color(c);
    }
    if let Ok(n) = t.parse::<f64>()
        && n.is_finite()
    {
        return ModifierArg::Number(n);
    }
    if t.eq_ignore_ascii_case("true") {
        return ModifierArg::Bool(true);
    }
    if t.eq_ignore_ascii_case("false") {
        return ModifierArg::Bool(false);
    }
    ModifierArg::String(t.to_owned())
}

// ============================================================================
// Built-In Iced Modifier Vocabulary & VSS §11 Context Mapping
// ============================================================================

pub const BUILTIN_MODIFIER_NAMES: &[&str] = &[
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

#[must_use]
pub fn builtin_modifier_context(name: &str) -> Option<ModifierContext> {
    match name {
        // Generic View / Container / Layout modifiers
        "padding" | "spacing" | "gap" | "width" | "height" | "min_width" | "max_width"
        | "min_height" | "max_height" | "fill_width" | "fill_height" | "background" | "bg"
        | "color" | "fg" | "foreground" | "border_radius" | "corner_radius" | "border_width"
        | "border_color" | "border" | "shadow" | "align_x" | "align_y" | "align" | "center"
        | "opacity" | "clip" | "on_press" | "on_hover" | "sheet" | "full_screen_cover"
        | "overlay" | "tooltip" | "searchable" | "disabled" | "hidden" => {
            Some(ModifierContext::View)
        }
        // Text context-specific modifiers (VSS §11)
        "size" | "font_size" | "font" | "font_weight" | "bold" | "italic" | "underline"
        | "strikethrough" | "line_height" => Some(ModifierContext::Text),
        // Image context-specific modifiers (VSS §11)
        "content_fit" | "resizable" => Some(ModifierContext::Image),
        // Shape context-specific modifiers (VSS §11)
        "fill" | "stroke" | "stroke_width" => Some(ModifierContext::Shape),
        _ => None,
    }
}

fn apply_builtin_modifier(
    call: &ModifierCall,
    style: &mut IcedComputedStyle,
    _attrs: Option<&BTreeMap<String, String>>,
) -> Result<(), String> {
    match call.name.as_str() {
        "padding" => {
            style.padding = Some(parse_padding_args(&call.args)?);
        }
        "spacing" | "gap" => {
            let v = require_non_neg_f32(&call.args, 0, &call.name)?;
            style.spacing = Some(v);
        }
        "width" => {
            style.width = Some(parse_length_arg(call.args.first(), "width")?);
        }
        "height" => {
            style.height = Some(parse_length_arg(call.args.first(), "height")?);
        }
        "min_width" => {
            style.min_width = Some(require_non_neg_f32(&call.args, 0, "min_width")?);
        }
        "max_width" => {
            style.max_width = Some(require_non_neg_f32(&call.args, 0, "max_width")?);
        }
        "min_height" => {
            style.min_height = Some(require_non_neg_f32(&call.args, 0, "min_height")?);
        }
        "max_height" => {
            style.max_height = Some(require_non_neg_f32(&call.args, 0, "max_height")?);
        }
        "fill_width" => {
            style.width = Some(Length::Fill);
        }
        "fill_height" => {
            style.height = Some(Length::Fill);
        }
        "background" | "bg" => {
            style.background = Some(require_color_arg(call.args.first(), &call.name)?);
        }
        "color" | "fg" | "foreground" => {
            style.color = Some(require_color_arg(call.args.first(), &call.name)?);
        }
        "border_radius" | "corner_radius" => {
            style.border_radius = Some(require_non_neg_f32(&call.args, 0, &call.name)?);
        }
        "border_width" => {
            style.border_width = Some(require_non_neg_f32(&call.args, 0, "border_width")?);
        }
        "border_color" => {
            style.border_color = Some(require_color_arg(call.args.first(), "border_color")?);
        }
        "border" => {
            if call.args.is_empty() {
                return Err("border() requires width and/or color".to_owned());
            }
            for arg in &call.args {
                match arg {
                    ModifierArg::Named { key, value } => match key.as_str() {
                        "width" => style.border_width = Some(extract_non_neg_f32(value, "width")?),
                        "color" => style.border_color = Some(extract_color(value, "color")?),
                        "radius" => {
                            style.border_radius = Some(extract_non_neg_f32(value, "radius")?);
                        }
                        _ => {}
                    },
                    ModifierArg::Number(n) if n.is_finite() && *n >= 0.0 => {
                        #[allow(clippy::cast_possible_truncation)]
                        let w = *n as f32;
                        style.border_width = Some(w);
                    }
                    other => {
                        if let Ok(c) = extract_color(other, "border") {
                            style.border_color = Some(c);
                        } else {
                            return Err("Invalid argument in border()".to_owned());
                        }
                    }
                }
            }
        }
        "shadow" => {
            let mut color = Color::from_rgba(0.0, 0.0, 0.0, 0.32);
            let mut blur_radius = 12.0f32;
            let mut offset_x = 0.0f32;
            let mut offset_y = 4.0f32;
            for (idx, arg) in call.args.iter().enumerate() {
                match arg {
                    ModifierArg::Named { key, value } => match key.as_str() {
                        "color" => color = extract_color(value, "shadow.color")?,
                        "blur" | "radius" => {
                            blur_radius = extract_non_neg_f32(value, "shadow.blur")?;
                        }
                        "x" | "offset_x" => offset_x = extract_f32(value, "shadow.x")?,
                        "y" | "offset_y" => offset_y = extract_f32(value, "shadow.y")?,
                        _ => {}
                    },
                    other => {
                        if let Ok(c) = extract_color(other, "shadow") {
                            color = c;
                        } else if let Ok(v) = extract_f32(other, "shadow") {
                            match idx {
                                0 => blur_radius = v.max(0.0),
                                1 => offset_x = v,
                                _ => offset_y = v,
                            }
                        } else {
                            return Err("Invalid argument in shadow()".to_owned());
                        }
                    }
                }
            }
            style.shadow =
                Some(Shadow { color, offset: Vector::new(offset_x, offset_y), blur_radius });
        }
        "size" | "font_size" => {
            let sz = require_non_neg_f32(&call.args, 0, &call.name)?;
            if sz <= 0.0 {
                return Err(format!("{}() requires positive size", call.name));
            }
            style.font_size = Some(sz);
        }
        "font" => {
            let fam = require_string_or_ident(call.args.first(), "font")?;
            style.font_family = Some(fam);
        }
        "font_weight" => {
            let token = require_string_or_ident(call.args.first(), "font_weight")?;
            let weight = match token.trim().to_ascii_lowercase().as_str() {
                "100" | "thin" => font::Weight::Thin,
                "200" | "extralight" | "extra_light" | "extra-light" | "ultralight" => {
                    font::Weight::ExtraLight
                }
                "300" | "light" => font::Weight::Light,
                "400" | "normal" | "regular" => font::Weight::Normal,
                "500" | "medium" => font::Weight::Medium,
                "600" | "semibold" | "semi_bold" | "semi-bold" | "demibold" => {
                    font::Weight::Semibold
                }
                "700" | "bold" => font::Weight::Bold,
                "800" | "extrabold" | "extra_bold" | "extra-bold" | "heavy" => {
                    font::Weight::ExtraBold
                }
                "900" | "black" => font::Weight::Black,
                other => return Err(format!("Unknown font_weight '{other}'")),
            };
            style.font_weight = Some(weight);
            style.bold = matches!(
                weight,
                font::Weight::Semibold
                    | font::Weight::Bold
                    | font::Weight::ExtraBold
                    | font::Weight::Black
            );
        }
        "bold" => {
            let on = call.args.first().map_or(Ok(true), |a| extract_bool(a, "bold"))?;
            style.bold = on;
            style.font_weight = Some(if on { font::Weight::Bold } else { font::Weight::Normal });
        }
        "italic" => {
            let on = call.args.first().map_or(Ok(true), |a| extract_bool(a, "italic"))?;
            style.italic = on;
        }
        "underline" => {
            let on = call.args.first().map_or(Ok(true), |a| extract_bool(a, "underline"))?;
            style.underline = on;
        }
        "strikethrough" => {
            let on = call.args.first().map_or(Ok(true), |a| extract_bool(a, "strikethrough"))?;
            style.strikethrough = on;
        }
        "line_height" => {
            let lh = require_non_neg_f32(&call.args, 0, "line_height")?;
            style.line_height = Some(lh);
        }
        "align_x" => {
            let tok = require_string_or_ident(call.args.first(), "align_x")?;
            style.align_x = Some(match tok.to_ascii_lowercase().as_str() {
                "left" | "leading" | "start" => alignment::Horizontal::Left,
                "center" | "middle" => alignment::Horizontal::Center,
                "right" | "trailing" | "end" => alignment::Horizontal::Right,
                other => return Err(format!("Unknown align_x value '{other}'")),
            });
        }
        "align_y" => {
            let tok = require_string_or_ident(call.args.first(), "align_y")?;
            style.align_y = Some(match tok.to_ascii_lowercase().as_str() {
                "top" | "start" => alignment::Vertical::Top,
                "center" | "middle" => alignment::Vertical::Center,
                "bottom" | "end" => alignment::Vertical::Bottom,
                other => return Err(format!("Unknown align_y value '{other}'")),
            });
        }
        "align" => {
            let tok = require_string_or_ident(call.args.first(), "align")?;
            match tok.to_ascii_lowercase().as_str() {
                "center" => {
                    style.align_x = Some(alignment::Horizontal::Center);
                    style.align_y = Some(alignment::Vertical::Center);
                }
                "left" | "leading" => style.align_x = Some(alignment::Horizontal::Left),
                "right" | "trailing" => style.align_x = Some(alignment::Horizontal::Right),
                "top" => style.align_y = Some(alignment::Vertical::Top),
                "bottom" => style.align_y = Some(alignment::Vertical::Bottom),
                other => return Err(format!("Unknown align value '{other}'")),
            }
        }
        "center" => {
            style.align_x = Some(alignment::Horizontal::Center);
            style.align_y = Some(alignment::Vertical::Center);
        }
        "opacity" => {
            let v = require_non_neg_f32(&call.args, 0, "opacity")?;
            if v > 1.0 {
                return Err(format!("opacity({v}) must be within 0.0..=1.0"));
            }
            style.opacity = Some(v);
        }
        "clip" => {
            let on = call.args.first().map_or(Ok(true), |a| extract_bool(a, "clip"))?;
            style.clip = on;
        }
        "disabled" => {
            let on = call.args.first().map_or(Ok(true), |a| extract_bool(a, "disabled"))?;
            style.disabled = on;
        }
        "hidden" => {
            let on = call.args.first().map_or(Ok(true), |a| extract_bool(a, "hidden"))?;
            style.hidden = on;
        }
        "fill" => {
            style.shape_fill = Some(require_color_arg(call.args.first(), "fill")?);
        }
        "stroke" => {
            style.shape_stroke = Some(require_color_arg(call.args.first(), "stroke")?);
        }
        "stroke_width" => {
            style.shape_stroke_width = Some(require_non_neg_f32(&call.args, 0, "stroke_width")?);
        }
        "content_fit" => {
            let tok = require_string_or_ident(call.args.first(), "content_fit")?;
            let norm = tok.trim().to_ascii_lowercase();
            match norm.as_str() {
                "contain" | "fit" | "cover" | "fill" | "stretch" | "fill_bounds" | "none"
                | "scale_down" | "scaledown" | "scale-down" => {
                    style.image_content_fit = Some(norm);
                }
                other => return Err(format!("Unknown content_fit value '{other}'")),
            }
        }
        "resizable" => {
            let on = call.args.first().map_or(Ok(true), |a| extract_bool(a, "resizable"))?;
            style.image_resizable = on;
        }
        "on_press" => {
            let ev = require_string_or_ident(call.args.first(), "on_press")?;
            style.on_press_event = Some(ev);
        }
        "on_hover" => {
            let ev = require_string_or_ident(call.args.first(), "on_hover")?;
            style.on_hover_event = Some(ev);
        }
        "overlay" => {
            let slot = extract_slot_arg(&call.args)
                .ok_or_else(|| "overlay() requires :slotName argument".to_owned())?;
            style.overlay_slot = Some(slot);
        }
        "tooltip" => {
            let txt = require_string_or_ident(call.args.first(), "tooltip")?;
            style.tooltip_text = Some(txt);
        }
        "sheet" => {
            let presented = extract_presentation_bool(&call.args, "sheet")?;
            let slot = extract_slot_arg(&call.args);
            style.sheet_presentation = Some((presented, slot));
        }
        "full_screen_cover" => {
            let presented = extract_presentation_bool(&call.args, "full_screen_cover")?;
            let slot = extract_slot_arg(&call.args);
            style.full_screen_cover_presentation = Some((presented, slot));
        }
        "searchable" => {
            let text = match call.args.first() {
                None => String::new(),
                Some(arg) => require_string_or_ident(Some(arg), "searchable")?,
            };
            style.searchable_text = Some(text);
        }
        other => return Err(format!("Unknown built-in modifier '{other}'")),
    }
    Ok(())
}

fn extract_presentation_bool(args: &[ModifierArg], name: &str) -> Result<bool, String> {
    for a in args {
        match a {
            ModifierArg::Bool(b) => return Ok(*b),
            ModifierArg::Named { key, value }
                if matches!(key.as_str(), "isPresented" | "is_presented" | "open" | "presented") =>
            {
                return extract_bool(value, name);
            }
            ModifierArg::Slot(_) => {}
            ModifierArg::Named { value, .. } if matches!(value.as_ref(), ModifierArg::Slot(_)) => {}
            other => {
                if let Ok(b) = extract_bool(other, name) {
                    return Ok(b);
                }
            }
        }
    }
    Err(format!("{name}() requires a one-way boolean argument (e.g., true, false, or attr(open, false))"))
}

fn parse_padding_args(args: &[ModifierArg]) -> Result<Padding, String> {
    match args.len() {
        0 => Ok(Padding::new(8.0)),
        1 => {
            let v = extract_non_neg_f32(&args[0], "padding")?;
            Ok(Padding::new(v))
        }
        2 => {
            let vert = extract_non_neg_f32(&args[0], "padding(vertical)")?;
            let horiz = extract_non_neg_f32(&args[1], "padding(horizontal)")?;
            Ok(Padding { top: vert, right: horiz, bottom: vert, left: horiz })
        }
        4 => Ok(Padding {
            top: extract_non_neg_f32(&args[0], "padding(top)")?,
            right: extract_non_neg_f32(&args[1], "padding(right)")?,
            bottom: extract_non_neg_f32(&args[2], "padding(bottom)")?,
            left: extract_non_neg_f32(&args[3], "padding(left)")?,
        }),
        n => Err(format!("padding() expects 0, 1, 2, or 4 arguments, got {n}")),
    }
}

fn parse_length_arg(arg: Option<&ModifierArg>, name: &str) -> Result<Length, String> {
    let Some(a) = arg else {
        return Err(format!("{name}() requires an argument"));
    };
    match a {
        ModifierArg::Number(n) if n.is_finite() && *n >= 0.0 => {
            #[allow(clippy::cast_possible_truncation)]
            Ok(Length::Fixed(*n as f32))
        }
        ModifierArg::Ident(s) | ModifierArg::DotMember(s) | ModifierArg::String(s) => {
            match s.trim().to_ascii_lowercase().as_str() {
                "fill" | "100%" => Ok(Length::Fill),
                "shrink" | "auto" => Ok(Length::Shrink),
                other => {
                    let stripped = other.strip_suffix("px").unwrap_or(other);
                    if let Ok(v) = stripped.parse::<f32>()
                        && v.is_finite()
                        && v >= 0.0
                    {
                        Ok(Length::Fixed(v))
                    } else {
                        Err(format!("Invalid {name} value '{s}'"))
                    }
                }
            }
        }
        ModifierArg::Call { name: fn_name, args } if fn_name == "fill_portion" => {
            let p = require_non_neg_f32(args, 0, "fill_portion")?;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let portion = (p.round() as u16).max(1);
            Ok(Length::FillPortion(portion))
        }
        _ => Err(format!("Invalid argument type for {name}()")),
    }
}

fn extract_f32(arg: &ModifierArg, name: &str) -> Result<f32, String> {
    match arg {
        ModifierArg::Number(n) if n.is_finite() => {
            #[allow(clippy::cast_possible_truncation)]
            Ok(*n as f32)
        }
        ModifierArg::Named { value, .. } => extract_f32(value, name),
        _ => Err(format!("{name}() expects a finite number")),
    }
}

fn extract_non_neg_f32(arg: &ModifierArg, name: &str) -> Result<f32, String> {
    let v = extract_f32(arg, name)?;
    if v < 0.0 {
        Err(format!("{name}() expects a non-negative number, got {v}"))
    } else {
        Ok(v)
    }
}

fn require_non_neg_f32(args: &[ModifierArg], idx: usize, name: &str) -> Result<f32, String> {
    let arg = args.get(idx).ok_or_else(|| format!("{name}() missing numeric argument"))?;
    extract_non_neg_f32(arg, name)
}

fn extract_bool(arg: &ModifierArg, name: &str) -> Result<bool, String> {
    match arg {
        ModifierArg::Bool(b) => Ok(*b),
        ModifierArg::String(s) | ModifierArg::Ident(s) => {
            if s.eq_ignore_ascii_case("true") {
                Ok(true)
            } else if s.eq_ignore_ascii_case("false") || s.is_empty() {
                Ok(false)
            } else {
                Err(format!("{name}() expects a boolean"))
            }
        }
        ModifierArg::Named { value, .. } => extract_bool(value, name),
        _ => Err(format!("{name}() expects a boolean")),
    }
}

fn require_string_or_ident(arg: Option<&ModifierArg>, name: &str) -> Result<String, String> {
    match arg {
        Some(ModifierArg::String(s) | ModifierArg::Ident(s) | ModifierArg::DotMember(s)) => {
            Ok(s.clone())
        }
        Some(ModifierArg::Number(n)) if n.is_finite() => Ok(format!("{n}")),
        Some(ModifierArg::Named { value, .. }) => require_string_or_ident(Some(value), name),
        _ => Err(format!("{name}() expects a string or identifier")),
    }
}

fn extract_color(arg: &ModifierArg, name: &str) -> Result<Color, String> {
    match arg {
        ModifierArg::Color(c) => Ok(*c),
        ModifierArg::String(s) | ModifierArg::Ident(s) | ModifierArg::DotMember(s) => {
            parse_color(s).ok_or_else(|| format!("{name}() invalid color '{s}'"))
        }
        ModifierArg::Named { value, .. } => extract_color(value, name),
        ModifierArg::Call { name: fn_name, args } => parse_color_fn(fn_name, args)
            .ok_or_else(|| format!("{name}() invalid color call '{fn_name}(...)'")),
        _ => Err(format!("{name}() expects a color")),
    }
}

fn require_color_arg(arg: Option<&ModifierArg>, name: &str) -> Result<Color, String> {
    let a = arg.ok_or_else(|| format!("{name}() missing color argument"))?;
    extract_color(a, name)
}

fn extract_slot_arg(args: &[ModifierArg]) -> Option<String> {
    for a in args {
        match a {
            ModifierArg::Slot(s) => return Some(s.clone()),
            ModifierArg::Named { value, .. } => {
                if let ModifierArg::Slot(s) = value.as_ref() {
                    return Some(s.clone());
                }
            }
            _ => {}
        }
    }
    None
}

/// Parses CSS hex (`#RGB`, `#RRGGBB`, `#RRGGBBAA`), `rgb(...)`, `rgba(...)`, `hsl(...)`,
/// or common named colors into an [`iced::Color`].
///
/// Strictly UTF-8 safe (guards `hex.is_ascii()` before byte slicing so inputs like `#☃`
/// return `None` cleanly without panicking).
#[must_use]
pub fn parse_color(raw: &str) -> Option<Color> {
    let s = raw.trim().trim_start_matches('.');
    if let Some(hex) = s.strip_prefix('#') {
        if !hex.is_ascii() {
            return None;
        }
        return match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some(Color::from_rgb8(r, g, b))
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some(Color::from_rgb8(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some(Color::from_rgba8(r, g, b, f32::from(a) / 255.0))
            }
            _ => None,
        };
    }
    match s.to_ascii_lowercase().as_str() {
        "transparent" | "clear" => Some(Color::TRANSPARENT),
        "black" => Some(Color::BLACK),
        "white" => Some(Color::WHITE),
        "red" | "danger" | "destructive" => Some(Color::from_rgb8(0xef, 0x44, 0x44)),
        "green" | "success" => Some(Color::from_rgb8(0x22, 0xc5, 0x5e)),
        "blue" | "accent" | "primary" => Some(Color::from_rgb8(0x38, 0xbd, 0xf8)),
        "yellow" | "warning" | "amber" => Some(Color::from_rgb8(0xf5, 0x9e, 0x0b)),
        "orange" | "fyre" => Some(Color::from_rgb8(0xf9, 0x73, 0x16)),
        "purple" | "violet" => Some(Color::from_rgb8(0xa8, 0x55, 0xf7)),
        "cyan" | "teal" => Some(Color::from_rgb8(0x06, 0xb6, 0xd4)),
        "gray" | "grey" | "muted" | "secondary" => Some(Color::from_rgb8(0x94, 0xa3, 0xb8)),
        "surface" => Some(Color::from_rgb8(0x1e, 0x29, 0x3b)),
        _ => None,
    }
}

fn parse_color_fn(name: &str, args: &[ModifierArg]) -> Option<Color> {
    let nums: Vec<f64> = args
        .iter()
        .filter_map(|a| match a {
            ModifierArg::Number(n) if n.is_finite() => Some(*n),
            _ => None,
        })
        .collect();
    match name.to_ascii_lowercase().as_str() {
        "rgb" if nums.len() == 3 => {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            Some(Color::from_rgb8(
                nums[0].clamp(0.0, 255.0) as u8,
                nums[1].clamp(0.0, 255.0) as u8,
                nums[2].clamp(0.0, 255.0) as u8,
            ))
        }
        "rgba" if nums.len() == 4 => {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            Some(Color::from_rgba8(
                nums[0].clamp(0.0, 255.0) as u8,
                nums[1].clamp(0.0, 255.0) as u8,
                nums[2].clamp(0.0, 255.0) as u8,
                nums[3].clamp(0.0, 1.0) as f32,
            ))
        }
        "hsl" if nums.len() == 3 => {
            let h = ((nums[0] % 360.0) + 360.0) % 360.0;
            let s = (nums[1] / if nums[1] > 1.0 { 100.0 } else { 1.0 }).clamp(0.0, 1.0);
            let l = (nums[2] / if nums[2] > 1.0 { 100.0 } else { 1.0 }).clamp(0.0, 1.0);
            let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
            let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
            let m = l - c / 2.0;
            let (r1, g1, b1) = match h as u32 {
                0..=59 => (c, x, 0.0),
                60..=119 => (x, c, 0.0),
                120..=179 => (0.0, c, x),
                180..=239 => (0.0, x, c),
                240..=299 => (x, 0.0, c),
                _ => (c, 0.0, x),
            };
            #[allow(clippy::cast_possible_truncation)]
            Some(Color::from_rgb((r1 + m) as f32, (g1 + m) as f32, (b1 + m) as f32))
        }
        _ => None,
    }
}

// ============================================================================
// Zero-Dependency Bounded UTF-8-Safe Lexer & Parser (`ModifierParser`)
// ============================================================================

const DISALLOWED_KEYWORDS: &[&str] =
    &["struct", "fn", "func", "let", "var", "if", "else", "for", "while", "switch", "match", "impl"];

pub struct ModifierParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    ast_nodes: usize,
    issues: Vec<(String, String)>,
}

impl<'a> ModifierParser<'a> {
    /// Parses a native Iced modifier chain with strict DoS caps and full UTF-8 boundary safety
    /// (`SPEC.md` §6.2).
    #[must_use]
    pub fn parse(src: &'a str) -> ParsedModifierChain {
        if src.len() > MAX_STYLE_BYTES {
            return ParsedModifierChain {
                calls: Vec::new(),
                issues: vec![(
                    diag_codes::MOD_LIMIT_EXCEEDED.to_owned(),
                    format!("Style exceeded {MAX_STYLE_BYTES} byte limit"),
                )],
            };
        }
        let mut p = Self { src, bytes: src.as_bytes(), pos: 0, ast_nodes: 0, issues: Vec::new() };
        let mut calls = Vec::new();

        while p.pos < p.bytes.len() {
            p.skip_sep_and_ws();
            if p.pos >= p.bytes.len() {
                break;
            }
            if calls.len() >= MAX_MODIFIERS_PER_STYLE {
                p.push_issue(
                    diag_codes::MOD_LIMIT_EXCEEDED,
                    format!("Exceeded max {MAX_MODIFIERS_PER_STYLE} modifier calls"),
                );
                break;
            }
            if p.ast_nodes >= MAX_AST_NODES {
                p.push_issue(
                    diag_codes::MOD_LIMIT_EXCEEDED,
                    format!("Exceeded max {MAX_AST_NODES} AST nodes"),
                );
                break;
            }
            if p.peek() == Some(b'{') || p.peek() == Some(b'}') {
                p.push_issue(
                    diag_codes::MOD_LIMIT_EXCEEDED,
                    "Disallowed trailing closure or brace block in modifier syntax",
                );
                break;
            }
            if p.peek() == Some(b'.') {
                p.pos += 1;
            }
            let Some(name) = p.read_ident() else {
                // Always advance by full UTF-8 char length (never landing mid-character!).
                let Some(ch) = p.next_char() else {
                    break;
                };
                p.push_issue(
                    diag_codes::MOD_LIMIT_EXCEEDED,
                    format!("Unexpected character '{ch}' at byte {}", p.pos - ch.len_utf8()),
                );
                continue;
            };
            if DISALLOWED_KEYWORDS.contains(&name.as_str()) {
                p.push_issue(
                    diag_codes::MOD_LIMIT_EXCEEDED,
                    format!("Disallowed host-language keyword '{name}' in modifier chain"),
                );
                break;
            }
            p.skip_ws();
            let start_nodes = p.ast_nodes;
            p.ast_nodes += 1;
            let args = if p.peek() == Some(b'(') {
                match p.parse_arg_list(1) {
                    Ok(a) => a,
                    Err(msg) => {
                        p.push_issue(diag_codes::MOD_LIMIT_EXCEEDED, msg);
                        break;
                    }
                }
            } else {
                Vec::new()
            };
            p.skip_ws();
            if p.peek() == Some(b'{') {
                p.push_issue(
                    diag_codes::MOD_LIMIT_EXCEEDED,
                    format!("Disallowed trailing closure after '{name}()'"),
                );
                break;
            }
            calls.push(ModifierCall { name, args, ast_nodes: p.ast_nodes - start_nodes });
        }

        ParsedModifierChain { calls, issues: p.issues }
    }

    fn push_issue(&mut self, code: &str, msg: impl Into<String>) {
        if self.issues.len() < MAX_PARSE_ISSUES {
            self.issues.push((code.to_owned(), msg.into()));
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    /// Reads and consumes the next full UTF-8 scalar value cleanly without risking mid-char slices.
    fn next_char(&mut self) -> Option<char> {
        if self.pos >= self.src.len() || !self.src.is_char_boundary(self.pos) {
            return None;
        }
        let ch = self.src[self.pos..].chars().next()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn skip_sep_and_ws(&mut self) {
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_whitespace() || b == b';' {
                self.pos += 1;
            } else if b == b'/' && self.bytes.get(self.pos + 1) == Some(&b'*') {
                self.pos += 2;
                while self.pos + 1 < self.bytes.len()
                    && !(self.bytes[self.pos] == b'*' && self.bytes[self.pos + 1] == b'/')
                {
                    self.pos += 1;
                }
                self.pos = (self.pos + 2).min(self.bytes.len());
                while self.pos < self.src.len() && !self.src.is_char_boundary(self.pos) {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn read_ident(&mut self) -> Option<String> {
        let start = self.pos;
        let first = self.peek()?;
        if !(first.is_ascii_alphabetic() || first == b'_') {
            return None;
        }
        self.pos += 1;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                self.pos += 1;
            } else {
                break;
            }
        }
        Some(self.src[start..self.pos].to_owned())
    }

    fn parse_arg_list(&mut self, depth: usize) -> Result<Vec<ModifierArg>, String> {
        if depth > MAX_EXPR_DEPTH {
            return Err(format!("Expression nesting depth exceeded {MAX_EXPR_DEPTH}"));
        }
        self.pos += 1; // '('
        let mut args = Vec::new();
        loop {
            self.skip_ws();
            if self.pos >= self.bytes.len() {
                return Err("Unterminated '(' in modifier argument list".to_owned());
            }
            if self.peek() == Some(b')') {
                self.pos += 1;
                return Ok(args);
            }
            if self.ast_nodes >= MAX_AST_NODES {
                return Err(format!("AST node budget exceeded {MAX_AST_NODES}"));
            }
            let arg = self.parse_single_arg(depth)?;
            args.push(arg);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b')') => {
                    self.pos += 1;
                    return Ok(args);
                }
                Some(b'{') => {
                    return Err("Disallowed brace block inside modifier arguments".to_owned());
                }
                _ => return Err(format!("Expected ',' or ')' at byte {}", self.pos)),
            }
        }
    }

    /// Parses one-way `attr(name [type(<type>)][, fallback])` (`SPEC.md` §7.4).
    fn parse_attr_lookup(&mut self, depth: usize) -> Result<ModifierArg, String> {
        if depth > MAX_EXPR_DEPTH {
            return Err(format!("Expression nesting depth exceeded {MAX_EXPR_DEPTH}"));
        }
        self.pos += 1; // '('
        self.skip_ws();
        let name = if matches!(self.peek(), Some(b'"' | b'\'')) {
            self.parse_quoted_string()?
        } else {
            self.read_ident()
                .ok_or_else(|| "attr() requires an attribute name".to_owned())?
        };
        self.skip_ws();

        // Optional `type(<type>)` syntax (CSS Values 5 / SPEC.md §7.4).
        let mut value_type: Option<String> = None;
        if self.src[self.pos..].starts_with("type(") {
            self.pos += "type(".len();
            self.skip_ws();
            let type_start = self.pos;
            while let Some(b) = self.peek() {
                if b == b')' {
                    break;
                }
                if b == b'{' || b == b'}' {
                    return Err("Disallowed brace token inside attr() type(...)".to_owned());
                }
                self.next_char();
            }
            if self.peek() != Some(b')') {
                return Err("Unterminated type(...) inside attr()".to_owned());
            }
            let raw_ty = self.src[type_start..self.pos].trim().to_owned();
            self.pos += 1; // ')'
            if !raw_ty.is_empty() {
                value_type = Some(raw_ty);
            }
            self.skip_ws();
        }

        let mut fallback: Option<String> = None;
        if self.peek() == Some(b',') {
            self.pos += 1;
            self.skip_ws();
            if self.peek() != Some(b')') {
                let fb_arg = self.parse_single_arg(depth + 1)?;
                fallback = Some(match fb_arg {
                    ModifierArg::String(s) | ModifierArg::Ident(s) | ModifierArg::DotMember(s) => s,
                    ModifierArg::Number(n) => format!("{n}"),
                    ModifierArg::Bool(b) => b.to_string(),
                    ModifierArg::Color(c) => format!(
                        "#{:02x}{:02x}{:02x}{:02x}",
                        (c.r.clamp(0.0, 1.0) * 255.0).round() as u8,
                        (c.g.clamp(0.0, 1.0) * 255.0).round() as u8,
                        (c.b.clamp(0.0, 1.0) * 255.0).round() as u8,
                        (c.a.clamp(0.0, 1.0) * 255.0).round() as u8,
                    ),
                    _ => String::new(),
                });
            }
            self.skip_ws();
        }

        if self.peek() != Some(b')') {
            return Err(format!("Expected ')' closing attr() at byte {}", self.pos));
        }
        self.pos += 1; // ')'
        Ok(ModifierArg::AttrLookup { name, value_type, fallback })
    }

    fn parse_single_arg(&mut self, depth: usize) -> Result<ModifierArg, String> {
        if depth > MAX_EXPR_DEPTH {
            return Err(format!("Expression nesting depth exceeded {MAX_EXPR_DEPTH}"));
        }
        self.skip_ws();
        self.ast_nodes += 1;
        if self.ast_nodes > MAX_AST_NODES {
            return Err(format!("AST node budget exceeded {MAX_AST_NODES}"));
        }
        let b = self.peek().ok_or_else(|| "Unexpected EOF in modifier argument".to_owned())?;
        match b {
            b'"' | b'\'' => self.parse_quoted_string().map(ModifierArg::String),
            b'#' => {
                let start = self.pos;
                self.pos += 1;
                while self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                    self.pos += 1;
                }
                let raw = &self.src[start..self.pos];
                parse_color(raw)
                    .map(ModifierArg::Color)
                    .ok_or_else(|| format!("Invalid hex color '{raw}'"))
            }
            b'$' => Err(
                "Two-way '$' syntax is prohibited under Fyre strict unidirectional data flow; use one-way attr(name, fallback) + upward events"
                    .to_owned(),
            ),
            b':' => {
                self.pos += 1;
                let ident = self
                    .read_ident()
                    .ok_or_else(|| "Expected slot name after ':'".to_owned())?;
                Ok(ModifierArg::Slot(ident))
            }
            b'.' => {
                self.pos += 1;
                let ident = self
                    .read_ident()
                    .ok_or_else(|| "Expected member name after '.'".to_owned())?;
                Ok(ModifierArg::DotMember(ident))
            }
            b'(' => {
                let mut inner = self.parse_arg_list(depth + 1)?;
                if inner.len() == 1 {
                    Ok(inner.pop().expect("len == 1"))
                } else {
                    Ok(ModifierArg::Call { name: "tuple".to_owned(), args: inner })
                }
            }
            b'-' | b'+' | b'0'..=b'9' => self.parse_number_or_unit(),
            b'{' | b'}' => Err("Disallowed brace token in modifier argument".to_owned()),
            _ => {
                let ident = self
                    .read_ident()
                    .ok_or_else(|| format!("Unexpected token at byte {}", self.pos))?;
                if DISALLOWED_KEYWORDS.contains(&ident.as_str()) {
                    return Err(format!("Disallowed host-language keyword '{ident}'"));
                }
                self.skip_ws();
                if self.peek() == Some(b':') && self.bytes.get(self.pos + 1) != Some(&b':') {
                    self.pos += 1;
                    let val = self.parse_single_arg(depth + 1)?;
                    return Ok(ModifierArg::Named { key: ident, value: Box::new(val) });
                }
                if self.peek() == Some(b'(') {
                    if ident == "attr" {
                        return self.parse_attr_lookup(depth + 1);
                    }
                    let call_args = self.parse_arg_list(depth + 1)?;
                    if let Some(c) = parse_color_fn(&ident, &call_args) {
                        return Ok(ModifierArg::Color(c));
                    }
                    return Ok(ModifierArg::Call { name: ident, args: call_args });
                }
                if ident == "true" {
                    Ok(ModifierArg::Bool(true))
                } else if ident == "false" {
                    Ok(ModifierArg::Bool(false))
                } else {
                    Ok(ModifierArg::Ident(ident))
                }
            }
        }
    }

    fn parse_quoted_string(&mut self) -> Result<String, String> {
        let quote = self.bytes[self.pos];
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == quote {
                self.pos += 1;
                return Ok(out);
            }
            if b == b'\\' {
                self.pos += 1;
                // Strictly decode a full UTF-8 scalar value after `\` so multi-byte escapes
                // such as `"\é"` or `"\🦀"` never split a UTF-8 codepoint and panic!
                let esc = self
                    .next_char()
                    .ok_or_else(|| "Unterminated escape in string".to_owned())?;
                match esc {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    '\'' => out.push('\''),
                    other => out.push(other),
                }
            } else {
                let ch = self
                    .next_char()
                    .ok_or_else(|| "Invalid UTF-8 boundary in quoted string".to_owned())?;
                out.push(ch);
            }
        }
        Err("Unterminated quoted string in modifier".to_owned())
    }

    fn parse_number_or_unit(&mut self) -> Result<ModifierArg, String> {
        let start = self.pos;
        if matches!(self.peek(), Some(b'-' | b'+')) {
            self.pos += 1;
        }
        while self.peek().is_some_and(|b| b.is_ascii_digit() || b == b'.') {
            self.pos += 1;
        }
        let num_str = &self.src[start..self.pos];
        let unit_start = self.pos;
        while self.peek().is_some_and(|b| b.is_ascii_alphabetic() || b == b'%') {
            self.pos += 1;
        }
        let unit = &self.src[unit_start..self.pos];
        if unit == "%" {
            return Ok(ModifierArg::String(format!("{num_str}%")));
        }
        let val = num_str
            .parse::<f64>()
            .map_err(|_| format!("Invalid numeric literal '{num_str}'"))?;
        if !val.is_finite() {
            return Err(format!("Non-finite numeric literal '{num_str}'"));
        }
        Ok(ModifierArg::Number(val))
    }
}
