//! Layer 3 opt-in privacy-isolated notifications capability module (`fyre.notifications`).
//!
//! NEVER linked by `fyre-bridge`, `fyre-iced`, `fyre-showcase-kit`, `fyre-showcase-app`, or
//! `fyre_starter` (`SPEC.md` §8.2 & §8.4).

use std::sync::{Arc, Mutex, RwLock};

use fyre_bridge::{FyreCapabilityProvider, JsonValue};

/// Notification permission status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationPermission {
    Prompt,
    Granted,
    Denied,
}

impl NotificationPermission {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Prompt => "default",
            Self::Granted => "granted",
            Self::Denied => "denied",
        }
    }
}

/// Delivered local notification entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostedNotification {
    pub title: String,
    pub body: String,
}

/// Pluggable OS notification delivery backend (e.g., `org.freedesktop.Notifications` DBus).
pub type NotificationBackend =
    Arc<dyn Fn(&PostedNotification) -> Result<(), String> + Send + Sync>;

/// Privacy-isolated opt-in `fyre.notifications` capability provider.
pub struct NotificationsCapability {
    permission: RwLock<NotificationPermission>,
    backend: RwLock<Option<NotificationBackend>>,
    posted: Mutex<Vec<PostedNotification>>,
}

impl Default for NotificationsCapability {
    fn default() -> Self {
        Self::new(NotificationPermission::Prompt)
    }
}

impl NotificationsCapability {
    #[must_use]
    pub fn new(initial_permission: NotificationPermission) -> Self {
        Self {
            permission: RwLock::new(initial_permission),
            backend: RwLock::new(None),
            posted: Mutex::new(Vec::new()),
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
    pub fn posted_notifications(&self) -> Vec<PostedNotification> {
        self.posted.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl FyreCapabilityProvider for NotificationsCapability {
    fn capability_id(&self) -> &'static str {
        "fyre.notifications"
    }

    fn invoke(&self, method: &str, payload_json: &str) -> Result<String, String> {
        match method {
            "requestPermission" => {
                if let Ok(mut perm) = self.permission.write()
                    && *perm == NotificationPermission::Prompt
                {
                    *perm = NotificationPermission::Granted;
                }
                let status = self
                    .permission
                    .read()
                    .map(|g| g.as_str())
                    .unwrap_or("denied");
                Ok(format!("{{\"permission\":\"{status}\"}}"))
            }
            "post" => {
                let perm = self
                    .permission
                    .read()
                    .map(|g| *g)
                    .unwrap_or(NotificationPermission::Denied);
                if perm != NotificationPermission::Granted {
                    return Err("Notification permission not granted".to_owned());
                }
                let val = JsonValue::parse(payload_json)?;
                let title = val.get("title").and_then(JsonValue::as_str).unwrap_or("").to_owned();
                let body = val.get("body").and_then(JsonValue::as_str).unwrap_or("").to_owned();
                let item = PostedNotification { title, body };
                if let Ok(guard) = self.backend.read()
                    && let Some(ref backend) = *guard
                {
                    backend(&item)?;
                }
                if let Ok(mut log) = self.posted.lock() {
                    log.push(item);
                }
                Ok("{\"posted\":true}".to_owned())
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
    fn notifications_capability_requests_permission_and_posts() {
        let cap = Arc::new(NotificationsCapability::default());
        let mut host = LocalVmlMockHost::new(FyreClientProfile::default());
        host.register_capability_id(cap.capability_id());
        let cap_clone = Arc::clone(&cap);
        host.set_capability_hook(Some(Arc::new(move |id, method, payload| {
            if id == cap_clone.capability_id() {
                cap_clone.invoke(method, payload)
            } else {
                Err(format!("unknown capability {id}"))
            }
        })));

        let p = host
            .invoke_capability("fyre.notifications", "requestPermission", "{}")
            .expect("permission");
        assert!(p.contains("granted"));

        let res = host
            .invoke_capability(
                "fyre.notifications",
                "post",
                r#"{"title":"Fyre Build","body":"All checks green"}"#,
            )
            .expect("post");
        assert!(res.contains("true"));
        assert_eq!(cap.posted_notifications().len(), 1);
        assert_eq!(cap.posted_notifications()[0].title, "Fyre Build");
    }
}
