<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/fyre-lockup-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="assets/fyre-lockup-light.svg" />
    <img alt="Fyre Native Client for Iced" src="assets/fyre-lockup-light.svg" width="320" />
  </picture>
</p>

# Fyre Native Client for Iced (`fyre-iced`)

A spec-conformant **Fyre Native Client** for **[Iced](https://iced.rs) (`0.14.0`)** — the pure-Rust Elm-architecture composable GUI toolkit powering **System76 COSMIC**, Linux (Wayland / X11), macOS (Quartz), and Windows (DWM).

- **Canonical Dialect:** `iced` · `text/iced+vml` · `application/iced+vml` (legacy parse alias) · `text/iced+vss` · `text/vss` · `<!doctype iced+vml>`
- **Engine Bridge:** Shared Zig `crane-mock` `v0.2.0` (`FYRE_WIRE_V1` `0x46595201`) with **0 external crate dependencies** in `fyre-bridge`
- **License:** [MIT](LICENSE)

---

## Four-Layer Architecture

| Layer | Crates | Responsibility |
|---|---|---|
| **Layer 4** | `fyre-showcase-kit`, `fyre-showcase-app` (`fyre-iced`), `examples/fyre_starter.rs` | 16 canonical VML/VSS routes, live 3-tab syntax-highlighted Source Inspector + Copy button, `--route`/`--inspector`/`--check`/`--bench` CLI |
| **Layer 3** | `fyre-location`, `fyre-motion`, `fyre-notifications` | Strictly privacy-isolated opt-in capability crates (`fyre.geolocation`, `fyre.motion`, `fyre.notifications`) — **never** linked by Layer 1, Layer 2, showcase, or starter |
| **Layer 2** | `fyre-iced` | Pure composable `iced::widget::*` tree renderer (55+ exact PascalCase tags), immutable boot-time `DialectManifest`, zero-dependency bounded `ModifierParser` + 512-entry LRU + VSS §11 partitioning + lock-free `@supports` probe, `NavigationCoordinator`, FIFO dialogs, 4-tier `<head>` SHA-256 disk-cached lifecycle templates, `<FontFace>` + `<AsyncImage>`, 13 WAI-ARIA attributes, live `GeometryProbe`, `#[cfg(debug_assertions)]` DevTools/MCP overlays |
| **Layer 1** | `fyre-bridge` | Zero-dependency Rust FFI adapter over vendored `libcrane_mock.a` (`v0.2.0`), iterative 2,000-depth `FYRE_WIRE_V1` codec, all 13 `RenderOp`s, 8 `ControlState`s, 8 `InputEvent`s, 7 Host Events, all 14 `crane_geometry_*` APIs, `LocalVmlMockHost` & `ProgrammaticMockHost` |

---

## Quick Start

```bash
# Run the full workspace conformance test suite
./scripts/run-showcase.sh test

# Run strict Clippy across all workspace targets (0 warnings)
./scripts/run-showcase.sh clippy

# Run headless 16-route showcase + standalone starter verification
./scripts/run-showcase.sh check

# Launch the interactive 16-route desktop showcase
./scripts/run-showcase.sh run --route /desktop-native --inspector

# Launch the minimal standalone Layer-2 starter app
cargo run -p fyre-iced --example fyre_starter

# Run full Release build, performance benchmarks, privacy isolation & nm symbol audits
./scripts/benchmark.sh
```

---

## 16 Canonical Showcase Routes

| # | Route | Screen |
|---|---|---|
| 01 | `/counter` | Counter & Overview (`RenderOp` diffs + `crane-mock` version) |
| 02 | `/desktop-native` | Live RFC 9110 `Accept` negotiation across COSMIC Wayland, Linux X11, macOS Quartz, Windows DWM |
| 03 | `/vss` | View Style Sheets (VSS 1.0): `@import`, `@layer`, `@media`, `@supports`, `&`, `var()`, `attr()`, `reset;` |
| 04 | `/typography` | Typography, Headings, `<Title>`, `<Markdown>`, and `<FontFace>` |
| 05 | `/buttons` | Buttons, PascalCase `<Link>`, `<Tooltip>`, and `<MouseArea>` |
| 06 | `/forms` | Bidirectional `TextInput`, `SecureField`, `TextEditor`, `Checkbox`, `Toggler`, `Radio`, `Slider`, `Stepper`, `PickList`, `ComboBox` |
| 07 | `/indicators` | `ProgressBar`, `ProgressView`, `Gauge`, `Badge`, WAI-ARIA `status`/`alert` live regions |
| 08 | `/layout` | `Column`, `Row`, `Stack`, `Grid`, `Card`, `GroupBox`, `PaneGrid`, `DisclosureGroup` |
| 09 | `/collections` | `Scrollable`, `List`, `TabView`, multi-column `Table`, live `InsertSubtree`/`RemoveNode` |
| 10 | `/graphics` | Hardware-accelerated `Canvas`, `Rectangle`, `RoundedRectangle`, `Circle`, `Capsule`, `Svg` |
| 11 | `/animations` | `PhaseAnimator`, `KeyframeAnimator`, live `reduced-motion` toggle |
| 12 | `/media` | `Image`, `Svg`, `<AsyncImage>` (`phase.empty`, `phase.success`, `phase.failure`) |
| 13 | `/navigation` | Stack push/pop, 16-entry LRU frozen snapshots, `sheet` vs `fullScreenCover`, FIFO `alert`/`confirm`/`prompt` |
| 14 | `/lifecycle` | 4-tier `<head>` templates, `overlay`/`replace`, PWA offline cache, `action="retry\|reload\|back"`, `<Text context="...">` |
| 15 | `/resiliency` | Intentional `FYRE-TAG-*`, `FYRE-MOD-*`, `FYRE-ATTR-001`, and `FYRE-VIEW-001` fault isolation lab |
| 16 | `/benchmark` | Live 200-node incremental `RenderOp` diff burst telemetry |

---

## License

Licensed under the [MIT License](LICENSE). Copyright (c) 2026 Brian Cardarella.
