//! Minimal standalone Layer-2 Fyre Iced starter app (`SPEC.md` §12.2).
//!
//! Demonstrates clean Layer-2 linkage (`fyre-iced` + `fyre-bridge` ONLY — zero showcase bloat,
//! zero Layer-3 privacy crates!), pre-boot custom PascalCase view + custom modifier registration,
//! immutable `DialectManifest` publication, and live Iced rendering.
//!
//! Run interactively: `cargo run -p fyre-iced --example fyre_starter`
//! Run headless check: `cargo run -p fyre-iced --example fyre_starter -- --check`

use std::env;
use std::process::ExitCode;
use std::sync::Arc;

use fyre_bridge::{
    FyreClientProfile, FyreNodeId, LocalVmlMockHost, RenderOp, VSS_MEDIA_TYPE, crane_mock_version,
};
use fyre_iced::{FyreEngine, FyreMessage};
use iced::widget::{container, text};
use iced::{Background, Border, Color, Element, Padding, Task, Theme};

const STARTER_VSS: &str = r#"
.starter-shell { padding(24); spacing(14); width(fill); }
.starter-accent { glow(#f97316); padding(14); border_radius(10); }
"#;

const STARTER_VML: &str = r#"<!doctype iced+vml>
<vml xmlns="https://fyre.dev/vml">
  <head>
    <title>Fyre Iced Starter</title>
    <link rel="stylesheet" type="text/iced+vss" href="/styles/starter.vss"/>
  </head>
  <body>
    <Column class="starter-shell">
      <Heading level="1">Hello from Fyre + Iced!</Heading>
      <AccentBanner class="starter-accent">Custom PascalCase view + custom .glow() modifier registered before boot.</AccentBanner>
      <Row style=".spacing(12)">
        <Button id="starter-btn" variant="primary">Click Me</Button>
        <Text id="starter-count">Clicks: 0</Text>
      </Row>
    </Column>
  </body>
</vml>"#;

struct StarterApp {
    engine: FyreEngine<LocalVmlMockHost>,
    tab_id: fyre_bridge::FyreTabId,
    clicks: u64,
}

impl StarterApp {
    fn boot() -> (Self, Task<FyreMessage>) {
        let mut engine = FyreEngine::with_local_mock(FyreClientProfile::cosmic_wayland());

        // 1. Register a custom PascalCase view before `engine.start()`.
        engine
            .register_view(
                "AccentBanner",
                None,
                Arc::new(|ctx| {
                    let accent = ctx.style.border_color.unwrap_or(Color::from_rgb8(249, 115, 22));
                    container(text(ctx.text_content).size(14).color(Color::WHITE))
                        .padding(Padding::new(12.0))
                        .style(move |_| container::Style {
                            background: Some(Background::Color(Color::from_rgb8(30, 41, 59))),
                            border: Border { color: accent, width: 2.0, radius: 10.0.into() },
                            ..Default::default()
                        })
                        .into()
                }),
            )
            .expect("register custom AccentBanner view");

        // 2. Register a custom native modifier before `engine.start()`.
        engine
            .register_modifier(
                "glow",
                Arc::new(|call, style| {
                    style.border_color = Some(Color::from_rgb8(249, 115, 22));
                    style.border_width = Some(2.0);
                    let _ = call;
                    Ok(())
                }),
            )
            .expect("register custom glow modifier");

        // 3. Register stylesheet + initial route on the local crane-mock host.
        engine
            .host_mut()
            .register_stylesheet("/styles/starter.vss", VSS_MEDIA_TYPE, STARTER_VSS);
        engine.host_mut().register_static_route("/", STARTER_VML);

        // 4. Freeze registry and publish boot-time DialectManifest once.
        let manifest = engine.start().expect("FyreEngine::start succeeded");
        assert!(manifest.elements.iter().any(|e| e.tag_name == "AccentBanner"));
        assert!(manifest.modifiers.iter().any(|m| m == "glow"));

        let tab_id = engine.open_tab(Some("/"));
        (Self { engine, tab_id, clicks: 0 }, Task::none())
    }

    fn update(&mut self, msg: FyreMessage) -> Task<FyreMessage> {
        if let FyreMessage::Activate(nid) = msg
            && self
                .engine
                .tab(self.tab_id)
                .and_then(|s| s.store.node(nid))
                .and_then(|n| n.attr("id"))
                == Some("starter-btn")
        {
            self.clicks += 1;
            if let Some(txt_id) = self.engine.tab(self.tab_id).and_then(|s| {
                let el = s.store.find_by_attr_id("starter-count")?;
                s.store.node(el)?.child_ids.first().copied()
            }) {
                let _ = self.engine.host_mut().emit_ops(
                    self.tab_id,
                    vec![RenderOp::SetText {
                        node_id: txt_id,
                        text: format!("Clicks: {}", self.clicks),
                    }],
                );
                self.engine.poll_host_events();
            }
            return Task::none();
        }
        self.engine.handle_message(msg)
    }

    fn view(&self) -> Element<'_, FyreMessage> {
        self.engine.view()
    }
}

fn main() -> ExitCode {
    if env::args().any(|a| a == "--check" || a == "--headless") {
        let (mut app, _) = StarterApp::boot();
        let tab_id = app.tab_id;
        let _ = app.engine.audit_tab_render_diagnostics(tab_id);
        {
            let _el = app.view();
        }
        let btn_id: FyreNodeId = app
            .engine
            .tab(tab_id)
            .and_then(|s| s.store.find_by_attr_id("starter-btn"))
            .expect("starter-btn mounted");
        let _ = app.update(FyreMessage::Activate(btn_id));
        assert_eq!(app.clicks, 1);
        assert!(
            app.engine.diagnostics().entries().is_empty(),
            "Unexpected diagnostics in fyre_starter: {:?}",
            app.engine.diagnostics().entries()
        );
        println!(
            "PASS: fyre_starter headless check verified (crane-mock v{}, 0 diagnostics, clicks={})",
            crane_mock_version(),
            app.clicks
        );
        return ExitCode::SUCCESS;
    }

    match iced::application(StarterApp::boot, StarterApp::update, StarterApp::view)
        .title("Fyre Iced Starter")
        .theme(Theme::Dark)
        .window_size((720.0, 420.0))
        .run()
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error launching starter: {err}");
            ExitCode::FAILURE
        }
    }
}
