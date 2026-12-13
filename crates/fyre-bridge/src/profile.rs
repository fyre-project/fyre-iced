//! Desktop & COSMIC-authentic client capability profile and RFC 9110 `Accept` negotiation
//! for `text/iced+vml` (and legacy `application/iced+vml` parse alias), delegating header
//! parsing and formatting to the shared Zig `crane-mock` engine.

use std::collections::BTreeMap;
use std::env;

use crate::ffi;
use crate::wire::{WireClientProfile, WireReader, encode_client_profile};
use crate::{FYRE_DIALECT, VML_MEDIA_TYPE};

/// Desktop OS / environment target negotiated in `Accept: text/iced+vml; target=...`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FyreDesktopTarget {
    /// System76 COSMIC desktop on Linux Wayland.
    #[default]
    Cosmic,
    /// Generic Linux desktop (Wayland / X11).
    Linux,
    /// Apple macOS desktop (Quartz / Metal).
    Macos,
    /// Microsoft Windows desktop (DWM / DX12 / Vulkan).
    Windows,
}

impl FyreDesktopTarget {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cosmic => "cosmic",
            Self::Linux => "linux",
            Self::Macos => "macos",
            Self::Windows => "windows",
        }
    }

    #[must_use]
    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cosmic" => Some(Self::Cosmic),
            "linux" => Some(Self::Linux),
            "macos" | "darwin" => Some(Self::Macos),
            "windows" | "win32" => Some(Self::Windows),
            _ => None,
        }
    }
}

/// Active desktop display server / compositor negotiated via `compositor=...`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FyreCompositor {
    #[default]
    Wayland,
    X11,
    Quartz,
    Dwm,
}

impl FyreCompositor {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wayland => "wayland",
            Self::X11 => "x11",
            Self::Quartz => "quartz",
            Self::Dwm => "dwm",
        }
    }

    #[must_use]
    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "wayland" | "cosmic-comp" => Some(Self::Wayland),
            "x11" | "xorg" => Some(Self::X11),
            "quartz" | "aqua" => Some(Self::Quartz),
            "dwm" | "win32" => Some(Self::Dwm),
            _ => None,
        }
    }
}

/// Appearance polarity negotiated via `color-scheme=...`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FyreColorScheme {
    Light,
    #[default]
    Dark,
}

impl FyreColorScheme {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    #[must_use]
    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }
}

/// Visual contrast preference negotiated via `contrast=...`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FyreContrast {
    #[default]
    Standard,
    Increased,
}

impl FyreContrast {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Increased => "increased",
        }
    }

    #[must_use]
    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "standard" | "normal" => Some(Self::Standard),
            "increased" | "high" | "more" => Some(Self::Increased),
            _ => None,
        }
    }
}

/// Layout direction negotiated via `dir=...`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FyreLayoutDirection {
    #[default]
    Ltr,
    Rtl,
}

impl FyreLayoutDirection {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ltr => "ltr",
            Self::Rtl => "rtl",
        }
    }

    #[must_use]
    pub fn from_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ltr" => Some(Self::Ltr),
            "rtl" => Some(Self::Rtl),
            _ => None,
        }
    }
}

/// Desktop/COSMIC-authentic Fyre client profile serialized into RFC 9110
/// `Accept: text/iced+vml; ...` and evaluated by VSS `@media (...)` queries.
#[derive(Debug, Clone, PartialEq)]
pub struct FyreClientProfile {
    /// Active VML/VSS dialect identifier (always `"iced"`).
    pub dialect: String,
    /// Desktop target (`cosmic`, `linux`, `macos`, `windows`).
    pub target: FyreDesktopTarget,
    /// Active compositor (`wayland`, `x11`, `quartz`, `dwm`).
    pub compositor: FyreCompositor,
    /// Active desktop theme token (e.g., `"cosmic-dark"`, `"tokyo-night"`, `"catppuccin"`).
    pub theme: String,
    /// Whether the window is managed by a tiling window manager (e.g., COSMIC auto-tiling).
    pub tiling: bool,
    /// Backing display scale factor (e.g., `1.0`, `2.0`).
    pub scale: f64,
    /// Current logical viewport width in points/pixels.
    pub width: u32,
    /// Current logical viewport height in points/pixels.
    pub height: u32,
    /// Color scheme (`dark` | `light`).
    pub color_scheme: FyreColorScheme,
    /// Contrast preference (`standard` | `increased`).
    pub contrast: FyreContrast,
    /// Reduced motion preference (`true` | `false`).
    pub reduced_motion: bool,
    /// Primary input modality (`"pointer"`).
    pub input: String,
    /// BCP 47 user locale (e.g., `"en-US"`).
    pub locale: String,
    /// Layout direction (`ltr` | `rtl`).
    pub dir: FyreLayoutDirection,
    /// OS version or platform identifier (e.g., `"24.04"`, `"15.0"`, `"11.0"`).
    pub os: String,
}

