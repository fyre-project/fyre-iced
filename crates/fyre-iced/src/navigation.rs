//! Session navigation stack (`NavigationCoordinator`), modal sheets vs. full-screen covers,
//! 16-entry LRU frozen back-stack snapshots, FIFO dialog queue, and multi-window coordinator
//! (`SPEC.md` §4.4 & §9.1–§9.2).

use std::collections::{HashMap, VecDeque};

use fyre_bridge::{
    FyreDiagnostic, FyreDialogRequest, FyreNavigationEvent, FyreNavigationKind,
    FyrePresentationHint, FyreTabId, diag_codes,
};

use crate::store::FyreNodeSnapshot;

/// Maximum number of frozen back-stack snapshots retained per tab (`SPEC.md` §9.1).
pub const MAX_FROZEN_SNAPSHOTS: usize = 16;
/// Maximum absolute history delta permitted in `go_history` (`SPEC.md` §9.1).
pub const MAX_HISTORY_DELTA: i64 = 1024;

/// Single entry on the tab's navigation stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationStackEntry {
    pub url: String,
    pub title: Option<String>,
    pub entry_index: i32,
    pub entry_key: String,
    pub presentation_hint: FyrePresentationHint,
}

/// Distinct modal presentation kind (`sheet` vs `fullScreenCover`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModalStyle {
    Sheet,
    FullScreenCover,
}

/// Active modal presentation overlay tracked by [`NavigationCoordinator`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModalPresentation {
    pub style: ModalStyle,
    pub url: String,
    pub title: Option<String>,
    pub entry_key: String,
    pub background_entry_key: Option<String>,
    pub is_mounted: bool,
}

/// Non-blocking error banner shown when navigation fails while a live `<body>` is visible (`FYRE-NAV-003`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationErrorBanner {
    pub url: String,
    pub status_code: Option<u16>,
    pub message: String,
    pub is_offline: bool,
}

/// Per-tab navigation, modal, frozen-snapshot, and FIFO dialog coordinator (`SPEC.md` §9.1–§9.2).
#[derive(Debug, Clone, Default)]
pub struct NavigationCoordinator {
    entries: Vec<NavigationStackEntry>,
    current_index: Option<usize>,
    active_sheet: Option<ModalPresentation>,
    active_full_screen_cover: Option<ModalPresentation>,
    frozen_snapshots: HashMap<String, FyreNodeSnapshot>,
    snapshot_lru: VecDeque<String>,
    active_frozen_key: Option<String>,
    pending_dialogs: VecDeque<FyreDialogRequest>,
    error_banner: Option<NavigationErrorBanner>,
    pending_mount_key: Option<String>,
    popped_unmounted_keys: Vec<String>,
}

impl NavigationCoordinator {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Clamps a history delta to `[-1024, +1024]` and rejects `0` as `None`.
    #[must_use]
    pub fn clamp_history_delta(delta: i64) -> Option<i64> {
        let clamped = delta.clamp(-MAX_HISTORY_DELTA, MAX_HISTORY_DELTA);
        (clamped != 0).then_some(clamped)
    }

    /// Computes the negative delta required to unwind to index 0 (`pop_to_root`).
    #[must_use]
    pub fn pop_to_root_delta(&self) -> Option<i64> {
        let idx = self.current_index?;
        if idx == 0 {
            return None;
        }
        Self::clamp_history_delta(-i64::try_from(idx).unwrap_or(MAX_HISTORY_DELTA))
    }

    #[must_use]
    pub fn entries(&self) -> &[NavigationStackEntry] {
        &self.entries
    }

    #[must_use]
    pub fn current_entry(&self) -> Option<&NavigationStackEntry> {
        self.current_index.and_then(|idx| self.entries.get(idx))
    }

    #[must_use]
    pub fn current_url(&self) -> Option<&str> {
        self.current_entry().map(|e| e.url.as_str())
    }

    #[must_use]
    pub fn can_go_back(&self) -> bool {
        self.current_index.is_some_and(|i| i > 0)
    }

