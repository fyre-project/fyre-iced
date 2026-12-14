//! Immutable boot-time [`FyreElementRegistry`] (`SPEC.md` §3.5 & §7).
//!
//! Registers 70+ exact PascalCase built-in Iced UI elements (including `<Link>`, `<Title>`,
//! `<LazyVStack>`), strictly rejects the 9 exact lowercase reserved VML envelope tags
//! (`FYRE-TAG-004`), provides O(1) exact lookup + O(1) ASCII case-insensitive suggestion
//! (`FYRE-TAG-002`), supports custom views (with `catch_unwind` + `Result` fault isolation ->
//! `FYRE-VIEW-001`), custom modifiers, native RPC functions, and capabilities, and freezes once
//! at `engine.start()`.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use fyre_bridge::{
    FyreCapabilityProvider, FyreControlStateSchema, FyreDiagnostic, FyreDialectCapabilities,
    FyreDialectManifest, FyreElementDefinitionSpec, FyreNodeId, FyreTabId, NativeFunctionHookFn,
    diag_codes, validate_dialect_tag_name,
};
use iced::Element;

use crate::capabilities::FyreCapabilityRegistry;
use crate::message::FyreMessage;
use crate::store::FyreNode;
use crate::style::{
    CustomModifierHandler, IcedComputedStyle, IcedStyleRegistry, ModifierContext,
};
use crate::{FYRE_DIALECT, VML_MEDIA_TYPE, VSS_MEDIA_TYPE};

/// Context passed to custom view builders registered via [`FyreElementRegistry::register_view`].
pub struct CustomViewContext<'a> {
    pub node: &'a FyreNode,
    pub style: IcedComputedStyle,
    pub text_content: String,
    pub children: Vec<Element<'a, FyreMessage>>,
    pub is_frozen_snapshot: bool,
}

/// Custom view builder closure (infallible).
pub type CustomViewBuilder =
    Arc<dyn for<'a> Fn(CustomViewContext<'a>) -> Element<'a, FyreMessage> + Send + Sync>;

/// Fallible/throwing custom view builder closure isolated at the node boundary (`FYRE-VIEW-001`).
pub type ThrowingCustomViewBuilder = Arc<
    dyn for<'a> Fn(CustomViewContext<'a>) -> Result<Element<'a, FyreMessage>, String>
        + Send
        + Sync,
>;

/// Native RPC function handler (`SPEC.md` §7.4).
pub type NativeFunctionHandler =
    Arc<dyn Fn(FyreTabId, FyreNodeId, &str) -> Result<String, String> + Send + Sync>;

#[derive(Clone)]
enum RegisteredViewKind {
    BuiltIn,
    Custom(CustomViewBuilder),
    ThrowingCustom(ThrowingCustomViewBuilder),
}

#[derive(Clone)]
struct RegisteredElement {
    spec: FyreElementDefinitionSpec,
    kind: RegisteredViewKind,
}

/// Exact-case element, modifier, native-function, and capability registry frozen at boot.
#[derive(Clone)]
pub struct FyreElementRegistry {
    frozen: bool,
    elements: HashMap<String, RegisteredElement>,
    element_order: Vec<String>,
    /// O(1) ASCII case-insensitive index mapping lowercased tag -> first canonical PascalCase tag.
    typo_index: HashMap<String, String>,
    styles: IcedStyleRegistry,
    capabilities: FyreCapabilityRegistry,
    functions: HashMap<String, NativeFunctionHandler>,
}

impl std::fmt::Debug for FyreElementRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FyreElementRegistry")
            .field("frozen", &self.frozen)
            .field("element_count", &self.elements.len())
            .field("function_count", &self.functions.len())
            .finish()
    }
}

impl Default for FyreElementRegistry {
    fn default() -> Self {
        Self::with_builtins()
    }
}

impl FyreElementRegistry {
    /// Creates a registry pre-populated with all 70+ built-in PascalCase Iced elements.
    #[must_use]
    pub fn with_builtins() -> Self {
        let mut reg = Self {
            frozen: false,
            elements: HashMap::with_capacity(96),
            element_order: Vec::with_capacity(96),
            typo_index: HashMap::with_capacity(96),
            styles: IcedStyleRegistry::new(),
            capabilities: FyreCapabilityRegistry::new(),
            functions: HashMap::new(),
        };
        for spec in builtin_iced_element_specs() {
            let _ = reg.insert_element_spec(spec, RegisteredViewKind::BuiltIn);
        }
        reg
    }

