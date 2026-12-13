//! Layer 3 opt-in privacy-isolated motion-sensor capability module (`fyre.motion`).
//!
//! NEVER linked by `fyre-bridge`, `fyre-iced`, `fyre-showcase-kit`, `fyre-showcase-app`, or
//! `fyre_starter` (`SPEC.md` §8.2 & §8.4).

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use fyre_bridge::{FyreCapabilityProvider, JsonValue};

/// Motion sensor reading matching `SPEC.md` §8.2 (`fyre.motion`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionReading {
    pub acceleration_x: f64,
    pub acceleration_y: f64,
    pub acceleration_z: f64,
    pub rotation_rate_alpha: f64,
    pub rotation_rate_beta: f64,
    pub rotation_rate_gamma: f64,
    pub attitude_roll: f64,
    pub attitude_pitch: f64,
    pub attitude_yaw: f64,
    pub timestamp_ms: u64,
}

impl Default for MotionReading {
    fn default() -> Self {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(0))
            .unwrap_or(0);
        Self {
            acceleration_x: 0.0,
            acceleration_y: 0.0,
            acceleration_z: -9.81,
            rotation_rate_alpha: 0.0,
            rotation_rate_beta: 0.0,
            rotation_rate_gamma: 0.0,
            attitude_roll: 0.0,
            attitude_pitch: 0.0,
            attitude_yaw: 0.0,
            timestamp_ms: ts,
        }
    }
}

/// Pluggable OS motion sensor backend (e.g., iio-sensor-proxy on Linux/COSMIC).
pub type MotionBackend = Arc<dyn Fn() -> Result<MotionReading, String> + Send + Sync>;

/// Privacy-isolated opt-in `fyre.motion` capability provider.
pub struct MotionCapability {
    backend: RwLock<Option<MotionBackend>>,
    fallback: RwLock<MotionReading>,
}

impl Default for MotionCapability {
    fn default() -> Self {
        Self::new(MotionReading::default())
    }
}

impl MotionCapability {
    #[must_use]
    pub fn new(initial: MotionReading) -> Self {
        Self { backend: RwLock::new(None), fallback: RwLock::new(initial) }
    }

    pub fn set_backend(&self, backend: Option<MotionBackend>) {
        if let Ok(mut g) = self.backend.write() {
            *g = backend;
        }
    }

    pub fn current_motion(&self) -> Result<MotionReading, String> {
        if let Ok(guard) = self.backend.read()
            && let Some(ref f) = *guard
        {
            return f();
        }
        self.fallback
            .read()
            .map(|r| *r)
            .map_err(|_| "Failed reading motion state".to_owned())
    }
}

impl FyreCapabilityProvider for MotionCapability {
    fn capability_id(&self) -> &'static str {
        "fyre.motion"
    }

    fn invoke(&self, method: &str, _payload_json: &str) -> Result<String, String> {
        match method {
            "requestCurrentMotion" => {
                let r = self.current_motion()?;
                let mut acc = BTreeMap::new();
                acc.insert("x".to_owned(), JsonValue::Number(r.acceleration_x));
                acc.insert("y".to_owned(), JsonValue::Number(r.acceleration_y));
                acc.insert("z".to_owned(), JsonValue::Number(r.acceleration_z));

                let mut rot = BTreeMap::new();
                rot.insert("alpha".to_owned(), JsonValue::Number(r.rotation_rate_alpha));
                rot.insert("beta".to_owned(), JsonValue::Number(r.rotation_rate_beta));
                rot.insert("gamma".to_owned(), JsonValue::Number(r.rotation_rate_gamma));

                let mut att = BTreeMap::new();
                att.insert("roll".to_owned(), JsonValue::Number(r.attitude_roll));
                att.insert("pitch".to_owned(), JsonValue::Number(r.attitude_pitch));
                att.insert("yaw".to_owned(), JsonValue::Number(r.attitude_yaw));

                let mut root = BTreeMap::new();
                root.insert("acceleration".to_owned(), JsonValue::Object(acc));
                root.insert("rotationRate".to_owned(), JsonValue::Object(rot));
                root.insert("attitude".to_owned(), JsonValue::Object(att));
                #[allow(clippy::cast_precision_loss)]
                root.insert("timestamp".to_owned(), JsonValue::Number(r.timestamp_ms as f64));
                Ok(JsonValue::Object(root).to_json_string())
            }
            other => Err(format!("Unsupported fyre.motion method '{other}'")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fyre_bridge::{FyreClientProfile, FyreHost, LocalVmlMockHost};

    #[test]
    fn motion_capability_invokes_through_crane_mock_host() {
        let cap = Arc::new(MotionCapability::default());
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
            .invoke_capability("fyre.motion", "requestCurrentMotion", "{}")
            .expect("invoke succeeded");
        let parsed = JsonValue::parse(&raw).expect("valid json");
        let az = parsed
            .get("acceleration")
            .and_then(|a| a.get("z"))
            .and_then(JsonValue::as_f64);
        assert_eq!(az, Some(-9.81));
    }
}
