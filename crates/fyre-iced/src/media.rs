//! Remote web fonts (`FyreFontRegistry`) and asynchronous media (`FyreImageLoader`)
//! implementing `SPEC.md` §10.1–§10.2.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use fyre_bridge::{
    FyreDiagnostic, FyreFontDisplay, FyreFontFacePayload, FyreFontStyle, FyreInputEvent,
    FyreNodeId, diag_codes, sha256_hex,
};
use iced::widget::image;

/// Hard per-font payload cap: 16 MiB (`SPEC.md` §10.1).
pub const MAX_FONT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum decoded image longest edge: 4,096 px (`SPEC.md` §10.2).
pub const MAX_IMAGE_DIMENSION_PX: u32 = 4_096;
/// Maximum raw image download cap: 16 MiB.
pub const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Default in-memory LRU capacity for decoded images.
pub const DEFAULT_IMAGE_CACHE_ENTRIES: usize = 64;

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

/// Bounded font-family interner (`<= 256` distinct custom families) for `iced::Font::with_name`.
const MAX_INTERNED_FONT_FAMILIES: usize = 256;

static FONT_FAMILY_INTERNER: LazyLock<Mutex<HashMap<String, &'static str>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Interns a custom `<FontFace>` family name into a `&'static str` suitable for
/// `iced::Font::with_name(...)`, bounded to [`MAX_INTERNED_FONT_FAMILIES`] entries.
#[must_use]
pub fn intern_font_family(family: &str) -> Option<&'static str> {
    let trimmed = family.trim();
    if trimmed.is_empty() {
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

    /// Returns `true` when `payload` references a remote URL that requires asynchronous fetching
    /// rather than inline base64/`data:` bytes.
    #[must_use]
    pub fn needs_remote_fetch(payload: &FyreFontFacePayload) -> bool {
        if payload.data.is_some() {
            return false;
        }
        payload.source_url.as_deref().is_some_and(|u| {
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

    /// Registers a [`FyreFontFacePayload`], validating 16 MiB cap (`FYRE-FONT-001`),
    /// rejecting raw WOFF/WOFF2 containers (`FYRE-FONT-002`), validating SFNT headers
    /// (`TTF`/`OTF`/`TTC`), caching to disk if configured, and returning bytes ready for
    /// `iced::font::load(...)` plus a `<FontFace>` `load`/`error` CustomEvent.
    pub fn register_font_face(
        &self,
        payload: &FyreFontFacePayload,
        originating_node: Option<FyreNodeId>,
    ) -> FontLoadOutcome {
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

    /// Validates and registers already-fetched raw font bytes (used by both inline `data:`
    /// payloads and non-blocking async [`FyreFontResourceFetcher`] completions).
    pub fn register_font_bytes(
        &self,
        payload: &FyreFontFacePayload,
        raw_bytes: Vec<u8>,
        originating_node: Option<FyreNodeId>,
    ) -> FontLoadOutcome {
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

        // Detect un-decoded WOFF / WOFF2 containers (`FYRE-FONT-002`).
        if is_woff_or_woff2(&raw_bytes)
            || payload
                .file_extension
                .as_deref()
                .is_some_and(|e| e.eq_ignore_ascii_case("woff") || e.eq_ignore_ascii_case("woff2"))
        {
            diagnostics.push(
                build_font_diag(
                    diag_codes::FONT_WOFF_UNSUPPORTED,
                    format!(
                        "Font '{}' supplied un-decoded WOFF/WOFF2 container bytes; serve SFNT (.ttf/.otf/.ttc) or decode in Crane",
                        payload.family
                    ),
                    originating_node,
                ),
            );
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

        if !is_valid_sfnt(&raw_bytes) {
            diagnostics.push(build_font_diag(
                diag_codes::FONT_LOAD,
                format!("Font '{}' payload is not a valid SFNT (.ttf/.otf/.ttc) container", payload.family),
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

        if let Ok(Some(ref dir)) = self.disk_cache_dir.lock().map(|g| g.clone()) {
            let _ = fs::create_dir_all(dir);
            let key = sha256_hex(
                format!("{}:{}:{:?}", payload.family.to_ascii_lowercase(), payload.weight, payload.style)
                    .as_bytes(),
            );
            let _ = fs::write(dir.join(format!("{key}.sfnt")), &raw_bytes);
        }

        let _ = intern_font_family(&payload.family);
        let face = RegisteredFontFace {
            family: payload.family.clone(),
            weight: payload.weight.clamp(100, 900),
            style: payload.style,
            display: payload.display,
            source_url: payload.source_url.clone(),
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
        if let Some(ref b64) = payload.data {
            let trimmed = b64.trim();
            let raw_b64 = trimmed.split_once("base64,").map_or(trimmed, |(_, rest)| rest);
            return decode_base64(raw_b64)
                .ok_or_else(|| "Failed to decode base64 font payload".to_owned());
        }
        let url = payload
            .source_url
            .as_deref()
            .filter(|u| !u.trim().is_empty())
            .ok_or_else(|| format!("FontFace '{}' missing both data and src URL", payload.family))?;
        if let Some(rest) = url.strip_prefix("data:") {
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
            return fetcher.fetch_font_data(url, MAX_FONT_BYTES).map(|r| r.data);
        }
        Err(format!("No FyreFontResourceFetcher configured to download '{url}'"))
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

/// Bounded asynchronous image loader with 4,096 px bomb protection (`SPEC.md` §10.2).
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
        if width == 0 || height == 0 || width > MAX_IMAGE_DIMENSION_PX || height > MAX_IMAGE_DIMENSION_PX {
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

    /// Non-blocking resolution safe to call inside `view()`: reads LRU cache and inline
    /// `data:image/*` URIs, and queues any cache-miss remote URLs for background `Task` fetching
    /// without ever blocking the UI thread.
    #[must_use]
    pub fn resolve_non_blocking(&self, url: &str) -> AsyncImagePhase {
        if let Ok(mut g) = self.cache.lock()
            && let Some(hit) = g.get(url)
        {
            return hit;
        }
        if url.starts_with("data:image/") {
            return self.resolve_data_uri(url);
        }
        if self.fetcher().is_some()
            && let Ok(mut flight) = self.in_flight.lock()
            && flight.insert(url.to_owned())
            && let Ok(mut queue) = self.pending_fetches.lock()
        {
            queue.push(url.to_owned());
        }
        AsyncImagePhase::Empty
    }

    /// Drains remote image URLs queued during `view()` for non-blocking Iced `Task` execution.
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

    /// Validates raw downloaded image bytes (size & 4,096px bomb check) off the UI thread.
    #[must_use]
    pub fn decode_fetched_bytes(bytes: Vec<u8>) -> AsyncImagePhase {
        validate_and_wrap_image_bytes(bytes)
    }

    /// Resolves `url` synchronously from the bounded LRU cache, `data:image/*` URI, or pluggable fetcher.
    #[must_use]
    pub fn resolve(&self, url: &str) -> AsyncImagePhase {
        if let Ok(mut g) = self.cache.lock()
            && let Some(hit) = g.get(url)
        {
            return hit;
        }
        if url.starts_with("data:image/") {
            return self.resolve_data_uri(url);
        }
        if let Some(fetcher) = self.fetcher() {
            let phase = match fetcher.fetch_image_data(url, MAX_IMAGE_BYTES) {
                Ok(res) => validate_and_wrap_image_bytes(res.data),
                Err(err) => AsyncImagePhase::Failure(err),
            };
            if let Ok(mut g) = self.cache.lock() {
                g.insert(url.to_owned(), phase.clone());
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

fn validate_and_wrap_image_bytes(bytes: Vec<u8>) -> AsyncImagePhase {
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return AsyncImagePhase::Failure("Image payload empty or exceeds 16 MiB cap".to_owned());
    }
    // Check PNG IHDR dimensions before handing to renderer to stop decompression bombs.
    if bytes.len() >= 24 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if w == 0 || h == 0 || w > MAX_IMAGE_DIMENSION_PX || h > MAX_IMAGE_DIMENSION_PX {
            return AsyncImagePhase::Failure(format!(
                "Image dimensions {w}x{h} exceed {MAX_IMAGE_DIMENSION_PX}px safety cap"
            ));
        }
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
    let cleaned: Vec<u8> =
        input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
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
