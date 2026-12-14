//! Tier-A built-in privacy-safe capabilities (`fyre.clipboard`, `fyre.filePicker`,
//! `fyre.share`, plus opt-in `fyre.haptics`) and [`FyreCapabilityRegistry`] conforming
//! strictly to `SPEC.md` §8 and `fyre-tck/fixtures/capabilities/schemas.json`.
//!
//! Desktop haptics are not auto-registered on desktop hosts lacking tactile hardware per
//! `SPEC.md` §1.3, and privacy-sensitive capabilities (`fyre.geolocation`, `fyre.motion`,
//! `fyre.notifications`) live strictly in separate Layer-3 opt-in crates (`fyre-location`,
//! `fyre-motion`, `fyre-notifications`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};

use fyre_bridge::{
    CapabilityHookFn, FyreCapabilityProvider, JsonValue, UrlContext, capability_ids, sanitize_url,
    write_json_string,
};

/// Injectable system/Iced clipboard sink called whenever `fyre.clipboard.write` runs.
pub type ClipboardWriteAdapter = Arc<dyn Fn(&str) + Send + Sync>;

/// Built-in privacy-safe clipboard capability (`fyre.clipboard`).
pub struct IcedClipboardCapability {
    buffer: Mutex<Option<String>>,
    adapter: RwLock<Option<ClipboardWriteAdapter>>,
    pending_iced_writes: Mutex<Vec<String>>,
}

impl Default for IcedClipboardCapability {
    fn default() -> Self {
        Self::new()
    }
}

impl IcedClipboardCapability {
    #[must_use]
    pub fn new() -> Self {
        Self {
            buffer: Mutex::new(None),
            adapter: RwLock::new(None),
            pending_iced_writes: Mutex::new(Vec::new()),
        }
    }

    pub fn set_adapter(&self, adapter: Option<ClipboardWriteAdapter>) {
        if let Ok(mut guard) = self.adapter.write() {
            *guard = adapter;
        }
    }

    pub fn write_text(&self, text: &str) {
        if let Ok(mut buf) = self.buffer.lock() {
            *buf = Some(text.to_owned());
        }
        if let Ok(mut q) = self.pending_iced_writes.lock() {
            q.push(text.to_owned());
        }
        if let Ok(guard) = self.adapter.read()
            && let Some(ref adapter) = *guard
        {
            adapter(text);
        }
    }

    #[must_use]
    pub fn read_text(&self) -> String {
        self.buffer.lock().ok().and_then(|g| g.clone()).unwrap_or_default()
    }

    #[must_use]
    pub fn read_text_opt(&self) -> Option<String> {
        self.buffer.lock().ok().and_then(|g| g.clone())
    }

    /// Drains any pending clipboard writes so the Iced application can emit `iced::clipboard::write`.
    pub fn take_pending_writes(&self) -> Vec<String> {
        self.pending_iced_writes
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }
}

impl FyreCapabilityProvider for IcedClipboardCapability {
    fn capability_id(&self) -> &'static str {
        capability_ids::CLIPBOARD
    }

    fn invoke(&self, method: &str, payload_json: &str) -> Result<String, String> {
        match method {
            "read" | "readString" => match self.read_text_opt() {
                Some(text) => {
                    let mut out = String::from("{\"text\":");
                    write_json_string(&mut out, &text);
                    out.push('}');
                    Ok(out)
                }
                None => Ok("{\"text\":null}".to_owned()),
            },
            "write" | "writeString" => {
                let val = JsonValue::parse(payload_json)?;
                let text = val
                    .get("text")
                    .or_else(|| val.get("value"))
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| "fyre.clipboard.write requires string 'text'".to_owned())?;
                self.write_text(text);
                Ok("{\"ok\":true}".to_owned())
            }
            other => Err(format!("Unsupported fyre.clipboard method '{other}'")),
        }
    }
}

/// Structured user-picked file entry matching `fyre-tck/fixtures/capabilities/schemas.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedFile {
    pub name: String,
    pub uri: String,
    pub mime_type: Option<String>,
    pub size: Option<u64>,
}

impl PickedFile {
    /// Constructs a [`PickedFile`] from a user-selected path or URI.
    #[must_use]
    pub fn from_path(path: &str) -> Self {
        let name = path
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("file")
            .to_owned();
        Self { name, uri: path.to_owned(), mime_type: None, size: None }
    }
}

