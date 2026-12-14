//! Layer 3 opt-in privacy-isolated notifications capability module (`fyre.notifications`).
//!
//! NEVER linked by `fyre-bridge`, `fyre-iced`, `fyre-showcase-kit`, `fyre-showcase-app`, or
//! `fyre_starter` (`SPEC.md` §8.2 & §8.4).
//!
//! Conforms strictly to `fyre-tck/fixtures/capabilities/schemas.json`:
//! - `requestPermission` -> `{"status": "granted" | "denied" | "undetermined"}` (never silently
//!   auto-grants without explicit OS prompt approval or host permission state)
//! - `post({"id"?, "title", "body"?})` -> `{"delivered": bool, "id"?: string}`

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use fyre_bridge::{FyreCapabilityProvider, JsonValue, capability_ids, write_json_string};

/// Canonical notification permission status matching `schemas.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationPermission {
    Undetermined,
    Granted,
    Denied,
}

impl NotificationPermission {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Undetermined => "undetermined",
            Self::Granted => "granted",
            Self::Denied => "denied",
        }
    }
}

/// Delivered local notification entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostedNotification {
    pub id: String,
    pub title: String,
    pub body: String,
}

/// Pluggable OS permission prompt callback invoked by `requestPermission`.
pub type NotificationPermissionPrompt =
    Arc<dyn Fn() -> NotificationPermission + Send + Sync>;

/// Pluggable OS notification delivery backend (e.g., `org.freedesktop.Notifications` DBus).
pub type NotificationBackend =
    Arc<dyn Fn(&PostedNotification) -> Result<(), String> + Send + Sync>;

/// Privacy-isolated opt-in `fyre.notifications` capability provider.
pub struct NotificationsCapability {
    permission: RwLock<NotificationPermission>,
    permission_prompt: RwLock<Option<NotificationPermissionPrompt>>,
    backend: RwLock<Option<NotificationBackend>>,
    posted: Mutex<Vec<PostedNotification>>,
    next_id: AtomicU64,
}

impl Default for NotificationsCapability {
    fn default() -> Self {
        Self::new(NotificationPermission::Undetermined)
    }
}

impl NotificationsCapability {
    #[must_use]
    pub fn new(initial_permission: NotificationPermission) -> Self {
        Self {
            permission: RwLock::new(initial_permission),
            permission_prompt: RwLock::new(None),
            backend: RwLock::new(None),
            posted: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(1),
        }
    }

    pub fn set_permission_prompt(&self, prompt: Option<NotificationPermissionPrompt>) {
        if let Ok(mut g) = self.permission_prompt.write() {
            *g = prompt;
        }
    }

    pub fn set_backend(&self, backend: Option<NotificationBackend>) {
        if let Ok(mut g) = self.backend.write() {
            *g = backend;
        }
    }

    pub fn set_permission(&self, perm: NotificationPermission) {
        if let Ok(mut g) = self.permission.write() {
            *g = perm;
        }
    }

    #[must_use]
    pub fn permission(&self) -> NotificationPermission {
        self.permission
            .read()
            .map(|g| *g)
            .unwrap_or(NotificationPermission::Denied)
    }

