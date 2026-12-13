//! Reactive document mirror (`FyreNodeStore`), fine-grained observable node (`FyreNode`),
//! and immutable frozen back-stack tree (`FyreNodeSnapshot`).
//!
//! All tree walks, insertions, teardowns, duplicate-ID checks, and snapshot clones are
//! strictly iterative (explicit heap stacks) so trees at depth 2,000+ never overflow the stack.

use std::collections::{BTreeMap, HashMap, HashSet};

use fyre_bridge::{
    FyreControlState, FyreDiagnostic, FyreInteractionStates, FyreNodeId, FyreNodeKind,
    FyreScrollAnchor, FyreSubtreeNode, GeometrySnapshot, RenderCommit, RenderOp, diag_codes,
};

/// Pending programmatic scroll directive emitted by `RenderOp::ScrollTo` / `ScrollIntoView`.
#[derive(Debug, Clone, PartialEq)]
pub enum PendingScrollCommand {
    ScrollTo { node_id: FyreNodeId, x: f64, y: f64, animated: bool },
    ScrollIntoView { node_id: FyreNodeId, anchor: FyreScrollAnchor, animated: bool },
}

/// Fine-grained reactive node stored inside [`FyreNodeStore`].
#[derive(Debug, Clone, PartialEq)]
pub struct FyreNode {
    pub id: FyreNodeId,
    pub kind: FyreNodeKind,
    pub tag_name: String,
    pub text_value: String,
    pub attributes: BTreeMap<String, String>,
    pub control_state: Option<FyreControlState>,
    pub interaction_states: FyreInteractionStates,
    pub resolved_style_statements: Vec<String>,
    pub parent_id: Option<FyreNodeId>,
    pub child_ids: Vec<FyreNodeId>,
    /// Incremented whenever this node mutates so render caches can invalidate finely.
    pub revision: u64,
    /// Generation of cached parsed styles for this node.
    pub style_revision: u64,
}

impl FyreNode {
    #[must_use]
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes.get(name).map(String::as_str)
    }

    #[must_use]
    pub fn inline_style(&self) -> Option<&str> {
        self.attr("style")
    }

    #[must_use]
    pub fn is_disabled(&self) -> bool {
        self.interaction_states.contains(FyreInteractionStates::DISABLED)
            || self.attr("disabled").is_some_and(|v| {
                let l = v.trim().to_ascii_lowercase();
                l.is_empty() || l == "true" || l == "1" || l == "disabled"
            })
            || self
                .attr("aria-disabled")
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
    }
}

/// Immutable frozen snapshot of a [`FyreNodeStore`] tree for back-stack transitions (`SPEC.md` §9.1).
#[derive(Debug, Clone, PartialEq)]
pub struct FyreNodeSnapshot {
    pub root_id: Option<FyreNodeId>,
    pub nodes: HashMap<FyreNodeId, FyreNode>,
}

impl FyreNodeSnapshot {
    #[must_use]
    pub fn node(&self, id: FyreNodeId) -> Option<&FyreNode> {
        self.nodes.get(&id)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Iteratively collects concatenated text content beneath `id`.
    #[must_use]
    pub fn text_content(&self, id: FyreNodeId) -> String {
        let mut out = String::new();
        let mut stack = vec![id];
        while let Some(cur) = stack.pop() {
            let Some(node) = self.nodes.get(&cur) else {
                continue;
            };
            if node.kind == FyreNodeKind::Text {
                out.push_str(&node.text_value);
            }
            for &cid in node.child_ids.iter().rev() {
                stack.push(cid);
            }
        }
        out
    }
}

/// Result of applying an atomic [`RenderCommit`] to [`FyreNodeStore`].
#[derive(Debug, Default)]
pub struct ApplyCommitOutcome {
    pub applied: bool,
    pub needs_resync: bool,
    pub focus_changed: Option<Option<FyreNodeId>>,
    pub scroll_commands: Vec<PendingScrollCommand>,
    pub diagnostics: Vec<FyreDiagnostic>,
}

/// Reactive flat-indexed document tree store mirroring Crane / `crane-mock` `RenderCommit`s.
#[derive(Debug, Clone, Default)]
pub struct FyreNodeStore {
    root_id: Option<FyreNodeId>,
    nodes: HashMap<FyreNodeId, FyreNode>,
    focused_node_id: Option<FyreNodeId>,
    last_applied_sequence: u64,
    next_node_revision: u64,
}

impl FyreNodeStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub const fn root_id(&self) -> Option<FyreNodeId> {
        self.root_id
    }