/// Legacy simple file-picker callback receiving `(accept, multiple)` and returning selected paths.
pub type FilePickerAdapter = Arc<dyn Fn(&str, bool) -> Vec<String> + Send + Sync>;

/// Structured file-picker callback receiving `(accept_list, multiple)` and returning [`PickedFile`]s.
pub type PickedFileAdapter = Arc<dyn Fn(&[String], bool) -> Vec<PickedFile> + Send + Sync>;

/// Built-in privacy-safe user-initiated document picker capability (`fyre.filePicker`).
///
/// Strictly supports interactive user-driven `pick` only — ambient directory enumeration methods
/// (`list`, `listDirectory`, `readdir`, `scan`) are unconditionally rejected (`SPEC.md` §8.1).
pub struct IcedFilePickerCapability {
    adapter: RwLock<Option<FilePickerAdapter>>,
    structured_adapter: RwLock<Option<PickedFileAdapter>>,
}

impl Default for IcedFilePickerCapability {
    fn default() -> Self {
        Self::new()
    }
}

impl IcedFilePickerCapability {
    #[must_use]
    pub fn new() -> Self {
        Self { adapter: RwLock::new(None), structured_adapter: RwLock::new(None) }
    }

    pub fn set_adapter(&self, adapter: Option<FilePickerAdapter>) {
        if let Ok(mut guard) = self.adapter.write() {
            *guard = adapter;
        }
    }

    pub fn set_picked_file_adapter(&self, adapter: Option<PickedFileAdapter>) {
        if let Ok(mut guard) = self.structured_adapter.write() {
            *guard = adapter;
        }
    }
}

impl FyreCapabilityProvider for IcedFilePickerCapability {
    fn capability_id(&self) -> &'static str {
        capability_ids::FILE_PICKER
    }

    fn invoke(&self, method: &str, payload_json: &str) -> Result<String, String> {
        match method {
            "pick" | "pickFiles" => {
                let val = if payload_json.trim().is_empty() {
                    JsonValue::Object(BTreeMap::new())
                } else {
                    JsonValue::parse(payload_json)?
                };
                if val.as_object().is_none() {
                    return Err("fyre.filePicker.pick payload must be a JSON object".to_owned());
                }
                let accept_list: Vec<String> = match val.get("accept") {
                    None | Some(JsonValue::Null) => Vec::new(),
                    Some(JsonValue::String(s)) => s
                        .split(',')
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                        .map(str::to_owned)
                        .collect(),
                    Some(JsonValue::Array(arr)) => {
                        let mut out = Vec::with_capacity(arr.len());
                        for item in arr {
                            let s = item.as_str().ok_or_else(|| {
                                "fyre.filePicker.pick 'accept' array must contain only strings"
                                    .to_owned()
                            })?;
                            out.push(s.to_owned());
                        }
                        out
                    }
                    Some(_) => {
                        return Err(
                            "fyre.filePicker.pick 'accept' must be a string or string array"
                                .to_owned(),
                        );
                    }
                };
                let multiple = match val.get("multiple") {
                    None | Some(JsonValue::Null) => false,
                    Some(JsonValue::Bool(b)) => *b,
                    Some(_) => {
                        return Err("fyre.filePicker.pick 'multiple' must be a boolean".to_owned());
                    }
                };

                let mut files: Vec<PickedFile> = if let Ok(guard) = self.structured_adapter.read()
                    && let Some(ref f) = *guard
                {
                    f(&accept_list, multiple)
                } else if let Ok(guard) = self.adapter.read()
                    && let Some(ref f) = *guard
                {
                    let accept_joined = if accept_list.is_empty() {
                        "*/*".to_owned()
                    } else {
                        accept_list.join(",")
                    };
                    f(&accept_joined, multiple)
                        .into_iter()
                        .map(|p| PickedFile::from_path(&p))
                        .collect()
                } else {
                    Vec::new()
                };

                if !multiple && files.len() > 1 {
                    files.truncate(1);
                }
                let cancelled = files.is_empty();
                let mut out = String::from("{\"files\":[");
                for (i, file) in files.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str("{\"name\":");
                    write_json_string(&mut out, &file.name);
                    out.push_str(",\"uri\":");
                    write_json_string(&mut out, &file.uri);
                    if let Some(ref mime) = file.mime_type {
                        out.push_str(",\"mimeType\":");
                        write_json_string(&mut out, mime);
                    }
                    if let Some(size) = file.size {
                        out.push_str(&format!(",\"size\":{size}"));
                    }
                    out.push('}');
                }
                out.push_str(&format!("],\"cancelled\":{cancelled}}}"));
                Ok(out)
            }
            "list" | "listDirectory" | "readdir" | "scan" => Err(format!(
                "Forbidden directory enumeration method '{method}' on fyre.filePicker"
            )),
            other => Err(format!("Unsupported fyre.filePicker method '{other}'")),
        }
    }
}