    #[must_use]
    pub fn posted_notifications(&self) -> Vec<PostedNotification> {
        self.posted.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl FyreCapabilityProvider for NotificationsCapability {
    fn capability_id(&self) -> &'static str {
        capability_ids::NOTIFICATIONS
    }

    fn invoke(&self, method: &str, payload_json: &str) -> Result<String, String> {
        match method {
            "requestPermission" => {
                let current = self.permission();
                let resolved = if current == NotificationPermission::Undetermined
                    && let Ok(guard) = self.permission_prompt.read()
                    && let Some(ref prompt) = *guard
                {
                    let next = prompt();
                    self.set_permission(next);
                    next
                } else {
                    current
                };
                Ok(format!("{{\"status\":\"{}\"}}", resolved.as_str()))
            }
            "post" => {
                let val = JsonValue::parse(payload_json)?;
                if val.as_object().is_none() {
                    return Err("fyre.notifications.post payload must be a JSON object".to_owned());
                }
                let title = val
                    .get("title")
                    .and_then(JsonValue::as_str)
                    .filter(|t| !t.trim().is_empty())
                    .ok_or_else(|| {
                        "fyre.notifications.post requires non-empty string 'title'".to_owned()
                    })?
                    .to_owned();
                let body = match val.get("body") {
                    None | Some(JsonValue::Null) => String::new(),
                    Some(JsonValue::String(s)) => s.clone(),
                    Some(_) => {
                        return Err("fyre.notifications.post 'body' must be a string".to_owned());
                    }
                };
                let id = match val.get("id") {
                    None | Some(JsonValue::Null) => {
                        let seq = self.next_id.fetch_add(1, Ordering::AcqRel);
                        format!("notif-{seq}")
                    }
                    Some(JsonValue::String(s)) if !s.trim().is_empty() => s.clone(),
                    Some(_) => {
                        return Err(
                            "fyre.notifications.post 'id' must be a non-empty string".to_owned()
                        );
                    }
                };

                if self.permission() != NotificationPermission::Granted {
                    return Ok("{\"delivered\":false}".to_owned());
                }

                let item = PostedNotification { id: id.clone(), title, body };
                if let Ok(guard) = self.backend.read()
                    && let Some(ref backend) = *guard
                {
                    backend(&item)?;
                }
                if let Ok(mut log) = self.posted.lock() {
                    log.push(item);
                }
                let mut out = String::from("{\"delivered\":true,\"id\":");
                write_json_string(&mut out, &id);
                out.push('}');
                Ok(out)
            }
            other => Err(format!("Unsupported fyre.notifications method '{other}'")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fyre_bridge::{FyreClientProfile, FyreHost, LocalVmlMockHost};

    #[test]
    fn notifications_does_not_silently_auto_grant_and_conforms_to_schema() {
        let cap = Arc::new(NotificationsCapability::default());
        let mut host = LocalVmlMockHost::new(FyreClientProfile::new("iced"));
        host.register_capability_id(cap.capability_id());
        let cap_clone = Arc::clone(&cap);
        host.set_capability_hook(Some(Arc::new(move |id, method, payload| {
            if id == cap_clone.capability_id() {
                cap_clone.invoke(method, payload)
            } else {
                Err(format!("unknown capability {id}"))
            }
        })));

        // Without an OS approval prompt, status remains strictly "undetermined" (zero silent auto-grant).
        let p = host
            .invoke_capability("fyre.notifications", "requestPermission", "{}")
            .expect("permission");
        let parsed_p = JsonValue::parse(&p).expect("json");
        assert_eq!(parsed_p.get("status").and_then(JsonValue::as_str), Some("undetermined"));

        // Posting while undetermined returns delivered=false.
        let unauth = host
            .invoke_capability("fyre.notifications", "post", r#"{"title":"Blocked"}"#)
            .expect("post unauth");
        let parsed_u = JsonValue::parse(&unauth).expect("json");
        assert_eq!(parsed_u.get("delivered").and_then(JsonValue::as_bool), Some(false));
        assert!(cap.posted_notifications().is_empty());

        // Wire an explicit user prompt callback granting permission.
        cap.set_permission_prompt(Some(Arc::new(|| NotificationPermission::Granted)));
        let granted = host
            .invoke_capability("fyre.notifications", "requestPermission", "{}")
            .expect("grant");
        let parsed_g = JsonValue::parse(&granted).expect("json");
        assert_eq!(parsed_g.get("status").and_then(JsonValue::as_str), Some("granted"));

        let res = host
            .invoke_capability(
                "fyre.notifications",
                "post",
                r#"{"id":"build-42","title":"Fyre Build","body":"All checks green"}"#,
            )
            .expect("post");
        let parsed_r = JsonValue::parse(&res).expect("json");
        assert_eq!(parsed_r.get("delivered").and_then(JsonValue::as_bool), Some(true));
        assert_eq!(parsed_r.get("id").and_then(JsonValue::as_str), Some("build-42"));
        assert_eq!(cap.posted_notifications().len(), 1);
        assert_eq!(cap.posted_notifications()[0].title, "Fyre Build");

        // Missing title MUST fail validation.
        assert!(cap.invoke("post", r#"{"body":"missing title"}"#).is_err());
    }
}