    #[must_use]
    pub const fn focused_node_id(&self) -> Option<FyreNodeId> {
        self.focused_node_id
    }

    pub fn set_local_focus(&mut self, node_id: Option<FyreNodeId>) {
        if let Some(prev) = self.focused_node_id
            && let Some(node) = self.nodes.get_mut(&prev)
        {
            node.interaction_states.remove(FyreInteractionStates::FOCUS);
            node.interaction_states.remove(FyreInteractionStates::FOCUS_VISIBLE);
        }
        self.focused_node_id = node_id;
        if let Some(next) = node_id
            && let Some(node) = self.nodes.get_mut(&next)
        {
            node.interaction_states.insert(FyreInteractionStates::FOCUS);
            node.interaction_states.insert(FyreInteractionStates::FOCUS_VISIBLE);
        }
    }

    #[must_use]
    pub const fn last_applied_sequence(&self) -> u64 {
        self.last_applied_sequence
    }

    #[must_use]
    pub fn node(&self, id: FyreNodeId) -> Option<&FyreNode> {
        self.nodes.get(&id)
    }

    pub fn node_mut(&mut self, id: FyreNodeId) -> Option<&mut FyreNode> {
        self.nodes.get_mut(&id)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    #[must_use]
    pub fn has_rendered_body(&self) -> bool {
        self.root_id.is_some() && !self.nodes.is_empty()
    }

    /// Finds the first element node whose XML `id` attribute matches `attr_id`.
    #[must_use]
    pub fn find_by_attr_id(&self, attr_id: &str) -> Option<FyreNodeId> {
        let root = self.root_id?;
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let Some(node) = self.nodes.get(&id) else {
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

    /// Iteratively collects concatenated text content beneath `id`.
    #[must_use]
    pub fn text_content(&self, id: FyreNodeId) -> String {
        let mut out = String::new();
        let mut stack = vec![id];
        while let Some(cur) = stack.pop() {
            let Some(node) = self.nodes.get(&cur) else {
                continue;
            };
            if node.kind == FyreNodeKind::Text {
                out.push_str(&node.text_value);
            }
            for &cid in node.child_ids.iter().rev() {
                stack.push(cid);
            }
        }
        out
    }

    /// Finds a direct child carrying `template="slot_name"`.
    #[must_use]
    pub fn find_slot_child(&self, parent_id: FyreNodeId, slot_name: &str) -> Option<FyreNodeId> {
        let parent = self.nodes.get(&parent_id)?;
        parent.child_ids.iter().copied().find(|&cid| {
            self.nodes
                .get(&cid)
                .is_some_and(|c| c.kind == FyreNodeKind::Element && c.attr("template") == Some(slot_name))
        })
    }

    /// Iteratively captures an immutable [`FyreNodeSnapshot`] of the active tree (2,000+ depth safe).
    #[must_use]
    pub fn snapshot(&self) -> FyreNodeSnapshot {
        let mut out = HashMap::with_capacity(self.nodes.len());
        if let Some(root) = self.root_id {
            let mut stack = vec![root];
            while let Some(id) = stack.pop() {
                if let Some(node) = self.nodes.get(&id) {
                    for &cid in &node.child_ids {
                        stack.push(cid);
                    }
                    out.insert(id, node.clone());
                }
            }
        }
        FyreNodeSnapshot { root_id: self.root_id, nodes: out }
    }

    /// Iteratively clears all nodes from the store and resets sequence tracking.
    pub fn clear(&mut self) {
        self.teardown_all_iteratively();
        self.last_applied_sequence = 0;
    }

    /// Reclaims excess hash-map capacity on memory pressure (`SPEC.md` §4.4).
    pub fn shrink_if_needed(&mut self) {
        if self.nodes.capacity() > self.nodes.len().saturating_mul(2).max(64) {
            self.nodes.shrink_to_fit();
        }
    }

    /// Optimistically mutates a local attribute for `$binding` responsiveness before host round-trip.
    pub fn optimistic_set_attribute(&mut self, node_id: FyreNodeId, name: &str, value: Option<&str>) {
        let rev = self.bump_revision();
        if let Some(node) = self.nodes.get_mut(&node_id) {
            if let Some(val) = value {
                node.attributes.insert(name.to_owned(), val.to_owned());
            } else {
                node.attributes.remove(name);
            }
            node.revision = rev;
            node.style_revision = rev;
        }
    }

    /// Optimistically updates a control's local state before host reconciliation.
    pub fn optimistic_set_control_state(&mut self, node_id: FyreNodeId, state: FyreControlState) {
        let rev = self.bump_revision();
        if let Some(node) = self.nodes.get_mut(&node_id) {
            if let FyreControlState::Checked(checked) = state {
                node.interaction_states.set(FyreInteractionStates::CHECKED, checked);
            }
            node.control_state = Some(state);
            node.revision = rev;
        }
    }

    /// Applies an atomic [`RenderCommit`] with strict sequence validation (`u64::MAX -> 1` wrap),
    /// duplicate-ID/DAG checks, and all 13 `RenderOp`s (`SPEC.md` §4.2 & §4.4).
    pub fn apply_commit(
        &mut self,
        commit: &RenderCommit,
        geometry: Option<&GeometrySnapshot>,
    ) -> ApplyCommitOutcome {
        let mut outcome = ApplyCommitOutcome::default();

        // 1. Sequence == 0 is always invalid (`FYRE-BRIDGE-001`).
        if commit.sequence == 0 {
            outcome.needs_resync = true;
            outcome.diagnostics.push(FyreDiagnostic::error(
                diag_codes::BRIDGE_ERROR,
                "Rejected RenderCommit with invalid sequence == 0; requesting resync",
            ));
            return outcome;
        }

        let starts_with_reset =
            matches!(commit.ops.first(), Some(RenderOp::ResetDocument { .. }));
        if self.last_applied_sequence > 0 {
            let expected = if self.last_applied_sequence == u64::MAX {
                1
            } else {
                self.last_applied_sequence + 1
            };
            if commit.sequence != expected && !starts_with_reset {
                outcome.needs_resync = true;
                outcome.diagnostics.push(FyreDiagnostic::error(
                    diag_codes::BRIDGE_ERROR,
                    format!(
                        "RenderCommit sequence gap: expected {expected}, got {}; requesting resync",
                        commit.sequence
                    ),
                ));
                return outcome;
            }
        }

        // 2. Pre-validate all subtree inserts / resets iteratively for duplicate IDs / DAGs.
        for op in &commit.ops {
            match op {
                RenderOp::ResetDocument { root } => {
                    if let Err(bad_id) = root.validate_unique_ids() {
                        outcome.needs_resync = true;
                        outcome.diagnostics.push(
                            FyreDiagnostic::error(
                                diag_codes::BRIDGE_ERROR,
                                format!("Rejected ResetDocument containing duplicate or zero NodeID {bad_id}"),
                            )
                            .with_node(bad_id),
                        );
                        return outcome;
                    }
                }
                RenderOp::InsertSubtree { parent_id, node, .. } => {
                    if let Err(bad_id) = node.validate_unique_ids() {
                        outcome.needs_resync = true;
                        outcome.diagnostics.push(
                            FyreDiagnostic::error(
                                diag_codes::BRIDGE_ERROR,
                                format!("Rejected InsertSubtree containing duplicate or zero NodeID {bad_id}"),
                            )
                            .with_node(bad_id),
                        );
                        return outcome;
                    }
                    if !starts_with_reset && !self.nodes.contains_key(parent_id) {
                        outcome.needs_resync = true;
                        outcome.diagnostics.push(
                            FyreDiagnostic::error(
                                diag_codes::BRIDGE_ERROR,
                                format!("InsertSubtree target parent {parent_id} not found"),
                            )
                            .with_node(*parent_id),
                        );
                        return outcome;
                    }
                }
                _ => {}
            }
        }

        // 3. Apply all operations atomically.
        for op in &commit.ops {
            match op {
                RenderOp::ResetDocument { root } => {
                    self.teardown_all_iteratively();
                    if let Some(g) = geometry {
                        g.reset();
                    }
                    self.insert_subtree_nodes_iteratively(root, None);
                    self.root_id = Some(root.id);
                    if let Some(fid) = self.focused_node_id
                        && !self.nodes.contains_key(&fid)
                    {
                        self.focused_node_id = None;
                        outcome.focus_changed = Some(None);
                    }
                }
                RenderOp::InsertSubtree { parent_id, previous_sibling_id, node } => {
                    if !self.nodes.contains_key(parent_id) {
                        outcome.needs_resync = true;
                        outcome.diagnostics.push(
                            FyreDiagnostic::error(
                                diag_codes::BRIDGE_ERROR,
                                format!("InsertSubtree parent {parent_id} missing"),
                            )
                            .with_node(*parent_id),
                        );
                        return outcome;
                    }
                    if self.subtree_collides_with_store(node) {
                        outcome.needs_resync = true;
                        outcome.diagnostics.push(
                            FyreDiagnostic::error(
                                diag_codes::BRIDGE_ERROR,
                                format!("InsertSubtree collides with existing NodeID in store (root {})", node.id),
                            )
                            .with_node(node.id),
                        );
                        return outcome;
                    }
                    self.insert_subtree_nodes_iteratively(node, Some(*parent_id));
                    let rev = self.bump_revision();
                    if let Some(parent) = self.nodes.get_mut(parent_id) {
                        let insert_pos = match previous_sibling_id {
                            None => 0,
                            Some(prev_id) => parent
                                .child_ids
                                .iter()
                                .position(|&cid| cid == *prev_id)
                                .map_or(parent.child_ids.len(), |idx| idx + 1),
                        };
                        let clamped = insert_pos.min(parent.child_ids.len());
                        parent.child_ids.insert(clamped, node.id);
                        parent.revision = rev;
                    }
                }
                RenderOp::RemoveNode { node_id } => {
                    let removed_focus = self.remove_subtree_iteratively(*node_id, geometry);
                    if removed_focus {
                        outcome.focus_changed = Some(None);
                    }
                }
                RenderOp::SetAttribute { node_id, name, value } => {
                    let rev = self.bump_revision();
                    if let Some(node) = self.nodes.get_mut(node_id) {
                        node.attributes.insert(name.clone(), value.clone());
                        node.revision = rev;
                        if name == "style"
                            || node.resolved_style_statements.iter().any(|s| s.contains("attr("))
                            || node.inline_style().is_some_and(|s| s.contains("attr("))
                        {
                            node.style_revision = rev;
                        }
                    }
                }
                RenderOp::RemoveAttribute { node_id, name } => {
                    let rev = self.bump_revision();
                    if let Some(node) = self.nodes.get_mut(node_id) {
                        node.attributes.remove(name);
                        node.revision = rev;
                        if name == "style"
                            || node.resolved_style_statements.iter().any(|s| s.contains("attr("))
                            || node.inline_style().is_some_and(|s| s.contains("attr("))
                        {
                            node.style_revision = rev;
                        }
                    }
                }
                RenderOp::SetText { node_id, text } => {
                    let rev = self.bump_revision();
                    let parent_id = if let Some(node) = self.nodes.get_mut(node_id) {
                        node.text_value.clone_from(text);
                        node.revision = rev;
                        node.parent_id
                    } else {
                        None
                    };
                    if let Some(pid) = parent_id
                        && let Some(parent) = self.nodes.get_mut(&pid)
                    {
                        parent.revision = rev;
                    }
                }
                RenderOp::SetControlState { node_id, state } => {
                    let rev = self.bump_revision();
                    if let Some(node) = self.nodes.get_mut(node_id) {
                        match state {
                            FyreControlState::None => node.control_state = None,
                            other => {
                                if let FyreControlState::Checked(b) = other {
                                    node.interaction_states.set(FyreInteractionStates::CHECKED, *b);
                                }
                                node.control_state = Some(other.clone());
                            }
                        }
                        node.revision = rev;
                    }
                }
                RenderOp::SetFocus { node_id } => {
                    let target = (*node_id).filter(|id| self.nodes.contains_key(id));
                    self.set_local_focus(target);
                    outcome.focus_changed = Some(target);
                }
                RenderOp::SetInteractionStates { node_id, states } => {
                    let rev = self.bump_revision();
                    if let Some(node) = self.nodes.get_mut(node_id) {
                        node.interaction_states = *states;
                        node.revision = rev;
                    }
                }
                RenderOp::ScrollTo { node_id, x, y, animated } => {
                    let safe_x = if x.is_finite() { *x } else { 0.0 };
                    let safe_y = if y.is_finite() { *y } else { 0.0 };
                    outcome.scroll_commands.push(PendingScrollCommand::ScrollTo {
                        node_id: *node_id,
                        x: safe_x,
                        y: safe_y,
                        animated: *animated,
                    });
                }
                RenderOp::ScrollIntoView { node_id, anchor, animated } => {
                    outcome.scroll_commands.push(PendingScrollCommand::ScrollIntoView {
                        node_id: *node_id,
                        anchor: *anchor,
                        animated: *animated,
                    });
                }
                RenderOp::SetResolvedStyles { node_id, statements } => {
                    let rev = self.bump_revision();
                    if let Some(node) = self.nodes.get_mut(node_id) {
                        node.resolved_style_statements = statements.clone().unwrap_or_default();
                        node.revision = rev;
                        node.style_revision = rev;
                    }
                }
                RenderOp::SetInternedStyles { node_id, indices } => {
                    let (resolved, invalid) = commit.resolve_styles(indices);
                    for bad_idx in invalid {
                        outcome.diagnostics.push(
                            FyreDiagnostic::error(
                                diag_codes::BRIDGE_ERROR,
                                format!(
                                    "Out-of-bounds style_table index {bad_idx} (table len {})",
                                    commit.style_table.len()
                                ),
                            )
                            .with_node(*node_id),
                        );
                    }
                    let rev = self.bump_revision();
                    if let Some(node) = self.nodes.get_mut(node_id) {
                        node.resolved_style_statements =
                            resolved.into_iter().map(str::to_owned).collect();
                        node.revision = rev;
                        node.style_revision = rev;
                    }
                }
            }
        }

        self.last_applied_sequence = commit.sequence;
        outcome.applied = true;
        outcome
    }

    fn bump_revision(&mut self) -> u64 {
        self.next_node_revision = self.next_node_revision.wrapping_add(1).max(1);
        self.next_node_revision
    }

    fn subtree_collides_with_store(&self, root: &FyreSubtreeNode) -> bool {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if self.nodes.contains_key(&node.id) {
                return true;
            }
            for child in &node.children {
                stack.push(child);
            }
        }
        false
    }

    fn insert_subtree_nodes_iteratively(
        &mut self,
        root: &FyreSubtreeNode,
        parent_id: Option<FyreNodeId>,
    ) {
        let rev = self.bump_revision();
        let mut stack = vec![(root, parent_id)];
        while let Some((sub, pid)) = stack.pop() {
            let child_ids: Vec<FyreNodeId> = sub.children.iter().map(|c| c.id).collect();
            let node = FyreNode {
                id: sub.id,
                kind: sub.kind,
                tag_name: sub.tag.clone(),
                text_value: sub.text.clone(),
                attributes: sub.attributes.clone(),
                control_state: sub.control_state.clone(),
                interaction_states: sub.interaction_states,
                resolved_style_statements: sub.resolved_styles.clone(),
                parent_id: pid,
                child_ids,
                revision: rev,
                style_revision: rev,
            };
            self.nodes.insert(sub.id, node);
            for child in sub.children.iter().rev() {
                stack.push((child, Some(sub.id)));
            }
        }
    }

    fn remove_subtree_iteratively(
        &mut self,
        node_id: FyreNodeId,
        geometry: Option<&GeometrySnapshot>,
    ) -> bool {
        let Some(parent_id) = self.nodes.get(&node_id).and_then(|n| n.parent_id) else {
            if self.root_id == Some(node_id) {
                let cleared_focus = self.focused_node_id.is_some();
                self.teardown_all_iteratively();
                if let Some(g) = geometry {
                    g.reset();
                }
                return cleared_focus;
            }
            return false;
        };

        let rev = self.bump_revision();
        if let Some(parent) = self.nodes.get_mut(&parent_id) {
            parent.child_ids.retain(|&cid| cid != node_id);
            parent.revision = rev;
        }

        let mut cleared_focus = false;
        let mut stack = vec![node_id];
        while let Some(cur) = stack.pop() {
            if self.focused_node_id == Some(cur) {
                self.focused_node_id = None;
                cleared_focus = true;
            }
            if let Some(g) = geometry {
                g.remove_node(cur);
            }
            if let Some(removed) = self.nodes.remove(&cur) {
                for cid in removed.child_ids {
                    stack.push(cid);
                }
            }
        }
        cleared_focus
    }

    fn teardown_all_iteratively(&mut self) {
        if let Some(root) = self.root_id.take() {
            let mut stack = vec![root];
            while let Some(cur) = stack.pop() {
                if let Some(removed) = self.nodes.remove(&cur) {
                    for cid in removed.child_ids {
                        stack.push(cid);
                    }
                }
            }
        }
        self.nodes.clear();
        self.focused_node_id = None;
    }

    /// Collects all unique `id`s visited in pre-order iteratively (for DevTools / inspection).
    #[must_use]
    pub fn pre_order_ids(&self) -> Vec<FyreNodeId> {
        let mut out = Vec::with_capacity(self.nodes.len());
        let Some(root) = self.root_id else {
            return out;
        };
        let mut seen = HashSet::with_capacity(self.nodes.len());
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            out.push(id);
            if let Some(node) = self.nodes.get(&id) {
                for &cid in node.child_ids.iter().rev() {
                    stack.push(cid);
                }
            }
        }
        out
    }
}