    #[must_use]
    pub fn can_go_forward(&self) -> bool {
        self.current_index.is_some_and(|i| i + 1 < self.entries.len())
    }

    #[must_use]
    pub const fn active_sheet(&self) -> Option<&ModalPresentation> {
        self.active_sheet.as_ref()
    }

    #[must_use]
    pub const fn active_full_screen_cover(&self) -> Option<&ModalPresentation> {
        self.active_full_screen_cover.as_ref()
    }

    #[must_use]
    pub fn has_active_modal(&self) -> bool {
        self.active_sheet.is_some() || self.active_full_screen_cover.is_some()
    }

    /// Dismisses the top-most active modal (`FullScreenCover` or `Sheet`), returning `true` if one was dismissed.
    pub fn dismiss_active_modal(&mut self) -> bool {
        if let Some(cover) = self.active_full_screen_cover.take() {
            self.popped_unmounted_keys.push(cover.entry_key);
            return true;
        }
        if let Some(sheet) = self.active_sheet.take() {
            self.popped_unmounted_keys.push(sheet.entry_key);
            return true;
        }
        false
    }

    #[must_use]
    pub const fn error_banner(&self) -> Option<&NavigationErrorBanner> {
        self.error_banner.as_ref()
    }

    pub fn dismiss_error_banner(&mut self) {
        self.error_banner = None;
    }

    /// Captures a frozen [`FyreNodeSnapshot`] into the 16-entry bounded LRU cache keyed by `entry_key`.
    pub fn capture_frozen_snapshot(&mut self, entry_key: impl Into<String>, snapshot: FyreNodeSnapshot) {
        let key = entry_key.into();
        if key.is_empty() {
            return;
        }
        if let Some(pos) = self.snapshot_lru.iter().position(|k| k == &key) {
            self.snapshot_lru.remove(pos);
        }
        self.snapshot_lru.push_back(key.clone());
        self.frozen_snapshots.insert(key, snapshot);
        while self.snapshot_lru.len() > MAX_FROZEN_SNAPSHOTS {
            if let Some(oldest) = self.snapshot_lru.pop_front() {
                self.frozen_snapshots.remove(&oldest);
                if self.active_frozen_key.as_deref() == Some(oldest.as_str()) {
                    self.active_frozen_key = None;
                }
            }
        }
    }

    #[must_use]
    pub fn frozen_snapshot(&self, entry_key: &str) -> Option<&FyreNodeSnapshot> {
        self.frozen_snapshots.get(entry_key)
    }

    #[must_use]
    pub fn frozen_snapshot_count(&self) -> usize {
        self.frozen_snapshots.len()
    }

    /// Activates rendering from a cached frozen snapshot (e.g., during back-stack swipe transition).
    pub fn begin_frozen_preview(&mut self, entry_key: &str) -> bool {
        if self.frozen_snapshots.contains_key(entry_key) {
            self.active_frozen_key = Some(entry_key.to_owned());
            true
        } else {
            false
        }
    }

    pub fn end_frozen_preview(&mut self) {
        self.active_frozen_key = None;
    }

    #[must_use]
    pub fn active_frozen_snapshot(&self) -> Option<&FyreNodeSnapshot> {
        self.active_frozen_key.as_deref().and_then(|k| self.frozen_snapshots.get(k))
    }

    /// Clears frozen back-stack snapshots on memory pressure (`SPEC.md` §4.4).
    pub fn clear_frozen_snapshots(&mut self) {
        self.frozen_snapshots.clear();
        self.snapshot_lru.clear();
        self.active_frozen_key = None;
    }

    /// Enqueues a dialog request in strict FIFO order (`SPEC.md` §9.2).
    pub fn enqueue_dialog(&mut self, request: FyreDialogRequest) {
        if !self.pending_dialogs.iter().any(|d| d.id == request.id) {
            self.pending_dialogs.push_back(request);
        }
    }

