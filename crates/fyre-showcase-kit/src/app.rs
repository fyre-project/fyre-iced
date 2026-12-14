//! Full Iced GUI shell (`ShowcaseApp`), headless 16-route verification (`run_headless_check`),
//! and reproducible Release performance benchmark (`run_release_benchmark`).

use std::time::{Duration, Instant};

use fyre_bridge::{
    FyreColorScheme, FyreDiagnosticSeverity, FyreHost, FyreNodeId, FyreSubtreeNode, FyreTabId,
    RenderCommit, RenderOp, crane_mock_version, decode_render_commit, encode_render_commit,
};
use fyre_iced::{FyreMessage, FyreNodeStore, IcedStyleRegistry};
use iced::widget::{button, column, container, row, rule, scrollable, space, svg, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, Size, Subscription, Task, Theme};

use crate::controller::ShowcaseController;
use crate::fixtures::{FYRE_MARK_SVG, ICED_VSS, TOKENS_VSS};
use crate::inspector::{InspectorTab, view_source_inspector};
use crate::routes::{SHOWCASE_ROUTES, find_route};

/// Launch options parsed from CLI flags (`--route`, `--inspector`).
#[derive(Debug, Clone)]
pub struct ShowcaseOptions {
    pub initial_route: String,
    pub show_inspector: bool,
}

impl Default for ShowcaseOptions {
    fn default() -> Self {
        Self { initial_route: "/counter".to_owned(), show_inspector: false }
    }
}

/// Top-level Elm message for [`ShowcaseApp`].
#[derive(Debug, Clone)]
pub enum ShowcaseMessage {
    SelectRoute(String),
    ToggleInspector,
    SelectInspectorTab(InspectorTab),
    CopyInspectorSource,
    ToggleTheme,
    WindowResized(Size),
    AnimationTick,
    GoBack,
    GoForward,
    Quit,
    Fyre(FyreMessage),
}

/// Complete Fyre Iced desktop showcase shell (`SPEC.md` §12.2).
pub struct ShowcaseApp {
    pub controller: ShowcaseController,
    pub show_inspector: bool,
    pub inspector_tab: InspectorTab,
    pub copied_feedback: bool,
    pub window_width: f32,
    brand_svg_handle: svg::Handle,
}

impl ShowcaseApp {
    pub fn new(options: ShowcaseOptions) -> (Self, Task<ShowcaseMessage>) {
        let route = find_route(&options.initial_route)
            .map(|r| r.path)
            .unwrap_or("/counter");
        let mut controller = ShowcaseController::boot(route);
        let init_task = controller.engine.drain_iced_tasks().map(ShowcaseMessage::Fyre);
        (
            Self {
                controller,
                show_inspector: options.show_inspector,
                inspector_tab: InspectorTab::Vml,
                copied_feedback: false,
                window_width: 1280.0,
                brand_svg_handle: svg::Handle::from_memory(FYRE_MARK_SVG),
            },
            init_task,
        )
    }

    #[must_use]
    pub fn title(&self) -> String {
        let route_title = find_route(&self.controller.active_route)
            .map_or(self.controller.active_route.as_str(), |r| r.title);
        format!("Fyre Iced Showcase — {route_title}")
    }

    #[must_use]
    pub fn theme(&self) -> Theme {
        match self.controller.engine.host().client_profile().color_scheme {
            FyreColorScheme::Dark => Theme::Dark,
            FyreColorScheme::Light => Theme::Light,
        }
    }

    /// Subscribes to live window resize events (`@media` & viewport sync), conditional 30 FPS
    /// animation ticks (gated on `!reduced_motion` and mounted animated widgets), and desktop
    /// keyboard shortcuts (`⌘Q`/`Ctrl+Q`, `⌘I`/`Ctrl+I`, `⌘[`/`⌘]`).
    pub fn subscription(&self) -> Subscription<ShowcaseMessage> {
        let mut subs = Vec::with_capacity(3);
        subs.push(
            iced::window::resize_events().map(|(_id, size)| ShowcaseMessage::WindowResized(size)),
        );
        let reduced_motion = self.controller.engine.host().client_profile().reduced_motion;
        if !reduced_motion && self.controller.engine.has_active_animations() {
            subs.push(
                iced::time::every(Duration::from_millis(33)).map(|_| ShowcaseMessage::AnimationTick),
            );
        }
        subs.push(iced::keyboard::listen().filter_map(|event| match event {
            iced::keyboard::Event::KeyPressed { key, modifiers, .. } if modifiers.command() => {
                match key.as_ref() {
                    iced::keyboard::Key::Character("q" | "Q") => Some(ShowcaseMessage::Quit),
                    iced::keyboard::Key::Character("i" | "I") => {
                        Some(ShowcaseMessage::ToggleInspector)
                    }
                    iced::keyboard::Key::Character("[") => Some(ShowcaseMessage::GoBack),
                    iced::keyboard::Key::Character("]") => Some(ShowcaseMessage::GoForward),
                    _ => None,
                }
            }
            _ => None,
        }));
        Subscription::batch(subs)
    }

