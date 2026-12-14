//! Layer 3 opt-in privacy-isolated geolocation capability module (`fyre.geolocation`).
//!
//! NEVER linked by `fyre-bridge`, `fyre-iced`, `fyre-showcase-kit`, `fyre-showcase-app`, or
//! `fyre_starter` (`SPEC.md` §8.2 & §8.4). Host applications opt in explicitly by adding
//! `fyre-location` and calling `engine.register_capability(Arc::new(GeolocationCapability::new()))`
//! prior to `engine.start()`.
//!
//! Security & honesty guarantee: when no OS geolocation backend (e.g. GeoClue2 / CoreLocation)
//! is configured or sensors are unavailable, `getCurrentPosition` returns
//! `{"error":"unavailable"}` (or `{"error":"permission_denied"}`) and NEVER emits fake or
//! hardcoded stub coordinates.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use fyre_bridge::{FyreCapabilityProvider, JsonValue, capability_ids};

/// Geolocation reading matching `SPEC.md` §8.2 and `fyre-tck/fixtures/capabilities/schemas.json`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeolocationReading {
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy: f64,
    pub timestamp_ms: u64,
    pub altitude: Option<f64>,
    pub altitude_accuracy: Option<f64>,
    pub heading: Option<f64>,
    pub speed: Option<f64>,
}

impl GeolocationReading {
    /// Validates finite IEEE-754 bounds (`latitude in [-90, 90]`, `longitude in [-180, 180]`,
    /// `accuracy >= 0.0`, and all optional fields finite).
    pub fn validate(&self) -> Result<(), String> {
        if !self.latitude.is_finite() || !(-90.0..=90.0).contains(&self.latitude) {
            return Err(format!("Invalid geolocation latitude: {}", self.latitude));
        }
        if !self.longitude.is_finite() || !(-180.0..=180.0).contains(&self.longitude) {
            return Err(format!("Invalid geolocation longitude: {}", self.longitude));
        }
        if !self.accuracy.is_finite() || self.accuracy < 0.0 {
            return Err(format!("Invalid geolocation accuracy: {}", self.accuracy));
        }
        for (name, opt) in [
            ("altitude", self.altitude),
            ("altitudeAccuracy", self.altitude_accuracy),
            ("heading", self.heading),
            ("speed", self.speed),
        ] {
            if let Some(v) = opt
                && !v.is_finite()
            {
                return Err(format!("Non-finite geolocation field '{name}': {v}"));
            }
        }
        Ok(())
    }
}

/// Request options passed to `fyre.geolocation.getCurrentPosition`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GeolocationOptions {
    pub enable_high_accuracy: bool,
    pub timeout_ms: Option<f64>,
}

/// Structured error outcome from an OS geolocation backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeolocationError {
    Unavailable,
    PermissionDenied,
}

impl GeolocationError {
    #[must_use]
    pub const fn as_code(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::PermissionDenied => "permission_denied",
        }
    }
}

/// Pluggable OS geolocation backend (e.g., GeoClue2 on Linux/COSMIC, CoreLocation on macOS).
pub type GeolocationBackend =
    Arc<dyn Fn(GeolocationOptions) -> Result<GeolocationReading, GeolocationError> + Send + Sync>;

/// Privacy-isolated opt-in `fyre.geolocation` capability provider.
pub struct GeolocationCapability {
    backend: RwLock<Option<GeolocationBackend>>,
    permission_denied: RwLock<bool>,
}

impl Default for GeolocationCapability {
    fn default() -> Self {
        Self::new()
    }
}

impl GeolocationCapability {
    /// Creates an honest unconfigured geolocation capability that returns
    /// `{"error":"unavailable"}` until a real OS backend is installed via [`Self::set_backend`].
    #[must_use]
    pub fn new() -> Self {
        Self { backend: RwLock::new(None), permission_denied: RwLock::new(false) }
    }

    pub fn set_backend(&self, backend: Option<GeolocationBackend>) {
        if let Ok(mut g) = self.backend.write() {
            *g = backend;
        }
    }

    pub fn set_permission_denied(&self, denied: bool) {
        if let Ok(mut g) = self.permission_denied.write() {
            *g = denied;
        }
    }

    pub fn current_position(
        &self,
        options: GeolocationOptions,
    ) -> Result<GeolocationReading, GeolocationError> {
        if self.permission_denied.read().is_ok_and(|g| *g) {
            return Err(GeolocationError::PermissionDenied);
        }
        if let Ok(guard) = self.backend.read()
            && let Some(ref f) = *guard
        {
            return f(options);
        }
        Err(GeolocationError::Unavailable)
    }
}

