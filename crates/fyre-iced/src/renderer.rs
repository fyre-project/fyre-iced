//! Pure composable Iced `Element<'a, FyreMessage>` tree renderer backed by `FyreNodeStore`
//! (or immutable `FyreNodeSnapshot`), composing genuine `iced::widget::*` widgets with:
//! - Strictly iterative tree traversal (safe at 2,000+ depth with zero premature truncation)
//! - Viewport row windowing (virtualization) for `<List>`, `<LazyVStack>`, and `<Table>`
//! - Complete 14-attribute WAI-ARIA metadata & live [`FyreAccessibilityTree`] synthesis
//! - Strictly unidirectional modifier & control events (zero client-side DOM writebacks)
//! - Live screen-space bounds via [`GeometryProbe`] into `GeometrySnapshot`

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use fyre_bridge::{
    FyreControlState, FyreDiagnostic, FyreNodeId, FyreNodeKind, FyreRect, FyreScrollMetrics,
    GeometrySnapshot, UrlContext, diag_codes, write_json_string,
};
use iced::advanced::layout;
use iced::advanced::renderer as adv_renderer;
use iced::advanced::widget::{Operation, Tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget};
use iced::widget::{
    button, canvas, checkbox, column, combo_box, container, grid, image, keyed_column, markdown,
    mouse_area, pane_grid, pick_list, progress_bar, radio, rich_text, row, rule, scrollable,
    slider, space, span, stack, svg, table, text, text_editor, text_input, toggler, tooltip,
    vertical_slider,
};
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Event, Font, Length, Padding, Point,
    Rectangle, Size, Theme, Vector, font, mouse, overlay,
};

use crate::media::{AsyncImagePhase, FyreImageLoader, intern_font_family};
use crate::message::{FyreLifecycleContext, FyreMessage};
use crate::registry::{CustomViewContext, FyreElementRegistry};
use crate::safe_attrs::{
    FyreAccessibilityNode, FyreAccessibilityTree, FyreAriaMetadata, SafeAttributes,
};
use crate::store::{FyreNode, FyreNodeExt, FyreNodeSnapshot, FyreNodeStore};
use crate::style::IcedComputedStyle;

/// Maximum `<TableColumn>` children supported before emitting `FYRE-VIEW-002` (`SPEC.md` §5.4).
pub const MAX_TABLE_COLUMNS: usize = 10;
/// Item count threshold above which `<List>`, `<LazyVStack>`, and `<Table>` enable viewport windowing.
pub const VIRTUALIZATION_THRESHOLD: usize = 64;
/// Default overscan row count rendered above and below the visible scroll viewport.
pub const DEFAULT_VIRTUAL_OVERSCAN: usize = 6;
/// Maximum nested Iced `Widget` wrapper depth before pure wrapper nodes collapse transparently
/// so Iced's recursive layout/draw/Drop never overflows small thread stacks on 2,000-deep trees.
const MAX_ICED_WIDGET_NESTING: usize = 64;

/// Computed viewport row window for a virtualized `<List>`, `<LazyVStack>`, or `<Table>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VirtualWindow {
    pub total_items: usize,
    pub start_index: usize,
    pub end_index: usize,
    pub rendered_items: usize,
    pub top_spacer_px: u32,
    pub bottom_spacer_px: u32,
}

/// Computes the visible row range `[start_index, end_index)` plus top/bottom spacer heights
/// for a virtualized vertical container (`<List>`, `<LazyVStack>`, `<Table>`).
#[must_use]
pub fn compute_virtual_window(
    total_items: usize,
    scroll_offset_y: f64,
    viewport_height: f64,
    estimated_item_height: f32,
    overscan: usize,
) -> VirtualWindow {
    if total_items == 0 {
        return VirtualWindow {
            total_items: 0,
            start_index: 0,
            end_index: 0,
            rendered_items: 0,
            top_spacer_px: 0,
            bottom_spacer_px: 0,
        };
    }
    if total_items <= VIRTUALIZATION_THRESHOLD {
        return VirtualWindow {
            total_items,
            start_index: 0,
            end_index: total_items,
            rendered_items: total_items,
            top_spacer_px: 0,
            bottom_spacer_px: 0,
        };
    }
    let item_h = if estimated_item_height.is_finite() && estimated_item_height >= 16.0 {
        f64::from(estimated_item_height)
    } else {
        40.0
    };
    let vp_h = if viewport_height.is_finite() && viewport_height > 0.0 {
        viewport_height
    } else {
        600.0
    };
    let off_y = if scroll_offset_y.is_finite() && scroll_offset_y > 0.0 {
        scroll_offset_y
    } else {
        0.0
    };

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let first_visible = (off_y / item_h).floor().max(0.0) as usize;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let visible_count = (vp_h / item_h).ceil().max(1.0) as usize;

    let start_index = first_visible.saturating_sub(overscan).min(total_items);
    let end_index = first_visible
        .saturating_add(visible_count)
        .saturating_add(overscan)
        .min(total_items);
    let rendered_items = end_index.saturating_sub(start_index);

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
    let top_spacer_px =
        ((start_index as f64) * item_h).round().clamp(0.0, f64::from(u32::MAX)) as u32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
    let bottom_spacer_px = ((total_items.saturating_sub(end_index) as f64) * item_h)
        .round()
        .clamp(0.0, f64::from(u32::MAX)) as u32;

    VirtualWindow {
        total_items,
        start_index,
        end_index,
        rendered_items,
        top_spacer_px,
        bottom_spacer_px,
    }
}

/// Complete output of a [`render_tree_detailed`] pass: Iced element, structured diagnostics,
/// live 14-attribute [`FyreAccessibilityTree`], and viewport virtualization stats.
pub struct RenderOutput<'a> {
    pub element: Element<'a, FyreMessage>,
    pub diagnostics: Vec<FyreDiagnostic>,
    pub accessibility: FyreAccessibilityTree,
    pub virtual_windows: HashMap<FyreNodeId, VirtualWindow>,
}

/// Stateful backing caches for Iced widgets requiring `'a` borrowed state across frames
/// (`text_editor::Content`, `combo_box::State<String>`, `pane_grid::State<usize>`, `markdown::Item`,
/// cached `svg::Handle`, `canvas::Cache`, and live scroll metrics for row virtualization).
#[derive(Debug, Default)]
pub struct FyreRenderState {
    pub text_editors: HashMap<FyreNodeId, (u64, text_editor::Content)>,
    pub combo_boxes: HashMap<FyreNodeId, (Vec<String>, combo_box::State<String>)>,
    pub pane_grids: HashMap<FyreNodeId, pane_grid::State<usize>>,
    pub markdown_items: HashMap<FyreNodeId, (u64, Vec<markdown::Item>)>,
    pub svg_handles: HashMap<FyreNodeId, (u64, svg::Handle)>,
    pub canvas_caches: HashMap<FyreNodeId, (u64, canvas::Cache)>,
    pub scroll_metrics: HashMap<FyreNodeId, FyreScrollMetrics>,
    animated_canvas_ids: Vec<FyreNodeId>,
    pub has_active_animations: bool,
    pub animation_tick: u64,
    pub animation_phase: usize,
    pub reduced_motion: bool,
    pub dark_theme: bool,
}

impl FyreRenderState {
    #[must_use]
    pub fn new() -> Self {
        Self { dark_theme: true, ..Self::default() }
    }

    /// Synchronizes borrowed Iced widget states with the current [`FyreNodeStore`] before `view()`.
    pub fn sync_from_store(&mut self, store: &FyreNodeStore) {
        let mut active_ids = Vec::new();
        self.animated_canvas_ids.clear();
        self.has_active_animations = false;

        for id in store.pre_order_ids() {
            let Some(node) = store.node(id) else {
                continue;
            };
            let node_rev = store.node_revision(id);
            active_ids.push(id);
            match node.tag.as_str() {
                "TextEditor" => {
                    let val = store.display_text_for(id);
                    match self.text_editors.get_mut(&id) {
                        Some((rev, content)) => {
                            // Never recreate Content on revision echo — only when external text
                            // actually differs from the live editor buffer (preserves cursor!).
                            if content.text() != val {
                                *content = text_editor::Content::with_text(val);
                            }
                            *rev = node_rev;
                        }
                        None => {
                            self.text_editors
                                .insert(id, (node_rev, text_editor::Content::with_text(val)));
                        }
                    }
                }
                "ComboBox" => {
                    let opts = parse_options_list(node, store);
                    let needs_sync = self
                        .combo_boxes
                        .get(&id)
                        .is_none_or(|(cached_opts, _)| *cached_opts != opts);
                    if needs_sync {
                        self.combo_boxes.insert(id, (opts.clone(), combo_box::State::new(opts)));
                    }
                }
                "PaneGrid" => {
                    let desired_panes = node
                        .child_ids
                        .iter()
                        .filter(|&&cid| {
                            store.node(cid).is_some_and(|c| {
                                c.attr("template").is_none()
                                    && !(c.kind == FyreNodeKind::Text && c.text.trim().is_empty())
                            })
                        })
                        .count()
                        .clamp(2, 4);
                    self.pane_grids.entry(id).or_insert_with(|| {
                        let (mut st, mut last) = pane_grid::State::new(0usize);
                        for idx in 1..desired_panes {
                            let axis = if idx % 2 == 1 {
                                pane_grid::Axis::Vertical
                            } else {
                                pane_grid::Axis::Horizontal
                            };
                            if let Some((new_pane, _)) = st.split(axis, last, idx) {
                                last = new_pane;
                            }
                        }
                        st
                    });
                }
                "Markdown" => {
                    let needs_sync = self
                        .markdown_items
                        .get(&id)
                        .is_none_or(|(rev, _)| *rev != node_rev);
                    if needs_sync {
                        let src = node
                            .attr("source")
                            .map(str::to_owned)
                            .unwrap_or_else(|| store.text_content(id));
                        let items: Vec<markdown::Item> = markdown::parse(&src).collect();
                        self.markdown_items.insert(id, (node_rev, items));
                    }
                }
                "Svg" => {
                    let needs_sync = self
                        .svg_handles
                        .get(&id)
                        .is_none_or(|(rev, _)| *rev != node_rev);
                    if needs_sync {
                        let svg_bytes: Option<Vec<u8>> = node
                            .attr("data")
                            .map(|s| s.as_bytes().to_vec())
                            .or_else(|| {
                                let text_body = store.text_content(id);
                                text_body
                                    .trim()
                                    .starts_with("<svg")
                                    .then(|| text_body.into_bytes())
                            });
                        if let Some(bytes) = svg_bytes {
                            self.svg_handles
                                .insert(id, (node_rev, svg::Handle::from_memory(bytes)));
                        } else {
                            self.svg_handles.remove(&id);
                        }
                    }
                }
                "Canvas" | "Rectangle" | "RoundedRectangle" | "Circle" | "Capsule" => {
                    let is_animated_chart =
                        node.tag == "Canvas" && node.attr("mode") == Some("chart");
                    if is_animated_chart {
                        self.has_active_animations = true;
                        self.animated_canvas_ids.push(id);
                    }
                    match self.canvas_caches.get_mut(&id) {
                        Some((rev, cache)) => {
                            if *rev != node_rev {
                                cache.clear();
                                *rev = node_rev;
                            }
                        }
                        None => {
                            self.canvas_caches.insert(id, (node_rev, canvas::Cache::new()));
                        }
                    }
                }
                "PhaseAnimator" | "KeyframeAnimator" => {
                    self.has_active_animations = true;
                }
                "ProgressView" | "ProgressBar" => {
                    if SafeAttributes::presence_bool(&node.attributes, "indeterminate") {
                        self.has_active_animations = true;
                    }
                }
                _ => {}
            }
        }
        self.text_editors.retain(|id, _| active_ids.contains(id));
        self.combo_boxes.retain(|id, _| active_ids.contains(id));
        self.pane_grids.retain(|id, _| active_ids.contains(id));
        self.markdown_items.retain(|id, _| active_ids.contains(id));
        self.svg_handles.retain(|id, _| active_ids.contains(id));
        self.canvas_caches.retain(|id, _| active_ids.contains(id));
        self.scroll_metrics.retain(|id, _| active_ids.contains(id));
    }

    /// Advances smooth 30 FPS animation state when `reduced_motion == false`.
    pub fn advance_animation_phase(&mut self) {
        if !self.reduced_motion {
            self.animation_tick = self.animation_tick.wrapping_add(1);
            if self.animation_tick.is_multiple_of(30) {
                self.animation_phase = self.animation_phase.wrapping_add(1);
            }
            for id in &self.animated_canvas_ids {
                if let Some((_, cache)) = self.canvas_caches.get(id) {
                    cache.clear();
                }
            }
        }
    }

    /// Manually advances animation phase immediately by one discrete step (for "Advance Phase Tick").
    pub fn step_animation_phase(&mut self) {
        if !self.reduced_motion {
            self.animation_phase = self.animation_phase.wrapping_add(1);
            self.animation_tick = self.animation_tick.wrapping_add(30);
            for id in &self.animated_canvas_ids {
                if let Some((_, cache)) = self.canvas_caches.get(id) {
                    cache.clear();
                }
            }
        }
    }

    /// Clears all cached canvas geometry (e.g., on dark/light theme change).
    pub fn clear_canvas_caches(&mut self) {
        for (_, cache) in self.canvas_caches.values() {
            cache.clear();
        }
    }
}

/// Determines whether a `<Radio>` node is currently selected without ever treating
/// `crane-mock`'s `value`-fallback `Selection` as "every radio is selected".
#[must_use]
pub fn is_radio_selected(node: &FyreNode) -> bool {
    let value = node.attr("value").unwrap_or("option");
    match node.control_state.as_ref() {
        Some(FyreControlState::Checked(b)) => *b,
        Some(FyreControlState::Selection(items)) => {
            if node.attr("checked").is_some() {
                return SafeAttributes::presence_bool(&node.attributes, "checked");
            }
            if let Some(sel_attr) = node.attr("selected") {
                return sel_attr == value || sel_attr.eq_ignore_ascii_case("true");
            }
            if node.attr("selection").is_some() {
                return items.iter().any(|s| s == value);
            }
            // Without an explicit `checked`, `selected`, or `selection` attribute, crane-mock's
            // `value`-fallback puts `[value]` into Selection for every radio button in the group.
            if items.len() == 1 && items[0] == value {
                return false;
            }
            items.iter().any(|s| s == value)
        }
        _ => {
            if node.attr("checked").is_some() {
                SafeAttributes::presence_bool(&node.attributes, "checked")
            } else if let Some(sel) = node.attr("selected").or_else(|| node.attr("selection")) {
                sel == value || sel.eq_ignore_ascii_case("true")
            } else {
                false
            }
        }
    }
}

/// Deterministic widget [`iced::widget::Id`] for focus & programmatic scroll.
#[must_use]
pub fn widget_id_for_node(node_id: FyreNodeId) -> iced::widget::Id {
    iced::widget::Id::from(format!("fyre-node-{}", node_id.0))
}

/// Read-only abstraction unifying live [`FyreNodeStore`] and immutable [`FyreNodeSnapshot`].
pub trait NodeTreeView {
    fn root_id(&self) -> Option<FyreNodeId>;
    fn node(&self, id: FyreNodeId) -> Option<&FyreNode>;
    fn text_content(&self, id: FyreNodeId) -> String;
    fn find_slot_child(&self, parent_id: FyreNodeId, slot_name: &str) -> Option<FyreNodeId>;
    fn find_by_attr_id(&self, attr_id: &str) -> Option<FyreNodeId>;
    fn display_text_for(&self, id: FyreNodeId) -> &str;
}

impl NodeTreeView for FyreNodeStore {
    fn root_id(&self) -> Option<FyreNodeId> {
        self.root_id()
    }
    fn node(&self, id: FyreNodeId) -> Option<&FyreNode> {
        self.node(id)
    }
    fn text_content(&self, id: FyreNodeId) -> String {
        self.text_content(id)
    }
    fn find_slot_child(&self, parent_id: FyreNodeId, slot_name: &str) -> Option<FyreNodeId> {
        self.find_slot_child(parent_id, slot_name)
    }
    fn find_by_attr_id(&self, attr_id: &str) -> Option<FyreNodeId> {
        self.find_by_attr_id(attr_id)
    }
    fn display_text_for(&self, id: FyreNodeId) -> &str {
        self.display_text_for(id)
    }
}

impl NodeTreeView for FyreNodeSnapshot {
    fn root_id(&self) -> Option<FyreNodeId> {
        self.root_id
    }
    fn node(&self, id: FyreNodeId) -> Option<&FyreNode> {
        self.node(id)
    }
    fn text_content(&self, id: FyreNodeId) -> String {
        self.text_content(id)
    }
    fn find_slot_child(&self, parent_id: FyreNodeId, slot_name: &str) -> Option<FyreNodeId> {
        let parent = self.node(parent_id)?;
        parent.child_ids.iter().copied().find(|&cid| {
            self.node(cid)
                .is_some_and(|c| c.kind == FyreNodeKind::Element && c.attr("template") == Some(slot_name))
        })
    }
    fn find_by_attr_id(&self, attr_id: &str) -> Option<FyreNodeId> {
        let root = self.root_id?;
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let Some(node) = self.node(id) else {
                continue;
            };
            if node.kind == FyreNodeKind::Element && node.attr("id") == Some(attr_id) {
                return Some(id);
            }
            for &cid in node.child_ids.iter().rev() {
                stack.push(cid);
            }
        }
        None
    }
    fn display_text_for(&self, id: FyreNodeId) -> &str {
        self.node(id)
            .and_then(|n| {
                n.control_state
                    .as_ref()
                    .and_then(FyreControlState::as_text)
                    .or_else(|| n.attr("value"))
            })
            .unwrap_or("")
    }
}