    pub fn update(&mut self, message: ShowcaseMessage) -> Task<ShowcaseMessage> {
        match message {
            ShowcaseMessage::SelectRoute(path) => {
                self.copied_feedback = false;
                self.controller.navigate(&path);
                self.controller.engine.drain_iced_tasks().map(ShowcaseMessage::Fyre)
            }
            ShowcaseMessage::ToggleInspector => {
                self.show_inspector = !self.show_inspector;
                Task::none()
            }
            ShowcaseMessage::SelectInspectorTab(tab) => {
                self.inspector_tab = tab;
                self.copied_feedback = false;
                Task::none()
            }
            ShowcaseMessage::CopyInspectorSource => {
                let src = match self.inspector_tab {
                    InspectorTab::Vml => self.controller.active_vml.clone(),
                    InspectorTab::IcedVss => ICED_VSS.to_owned(),
                    InspectorTab::TokensVss => TOKENS_VSS.to_owned(),
                };
                let _ = self.controller.copy_to_clipboard(&src);
                self.copied_feedback = true;
                self.controller.engine.drain_iced_tasks().map(ShowcaseMessage::Fyre)
            }
            ShowcaseMessage::ToggleTheme => {
                self.controller.toggle_color_scheme();
                self.controller.engine.drain_iced_tasks().map(ShowcaseMessage::Fyre)
            }
            ShowcaseMessage::WindowResized(size) => {
                self.window_width = size.width.max(320.0);
                let task = self
                    .controller
                    .engine
                    .handle_message(FyreMessage::WindowResized {
                        width: size.width,
                        height: size.height,
                    })
                    .map(ShowcaseMessage::Fyre);
                if self.controller.active_route == "/desktop-native" {
                    self.controller.navigate("/desktop-native");
                }
                task
            }
            ShowcaseMessage::AnimationTick => self
                .controller
                .engine
                .handle_message(FyreMessage::AnimationTick)
                .map(ShowcaseMessage::Fyre),
            ShowcaseMessage::GoBack => self
                .controller
                .handle_fyre_message(FyreMessage::GoBack)
                .map(ShowcaseMessage::Fyre),
            ShowcaseMessage::GoForward => self
                .controller
                .handle_fyre_message(FyreMessage::GoForward)
                .map(ShowcaseMessage::Fyre),
            ShowcaseMessage::Quit => iced::exit(),
            ShowcaseMessage::Fyre(msg) => {
                self.controller.handle_fyre_message(msg).map(ShowcaseMessage::Fyre)
            }
        }
    }

    pub fn view(&self) -> Element<'_, ShowcaseMessage> {
        let dark = self.controller.engine.host().client_profile().color_scheme
            == FyreColorScheme::Dark;
        let sidebar_bg = if dark { Color::from_rgb8(11, 17, 30) } else { Color::from_rgb8(241, 245, 249) };
        let border_col = if dark { Color::from_rgb8(51, 65, 85) } else { Color::from_rgb8(203, 213, 225) };
        let title_col = if dark { Color::from_rgb8(248, 250, 252) } else { Color::from_rgb8(15, 23, 42) };
        let subtitle_col = if dark { Color::from_rgb8(148, 163, 184) } else { Color::from_rgb8(71, 85, 105) };

        let brand_header = row![
            svg(self.brand_svg_handle.clone())
                .width(Length::Fixed(28.0))
                .height(Length::Fixed(28.0)),
            column![
                text("Fyre Iced").size(15).color(title_col),
                text(format!("crane-mock v{}", crane_mock_version()))
                    .size(11)
                    .color(subtitle_col),
            ]
            .spacing(1),
        ]
        .spacing(10)
        .align_y(Alignment::Center);

        let mut route_buttons = column![].spacing(4);
        for r in SHOWCASE_ROUTES {
            let is_active = self.controller.active_route == r.path
                || (r.path == "/navigation" && self.controller.active_route.starts_with("/navigation/"))
                || (r.path == "/lifecycle" && self.controller.active_route.starts_with("/lifecycle/"));
            let label = format!("{:02}  {}", r.index, r.title);
            let btn = button(text(label).size(12))
                .width(Length::Fill)
                .padding(Padding::from([6, 10]))
                .style(if is_active { button::primary } else { button::text })
                .on_press(ShowcaseMessage::SelectRoute(r.path.to_owned()));
            route_buttons = route_buttons.push(btn);
        }