    #[must_use]
    pub const fn is_frozen(&self) -> bool {
        self.frozen
    }

    /// Freezes the registry at `FyreEngine::start()` per `SPEC.md` §3.5.
    pub fn freeze(&mut self) {
        self.frozen = true;
    }

    #[must_use]
    pub fn style_registry(&self) -> &IcedStyleRegistry {
        &self.styles
    }

    #[must_use]
    pub fn capability_registry(&self) -> &FyreCapabilityRegistry {
        &self.capabilities
    }

    /// Registers a custom PascalCase native view BEFORE `engine.start()` (`SPEC.md` §3.5 & §7.1).
    pub fn register_view(
        &mut self,
        tag_name: impl Into<String>,
        spec: Option<FyreElementDefinitionSpec>,
        builder: CustomViewBuilder,
    ) -> Result<(), Box<FyreDiagnostic>> {
        self.ensure_mutable("register_view")?;
        let tag = tag_name.into();
        validate_dialect_tag_name(&tag).map_err(Box::new)?;
        let mut full_spec = spec.unwrap_or_default();
        full_spec.tag_name = tag;
        self.insert_element_spec(full_spec, RegisteredViewKind::Custom(builder))
    }

    /// Registers a fallible/throwing custom native view wrapped in `catch_unwind` + `Result`
    /// fault isolation (`FYRE-VIEW-001`).
    pub fn register_throwing_view(
        &mut self,
        tag_name: impl Into<String>,
        spec: Option<FyreElementDefinitionSpec>,
        builder: ThrowingCustomViewBuilder,
    ) -> Result<(), Box<FyreDiagnostic>> {
        self.ensure_mutable("register_throwing_view")?;
        let tag = tag_name.into();
        validate_dialect_tag_name(&tag).map_err(Box::new)?;
        let mut full_spec = spec.unwrap_or_default();
        full_spec.tag_name = tag;
        self.insert_element_spec(full_spec, RegisteredViewKind::ThrowingCustom(builder))
    }

    /// Registers a custom native modifier (LIFO, increments `modifier_generation`) before boot.
    pub fn register_modifier(
        &mut self,
        name: impl Into<String>,
        handler: CustomModifierHandler,
    ) -> Result<(), Box<FyreDiagnostic>> {
        self.ensure_mutable("register_modifier")?;
        self.styles.register_modifier(name, handler);
        Ok(())
    }

    /// Registers a context-specific custom modifier (VSS §11) before boot.
    pub fn register_context_modifier(
        &mut self,
        name: impl Into<String>,
        context: ModifierContext,
        allowed_tags: Option<Vec<String>>,
        handler: CustomModifierHandler,
    ) -> Result<(), Box<FyreDiagnostic>> {
        self.ensure_mutable("register_context_modifier")?;
        self.styles.register_context_modifier(name, context, allowed_tags, handler);
        Ok(())
    }

    /// Registers a named native RPC function callable from JS / `crane_mock_host_invoke_native_function`.
    pub fn register_function(
        &mut self,
        name: impl Into<String>,
        handler: NativeFunctionHandler,
    ) -> Result<(), Box<FyreDiagnostic>> {
        self.ensure_mutable("register_function")?;
        self.functions.insert(name.into(), handler);
        Ok(())
    }

    /// Registers a built-in or Layer-3 opt-in capability provider before boot.
    pub fn register_capability(
        &mut self,
        provider: Arc<dyn FyreCapabilityProvider>,
    ) -> Result<(), Box<FyreDiagnostic>> {
        self.ensure_mutable("register_capability")?;
        self.capabilities.register(provider);
        Ok(())
    }

    /// Exact byte-wise case-sensitive element lookup (`SPEC.md` §5.4).
    #[must_use]
    pub fn lookup(&self, tag_name: &str) -> Option<&FyreElementDefinitionSpec> {
        self.elements.get(tag_name).map(|e| &e.spec)
    }