/// Recorded share payload for desktop share adapters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharePayload {
    pub title: String,
    pub text: String,
    pub url: String,
}

/// Pluggable desktop share-sheet / URL-share adapter.
pub type ShareAdapter = Arc<dyn Fn(&SharePayload) -> Result<(), String> + Send + Sync>;

/// Built-in privacy-safe share capability (`fyre.share`).
///
/// Strictly validates any supplied `url` via [`fyre_bridge::sanitize_url`] with
/// [`UrlContext::Share`] (`http://` / `https://` ONLY — rejects `file://`, `javascript:`,
/// `intent://`, `content://`, `data:`, etc.).
pub struct IcedShareCapability {
    adapter: RwLock<Option<ShareAdapter>>,
    last_shared: Mutex<Option<SharePayload>>,
}

impl Default for IcedShareCapability {
    fn default() -> Self {
        Self::new()
    }
}

impl IcedShareCapability {
    #[must_use]
    pub fn new() -> Self {
        Self { adapter: RwLock::new(None), last_shared: Mutex::new(None) }
    }

    pub fn set_adapter(&self, adapter: Option<ShareAdapter>) {
        if let Ok(mut guard) = self.adapter.write() {
            *guard = adapter;
        }
    }

    #[must_use]
    pub fn last_shared(&self) -> Option<SharePayload> {
        self.last_shared.lock().ok().and_then(|g| g.clone())
    }
}

impl FyreCapabilityProvider for IcedShareCapability {
    fn capability_id(&self) -> &'static str {
        capability_ids::SHARE
    }

    fn invoke(&self, method: &str, payload_json: &str) -> Result<String, String> {
        match method {
            "share" => {
                let val = JsonValue::parse(payload_json)?;
                if val.as_object().is_none() {
                    return Err("fyre.share.share payload must be a JSON object".to_owned());
                }
                let title = match val.get("title") {
                    None | Some(JsonValue::Null) => String::new(),
                    Some(JsonValue::String(s)) => s.clone(),
                    Some(_) => return Err("fyre.share.share 'title' must be a string".to_owned()),
                };
                let text = match val.get("text") {
                    None | Some(JsonValue::Null) => String::new(),
                    Some(JsonValue::String(s)) => s.clone(),
                    Some(_) => return Err("fyre.share.share 'text' must be a string".to_owned()),
                };
                let url = match val.get("url") {
                    None | Some(JsonValue::Null) => String::new(),
                    Some(JsonValue::String(raw_url)) => {
                        if raw_url.trim().is_empty() {
                            String::new()
                        } else {
                            sanitize_url(raw_url, UrlContext::Share).map_err(|err| {
                                format!("fyre.share.share rejected unsafe URL '{raw_url}': {err}")
                            })?
                        }
                    }
                    Some(_) => return Err("fyre.share.share 'url' must be a string".to_owned()),
                };

                if title.trim().is_empty() && text.trim().is_empty() && url.is_empty() {
                    return Err(
                        "fyre.share.share requires at least one of 'title', 'text', or 'url'"
                            .to_owned(),
                    );
                }

                let payload = SharePayload { title, text, url };
                if let Ok(guard) = self.adapter.read()
                    && let Some(ref adapter) = *guard
                {
                    adapter(&payload)?;
                }
                if let Ok(mut last) = self.last_shared.lock() {
                    *last = Some(payload);
                }
                Ok("{\"shared\":true,\"cancelled\":false}".to_owned())
            }
            other => Err(format!("Unsupported fyre.share method '{other}'")),
        }
    }
}