        let controls = row![
            button(text(if self.show_inspector { "Hide Source" } else { "Source" }).size(12))
                .padding(Padding::from([6, 10]))
                .style(if self.show_inspector { button::primary } else { button::secondary })
                .on_press(ShowcaseMessage::ToggleInspector),
            button(text(if dark { "Light" } else { "Dark" }).size(12))
                .padding(Padding::from([6, 10]))
                .style(button::secondary)
                .on_press(ShowcaseMessage::ToggleTheme),
        ]
        .spacing(6);

        let sidebar = container(
            column![
                brand_header,
                rule::horizontal(1),
                scrollable(route_buttons).height(Length::Fill),
                rule::horizontal(1),
                controls,
            ]
            .spacing(10)
            .height(Length::Fill),
        )
        .width(Length::Fixed(248.0))
        .height(Length::Fill)
        .padding(12)
        .style(move |_| container::Style {
            background: Some(Background::Color(sidebar_bg)),
            border: Border { color: border_col, width: 1.0, radius: 0.0.into() },
            ..Default::default()
        });

        // Base document scrolling lives strictly INSIDE `engine.view()` underneath all modals,
        // dialogs, lifecycle overlays, and debug diagnostics so overlays fill the full viewport!
        let center_viewport = container(self.controller.engine.view().map(ShowcaseMessage::Fyre))
            .width(Length::Fill)
            .height(Length::Fill);

        let mut shell = row![sidebar, center_viewport]
            .width(Length::Fill)
            .height(Length::Fill);

        if self.show_inspector {
            let inspector_w = (self.window_width * 0.34).clamp(300.0, 420.0);
            let inspector_pane = view_source_inspector(
                self.inspector_tab,
                &self.controller.active_vml,
                ICED_VSS,
                TOKENS_VSS,
                self.copied_feedback,
                inspector_w,
                ShowcaseMessage::SelectInspectorTab,
                ShowcaseMessage::CopyInspectorSource,
            );
            shell = shell.push(inspector_pane);
        } else {
            shell = shell.push(space().width(Length::Fixed(0.0)));
        }

        shell.into()
    }
}

/// Summary report returned by [`run_headless_check`].
#[derive(Debug, Clone)]
pub struct HeadlessCheckReport {
    pub routes_checked: usize,
    pub total_nodes_rendered: usize,
    pub resiliency_diagnostics: usize,
    pub unexpected_diagnostics: Vec<(String, String, String)>,
}

/// Boots the full 16-route showcase headlessly, navigates every canonical route (or a single
/// requested route), constructs real `iced::Element` views for each, and verifies zero
/// unexpected `FYRE-*` warnings/errors on all clean routes (`SPEC.md` §12.1 #9).
pub fn run_headless_check(single_route: Option<&str>) -> Result<HeadlessCheckReport, String> {
    let mut controller = ShowcaseController::boot(single_route.unwrap_or("/counter"));
    let mut routes_checked = 0usize;
    let mut total_nodes_rendered = 0usize;
    let mut resiliency_diagnostics = 0usize;
    let mut unexpected_diagnostics = Vec::new();

    let target_routes: Vec<_> = if let Some(path) = single_route {
        vec![find_route(path).ok_or_else(|| format!("Unknown route '{path}'"))?]
    } else {
        SHOWCASE_ROUTES.iter().collect()
    };

    for route in target_routes {
        controller.engine.diagnostics_mut().clear();
        controller.navigate(route.path);
        let tab_id = controller.tab_id;
        let node_count = controller
            .engine
            .tab(tab_id)
            .map_or(0, |s| s.store.len());
        if node_count == 0 {
            return Err(format!("Route '{}' rendered an empty FyreNodeStore", route.path));
        }
        // Build real Iced Element view tree AND audit all render-time diagnostics.
        let _ = controller.engine.audit_tab_render_diagnostics(tab_id);
        {
            let _element = controller.engine.view();
        }

        let entries: Vec<_> = controller
            .engine
            .diagnostics()
            .entries()
            .iter()
            .filter(|d| d.severity >= FyreDiagnosticSeverity::Warning)
            .cloned()
            .collect();

        if route.expects_diagnostics {
            resiliency_diagnostics += entries.len();
            if entries.is_empty() {
                return Err("Expected intentional FYRE-* diagnostics on /resiliency, got 0".to_owned());
            }
        } else {
            for d in entries {
                unexpected_diagnostics.push((route.path.to_owned(), d.code, d.message));
            }
        }
        total_nodes_rendered += node_count;
        routes_checked += 1;
    }

    if !unexpected_diagnostics.is_empty() {
        return Err(format!(
            "Unexpected diagnostics during 16-route headless check: {unexpected_diagnostics:?}"
        ));
    }

    Ok(HeadlessCheckReport {
        routes_checked,
        total_nodes_rendered,
        resiliency_diagnostics,
        unexpected_diagnostics,
    })
}

