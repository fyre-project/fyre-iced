//! Tier-A built-in privacy-safe desktop capabilities (`fyre.clipboard`, `fyre.filePicker`,
//! `fyre.share`) and [`FyreCapabilityRegistry`] (`SPEC.md` §8).
//!
//! Desktop haptics are intentionally omitted per `SPEC.md` §1.3, and privacy-sensitive
//! capabilities (`fyre.geolocation`, `fyre.motion`, `fyre.notifications`) live strictly
//! in separate Layer-3 opt-in crates (`fyre-location`, `fyre-motion`, `fyre-notifications`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};

use fyre_bridge::{CapabilityHookFn, FyreCapabilityProvider, JsonValue, write_json_string};

/// Injectable system/Iced clipboard sink called whenever `fyre.clipboard.write` runs.
pub type ClipboardWriteAdapter = Arc<dyn Fn(&str) + Send + Sync>;

/// Built-in privacy-safe clipboard capability (`fyre.clipboard`).
pub struct IcedClipboardCapability {
    buffer: Mutex<String>,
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
            buffer: Mutex::new(String::new()),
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
            buf.clear();
            buf.push_str(text);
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
        self.buffer.lock().map(|g| g.clone()).unwrap_or_default()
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
        "fyre.clipboard"
    }

    fn invoke(&self, method: &str, payload_json: &str) -> Result<String, String> {
        match method {
            "read" | "readString" => {
                let text = self.read_text();
                let mut out = String::from("{\"text\":");
                write_json_string(&mut out, &text);
                out.push('}');
                Ok(out)
            }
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

/// Pluggable file-picker callback receiving `(accept, multiple)` and returning selected file paths.
pub type FilePickerAdapter = Arc<dyn Fn(&str, bool) -> Vec<String> + Send + Sync>;

/// Built-in privacy-safe user-initiated document picker capability (`fyre.filePicker`).
pub struct IcedFilePickerCapability {
    adapter: RwLock<Option<FilePickerAdapter>>,
}

impl Default for IcedFilePickerCapability {
    fn default() -> Self {
        Self::new()
    }
}

impl IcedFilePickerCapability {
    #[must_use]
    pub fn new() -> Self {
        Self { adapter: RwLock::new(None) }
    }

    pub fn set_adapter(&self, adapter: Option<FilePickerAdapter>) {
        if let Ok(mut guard) = self.adapter.write() {
            *guard = adapter;
        }
    }
}

impl FyreCapabilityProvider for IcedFilePickerCapability {
    fn capability_id(&self) -> &'static str {
        "fyre.filePicker"
    }

    fn invoke(&self, method: &str, payload_json: &str) -> Result<String, String> {
        match method {
            "pick" | "pickFiles" => {
                let val = if payload_json.trim().is_empty() {
                    JsonValue::Object(BTreeMap::new())
                } else {
                    JsonValue::parse(payload_json)?
                };
                let accept = val.get("accept").and_then(JsonValue::as_str).unwrap_or("*/*");
                let multiple = val.get("multiple").and_then(JsonValue::as_bool).unwrap_or(false);
                let files = self
                    .adapter
                    .read()
                    .ok()
                    .and_then(|g| g.as_ref().map(|f| f(accept, multiple)))
                    .unwrap_or_default();
                let mut out = String::from("{\"files\":[");
                for (i, path) in files.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_json_string(&mut out, path);
                }
                out.push_str("]}");
                Ok(out)
            }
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
        "fyre.share"
    }

    fn invoke(&self, method: &str, payload_json: &str) -> Result<String, String> {
        match method {
            "share" => {
                let val = JsonValue::parse(payload_json)?;
                let payload = SharePayload {
                    title: val.get("title").and_then(JsonValue::as_str).unwrap_or("").to_owned(),
                    text: val.get("text").and_then(JsonValue::as_str).unwrap_or("").to_owned(),
                    url: val.get("url").and_then(JsonValue::as_str).unwrap_or("").to_owned(),
                };
                if let Ok(guard) = self.adapter.read()
                    && let Some(ref adapter) = *guard
                {
                    adapter(&payload)?;
                }
                if let Ok(mut last) = self.last_shared.lock() {
                    *last = Some(payload);
                }
                Ok("{\"shared\":true}".to_owned())
            }
            other => Err(format!("Unsupported fyre.share method '{other}'")),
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