/// Pluggable tactile haptics adapter receiving the canonical validated haptic style token.
pub type HapticsAdapter = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Canonical opt-in haptics capability (`fyre.haptics`) matching `schemas.json`.
///
/// Not auto-registered on desktop hosts lacking tactile hardware (`SPEC.md` §1.3), but
/// available for devices with haptic actuators and TCK capability conformance testing.
pub struct IcedHapticsCapability {
    adapter: RwLock<Option<HapticsAdapter>>,
    last_style: Mutex<Option<String>>,
}

impl Default for IcedHapticsCapability {
    fn default() -> Self {
        Self::new()
    }
}

impl IcedHapticsCapability {
    pub const VALID_STYLES: [&'static str; 7] = [
        "light",
        "medium",
        "heavy",
        "selection",
        "success",
        "warning",
        "error",
    ];

    #[must_use]
    pub fn new() -> Self {
        Self { adapter: RwLock::new(None), last_style: Mutex::new(None) }
    }

    pub fn set_adapter(&self, adapter: Option<HapticsAdapter>) {
        if let Ok(mut guard) = self.adapter.write() {
            *guard = adapter;
        }
    }

    #[must_use]
    pub fn last_style(&self) -> Option<String> {
        self.last_style.lock().ok().and_then(|g| g.clone())
    }
}

impl FyreCapabilityProvider for IcedHapticsCapability {
    fn capability_id(&self) -> &'static str {
        capability_ids::HAPTICS
    }

    fn invoke(&self, method: &str, payload_json: &str) -> Result<String, String> {
        match method {
            "trigger" => {
                let val = JsonValue::parse(payload_json)?;
                let style = val
                    .get("style")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| "fyre.haptics.trigger requires string 'style'".to_owned())?;
                if !Self::VALID_STYLES.contains(&style) {
                    return Err(format!(
                        "Unsupported fyre.haptics style '{style}'; expected one of {:?}",
                        Self::VALID_STYLES
                    ));
                }
                if let Ok(guard) = self.adapter.read()
                    && let Some(ref adapter) = *guard
                {
                    adapter(style)?;
                }
                if let Ok(mut last) = self.last_style.lock() {
                    *last = Some(style.to_owned());
                }
                Ok("{\"ok\":true}".to_owned())
            }
            other => Err(format!("Unsupported fyre.haptics method '{other}'")),
        }
    }
}

/// Thread-safe capability registry bridging registered Layer-2 & Layer-3 providers into `crane-mock`.
#[derive(Clone, Default)]
pub struct FyreCapabilityRegistry {
    providers: Arc<RwLock<BTreeMap<String, Arc<dyn FyreCapabilityProvider>>>>,
}

impl std::fmt::Debug for FyreCapabilityRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FyreCapabilityRegistry")
            .field("capability_ids", &self.capability_ids())
            .finish()
    }
}

impl FyreCapabilityRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, provider: Arc<dyn FyreCapabilityProvider>) {
        if let Ok(mut map) = self.providers.write() {
            map.insert(provider.capability_id().to_owned(), provider);
        }
    }

    pub fn unregister(&self, capability_id: &str) -> bool {
        self.providers.write().ok().and_then(|mut map| map.remove(capability_id)).is_some()
    }

    #[must_use]
    pub fn capability(&self, capability_id: &str) -> Option<Arc<dyn FyreCapabilityProvider>> {
        self.providers.read().ok().and_then(|map| map.get(capability_id).cloned())
    }

    #[must_use]
    pub fn capability_ids(&self) -> Vec<String> {
        self.providers.read().map(|map| map.keys().cloned().collect()).unwrap_or_default()
    }

    pub fn invoke(
        &self,
        capability_id: &str,
        method: &str,
        payload_json: &str,
    ) -> Result<String, String> {
        let provider = self
            .capability(capability_id)
            .ok_or_else(|| format!("Capability '{capability_id}' is not registered"))?;
        provider.invoke(method, payload_json)
    }

    /// Creates a [`CapabilityHookFn`] closure suitable for `host.set_capability_hook(...)`.
    #[must_use]
    pub fn build_host_hook(&self) -> CapabilityHookFn {
        let registry = self.clone();
        Arc::new(move |cap_id, method, payload| registry.invoke(cap_id, method, payload))
    }
}
