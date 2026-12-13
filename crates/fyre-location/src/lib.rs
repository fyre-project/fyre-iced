//! Layer 3 opt-in privacy-isolated geolocation capability module (`fyre.geolocation`).
//!
//! NEVER linked by `fyre-bridge`, `fyre-iced`, `fyre-showcase-kit`, `fyre-showcase-app`, or
//! `fyre_starter` (`SPEC.md` §8.2 & §8.4). Host applications opt in explicitly by adding
//! `fyre-location` and calling `engine.register_capability(Arc::new(GeolocationCapability::...))`
//! prior to `engine.start()`.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use fyre_bridge::{FyreCapabilityProvider, JsonValue};

/// Geolocation reading matching `SPEC.md` §8.2 (`fyre.geolocation`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeolocationReading {
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy: f64,
    pub altitude: Option<f64>,
    pub altitude_accuracy: Option<f64>,
    pub heading: Option<f64>,
    pub speed: Option<f64>,
}

impl Default for GeolocationReading {
    fn default() -> Self {
        Self {
            latitude: 39.7392,
            longitude: -104.9903,
            accuracy: 10.0,
            altitude: Some(1609.0),
            altitude_accuracy: Some(5.0),
            heading: None,
            speed: Some(0.0),
        }
    }
}

/// Pluggable OS geolocation backend (e.g., GeoClue2 on Linux/COSMIC, CoreLocation on macOS).
pub type GeolocationBackend = Arc<dyn Fn() -> Result<GeolocationReading, String> + Send + Sync>;

/// Privacy-isolated opt-in `fyre.geolocation` capability provider.
pub struct GeolocationCapability {
    backend: RwLock<Option<GeolocationBackend>>,
    fallback: RwLock<GeolocationReading>,
}

impl Default for GeolocationCapability {
    fn default() -> Self {
        Self::new(GeolocationReading::default())
    }
}

impl GeolocationCapability {
    #[must_use]
    pub fn new(initial_reading: GeolocationReading) -> Self {
        Self { backend: RwLock::new(None), fallback: RwLock::new(initial_reading) }
    }

    pub fn set_backend(&self, backend: Option<GeolocationBackend>) {
        if let Ok(mut g) = self.backend.write() {
            *g = backend;
        }
    }

    pub fn set_fallback_reading(&self, reading: GeolocationReading) {
        if let Ok(mut g) = self.fallback.write() {
            *g = reading;
        }
    }

    pub fn current_position(&self) -> Result<GeolocationReading, String> {
        if let Ok(guard) = self.backend.read()
            && let Some(ref f) = *guard
        {
            return f();
        }
        self.fallback
            .read()
            .map(|r| *r)
            .map_err(|_| "Failed reading geolocation state".to_owned())
    }
}

impl FyreCapabilityProvider for GeolocationCapability {
    fn capability_id(&self) -> &'static str {
        "fyre.geolocation"
    }

    fn invoke(&self, method: &str, _payload_json: &str) -> Result<String, String> {
        match method {
            "requestCurrentPosition" => {
                let r = self.current_position()?;
                let mut map = BTreeMap::new();
                map.insert("latitude".to_owned(), JsonValue::Number(r.latitude));
                map.insert("longitude".to_owned(), JsonValue::Number(r.longitude));
                map.insert("accuracy".to_owned(), JsonValue::Number(r.accuracy));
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
            other => Err(format!("Unsupported fyre.geolocation method '{other}'")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fyre_bridge::{FyreClientProfile, FyreHost, LocalVmlMockHost};

    #[test]
    fn geolocation_capability_invokes_through_crane_mock_host() {
        let cap = Arc::new(GeolocationCapability::new(GeolocationReading {
            latitude: 42.3601,
            longitude: -71.0589,
            accuracy: 5.0,
            altitude: Some(14.0),
            altitude_accuracy: Some(2.0),
            heading: Some(90.0),
            speed: Some(1.5),
        }));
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
        let raw = host
            .invoke_capability("fyre.geolocation", "requestCurrentPosition", "{}")
            .expect("invoke succeeded");
        let parsed = JsonValue::parse(&raw).expect("valid json");
        assert_eq!(parsed.get("latitude").and_then(JsonValue::as_f64), Some(42.3601));
        assert_eq!(parsed.get("longitude").and_then(JsonValue::as_f64), Some(-71.0589));
        assert_eq!(parsed.get("accuracy").and_then(JsonValue::as_f64), Some(5.0));
    }
}
