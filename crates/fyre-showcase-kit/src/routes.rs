//! Canonical 16-route showcase catalog (`SPEC.md` §12.2).

/// Descriptor for one of the 16 canonical Fyre Iced showcase screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShowcaseRoute {
    pub index: u8,
    pub path: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub expects_diagnostics: bool,
}

/// All 16 canonical showcase routes in spec order.
pub const SHOWCASE_ROUTES: &[ShowcaseRoute] = &[
    ShowcaseRoute {
        index: 1,
        path: "/counter",
        title: "Counter & Overview",
        subtitle: "Live RenderOp diffs & crane-mock overview",
        expects_diagnostics: false,
    },
    ShowcaseRoute {
        index: 2,
        path: "/desktop-native",
        title: "Desktop-Native (Accept)",
        subtitle: "RFC 9110 Accept across COSMIC, Linux, macOS, Windows",
        expects_diagnostics: false,
    },
    ShowcaseRoute {
        index: 3,
        path: "/vss",
        title: "View Style Sheets (VSS 1.0)",
        subtitle: "@layer, @media, @supports, &, var(), attr(), reset;",
        expects_diagnostics: false,
    },
    ShowcaseRoute {
        index: 4,
        path: "/typography",
        title: "Typography & Fonts",
        subtitle: "Headings, weights, Markdown, and <FontFace>",
        expects_diagnostics: false,
    },
    ShowcaseRoute {
        index: 5,
        path: "/buttons",
        title: "Buttons, Menus & Actions",
        subtitle: "Button variants, <Link>, MouseArea, hover & disabled",
        expects_diagnostics: false,
    },
    ShowcaseRoute {
        index: 6,
        path: "/forms",
        title: "Forms & Controls",
        subtitle: "TextInput, SecureField, TextEditor, Slider, PickList, ComboBox",
        expects_diagnostics: false,
    },
    ShowcaseRoute {
        index: 7,
        path: "/indicators",
        title: "Indicators & Feedback",
        subtitle: "ProgressBar, ProgressView, Gauge, Badge, WAI-ARIA",
        expects_diagnostics: false,
    },
    ShowcaseRoute {
        index: 8,
        path: "/layout",
        title: "Layout & Grids",
        subtitle: "Column, Row, Stack, Grid, Card, PaneGrid, DisclosureGroup",
        expects_diagnostics: false,
    },
    ShowcaseRoute {
        index: 9,
        path: "/collections",
        title: "Lists, Tables & Collections",
        subtitle: "Scrollable, List, TabView, Table & live insert/remove",
        expects_diagnostics: false,
    },
    ShowcaseRoute {
        index: 10,
        path: "/graphics",
        title: "Graphics, Shapes & Charts",
        subtitle: "Canvas, Rectangle, RoundedRectangle, Circle, Capsule, Svg",
        expects_diagnostics: false,
    },
    ShowcaseRoute {
        index: 11,
        path: "/animations",
        title: "Motion & Animations",
        subtitle: "PhaseAnimator, KeyframeAnimator & reduced-motion",
        expects_diagnostics: false,
    },
    ShowcaseRoute {
        index: 12,
        path: "/media",
        title: "Images & Symbols",
        subtitle: "Image, Svg & AsyncImage phase.empty/success/failure",
        expects_diagnostics: false,
    },
    ShowcaseRoute {
        index: 13,
        path: "/navigation",
        title: "Navigation, Sheets & Dialogs",
        subtitle: "Push/pop stack, sheet vs fullScreenCover, alert/confirm/prompt",
        expects_diagnostics: false,
    },
    ShowcaseRoute {
        index: 14,
        path: "/lifecycle",
        title: "Lifecycle Templates & Offline",
        subtitle: "4-tier <head> templates, overlay/replace, PWA offline cache",
        expects_diagnostics: false,
    },
    ShowcaseRoute {
        index: 15,
        path: "/resiliency",
        title: "Resiliency & Diagnostics Lab",
        subtitle: "Intentional FYRE-TAG/MOD/ATTR/VIEW faults & WAI-ARIA",
        expects_diagnostics: true,
    },
    ShowcaseRoute {
        index: 16,
        path: "/benchmark",
        title: "Benchmark & Diff Stress",
        subtitle: "Rapid 200-node RenderOp diff bursts & latency telemetry",
        expects_diagnostics: false,
    },
];

/// Looks up a canonical showcase route by path (accepts alias `/device-native` -> `/desktop-native`).
#[must_use]
pub fn find_route(path: &str) -> Option<&'static ShowcaseRoute> {
    let norm = if path == "/device-native" { "/desktop-native" } else { path };
    SHOWCASE_ROUTES.iter().find(|r| r.path == norm)
}