/// Rendering context bundling registries, image loader, geometry snapshot, accessibility tree,
/// virtualization metrics, and diagnostics collector.
pub struct RenderEnv<'a, T: NodeTreeView> {
    pub tree: &'a T,
    pub registry: &'a FyreElementRegistry,
    pub state: &'a FyreRenderState,
    pub images: &'a FyreImageLoader,
    pub geometry: Arc<GeometrySnapshot>,
    pub is_frozen_snapshot: bool,
    pub is_lifecycle_template: bool,
    pub lifecycle_context: Option<&'a FyreLifecycleContext>,
    pub diagnostics: Mutex<Vec<FyreDiagnostic>>,
    pub accessibility: Mutex<FyreAccessibilityTree>,
    pub virtual_windows: Mutex<HashMap<FyreNodeId, VirtualWindow>>,
    pub z_counter: Mutex<i64>,
}

impl<'a, T: NodeTreeView> RenderEnv<'a, T> {
    fn push_diag(&self, diag: FyreDiagnostic) {
        if let Ok(mut list) = self.diagnostics.lock() {
            list.push(diag);
        }
    }

    fn push_diags(&self, diags: Vec<FyreDiagnostic>) {
        if !diags.is_empty()
            && let Ok(mut list) = self.diagnostics.lock()
        {
            list.extend(diags);
        }
    }

    fn record_virtual_window(&self, node_id: FyreNodeId, window: VirtualWindow) {
        if let Ok(mut map) = self.virtual_windows.lock() {
            map.insert(node_id, window);
        }
    }

    fn record_aria_node(&self, entry: FyreAccessibilityNode) {
        if let Ok(mut tree) = self.accessibility.lock() {
            tree.record(entry);
        }
    }

    fn record_aria_hidden(&self, node_id: FyreNodeId) {
        if let Ok(mut tree) = self.accessibility.lock() {
            tree.record_hidden(node_id);
        }
    }

    fn next_z(&self) -> i64 {
        if let Ok(mut z) = self.z_counter.lock() {
            *z += 1;
            *z
        } else {
            1
        }
    }

    fn scroll_metrics_for(&self, node_id: FyreNodeId) -> FyreScrollMetrics {
        if let Some(&m) = self.state.scroll_metrics.get(&node_id) {
            return m;
        }
        self.geometry.scroll_metrics(node_id).unwrap_or_default()
    }
}

/// Options controlling a [`render_tree`] pass (live vs. frozen snapshot, lifecycle templates).
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderOptions<'a> {
    pub is_frozen_snapshot: bool,
    pub is_lifecycle_template: bool,
    pub lifecycle_context: Option<&'a FyreLifecycleContext>,
}

/// Renders an entire VML document tree (live or frozen snapshot) into a composable Iced
/// [`Element<'a, FyreMessage>`] and returns any structured `FYRE-*` diagnostics produced.
pub fn render_tree<'a, T: NodeTreeView>(
    tree: &'a T,
    registry: &'a FyreElementRegistry,
    state: &'a FyreRenderState,
    images: &'a FyreImageLoader,
    geometry: Arc<GeometrySnapshot>,
    options: RenderOptions<'a>,
) -> (Element<'a, FyreMessage>, Vec<FyreDiagnostic>) {
    let out = render_tree_detailed(tree, registry, state, images, geometry, options);
    (out.element, out.diagnostics)
}

/// Renders an entire VML document tree iteratively (safe at 2,000+ depth), returning the
/// composable Iced [`Element`], structured diagnostics, full 14-attribute
/// [`FyreAccessibilityTree`], and viewport [`VirtualWindow`] telemetry.
pub fn render_tree_detailed<'a, T: NodeTreeView>(
    tree: &'a T,
    registry: &'a FyreElementRegistry,
    state: &'a FyreRenderState,
    images: &'a FyreImageLoader,
    geometry: Arc<GeometrySnapshot>,
    options: RenderOptions<'a>,
) -> RenderOutput<'a> {
    let env = RenderEnv {
        tree,
        registry,
        state,
        images,
        geometry,
        is_frozen_snapshot: options.is_frozen_snapshot,
        is_lifecycle_template: options.is_lifecycle_template,
        lifecycle_context: options.lifecycle_context,
        diagnostics: Mutex::new(Vec::new()),
        accessibility: Mutex::new(FyreAccessibilityTree::new()),
        virtual_windows: Mutex::new(HashMap::new()),
        z_counter: Mutex::new(0),
    };
    let element = match tree.root_id() {
        Some(root_id) => render_node_iterative(&env, root_id),
        None => container(text("Empty Fyre document").size(14)).padding(16).into(),
    };
    RenderOutput {
        element,
        diagnostics: env.diagnostics.into_inner().unwrap_or_default(),
        accessibility: env.accessibility.into_inner().unwrap_or_default(),
        virtual_windows: env.virtual_windows.into_inner().unwrap_or_default(),
    }
}

// ============================================================================
// Strictly Iterative Post-Order Render Machine (2,000+ Depth Safe!)
// ============================================================================

#[derive(Debug, Clone, Copy, Default)]
struct ModifierSlotFlags {
    has_overlay: bool,
    has_sheet: bool,
    has_cover: bool,
}

enum BuiltinPlan {
    Leaf,
    VisibleChildren { count: usize },
    VirtualizedChildren { window: VirtualWindow, item_count: usize },
    KeyedChildren { ids: Vec<FyreNodeId> },
    CardSlots { has_header: bool, body_count: usize, has_footer: bool },
    SplitView { has_sidebar: bool, has_detail: bool, fallback_count: usize },
    TabView { tab_entries: Vec<(String, String)>, active_key: String, active_child_count: usize },
    AsyncImage { phase: AsyncImagePhase, has_slot: bool },
    ContentUnavailable { has_actions: bool },
    PaneGrid { pane_titles: Vec<String>, child_count: usize },
}

enum RenderTask<'a> {
    Enter {
        node_id: FyreNodeId,
        depth: usize,
        aria_hidden_ancestor: bool,
    },
    FinishFragment {
        child_count: usize,
        depth: usize,
    },
    FinishEnvelope {
        node: &'a FyreNode,
        computed: IcedComputedStyle,
        child_count: usize,
        slots: ModifierSlotFlags,
        depth: usize,
    },
    FinishUnregistered {
        child_count: usize,
        depth: usize,
    },
    FinishCustom {
        node: &'a FyreNode,
        computed: IcedComputedStyle,
        aria: FyreAriaMetadata,
        child_count: usize,
        slots: ModifierSlotFlags,
        depth: usize,
        aria_hidden_effective: bool,
    },
    FinishBuiltin {
        node: &'a FyreNode,
        computed: IcedComputedStyle,
        aria: FyreAriaMetadata,
        plan: BuiltinPlan,
        slots: ModifierSlotFlags,
        depth: usize,
        aria_hidden_effective: bool,
    },
}

fn collect_visible_child_ids<T: NodeTreeView>(tree: &T, node: &FyreNode) -> Vec<FyreNodeId> {
    let mut out = Vec::new();
    for &cid in &node.child_ids {
        let Some(child) = tree.node(cid) else {
            continue;
        };
        if child.kind == FyreNodeKind::Element && child.attr("template").is_some() {
            continue;
        }
        if child.kind == FyreNodeKind::Text && child.text.trim().is_empty() {
            continue;
        }
        out.push(cid);
    }
    out
}

fn push_modifier_slots<'a, T: NodeTreeView>(
    env: &RenderEnv<'a, T>,
    node: &'a FyreNode,
    computed: &IcedComputedStyle,
    depth: usize,
    aria_hidden: bool,
    slot_ids_out: &mut Vec<FyreNodeId>,
) -> ModifierSlotFlags {
    let mut flags = ModifierSlotFlags::default();

    if let Some(ref slot_name) = computed.overlay_slot {
        if let Some(slot_id) = env.tree.find_slot_child(node.id, slot_name) {
            flags.has_overlay = true;
            slot_ids_out.push(slot_id);
        } else {
            env.push_diag(
                FyreDiagnostic::warning(
                    diag_codes::TAG_CONTEXT,
                    format!(
                        "Modifier overlay(:{slot_name}) referenced missing template=\"{slot_name}\" child on <{}>",
                        node.tag
                    ),
                )
                .with_node(node.id),
            );
        }
    }

    if let Some((presented, ref slot_opt)) = computed.sheet_presentation
        && presented
    {
        let slot_name = slot_opt.as_deref().unwrap_or("sheet");
        if let Some(slot_id) = env.tree.find_slot_child(node.id, slot_name) {
            flags.has_sheet = true;
            slot_ids_out.push(slot_id);
        } else {
            env.push_diag(
                FyreDiagnostic::warning(
                    diag_codes::TAG_CONTEXT,
                    format!(
                        "Modifier sheet(..., :{slot_name}) referenced missing template=\"{slot_name}\" child on <{}>",
                        node.tag
                    ),
                )
                .with_node(node.id),
            );
        }
    }

    if let Some((presented, ref slot_opt)) = computed.full_screen_cover_presentation
        && presented
    {
        let slot_name = slot_opt.as_deref().unwrap_or("cover");
        if let Some(slot_id) = env.tree.find_slot_child(node.id, slot_name) {
            flags.has_cover = true;
            slot_ids_out.push(slot_id);
        } else {
            env.push_diag(
                FyreDiagnostic::warning(
                    diag_codes::TAG_CONTEXT,
                    format!(
                        "Modifier full_screen_cover(..., :{slot_name}) referenced missing template=\"{slot_name}\" child on <{}>",
                        node.tag
                    ),
                )
                .with_node(node.id),
            );
        }
    }

    let _ = (depth, aria_hidden);
    flags
}

type ModifierSlotElements<'a> = (
    Option<Element<'a, FyreMessage>>,
    Option<Element<'a, FyreMessage>>,
    Option<Element<'a, FyreMessage>>,
);

fn pop_modifier_slots<'a>(
    results: &mut Vec<Element<'a, FyreMessage>>,
    flags: ModifierSlotFlags,
) -> ModifierSlotElements<'a> {
    // Popped in reverse push order: cover, sheet, overlay.
    let cover = flags.has_cover.then(|| results.pop().unwrap_or_else(|| space().into()));
    let sheet = flags.has_sheet.then(|| results.pop().unwrap_or_else(|| space().into()));
    let overlay = flags.has_overlay.then(|| results.pop().unwrap_or_else(|| space().into()));
    (overlay, sheet, cover)
}