    /// Returns the head dialog currently presented to the user.
    #[must_use]
    pub fn front_dialog(&self) -> Option<&FyreDialogRequest> {
        self.pending_dialogs.front()
    }

    #[must_use]
    pub fn pending_dialogs(&self) -> &VecDeque<FyreDialogRequest> {
        &self.pending_dialogs
    }

    /// Dequeues the exact dialog matching `request_id` after responding.
    pub fn dequeue_dialog(&mut self, request_id: u64) -> Option<FyreDialogRequest> {
        let pos = self.pending_dialogs.iter().position(|d| d.id == request_id)?;
        self.pending_dialogs.remove(pos)
    }

    /// Drains all pending dialogs belonging to `tab_id` (used when closing a tab).
    pub fn cancel_dialogs_for_tab(&mut self, tab_id: FyreTabId) -> Vec<u64> {
        let mut canceled = Vec::new();
        self.pending_dialogs.retain(|d| {
            if d.tab_id == tab_id {
                canceled.push(d.id);
                false
            } else {
                true
            }
        });
        canceled
    }

    /// Applies an incoming [`FyreNavigationEvent`] and updates stack, modals, error banner, and watchdogs.
    pub fn apply_navigation_event(
        &mut self,
        event: &FyreNavigationEvent,
        has_rendered_body: bool,
        outgoing_snapshot: Option<FyreNodeSnapshot>,
    ) -> Option<FyreDiagnostic> {
        match event {
            FyreNavigationEvent::Started { .. } => None,
            FyreNavigationEvent::Committed {
                url,
                title,
                entry_index,
                entry_key,
                presentation_hint,
                navigation_kind,
                ..
            } => {
                self.error_banner = None;
                self.active_frozen_key = None;

                let prev_entry_key = self.current_entry().map(|e| e.entry_key.clone());

                // Freeze outgoing screen before pushing a new destination.
                if let (Some(prev), Some(snap)) = (self.current_entry().cloned(), outgoing_snapshot)
                    && matches!(
                        *presentation_hint,
                        FyrePresentationHint::Push
                            | FyrePresentationHint::None
                            | FyrePresentationHint::Sheet
                            | FyrePresentationHint::FullScreenCover
                    )
                    && *navigation_kind == FyreNavigationKind::Committed
                {
                    self.capture_frozen_snapshot(prev.entry_key, snap);
                }

                let resolved_key = if entry_key.is_empty() {
                    format!("entry-{entry_index}-{url}")
                } else {
                    entry_key.clone()
                };
                let entry = NavigationStackEntry {
                    url: url.clone(),
                    title: title.clone(),
                    entry_index: *entry_index,
                    entry_key: resolved_key.clone(),
                    presentation_hint: *presentation_hint,
                };

                match presentation_hint {
                    FyrePresentationHint::Sheet => {
                        self.active_sheet = Some(ModalPresentation {
                            style: ModalStyle::Sheet,
                            url: url.clone(),
                            title: title.clone(),
                            entry_key: resolved_key.clone(),
                            background_entry_key: prev_entry_key,
                            is_mounted: true,
                        });
                    }
                    FyrePresentationHint::FullScreenCover => {
                        self.active_full_screen_cover = Some(ModalPresentation {
                            style: ModalStyle::FullScreenCover,
                            url: url.clone(),
                            title: title.clone(),
                            entry_key: resolved_key.clone(),
                            background_entry_key: prev_entry_key,
                            is_mounted: true,
                        });
                    }
                    FyrePresentationHint::PopToRoot => {
                        self.active_sheet = None;
                        self.active_full_screen_cover = None;
                        self.entries.truncate(1);
                        if self.entries.is_empty() {
                            self.entries.push(entry);
                        } else {
                            self.entries[0] = entry;
                        }
                        self.current_index = Some(0);
                        return None;
                    }
                    _ => {
                        self.active_sheet = None;
                        self.active_full_screen_cover = None;
                    }
                }

                match navigation_kind {
                    FyreNavigationKind::SameDocumentReplace => {
                        if let Some(idx) = self.current_index
                            && idx < self.entries.len()
                        {
                            self.entries[idx] = entry;
                        } else {
                            self.entries.push(entry);
                            self.current_index = Some(self.entries.len() - 1);
                        }
                    }
                    FyreNavigationKind::SameDocumentTraverse => {
                        if let Some(pos) =
                            self.entries.iter().position(|e| e.entry_key == resolved_key)
                        {
                            self.current_index = Some(pos);
                        } else if let Ok(idx) = usize::try_from(*entry_index)
                            && idx < self.entries.len()
                        {
                            self.current_index = Some(idx);
                        }
                    }
                    FyreNavigationKind::Committed | FyreNavigationKind::SameDocumentPush => {
                        if *presentation_hint == FyrePresentationHint::Replace {
                            if let Some(idx) = self.current_index
                                && idx < self.entries.len()
                            {
                                self.entries[idx] = entry;
                            } else {
                                self.entries.push(entry);
                                self.current_index = Some(self.entries.len() - 1);
                            }
                        } else {
                            if let Some(idx) = self.current_index {
                                self.entries.truncate(idx + 1);
                            }
                            self.entries.push(entry);
                            self.current_index = Some(self.entries.len() - 1);
                        }
                    }
                }
                self.pending_mount_key = None;
                None
            }
            FyreNavigationEvent::Failed { url, status_code, message, is_offline, .. } => {
                if has_rendered_body {
                    self.error_banner = Some(NavigationErrorBanner {
                        url: url.clone(),
                        status_code: *status_code,
                        message: message.clone(),
                        is_offline: *is_offline,
                    });
                }
                Some(FyreDiagnostic::warning(
                    diag_codes::NAV_ERROR,
                    format!("Navigation to '{url}' failed: {message}"),
                ))
            }
        }
    }

