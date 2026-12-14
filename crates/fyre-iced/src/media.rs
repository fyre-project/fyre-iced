//! Remote web fonts (`FyreFontRegistry`) and asynchronous media (`FyreImageLoader`)
//! implementing `SPEC.md` §10.1–§10.2 with bounded font-family interning, URL/extension
//! allowlisting via `fyre_bridge::sanitize_url`, raw binary `FontFace` decoding + `node_id`
//! lifecycle events, and pre-decode `<= 4096×4096` header inspection across PNG, JPEG, GIF,
//! BMP, and WebP.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use fyre_bridge::{
    FontContainerKind, FyreDiagnostic, FyreFontDisplay, FyreFontFacePayload, FyreFontStyle,
    FyreInputEvent, FyreNodeId, UrlContext, detect_font_container, diag_codes,
    sanitize_font_extension, sanitize_url, sha256_hex,
};
use iced::widget::image;

/// Hard per-font payload cap: 16 MiB (`SPEC.md` §10.1).
pub const MAX_FONT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum decoded image longest edge: 4,096 px (`SPEC.md` §10.2).
pub const MAX_IMAGE_DIMENSION_PX: u32 = 4_096;
/// Maximum total decoded image pixel area: 4,096 × 4,096 (16,777,216 px).
pub const MAX_IMAGE_PIXELS: u64 = (MAX_IMAGE_DIMENSION_PX as u64) * (MAX_IMAGE_DIMENSION_PX as u64);
/// Maximum raw image download cap: 16 MiB.
pub const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Default in-memory LRU capacity for decoded images.
pub const DEFAULT_IMAGE_CACHE_ENTRIES: usize = 64;
/// Hard cap on distinct custom font families interned for `iced::Font::with_name`.
pub const MAX_INTERNED_FONT_FAMILIES: usize = 256;
/// Hard cap on UTF-8 byte length of any single interned font family name (prevents heap abuse).
pub const MAX_FONT_FAMILY_NAME_BYTES: usize = 128;

/// Result returned by a pluggable [`FyreFontResourceFetcher`].
#[derive(Debug, Clone)]
pub struct FetchedResource {
    pub data: Vec<u8>,
    pub mime_type: Option<String>,
    pub status_code: Option<u16>,
    pub etag: Option<String>,
}

/// Pluggable authenticated font fetcher (`SPEC.md` §8.2).
pub trait FyreFontResourceFetcher: Send + Sync {
    fn fetch_font_data(&self, url: &str, max_bytes: usize) -> Result<FetchedResource, String>;
}

/// Pluggable authenticated image fetcher (`SPEC.md` §8.2).
pub trait FyreImageResourceFetcher: Send + Sync {
    fn fetch_image_data(&self, url: &str, max_bytes: usize) -> Result<FetchedResource, String>;
}

/// Registered font face descriptor matched via CSS Fonts Level 4 rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredFontFace {
    pub family: String,
    pub weight: u16,
    pub style: FyreFontStyle,
    pub display: FyreFontDisplay,
    pub source_url: Option<String>,
    pub byte_len: usize,
    pub loaded: bool,
}

/// Outcome of loading a `<FontFace>` or `@font-face` payload.
#[derive(Debug)]
pub struct FontLoadOutcome {
    pub loaded_bytes: Option<Cow<'static, [u8]>>,
    pub diagnostics: Vec<FyreDiagnostic>,
    pub lifecycle_event: Option<FyreInputEvent>,
}

/// Remote & embedded web font registry (`SPEC.md` §10.1).
#[derive(Clone, Default)]
pub struct FyreFontRegistry {
    faces: Arc<Mutex<Vec<RegisteredFontFace>>>,
    fetcher: Arc<Mutex<Option<Arc<dyn FyreFontResourceFetcher>>>>,
    disk_cache_dir: Arc<Mutex<Option<PathBuf>>>,
}