#[allow(clippy::too_many_lines)]
fn render_node_iterative<'a, T: NodeTreeView>(
    env: &RenderEnv<'a, T>,
    root_id: FyreNodeId,
) -> Element<'a, FyreMessage> {
    let mut work: Vec<RenderTask<'a>> = vec![RenderTask::Enter {
        node_id: root_id,
        depth: 0,
        aria_hidden_ancestor: false,
    }];
    let mut results: Vec<Element<'a, FyreMessage>> = Vec::new();

    while let Some(task) = work.pop() {
        match task {
            RenderTask::Enter { node_id, depth, aria_hidden_ancestor } => {
                let Some(node) = env.tree.node(node_id) else {
                    results.push(space().into());
                    continue;
                };

                match node.kind {
                    FyreNodeKind::Text => {
                        let trimmed = node.text.trim();
                        if trimmed.is_empty() {
                            results.push(space().into());
                        } else {
                            results.push(text(trimmed.to_owned()).size(14).into());
                        }
                    }
                    FyreNodeKind::Fragment => {
                        let child_ids = collect_visible_child_ids(env.tree, node);
                        work.push(RenderTask::FinishFragment {
                            child_count: child_ids.len(),
                            depth,
                        });
                        for cid in child_ids.into_iter().rev() {
                            work.push(RenderTask::Enter {
                                node_id: cid,
                                depth: depth + 1,
                                aria_hidden_ancestor,
                            });
                        }
                    }
                    FyreNodeKind::Element => {
                        let tag = node.tag.as_str();

                        // Document envelope wrapper (`<body>`, `<vml>`, `<Group>`).
                        if tag == "body" || tag == "vml" || tag == "Group" {
                            let mut style_diags = Vec::new();
                            let computed = env.registry.style_registry().resolve_node_style(
                                tag,
                                node.id,
                                &node.attributes,
                                &node.resolved_styles,
                                &mut style_diags,
                            );
                            env.push_diags(style_diags);
                            let child_ids = collect_visible_child_ids(env.tree, node);
                            let mut slot_ids = Vec::new();
                            let slots = push_modifier_slots(
                                env,
                                node,
                                &computed,
                                depth,
                                aria_hidden_ancestor,
                                &mut slot_ids,
                            );
                            work.push(RenderTask::FinishEnvelope {
                                node,
                                computed,
                                child_count: child_ids.len(),
                                slots,
                                depth,
                            });
                            for sid in slot_ids.into_iter().rev() {
                                work.push(RenderTask::Enter {
                                    node_id: sid,
                                    depth: depth + 1,
                                    aria_hidden_ancestor,
                                });
                            }
                            for cid in child_ids.into_iter().rev() {
                                work.push(RenderTask::Enter {
                                    node_id: cid,
                                    depth: depth + 1,
                                    aria_hidden_ancestor,
                                });
                            }
                            continue;
                        }

                        // 1. Exact case-sensitive tag lookup (`FYRE-TAG-001` & `FYRE-TAG-002`).
                        let Some(spec) = env.registry.lookup(tag) else {
                            if let Some(canonical) = env.registry.suggest(tag) {
                                env.push_diag(
                                    FyreDiagnostic::warning(
                                        diag_codes::TAG_CASING,
                                        format!(
                                            "Unregistered tag <{tag}>; tags are exact-case PascalCase"
                                        ),
                                    )
                                    .with_node(node.id)
                                    .with_hint(format!("Did you mean <{canonical}>?")),
                                );
                            } else {
                                env.push_diag(
                                    FyreDiagnostic::warning(
                                        diag_codes::TAG_UNKNOWN,
                                        format!(
                                            "Unregistered VML element <{tag}>; rendering children transparently"
                                        ),
                                    )
                                    .with_node(node.id),
                                );
                            }
                            let child_ids = collect_visible_child_ids(env.tree, node);
                            work.push(RenderTask::FinishUnregistered {
                                child_count: child_ids.len(),
                                depth,
                            });
                            for cid in child_ids.into_iter().rev() {
                                work.push(RenderTask::Enter {
                                    node_id: cid,
                                    depth: depth + 1,
                                    aria_hidden_ancestor,
                                });
                            }
                            continue;
                        };

                        // 2. Resolve native Iced modifiers & VSS §11 context partitioning.
                        let mut diags = Vec::new();
                        let computed = env.registry.style_registry().resolve_node_style(
                            tag,
                            node.id,
                            &node.attributes,
                            &node.resolved_styles,
                            &mut diags,
                        );

                        // 3. Parse all 14 standard WAI-ARIA attributes (`role` + 13 `aria-*`).
                        let mut aria = FyreAriaMetadata::from_attributes(
                            &node.attributes,
                            Some(spec.default_aria_role.as_str()),
                            node.id,
                            &mut diags,
                        );
                        // Resolve `aria-describedby` reference into `description` when absent.
                        if aria.description.is_none()
                            && let Some(ref_id) = node.attr("aria-describedby")
                            && let Some(target_nid) = env.tree.find_by_attr_id(ref_id.trim())
                        {
                            let desc_txt = env.tree.text_content(target_nid);
                            let trimmed = desc_txt.trim();
                            if !trimmed.is_empty() {
                                aria.description = Some(trimmed.to_owned());
                            }
                        }
                        env.push_diags(diags);

                        let aria_hidden_effective = aria_hidden_ancestor || aria.hidden;
                        if aria_hidden_effective {
                            env.record_aria_hidden(node.id);
                        }

                        if computed.hidden || SafeAttributes::presence_bool(&node.attributes, "hidden") {
                            results.push(space().into());
                            continue;
                        }

                        // 4. Custom or throwing custom view builder (`FYRE-VIEW-001` fault isolation).
                        if env.registry.is_custom_view(tag) {
                            let child_ids = collect_visible_child_ids(env.tree, node);
                            let mut slot_ids = Vec::new();
                            let slots = push_modifier_slots(
                                env,
                                node,
                                &computed,
                                depth,
                                aria_hidden_effective,
                                &mut slot_ids,
                            );
                            work.push(RenderTask::FinishCustom {
                                node,
                                computed,
                                aria,
                                child_count: child_ids.len(),
                                slots,
                                depth,
                                aria_hidden_effective,
                            });
                            for sid in slot_ids.into_iter().rev() {
                                work.push(RenderTask::Enter {
                                    node_id: sid,
                                    depth: depth + 1,
                                    aria_hidden_ancestor: aria_hidden_effective,
                                });
                            }
                            for cid in child_ids.into_iter().rev() {
                                work.push(RenderTask::Enter {
                                    node_id: cid,
                                    depth: depth + 1,
                                    aria_hidden_ancestor: aria_hidden_effective,
                                });
                            }
                            continue;
                        }

                        // 5. Built-in widget planning (determining which child nodes to visit).
                        let (plan, child_ids) =
                            plan_builtin_children(env, node, &computed, depth);
                        let mut slot_ids = Vec::new();
                        let slots = push_modifier_slots(
                            env,
                            node,
                            &computed,
                            depth,
                            aria_hidden_effective,
                            &mut slot_ids,
                        );
                        work.push(RenderTask::FinishBuiltin {
                            node,
                            computed,
                            aria,
                            plan,
                            slots,
                            depth,
                            aria_hidden_effective,
                        });
                        for sid in slot_ids.into_iter().rev() {
                            work.push(RenderTask::Enter {
                                node_id: sid,
                                depth: depth + 1,
                                aria_hidden_ancestor: aria_hidden_effective,
                            });
                        }
                        for cid in child_ids.into_iter().rev() {
                            work.push(RenderTask::Enter {
                                node_id: cid,
                                depth: depth + 1,
                                aria_hidden_ancestor: aria_hidden_effective,
                            });
                        }
                    }
                }
            }

            RenderTask::FinishFragment { child_count, depth } => {
                let kids = split_last(&mut results, child_count);
                let el: Element<'a, FyreMessage> = if depth >= MAX_ICED_WIDGET_NESTING
                    && kids.len() == 1
                {
                    kids.into_iter().next().expect("len == 1")
                } else {
                    column(kids).spacing(8).width(Length::Fill).into()
                };
                results.push(el);
            }

            RenderTask::FinishEnvelope { node, computed, child_count, slots, depth } => {
                let (overlay_el, sheet_el, cover_el) = pop_modifier_slots(&mut results, slots);
                let kids = split_last(&mut results, child_count);
                if depth >= MAX_ICED_WIDGET_NESTING && kids.len() == 1 {
                    results.push(kids.into_iter().next().expect("len == 1"));
                    continue;
                }
                let spacing = computed.spacing.unwrap_or(10.0);
                let el: Element<'a, FyreMessage> =
                    column(kids).spacing(spacing).width(Length::Fill).into();
                results.push(wrap_with_style_and_probe(
                    env,
                    node,
                    &computed,
                    None,
                    ConsumedBoxStyle::default(),
                    el,
                    None,
                    overlay_el,
                    sheet_el,
                    cover_el,
                    depth,
                ));
            }

            RenderTask::FinishUnregistered { child_count, depth } => {
                let kids = split_last(&mut results, child_count);
                let el: Element<'a, FyreMessage> = if depth >= MAX_ICED_WIDGET_NESTING
                    && kids.len() == 1
                {
                    kids.into_iter().next().expect("len == 1")
                } else {
                    column(kids).spacing(6).into()
                };
                results.push(el);
            }

            RenderTask::FinishCustom {
                node,
                computed,
                aria,
                child_count,
                slots,
                depth,
                aria_hidden_effective,
            } => {
                let (overlay_el, sheet_el, cover_el) = pop_modifier_slots(&mut results, slots);
                let kids = split_last(&mut results, child_count);
                let text_content = env.tree.text_content(node.id);
                let is_disabled =
                    node.is_disabled() || computed.disabled || aria.disabled == Some(true);
                if !aria_hidden_effective {
                    record_accessibility_entry(
                        env,
                        node,
                        &aria,
                        is_disabled,
                        Some(text_content.as_str()),
                    );
                }
                let ctx = CustomViewContext {
                    node,
                    style: computed.clone(),
                    text_content: text_content.clone(),
                    children: kids,
                    is_frozen_snapshot: env.is_frozen_snapshot,
                };
                let inner = match env.registry.render_custom_view(&node.tag, ctx) {
                    Some(Ok(el)) => el,
                    Some(Err(fault)) => {
                        env.push_diag(fault);
                        container(
                            text(format!("[Isolated fault in <{}>]", node.tag))
                                .size(12)
                                .color(Color::from_rgb8(248, 113, 113)),
                        )
                        .padding(6)
                        .into()
                    }
                    None => space().into(),
                };
                results.push(wrap_with_style_and_probe(
                    env,
                    node,
                    &computed,
                    Some(&aria),
                    ConsumedBoxStyle::default(),
                    inner,
                    Some(text_content),
                    overlay_el,
                    sheet_el,
                    cover_el,
                    depth,
                ));
            }

            RenderTask::FinishBuiltin {
                node,
                computed,
                aria,
                plan,
                slots,
                depth,
                aria_hidden_effective,
            } => {
                let (overlay_el, sheet_el, cover_el) = pop_modifier_slots(&mut results, slots);
                let is_disabled =
                    node.is_disabled() || computed.disabled || aria.disabled == Some(true);

                // Safe deep-nesting transparent collapse: prevents Iced's recursive layout/draw/Drop
                // from overflowing thread stacks on 2,000-deep container chains without truncating
                // any descendant or skipping any diagnostics/accessibility metadata!
                if depth >= MAX_ICED_WIDGET_NESTING
                    && matches!(
                        node.tag.as_str(),
                        "Column" | "VStack" | "Row" | "HStack" | "Stack" | "ZStack" | "Container"
                    )
                    && let BuiltinPlan::VisibleChildren { count: 1 } = plan
                {
                    if !aria_hidden_effective {
                        record_accessibility_entry(env, node, &aria, is_disabled, None);
                    }
                    let single = split_last(&mut results, 1).into_iter().next().expect("len == 1");
                    results.push(single);
                    continue;
                }

                let (inner, rendered_text, consumed) = build_builtin_widget(
                    env,
                    node,
                    &computed,
                    &aria,
                    plan,
                    &mut results,
                    is_disabled,
                );
                if !aria_hidden_effective {
                    record_accessibility_entry(
                        env,
                        node,
                        &aria,
                        is_disabled,
                        rendered_text.as_deref(),
                    );
                }
                results.push(wrap_with_style_and_probe(
                    env,
                    node,
                    &computed,
                    Some(&aria),
                    consumed,
                    inner,
                    rendered_text,
                    overlay_el,
                    sheet_el,
                    cover_el,
                    depth,
                ));
            }
        }
    }

    results.pop().unwrap_or_else(|| space().into())
}

fn split_last<'a>(
    results: &mut Vec<Element<'a, FyreMessage>>,
    count: usize,
) -> Vec<Element<'a, FyreMessage>> {
    let split_at = results.len().saturating_sub(count);
    results.split_off(split_at)
}

fn record_accessibility_entry<T: NodeTreeView>(
    env: &RenderEnv<'_, T>,
    node: &FyreNode,
    aria: &FyreAriaMetadata,
    is_disabled: bool,
    rendered_text: Option<&str>,
) {
    let mut checked = aria.checked.clone();
    let mut expanded = aria.expanded;
    let mut value_now = aria.value_now;
    let mut value_min = aria.value_min;
    let mut value_max = aria.value_max;
    let mut level = aria.level;

    match node.tag.as_str() {
        "Heading" | "Title" if level.is_none() => {
            level = node
                .attr("level")
                .and_then(|v| v.trim().parse::<u8>().ok())
                .map(|l| l.clamp(1, 6))
                .or(Some(2));
        }
        "Checkbox" | "Toggler" | "Toggle" if checked.is_none() => {
            let b = node
                .control_state
                .as_ref()
                .and_then(FyreControlState::as_bool)
                .unwrap_or_else(|| {
                    SafeAttributes::explicit_bool(
                        &node.attributes,
                        "isOn",
                        SafeAttributes::presence_bool(&node.attributes, "checked"),
                    )
                });
            checked = Some(if b { "true" } else { "false" }.to_owned());
        }
        "Radio" if checked.is_none() => {
            checked = Some(if is_radio_selected(node) { "true" } else { "false" }.to_owned());
        }
        "DisclosureGroup" if expanded.is_none() => {
            expanded = Some(
                node.control_state
                    .as_ref()
                    .and_then(FyreControlState::as_bool)
                    .unwrap_or_else(|| {
                        SafeAttributes::explicit_bool(&node.attributes, "isExpanded", false)
                    }),
            );
        }
        "Slider" | "VerticalSlider" | "Stepper" | "ProgressBar" | "ProgressView" | "Gauge" => {
            let mut tmp_diags = Vec::new();
            let (min_v, max_v) = SafeAttributes::closed_range(
                &node.attributes,
                0.0,
                if matches!(node.tag.as_str(), "ProgressBar" | "ProgressView" | "Gauge") {
                    1.0
                } else {
                    100.0
                },
                node.id,
                &mut tmp_diags,
            );
            if value_min.is_none() {
                value_min = Some(min_v);
            }
            if value_max.is_none() {
                value_max = Some(max_v);
            }
            if value_now.is_none() {
                value_now = node
                    .control_state
                    .as_ref()
                    .and_then(FyreControlState::as_number)
                    .or_else(|| node.attr("value").and_then(|v| v.trim().parse::<f64>().ok()))
                    .filter(|v| v.is_finite());
            }
        }
        _ => {}
    }

    let label = aria.label.clone().or_else(|| {
        rendered_text
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });

    env.record_aria_node(FyreAccessibilityNode {
        node_id: node.id,
        parent_id: node.parent_id,
        tag: node.tag.clone(),
        role: aria.role.clone(),
        label,
        description: aria.description.clone(),
        level,
        checked,
        selected: aria.selected,
        expanded,
        disabled: is_disabled,
        value_now,
        value_min,
        value_max,
        value_text: aria.value_text.clone(),
        live: aria.live.clone(),
        text_value: rendered_text.map(str::to_owned),
    });
}

fn plan_builtin_children<T: NodeTreeView>(
    env: &RenderEnv<'_, T>,
    node: &FyreNode,
    style: &IcedComputedStyle,
    _depth: usize,
) -> (BuiltinPlan, Vec<FyreNodeId>) {
    let id = node.id;
    let mut diags = Vec::new();
    let res = match node.tag.as_str() {
        "Column" | "VStack" | "Form" | "NavigationStack" | "Row" | "HStack" | "Stack"
        | "ZStack" | "Grid" | "Container" | "Scrollable" | "ScrollView" | "Tab" | "Tooltip"
        | "MouseArea" | "PhaseAnimator" | "KeyframeAnimator" => {
            let kids = collect_visible_child_ids(env.tree, node);
            (BuiltinPlan::VisibleChildren { count: kids.len() }, kids)
        }
        "Modal" | "Dialog" => {
            let open = SafeAttributes::explicit_bool(&node.attributes, "open", true);
            if !open {
                (BuiltinPlan::VisibleChildren { count: 0 }, Vec::new())
            } else {
                let kids = collect_visible_child_ids(env.tree, node);
                (BuiltinPlan::VisibleChildren { count: kids.len() }, kids)
            }
        }
        "DisclosureGroup" => {
            let expanded = node
                .control_state
                .as_ref()
                .and_then(FyreControlState::as_bool)
                .unwrap_or_else(|| {
                    SafeAttributes::explicit_bool(&node.attributes, "isExpanded", false)
                });
            if expanded {
                let kids = collect_visible_child_ids(env.tree, node);
                (BuiltinPlan::VisibleChildren { count: kids.len() }, kids)
            } else {
                (BuiltinPlan::VisibleChildren { count: 0 }, Vec::new())
            }
        }
        "KeyedColumn" => {
            let kids = collect_visible_child_ids(env.tree, node);
            (BuiltinPlan::KeyedChildren { ids: kids.clone() }, kids)
        }
        "List" | "LazyVStack" => {
            let all_kids = collect_visible_child_ids(env.tree, node);
            let total = all_kids.len();
            if total == 0 {
                (
                    BuiltinPlan::VirtualizedChildren {
                        window: compute_virtual_window(0, 0.0, 600.0, 40.0, DEFAULT_VIRTUAL_OVERSCAN),
                        item_count: 0,
                    },
                    Vec::new(),
                )
            } else {
                let scroll = env.scroll_metrics_for(id);
                let item_h = SafeAttributes::non_negative_f32(
                    &node.attributes,
                    "itemHeight",
                    40.0,
                    id,
                    &mut diags,
                )
                .max(16.0);
                let vp_h = resolve_virtual_viewport_height(node, style, scroll, id, &mut diags);
                let window = compute_virtual_window(
                    total,
                    scroll.offset_y,
                    vp_h,
                    item_h,
                    DEFAULT_VIRTUAL_OVERSCAN,
                );
                env.record_virtual_window(id, window);
                let slice: Vec<FyreNodeId> =
                    all_kids[window.start_index..window.end_index].to_vec();
                let item_count = slice.len();
                (BuiltinPlan::VirtualizedChildren { window, item_count }, slice)
            }
        }
        "Card" | "GroupBox" | "Section" => {
            let mut to_visit = Vec::new();
            let header = env.tree.find_slot_child(id, "header");
            if let Some(hid) = header {
                to_visit.push(hid);
            }
            let body = collect_visible_child_ids(env.tree, node);
            let body_count = body.len();
            to_visit.extend(body);
            let footer = env.tree.find_slot_child(id, "footer");
            if let Some(fid) = footer {
                to_visit.push(fid);
            }
            (
                BuiltinPlan::CardSlots {
                    has_header: header.is_some(),
                    body_count,
                    has_footer: footer.is_some(),
                },
                to_visit,
            )
        }
        "NavigationSplitView" => {
            let mut to_visit = Vec::new();
            let sb = env.tree.find_slot_child(id, "sidebar");
            if let Some(sid) = sb {
                to_visit.push(sid);
            }
            let dt = env.tree.find_slot_child(id, "detail");
            let mut fallback_count = 0;
            if let Some(did) = dt {
                to_visit.push(did);
            } else {
                let kids = collect_visible_child_ids(env.tree, node);
                fallback_count = kids.len();
                to_visit.extend(kids);
            }
            (
                BuiltinPlan::SplitView {
                    has_sidebar: sb.is_some(),
                    has_detail: dt.is_some(),
                    fallback_count,
                },
                to_visit,
            )
        }
        "TabView" => {
            let selected = node
                .control_state
                .as_ref()
                .and_then(FyreControlState::as_selection)
                .or_else(|| node.attr("selection"))
                .unwrap_or("");
            let tab_nodes: Vec<&FyreNode> = node
                .child_ids
                .iter()
                .filter_map(|&cid| env.tree.node(cid))
                .filter(|c| c.kind == FyreNodeKind::Element && c.tag == "Tab")
                .collect();
            let active_key = if !selected.is_empty() {
                selected.to_owned()
            } else {
                tab_nodes
                    .first()
                    .and_then(|t| {
                        t.attr("value").or_else(|| t.attr("id")).or_else(|| t.attr("label"))
                    })
                    .unwrap_or("0")
                    .to_owned()
            };
            let mut tab_entries = Vec::with_capacity(tab_nodes.len());
            let mut active_kids = Vec::new();
            for (idx, tnode) in tab_nodes.iter().enumerate() {
                let key = tnode
                    .attr("value")
                    .or_else(|| tnode.attr("id"))
                    .or_else(|| tnode.attr("label"))
                    .map(str::to_owned)
                    .unwrap_or_else(|| idx.to_string());
                let label = tnode.attr("label").unwrap_or(&key).to_owned();
                if key == active_key && active_kids.is_empty() {
                    active_kids = collect_visible_child_ids(env.tree, tnode);
                }
                tab_entries.push((key, label));
            }
            let active_child_count = active_kids.len();
            (BuiltinPlan::TabView { tab_entries, active_key, active_child_count }, active_kids)
        }
        "Image" | "AsyncImage" => {
            let raw_src = node.attr("src").unwrap_or("");
            let safe_src = if raw_src.is_empty() {
                None
            } else {
                SafeAttributes::safe_url_for_context(
                    raw_src,
                    "src",
                    UrlContext::Image,
                    id,
                    &mut diags,
                )
            };
            let phase = match safe_src {
                Some(ref u) => env.images.resolve_non_blocking(u),
                None if !raw_src.is_empty() => {
                    AsyncImagePhase::Failure("Unsafe image URL".to_owned())
                }
                None => AsyncImagePhase::Empty,
            };
            let slot_name = match &phase {
                AsyncImagePhase::Success(_) => "phase.success",
                AsyncImagePhase::Empty => "phase.empty",
                AsyncImagePhase::Failure(_) => "phase.failure",
            };
            let slot_id = env.tree.find_slot_child(id, slot_name);
            let mut visit = Vec::new();
            if let Some(sid) = slot_id {
                visit.push(sid);
            }
            (BuiltinPlan::AsyncImage { phase, has_slot: slot_id.is_some() }, visit)
        }
        "ContentUnavailableView" => {
            let slot_id = env.tree.find_slot_child(id, "actions");
            let mut visit = Vec::new();
            if let Some(sid) = slot_id {
                visit.push(sid);
            }
            (BuiltinPlan::ContentUnavailable { has_actions: slot_id.is_some() }, visit)
        }
        "PaneGrid" => {
            let visible_child_ids = collect_visible_child_ids(env.tree, node);
            let pane_titles: Vec<String> = visible_child_ids
                .iter()
                .enumerate()
                .map(|(i, &cid)| {
                    env.tree
                        .node(cid)
                        .and_then(|c| c.attr("title"))
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("Pane {}", i + 1))
                })
                .collect();
            let child_count = visible_child_ids.len();
            (BuiltinPlan::PaneGrid { pane_titles, child_count }, visible_child_ids)
        }
        "Text" | "Heading" | "Title" | "Label" | "Badge" | "Markdown" | "Button" | "Link"
        | "NavigationLink" | "TextInput" | "TextField" | "SecureField" | "TextEditor"
        | "Checkbox" | "Toggler" | "Toggle" | "Radio" | "Slider" | "VerticalSlider" | "Stepper"
        | "PickList" | "Picker" | "ComboBox" | "ProgressBar" | "ProgressView" | "Gauge"
        | "Canvas" | "Rectangle" | "RoundedRectangle" | "Circle" | "Capsule" | "Svg"
        | "FontFace" | "Table" | "TableColumn" | "TableRow" | "TableCell" | "Space" | "Spacer"
        | "Rule" | "Divider" => (BuiltinPlan::Leaf, Vec::new()),
        _ => {
            let kids = collect_visible_child_ids(env.tree, node);
            (BuiltinPlan::VisibleChildren { count: kids.len() }, kids)
        }
    };
    env.push_diags(diags);
    res
}