impl FyreCapabilityProvider for GeolocationCapability {
    fn capability_id(&self) -> &'static str {
        capability_ids::GEOLOCATION
    }

    fn invoke(&self, method: &str, payload_json: &str) -> Result<String, String> {
        match method {
            "getCurrentPosition" => {
                let options = parse_options(payload_json)?;
                match self.current_position(options) {
                    Ok(mut r) => {
                        r.validate()?;
                        if r.timestamp_ms == 0 {
                            r.timestamp_ms = now_epoch_ms();
                        }
                        let mut map = BTreeMap::new();
                        map.insert("latitude".to_owned(), JsonValue::Number(r.latitude));
                        map.insert("longitude".to_owned(), JsonValue::Number(r.longitude));
                        map.insert("accuracy".to_owned(), JsonValue::Number(r.accuracy));
                        #[allow(clippy::cast_precision_loss)]
                        map.insert(
                            "timestamp".to_owned(),
                            JsonValue::Number(r.timestamp_ms as f64),
                        );
                        if let Some(v) = r.altitude {
                            map.insert("altitude".to_owned(), JsonValue::Number(v));
                        }
                        if let Some(v) = r.altitude_accuracy {
                            map.insert("altitudeAccuracy".to_owned(), JsonValue::Number(v));
                        }
                        if let Some(v) = r.heading {
                            map.insert("heading".to_owned(), JsonValue::Number(v));
                        }
                        if let Some(v) = r.speed {
                            map.insert("speed".to_owned(), JsonValue::Number(v));
                        }
                        Ok(JsonValue::Object(map).to_json_string())
                    }
                    Err(err) => Ok(format!("{{\"error\":\"{}\"}}", err.as_code())),
                }
            }
            other => Err(format!("Unsupported fyre.geolocation method '{other}'")),
        }
    }
}

fn parse_options(payload_json: &str) -> Result<GeolocationOptions, String> {
    if payload_json.trim().is_empty() {
        return Ok(GeolocationOptions::default());
    }
    let val = JsonValue::parse(payload_json)?;
    if val.as_object().is_none() {
        return Err("fyre.geolocation.getCurrentPosition payload must be a JSON object".to_owned());
    }
    let enable_high_accuracy = match val.get("enableHighAccuracy") {
        None | Some(JsonValue::Null) => false,
        Some(JsonValue::Bool(b)) => *b,
        Some(_) => {
            return Err(
                "fyre.geolocation.getCurrentPosition 'enableHighAccuracy' must be a boolean"
                    .to_owned(),
            );
        }
    };
    let timeout_ms = match val.get("timeoutMs") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::Number(n)) if n.is_finite() && *n >= 0.0 => Some(*n),
        Some(_) => {
            return Err(
                "fyre.geolocation.getCurrentPosition 'timeoutMs' must be a non-negative finite number"
                    .to_owned(),
            );
        }
    };
    Ok(GeolocationOptions { enable_high_accuracy, timeout_ms })
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(0))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fyre_bridge::{FyreClientProfile, FyreHost, LocalVmlMockHost};

    #[test]
    fn geolocation_defaults_to_honest_unavailable_never_fake_coordinates() {
        let cap = GeolocationCapability::new();
        let raw = cap.invoke("getCurrentPosition", "{}").expect("invoke");
        let parsed = JsonValue::parse(&raw).expect("json");
        assert_eq!(parsed.get("error").and_then(JsonValue::as_str), Some("unavailable"));
        assert!(parsed.get("latitude").is_none());
        assert!(parsed.get("longitude").is_none());
    }

    #[test]
    fn geolocation_permission_denied_returns_structured_error() {
        let cap = GeolocationCapability::new();
        cap.set_permission_denied(true);
        let raw = cap.invoke("getCurrentPosition", "{}").expect("invoke");
        let parsed = JsonValue::parse(&raw).expect("json");
        assert_eq!(parsed.get("error").and_then(JsonValue::as_str), Some("permission_denied"));
    }

    #[test]
    fn geolocation_backend_enforces_bounds_finite_floats_and_timestamp() {
        let cap = Arc::new(GeolocationCapability::new());
        cap.set_backend(Some(Arc::new(|_opts| {
            Ok(GeolocationReading {
                latitude: 42.3601,
                longitude: -71.0589,
                accuracy: 5.0,
                timestamp_ms: 1_700_000_000_000,
                altitude: Some(14.0),
                altitude_accuracy: Some(2.0),
                heading: Some(90.0),
                speed: Some(1.5),
            })
        })));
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
        let raw = host
            .invoke_capability(
                "fyre.geolocation",
                "getCurrentPosition",
                r#"{"enableHighAccuracy":true,"timeoutMs":5000}"#,
            )
            .expect("invoke succeeded");
        let parsed = JsonValue::parse(&raw).expect("valid json");
        assert_eq!(parsed.get("latitude").and_then(JsonValue::as_f64), Some(42.3601));
        assert_eq!(parsed.get("longitude").and_then(JsonValue::as_f64), Some(-71.0589));
        assert_eq!(parsed.get("accuracy").and_then(JsonValue::as_f64), Some(5.0));
        assert_eq!(
            parsed.get("timestamp").and_then(JsonValue::as_u64),
            Some(1_700_000_000_000)
        );

        // Reject out-of-range / NaN sensor readings.
        cap.set_backend(Some(Arc::new(|_opts| {
            Ok(GeolocationReading {
                latitude: f64::NAN,
                longitude: 0.0,
                accuracy: 1.0,
                timestamp_ms: 1,
                altitude: None,
                altitude_accuracy: None,
                heading: None,
                speed: None,
            })
        })));
        assert!(cap.invoke("getCurrentPosition", "{}").is_err());

        // Reject non-canonical old method name.
        assert!(cap.invoke("requestCurrentPosition", "{}").is_err());
    }
}
