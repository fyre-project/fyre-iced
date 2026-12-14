//! Elm-architecture Iced message enum ([`FyreMessage`]) and lifecycle rendering context.
//!
//! Strictly unidirectional (`SPEC.md` §4.2): interactive controls dispatch upward `EditControl`
//! or `CustomEvent` intents only — local client-side DOM writeback messages are prohibited.

use fyre_bridge::{FyreDialogResponse, FyreFontFacePayload, FyreNodeId, FyreScrollMetrics, FyreTabId};
use iced::widget::{pane_grid, text_editor};

use crate::media::AsyncImagePhase;

/// Context injected when rendering VML 2.1 §5 `<head>` lifecycle templates
/// (`<Text context="errorMessage|statusCode|failedURL">`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FyreLifecycleContext {
    pub error_message: Option<String>,
    pub status_code: Option<u16>,
    pub failed_url: Option<String>,
}

/// Elm-architecture Iced UI message produced by interactive Fyre widgets and processed
/// by [`crate::FyreEngine::handle_message`].
#[derive(Debug, Clone)]
pub enum FyreMessage {
    /// Primary activation on `<Button>`, `<Link>`, `<NavigationLink>`, `<MouseArea>`, etc.
    Activate(FyreNodeId),
    /// Text edited inside `<TextInput>`, `<TextField>`, or `<SecureField>`.
    TextInputChanged(FyreNodeId, String),
    /// Enter pressed inside `<TextInput>`, `<TextField>`, or `<SecureField>`.
    TextInputSubmitted(FyreNodeId),
    /// Editing action inside multiline `<TextEditor>`.
    TextEditorAction(FyreNodeId, text_editor::Action),
    /// Boolean change on `<Checkbox>`, `<Toggler>`, `<Toggle>`, or `<DisclosureGroup>`.
    ToggleChanged(FyreNodeId, bool),
    /// Radio option selected inside `<Radio>`.
    RadioSelected(FyreNodeId, String),
    /// Numeric value changed on `<Slider>`, `<VerticalSlider>`, or `<Stepper>`.
    NumericChanged(FyreNodeId, f64),
    /// Selection changed on `<PickList>`, `<Picker>`, `<ComboBox>`, `<TabView>`, or `<List>`.
    SelectionChanged(FyreNodeId, String),
    /// Pointer hover transition on a node.
    HoverChanged(FyreNodeId, bool),
    /// Native focus change on a node (or blur when `None`).
    FocusChanged(Option<FyreNodeId>),
    /// Scroll offset updated from an Iced `scrollable::Viewport`.
    Scrolled(FyreNodeId, FyreScrollMetrics),
    /// PaneGrid drag/resize interaction.
    PaneResized(FyreNodeId, pane_grid::ResizeEvent),
    /// Link clicked inside `<Markdown>` or `<Link>`.
    LinkClicked(FyreNodeId, String),
    /// Navigate active tab to URL.
    Navigate(String),
    /// History back / forward / pop-to-root / reload.
    GoBack,
    GoForward,
    PopToRoot,
    Reload,
    /// Dismiss active modal sheet or full-screen cover.
    DismissModal,
    /// Dismiss non-blocking navigation error banner.
    DismissErrorBanner,
    /// Resolve pending FIFO modal dialog.
    RespondDialog(u64, FyreDialogResponse),
    /// Update prompt dialog draft text.
    DialogPromptDraftChanged(String),
    /// Zero-JS declarative lifecycle button (`action="retry|reload|back"`).
    LifecycleAction(String),
    /// Emit a validated upward `CustomEvent` (e.g., `"dismiss"`, `"change"`, `"input"`).
    CustomEvent { node_id: FyreNodeId, name: String, detail_json: Option<String> },
    /// Animated frame tick (for `<PhaseAnimator>` / `<KeyframeAnimator>` / indeterminate progress / chart).
    AnimationTick,
    /// Manual phase step button trigger (advances immediately by one full phase).
    AnimationStep,
    /// Live window resize notification -> updates viewport, CSS env, client profile, and `@media` queries.
    WindowResized { width: f32, height: f32 },
    /// Result of non-blocking `FyreFontResourceFetcher` download -> validates & loads into Iced.
    FontFetched {
        tab_id: FyreTabId,
        payload: FyreFontFacePayload,
        result: Result<Vec<u8>, String>,
    },
    /// Result of `iced::font::load(...)`.
    FontLoaded(String, Result<(), iced::font::Error>),
    /// Result of non-blocking `FyreImageResourceFetcher` download.
    ImageLoaded(String, AsyncImagePhase),
    /// Toggle debug-only diagnostics overlay drawer (compiled only in debug).
    #[cfg(all(debug_assertions, not(doctest)))]
    ToggleDebugDiagnosticsOverlay,
    /// Explicit no-op message.
    NoOp,
}
