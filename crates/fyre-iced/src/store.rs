//! Reactive document mirror ([`FyreNodeStore`]) wrapping shared transactional
//! [`fyre_bridge::NodeStore`], immutable back-stack snapshots ([`FyreNodeSnapshot`]), and
//! strictly unidirectional text-draft reconciliation ([`FyreTextDraftState`]).
//!
//! All tree walks, insertions, removals, transactional rollbacks, and snapshots are strictly
//! iterative (explicit heap stacks) so trees at depth 2,000+ never overflow the stack.
//! Client-side DOM attribute/control-state mutations are permanently prohibited (`SPEC.md` §4.2).

use std::collections::{HashMap, HashSet};

pub use fyre_bridge::{
    CommitOutcome, CommitRejectReason, DraftReconcileAction, FyreNode, FyreTextDraftState,
};
use fyre_bridge::{
    FyreDiagnostic, FyreInteractionStates, FyreNodeId, FyreNodeKind, FyreScrollAnchor,
    GeometrySnapshot, NodeStore, RenderCommit, RenderOp, ScrollCommand, next_commit_sequence,
};

/// Ergonomic extension helpers for [`fyre_bridge::FyreNode`].
pub trait FyreNodeExt {
    /// Returns the element's tag name.
    fn tag_name(&self) -> &str;
    /// Returns the text node's string value.
    fn text_value(&self) -> &str;
    /// Returns inline `style` attribute value if present.
    fn inline_style_str(&self) -> Option<&str>;
    /// Returns `true` if the node is disabled via interaction bitmask, `disabled`, or `aria-disabled="true"`.
    fn is_disabled(&self) -> bool;
}

impl FyreNodeExt for FyreNode {
    fn tag_name(&self) -> &str {
        self.tag.as_str()
    }

    fn text_value(&self) -> &str {
        self.text.as_str()
    }

    fn inline_style_str(&self) -> Option<&str> {
        self.inline_style.as_deref().or_else(|| self.attr("style"))
    }

    fn is_disabled(&self) -> bool {
        node_is_disabled(self)
    }
}

/// Returns `true` if `node` is disabled via interaction states, `disabled` attribute, or
/// `aria-disabled="true"`.
#[must_use]
pub fn node_is_disabled(node: &FyreNode) -> bool {
    node.interaction_states.contains(FyreInteractionStates::DISABLED)
        || node.attr("disabled").is_some_and(|v| {
            let l = v.trim().to_ascii_lowercase();
            l.is_empty() || l == "true" || l == "1" || l == "disabled"
        })
        || node
            .attr("aria-disabled")
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
}

/// Pending programmatic scroll directive emitted by `RenderOp::ScrollTo` / `ScrollIntoView`.
#[derive(Debug, Clone, PartialEq)]
pub enum PendingScrollCommand {
    ScrollTo { node_id: FyreNodeId, x: f64, y: f64, animated: bool },
    ScrollIntoView { node_id: FyreNodeId, anchor: FyreScrollAnchor, animated: bool },
}

impl From<ScrollCommand> for PendingScrollCommand {
    fn from(cmd: ScrollCommand) -> Self {
        match cmd {
            ScrollCommand::ScrollTo { node_id, x, y, animated } => {
                Self::ScrollTo { node_id, x, y, animated }
            }
            ScrollCommand::ScrollIntoView { node_id, anchor, animated } => {
                Self::ScrollIntoView { node_id, anchor, animated }
            }
        }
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
                out.push_str(&node.text);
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
    pub ignored_duplicate: bool,
    pub needs_resync: bool,
    pub reject_reason: Option<CommitRejectReason>,
    pub focus_changed: Option<Option<FyreNodeId>>,
    pub scroll_commands: Vec<PendingScrollCommand>,
    pub diagnostics: Vec<FyreDiagnostic>,
}

/// Reactive flat-indexed document tree store backed directly by shared transactional
/// [`fyre_bridge::NodeStore`].
#[derive(Debug, Clone, Default)]
pub struct FyreNodeStore {
    inner: NodeStore,
    revisions: HashMap<FyreNodeId, u64>,
    next_node_revision: u64,
    text_drafts: HashMap<FyreNodeId, FyreTextDraftState>,
    edit_revisions: HashMap<FyreNodeId, u64>,
    local_focus: Option<FyreNodeId>,
}

impl FyreNodeStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the underlying hardened [`fyre_bridge::NodeStore`].
    #[must_use]
    pub const fn inner(&self) -> &NodeStore {
        &self.inner
    }

    #[must_use]
    pub const fn root_id(&self) -> Option<FyreNodeId> {
        self.inner.root_id()
    }

    #[must_use]
    pub fn focused_node_id(&self) -> Option<FyreNodeId> {
        self.local_focus.or(self.inner.focused_node_id())
    }

    /// Tracks local focus target without mutating DOM node attributes or interaction states.
    pub fn set_local_focus(&mut self, node_id: Option<FyreNodeId>) {
        self.local_focus = node_id.filter(|id| self.inner.contains(*id));
    }