fn resolve_virtual_viewport_height(
    node: &FyreNode,
    style: &IcedComputedStyle,
    scroll: FyreScrollMetrics,
    id: FyreNodeId,
    diags: &mut Vec<FyreDiagnostic>,
) -> f64 {
    if scroll.viewport_height.is_finite() && scroll.viewport_height > 0.0 {
        return scroll.viewport_height;
    }
    if let Some(Length::Fixed(h)) = style.height
        && h.is_finite()
        && h > 0.0
    {
        return f64::from(h);
    }
    if node.attr("height").is_some() {
        return f64::from(
            SafeAttributes::non_negative_f32(&node.attributes, "height", 400.0, id, diags)
                .max(40.0),
        );
    }
    600.0
}

#[derive(Debug, Clone, Copy, Default)]
struct ConsumedBoxStyle {
    padding: bool,
    background: bool,
    border: bool,
    shadow: bool,
    width: bool,
    height: bool,
}

#[allow(clippy::too_many_lines)]
fn build_builtin_widget<'a, T: NodeTreeView>(
    env: &RenderEnv<'a, T>,
    node: &'a FyreNode,
    style: &IcedComputedStyle,
    aria: &FyreAriaMetadata,
    plan: BuiltinPlan,
    results: &mut Vec<Element<'a, FyreMessage>>,
    is_disabled: bool,
) -> (Element<'a, FyreMessage>, Option<String>, ConsumedBoxStyle) {
    let mut diags = Vec::new();
    let tag = node.tag.as_str();
    let id = node.id;
    let palette = ThemePalette::for_mode(env.state.dark_theme);
    let opacity = style.opacity.unwrap_or(1.0).clamp(0.0, 1.0);

    let result: (Element<'a, FyreMessage>, Option<String>, ConsumedBoxStyle) = match tag {
        // ---- Layout Stacks & Grids ----
        "Column" | "VStack" | "Form" | "NavigationStack" => {
            let count = match plan {
                BuiltinPlan::VisibleChildren { count } => count,
                _ => 0,
            };
            let kids = split_last(results, count);
            let spacing = style.spacing.unwrap_or_else(|| {
                SafeAttributes::non_negative_f32(&node.attributes, "spacing", 10.0, id, &mut diags)
            });
            let mut col = column(kids).spacing(spacing);
            if let Some(ax) = style.align_x {
                col = col.align_x(ax);
            }
            col = col.width(Length::Fill);
            (col.into(), None, ConsumedBoxStyle::default())
        }
        "KeyedColumn" => {
            let ids = match plan {
                BuiltinPlan::KeyedChildren { ids } => ids,
                _ => Vec::new(),
            };
            let kids = split_last(results, ids.len());
            let items: Vec<(u64, Element<'a, FyreMessage>)> =
                ids.into_iter().map(|nid| nid.0).zip(kids).collect();
            let spacing = style.spacing.unwrap_or(8.0);
            (
                keyed_column(items).spacing(spacing).width(Length::Fill).into(),
                None,
                ConsumedBoxStyle::default(),
            )
        }
        "Row" | "HStack" => {
            let count = match plan {
                BuiltinPlan::VisibleChildren { count } => count,
                _ => 0,
            };
            let kids = split_last(results, count);
            let spacing = style.spacing.unwrap_or_else(|| {
                SafeAttributes::non_negative_f32(&node.attributes, "spacing", 10.0, id, &mut diags)
            });
            let should_wrap = SafeAttributes::presence_bool(&node.attributes, "wrap");
            let mut r = row(kids).spacing(spacing);
            if let Some(ay) = style.align_y {
                r = r.align_y(ay);
            } else {
                r = r.align_y(Alignment::Center);
            }
            if should_wrap {
                (r.wrap().vertical_spacing(spacing).into(), None, ConsumedBoxStyle::default())
            } else {
                (r.into(), None, ConsumedBoxStyle::default())
            }
        }
        "Stack" | "ZStack" => {
            let count = match plan {
                BuiltinPlan::VisibleChildren { count } => count,
                _ => 0,
            };
            let kids = split_last(results, count);
            (stack(kids).into(), None, ConsumedBoxStyle::default())
        }
        "Grid" => {
            let count = match plan {
                BuiltinPlan::VisibleChildren { count } => count,
                _ => 0,
            };
            let kids = split_last(results, count);
            let cols = node
                .attr("columns")
                .and_then(|c| c.trim().parse::<usize>().ok())
                .unwrap_or(2)
                .clamp(1, 12);
            let spacing = style.spacing.unwrap_or_else(|| {
                SafeAttributes::non_negative_f32(&node.attributes, "spacing", 12.0, id, &mut diags)
            });
            let sizing = if let Some(raw_ar) = node.attr("aspectRatio") {
                let ar = SafeAttributes::parse_finite_f64(raw_ar, "aspectRatio", 0.0, id, &mut diags);
                if ar > 0.0 {
                    #[allow(clippy::cast_possible_truncation)]
                    grid::Sizing::AspectRatio(ar as f32)
                } else {
                    grid::Sizing::EvenlyDistribute(style.height.unwrap_or(Length::Shrink))
                }
            } else {
                grid::Sizing::EvenlyDistribute(style.height.unwrap_or(Length::Shrink))
            };
            (
                grid(kids).columns(cols).spacing(spacing).height(sizing).into(),
                None,
                ConsumedBoxStyle { height: style.height.is_some(), ..ConsumedBoxStyle::default() },
            )
        }
        "Container" => {
            let count = match plan {
                BuiltinPlan::VisibleChildren { count } => count,
                _ => 0,
            };
            let kids = split_last(results, count);
            let content: Element<'a, FyreMessage> = if kids.len() == 1 {
                kids.into_iter().next().expect("len == 1")
            } else {
                column(kids).spacing(style.spacing.unwrap_or(8.0)).into()
            };
            (container(content).into(), None, ConsumedBoxStyle::default())
        }
        "Card" | "GroupBox" | "Section" => {
            let (has_header, body_count, has_footer) = match plan {
                BuiltinPlan::CardSlots { has_header, body_count, has_footer } => {
                    (has_header, body_count, has_footer)
                }
                _ => (false, 0, false),
            };
            let footer_el = has_footer.then(|| results.pop().unwrap_or_else(|| space().into()));
            let body_els = split_last(results, body_count);
            let header_el = has_header.then(|| results.pop().unwrap_or_else(|| space().into()));

            let mut body_kids = Vec::new();
            if let Some(title) = node
                .attr("title")
                .or_else(|| node.attr("label"))
                .or_else(|| node.attr("header"))
            {
                body_kids.push(
                    text(title.to_owned())
                        .size(15)
                        .font(Font { weight: font::Weight::Semibold, ..Font::DEFAULT })
                        .color(apply_opacity(palette.text_primary, opacity))
                        .into(),
                );
            }
            if let Some(subtitle) = node.attr("subtitle") {
                body_kids.push(
                    text(subtitle.to_owned())
                        .size(12)
                        .color(apply_opacity(palette.text_muted, opacity))
                        .into(),
                );
            }
            if let Some(h_el) = header_el {
                body_kids.push(h_el);
            }
            body_kids.extend(body_els);
            if let Some(footer) = node.attr("footer") {
                body_kids.push(
                    text(footer.to_owned())
                        .size(11)
                        .color(apply_opacity(palette.text_muted, opacity))
                        .into(),
                );
            }
            if let Some(f_el) = footer_el {
                body_kids.push(f_el);
            }
            let inner = column(body_kids).spacing(style.spacing.unwrap_or(8.0)).width(Length::Fill);
            let bg = apply_opacity(style.background.unwrap_or(palette.card_bg), opacity);
            let border_col = apply_opacity(style.border_color.unwrap_or(palette.border), opacity);
            let border_w = style.border_width.unwrap_or(1.0);
            let radius = style.border_radius.unwrap_or(10.0);
            let mut shadow = style.shadow.unwrap_or_default();
            shadow.color = apply_opacity(shadow.color, opacity);
            let card_text_color = style.color.map(|c| apply_opacity(c, opacity));
            let mut card = container(inner)
                .padding(style.padding.unwrap_or(Padding::new(14.0)))
                .width(style.width.unwrap_or(Length::Fill))
                .style(move |_| container::Style {
                    text_color: card_text_color,
                    background: Some(Background::Color(bg)),
                    border: Border { color: border_col, width: border_w, radius: radius.into() },
                    shadow,
                    ..Default::default()
                });
            if let Some(h) = style.height {
                card = card.height(h);
            }
            (
                card.into(),
                None,
                ConsumedBoxStyle {
                    padding: true,
                    background: true,
                    border: true,
                    shadow: true,
                    width: true,
                    height: style.height.is_some(),
                },
            )
        }
        "Scrollable" | "ScrollView" => {
            let count = match plan {
                BuiltinPlan::VisibleChildren { count } => count,
                _ => 0,
            };
            let kids = split_last(results, count);
            let dir_attr = node.attr("direction").unwrap_or("vertical").trim().to_ascii_lowercase();
            let scroll_dir = match dir_attr.as_str() {
                "horizontal" => scrollable::Direction::Horizontal(scrollable::Scrollbar::default()),
                "both" => scrollable::Direction::Both {
                    vertical: scrollable::Scrollbar::default(),
                    horizontal: scrollable::Scrollbar::default(),
                },
                _ => scrollable::Direction::Vertical(scrollable::Scrollbar::default()),
            };
            let scroll_width = style
                .width
                .or_else(|| {
                    node.attr("width").map(|_| {
                        Length::Fixed(
                            SafeAttributes::non_negative_f32(
                                &node.attributes,
                                "width",
                                320.0,
                                id,
                                &mut diags,
                            )
                            .max(40.0),
                        )
                    })
                })
                .unwrap_or(Length::Fill);
            let scroll_height = style
                .height
                .or_else(|| {
                    node.attr("height").map(|_| {
                        Length::Fixed(
                            SafeAttributes::non_negative_f32(
                                &node.attributes,
                                "height",
                                260.0,
                                id,
                                &mut diags,
                            )
                            .max(40.0),
                        )
                    })
                })
                .unwrap_or(Length::Shrink);
            let inner: Element<'a, FyreMessage> = if dir_attr == "horizontal" {
                row(kids).spacing(style.spacing.unwrap_or(8.0)).into()
            } else {
                column(kids).spacing(style.spacing.unwrap_or(8.0)).width(Length::Fill).into()
            };
            let scroll = scrollable(inner)
                .id(widget_id_for_node(id))
                .direction(scroll_dir)
                .width(scroll_width)
                .height(scroll_height)
                .on_scroll(move |vp| scroll_viewport_to_msg(id, vp));
            (
                scroll.into(),
                None,
                ConsumedBoxStyle { width: true, height: true, ..ConsumedBoxStyle::default() },
            )
        }
        "List" | "LazyVStack" => {
            let (mut window, item_count) = match plan {
                BuiltinPlan::VirtualizedChildren { window, item_count } => (window, item_count),
                _ => (
                    compute_virtual_window(0, 0.0, 600.0, 40.0, DEFAULT_VIRTUAL_OVERSCAN),
                    0,
                ),
            };
            let kids = split_last(results, item_count);
            let selected = if tag == "List" {
                node.control_state
                    .as_ref()
                    .and_then(FyreControlState::as_selection)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| node.attr("selection").filter(|s| !s.is_empty()).map(str::to_owned))
            } else {
                None
            };
            let list_height = style
                .height
                .or_else(|| {
                    node.attr("height").map(|_| {
                        Length::Fixed(
                            SafeAttributes::non_negative_f32(
                                &node.attributes,
                                "height",
                                240.0,
                                id,
                                &mut diags,
                            )
                            .max(40.0),
                        )
                    })
                })
                .unwrap_or(Length::Shrink);

            let mut items: Vec<Element<'a, FyreMessage>> = Vec::new();
            if !kids.is_empty() {
                if window.top_spacer_px > 0 {
                    #[allow(clippy::cast_precision_loss)]
                    items.push(space::vertical().height(Length::Fixed(window.top_spacer_px as f32)).into());
                }
                items.extend(kids);
                if window.bottom_spacer_px > 0 {
                    #[allow(clippy::cast_precision_loss)]
                    items.push(
                        space::vertical()
                            .height(Length::Fixed(window.bottom_spacer_px as f32))
                            .into(),
                    );
                }
            } else if tag == "List" {
                let all_opts = parse_options_list(node, env.tree);
                let scroll = env.scroll_metrics_for(id);
                let vp_h = resolve_virtual_viewport_height(node, style, scroll, id, &mut diags);
                window = compute_virtual_window(
                    all_opts.len(),
                    scroll.offset_y,
                    vp_h,
                    36.0,
                    DEFAULT_VIRTUAL_OVERSCAN,
                );
                env.record_virtual_window(id, window);
                if window.top_spacer_px > 0 {
                    #[allow(clippy::cast_precision_loss)]
                    items.push(space::vertical().height(Length::Fixed(window.top_spacer_px as f32)).into());
                }
                for opt in &all_opts[window.start_index..window.end_index] {
                    let is_sel = selected.as_deref() == Some(opt.as_str());
                    let opt_msg = opt.clone();
                    items.push(
                        button(text(opt.clone()).size(13))
                            .width(Length::Fill)
                            .padding(Padding::from([7, 12]))
                            .style(if is_sel { button::primary } else { button::secondary })
                            .on_press_maybe(
                                (!is_disabled)
                                    .then_some(FyreMessage::SelectionChanged(id, opt_msg)),
                            )
                            .into(),
                    );
                }
                if window.bottom_spacer_px > 0 {
                    #[allow(clippy::cast_precision_loss)]
                    items.push(
                        space::vertical()
                            .height(Length::Fixed(window.bottom_spacer_px as f32))
                            .into(),
                    );
                }
            }

            let list_col = column(items).spacing(style.spacing.unwrap_or(6.0)).width(Length::Fill);
            (
                scrollable(list_col)
                    .id(widget_id_for_node(id))
                    .width(style.width.unwrap_or(Length::Fill))
                    .height(list_height)
                    .on_scroll(move |vp| scroll_viewport_to_msg(id, vp))
                    .into(),
                selected,
                ConsumedBoxStyle { width: true, height: true, ..ConsumedBoxStyle::default() },
            )
        }
        "NavigationSplitView" => {
            let (has_sidebar, has_detail, fallback_count) = match plan {
                BuiltinPlan::SplitView { has_sidebar, has_detail, fallback_count } => {
                    (has_sidebar, has_detail, fallback_count)
                }
                _ => (false, false, 0),
            };
            let fallback_els = split_last(results, fallback_count);
            let detail_el = has_detail.then(|| results.pop().unwrap_or_else(|| space().into()));
            let sidebar_el = has_sidebar.then(|| results.pop().unwrap_or_else(|| space().into()));
            let mut parts: Vec<Element<'a, FyreMessage>> = Vec::new();
            if let Some(sb) = sidebar_el {
                parts.push(container(sb).width(Length::Fixed(240.0)).into());
                parts.push(rule::vertical(1).into());
            }
            if let Some(dt) = detail_el {
                parts.push(container(dt).width(Length::Fill).into());
            } else {
                parts.extend(fallback_els);
            }
            (row(parts).spacing(12).width(Length::Fill).into(), None, ConsumedBoxStyle::default())
        }
        "DisclosureGroup" => {
            let count = match plan {
                BuiltinPlan::VisibleChildren { count } => count,
                _ => 0,
            };
            let kids = split_last(results, count);
            let expanded = node
                .control_state
                .as_ref()
                .and_then(FyreControlState::as_bool)
                .unwrap_or_else(|| {
                    SafeAttributes::explicit_bool(&node.attributes, "isExpanded", false)
                });
            let label = node
                .attr("label")
                .or(aria.label.as_deref())
                .unwrap_or("Details");
            let arrow = if expanded { "▾" } else { "▸" };
            let header = button(
                text(format!("{arrow} {label}"))
                    .size(14)
                    .font(Font { weight: font::Weight::Semibold, ..Font::DEFAULT }),
            )
            .style(button::secondary)
            .on_press_maybe((!is_disabled).then_some(FyreMessage::ToggleChanged(id, !expanded)));
            let mut items: Vec<Element<'a, FyreMessage>> = vec![header.into()];
            items.extend(kids);
            (
                column(items).spacing(8).width(Length::Fill).into(),
                Some(label.to_owned()),
                ConsumedBoxStyle::default(),
            )
        }
        "TabView" => {
            let (tab_entries, active_key, active_child_count) = match plan {
                BuiltinPlan::TabView { tab_entries, active_key, active_child_count } => {
                    (tab_entries, active_key, active_child_count)
                }
                _ => (Vec::new(), String::new(), 0),
            };
            let active_kids = split_last(results, active_child_count);
            let mut tab_bar: Vec<Element<'a, FyreMessage>> = Vec::with_capacity(tab_entries.len());
            for (key, label) in tab_entries {
                let is_active = key == active_key;
                let key_msg = key.clone();
                let tab_btn = button(text(label).size(13))
                    .padding(Padding::from([6, 12]))
                    .style(if is_active { button::primary } else { button::secondary })
                    .on_press_maybe(
                        (!is_disabled).then_some(FyreMessage::SelectionChanged(id, key_msg)),
                    );
                tab_bar.push(tab_btn.into());
            }
            let mut layout_col =
                column![row(tab_bar).spacing(6).wrap().vertical_spacing(6), rule::horizontal(1)]
                    .spacing(10);
            if !active_kids.is_empty() {
                layout_col = layout_col.push(column(active_kids).spacing(8).width(Length::Fill));
            }
            (layout_col.width(Length::Fill).into(), None, ConsumedBoxStyle::default())
        }
        "Tab" => {
            let count = match plan {
                BuiltinPlan::VisibleChildren { count } => count,
                _ => 0,
            };
            let kids = split_last(results, count);
            (
                column(kids).spacing(8).into(),
                node.attr("label").map(str::to_owned),
                ConsumedBoxStyle::default(),
            )
        }
        "Modal" | "Dialog" => {
            let open = SafeAttributes::explicit_bool(&node.attributes, "open", true);
            let count = match plan {
                BuiltinPlan::VisibleChildren { count } => count,
                _ => 0,
            };
            let kids = split_last(results, count);
            if !open {
                return (space().into(), None, ConsumedBoxStyle::default());
            }
            let mut content = Vec::new();
            if let Some(title) = node.attr("title") {
                content.push(
                    text(title.to_owned())
                        .size(16)
                        .font(Font { weight: font::Weight::Bold, ..Font::DEFAULT })
                        .into(),
                );
            }
            if let Some(msg) = node.attr("message") {
                content.push(text(msg.to_owned()).size(14).into());
            }
            content.extend(kids);
            let modal_box = container(column(content).spacing(10))
                .padding(16)
                .style(move |_| container::Style {
                    background: Some(Background::Color(palette.surface_elevated)),
                    border: Border { color: palette.accent, width: 1.5, radius: 12.0.into() },
                    ..Default::default()
                });
            (
                modal_box.into(),
                None,
                ConsumedBoxStyle {
                    padding: true,
                    background: true,
                    border: true,
                    ..ConsumedBoxStyle::default()
                },
            )
        }
        "Tooltip" => {
            let count = match plan {
                BuiltinPlan::VisibleChildren { count } => count,
                _ => 0,
            };
            let kids = split_last(results, count);
            let tip_text = node.attr("text").unwrap_or("Tooltip").to_owned();
            let pos = match node.attr("position").unwrap_or("top") {
                "bottom" => tooltip::Position::Bottom,
                "left" => tooltip::Position::Left,
                "right" => tooltip::Position::Right,
                "follow" => tooltip::Position::FollowCursor,
                _ => tooltip::Position::Top,
            };
            let target: Element<'a, FyreMessage> = if kids.len() == 1 {
                kids.into_iter().next().expect("len == 1")
            } else {
                row(kids).spacing(6).into()
            };
            let tip_el = container(text(tip_text.clone()).size(12).color(Color::WHITE))
                .padding(Padding::from([4, 8]))
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgb8(15, 23, 42))),
                    border: Border {
                        color: Color::from_rgb8(71, 85, 105),
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    ..Default::default()
                });
            (tooltip(target, tip_el, pos).into(), Some(tip_text), ConsumedBoxStyle::default())
        }
        "Space" | "Spacer" => {
            let sp = match node.attr("axis").unwrap_or("horizontal") {
                "vertical" => space::vertical(),
                _ => space::horizontal(),
            };
            let sp = if let Some(w) = style.width {
                sp.width(w)
            } else if node.attr("width").is_some() {
                sp.width(Length::Fixed(SafeAttributes::non_negative_f32(
                    &node.attributes,
                    "width",
                    8.0,
                    id,
                    &mut diags,
                )))
            } else {
                sp
            };
            let sp = if let Some(h) = style.height {
                sp.height(h)
            } else if node.attr("height").is_some() {
                sp.height(Length::Fixed(SafeAttributes::non_negative_f32(
                    &node.attributes,
                    "height",
                    8.0,
                    id,
                    &mut diags,
                )))
            } else {
                sp
            };
            (
                sp.into(),
                None,
                ConsumedBoxStyle {
                    width: style.width.is_some(),
                    height: style.height.is_some(),
                    ..ConsumedBoxStyle::default()
                },
            )
        }
        "Rule" | "Divider" => {
            let thickness =
                SafeAttributes::non_negative_f32(&node.attributes, "thickness", 1.0, id, &mut diags)
                    .max(1.0);
            let el: Element<'a, FyreMessage> = match node.attr("axis").unwrap_or("horizontal") {
                "vertical" => rule::vertical(thickness).into(),
                _ => rule::horizontal(thickness).into(),
            };
            (el, None, ConsumedBoxStyle::default())
        }

        // ---- Typography & Rich Text ----
        "Text" | "Heading" | "Title" | "Label" | "Badge" => {
            let mut content = resolve_text_for_node(env, node);
            if tag == "Label"
                && let Some(title) = node.attr("title")
                && content.is_empty()
            {
                content = title.to_owned();
            }
            if tag == "Label"
                && let Some(icon) = node.attr("icon")
                && !icon.is_empty()
            {
                content = format!("{icon} {content}");
            }
            let is_heading_semantic =
                matches!(tag, "Heading" | "Title") || aria.role.as_deref() == Some("heading");
            let heading_level = aria.level.or_else(|| {
                node.attr("level")
                    .and_then(|l| l.trim().parse::<u8>().ok())
                    .map(|l| l.clamp(1, 6))
            });
            let default_size = if is_heading_semantic {
                match heading_level {
                    Some(1) => 26.0,
                    Some(2) => 21.0,
                    Some(3) => 17.0,
                    Some(4) => 15.0,
                    Some(5) => 14.0,
                    Some(6) => 13.0,
                    _ => 22.0,
                }
            } else if tag == "Badge" {
                12.0
            } else {
                14.0
            };
            let sz = style.font_size.unwrap_or_else(|| {
                if node.attr("size").is_some() {
                    SafeAttributes::non_negative_f32(
                        &node.attributes,
                        "size",
                        default_size,
                        id,
                        &mut diags,
                    )
                    .max(8.0)
                } else {
                    default_size
                }
            });
            let font_spec = resolve_font(
                style.font_family.as_deref(),
                style.font_weight,
                style.bold || is_heading_semantic || tag == "Badge",
                style.italic,
            );
            let resolved_color = style
                .color
                .or_else(|| (tag == "Badge").then_some(Color::WHITE))
                .or_else(|| (opacity < 1.0).then_some(palette.text_primary))
                .map(|c| apply_opacity(c, opacity));

            let txt_el: Element<'a, FyreMessage> = if style.underline || style.strikethrough {
                let mut sp = span(content.clone())
                    .size(sz)
                    .font(font_spec)
                    .underline(style.underline)
                    .strikethrough(style.strikethrough);
                if let Some(col) = resolved_color {
                    sp = sp.color(col);
                }
                if let Some(lh) = style.line_height {
                    sp = sp.line_height(lh);
                }
                rich_text::<(), FyreMessage, iced::Theme, iced::Renderer>([sp])
                    .size(sz)
                    .font(font_spec)
                    .into()
            } else {
                let mut txt = text(content.clone()).size(sz).font(font_spec);
                if let Some(col) = resolved_color {
                    txt = txt.color(col);
                }
                if let Some(lh) = style.line_height {
                    txt = txt.line_height(lh);
                }
                txt.into()
            };

            if tag == "Badge" {
                let badge_bg = apply_opacity(
                    style.background.unwrap_or_else(|| match node.attr("tone") {
                        Some("success") => Color::from_rgb8(21, 128, 61),
                        Some("warning") => Color::from_rgb8(180, 83, 9),
                        Some("danger") => Color::from_rgb8(185, 28, 28),
                        _ => palette.accent,
                    }),
                    opacity,
                );
                let border_w = style.border_width.unwrap_or(0.0);
                let border_col = apply_opacity(
                    style.border_color.unwrap_or(Color::TRANSPARENT),
                    opacity,
                );
                let radius = style.border_radius.unwrap_or(999.0);
                let mut shadow = style.shadow.unwrap_or_default();
                shadow.color = apply_opacity(shadow.color, opacity);
                let pill = container(txt_el)
                    .padding(style.padding.unwrap_or(Padding::from([3, 10])))
                    .style(move |_| container::Style {
                        background: Some(Background::Color(badge_bg)),
                        border: Border { color: border_col, width: border_w, radius: radius.into() },
                        shadow,
                        ..Default::default()
                    });
                (
                    pill.into(),
                    Some(content),
                    ConsumedBoxStyle {
                        padding: true,
                        background: true,
                        border: true,
                        shadow: true,
                        width: false,
                        height: false,
                    },
                )
            } else {
                (txt_el, Some(content), ConsumedBoxStyle::default())
            }
        }
        "Markdown" => {
            let md_theme = if env.state.dark_theme { Theme::Dark } else { Theme::Light };
            if let Some((_, items)) = env.state.markdown_items.get(&id) {
                let el = markdown::view(items, markdown::Settings::with_style(md_theme))
                    .map(move |uri| FyreMessage::LinkClicked(id, uri));
                (el, None, ConsumedBoxStyle::default())
            } else {
                let raw = node
                    .attr("source")
                    .map(str::to_owned)
                    .unwrap_or_else(|| env.tree.text_content(id));
                (text(raw.clone()).size(14).into(), Some(raw), ConsumedBoxStyle::default())
            }
        }

        // ---- Buttons, Links & MouseArea ----
        "Button" => {
            let label = env.tree.text_content(id);
            let display_label = if label.trim().is_empty() {
                node.attr("title")
                    .or_else(|| node.attr("label"))
                    .or(aria.label.as_deref())
                    .unwrap_or("Button")
                    .to_owned()
            } else {
                label.trim().to_owned()
            };
            let action_msg = if env.is_lifecycle_template
                && let Some(action) = node.attr("action")
            {
                FyreMessage::LifecycleAction(action.to_owned())
            } else {
                FyreMessage::Activate(id)
            };
            let variant = node.attr("variant").unwrap_or("primary").to_owned();
            let custom_bg = style.background;
            let custom_fg = style.color;
            let custom_bw = style.border_width;
            let custom_bc = style.border_color;
            let custom_rad = style.border_radius;
            let custom_shadow = style.shadow;
            let has_custom_btn_style = custom_bg.is_some()
                || custom_fg.is_some()
                || custom_bw.is_some()
                || custom_bc.is_some()
                || custom_rad.is_some()
                || custom_shadow.is_some()
                || opacity < 1.0;

            let font_spec = resolve_font(
                style.font_family.as_deref(),
                style.font_weight,
                style.bold,
                style.italic,
            );
            let mut btn = button(
                text(display_label.clone())
                    .size(style.font_size.unwrap_or(14.0))
                    .font(font_spec),
            )
            .padding(style.padding.unwrap_or(Padding::from([7, 14])))
            .on_press_maybe((!is_disabled).then_some(action_msg));

            if let Some(w) = style.width {
                btn = btn.width(w);
            }
            if let Some(h) = style.height {
                btn = btn.height(h);
            }

            if has_custom_btn_style {
                btn = btn.style(move |theme, status| {
                    let mut st = match variant.as_str() {
                        "secondary" => button::secondary(theme, status),
                        "success" => button::success(theme, status),
                        "warning" => button::warning(theme, status),
                        "danger" | "destructive" => button::danger(theme, status),
                        "text" => button::text(theme, status),
                        "subtle" => button::subtle(theme, status),
                        _ => button::primary(theme, status),
                    };
                    if let Some(bg) = custom_bg {
                        st.background = Some(Background::Color(bg));
                    }
                    if let Some(fg) = custom_fg {
                        st.text_color = fg;
                    }
                    if let Some(bw) = custom_bw {
                        st.border.width = bw;
                    }
                    if let Some(bc) = custom_bc {
                        st.border.color = bc;
                    }
                    if let Some(rad) = custom_rad {
                        st.border.radius = rad.into();
                    }
                    if let Some(sh) = custom_shadow {
                        st.shadow = sh;
                    }
                    if opacity < 1.0 {
                        if let Some(Background::Color(mut c)) = st.background {
                            c.a *= opacity;
                            st.background = Some(Background::Color(c));
                        }
                        st.text_color.a *= opacity;
                        st.border.color.a *= opacity;
                        st.shadow.color.a *= opacity;
                    }
                    st
                });
            } else {
                btn = btn.style(match variant.as_str() {
                    "secondary" => button::secondary,
                    "success" => button::success,
                    "warning" => button::warning,
                    "danger" | "destructive" => button::danger,
                    "text" => button::text,
                    "subtle" => button::subtle,
                    _ => button::primary,
                });
            }

            (
                btn.into(),
                Some(display_label),
                ConsumedBoxStyle {
                    padding: true,
                    background: true,
                    border: true,
                    shadow: true,
                    width: style.width.is_some(),
                    height: style.height.is_some(),
                },
            )
        }
        "Link" | "NavigationLink" => {
            let raw_dest = node.attr("destination").or_else(|| node.attr("href")).unwrap_or("");
            let ctx = if tag == "NavigationLink" { UrlContext::Navigation } else { UrlContext::Link };
            let safe_dest = if raw_dest.is_empty() {
                None
            } else {
                SafeAttributes::safe_url_for_context(raw_dest, "destination", ctx, id, &mut diags)
            };
            let label = env.tree.text_content(id);
            let display = if label.trim().is_empty() {
                node.attr("title")
                    .or(aria.label.as_deref())
                    .unwrap_or(raw_dest)
                    .to_owned()
            } else {
                label.trim().to_owned()
            };
            let msg = match safe_dest {
                Some(dest) if tag == "NavigationLink" => FyreMessage::Navigate(dest),
                Some(dest) => FyreMessage::LinkClicked(id, dest),
                None if !raw_dest.is_empty() => FyreMessage::NoOp,
                None => FyreMessage::Activate(id),
            };
            let link_color = apply_opacity(style.color.unwrap_or(palette.accent), opacity);
            let btn = button(text(display.clone()).size(14).color(link_color))
                .style(button::text)
                .padding(Padding::from([4, 6]))
                .on_press_maybe((!is_disabled).then_some(msg));
            (btn.into(), Some(display), ConsumedBoxStyle::default())
        }
        "MouseArea" => {
            let count = match plan {
                BuiltinPlan::VisibleChildren { count } => count,
                _ => 0,
            };
            let kids = split_last(results, count);
            let inner: Element<'a, FyreMessage> = if kids.len() == 1 {
                kids.into_iter().next().expect("len == 1")
            } else {
                column(kids).into()
            };
            let area = mouse_area(inner)
                .on_press(FyreMessage::Activate(id))
                .on_enter(FyreMessage::HoverChanged(id, true))
                .on_exit(FyreMessage::HoverChanged(id, false));
            (area.into(), None, ConsumedBoxStyle::default())
        }

        // ---- Form Controls ----
        "TextInput" | "TextField" | "SecureField" => {
            let placeholder = node
                .attr("placeholder")
                .or(aria.label.as_deref())
                .unwrap_or("");
            let value = env.tree.display_text_for(id);
            let secure = tag == "SecureField"
                || SafeAttributes::presence_bool(&node.attributes, "secure");
            let mut input = text_input(placeholder, value)
                .id(widget_id_for_node(id))
                .secure(secure)
                .padding(8);
            if !is_disabled {
                input = input
                    .on_input(move |v| FyreMessage::TextInputChanged(id, v))
                    .on_submit(FyreMessage::TextInputSubmitted(id));
            }
            (input.into(), Some(value.to_owned()), ConsumedBoxStyle::default())
        }
        "TextEditor" => {
            if let Some((_, content)) = env.state.text_editors.get(&id) {
                let mut ed = text_editor(content)
                    .id(widget_id_for_node(id))
                    .height(style.height.unwrap_or(Length::Fixed(110.0)));
                if let Some(ph) = node.attr("placeholder").or(aria.label.as_deref()) {
                    ed = ed.placeholder(ph.to_owned());
                }
                if !is_disabled {
                    ed = ed.on_action(move |action| FyreMessage::TextEditorAction(id, action));
                }
                (
                    ed.into(),
                    None,
                    ConsumedBoxStyle { height: style.height.is_some(), ..ConsumedBoxStyle::default() },
                )
            } else {
                let val = env.tree.display_text_for(id).to_owned();
                (text(val.clone()).size(13).into(), Some(val), ConsumedBoxStyle::default())
            }
        }
        "Checkbox" => {
            let checked = node
                .control_state
                .as_ref()
                .and_then(FyreControlState::as_bool)
                .unwrap_or_else(|| SafeAttributes::presence_bool(&node.attributes, "checked"));
            let label = node
                .attr("label")
                .map(str::to_owned)
                .or_else(|| {
                    let t = env.tree.text_content(id);
                    let trimmed = t.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_owned())
                })
                .or_else(|| aria.label.clone())
                .unwrap_or_default();
            let mut cb = checkbox(checked).label(label.clone());
            if !is_disabled {
                cb = cb.on_toggle(move |v| FyreMessage::ToggleChanged(id, v));
            }
            (cb.into(), Some(label), ConsumedBoxStyle::default())
        }
        "Toggler" | "Toggle" => {
            let is_on = node
                .control_state
                .as_ref()
                .and_then(FyreControlState::as_bool)
                .unwrap_or_else(|| {
                    SafeAttributes::explicit_bool(
                        &node.attributes,
                        "isOn",
                        SafeAttributes::presence_bool(&node.attributes, "checked"),
                    )
                });
            let label = node
                .attr("label")
                .map(str::to_owned)
                .or_else(|| {
                    let t = env.tree.text_content(id);
                    let trimmed = t.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_owned())
                })
                .or_else(|| aria.label.clone())
                .unwrap_or_default();
            let mut tg = toggler(is_on).label(label.clone());
            if !is_disabled {
                tg = tg.on_toggle(move |v| FyreMessage::ToggleChanged(id, v));
            }
            (tg.into(), Some(label), ConsumedBoxStyle::default())
        }
        "Radio" => {
            let value = node.attr("value").unwrap_or("option").to_owned();
            let is_selected = is_radio_selected(node);
            let label = node
                .attr("label")
                .or(aria.label.as_deref())
                .map(str::to_owned)
                .unwrap_or_else(|| value.clone());
            let mut r = radio(label.clone(), true, is_selected.then_some(true), move |_| {
                if is_disabled {
                    FyreMessage::NoOp
                } else {
                    FyreMessage::RadioSelected(id, value.clone())
                }
            });
            if is_disabled {
                r = r.style(move |theme, status| {
                    let mut st = radio::default(theme, status);
                    st.dot_color.a *= 0.45;
                    st.border_color.a *= 0.45;
                    st.text_color = Some(apply_opacity(palette.text_muted, 0.6));
                    st
                });
            }
            (r.into(), Some(label), ConsumedBoxStyle::default())
        }
        "Slider" | "VerticalSlider" => {
            let (min_v, max_v) =
                SafeAttributes::closed_range(&node.attributes, 0.0, 100.0, id, &mut diags);
            let step = SafeAttributes::finite_f64(&node.attributes, "step", 1.0, id, &mut diags)
                .abs()
                .max(0.01);
            let cur = node
                .control_state
                .as_ref()
                .and_then(FyreControlState::as_number)
                .unwrap_or_else(|| {
                    SafeAttributes::finite_f64(&node.attributes, "value", min_v, id, &mut diags)
                })
                .clamp(min_v, max_v);
            if tag == "VerticalSlider" {
                let vs = vertical_slider(min_v..=max_v, cur, move |v| {
                    if is_disabled { FyreMessage::NoOp } else { FyreMessage::NumericChanged(id, v) }
                })
                .step(step)
                .height(style.height.unwrap_or(Length::Fixed(120.0)));
                (
                    vs.into(),
                    None,
                    ConsumedBoxStyle { height: style.height.is_some(), ..ConsumedBoxStyle::default() },
                )
            } else {
                let sl = slider(min_v..=max_v, cur, move |v| {
                    if is_disabled { FyreMessage::NoOp } else { FyreMessage::NumericChanged(id, v) }
                })
                .step(step);
                (sl.into(), None, ConsumedBoxStyle::default())
            }
        }
        "Stepper" => {
            let (min_v, max_v) =
                SafeAttributes::closed_range(&node.attributes, 0.0, 100.0, id, &mut diags);
            let step = SafeAttributes::finite_f64(&node.attributes, "step", 1.0, id, &mut diags)
                .abs()
                .max(0.01);
            let cur = node
                .control_state
                .as_ref()
                .and_then(FyreControlState::as_number)
                .unwrap_or_else(|| {
                    SafeAttributes::finite_f64(&node.attributes, "value", min_v, id, &mut diags)
                })
                .clamp(min_v, max_v);
            let label = node.attr("label").or(aria.label.as_deref()).unwrap_or("Value");
            let dec = (cur - step).clamp(min_v, max_v);
            let inc = (cur + step).clamp(min_v, max_v);
            let el = row![
                text(format!("{label}: {cur:.0}")).size(14),
                button(text("-").size(14))
                    .padding(Padding::from([4, 10]))
                    .on_press_maybe(
                        (!is_disabled && cur > min_v)
                            .then_some(FyreMessage::NumericChanged(id, dec))
                    ),
                button(text("+").size(14))
                    .padding(Padding::from([4, 10]))
                    .on_press_maybe(
                        (!is_disabled && cur < max_v)
                            .then_some(FyreMessage::NumericChanged(id, inc))
                    ),
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            (el.into(), Some(format!("{label}: {cur:.0}")), ConsumedBoxStyle::default())
        }
        "PickList" | "Picker" => {
            let options = parse_options_list(node, env.tree);
            let selected = node
                .control_state
                .as_ref()
                .and_then(FyreControlState::as_selection)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| node.attr("selection").filter(|s| !s.is_empty()).map(str::to_owned));
            let pl = pick_list(options, selected, move |sel| {
                if is_disabled { FyreMessage::NoOp } else { FyreMessage::SelectionChanged(id, sel) }
            })
            .placeholder(
                node.attr("placeholder")
                    .or(aria.label.as_deref())
                    .unwrap_or("Select...")
                    .to_owned(),
            );
            (pl.into(), None, ConsumedBoxStyle::default())
        }
        "ComboBox" => {
            let selected = node
                .control_state
                .as_ref()
                .and_then(FyreControlState::as_selection)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| node.attr("selection").filter(|s| !s.is_empty()).map(str::to_owned));
            let placeholder = node
                .attr("placeholder")
                .or(aria.label.as_deref())
                .unwrap_or("Search...");
            if let Some((_, cb_state)) = env.state.combo_boxes.get(&id) {
                let cb = combo_box(cb_state, placeholder, selected.as_ref(), move |sel| {
                    if is_disabled {
                        FyreMessage::NoOp
                    } else {
                        FyreMessage::SelectionChanged(id, sel)
                    }
                });
                (cb.into(), selected, ConsumedBoxStyle::default())
            } else {
                let options = parse_options_list(node, env.tree);
                let pl = pick_list(options, selected, move |sel| {
                    if is_disabled {
                        FyreMessage::NoOp
                    } else {
                        FyreMessage::SelectionChanged(id, sel)
                    }
                });
                (pl.into(), None, ConsumedBoxStyle::default())
            }
        }

        // ---- Indicators & Feedback ----
        "ProgressBar" | "ProgressView" | "Gauge" => {
            let (min_v, max_v) =
                SafeAttributes::closed_range(&node.attributes, 0.0, 1.0, id, &mut diags);
            let indeterminate = SafeAttributes::presence_bool(&node.attributes, "indeterminate");
            if indeterminate {
                let bar = canvas(FyreIndeterminateBarCanvas {
                    tick: env.state.animation_tick,
                    reduced_motion: env.state.reduced_motion,
                    track_color: palette.border,
                    accent_color: palette.accent,
                })
                .width(Length::Fill)
                .height(Length::Fixed(10.0));
                if let Some(label) = node.attr("label") {
                    let status_note = if env.state.reduced_motion {
                        format!("{label} (reduced-motion)")
                    } else {
                        format!("{label} (in progress)")
                    };
                    (
                        column![text(status_note.clone()).size(13), bar]
                            .spacing(6)
                            .width(Length::Fill)
                            .into(),
                        Some(status_note),
                        ConsumedBoxStyle::default(),
                    )
                } else {
                    (bar.into(), None, ConsumedBoxStyle::default())
                }
            } else {
                let val = node
                    .control_state
                    .as_ref()
                    .and_then(FyreControlState::as_number)
                    .unwrap_or_else(|| {
                        SafeAttributes::finite_f64(&node.attributes, "value", min_v, id, &mut diags)
                    })
                    .clamp(min_v, max_v);
                #[allow(clippy::cast_possible_truncation)]
                let bar = progress_bar((min_v as f32)..=(max_v as f32), val as f32)
                    .girth(if tag == "Gauge" { 12.0 } else { 8.0 });
                if let Some(label) = node.attr("label") {
                    let unit = node.attr("unit").unwrap_or("");
                    let pct = ((val - min_v) / (max_v - min_v) * 100.0).round();
                    let caption = if unit.is_empty() {
                        format!("{label} ({pct:.0}%)")
                    } else {
                        format!("{label}: {val:.0}{unit}")
                    };
                    (
                        column![text(caption.clone()).size(13), bar]
                            .spacing(6)
                            .width(Length::Fill)
                            .into(),
                        Some(caption),
                        ConsumedBoxStyle::default(),
                    )
                } else {
                    (bar.into(), None, ConsumedBoxStyle::default())
                }
            }
        }

        // ---- Graphics, Canvas & Shapes ----
        "Canvas" | "Rectangle" | "RoundedRectangle" | "Circle" | "Capsule" => {
            let w = SafeAttributes::non_negative_f32(&node.attributes, "width", 180.0, id, &mut diags)
                .max(12.0);
            let h = SafeAttributes::non_negative_f32(
                &node.attributes,
                "height",
                if tag == "Circle" { w } else { 80.0 },
                id,
                &mut diags,
            )
            .max(12.0);
            let radius = SafeAttributes::non_negative_f32(
                &node.attributes,
                "cornerRadius",
                if tag == "Capsule" { h / 2.0 } else { 12.0 },
                id,
                &mut diags,
            );
            let fill = apply_opacity(
                style
                    .shape_fill
                    .or_else(|| node.attr("fill").and_then(crate::style::parse_color))
                    .or(style.background)
                    .unwrap_or(palette.accent),
                opacity,
            );
            let stroke = style
                .shape_stroke
                .or_else(|| node.attr("stroke").and_then(crate::style::parse_color))
                .or(style.border_color)
                .map(|c| apply_opacity(c, opacity));
            let stroke_width = style.shape_stroke_width.or(style.border_width).unwrap_or(2.0);
            let mode = node.attr("mode").unwrap_or("").to_owned();
            let cache = env.state.canvas_caches.get(&id).map(|(_, c)| c);
            let shape_prog = FyreShapeCanvas {
                kind: tag.to_owned(),
                mode,
                fill,
                stroke,
                stroke_width,
                corner_radius: radius,
                tick: env.state.animation_tick,
                reduced_motion: env.state.reduced_motion,
                grid_color: palette.border,
                cache,
            };
            let cv = canvas(shape_prog)
                .width(style.width.unwrap_or(Length::Fixed(w)))
                .height(style.height.unwrap_or(Length::Fixed(h)));
            (
                cv.into(),
                None,
                ConsumedBoxStyle {
                    width: style.width.is_some(),
                    height: style.height.is_some(),
                    ..ConsumedBoxStyle::default()
                },
            )
        }

        // ---- Media, AsyncImage, Svg, FontFace ----
        "Image" | "AsyncImage" => {
            let (phase, has_slot) = match plan {
                BuiltinPlan::AsyncImage { phase, has_slot } => (phase, has_slot),
                _ => (AsyncImagePhase::Empty, false),
            };
            let slot_el = has_slot.then(|| results.pop().unwrap_or_else(|| space().into()));
            let alt = node
                .attr("alt")
                .or(aria.label.as_deref())
                .unwrap_or("Image")
                .to_owned();
            let default_w = if style.image_resizable && node.attr("width").is_none() {
                Length::Fill
            } else {
                Length::Fixed(
                    SafeAttributes::non_negative_f32(&node.attributes, "width", 160.0, id, &mut diags)
                        .max(16.0),
                )
            };
            let default_h = if style.image_resizable && node.attr("height").is_none() {
                Length::Fill
            } else {
                Length::Fixed(
                    SafeAttributes::non_negative_f32(&node.attributes, "height", 100.0, id, &mut diags)
                        .max(16.0),
                )
            };
            let w = style.width.unwrap_or(default_w);
            let h = style.height.unwrap_or(default_h);
            let fit = parse_content_fit(style.image_content_fit.as_deref());
            let consumed = ConsumedBoxStyle {
                width: style.width.is_some(),
                height: style.height.is_some(),
                ..ConsumedBoxStyle::default()
            };
            match phase {
                AsyncImagePhase::Success(handle) => {
                    let img_el = image(handle)
                        .width(w)
                        .height(h)
                        .content_fit(fit)
                        .opacity(opacity);
                    if let Some(s_el) = slot_el {
                        (column![img_el, s_el].spacing(6).into(), Some(alt), consumed)
                    } else {
                        (img_el.into(), Some(alt), consumed)
                    }
                }
                AsyncImagePhase::Empty => {
                    if let Some(s_el) = slot_el {
                        (s_el, Some(alt), consumed)
                    } else {
                        (
                            container(
                                text(format!("Loading {alt}...")).size(12).color(palette.text_muted),
                            )
                            .padding(12)
                            .width(w)
                            .height(h)
                            .into(),
                            Some(alt),
                            consumed,
                        )
                    }
                }
                AsyncImagePhase::Failure(err) => {
                    if let Some(s_el) = slot_el {
                        (s_el, Some(alt), consumed)
                    } else {
                        (
                            container(
                                text(format!("[{alt}: {err}]"))
                                    .size(12)
                                    .color(Color::from_rgb8(220, 38, 38)),
                            )
                            .padding(10)
                            .width(w)
                            .into(),
                            Some(alt),
                            consumed,
                        )
                    }
                }
            }
        }
        "Svg" => {
            let alt = node
                .attr("alt")
                .or(aria.label.as_deref())
                .unwrap_or("Vector")
                .to_owned();
            let default_w = if style.image_resizable && node.attr("width").is_none() {
                Length::Fill
            } else {
                Length::Fixed(
                    SafeAttributes::non_negative_f32(&node.attributes, "width", 48.0, id, &mut diags)
                        .max(12.0),
                )
            };
            let default_h = if style.image_resizable && node.attr("height").is_none() {
                Length::Fill
            } else {
                Length::Fixed(
                    SafeAttributes::non_negative_f32(&node.attributes, "height", 48.0, id, &mut diags)
                        .max(12.0),
                )
            };
            let w = style.width.unwrap_or(default_w);
            let h = style.height.unwrap_or(default_h);
            let fit = parse_content_fit(style.image_content_fit.as_deref());
            let cached_handle = env.state.svg_handles.get(&id).map(|(_, hdl)| hdl.clone()).or_else(|| {
                let svg_bytes: Option<Vec<u8>> = node
                    .attr("data")
                    .map(|s| s.as_bytes().to_vec())
                    .or_else(|| {
                        let text_body = env.tree.text_content(id);
                        text_body.trim().starts_with("<svg").then(|| text_body.into_bytes())
                    });
                svg_bytes.map(svg::Handle::from_memory)
            });
            let consumed = ConsumedBoxStyle {
                width: style.width.is_some(),
                height: style.height.is_some(),
                ..ConsumedBoxStyle::default()
            };
            if let Some(handle) = cached_handle {
                (
                    svg(handle).width(w).height(h).content_fit(fit).opacity(opacity).into(),
                    Some(alt),
                    consumed,
                )
            } else {
                (
                    container(text(format!("[SVG: {alt}]")).size(12).color(palette.text_muted))
                        .padding(8)
                        .into(),
                    Some(alt),
                    consumed,
                )
            }
        }
        "FontFace" => (
            space().width(Length::Fixed(0.0)).height(Length::Fixed(0.0)).into(),
            None,
            ConsumedBoxStyle::default(),
        ),
        "ContentUnavailableView" => {
            let has_actions = match plan {
                BuiltinPlan::ContentUnavailable { has_actions } => has_actions,
                _ => false,
            };
            let actions_el = has_actions.then(|| results.pop().unwrap_or_else(|| space().into()));
            let title = node.attr("title").unwrap_or("Nothing Here").to_owned();
            let desc = node.attr("description").unwrap_or("").to_owned();
            let mut col = column![
                text(title.clone())
                    .size(18)
                    .font(Font { weight: font::Weight::Bold, ..Font::DEFAULT }),
                text(desc).size(13).color(palette.text_muted),
            ]
            .spacing(8)
            .align_x(Alignment::Center);
            if let Some(a_el) = actions_el {
                col = col.push(a_el);
            }
            (
                container(col).padding(24).width(Length::Fill).into(),
                Some(title),
                ConsumedBoxStyle::default(),
            )
        }

        // ---- Advanced Composable Widgets: Virtualized Table, PaneGrid & Animators ----
        "Table" => {
            let mut col_headers: Vec<String> = Vec::new();
            let mut row_node_ids: Vec<FyreNodeId> = Vec::new();
            for &cid in &node.child_ids {
                let Some(child) = env.tree.node(cid) else {
                    continue;
                };
                match child.tag.as_str() {
                    "TableColumn" => {
                        if col_headers.len() >= MAX_TABLE_COLUMNS {
                            diags.push(
                                FyreDiagnostic::warning(
                                    diag_codes::VIEW_CONSTRAINT,
                                    format!(
                                        "<Table> exceeded {MAX_TABLE_COLUMNS} <TableColumn> structural cap; truncating extras"
                                    ),
                                )
                                .with_node(id),
                            );
                        } else {
                            let h = child
                                .attr("title")
                                .map(str::to_owned)
                                .unwrap_or_else(|| env.tree.text_content(cid).trim().to_owned());
                            col_headers.push(h);
                        }
                    }
                    "TableRow" => {
                        row_node_ids.push(cid);
                    }
                    _ => {}
                }
            }
            if col_headers.is_empty() {
                col_headers.push("Column".to_owned());
            }

            let scroll = env.scroll_metrics_for(id);
            let row_h = SafeAttributes::non_negative_f32(
                &node.attributes,
                "rowHeight",
                36.0,
                id,
                &mut diags,
            )
            .max(16.0);
            let vp_h = resolve_virtual_viewport_height(node, style, scroll, id, &mut diags);
            let window = compute_virtual_window(
                row_node_ids.len(),
                scroll.offset_y,
                vp_h,
                row_h,
                DEFAULT_VIRTUAL_OVERSCAN,
            );
            env.record_virtual_window(id, window);

            let mut rows_data: Vec<Vec<String>> = Vec::with_capacity(window.rendered_items);
            for &row_id in &row_node_ids[window.start_index..window.end_index] {
                let Some(row_node) = env.tree.node(row_id) else {
                    continue;
                };
                let mut cells = Vec::new();
                for &cell_id in &row_node.child_ids {
                    if let Some(cell) = env.tree.node(cell_id)
                        && cell.tag == "TableCell"
                    {
                        cells.push(env.tree.text_content(cell_id).trim().to_owned());
                    }
                }
                if cells.is_empty() {
                    diags.push(
                        FyreDiagnostic::warning(
                            diag_codes::VIEW_CONSTRAINT,
                            "<TableRow> has 0 <TableCell> children".to_owned(),
                        )
                        .with_node(row_id),
                    );
                } else {
                    rows_data.push(cells);
                }
            }

            let columns_spec: Vec<_> = col_headers
                .into_iter()
                .enumerate()
                .map(|(col_idx, hdr)| {
                    table::column(
                        text(hdr)
                            .size(13)
                            .font(Font { weight: font::Weight::Bold, ..Font::DEFAULT }),
                        move |row_vals: Vec<String>| {
                            text(row_vals.get(col_idx).cloned().unwrap_or_default()).size(13)
                        },
                    )
                })
                .collect();
            let tbl: Element<'a, FyreMessage> =
                table::table(columns_spec, rows_data).width(Length::Fill).into();

            if row_node_ids.len() > VIRTUALIZATION_THRESHOLD {
                let mut stacked: Vec<Element<'a, FyreMessage>> = Vec::with_capacity(3);
                if window.top_spacer_px > 0 {
                    #[allow(clippy::cast_precision_loss)]
                    stacked.push(
                        space::vertical()
                            .height(Length::Fixed(window.top_spacer_px as f32))
                            .into(),
                    );
                }
                stacked.push(tbl);
                if window.bottom_spacer_px > 0 {
                    #[allow(clippy::cast_precision_loss)]
                    stacked.push(
                        space::vertical()
                            .height(Length::Fixed(window.bottom_spacer_px as f32))
                            .into(),
                    );
                }
                let table_height = style
                    .height
                    .or_else(|| {
                        node.attr("height").map(|_| {
                            Length::Fixed(
                                SafeAttributes::non_negative_f32(
                                    &node.attributes,
                                    "height",
                                    320.0,
                                    id,
                                    &mut diags,
                                )
                                .max(60.0),
                            )
                        })
                    })
                    .unwrap_or(Length::Fixed(320.0));
                (
                    scrollable(column(stacked).width(Length::Fill))
                        .id(widget_id_for_node(id))
                        .width(style.width.unwrap_or(Length::Fill))
                        .height(table_height)
                        .on_scroll(move |vp| scroll_viewport_to_msg(id, vp))
                        .into(),
                    None,
                    ConsumedBoxStyle { width: true, height: true, ..ConsumedBoxStyle::default() },
                )
            } else {
                (tbl, None, ConsumedBoxStyle::default())
            }
        }
        "TableColumn" | "TableRow" | "TableCell" => {
            let t = env.tree.text_content(id);
            (text(t.clone()).size(13).into(), Some(t), ConsumedBoxStyle::default())
        }
        "PaneGrid" => {
            let (pane_titles, child_count) = match plan {
                BuiltinPlan::PaneGrid { pane_titles, child_count } => (pane_titles, child_count),
                _ => (Vec::new(), 0),
            };
            let kids = split_last(results, child_count);
            if let Some(pg_state) = env.state.pane_grids.get(&id) {
                let slots: RefCell<Vec<Option<Element<'a, FyreMessage>>>> =
                    RefCell::new(kids.into_iter().map(Some).collect());
                let pg = pane_grid(pg_state, move |_pane, &pane_idx, _is_maximized| {
                    let title = pane_titles
                        .get(pane_idx)
                        .cloned()
                        .unwrap_or_else(|| format!("Pane {}", pane_idx + 1));
                    let body_el = slots
                        .borrow_mut()
                        .get_mut(pane_idx)
                        .and_then(Option::take)
                        .unwrap_or_else(|| text(format!("Pane {}", pane_idx + 1)).size(13).into());
                    let title_bar = pane_grid::TitleBar::new(
                        text(title)
                            .size(12)
                            .font(Font { weight: font::Weight::Semibold, ..Font::DEFAULT })
                            .color(palette.text_primary),
                    )
                    .padding(Padding::from([6, 10]))
                    .style(move |_| container::Style {
                        background: Some(Background::Color(palette.surface_elevated)),
                        border: Border { color: palette.border, width: 1.0, radius: 0.0.into() },
                        ..Default::default()
                    });
                    pane_grid::Content::new(
                        container(body_el)
                            .padding(12)
                            .width(Length::Fill)
                            .height(Length::Fill),
                    )
                    .title_bar(title_bar)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(palette.card_bg)),
                        border: Border { color: palette.border, width: 1.0, radius: 8.0.into() },
                        ..Default::default()
                    })
                })
                .height(style.height.unwrap_or(Length::Fixed(190.0)))
                .on_resize(8, move |ev| FyreMessage::PaneResized(id, ev));
                (
                    pg.into(),
                    None,
                    ConsumedBoxStyle { height: style.height.is_some(), ..ConsumedBoxStyle::default() },
                )
            } else {
                (row(kids).spacing(8).width(Length::Fill).into(), None, ConsumedBoxStyle::default())
            }
        }
        "PhaseAnimator" | "KeyframeAnimator" => {
            let count = match plan {
                BuiltinPlan::VisibleChildren { count } => count,
                _ => 0,
            };
            let kids = split_last(results, count);
            let is_keyframe = tag == "KeyframeAnimator";
            let phases: Vec<&str> = node
                .attr("phases")
                .or_else(|| node.attr("keyframes"))
                .unwrap_or(if is_keyframe {
                    "0ms,150ms,300ms"
                } else {
                    "Idle,Expanding,Glow,Settled"
                })
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let phase_count = phases.len().max(1);
            let active_idx = if env.state.reduced_motion {
                phase_count - 1
            } else {
                env.state.animation_phase % phase_count
            };
            let phase_name = phases.get(active_idx).copied().unwrap_or("Settled");
            let motion_note = if env.state.reduced_motion {
                format!("{tag} [{phase_name}] (reduced-motion: settled)")
            } else {
                format!("{tag} [{phase_name}]")
            };

            let phase_pills: Vec<Element<'a, FyreMessage>> = phases
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    let active = i == active_idx;
                    let pill_bg = if active { palette.accent } else { palette.surface_elevated };
                    let pill_fg = if active { Color::WHITE } else { palette.text_muted };
                    container(text((*name).to_owned()).size(11).color(pill_fg))
                        .padding(Padding::from([3, 8]))
                        .style(move |_| container::Style {
                            background: Some(Background::Color(pill_bg)),
                            border: Border {
                                color: if active { palette.accent } else { palette.border },
                                width: 1.0,
                                radius: 999.0.into(),
                            },
                            ..Default::default()
                        })
                        .into()
                })
                .collect();

            let visualizer = canvas(FyreAnimatorCanvas {
                is_keyframe,
                tick: env.state.animation_tick,
                phase_idx: active_idx,
                phase_count,
                reduced_motion: env.state.reduced_motion,
                accent: palette.accent,
                track: palette.border,
                surface: palette.surface_elevated,
            })
            .width(Length::Fill)
            .height(Length::Fixed(44.0));

            let mut col = column![
                row![
                    text(motion_note.clone()).size(12).color(palette.accent),
                    row(phase_pills).spacing(6).wrap().vertical_spacing(4),
                ]
                .spacing(10)
                .wrap()
                .vertical_spacing(6),
                visualizer,
            ]
            .spacing(8);
            for k in kids {
                col = col.push(k);
            }
            (col.width(Length::Fill).into(), Some(motion_note), ConsumedBoxStyle::default())
        }
        _ => {
            let count = match plan {
                BuiltinPlan::VisibleChildren { count } => count,
                _ => 0,
            };
            let kids = split_last(results, count);
            (column(kids).spacing(6).into(), None, ConsumedBoxStyle::default())
        }
    };

    env.push_diags(diags);
    result
}