impl Default for FyreClientProfile {
    fn default() -> Self {
        Self::cosmic_wayland()
    }
}

impl FyreClientProfile {
    /// Preset: System76 COSMIC on Linux Wayland with auto-tiling enabled.
    #[must_use]
    pub fn cosmic_wayland() -> Self {
        Self {
            dialect: FYRE_DIALECT.to_owned(),
            target: FyreDesktopTarget::Cosmic,
            compositor: FyreCompositor::Wayland,
            theme: "cosmic-dark".to_owned(),
            tiling: true,
            scale: 1.0,
            width: 1280,
            height: 800,
            color_scheme: FyreColorScheme::Dark,
            contrast: FyreContrast::Standard,
            reduced_motion: false,
            input: "pointer".to_owned(),
            locale: "en-US".to_owned(),
            dir: FyreLayoutDirection::Ltr,
            os: "24.04".to_owned(),
        }
    }

    /// Preset: Generic Linux desktop on X11.
    #[must_use]
    pub fn linux_x11() -> Self {
        Self {
            dialect: FYRE_DIALECT.to_owned(),
            target: FyreDesktopTarget::Linux,
            compositor: FyreCompositor::X11,
            theme: "tokyo-night".to_owned(),
            tiling: false,
            scale: 1.0,
            width: 1280,
            height: 800,
            color_scheme: FyreColorScheme::Dark,
            contrast: FyreContrast::Standard,
            reduced_motion: false,
            input: "pointer".to_owned(),
            locale: "en-US".to_owned(),
            dir: FyreLayoutDirection::Ltr,
            os: "6.12".to_owned(),
        }
    }

    /// Preset: Apple macOS desktop on Quartz Retina display.
    #[must_use]
    pub fn macos_quartz() -> Self {
        Self {
            dialect: FYRE_DIALECT.to_owned(),
            target: FyreDesktopTarget::Macos,
            compositor: FyreCompositor::Quartz,
            theme: "aqua-light".to_owned(),
            tiling: false,
            scale: 2.0,
            width: 1440,
            height: 900,
            color_scheme: FyreColorScheme::Light,
            contrast: FyreContrast::Standard,
            reduced_motion: false,
            input: "pointer".to_owned(),
            locale: "en-US".to_owned(),
            dir: FyreLayoutDirection::Ltr,
            os: "15.0".to_owned(),
        }
    }

    /// Preset: Microsoft Windows 11 desktop on DWM.
    #[must_use]
    pub fn windows_dwm() -> Self {
        Self {
            dialect: FYRE_DIALECT.to_owned(),
            target: FyreDesktopTarget::Windows,
            compositor: FyreCompositor::Dwm,
            theme: "fluent-dark".to_owned(),
            tiling: false,
            scale: 1.5,
            width: 1366,
            height: 768,
            color_scheme: FyreColorScheme::Dark,
            contrast: FyreContrast::Standard,
            reduced_motion: false,
            input: "pointer".to_owned(),
            locale: "en-US".to_owned(),
            dir: FyreLayoutDirection::Ltr,
            os: "11.0".to_owned(),
        }
    }