impl std::fmt::Debug for FyreFontRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FyreFontRegistry")
            .field("face_count", &self.face_count())
            .finish()
    }
}

static FONT_FAMILY_INTERNER: LazyLock<Mutex<HashMap<String, &'static str>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Interns a custom `<FontFace>` family name into a `&'static str` suitable for
/// `iced::Font::with_name(...)`, strictly bounded to [`MAX_INTERNED_FONT_FAMILIES`] entries
/// and [`MAX_FONT_FAMILY_NAME_BYTES`] bytes per name (rejecting control chars and falling back
/// cleanly to `None` instead of leaking unbounded heap memory).
#[must_use]
pub fn intern_font_family(family: &str) -> Option<&'static str> {
    let trimmed = family.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_FONT_FAMILY_NAME_BYTES
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7F)
    {
        return None;
    }
    let mut map = FONT_FAMILY_INTERNER.lock().ok()?;
    if let Some(&existing) = map.get(trimmed) {
        return Some(existing);
    }
    if map.len() >= MAX_INTERNED_FONT_FAMILIES {
        return None;
    }
    let leaked: &'static str = Box::leak(trimmed.to_owned().into_boxed_str());
    map.insert(trimmed.to_owned(), leaked);
    Some(leaked)
}

/// Returns the current count of interned custom font family names (always `<= MAX_INTERNED_FONT_FAMILIES`).
#[must_use]
pub fn interned_font_family_count() -> usize {
    FONT_FAMILY_INTERNER.lock().map(|g| g.len()).unwrap_or(0)
}

impl FyreFontRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_fetcher(&self, fetcher: Option<Arc<dyn FyreFontResourceFetcher>>) {
        if let Ok(mut g) = self.fetcher.lock() {
            *g = fetcher;
        }
    }

    #[must_use]
    pub fn fetcher(&self) -> Option<Arc<dyn FyreFontResourceFetcher>> {
        self.fetcher.lock().ok().and_then(|g| g.clone())
    }

    /// Validates a font URL via `fyre_bridge::sanitize_url(_, UrlContext::Font)` and, if the
    /// URL carries a file extension, validates it strictly against `ALLOWED_FONT_EXTENSIONS`
    /// (`ttf`, `otf`, `woff2`, `ttc`).
    pub fn validate_font_url(raw_url: &str) -> Result<String, String> {
        let clean = sanitize_url(raw_url, UrlContext::Font)
            .map_err(|err| format!("Rejected unsafe font URL '{raw_url}': {err}"))?;
        if !clean.starts_with("data:") {
            let path_only = clean.split(['?', '#']).next().unwrap_or("");
            if let Some(last_seg) = path_only.rsplit('/').next()
                && let Some((_, ext)) = last_seg.rsplit_once('.')
                && !ext.is_empty()
                && sanitize_font_extension(ext).is_none()
            {
                return Err(format!(
                    "Rejected disallowed font file extension '.{ext}' in URL '{clean}'"
                ));
            }
        }
        Ok(clean)
    }

    /// Returns `true` when `payload` references a sanitized remote URL that requires asynchronous
    /// fetching rather than inline binary `font_bytes` or `data:` URI.
    #[must_use]
    pub fn needs_remote_fetch(payload: &FyreFontFacePayload) -> bool {
        if payload.font_bytes.is_some() {
            return false;
        }
        payload.src_url.as_deref().is_some_and(|u| {
            let trimmed = u.trim();
            !trimmed.is_empty() && !trimmed.starts_with("data:")
        })
    }

    pub fn set_disk_cache_dir(&self, dir: Option<PathBuf>) {
        if let Ok(mut g) = self.disk_cache_dir.lock() {
            *g = dir;
        }
    }

    #[must_use]
    pub fn face_count(&self) -> usize {
        self.faces.lock().map(|g| g.len()).unwrap_or(0)
    }

    /// Registers a [`FyreFontFacePayload`], validating URL & extension safety, 16 MiB cap
    /// (`FYRE-FONT-001`), rejecting un-decoded WOFF/WOFF2 containers (`FYRE-FONT-002`),
    /// validating SFNT headers (`TTF`/`OTF`/`TTC`), caching safely to disk using the magic-derived
    /// extension, and returning bytes ready for `iced::font::load(...)` plus a `<FontFace>`
    /// `"load"`/`"error"` `CustomEvent` on non-zero `node_id`.
    pub fn register_font_face(
        &self,
        payload: &FyreFontFacePayload,
        originating_node_override: Option<FyreNodeId>,
    ) -> FontLoadOutcome {
        let originating_node =
            originating_node_override.or_else(|| (payload.node_id.0 != 0).then_some(payload.node_id));
        let raw_bytes = match self.resolve_font_bytes(payload) {
            Ok(b) => b,
            Err(msg) => {
                return FontLoadOutcome {
                    loaded_bytes: None,
                    diagnostics: vec![build_font_diag(diag_codes::FONT_LOAD, msg, originating_node)],
                    lifecycle_event: originating_node.map(|nid| FyreInputEvent::CustomEvent {
                        node_id: nid,
                        name: "error".to_owned(),
                        detail_json: Some(format!(
                            "{{\"family\":{}}}",
                            quote_json(&payload.family)
                        )),
                    }),
                };
            }
        };
        self.register_font_bytes(payload, raw_bytes, originating_node)
    }

    /// Validates and registers raw binary font bytes (used by inline binary `font_bytes`,
    /// `data:` URLs, and non-blocking async [`FyreFontResourceFetcher`] completions).
    pub fn register_font_bytes(
        &self,
        payload: &FyreFontFacePayload,
        raw_bytes: Vec<u8>,
        originating_node_override: Option<FyreNodeId>,
    ) -> FontLoadOutcome {
        let originating_node =
            originating_node_override.or_else(|| (payload.node_id.0 != 0).then_some(payload.node_id));
        let mut diagnostics = Vec::new();

        if raw_bytes.len() > MAX_FONT_BYTES {
            diagnostics.push(build_font_diag(
                diag_codes::FONT_LOAD,
                format!(
                    "Font '{}' exceeded 16 MiB payload cap ({} bytes)",
                    payload.family,
                    raw_bytes.len()
                ),
                originating_node,
            ));
            return FontLoadOutcome {
                loaded_bytes: None,
                diagnostics,
                lifecycle_event: originating_node.map(|nid| FyreInputEvent::CustomEvent {
                    node_id: nid,
                    name: "error".to_owned(),
                    detail_json: Some("{\"reason\":\"size_limit\"}".to_owned()),
                }),
            };
        }

        let container = detect_font_container(&raw_bytes);
        // Detect un-decoded WOFF / WOFF2 containers (`FYRE-FONT-002`).
        if matches!(container, Some(FontContainerKind::Woff | FontContainerKind::Woff2))
            || is_woff_or_woff2(&raw_bytes)
        {
            diagnostics.push(build_font_diag(
                diag_codes::FONT_WOFF_UNSUPPORTED,
                format!(
                    "Font '{}' supplied un-decoded WOFF/WOFF2 container bytes; serve SFNT (.ttf/.otf/.ttc) or decode in Crane",
                    payload.family
                ),
                originating_node,
            ));
            return FontLoadOutcome {
                loaded_bytes: None,
                diagnostics,
                lifecycle_event: originating_node.map(|nid| FyreInputEvent::CustomEvent {
                    node_id: nid,
                    name: "error".to_owned(),
                    detail_json: Some("{\"reason\":\"woff_unsupported\"}".to_owned()),
                }),
            };
        }

        let Some(sfnt_kind) = container.filter(|c| c.is_raw_sfnt()) else {
            diagnostics.push(build_font_diag(
                diag_codes::FONT_LOAD,
                format!(
                    "Font '{}' payload is not a valid SFNT (.ttf/.otf/.ttc) container",
                    payload.family
                ),
                originating_node,
            ));
            return FontLoadOutcome {
                loaded_bytes: None,
                diagnostics,
                lifecycle_event: originating_node.map(|nid| FyreInputEvent::CustomEvent {
                    node_id: nid,
                    name: "error".to_owned(),
                    detail_json: Some("{\"reason\":\"invalid_sfnt\"}".to_owned()),
                }),
            };
        };

        if !is_valid_sfnt(&raw_bytes) {
            diagnostics.push(build_font_diag(
                diag_codes::FONT_LOAD,
                format!(
                    "Font '{}' payload is truncated or invalid SFNT header",
                    payload.family
                ),
                originating_node,
            ));
            return FontLoadOutcome {
                loaded_bytes: None,
                diagnostics,
                lifecycle_event: originating_node.map(|nid| FyreInputEvent::CustomEvent {
                    node_id: nid,
                    name: "error".to_owned(),
                    detail_json: Some("{\"reason\":\"invalid_sfnt\"}".to_owned()),
                }),
            };
        }

        // Persist cache file strictly using magic-derived allowlisted extension (never untrusted strings).
        if let Ok(Some(ref dir)) = self.disk_cache_dir.lock().map(|g| g.clone()) {
            let _ = fs::create_dir_all(dir);
            let key = sha256_hex(
                format!(
                    "{}:{}:{:?}",
                    payload.family.to_ascii_lowercase(),
                    payload.weight,
                    payload.style
                )
                .as_bytes(),
            );
            let safe_ext = sfnt_kind.extension();
            let _ = fs::write(dir.join(format!("{key}.{safe_ext}")), &raw_bytes);
        }

        let _ = intern_font_family(&payload.family);
        let face = RegisteredFontFace {
            family: payload.family.clone(),
            weight: payload.weight.clamp(100, 900),
            style: payload.style,
            display: payload.display,
            source_url: payload.src_url.clone(),
            byte_len: raw_bytes.len(),
            loaded: true,
        };
        if let Ok(mut list) = self.faces.lock() {
            list.push(face);
        }

        FontLoadOutcome {
            loaded_bytes: Some(Cow::Owned(raw_bytes)),
            diagnostics,
            lifecycle_event: originating_node.map(|nid| FyreInputEvent::CustomEvent {
                node_id: nid,
                name: "load".to_owned(),
                detail_json: Some(format!("{{\"family\":{}}}", quote_json(&payload.family))),
            }),
        }
    }

    /// CSS Fonts Level 4 weight (100–900) and slant matching (case-insensitive family match).
    #[must_use]
    pub fn match_font(
        &self,
        family: &str,
        desired_weight: u16,
        desired_style: FyreFontStyle,
    ) -> Option<RegisteredFontFace> {
        let list = self.faces.lock().ok()?;
        let candidates: Vec<&RegisteredFontFace> = list
            .iter()
            .filter(|f| f.family.eq_ignore_ascii_case(family))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let target_w = desired_weight.clamp(100, 900);
        candidates
            .into_iter()
            .min_by_key(|face| {
                let slant_penalty: u32 = match (desired_style, face.style) {
                    (a, b) if a == b => 0,
                    (FyreFontStyle::Italic, FyreFontStyle::Oblique)
                    | (FyreFontStyle::Oblique, FyreFontStyle::Italic) => 1,
                    _ => 2,
                };
                let weight_dist = u32::from(face.weight.abs_diff(target_w));
                (slant_penalty, weight_dist)
            })
            .cloned()
    }

    fn resolve_font_bytes(&self, payload: &FyreFontFacePayload) -> Result<Vec<u8>, String> {
        if let Some(ref raw) = payload.font_bytes {
            return Ok(raw.clone());
        }
        let raw_url = payload
            .src_url
            .as_deref()
            .filter(|u| !u.trim().is_empty())
            .ok_or_else(|| {
                format!("FontFace '{}' missing both font_bytes and src_url", payload.family)
            })?;
        let safe_url = Self::validate_font_url(raw_url)?;
        if let Some(rest) = safe_url.strip_prefix("data:") {
            let raw_b64 = rest
                .split_once("base64,")
                .map(|(_, b)| b)
                .ok_or_else(|| "Font data: URL must be base64 encoded".to_owned())?;
            return decode_base64(raw_b64)
                .ok_or_else(|| "Failed to decode data: URL font payload".to_owned());
        }
        if let Ok(guard) = self.fetcher.lock()
            && let Some(ref fetcher) = *guard
        {
            return fetcher.fetch_font_data(&safe_url, MAX_FONT_BYTES).map(|r| r.data);
        }
        Err(format!("No FyreFontResourceFetcher configured to download '{safe_url}'"))
    }
}

/// Loading phase for `<AsyncImage>` (`phase.empty`, `phase.success`, `phase.failure`).
#[derive(Debug, Clone)]
pub enum AsyncImagePhase {
    Empty,
    Success(image::Handle),
    Failure(String),
}

struct ImageLru {
    capacity: usize,
    entries: HashMap<String, AsyncImagePhase>,
    order: VecDeque<String>,
}

impl ImageLru {
    fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            entries: HashMap::with_capacity(capacity),
            order: VecDeque::with_capacity(capacity),
        }
    }

    fn get(&mut self, url: &str) -> Option<AsyncImagePhase> {
        let val = self.entries.get(url).cloned()?;
        if let Some(pos) = self.order.iter().position(|k| k == url) {
            self.order.remove(pos);
            self.order.push_back(url.to_owned());
        }
        Some(val)
    }

    fn contains(&self, url: &str) -> bool {
        self.entries.contains_key(url)
    }

    fn insert(&mut self, url: String, phase: AsyncImagePhase) {
        if self.entries.contains_key(&url) {
            if let Some(pos) = self.order.iter().position(|k| k == &url) {
                self.order.remove(pos);
            }
        } else if self.entries.len() >= self.capacity
            && let Some(oldest) = self.order.pop_front()
        {
            self.entries.remove(&oldest);
        }
        self.order.push_back(url.clone());
        self.entries.insert(url, phase);
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Bounded asynchronous image loader with URL sanitization (`UrlContext::Image`) and
/// pre-decode 4,096 × 4,096 px bomb protection across PNG, JPEG, GIF, BMP, and WebP
/// (`SPEC.md` §10.2).
#[derive(Clone)]
pub struct FyreImageLoader {
    cache: Arc<Mutex<ImageLru>>,
    fetcher: Arc<Mutex<Option<Arc<dyn FyreImageResourceFetcher>>>>,
    pending_fetches: Arc<Mutex<Vec<String>>>,
    in_flight: Arc<Mutex<HashSet<String>>>,
}

impl std::fmt::Debug for FyreImageLoader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FyreImageLoader")
            .field("cached_count", &self.cached_count())
            .finish()
    }
}

impl Default for FyreImageLoader {
    fn default() -> Self {
        Self::new(DEFAULT_IMAGE_CACHE_ENTRIES)
    }
}

impl FyreImageLoader {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            cache: Arc::new(Mutex::new(ImageLru::new(capacity))),
            fetcher: Arc::new(Mutex::new(None)),
            pending_fetches: Arc::new(Mutex::new(Vec::new())),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    pub fn set_fetcher(&self, fetcher: Option<Arc<dyn FyreImageResourceFetcher>>) {
        if let Ok(mut g) = self.fetcher.lock() {
            *g = fetcher;
        }
    }

    #[must_use]
    pub fn fetcher(&self) -> Option<Arc<dyn FyreImageResourceFetcher>> {
        self.fetcher.lock().ok().and_then(|g| g.clone())
    }

    #[must_use]
    pub fn cached_count(&self) -> usize {
        self.cache.lock().map(|g| g.len()).unwrap_or(0)
    }

    /// Clears decoded image cache on memory pressure (`SPEC.md` §4.4).
    pub fn clear_cache(&self) {
        if let Ok(mut g) = self.cache.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.pending_fetches.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.in_flight.lock() {
            g.clear();
        }
    }

    /// Inserts an explicit RGBA bitmap handle into the cache (useful for bundled/procedural assets).
    pub fn insert_rgba(&self, url: impl Into<String>, width: u32, height: u32, pixels: Vec<u8>) {
        if width == 0
            || height == 0
            || width > MAX_IMAGE_DIMENSION_PX
            || height > MAX_IMAGE_DIMENSION_PX
            || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
        {
            return;
        }
        let handle = image::Handle::from_rgba(width, height, pixels);
        if let Ok(mut g) = self.cache.lock() {
            g.insert(url.into(), AsyncImagePhase::Success(handle));
        }
    }

    /// Marks a URL explicitly as pending (`phase.empty`) or failed (`phase.failure`).
    pub fn set_phase(&self, url: impl Into<String>, phase: AsyncImagePhase) {
        if let Ok(mut g) = self.cache.lock() {
            g.insert(url.into(), phase);
        }
    }

    /// Proactively enqueues a sanitized remote image URL for non-blocking background fetching
    /// during commit application (before `view()`), so the initial render starts cleanly in
    /// `phase.empty` while `drain_iced_tasks()` immediately spawns the fetch task.
    pub fn queue_remote_fetch(&self, raw_url: &str) -> bool {
        let Ok(clean) = sanitize_url(raw_url, UrlContext::Image) else {
            return false;
        };
        if clean.starts_with("data:") {
            return false;
        }
        if self.cache.lock().is_ok_and(|g| g.contains(&clean)) {
            return false;
        }
        if self.fetcher().is_none() {
            return false;
        }
        if let Ok(mut flight) = self.in_flight.lock()
            && flight.insert(clean.clone())
            && let Ok(mut queue) = self.pending_fetches.lock()
        {
            queue.push(clean);
            return true;
        }
        false
    }

    /// Non-blocking resolution safe to call inside `view()`: validates URL via
    /// `sanitize_url(_, UrlContext::Image)`, reads the LRU cache and inline raster `data:image/*`
    /// URIs, and queues any cache-miss remote URLs for background `Task` fetching while starting
    /// cleanly in [`AsyncImagePhase::Empty`] (`phase.empty`).
    #[must_use]
    pub fn resolve_non_blocking(&self, url: &str) -> AsyncImagePhase {
        let clean = match sanitize_url(url, UrlContext::Image) {
            Ok(u) => u,
            Err(err) => return AsyncImagePhase::Failure(format!("Unsafe image URL: {err}")),
        };
        if let Ok(mut g) = self.cache.lock()
            && let Some(hit) = g.get(&clean)
        {
            return hit;
        }
        if clean.starts_with("data:") {
            return self.resolve_data_uri(&clean);
        }
        let _ = self.queue_remote_fetch(&clean);
        AsyncImagePhase::Empty
    }

    /// Drains queued remote image URLs for non-blocking Iced `Task` execution.
    pub fn take_pending_fetches(&self) -> Vec<String> {
        self.pending_fetches
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }

    /// Completes an asynchronous fetch started from [`Self::take_pending_fetches`].
    pub fn complete_fetch(&self, url: String, phase: AsyncImagePhase) {
        if let Ok(mut flight) = self.in_flight.lock() {
            flight.remove(&url);
        }
        if let Ok(mut g) = self.cache.lock() {
            g.insert(url, phase);
        }
    }

    /// Validates raw downloaded image bytes (size + pre-decode `<= 4096×4096` header check
    /// across PNG/JPEG/GIF/BMP/WebP) off the UI thread.
    #[must_use]
    pub fn decode_fetched_bytes(bytes: Vec<u8>) -> AsyncImagePhase {
        validate_and_wrap_image_bytes(bytes)
    }

    /// Resolves `url` synchronously from the bounded LRU cache, `data:image/*` URI, or pluggable fetcher.
    #[must_use]
    pub fn resolve(&self, url: &str) -> AsyncImagePhase {
        let clean = match sanitize_url(url, UrlContext::Image) {
            Ok(u) => u,
            Err(err) => return AsyncImagePhase::Failure(format!("Unsafe image URL: {err}")),
        };
        if let Ok(mut g) = self.cache.lock()
            && let Some(hit) = g.get(&clean)
        {
            return hit;
        }
        if clean.starts_with("data:") {
            return self.resolve_data_uri(&clean);
        }
        if let Some(fetcher) = self.fetcher() {
            let phase = match fetcher.fetch_image_data(&clean, MAX_IMAGE_BYTES) {
                Ok(res) => validate_and_wrap_image_bytes(res.data),
                Err(err) => AsyncImagePhase::Failure(err),
            };
            if let Ok(mut g) = self.cache.lock() {
                g.insert(clean, phase.clone());
            }
            return phase;
        }
        AsyncImagePhase::Empty
    }

    fn resolve_data_uri(&self, url: &str) -> AsyncImagePhase {
        if let Some((_, b64)) = url.split_once("base64,")
            && let Some(bytes) = decode_base64(b64)
        {
            let phase = validate_and_wrap_image_bytes(bytes);
            if let Ok(mut g) = self.cache.lock() {
                g.insert(url.to_owned(), phase.clone());
            }
            return phase;
        }
        let fail = AsyncImagePhase::Failure("Invalid data:image/* payload".to_owned());
        if let Ok(mut g) = self.cache.lock() {
            g.insert(url.to_owned(), fail.clone());
        }
        fail
    }
}

/// Inspects image header dimensions BEFORE pixel decoding across PNG, JPEG, GIF, BMP, and WebP
/// containers, rejecting malformed headers or unknown formats (`SPEC.md` §10.2).
pub fn inspect_image_dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    // 1. PNG (`89 50 4E 47 0D 0A 1A 0A` + IHDR chunk)
    if bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        if &bytes[12..16] != b"IHDR" {
            return Err("Malformed PNG header missing IHDR chunk".to_owned());
        }
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return Ok((w, h));
    }

    // 2. GIF (`GIF87a` / `GIF89a`)
    if bytes.len() >= 10 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        return Ok((w, h));
    }

    // 3. BMP (`BM` + DIB header)
    if bytes.len() >= 26 && &bytes[0..2] == b"BM" {
        let dib_size = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
        if dib_size == 12 {
            let w = u32::from(u16::from_le_bytes([bytes[18], bytes[19]]));
            let h = u32::from(u16::from_le_bytes([bytes[20], bytes[21]]));
            return Ok((w, h));
        }
        let raw_w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
        let raw_h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]);
        if raw_w <= 0 {
            return Err(format!("Invalid BMP width {raw_w}"));
        }
        return Ok((raw_w.unsigned_abs(), raw_h.unsigned_abs()));
    }

    // 4. JPEG (`FF D8` + SOF marker scan)
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2usize;
        while i < bytes.len() {
            if bytes[i] != 0xFF {
                return Err("Corrupt JPEG marker stream".to_owned());
            }
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let marker = bytes[i];
            i += 1;
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
                continue;
            }
            if i + 2 > bytes.len() {
                return Err("Truncated JPEG segment length".to_owned());
            }
            let seg_len = usize::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
            if seg_len < 2 || i + seg_len > bytes.len() {
                return Err("Invalid JPEG segment bounds".to_owned());
            }
            let is_sof = matches!(
                marker,
                0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
            );
            if is_sof {
                if seg_len < 7 || i + 7 > bytes.len() {
                    return Err("Truncated JPEG SOF frame".to_owned());
                }
                let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
                let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
                return Ok((w, h));
            }
            i += seg_len;
        }
        return Err("JPEG missing SOF dimension header".to_owned());
    }

    // 5. WebP (`RIFF....WEBP` -> `VP8 `, `VP8L`, `VP8X`)
    if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        match &bytes[12..16] {
            b"VP8X" => {
                let w = 1
                    + (u32::from(bytes[24])
                        | (u32::from(bytes[25]) << 8)
                        | (u32::from(bytes[26]) << 16));
                let h = 1
                    + (u32::from(bytes[27])
                        | (u32::from(bytes[28]) << 8)
                        | (u32::from(bytes[29]) << 16));
                return Ok((w, h));
            }
            b"VP8L" => {
                if bytes[20] != 0x2F {
                    return Err("Invalid WebP VP8L signature byte".to_owned());
                }
                let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
                let w = (bits & 0x3FFF) + 1;
                let h = ((bits >> 14) & 0x3FFF) + 1;
                return Ok((w, h));
            }
            b"VP8 " => {
                if (bytes[20] & 1) != 0 || bytes[23..26] != [0x9D, 0x01, 0x2A] {
                    return Err("Invalid WebP VP8 keyframe header".to_owned());
                }
                let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
                let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
                return Ok((w, h));
            }
            _ => return Err("Unsupported WebP chunk header".to_owned()),
        }
    }

    Err("Unsupported or corrupt image container header".to_owned())
}

fn validate_and_wrap_image_bytes(bytes: Vec<u8>) -> AsyncImagePhase {
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return AsyncImagePhase::Failure("Image payload empty or exceeds 16 MiB cap".to_owned());
    }
    match inspect_image_dimensions(&bytes) {
        Ok((w, h)) => {
            let pixels = u64::from(w).saturating_mul(u64::from(h));
            if w == 0
                || h == 0
                || w > MAX_IMAGE_DIMENSION_PX
                || h > MAX_IMAGE_DIMENSION_PX
                || pixels > MAX_IMAGE_PIXELS
            {
                return AsyncImagePhase::Failure(format!(
                    "Image dimensions {w}x{h} exceed {MAX_IMAGE_DIMENSION_PX}x{MAX_IMAGE_DIMENSION_PX} safety cap"
                ));
            }
        }
        Err(reason) => return AsyncImagePhase::Failure(reason),
    }
    AsyncImagePhase::Success(image::Handle::from_bytes(bytes))
}

#[must_use]
pub fn is_woff_or_woff2(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && (&bytes[0..4] == b"wOFF" || &bytes[0..4] == b"wOF2")
}

#[must_use]
pub fn is_valid_sfnt(bytes: &[u8]) -> bool {
    bytes.len() >= 12
        && (&bytes[0..4] == b"\x00\x01\x00\x00"
            || &bytes[0..4] == b"OTTO"
            || &bytes[0..4] == b"true"
            || &bytes[0..4] == b"ttcf")
}

fn build_font_diag(
    code: &str,
    message: String,
    originating_node: Option<FyreNodeId>,
) -> FyreDiagnostic {
    let diag = FyreDiagnostic::warning(code, message);
    if let Some(nid) = originating_node { diag.with_node(nid) } else { diag }
}

fn quote_json(s: &str) -> String {
    let mut out = String::new();
    fyre_bridge::write_json_string(&mut out, s);
    out
}

/// Minimal zero-dependency RFC 4648 base64 decoder.
#[must_use]
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !cleaned.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for chunk in cleaned.chunks_exact(4) {
        let mut vals = [0u8; 4];
        let mut pad = 0usize;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'=' {
                pad += 1;
                vals[i] = 0;
            } else {
                vals[i] = match b {
                    b'A'..=b'Z' => b - b'A',
                    b'a'..=b'z' => b - b'a' + 26,
                    b'0'..=b'9' => b - b'0' + 52,
                    b'+' | b'-' => 62,
                    b'/' | b'_' => 63,
                    _ => return None,
                };
            }
        }
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if pad < 2 {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if pad == 0 {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Some(out)
}