fn scroll_viewport_to_msg(id: FyreNodeId, vp: scrollable::Viewport) -> FyreMessage {
    let off = vp.absolute_offset();
    let b = vp.bounds();
    let cb = vp.content_bounds();
    FyreMessage::Scrolled(
        id,
        FyreScrollMetrics {
            offset_x: f64::from(off.x),
            offset_y: f64::from(off.y),
            content_width: f64::from(cb.width),
            content_height: f64::from(cb.height),
            viewport_width: f64::from(b.width),
            viewport_height: f64::from(b.height),
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn wrap_with_style_and_probe<'a, T: NodeTreeView>(
    env: &RenderEnv<'a, T>,
    node: &'a FyreNode,
    style: &IcedComputedStyle,
    aria: Option<&FyreAriaMetadata>,
    consumed: ConsumedBoxStyle,
    mut element: Element<'a, FyreMessage>,
    rendered_text: Option<String>,
    overlay_el: Option<Element<'a, FyreMessage>>,
    sheet_el: Option<Element<'a, FyreMessage>>,
    cover_el: Option<Element<'a, FyreMessage>>,
    depth: usize,
) -> Element<'a, FyreMessage> {
    let palette = ThemePalette::for_mode(env.state.dark_theme);
    let opacity = style.opacity.unwrap_or(1.0).clamp(0.0, 1.0);

    // Strictly unidirectional `.searchable(text)` modifier -> emits upward `CustomEvent("input")`.
    if let Some(ref current_val) = style.searchable_text {
        let nid = node.id;
        let search_input = text_input("Search...", current_val)
            .padding(8)
            .on_input(move |val| {
                let mut detail = String::from("{\"value\":");
                write_json_string(&mut detail, &val);
                detail.push('}');
                FyreMessage::CustomEvent {
                    node_id: nid,
                    name: "input".to_owned(),
                    detail_json: Some(detail),
                }
            });
        element = column![search_input, element].spacing(8).width(Length::Fill).into();
    }

    // Handle `:slotName` overlay modifier.
    if let Some(ov) = overlay_el {
        element = stack![element, ov].into();
    }

    // Strictly unidirectional `.sheet(isPresented, :slot)` -> Dismiss emits upward `CustomEvent("dismiss")`.
    if let Some(sheet_body) = sheet_el {
        let nid = node.id;
        let sheet_card = container(
            column![
                row![
                    text("Sheet").size(13).color(palette.text_primary),
                    space::horizontal(),
                    button(text("Dismiss").size(12))
                        .padding(Padding::from([4, 10]))
                        .style(button::secondary)
                        .on_press(FyreMessage::CustomEvent {
                            node_id: nid,
                            name: "dismiss".to_owned(),
                            detail_json: Some("{\"presentation\":\"sheet\"}".to_owned()),
                        }),
                ]
                .align_y(Alignment::Center),
                rule::horizontal(1),
                sheet_body,
            ]
            .spacing(10),
        )
        .max_width(560.0)
        .padding(16)
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.surface_elevated)),
            border: Border { color: palette.border, width: 1.0, radius: 14.0.into() },
            ..Default::default()
        });
        let scrim = container(sheet_card)
            .width(Length::Fill)
            .height(Length::Fill)
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .padding(24)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba8(2, 6, 23, 0.58))),
                ..Default::default()
            });
        element = stack![element, scrim].into();
    }

    // Strictly unidirectional `.full_screen_cover(isPresented, :slot)` -> Dismiss emits upward `CustomEvent("dismiss")`.
    if let Some(cover_body) = cover_el {
        let nid = node.id;
        let cover = container(
            column![
                row![
                    text("Full-Screen Cover").size(14).color(palette.text_primary),
                    space::horizontal(),
                    button(text("Dismiss").size(12))
                        .padding(Padding::from([4, 10]))
                        .style(button::secondary)
                        .on_press(FyreMessage::CustomEvent {
                            node_id: nid,
                            name: "dismiss".to_owned(),
                            detail_json: Some("{\"presentation\":\"fullScreenCover\"}".to_owned()),
                        }),
                ]
                .align_y(Alignment::Center),
                rule::horizontal(1),
                cover_body,
            ]
            .spacing(12)
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(20)
        .style(move |_| container::Style {
            background: Some(Background::Color(palette.surface_elevated)),
            ..Default::default()
        });
        element = stack![element, cover].into();
    }

    // Apply explicit tooltip modifier or accessible `aria-description` tooltip fallback.
    let tip_source = style
        .tooltip_text
        .as_deref()
        .or_else(|| aria.and_then(|a| a.description.as_deref()));
    if let Some(tip) = tip_source
        && depth < MAX_ICED_WIDGET_NESTING
    {
        let tip_el = container(text(tip.to_owned()).size(12).color(Color::WHITE))
            .padding(Padding::from([4, 8]))
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgb8(15, 23, 42))),
                border: Border { radius: 6.0.into(), ..Default::default() },
                ..Default::default()
            });
        element = tooltip(element, tip_el, tooltip::Position::Top).into();
    }

    // Apply container box styling ONLY for properties not already consumed by Card/Badge/Button.
    let apply_padding = !consumed.padding && style.padding.is_some();
    let apply_bg = !consumed.background && style.background.is_some();
    let apply_border = !consumed.border
        && (style.border_width.is_some()
            || style.border_color.is_some()
            || style.border_radius.is_some());
    let apply_shadow = !consumed.shadow && style.shadow.is_some();
    let apply_width = !consumed.width && style.width.is_some();
    let apply_height = !consumed.height && style.height.is_some();

    let needs_container = apply_padding
        || apply_bg
        || apply_border
        || apply_shadow
        || apply_width
        || apply_height
        || style.max_width.is_some()
        || style.max_height.is_some()
        || style.align_x.is_some()
        || style.align_y.is_some()
        || style.clip
        || (!consumed.background && style.opacity.is_some());

    if needs_container && depth < MAX_ICED_WIDGET_NESTING {
        let mut box_el = container(element);
        if apply_padding
            && let Some(pad) = style.padding
        {
            box_el = box_el.padding(pad);
        }
        if apply_width
            && let Some(w) = style.width
        {
            box_el = box_el.width(w);
        }
        if apply_height
            && let Some(h) = style.height
        {
            box_el = box_el.height(h);
        }
        if let Some(mw) = style.max_width {
            box_el = box_el.max_width(mw);
        }
        if let Some(mh) = style.max_height {
            box_el = box_el.max_height(mh);
        }
        if let Some(ax) = style.align_x {
            box_el = box_el.align_x(ax);
        }
        if let Some(ay) = style.align_y {
            box_el = box_el.align_y(ay);
        }
        if style.clip {
            box_el = box_el.clip(true);
        }
        let bg = if apply_bg {
            style.background.map(|c| apply_opacity(c, opacity))
        } else {
            None
        };
        let border_w = if apply_border { style.border_width.unwrap_or(0.0) } else { 0.0 };
        let border_c = if apply_border {
            apply_opacity(style.border_color.unwrap_or(Color::TRANSPARENT), opacity)
        } else {
            Color::TRANSPARENT
        };
        let radius = if apply_border { style.border_radius.unwrap_or(0.0) } else { 0.0 };
        let mut shadow =
            if apply_shadow { style.shadow.unwrap_or_default() } else { Default::default() };
        shadow.color = apply_opacity(shadow.color, opacity);
        let text_col = if !consumed.background {
            style.color.map(|c| apply_opacity(c, opacity))
        } else {
            None
        };
        if bg.is_some() || border_w > 0.0 || radius > 0.0 || apply_shadow || text_col.is_some() {
            box_el = box_el.style(move |_| container::Style {
                text_color: text_col,
                background: bg.map(Background::Color),
                border: Border { color: border_c, width: border_w, radius: radius.into() },
                shadow,
                ..Default::default()
            });
        }
        element = box_el.into();
    }

    // Apply `.min_width(...)` / `.min_height(...)` constraint wrapper when requested.
    if (style.min_width.is_some() || style.min_height.is_some())
        && depth < MAX_ICED_WIDGET_NESTING
    {
        element = Element::new(MinSizeBox {
            content: element,
            min_width: style.min_width.unwrap_or(0.0),
            min_height: style.min_height.unwrap_or(0.0),
        });
    }

    // Wrap with mouse_area if `.on_press(...)` or `.on_hover(...)` modifier was attached.
    if style.on_press_event.is_some() || style.on_hover_event.is_some() {
        let nid = node.id;
        let mut ma = mouse_area(element);
        if let Some(ref ev) = style.on_press_event {
            ma = ma.on_press(FyreMessage::CustomEvent {
                node_id: nid,
                name: ev.clone(),
                detail_json: Some("{\"source\":\"modifier\"}".to_owned()),
            });
        }
        if style.on_hover_event.is_some() {
            ma = ma
                .on_enter(FyreMessage::HoverChanged(nid, true))
                .on_exit(FyreMessage::HoverChanged(nid, false));
        }
        element = ma.into();
    }

    // Attach live GeometryProbe reporting measured screen-space frames into `GeometrySnapshot`
    // while keeping widget nesting strictly bounded for ultra-deep 2,000+ trees.
    if depth < MAX_ICED_WIDGET_NESTING {
        let z = env.next_z();
        Element::new(GeometryProbe {
            content: element,
            node_id: node.id,
            z_order: z,
            rendered_text,
            geometry: Arc::clone(&env.geometry),
        })
    } else {
        element
    }
}