/// Metrics returned by [`run_release_benchmark`] (`SPEC.md` §6.2 & §12.2).
#[derive(Debug, Clone)]
pub struct BenchmarkReport {
    pub modifier_cold_parse_us: f64,
    pub modifier_lru_hit_us: f64,
    pub commit_apply_us: f64,
    pub wire_2000_depth_ms: f64,
    pub showcase_16_routes_ms: f64,
}

/// Runs reproducible performance benchmarks across modifier parsing, LRU caching, commit apply,
/// 2,000-depth `FYRE_WIRE_V1` round-trip, and 16-route real Iced view construction.
#[must_use]
pub fn run_release_benchmark() -> BenchmarkReport {
    let sample_style = ".padding(16).background(#1e293b).border_radius(12).opacity(0.95)";

    // 1. Modifier cold parse (uncached)
    let cold_iters = 500u32;
    let t_cold = Instant::now();
    for i in 0..cold_iters {
        let reg = IcedStyleRegistry::new();
        let _ = reg.parse_cached(&format!("{sample_style}.spacing({})", i % 16));
    }
    let modifier_cold_parse_us = (t_cold.elapsed().as_secs_f64() * 1_000_000.0) / f64::from(cold_iters);

    // 2. Modifier LRU cache hit
    let reg = IcedStyleRegistry::new();
    let _ = reg.parse_cached(sample_style);
    let hit_iters = 20_000u32;
    let t_hit = Instant::now();
    for _ in 0..hit_iters {
        let _ = reg.parse_cached(sample_style);
    }
    let modifier_lru_hit_us = (t_hit.elapsed().as_secs_f64() * 1_000_000.0) / f64::from(hit_iters);

    // 3. Incremental RenderCommit apply
    let mut store = FyreNodeStore::new();
    let root = FyreSubtreeNode::element(FyreNodeId(1), "Column")
        .with_children(vec![FyreSubtreeNode::text(FyreNodeId(2), "0")]);
    let _ = store.apply_commit(
        &RenderCommit {
            tab_id: FyreTabId(1),
            sequence: 1,
            timestamp_ns: 0,
            style_table: Vec::new(),
            ops: vec![RenderOp::ResetDocument { root }],
            diagnostics: Vec::new(),
        },
        None,
    );
    let commit_iters = 5_000u64;
    let t_commit = Instant::now();
    for seq in 2..(2 + commit_iters) {
        let _ = store.apply_commit(
            &RenderCommit {
                tab_id: FyreTabId(1),
                sequence: seq,
                timestamp_ns: 0,
                style_table: Vec::new(),
                ops: vec![RenderOp::SetText { node_id: FyreNodeId(2), text: seq.to_string() }],
                diagnostics: Vec::new(),
            },
            None,
        );
    }
    #[allow(clippy::cast_precision_loss)]
    let commit_apply_us = (t_commit.elapsed().as_secs_f64() * 1_000_000.0) / (commit_iters as f64);

    // 4. 2,000-depth FYRE_WIRE_V1 encode + decode + apply + teardown round-trip
    let t_depth = Instant::now();
    let mut deep = FyreSubtreeNode::element(FyreNodeId(2001), "Text")
        .with_children(vec![FyreSubtreeNode::text(FyreNodeId(2002), "leaf")]);
    for depth in (1..=2000u64).rev() {
        deep = FyreSubtreeNode::element(FyreNodeId(depth), "Column").with_children(vec![deep]);
    }
    let deep_commit = RenderCommit {
        tab_id: FyreTabId(1),
        sequence: 1,
        timestamp_ns: 0,
        style_table: Vec::new(),
        ops: vec![RenderOp::ResetDocument { root: deep }],
        diagnostics: Vec::new(),
    };
    let wire = encode_render_commit(&deep_commit).expect("2000-depth encode");
    let decoded = decode_render_commit(&wire).expect("2000-depth decode");
    let mut deep_store = FyreNodeStore::new();
    let res = deep_store.apply_commit(&decoded, None);
    assert!(res.applied);
    deep_store.clear();
    let wire_2000_depth_ms = t_depth.elapsed().as_secs_f64() * 1000.0;

    // 5. Full 16-route real Iced view build sweep
    let t_routes = Instant::now();
    let report = run_headless_check(None).expect("16-route benchmark sweep failed");
    assert_eq!(report.routes_checked, 16);
    let showcase_16_routes_ms = t_routes.elapsed().as_secs_f64() * 1000.0;

    BenchmarkReport {
        modifier_cold_parse_us,
        modifier_lru_hit_us,
        commit_apply_us,
        wire_2000_depth_ms,
        showcase_16_routes_ms,
    }
}