    #[must_use]
    pub fn contains_exact(&self, tag_name: &str) -> bool {
        self.elements.contains_key(tag_name)
    }

    /// O(1) ASCII case-insensitive canonical casing suggestion (`FYRE-TAG-002`).
    #[must_use]
    pub fn suggest(&self, tag_name: &str) -> Option<&str> {
        let lower = tag_name.to_ascii_lowercase();
        let canonical = self.typo_index.get(&lower)?;
        (canonical != tag_name).then_some(canonical.as_str())
    }

    #[must_use]
    pub fn is_custom_view(&self, tag_name: &str) -> bool {
        matches!(
            self.elements.get(tag_name).map(|e| &e.kind),
            Some(RegisteredViewKind::Custom(_) | RegisteredViewKind::ThrowingCustom(_))
        )
    }

    /// Renders a custom or throwing custom view with panic + error fault isolation (`FYRE-VIEW-001`).
    pub fn render_custom_view<'a>(
        &self,
        tag_name: &str,
        ctx: CustomViewContext<'a>,
    ) -> Option<Result<Element<'a, FyreMessage>, FyreDiagnostic>> {
        let node_id = ctx.node.id;
        let entry = self.elements.get(tag_name)?;
        match &entry.kind {
            RegisteredViewKind::BuiltIn => None,
            RegisteredViewKind::Custom(builder) => {
                let b = Arc::clone(builder);
                match catch_unwind(AssertUnwindSafe(move || b(ctx))) {
                    Ok(el) => Some(Ok(el)),
                    Err(_) => Some(Err(FyreDiagnostic::error(
                        diag_codes::VIEW_FAULT,
                        format!("Custom view <{tag_name}> panicked during render; isolated safely"),
                    )
                    .with_node(node_id))),
                }
            }
            RegisteredViewKind::ThrowingCustom(builder) => {
                let b = Arc::clone(builder);
                match catch_unwind(AssertUnwindSafe(move || b(ctx))) {
                    Ok(Ok(el)) => Some(Ok(el)),
                    Ok(Err(msg)) => Some(Err(FyreDiagnostic::error(
                        diag_codes::VIEW_FAULT,
                        format!("Throwing view <{tag_name}> returned error: {msg}"),
                    )
                    .with_node(node_id))),
                    Err(_) => Some(Err(FyreDiagnostic::error(
                        diag_codes::VIEW_FAULT,
                        format!(
                            "Throwing view <{tag_name}> panicked during render; isolated safely"
                        ),
                    )
                    .with_node(node_id))),
                }
            }
        }
    }

    /// Invokes a registered native RPC function by name.
    pub fn invoke_function(
        &self,
        tab_id: FyreTabId,
        node_id: FyreNodeId,
        fn_name: &str,
        arg_json: &str,
    ) -> Result<String, String> {
        let handler = self
            .functions
            .get(fn_name)
            .ok_or_else(|| format!("Native function '{fn_name}' is not registered"))?;
        match catch_unwind(AssertUnwindSafe(|| handler(tab_id, node_id, arg_json))) {
            Ok(res) => res,
            Err(_) => Err(format!("Native function '{fn_name}' panicked")),
        }
    }

    /// Builds a [`NativeFunctionHookFn`] closure suitable for `host.set_native_function_hook(...)`.
    #[must_use]
    pub fn build_native_function_hook(&self) -> NativeFunctionHookFn {
        let functions = self.functions.clone();
        Arc::new(move |tab_id, node_id, fn_name, arg_json| {
            let Some(handler) = functions.get(fn_name) else {
                return Err(format!("Native function '{fn_name}' is not registered"));
            };
            match catch_unwind(AssertUnwindSafe(|| handler(tab_id, node_id, arg_json))) {
                Ok(res) => res,
                Err(_) => Err(format!("Native function '{fn_name}' panicked")),
            }
        })
    }

    /// Builds the complete immutable boot-time [`FyreDialectManifest`] (`SPEC.md` §3.4–§3.5).
    #[must_use]
    pub fn build_dialect_manifest(&self) -> FyreDialectManifest {
        let mut elements = Vec::with_capacity(self.element_order.len());
        for tag in &self.element_order {
            if let Some(entry) = self.elements.get(tag) {
                elements.push(entry.spec.clone());
            }
        }
        let mut native_functions: Vec<String> = self.functions.keys().cloned().collect();
        native_functions.sort();
        FyreDialectManifest {
            dialect: FYRE_DIALECT.to_owned(),
            content_type: VML_MEDIA_TYPE.to_owned(),
            vss_media_type: VSS_MEDIA_TYPE.to_owned(),
            elements,
            modifiers: self.styles.supported_modifier_names(),
            native_functions,
            capability_ids: self.capabilities.capability_ids(),
        }
    }

    /// Builds [`FyreDialectCapabilities`] wired to our lock-free `supports_probe` callback.
    #[must_use]
    pub fn build_dialect_capabilities(&self) -> FyreDialectCapabilities {
        let mut caps = FyreDialectCapabilities::empty(FYRE_DIALECT);
        for tag in self.elements.keys() {
            caps.supported_elements.insert(tag.clone());
        }
        for m in self.styles.supported_modifier_names() {
            caps.supported_modifiers.insert(m);
        }
        let style_reg = self.styles.clone();
        caps.with_signature_probe(move |stmt| style_reg.supports_probe(stmt))
    }

    #[must_use]
    pub fn element_count(&self) -> usize {
        self.elements.len()
    }

    fn ensure_mutable(&self, op: &str) -> Result<(), Box<FyreDiagnostic>> {
        if self.frozen {
            Err(Box::new(FyreDiagnostic::warning(
                diag_codes::TAG_CONTEXT,
                format!("Cannot call {op}() after FyreEngine::start(); DialectManifest is immutable at boot"),
            )))
        } else {
            Ok(())
        }
    }

    fn insert_element_spec(
        &mut self,
        spec: FyreElementDefinitionSpec,
        kind: RegisteredViewKind,
    ) -> Result<(), Box<FyreDiagnostic>> {
        validate_dialect_tag_name(&spec.tag_name).map_err(Box::new)?;
        let tag = spec.tag_name.clone();
        let lower = tag.to_ascii_lowercase();
        self.typo_index.entry(lower).or_insert_with(|| tag.clone());
        if !self.elements.contains_key(&tag) {
            self.element_order.push(tag.clone());
        }
        self.elements.insert(tag, RegisteredElement { spec, kind });
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn spec(
    tag: &str,
    attrs: &[&str],
    form_associated: bool,
    schema: FyreControlStateSchema,
    aria_role: &str,
    slots: &[&str],
    context_specific: bool,
    events: &[&str],
) -> FyreElementDefinitionSpec {
    FyreElementDefinitionSpec {
        tag_name: tag.to_owned(),
        observed_attributes: attrs.iter().copied().map(str::to_owned).collect(),
        form_associated,
        control_state_schema: schema,
        default_aria_role: aria_role.to_owned(),
        template_slots: slots.iter().copied().map(str::to_owned).collect(),
        context_specific_modifiers: context_specific,
        js_properties: Vec::new(),
        js_methods: Vec::new(),
        dispatched_events: events.iter().copied().map(str::to_owned).collect(),
    }
}

/// Complete catalog of 73 built-in exact PascalCase Iced elements (including `<Link>`, `<Title>`,
/// and virtualized `<LazyVStack>`).
#[must_use]
pub fn builtin_iced_element_specs() -> Vec<FyreElementDefinitionSpec> {
    use FyreControlStateSchema as S;
    vec![
        // Layout containers
        spec("Column", &["spacing", "padding", "align"], false, S::None, "", &[], false, &[]),
        spec("VStack", &["spacing", "padding", "align"], false, S::None, "", &[], false, &[]),
        spec("LazyVStack", &["spacing", "padding", "height", "itemHeight"], false, S::None, "list", &[], false, &["scroll"]),
        spec("Row", &["spacing", "padding", "align", "wrap"], false, S::None, "", &[], false, &[]),
        spec("HStack", &["spacing", "padding", "align", "wrap"], false, S::None, "", &[], false, &[]),
        spec("Stack", &["align"], false, S::None, "", &[], false, &[]),
        spec("ZStack", &["align"], false, S::None, "", &[], false, &[]),
        spec("Container", &["padding", "align", "width", "height"], false, S::None, "region", &[], false, &[]),
        spec("Card", &["title", "subtitle", "padding"], false, S::None, "region", &["header", "footer"], false, &[]),
        spec("GroupBox", &["label", "title"], false, S::None, "group", &["label"], false, &[]),
        spec("Section", &["header", "footer"], false, S::None, "region", &["header", "footer"], false, &[]),
        spec("Scrollable", &["direction", "id", "width", "height"], false, S::None, "", &[], false, &["scroll"]),
        spec("ScrollView", &["direction", "id", "width", "height"], false, S::None, "", &[], false, &["scroll"]),
        spec("List", &["selection", "options", "height", "itemHeight"], false, S::Selection, "list", &[], false, &["change", "scroll"]),
        spec("Grid", &["columns", "spacing", "aspectRatio"], false, S::None, "grid", &[], false, &[]),
        spec("Form", &["spacing"], false, S::None, "form", &[], false, &["submit"]),
        spec("DisclosureGroup", &["label", "isExpanded"], false, S::Checked, "group", &["label"], false, &["change"]),
        spec("TabView", &["selection"], false, S::Selection, "tablist", &[], false, &["change"]),
        spec("Tab", &["id", "label", "value"], false, S::None, "tab", &[], false, &["select"]),
        spec("NavigationStack", &["title"], false, S::None, "navigation", &[], false, &[]),
        spec("NavigationSplitView", &["sidebarWidth"], false, S::None, "navigation", &["sidebar", "detail"], false, &[]),
        spec("NavigationLink", &["destination", "href", "presentation"], false, S::None, "link", &[], false, &["click"]),
        spec("Modal", &["open", "title"], false, S::None, "dialog", &["content"], false, &["dismiss"]),
        spec("Dialog", &["open", "title", "message"], false, S::None, "dialog", &["actions"], false, &["confirm", "dismiss"]),
        spec("Tooltip", &["text", "position"], false, S::None, "tooltip", &["content"], false, &[]),
        spec("Space", &["width", "height", "axis"], false, S::None, "presentation", &[], false, &[]),
        spec("Spacer", &["width", "height", "axis"], false, S::None, "presentation", &[], false, &[]),
        spec("Rule", &["axis", "thickness"], false, S::None, "separator", &[], false, &[]),
        spec("Divider", &["axis", "thickness"], false, S::None, "separator", &[], false, &[]),
        // Typography & Text (VSS §11 context_specific_modifiers = true)
        spec("Text", &["context", "size", "color", "weight"], false, S::None, "", &[], true, &[]),
        spec("Heading", &["level", "size"], false, S::None, "heading", &[], true, &[]),
        spec("Title", &["level", "size"], false, S::None, "heading", &[], true, &[]),
        spec("Label", &["icon", "title"], false, S::None, "", &[], true, &[]),
        spec("Badge", &["variant", "tone"], false, S::None, "status", &[], true, &[]),
        spec("Markdown", &["source"], false, S::None, "", &[], true, &["linkClick"]),
        // Buttons & Interactive Actions
        spec("Button", &["action", "variant", "disabled"], false, S::None, "button", &["label"], false, &["click"]),
        spec("Link", &["destination", "href", "title"], false, S::None, "link", &[], false, &["click"]),
        spec("MouseArea", &["cursor"], false, S::None, "", &[], false, &["press", "hover"]),
        // Form Controls
        spec("Checkbox", &["label", "checked", "disabled"], true, S::Checked, "checkbox", &[], false, &["change"]),
        spec("Toggler", &["label", "isOn", "checked", "disabled"], true, S::Checked, "switch", &[], false, &["change"]),
        spec("Toggle", &["label", "isOn", "checked", "disabled"], true, S::Checked, "switch", &[], false, &["change"]),
        spec("Radio", &["label", "value", "selected", "checked", "group", "disabled"], true, S::Selection, "radio", &[], false, &["change"]),
        spec("Slider", &["value", "min", "max", "step", "in", "disabled"], true, S::Numeric, "slider", &[], false, &["input", "change"]),
        spec("VerticalSlider", &["value", "min", "max", "step", "in", "disabled"], true, S::Numeric, "slider", &[], false, &["input", "change"]),
        spec("Stepper", &["label", "value", "min", "max", "step", "in", "disabled"], true, S::Numeric, "spinbutton", &[], false, &["change"]),
        spec("PickList", &["options", "selection", "placeholder", "disabled"], true, S::Selection, "combobox", &[], false, &["change"]),
        spec("Picker", &["options", "selection", "placeholder", "disabled"], true, S::Selection, "combobox", &[], false, &["change"]),
        spec("ComboBox", &["options", "selection", "placeholder", "disabled"], true, S::Selection, "combobox", &[], false, &["change"]),
        spec("TextInput", &["value", "placeholder", "secure", "disabled", "autofocus"], true, S::Text, "textbox", &[], false, &["input", "submit"]),
        spec("TextField", &["value", "placeholder", "secure", "disabled", "autofocus"], true, S::Text, "textbox", &[], false, &["input", "submit"]),
        spec("SecureField", &["value", "placeholder", "disabled", "autofocus"], true, S::Text, "textbox", &[], false, &["input", "submit"]),
        spec("TextEditor", &["value", "placeholder", "disabled"], true, S::Text, "textbox", &[], false, &["input"]),
        // Indicators & Feedback
        spec("ProgressBar", &["value", "min", "max", "in"], false, S::Numeric, "progressbar", &[], false, &[]),
        spec("ProgressView", &["value", "min", "max", "label", "indeterminate"], false, S::Numeric, "progressbar", &[], false, &[]),
        spec("Gauge", &["value", "min", "max", "label", "unit"], false, S::Numeric, "meter", &[], false, &[]),
        // Graphics & Shapes (VSS §11 context_specific_modifiers = true)
        spec("Canvas", &["width", "height", "mode", "data"], false, S::None, "img", &[], true, &[]),
        spec("Rectangle", &["width", "height", "fill", "stroke"], false, S::None, "img", &[], true, &[]),
        spec("RoundedRectangle", &["width", "height", "cornerRadius", "fill", "stroke"], false, S::None, "img", &[], true, &[]),
        spec("Circle", &["diameter", "radius", "fill", "stroke"], false, S::None, "img", &[], true, &[]),
        spec("Capsule", &["width", "height", "fill", "stroke"], false, S::None, "img", &[], true, &[]),
        // Media & Fonts (VSS §11 context_specific_modifiers = true for Image/AsyncImage/Svg)
        spec("Image", &["src", "alt", "width", "height"], false, S::None, "img", &[], true, &[]),
        spec("AsyncImage", &["src", "alt", "width", "height"], false, S::None, "img", &["phase.empty", "phase.success", "phase.failure"], true, &["load", "error"]),
        spec("Svg", &["src", "data", "alt", "width", "height"], false, S::None, "img", &[], true, &[]),
        spec("FontFace", &["family", "src", "weight", "style", "display"], false, S::None, "none", &[], false, &["load", "error"]),
        spec("ContentUnavailableView", &["title", "description", "systemImage"], false, S::None, "status", &["actions"], false, &[]),
        // Advanced Iced Composable Widgets
        spec("KeyedColumn", &["spacing", "padding"], false, S::None, "list", &[], false, &[]),
        spec("PaneGrid", &["ratio"], false, S::None, "region", &[], false, &["resize"]),
        spec("Table", &["columns", "selection", "height", "rowHeight"], false, S::Selection, "table", &[], false, &["select", "scroll"]),
        spec("TableColumn", &["title", "width"], false, S::None, "columnheader", &[], false, &[]),
        spec("TableRow", &["value"], false, S::None, "row", &[], false, &[]),
        spec("TableCell", &[], false, S::None, "cell", &[], false, &[]),
        // Declarative Motion
        spec("PhaseAnimator", &["phases", "duration", "label"], false, S::None, "region", &[], false, &[]),
        spec("KeyframeAnimator", &["keyframes", "duration", "label"], false, S::None, "region", &[], false, &[]),
    ]
}