fn apply_opacity(mut color: Color, opacity: f32) -> Color {
    color.a *= opacity.clamp(0.0, 1.0);
    color
}

fn resolve_font(
    family: Option<&str>,
    explicit_weight: Option<font::Weight>,
    bold: bool,
    italic: bool,
) -> Font {
    let mut f = match family.map(str::trim) {
        Some(fam) if fam.eq_ignore_ascii_case("monospace") || fam.eq_ignore_ascii_case("mono") => {
            Font::MONOSPACE
        }
        Some(fam) if fam.eq_ignore_ascii_case("serif") => {
            Font { family: font::Family::Serif, ..Font::DEFAULT }
        }
        Some(fam)
            if fam.eq_ignore_ascii_case("sans-serif")
                || fam.eq_ignore_ascii_case("sans")
                || fam.eq_ignore_ascii_case("system") =>
        {
            Font { family: font::Family::SansSerif, ..Font::DEFAULT }
        }
        Some(fam) if fam.eq_ignore_ascii_case("cursive") => {
            Font { family: font::Family::Cursive, ..Font::DEFAULT }
        }
        Some(fam) if fam.eq_ignore_ascii_case("fantasy") => {
            Font { family: font::Family::Fantasy, ..Font::DEFAULT }
        }
        Some(fam) => intern_font_family(fam).map_or(Font::DEFAULT, Font::with_name),
        None => Font::DEFAULT,
    };
    if let Some(w) = explicit_weight {
        f.weight = w;
    } else if bold {
        f.weight = font::Weight::Bold;
    }
    if italic {
        f.style = font::Style::Italic;
    }
    f
}