    /// Watchdog check: detects a destination that failed to mount (`FYRE-NAV-001`).
    pub fn check_mount_watchdog(&mut self, expected_key: &str, mounted: bool) -> Option<FyreDiagnostic> {
        if mounted {
            self.pending_mount_key = None;
            None
        } else {
            self.pending_mount_key = Some(expected_key.to_owned());
            Some(FyreDiagnostic::warning(
                diag_codes::NAV_MOUNT_TIMEOUT,
                format!("Navigation destination '{expected_key}' failed to mount within watchdog timeout"),
            ))
        }
    }

    /// Watchdog check: detects a popped destination that remained mounted (`FYRE-NAV-002`).
    pub fn check_pop_watchdog(&mut self, still_mounted_key: &str) -> Option<FyreDiagnostic> {
        if self.popped_unmounted_keys.iter().any(|k| k == still_mounted_key) {
            self.popped_unmounted_keys.retain(|k| k != still_mounted_key);
            Some(FyreDiagnostic::warning(
                diag_codes::NAV_STALE_MOUNT,
                format!("Popped destination '{still_mounted_key}' remained mounted after pop/dismiss"),
            ))
        } else {
            None
        }
    }
}

/// Multi-window scene tracker for desktop targets (`SPEC.md` §4.4).
#[derive(Debug, Clone, Default)]
pub struct FyreWindowCoordinator {
    secondary_windows: HashMap<u64, (FyreTabId, String)>,
    next_window_id: u64,
}

impl FyreWindowCoordinator {
    #[must_use]
    pub fn new() -> Self {
        Self { secondary_windows: HashMap::new(), next_window_id: 1 }
    }

    pub fn open_window(&mut self, tab_id: FyreTabId, url: impl Into<String>) -> u64 {
        let id = self.next_window_id;
        self.next_window_id = self.next_window_id.saturating_add(1);
        self.secondary_windows.insert(id, (tab_id, url.into()));
        id
    }

    pub fn close_window(&mut self, window_id: u64) -> Option<(FyreTabId, String)> {
        self.secondary_windows.remove(&window_id)
    }

    #[must_use]
    pub fn open_window_count(&self) -> usize {
        self.secondary_windows.len()
    }
}
