//! VML 2.1 (`text/iced+vml`) and VSS 1.1 (`text/iced+vss` + `text/vss`) fixtures for all 16
//! canonical Fyre Iced showcase screens.

use fyre_bridge::FyreClientProfile;

/// Bundled Fyre Faceted Glass Planes mark SVG (`fyre-project/fyre-brand`).
pub const FYRE_MARK_SVG: &[u8] = include_bytes!("../../../assets/fyre-mark.svg");

/// Compact inline SVG demo vector used on `/graphics` and `/media`.
const DEMO_SVG_VECTOR: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="#f97316"/><stop offset="100%" stop-color="#38bdf8"/></linearGradient></defs><rect x="4" y="4" width="56" height="56" rx="14" fill="url(#g)"/><polygon points="32,14 48,44 32,36 16,44" fill="#ffffff"/></svg>"##;

/// Shared dialect-agnostic VSS 1.0 token stylesheet (`text/vss`) imported via `@import`.
pub const TOKENS_VSS: &str = r#"/* Shared dialect-agnostic Fyre design tokens (`text/vss`) */
:root {
  --fyre-accent: #f97316;
  --fyre-sky: #38bdf8;
  --fyre-emerald: #22c55e;
  --fyre-surface: #1e293b;
  --fyre-surface-alt: #0f172a;
  --fyre-border: #334155;
  --fyre-text: #f8fafc;
  --fyre-muted: #94a3b8;
  --fyre-radius: 12;
  --fyre-pad: 16;
  --fyre-gap: 12;
}

@media (prefers-color-scheme: light) {
  :root {
    --fyre-accent: #c2410c;
    --fyre-sky: #0369a1;
    --fyre-emerald: #15803d;
    --fyre-surface: #f8fafc;
    --fyre-surface-alt: #ffffff;
    --fyre-border: #cbd5e1;
    --fyre-text: #0f172a;
    --fyre-muted: #475569;
  }
}
"#;

/// Iced dialect stylesheet (`text/iced+vss`) exercising `@import`, `@layer`, `@media`,
/// `@supports`, `&` nesting, `var()`, `attr()`, and `reset;`.
pub const ICED_VSS: &str = r#"@layer tokens, base, components, utilities;
@import url("/styles/tokens.vss") layer(tokens);

@layer base {
  .screen {
    padding(var(--fyre-pad));
    spacing(var(--fyre-gap));
    width(fill);
  }

  .hero-title {
    size(24);
    bold();
    color(var(--fyre-text));
  }

  .muted {
    size(13);
    color(var(--fyre-muted));
  }

  .accent-copy {
    color(var(--fyre-sky));
  }
}