fn parse_content_fit(raw: Option<&str>) -> ContentFit {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("cover") => ContentFit::Cover,
        Some("fill" | "stretch" | "fill_bounds") => ContentFit::Fill,
        Some("none") => ContentFit::None,
        Some("scale_down" | "scaledown" | "scale-down") => ContentFit::ScaleDown,
        _ => ContentFit::Contain,
    }
}

fn resolve_text_for_node<T: NodeTreeView>(env: &RenderEnv<'_, T>, node: &FyreNode) -> String {
    if env.is_lifecycle_template
        && let Some(ctx_key) = node.attr("context")
        && let Some(lc) = env.lifecycle_context
    {
        match ctx_key.trim() {
            "errorMessage" => {
                if let Some(ref msg) = lc.error_message {
                    return msg.clone();
                }
            }
            "statusCode" => {
                if let Some(code) = lc.status_code {
                    return code.to_string();
                }
            }
            "failedURL" => {
                if let Some(ref url) = lc.failed_url {
                    return url.clone();
                }
            }
            _ => {}
        }
    }
    let body = env.tree.text_content(node.id);
    body.trim().to_owned()
}

fn parse_options_list<T: NodeTreeView>(node: &FyreNode, tree: &T) -> Vec<String> {
    if let Some(raw) = node.attr("options") {
        let items: Vec<String> = raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        if !items.is_empty() {
            return items;
        }
    }
    let mut from_children = Vec::new();
    for &cid in &node.child_ids {
        if let Some(child) = tree.node(cid)
            && child.kind == FyreNodeKind::Element
        {
            let label = child
                .attr("value")
                .or_else(|| child.attr("label"))
                .map(str::to_owned)
                .unwrap_or_else(|| tree.text_content(cid).trim().to_owned());
            if !label.is_empty() {
                from_children.push(label);
            }
        }
    }
    if from_children.is_empty() {
        vec!["Option A".to_owned(), "Option B".to_owned(), "Option C".to_owned()]
    } else {
        from_children
    }
}