    /// Detects a desktop capability profile from the current host environment.
    #[must_use]
    pub fn detect_from_env(width: u32, height: u32, scale: f64) -> Self {
        let mut profile = match env::consts::OS {
            "macos" => Self::macos_quartz(),
            "windows" => Self::windows_dwm(),
            _ => {
                let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_ascii_lowercase();
                if desktop.contains("cosmic") {
                    Self::cosmic_wayland()
                } else if env::var_os("WAYLAND_DISPLAY").is_some() {
                    let mut p = Self::linux_x11();
                    p.compositor = FyreCompositor::Wayland;
                    p
                } else {
                    Self::linux_x11()
                }
            }
        };
        if width > 0 {
            profile.width = width;
        }
        if height > 0 {
            profile.height = height;
        }
        if scale.is_finite() && scale > 0.0 {
            profile.scale = scale;
        }
        if let Ok(scheme) = env::var("FYRE_COLOR_SCHEME")
            && let Some(parsed) = FyreColorScheme::from_wire(&scheme)
        {
            profile.color_scheme = parsed;
        }
        if let Ok(rm) = env::var("REDUCED_MOTION") {
            profile.reduced_motion =
                matches!(rm.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes");
        }
        if let Ok(raw_locale) = env::var("LC_ALL").or_else(|_| env::var("LANG"))
            && !raw_locale.trim().is_empty()
        {
            profile.locale = normalize_locale(&raw_locale);
        }
        profile
    }

    /// Emits an RFC 9110 `Accept` header value negotiating `text/iced+vml` with all profile
    /// parameters via `crane_accept_format`.
    #[must_use]
    pub fn accept_header(&self) -> String {
        let wire = WireClientProfile::from_fyre(self);
        let bytes = encode_client_profile(&wire);
        ffi::accept_format(&bytes).unwrap_or_else(|_| VML_MEDIA_TYPE.to_owned())
    }

    /// Parses an RFC 9110 `Accept` header containing `text/iced+vml` or legacy
    /// `application/iced+vml` via `crane_accept_parse_detailed`.
    #[must_use]
    pub fn parse_accept_header(header: &str) -> Option<Self> {
        let (owned_wire, _quality) = ffi::accept_parse_detailed(header, FYRE_DIALECT)?;
        let mut reader = WireReader::new(owned_wire.as_slice());
        let wire = reader.read_client_profile().ok()?;
        Some(Self::from_wire_profile(&wire))
    }

    #[must_use]
    pub(crate) fn from_wire_profile(wire: &WireClientProfile) -> Self {
        let params: BTreeMap<&str, &str> =
            wire.params.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();

        let mut profile = Self::default();
        if let Some(target) = params.get("target").and_then(|v| FyreDesktopTarget::from_wire(v)) {
            profile.target = target;
        }
        if let Some(comp) = params.get("compositor").and_then(|v| FyreCompositor::from_wire(v)) {
            profile.compositor = comp;
        }
        if let Some(theme) = params.get("theme").filter(|v| !v.trim().is_empty()) {
            profile.theme = (*theme).to_owned();
        }
        if let Some(tiling) = params.get("tiling").and_then(|v| parse_bool_token(v)) {
            profile.tiling = tiling;
        }
        if let Some(scale) = params
            .get("scale")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|s| s.is_finite() && *s > 0.0)
        {
            profile.scale = scale;
        }
        if let Some(width) = params.get("width").and_then(|v| v.parse::<u32>().ok()) {
            profile.width = width;
        }
        if let Some(height) = params.get("height").and_then(|v| v.parse::<u32>().ok()) {
            profile.height = height;
        }
        if let Some(scheme) = params.get("color-scheme").and_then(|v| FyreColorScheme::from_wire(v))
        {
            profile.color_scheme = scheme;
        }
        if let Some(contrast) = params.get("contrast").and_then(|v| FyreContrast::from_wire(v)) {
            profile.contrast = contrast;
        }
        if let Some(rm) = params.get("reduced-motion").and_then(|v| parse_bool_token(v)) {
            profile.reduced_motion = rm;
        }
        if let Some(input) = params.get("input").filter(|v| !v.trim().is_empty()) {
            profile.input = (*input).to_owned();
        }
        if let Some(locale) = params.get("locale").filter(|v| !v.trim().is_empty()) {
            profile.locale = (*locale).to_owned();
        }
        if let Some(dir) = params.get("dir").and_then(|v| FyreLayoutDirection::from_wire(v)) {
            profile.dir = dir;
        }
        if let Some(os) = params.get("os").filter(|v| !v.trim().is_empty()) {
            profile.os = (*os).to_owned();
        }
        profile
    }
}

/// Top-level convenience wrapper for [`FyreClientProfile::parse_accept_header`].
#[must_use]
pub fn parse_accept_header(header: &str) -> Option<FyreClientProfile> {
    FyreClientProfile::parse_accept_header(header)
}

fn parse_bool_token(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

fn normalize_locale(raw: &str) -> String {
    let base = raw.split('.').next().unwrap_or(raw).split('@').next().unwrap_or(raw).trim();
    if base.is_empty() || base.eq_ignore_ascii_case("C") || base.eq_ignore_ascii_case("POSIX") {
        "en-US".to_owned()
    } else {
        base.replace('_', "-")
    }
}