    #[must_use]
    pub const fn last_applied_sequence(&self) -> u64 {
        self.inner.last_applied_sequence()
    }

    #[must_use]
    pub const fn needs_resync(&self) -> bool {
        self.inner.needs_resync()
    }

    /// Seeds `last_applied_sequence` (useful for wraparound tests or snapshot hydration).
    pub fn set_last_applied_sequence(&mut self, seq: u64) {
        self.inner.set_last_applied_sequence(seq);
    }

    #[must_use]
    pub fn node(&self, id: FyreNodeId) -> Option<&FyreNode> {
        self.inner.get(id)
    }

    /// Returns the monotonic cache invalidation revision for `id`.
    #[must_use]
    pub fn node_revision(&self, id: FyreNodeId) -> u64 {
        self.revisions.get(&id).copied().unwrap_or(0)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.node_count()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    #[must_use]
    pub fn has_rendered_body(&self) -> bool {
        self.inner.root_id().is_some() && !self.inner.is_empty()
    }

    /// Returns the next strictly monotonic non-zero `edit_revision` for an upward
    /// `FyreInputEvent::EditControl` on `node_id` (`u64::MAX -> 1` wraparound).
    pub fn next_edit_revision(&mut self, node_id: FyreNodeId) -> u64 {
        let entry = self.edit_revisions.entry(node_id).or_insert(0);
        *entry = next_commit_sequence(*entry);
        *entry
    }

    /// Records a local UI typing draft for a text control without mutating DOM node attributes
    /// or authoritative `control_state`, returning the monotonic `edit_revision` for `EditControl`.
    pub fn record_text_edit(
        &mut self,
        node_id: FyreNodeId,
        new_text: String,
        selection_start_utf16: Option<i32>,
        selection_end_utf16: Option<i32>,
    ) -> u64 {
        let draft = self.text_drafts.entry(node_id).or_insert_with(|| {
            let initial = self
                .inner
                .get(node_id)
                .and_then(|n| {
                    n.control_state
                        .as_ref()
                        .and_then(fyre_bridge::FyreControlState::as_text)
                        .or_else(|| n.attr("value"))
                })
                .unwrap_or("");
            FyreTextDraftState::new(initial)
        });
        let rev = draft.record_local_edit(new_text, selection_start_utf16, selection_end_utf16);
        self.edit_revisions.insert(node_id, rev);
        rev
    }

    /// Returns the unidirectional text draft tracker for `node_id`, if any edits are tracked.
    #[must_use]
    pub fn text_draft(&self, node_id: FyreNodeId) -> Option<&FyreTextDraftState> {
        self.text_drafts.get(&node_id)
    }

    /// Returns the text string that should be displayed in a text input widget: uses the
    /// active [`FyreTextDraftState`] draft while in-flight, otherwise the authoritative host state.
    #[must_use]
    pub fn display_text_for(&self, node_id: FyreNodeId) -> &str {
        if let Some(draft) = self.text_drafts.get(&node_id) {
            return draft.draft_text.as_str();
        }
        self.inner
            .get(node_id)
            .and_then(|n| {
                n.control_state
                    .as_ref()
                    .and_then(fyre_bridge::FyreControlState::as_text)
                    .or_else(|| n.attr("value"))
            })
            .unwrap_or("")
    }

    /// Finds the first element node whose XML `id` attribute matches `attr_id`.
    #[must_use]
    pub fn find_by_attr_id(&self, attr_id: &str) -> Option<FyreNodeId> {
        let root = self.inner.root_id()?;
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let Some(node) = self.inner.get(id) else {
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
            let Some(node) = self.inner.get(cur) else {
                continue;
            };
            if node.kind == FyreNodeKind::Text {
                out.push_str(&node.text);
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
        let parent = self.inner.get(parent_id)?;
        parent.child_ids.iter().copied().find(|&cid| {
            self.inner
                .get(cid)
                .is_some_and(|c| c.kind == FyreNodeKind::Element && c.attr("template") == Some(slot_name))
        })
    }

    /// Iteratively captures an immutable [`FyreNodeSnapshot`] of the active tree (2,000+ depth safe).
    #[must_use]
    pub fn snapshot(&self) -> FyreNodeSnapshot {
        let mut out = HashMap::with_capacity(self.inner.node_count());
        if let Some(root) = self.inner.root_id() {
            let mut stack = vec![root];
            while let Some(id) = stack.pop() {
                if let Some(node) = self.inner.get(id) {
                    for &cid in &node.child_ids {
                        stack.push(cid);
                    }
                    out.insert(id, node.clone());
                }
            }
        }
        FyreNodeSnapshot { root_id: self.inner.root_id(), nodes: out }
    }

    /// Clears all nodes from the store and resets sequence tracking.
    pub fn clear(&mut self) {
        self.inner = NodeStore::new();
        self.revisions.clear();
        self.text_drafts.clear();
        self.edit_revisions.clear();
        self.local_focus = None;
    }

    /// Reclaims excess hash-map capacity on memory pressure (`SPEC.md` §4.4).
    pub fn shrink_if_needed(&mut self) {
        self.inner.shrink_if_needed();
        if self.revisions.capacity() > self.revisions.len().saturating_mul(4).max(64) {
            self.revisions.shrink_to_fit();
        }
        if self.text_drafts.capacity() > self.text_drafts.len().saturating_mul(4).max(32) {
            self.text_drafts.shrink_to_fit();
        }
        if self.edit_revisions.capacity() > self.edit_revisions.len().saturating_mul(4).max(32) {
            self.edit_revisions.shrink_to_fit();
        }
    }

    /// Applies an atomic [`RenderCommit`] via shared transactional [`fyre_bridge::NodeStore`],
    /// enforcing strict sequence checks (`0` rejected, duplicate ignored, gap rejected,
    /// `u64::MAX -> 1` wraparound, full undo-log rollback on any failing op).
    pub fn apply_commit(
        &mut self,
        commit: &RenderCommit,
        geometry: Option<&GeometrySnapshot>,
    ) -> ApplyCommitOutcome {
        let res = self.inner.apply_commit(commit);
        self.finalize_commit_outcome(commit, res, geometry)
    }

    /// Applies an authoritative host resync snapshot commit (`ReplaceRoot`) recovering from a
    /// prior sequence gap (`needs_resync == true`).
    pub fn apply_resync_commit(
        &mut self,
        commit: &RenderCommit,
        geometry: Option<&GeometrySnapshot>,
    ) -> ApplyCommitOutcome {
        let res = self.inner.apply_resync_commit(commit);
        self.finalize_commit_outcome(commit, res, geometry)
    }

    fn finalize_commit_outcome(
        &mut self,
        commit: &RenderCommit,
        outcome: CommitOutcome,
        geometry: Option<&GeometrySnapshot>,
    ) -> ApplyCommitOutcome {
        match outcome {
            CommitOutcome::IgnoredDuplicate { .. } => {
                ApplyCommitOutcome { ignored_duplicate: true, ..ApplyCommitOutcome::default() }
            }
            CommitOutcome::Rejected { reason, needs_resync, diagnostic } => ApplyCommitOutcome {
                applied: false,
                ignored_duplicate: false,
                needs_resync,
                reject_reason: Some(reason),
                focus_changed: None,
                scroll_commands: Vec::new(),
                diagnostics: vec![diagnostic],
            },
            CommitOutcome::Applied(delta) => {
                if delta.document_reset {
                    if let Some(g) = geometry {
                        g.reset();
                    }
                    self.revisions.clear();
                    self.text_drafts.clear();
                    self.edit_revisions.clear();
                    self.local_focus = None;
                } else {
                    for &rid in &delta.removed_ids {
                        if let Some(g) = geometry {
                            g.remove_node(rid);
                        }
                        self.revisions.remove(&rid);
                        self.text_drafts.remove(&rid);
                        self.edit_revisions.remove(&rid);
                        if self.local_focus == Some(rid) {
                            self.local_focus = None;
                        }
                    }
                }

                if delta.focus_changed.is_some() {
                    self.local_focus = None;
                }

                let rev = self.bump_revision();
                for &id in &delta.inserted_ids {
                    self.revisions.insert(id, rev);
                }
                for &id in &delta.mutated_ids {
                    self.revisions.insert(id, rev);
                    // Propagate text changes to parent revision so `<Markdown>`/`<Svg>` caches invalidate.
                    if let Some(pid) = self.inner.get(id).and_then(|n| n.parent_id) {
                        self.revisions.insert(pid, rev);
                    }
                }

                // Reconcile incoming `SetControlState` ops against local `FyreTextDraftState`s.
                for op in &commit.ops {
                    if let RenderOp::SetControlState {
                        node_id,
                        state,
                        acknowledged_edit_revision,
                    } = op
                        && let Some(draft) = self.text_drafts.get_mut(node_id)
                    {
                        let _action =
                            draft.reconcile_server_state(state, *acknowledged_edit_revision);
                    }
                }

                ApplyCommitOutcome {
                    applied: true,
                    ignored_duplicate: false,
                    needs_resync: false,
                    reject_reason: None,
                    focus_changed: delta.focus_changed,
                    scroll_commands: delta
                        .scroll_commands
                        .into_iter()
                        .map(PendingScrollCommand::from)
                        .collect(),
                    diagnostics: delta.diagnostics,
                }
            }
        }
    }

    fn bump_revision(&mut self) -> u64 {
        self.next_node_revision = self.next_node_revision.wrapping_add(1).max(1);
        self.next_node_revision
    }

    /// Collects all unique `id`s visited in pre-order iteratively (for DevTools / inspection).
    #[must_use]
    pub fn pre_order_ids(&self) -> Vec<FyreNodeId> {
        let mut out = Vec::with_capacity(self.inner.node_count());
        let Some(root) = self.inner.root_id() else {
            return out;
        };
        let mut seen = HashSet::with_capacity(self.inner.node_count());
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            out.push(id);
            if let Some(node) = self.inner.get(id) {
                for &cid in node.child_ids.iter().rev() {
                    stack.push(cid);
                }
            }
        }
        out
    }
}