#[derive(Clone, Copy)]
struct ThemePalette {
    card_bg: Color,
    surface_elevated: Color,
    border: Color,
    text_primary: Color,
    text_muted: Color,
    accent: Color,
}

impl ThemePalette {
    const fn for_mode(dark: bool) -> Self {
        if dark {
            Self {
                card_bg: Color::from_rgb(0.11, 0.14, 0.20),
                surface_elevated: Color::from_rgb(0.14, 0.18, 0.26),
                border: Color::from_rgb(0.24, 0.30, 0.40),
                text_primary: Color::from_rgb(0.95, 0.96, 0.98),
                text_muted: Color::from_rgb(0.62, 0.69, 0.78),
                accent: Color::from_rgb(0.98, 0.45, 0.09),
            }
        } else {
            Self {
                card_bg: Color::from_rgb(0.97, 0.98, 0.99),
                surface_elevated: Color::WHITE,
                border: Color::from_rgb(0.80, 0.84, 0.88),
                text_primary: Color::from_rgb(0.06, 0.09, 0.16),
                text_muted: Color::from_rgb(0.28, 0.33, 0.41),
                accent: Color::from_rgb(0.76, 0.25, 0.05),
            }
        }
    }
}

// ============================================================================
// Iced Canvas Programs for Shapes, Animated Charts, Indeterminate Progress & Animators
// ============================================================================

struct FyreShapeCanvas<'a> {
    kind: String,
    mode: String,
    fill: Color,
    stroke: Option<Color>,
    stroke_width: f32,
    corner_radius: f32,
    tick: u64,
    reduced_motion: bool,
    grid_color: Color,
    cache: Option<&'a canvas::Cache>,
}

impl FyreShapeCanvas<'_> {
    fn render_into(&self, frame: &mut canvas::Frame, bounds: Rectangle) {
        let w = bounds.width.max(1.0);
        let h = bounds.height.max(1.0);
        match self.kind.as_str() {
            "Circle" => {
                let r = (w.min(h) / 2.0 - self.stroke_width).max(2.0);
                let circle = canvas::Path::circle(Point::new(w / 2.0, h / 2.0), r);
                frame.fill(&circle, self.fill);
                if let Some(sc) = self.stroke {
                    frame.stroke(
                        &circle,
                        canvas::Stroke::default().with_color(sc).with_width(self.stroke_width),
                    );
                }
            }
            "RoundedRectangle" | "Capsule" => {
                let rad = if self.kind == "Capsule" { h / 2.0 } else { self.corner_radius };
                let path = canvas::Path::rounded_rectangle(
                    Point::new(self.stroke_width, self.stroke_width),
                    Size::new(
                        (w - 2.0 * self.stroke_width).max(1.0),
                        (h - 2.0 * self.stroke_width).max(1.0),
                    ),
                    rad.into(),
                );
                frame.fill(&path, self.fill);
                if let Some(sc) = self.stroke {
                    frame.stroke(
                        &path,
                        canvas::Stroke::default().with_color(sc).with_width(self.stroke_width),
                    );
                }
            }
            "Canvas" if self.mode == "chart" => {
                let guide = canvas::Stroke::default()
                    .with_color(apply_opacity(self.grid_color, 0.55))
                    .with_width(1.0);
                for frac in [0.25f32, 0.50, 0.75, 0.99] {
                    let y = h * frac;
                    let line = canvas::Path::line(Point::new(0.0, y), Point::new(w, y));
                    frame.stroke(&line, guide);
                }
                let bars = [0.38f32, 0.72, 0.55, 0.86, 0.64, 0.80];
                let slot_w = w / bars.len() as f32;
                #[allow(clippy::cast_precision_loss)]
                let t = (self.tick as f32) * 0.08;
                for (i, &ratio) in bars.iter().enumerate() {
                    let wave = if self.reduced_motion {
                        0.0
                    } else {
                        ((t + i as f32 * 0.85).sin()) * 0.11
                    };
                    let animated = (ratio + wave).clamp(0.12, 0.96);
                    let bh = (h - 6.0) * animated;
                    let rect = canvas::Path::rounded_rectangle(
                        Point::new(i as f32 * slot_w + 5.0, h - bh - 2.0),
                        Size::new((slot_w - 10.0).max(4.0), bh.max(2.0)),
                        5.0.into(),
                    );
                    frame.fill(&rect, self.fill);
                    if let Some(sc) = self.stroke {
                        frame.stroke(
                            &rect,
                            canvas::Stroke::default()
                                .with_color(sc)
                                .with_width(self.stroke_width.min(2.0)),
                        );
                    }
                }
            }
            _ => {
                let rect = canvas::Path::rectangle(
                    Point::new(self.stroke_width, self.stroke_width),
                    Size::new(
                        (w - 2.0 * self.stroke_width).max(1.0),
                        (h - 2.0 * self.stroke_width).max(1.0),
                    ),
                );
                frame.fill(&rect, self.fill);
                if let Some(sc) = self.stroke {
                    frame.stroke(
                        &rect,
                        canvas::Stroke::default().with_color(sc).with_width(self.stroke_width),
                    );
                }
            }
        }
    }
}

impl canvas::Program<FyreMessage> for FyreShapeCanvas<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        if let Some(cache) = self.cache {
            let geom = cache.draw(renderer, bounds.size(), |frame| {
                self.render_into(frame, bounds);
            });
            vec![geom]
        } else {
            let mut frame = canvas::Frame::new(renderer, bounds.size());
            self.render_into(&mut frame, bounds);
            vec![frame.into_geometry()]
        }
    }
}

struct FyreIndeterminateBarCanvas {
    tick: u64,
    reduced_motion: bool,
    track_color: Color,
    accent_color: Color,
}

impl canvas::Program<FyreMessage> for FyreIndeterminateBarCanvas {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let w = bounds.width.max(8.0);
        let h = bounds.height.max(4.0);
        let r = h / 2.0;

        let track = canvas::Path::rounded_rectangle(Point::ORIGIN, Size::new(w, h), r.into());
        frame.fill(&track, apply_opacity(self.track_color, 0.5));

        if self.reduced_motion {
            let bar_w = w * 0.36;
            let x = (w - bar_w) * 0.5;
            let pill = canvas::Path::rounded_rectangle(
                Point::new(x, 0.0),
                Size::new(bar_w, h),
                r.into(),
            );
            frame.fill(&pill, apply_opacity(self.accent_color, 0.85));
        } else {
            #[allow(clippy::cast_precision_loss)]
            let t = (self.tick as f32) * 0.075;
            let pos = 0.5 + 0.5 * t.sin();
            let bar_w = (w * (0.22 + 0.10 * (t * 2.0).cos().abs())).min(w);
            let x = pos * (w - bar_w);
            let pill = canvas::Path::rounded_rectangle(
                Point::new(x, 0.0),
                Size::new(bar_w, h),
                r.into(),
            );
            frame.fill(&pill, self.accent_color);
        }
        vec![frame.into_geometry()]
    }
}

struct FyreAnimatorCanvas {
    is_keyframe: bool,
    tick: u64,
    phase_idx: usize,
    phase_count: usize,
    reduced_motion: bool,
    accent: Color,
    track: Color,
    surface: Color,
}

impl canvas::Program<FyreMessage> for FyreAnimatorCanvas {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let w = bounds.width.max(32.0);
        let h = bounds.height.max(24.0);
        let pad = 12.0;
        let span_w = (w - 2.0 * pad).max(16.0);
        let mid_y = h * 0.5;

        let bg = canvas::Path::rounded_rectangle(Point::ORIGIN, Size::new(w, h), 8.0.into());
        frame.fill(&bg, self.surface);
        frame.stroke(
            &bg,
            canvas::Stroke::default()
                .with_color(apply_opacity(self.track, 0.6))
                .with_width(1.0),
        );

        let rail = canvas::Path::rounded_rectangle(
            Point::new(pad, mid_y - 3.0),
            Size::new(span_w, 6.0),
            3.0.into(),
        );
        frame.fill(&rail, apply_opacity(self.track, 0.55));

        #[allow(clippy::cast_precision_loss)]
        let progress = if self.reduced_motion {
            1.0f32
        } else if self.is_keyframe {
            let raw = ((self.tick % 90) as f32) / 90.0;
            let eased = 0.5 - 0.5 * (raw * std::f32::consts::PI * 2.0).cos();
            eased.clamp(0.0, 1.0)
        } else {
            let sub = ((self.tick % 30) as f32) / 30.0;
            let eased_sub = sub * sub * (3.0 - 2.0 * sub);
            let denom = (self.phase_count.max(1)) as f32;
            ((self.phase_idx as f32 + eased_sub) / denom).clamp(0.0, 1.0)
        };

        let active_w = (span_w * progress).max(6.0);
        let filled = canvas::Path::rounded_rectangle(
            Point::new(pad, mid_y - 3.0),
            Size::new(active_w, 6.0),
            3.0.into(),
        );
        frame.fill(&filled, self.accent);

        let orb_x = pad + span_w * progress;
        #[allow(clippy::cast_precision_loss)]
        let pulse = if self.reduced_motion {
            0.0
        } else {
            ((self.tick as f32) * 0.16).sin().abs() * 4.5
        };
        if pulse > 0.2 {
            let halo = canvas::Path::circle(Point::new(orb_x, mid_y), 9.0 + pulse);
            frame.fill(&halo, apply_opacity(self.accent, 0.24));
        }
        let orb = canvas::Path::circle(Point::new(orb_x, mid_y), 8.0);
        frame.fill(&orb, self.accent);
        frame.stroke(
            &orb,
            canvas::Stroke::default().with_color(Color::WHITE).with_width(1.5),
        );

        vec![frame.into_geometry()]
    }
}

// ============================================================================
// MinSize Layout Constraint Wrapper (`.min_width()` / `.min_height()`)
// ============================================================================

struct MinSizeBox<'a, Message> {
    content: Element<'a, Message>,
    min_width: f32,
    min_height: f32,
}

impl<Message> Widget<Message, Theme, iced::Renderer> for MinSizeBox<'_, Message> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let mut constrained = *limits;
        if self.min_width > 0.0 {
            constrained = constrained.min_width(self.min_width);
        }
        if self.min_height > 0.0 {
            constrained = constrained.min_height(self.min_height);
        }
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, &constrained)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &adv_renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content
            .as_widget()
            .draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, iced::Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

// ============================================================================
// Live Geometry Reporting Wrapper (`iced::advanced::Widget`)
// ============================================================================

/// Transparent Iced [`Widget`] wrapper that records real laid-out screen-space bounds
/// directly into `crane-mock`'s thread-safe [`GeometrySnapshot`] (`SPEC.md` §3.6 & §10.4).
pub struct GeometryProbe<'a, Message> {
    content: Element<'a, Message>,
    node_id: FyreNodeId,
    z_order: i64,
    rendered_text: Option<String>,
    geometry: Arc<GeometrySnapshot>,
}

impl<Message> Widget<Message, Theme, iced::Renderer> for GeometryProbe<'_, Message> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &adv_renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let b = layout.bounds();
        if b.width.is_finite() && b.height.is_finite() && b.width > 0.0 && b.height > 0.0 {
            self.geometry.update_node(
                self.node_id,
                FyreRect::new(
                    f64::from(b.x),
                    f64::from(b.y),
                    f64::from(b.width),
                    f64::from(b.height),
                ),
                true,
                self.z_order,
                None,
                self.rendered_text.as_deref(),
            );
        }
        self.content
            .as_widget()
            .draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, iced::Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}