@layer components {
  .vss-card {
    padding(16);
    background(var(--fyre-surface));
    border_width(1);
    border_color(var(--fyre-border));
    border_radius(var(--fyre-radius));
    spacing(10);

    & .vss-card-title {
      size(16);
      bold();
      color(var(--fyre-sky));
    }
  }

  .vss-reset-demo {
    padding(24);
    background(#ef4444);
    reset;
    padding(14);
    background(var(--fyre-surface));
    border_width(1);
    border_color(var(--fyre-emerald));
    border_radius(10);
  }

  .attr-card {
    padding(14);
    border_width(2);
    border_color(attr(data-accent, #f97316));
    border_radius(10);
  }
}

@supports (shadow(12)) {
  .elevated {
    shadow(12, 0, 4);
  }
}

@media (prefers-color-scheme: dark) {
  .media-badge {
    background(#1e3a8a);
    color(#e0f2fe);
  }
}

@media (prefers-color-scheme: light) {
  .media-badge {
    background(#e0f2fe);
    color(#0c4a6e);
  }
}
"#;

/// Returns the VML 2.0 fixture for route `path` (dynamic for `/desktop-native`).
#[must_use]
pub fn route_vml(
    path: &str,
    profile: &FyreClientProfile,
    counter_value: i64,
    crane_version: &str,
) -> String {
    match path {
        "/counter" => vml_counter(counter_value, crane_version),
        "/desktop-native" | "/device-native" => vml_desktop_native(profile),
        "/vss" => vml_vss(),
        "/typography" => vml_typography(),
        "/buttons" => vml_buttons(),
        "/forms" => vml_forms(),
        "/indicators" => vml_indicators(),
        "/layout" => vml_layout(),
        "/collections" => vml_collections(),
        "/graphics" => vml_graphics(),
        "/animations" => vml_animations(profile.reduced_motion),
        "/media" => vml_media(),
        "/navigation" => vml_navigation(),
        "/navigation/detail-1" => vml_navigation_detail(1),
        "/navigation/detail-2" => vml_navigation_detail(2),
        "/navigation/sheet" => vml_navigation_modal("Sheet Destination"),
        "/navigation/cover" => vml_navigation_modal("Full-Screen Cover Destination"),
        "/lifecycle" => vml_lifecycle(),
        "/lifecycle/cached" => vml_lifecycle_cached(),
        "/resiliency" => vml_resiliency(),
        "/benchmark" => vml_benchmark(0, 0.0),
        _ => vml_counter(counter_value, crane_version),
    }
}

fn wrap_doc(title: &str, extra_head: &str, body: &str) -> String {
    let escaped_title = escape_xml(title);
    format!(
        r#"<!doctype iced+vml>
<vml xmlns="https://fyre.dev/vml">
  <head>
    <title>{escaped_title}</title>
    <link rel="stylesheet" type="text/iced+vss" href="/styles/iced.vss"/>
{extra_head}  </head>
  <body>
{body}
  </body>
</vml>"#
    )
}

fn vml_counter(count: i64, crane_version: &str) -> String {
    wrap_doc(
        "Counter & Overview",
        "",
        &format!(
            r#"    <Column class="screen">
      <Row wrap="true" style=".spacing(10)">
        <Heading level="1">Fyre Native Client for Iced</Heading>
        <Badge tone="success">iced · crane-mock v{crane_version}</Badge>
      </Row>
      <Text class="muted">Pure Elm-architecture composable Rust GUI powering System76 COSMIC, Linux, macOS, and Windows over text/iced+vml &amp; text/iced+vss.</Text>
      <Card title="Interactive RenderOp Counter" subtitle="Every click dispatches InputEvent::Activate and receives an incremental RenderOp::SetText diff">
        <Row wrap="true" style=".spacing(12)">
          <Button id="counter-dec" variant="secondary">Decrement (-1)</Button>
          <Heading id="counter-value" level="2">Count: {count}</Heading>
          <Button id="counter-inc" variant="primary">Increment (+1)</Button>
          <Button id="counter-reset" variant="danger">Reset</Button>
        </Row>
      </Card>
      <Card title="4-Layer Conformance Architecture">
        <Text>Layer 1: fyre-bridge (0 external crate deps, libcrane_mock.a FFI, FYRE_WIRE_V1)</Text>
        <Text>Layer 2: fyre-iced (55+ PascalCase widgets, ModifierParser + 512 LRU, VSS §11, Media/Fonts, 4-tier lifecycle)</Text>
        <Text>Layer 3: fyre-location, fyre-motion, fyre-notifications (strictly opt-in privacy-isolated crates)</Text>
        <Text>Layer 4: fyre-showcase-kit + fyre-iced desktop app + fyre_starter example</Text>
      </Card>
    </Column>"#
        ),
    )
}

fn vml_desktop_native(profile: &FyreClientProfile) -> String {
    let accept = escape_xml(&profile.accept_header());
    let target = profile.target.as_str();
    let compositor = profile.compositor.map_or("unknown", |c| c.as_str());
    let theme = escape_xml(profile.theme.as_deref().unwrap_or("default"));
    let scheme = profile.color_scheme.as_str();
    let tiling = profile.tiling.unwrap_or(false);
    let layout_hint = if tiling {
        "COSMIC Auto-Tiling Active — compact split panes with crisp borders"
    } else {
        "Floating Window Manager — generous desktop cards & elevated shadows"
    };
    wrap_doc(
        "Desktop-Native Accept Negotiation",
        "",
        &format!(
            r#"    <Column class="screen">
      <Heading level="1">Desktop-Native RFC 9110 Accept Negotiation</Heading>
      <Text class="muted">Dynamically generated by crane-mock from the live FyreClientProfile Accept header.</Text>
      <Card title="Live Negotiated Accept Header">
        <Text style=".font(monospace).size(12)">Accept: {accept}</Text>
      </Card>
      <Grid columns="2" spacing="12">
        <Card title="Active Desktop Target">
          <Text>Target: {target}</Text>
          <Text>Compositor: {compositor}</Text>
          <Text>Theme: {theme}</Text>
        </Card>
        <Card title="Window &amp; Appearance">
          <Text>Color Scheme: {scheme}</Text>
          <Text>Tiling WM: {tiling}</Text>
          <Text>Viewport: {w}x{h} @{s}x</Text>
        </Card>
      </Grid>
      <Card title="Adaptive Desktop Layout Hint">
        <Text>{layout_hint}</Text>
      </Card>
      <Card title="Switch Live Desktop Preset (Re-negotiates Accept)">
        <Row wrap="true" style=".spacing(8)">
          <Button id="preset-cosmic" variant="primary">COSMIC Wayland (Tiling)</Button>
          <Button id="preset-linux" variant="secondary">Linux X11</Button>
          <Button id="preset-macos" variant="secondary">macOS Quartz (Light)</Button>
          <Button id="preset-windows" variant="secondary">Windows DWM</Button>
          <Button id="preset-toggle-tiling" variant="success">Toggle Tiling</Button>
        </Row>
      </Card>
    </Column>"#,
            w = profile.width,
            h = profile.height,
            s = profile.scale,
        ),
    )
}

fn vml_vss() -> String {
    let inline_vss = r##"    <style type="text/iced+vss">
      .inline-accent {
        border_width(2);
        border_color(#a855f7);
        border_radius(10);
        padding(12);
      }
    </style>
"##;
    wrap_doc(
        "View Style Sheets (VSS 1.1)",
        inline_vss,
        r##"    <Column class="screen">
      <Heading level="1">View Style Sheets (VSS 1.1)</Heading>
      <Text class="muted">External text/iced+vss + @import text/vss + inline &lt;style&gt; resolved by crane-mock VSS Core.</Text>
      <Column class="vss-card elevated">
        <Text class="vss-card-title">Cascade Layers, Nesting (&amp;), var(), and @supports (shadow(12))</Text>
        <Text>This card combines @layer tokens/components, nested selectors, CSS custom properties, and lock-free @supports probing.</Text>
      </Column>
      <Column class="vss-reset-demo">
        <Text style=".bold()">reset; Barrier Demonstration</Text>
        <Text>Prior red background was cleared by reset; and replaced cleanly with emerald-bordered surface.</Text>
      </Column>
      <Column class="attr-card" data-accent="#38bdf8">
        <Text style=".bold()">Reactive attr(data-accent) Styling</Text>
        <Text>Border color resolves dynamically from the node's own data-accent attribute.</Text>
      </Column>
      <Column class="inline-accent">
        <Row wrap="true" style=".spacing(10)">
          <Badge class="media-badge">@media (prefers-color-scheme)</Badge>
          <Text>Inline &lt;style type="text/iced+vss"&gt; composes seamlessly with external sheets.</Text>
        </Row>
      </Column>
    </Column>"##,
    )
}

fn vml_typography() -> String {
    let head_font = r#"    <FontFace family="FyreDisplay" src="https://fyre.dev/fonts/fyre-display.ttf" weight="700" style="normal" display="swap" />
"#;
    wrap_doc(
        "Typography & Fonts",
        head_font,
        r####"    <Column class="screen">
      <Heading level="1">Typography &amp; Web Fonts</Heading>
      <Card title="Heading Hierarchy">
        <Heading level="1">Heading Level 1 (26px Bold)</Heading>
        <Heading level="2">Heading Level 2 (21px Bold)</Heading>
        <Heading level="3">Heading Level 3 (17px Bold)</Heading>
        <Title level="3">PascalCase &lt;Title&gt; Custom Element (Distinct from &lt;title&gt;)</Title>
      </Card>
      <Card title="Web Fonts (&lt;FontFace&gt;), Weights &amp; Text Decorations">
        <Text style=".font(FyreDisplay).size(16).font_weight(bold)">Custom &lt;FontFace family="FyreDisplay"&gt; loaded asynchronously via Task + Font::with_name.</Text>
        <Text style=".font_weight(light).size(14)">Light (300) · Normal (400) · Semibold (600) · Black (900) font_weight support.</Text>
        <Text style=".bold().size(15)">Bold 15px statement rendered via Iced Text context modifiers.</Text>
        <Text class="accent-copy" style=".italic()">Italic theme-adaptive copy using VSS §11 text-context partitioning (high contrast in Light &amp; Dark).</Text>
        <Row wrap="true" style=".spacing(16)">
          <Text style=".underline()">Underlined Text (.underline())</Text>
          <Text style=".strikethrough()">Strikethrough Text (.strikethrough())</Text>
        </Row>
        <Text style=".font(monospace).size(13)">Monospace code span: text/iced+vml · FYRE_WIRE_V1 (0x46595201)</Text>
      </Card>
      <Card title="Rich Markdown Rendering (iced::widget::markdown)">
        <Markdown source="### Composable Iced Markdown&#10;&#10;Fyre renders **bold**, *italic*, and `inline code` natively using `iced::widget::markdown`." />
      </Card>
    </Column>"####,
    )
}

fn vml_buttons() -> String {
    wrap_doc(
        "Buttons, Menus & Actions",
        "",
        r##"    <Column class="screen">
      <Heading level="1">Buttons, Links &amp; Actions</Heading>
      <Card title="Button Variants">
        <Row wrap="true" style=".spacing(10)">
          <Button id="btn-primary" variant="primary">Primary Action</Button>
          <Button id="btn-secondary" variant="secondary">Secondary</Button>
          <Button id="btn-success" variant="success">Confirm</Button>
          <Button id="btn-danger" variant="danger">Destructive</Button>
          <Button id="btn-disabled" disabled="true">Disabled</Button>
        </Row>
        <Text id="btn-status" class="muted">Click any button or link to trigger a live RenderOp update.</Text>
      </Card>
      <Card title="PascalCase &lt;Link&gt; &amp; Interactive MouseArea">
        <Row wrap="true" style=".spacing(14)">
          <Link id="docs-link" destination="https://fyre.dev" title="Fyre Project Docs">Open Fyre Project Docs</Link>
          <Tooltip text="Rendered with iced::widget::tooltip">
            <Badge tone="success">Hover for Tooltip</Badge>
          </Tooltip>
        </Row>
        <MouseArea id="hover-area">
          <Container style=".padding(12).border_width(1).border_color(#0369a1).border_radius(8)">
            <Text>Interactive MouseArea (click or hover)</Text>
          </Container>
        </MouseArea>
        <Text id="hover-status" class="muted">MouseArea idle — hover or click above.</Text>
      </Card>
    </Column>"##,
    )
}

fn vml_forms() -> String {
    wrap_doc(
        "Forms & Controls",
        "",
        r#"    <Column class="screen">
      <Heading level="1">Forms &amp; Unidirectional Controls</Heading>
      <Text class="muted">All form controls flow strictly upward via InputEvent::EditControl and render authoritative RenderOp::SetControlState diffs.</Text>
      <Form spacing="12">
        <Card title="Text Inputs">
          <TextInput id="form-name" value="COSMIC Explorer" placeholder="Display name" />
          <SecureField id="form-secret" value="hunter2" placeholder="API Token" />
          <TextEditor id="form-notes" value="Multi-line Iced TextEditor backed by text_editor::Content." placeholder="Notes..." />
        </Card>
        <Card title="Booleans &amp; Radio Selection">
          <Row wrap="true" style=".spacing(16)">
            <Checkbox id="form-check" label="Enable hardware acceleration" checked="true" />
            <Toggler id="form-toggle" label="COSMIC Auto-Tiling" isOn="true" />
          </Row>
          <Row wrap="true" style=".spacing(16)">
            <Radio id="form-radio-wgpu" group="renderer" label="wgpu (Vulkan/Metal)" value="wgpu" checked="true" selected="wgpu" />
            <Radio id="form-radio-skia" group="renderer" label="tiny-skia (Software)" value="skia" checked="false" selected="wgpu" />
            <Radio id="form-radio-disabled" group="renderer" label="legacy-gl (Disabled)" value="gl" disabled="true" />
          </Row>
        </Card>
        <Card title="Numeric &amp; Picker Controls">
          <Slider id="form-slider" value="65" in="0...100" step="5" />
          <Stepper id="form-stepper" label="Worker Threads" value="4" min="1" max="16" step="1" />
          <Row wrap="true" style=".spacing(12)">
            <PickList id="form-pick" options="COSMIC Dark,Tokyo Night,Catppuccin Mocha,Nord" selection="COSMIC Dark" />
            <ComboBox id="form-combo" options="Wayland,X11,Quartz,DWM" selection="Wayland" placeholder="Compositor..." />
          </Row>
        </Card>
        <Text id="form-echo" class="muted">Form state synchronized with crane-mock host.</Text>
      </Form>
    </Column>"#,
    )
}

fn vml_indicators() -> String {
    wrap_doc(
        "Indicators & Feedback",
        "",
        r#"    <Column class="screen">
      <Heading level="1">Indicators &amp; Feedback</Heading>
      <Card title="Progress Bars &amp; Gauges">
        <ProgressBar value="0.72" min="0" max="1" />
        <ProgressView label="Asset Sync" value="0.45" min="0" max="1" />
        <ProgressView label="Indeterminate Activity" indeterminate="true" />
        <Gauge label="GPU Frame Budget" value="84" min="0" max="100" unit="%" />
      </Card>
      <Card title="Status Badges &amp; WAI-ARIA Live Regions">
        <Row wrap="true" style=".spacing(10)">
          <Badge tone="success" role="status" aria-live="polite">Connected</Badge>
          <Badge tone="warning" role="status">Degraded Latency</Badge>
          <Badge tone="danger" role="alert" aria-live="assertive">Alert Region</Badge>
        </Row>
      </Card>
      <ContentUnavailableView title="No Pending Alerts" description="All runtime checks passed with zero errors." />
    </Column>"#,
    )
}

fn vml_layout() -> String {
    wrap_doc(
        "Layout & Grids",
        "",
        r#"    <Column class="screen">
      <Heading level="1">Composable Layout &amp; Grids</Heading>
      <Grid columns="3" spacing="10">
        <Card title="Column / VStack"><Text>Vertical composition</Text></Card>
        <Card title="Row / HStack"><Text>Horizontal composition</Text></Card>
        <Card title="Stack / ZStack"><Text>Layered overlays</Text></Card>
      </Grid>
      <GroupBox label="Section &amp; Dividers">
        <Row style=".spacing(10)">
          <Text>Leading Item</Text>
          <Spacer />
          <Badge tone="success">Trailing</Badge>
        </Row>
        <Divider />
        <DisclosureGroup id="layout-disclosure" label="Expandable DisclosureGroup" isExpanded="true">
          <Text class="muted">Nested content revealed cleanly inside DisclosureGroup.</Text>
        </DisclosureGroup>
      </GroupBox>
      <Card title="Resizable Iced PaneGrid">
        <PaneGrid>
          <Column title="Workspace Explorer (Left Pane)" style=".spacing(6)">
            <Badge tone="success">Active Workspace</Badge>
            <Text>Drag the vertical split divider to resize panes live.</Text>
          </Column>
          <Column title="Live Document Inspector (Right Pane)" style=".spacing(6)">
            <Badge tone="warning">Live Tree</Badge>
            <Text>Renders real child VML widgets inside each resizable pane.</Text>
          </Column>
        </PaneGrid>
      </Card>
    </Column>"#,
    )
}

fn vml_collections() -> String {
    wrap_doc(
        "Lists, Tables & Collections",
        "",
        r#"    <Column class="screen">
      <Heading level="1">Lists, Tables &amp; Collections</Heading>
      <TabView id="collections-tabs" selection="table">
        <Tab id="tab-table" value="table" label="Multi-Column Table">
          <Table>
            <TableColumn title="Crate" />
            <TableColumn title="Layer" />
            <TableColumn title="External Deps" />
            <TableRow><TableCell>fyre-bridge</TableCell><TableCell>Layer 1</TableCell><TableCell>0 (std + FFI)</TableCell></TableRow>
            <TableRow><TableCell>fyre-iced</TableCell><TableCell>Layer 2</TableCell><TableCell>iced 0.14.0</TableCell></TableRow>
            <TableRow><TableCell>fyre-location</TableCell><TableCell>Layer 3</TableCell><TableCell>Opt-in only</TableCell></TableRow>
          </Table>
        </Tab>
        <Tab id="tab-list" value="list" label="Dynamic List">
          <Row wrap="true" style=".spacing(8)">
            <Button id="list-add" variant="primary">Insert Item</Button>
            <Button id="list-remove" variant="secondary">Remove Last</Button>
          </Row>
          <KeyedColumn id="dynamic-list">
            <Card title="Item #1"><Text>Inserted via crane-mock tree store</Text></Card>
            <Card title="Item #2"><Text>Keyed by stable FyreNodeId</Text></Card>
          </KeyedColumn>
        </Tab>
        <Tab id="tab-selectable-list" value="selectable" label="Selectable &lt;List&gt;">
          <List id="collections-list" options="COSMIC Wayland,GNOME Mutter,KDE KWin,macOS Quartz,Windows DWM" selection="COSMIC Wayland" height="190" />
          <Text id="list-selection-status" class="muted">Selected compositor: COSMIC Wayland</Text>
        </Tab>
      </TabView>
    </Column>"#,
    )
}

fn vml_graphics() -> String {
    let svg_attr = escape_xml(DEMO_SVG_VECTOR);
    wrap_doc(
        "Graphics, Shapes & Charts",
        "",
        &format!(
            r#"    <Column class="screen">
      <Heading level="1">Vector Graphics, Shapes &amp; Canvas</Heading>
      <Card title="Hardware-Accelerated Iced Shapes (VSS §11 Shape Context)">
        <Row wrap="true" style=".spacing(16)">
          <Rectangle width="110" height="72" style=".fill(#38bdf8).stroke(#e0f2fe).stroke_width(2)" />
          <RoundedRectangle width="120" height="72" cornerRadius="14" style=".fill(#f97316).stroke(#ffedd5).stroke_width(2)" />
          <Circle width="72" height="72" style=".fill(#22c55e).stroke(#dcfce7).stroke_width(2)" />
          <Capsule width="130" height="56" style=".fill(#a855f7).stroke(#f3e8ff).stroke_width(2)" />
          <Svg alt="Fyre Vector Mark" width="68" height="68" data="{svg_attr}" />
        </Row>
      </Card>
      <Card title="Live Iced Canvas Bar Chart (Smooth 30 FPS Animation)">
        <Canvas mode="chart" width="460" height="150" style=".fill(#f97316)" />
      </Card>
    </Column>"#
        ),
    )
}

fn vml_animations(reduced_motion: bool) -> String {
    wrap_doc(
        "Motion & Animations",
        "",
        &format!(
            r#"    <Column class="screen">
      <Heading level="1">Declarative Motion &amp; Reduced Motion</Heading>
      <Row wrap="true" style=".spacing(12)">
        <Badge tone="success">reduced-motion: {reduced_motion}</Badge>
        <Button id="anim-toggle-rm" variant="secondary">Toggle Reduced Motion</Button>
        <Button id="anim-step" variant="primary">Advance Phase Tick</Button>
      </Row>
      <Card title="PhaseAnimator">
        <PhaseAnimator phases="Idle,Expanding,Glow,Settled">
          <ProgressBar value="0.65" min="0" max="1" />
        </PhaseAnimator>
      </Card>
      <Card title="KeyframeAnimator">
        <KeyframeAnimator keyframes="0ms,150ms,300ms">
          <Text>Automatically settles immediately without bounce when reduced-motion=true.</Text>
        </KeyframeAnimator>
      </Card>
    </Column>"#
        ),
    )
}

fn vml_media() -> String {
    let svg_attr = escape_xml(DEMO_SVG_VECTOR);
    wrap_doc(
        "Images & Symbols",
        "",
        &format!(
            r#"    <Column class="screen">
      <Heading level="1">Images, SVG &amp; AsyncImage Slots</Heading>
      <Grid columns="2" spacing="12">
        <Card title="Direct &lt;Image&gt; (content_fit: cover)">
          <Image src="https://fyre.dev/assets/sample-gradient.rgba" alt="Direct Gradient Image" width="220" height="96" style=".content_fit(cover)" />
        </Card>
        <Card title="Cached &lt;Svg&gt; Vector (content_fit: contain)">
          <Row wrap="true" style=".spacing(12)">
            <Svg alt="Fyre Mark SVG" width="72" height="72" data="{svg_attr}" style=".content_fit(contain)" />
            <Text class="muted">Vector handle cached per node revision in FyreRenderState.</Text>
          </Row>
        </Card>
      </Grid>
      <Grid columns="3" spacing="12">
        <Card title="phase.success Slot">
          <AsyncImage src="https://fyre.dev/assets/sample-gradient.rgba" alt="Fyre Gradient" width="180" height="96" style=".content_fit(contain)">
            <Text template="phase.success" class="muted">Loaded from FyreImageLoader LRU</Text>
          </AsyncImage>
        </Card>
        <Card title="phase.empty Slot">
          <AsyncImage src="https://fyre.dev/assets/pending-loading.png" alt="Loading Asset" width="180" height="96">
            <Badge template="phase.empty" tone="warning">Loading (phase.empty)</Badge>
          </AsyncImage>
        </Card>
        <Card title="phase.failure Slot">
          <AsyncImage src="https://fyre.dev/assets/broken-404.png" alt="Broken Asset" width="180" height="96">
            <Badge template="phase.failure" tone="danger">Fallback (phase.failure)</Badge>
          </AsyncImage>
        </Card>
      </Grid>
    </Column>"#
        ),
    )
}

fn vml_navigation() -> String {
    wrap_doc(
        "Navigation, Sheets & Dialogs",
        "",
        r#"    <Column class="screen">
      <Heading level="1">Navigation, Sheets &amp; FIFO Dialogs</Heading>
      <Card title="Stack Navigation &amp; Frozen Back-Stack Snapshots">
        <Row wrap="true" style=".spacing(10)">
          <NavigationLink destination="/navigation/detail-1">Push Detail #1</NavigationLink>
          <Button id="nav-sheet" variant="secondary">Present Sheet</Button>
          <Button id="nav-cover" variant="secondary">Present Full-Screen Cover</Button>
        </Row>
      </Card>
      <Card title="FIFO Native Dialog Queue (alert / confirm / prompt)">
        <Row wrap="true" style=".spacing(10)">
          <Button id="dlg-alert" variant="primary">Trigger Alert</Button>
          <Button id="dlg-confirm" variant="secondary">Trigger Confirm</Button>
          <Button id="dlg-prompt" variant="success">Trigger Prompt</Button>
        </Row>
        <Text id="dlg-result" class="muted">Dialog responses synchronize back to crane-mock by requestID.</Text>
      </Card>
    </Column>"#,
    )
}

fn vml_navigation_detail(level: u8) -> String {
    let next_link = if level == 1 {
        r#"<NavigationLink destination="/navigation/detail-2">Push Detail #2</NavigationLink>"#
    } else {
        ""
    };
    wrap_doc(
        &format!("Navigation Detail #{level}"),
        "",
        &format!(
            r#"    <Column class="screen">
      <Heading level="1">Navigation Stack Detail #{level}</Heading>
      <Text>Outgoing screen was captured into NavigationCoordinator's 16-entry LRU frozen snapshot cache.</Text>
      <Row style=".spacing(10)">
        <Button id="nav-back" variant="secondary">Go Back</Button>
        <Button id="nav-root" variant="danger">Pop To Root</Button>
        {next_link}
      </Row>
    </Column>"#
        ),
    )
}

fn vml_navigation_modal(title: &str) -> String {
    wrap_doc(
        title,
        "",
        &format!(
            r#"    <Column class="screen">
      <Heading level="1">{title}</Heading>
      <Text>Presented distinctly from standard push navigation; dismissing calls history.back().</Text>
      <Button id="nav-dismiss" variant="primary">Dismiss Modal</Button>
    </Column>"#
        ),
    )
}

fn vml_lifecycle() -> String {
    let head_templates = r#"    <template name="disconnected" presentation="overlay">
      <Column style=".padding(20).spacing(10)">
        <Heading level="2">Offline Mode (Tier-1 &lt;head&gt; Template)</Heading>
        <Text context="errorMessage">Connection offline — cached PWA routes remain accessible.</Text>
        <Row style=".spacing(8)">
          <Button action="retry">Retry</Button>
          <Button action="back">Back</Button>
        </Row>
      </Column>
    </template>
    <template name="error" presentation="replace">
      <Column style=".padding(20).spacing(10)">
        <Heading level="2">Server Error (Tier-1 Replace Template)</Heading>
        <Text context="errorMessage">Upstream returned an error.</Text>
        <Text context="statusCode">503</Text>
        <Row style=".spacing(8)">
          <Button action="retry">Retry</Button>
          <Button action="back">Back</Button>
        </Row>
      </Column>
    </template>
"#;
    wrap_doc(
        "Lifecycle Templates & Offline",
        head_templates,
        r#"    <Column class="screen">
      <Heading level="1">4-Tier &lt;head&gt; Lifecycle Templates &amp; Offline PWA</Heading>
      <Text class="muted">Per-origin SHA-256 disk cache (schemaVersion=1, ≤128 KiB, ≤32 origins LRU).</Text>
      <Card title="Preview Lifecycle Overlays &amp; Presentations">
        <Row wrap="true" style=".spacing(8)">
          <Button id="lc-launch" variant="secondary">Launch (Replace)</Button>
          <Button id="lc-connecting" variant="secondary">Connecting (Overlay)</Button>
          <Button id="lc-offline" variant="warning">Disconnected (Overlay)</Button>
          <Button id="lc-error" variant="danger">HTTP 503 (Replace)</Button>
        </Row>
      </Card>
      <Card title="Offline PWA Cache Verification">
        <Row wrap="true" style=".spacing(10)">
          <Badge id="lc-offline-badge" tone="success">Network: Online</Badge>
          <Button id="lc-toggle-offline" variant="secondary">Toggle Simulated Offline</Button>
          <NavigationLink destination="/lifecycle/cached">Open Cached PWA Route</NavigationLink>
          <NavigationLink destination="/lifecycle/uncached">Open Uncached Route</NavigationLink>
        </Row>
      </Card>
    </Column>"#,
    )
}

fn vml_lifecycle_cached() -> String {
    wrap_doc(
        "Offline-Cached PWA Route",
        "",
        r#"    <Column class="screen">
      <Heading level="1">Offline-Cached PWA Route</Heading>
      <Badge tone="success">ConnectionState: Connected (Served from Cache)</Badge>
      <Text>Per SPEC.md §9.4, loading a cached route while offline preserves Connected state with zero intrusive offline screen.</Text>
      <NavigationLink destination="/lifecycle">Return to Lifecycle Lab</NavigationLink>
    </Column>"#,
    )
}

fn vml_resiliency() -> String {
    wrap_doc(
        "Resiliency & Diagnostics Lab",
        "",
        r#"    <Column class="screen">
      <Heading level="1">Resiliency &amp; Diagnostics Lab</Heading>
      <Text class="muted">Intentionally exercises FYRE-TAG-001/002, FYRE-MOD-001..004, FYRE-ATTR-001, and FYRE-VIEW-001 with zero crashes.</Text>
      <Card title="1. Unknown Tag (FYRE-TAG-001) &amp; Casing Typo (FYRE-TAG-002)">
        <UnknownFutureWidget><Text>Transparent child rendered safely inside &lt;UnknownFutureWidget&gt;</Text></UnknownFutureWidget>
        <column><Text>Casing typo &lt;column&gt; emits FYRE-TAG-002 ("Did you mean &lt;Column&gt;?")</Text></column>
      </Card>
      <Card title="2. Modifier Faults (FYRE-MOD-001..004) &amp; SafeAttributes (FYRE-ATTR-001)">
        <Text style=".unknownMod().opacity(99).fill(#38bdf8).padding(8).bold()">Text with unknown mod, out-of-range opacity, and VSS §11 Shape-on-Text mismatch</Text>
        <Slider value="NaN" min="100" max="0" />
        <Link destination="javascript:alert(1)">Sanitized Unsafe Link</Link>
      </Card>
      <Card title="3. Throwing View Boundary Isolation (FYRE-VIEW-001)">
        <ThrowingCrashCard />
        <Text>Sibling text continues rendering uninterrupted after custom view fault!</Text>
      </Card>
      <Card title="4. Live Render Diagnostics Inspector">
        <Row wrap="true" style=".spacing(10)">
          <Button id="resiliency-toggle-diag" variant="primary">Toggle Live Diagnostics Overlay</Button>
        </Row>
        <Text id="resiliency-diag-summary" class="muted">Click above to inspect live captured FYRE-* diagnostics.</Text>
      </Card>
    </Column>"#,
    )
}

/// Generates the `/benchmark` VML with `node_count` benchmark rows and measured latency.
#[must_use]
pub fn vml_benchmark(burst_nodes: usize, latency_ms: f64) -> String {
    let mut rows_xml = String::new();
    for i in 0..burst_nodes {
        rows_xml.push_str(&format!(
            "        <Row><Badge tone=\"success\">#{idx}</Badge><Text>Incremental diff node {idx}</Text></Row>\n",
            idx = i + 1
        ));
    }
    wrap_doc(
        "Benchmark & Diff Stress",
        "",
        &format!(
            r#"    <Column class="screen">
      <Heading level="1">Benchmark &amp; Diff Stress</Heading>
      <Card title="Incremental RenderOp Burst Telemetry">
        <Row wrap="true" style=".spacing(10)">
          <Button id="bench-run-200" variant="primary">Run 200-Node Diff Burst</Button>
          <Badge id="bench-telemetry" tone="success">Last Burst: {burst_nodes} ops in {latency_ms:.2} ms</Badge>
        </Row>
      </Card>
      <Scrollable height="260">
        <Column id="bench-list" style=".spacing(6)">
{rows_xml}        </Column>
      </Scrollable>
    </Column>"#
        ),
    )
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}
