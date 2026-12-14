//! Layer 4 Fyre Iced 16-route showcase kit, fixtures, controller, and 3-tab source inspector.

pub mod app;
pub mod controller;
pub mod fixtures;
pub mod inspector;
pub mod routes;

pub use app::{
    BenchmarkReport, HeadlessCheckReport, ShowcaseApp, ShowcaseMessage, ShowcaseOptions,
    run_headless_check, run_release_benchmark,
};
pub use controller::ShowcaseController;
pub use fixtures::{FYRE_MARK_SVG, ICED_VSS, TOKENS_VSS, route_vml, vml_benchmark};
pub use inspector::{InspectorTab, highlight_vml_line, view_source_inspector};
pub use routes::{SHOWCASE_ROUTES, ShowcaseRoute, find_route};
