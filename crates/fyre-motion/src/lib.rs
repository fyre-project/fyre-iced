//! Layer 3 opt-in privacy-isolated motion-sensor capability module (`fyre.motion`).
//!
//! NEVER linked by `fyre-bridge`, `fyre-iced`, `fyre-showcase-kit`, `fyre-showcase-app`, or
//! `fyre_starter` (`SPEC.md` §8.2 & §8.4).
//!
//! Security & honesty guarantee: when no IMU sensor backend is attached, `requestCurrentMotion`
//! honestly returns `{"error":"unavailable"}` (or `{"error":"permission_denied"}`) and NEVER
//! fabricates synthetic readings. All numeric fields are validated strictly finite.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use fyre_bridge::{FyreCapabilityProvider, JsonValue, capability_ids};

/// Motion sensor reading matching `SPEC.md` §8.2 and `fyre-tck/fixtures/capabilities/schemas.json`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionReading {
    pub acceleration_x: f64,
    pub acceleration_y: f64,
    pub acceleration_z: f64,
    pub rotation_rate_alpha: f64,
    pub rotation_rate_beta: f64,
    pub rotation_rate_gamma: f64,
    pub attitude_roll: Option<f64>,
    pub attitude_pitch: Option<f64>,
    pub attitude_yaw: Option<f64>,
    pub timestamp_ms: u64,
}

impl MotionReading {
    /// Rejects any non-finite (`NaN`, `+Inf`, `-Inf`) sensor values before JSON serialization.
    pub fn validate(&self) -> Result<(), String> {
        for (name, v) in [
            ("acceleration.x", self.acceleration_x),
            ("acceleration.y", self.acceleration_y),
            ("acceleration.z", self.acceleration_z),
            ("rotationRate.alpha", self.rotation_rate_alpha),
            ("rotationRate.beta", self.rotation_rate_beta),
            ("rotationRate.gamma", self.rotation_rate_gamma),
        ] {
            if !v.is_finite() {
                return Err(format!("Non-finite motion reading '{name}': {v}"));
            }
        }
        for (name, opt) in [
            ("attitude.roll", self.attitude_roll),
            ("attitude.pitch", self.attitude_pitch),
            ("attitude.yaw", self.attitude_yaw),
        ] {
            if let Some(v) = opt
                && !v.is_finite()
            {
                return Err(format!("Non-finite motion reading '{name}': {v}"));
            }
        }
        Ok(())
    }
}

/// Structured error outcome from an OS motion backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionError {
    Unavailable,
    PermissionDenied,
}

impl MotionError {
    #[must_use]
    pub const fn as_code(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::PermissionDenied => "permission_denied",
        }
    }
}

/// Pluggable OS motion sensor backend (e.g., iio-sensor-proxy on Linux/COSMIC).
pub type MotionBackend = Arc<dyn Fn() -> Result<MotionReading, MotionError> + Send + Sync>;

/// Privacy-isolated opt-in `fyre.motion` capability provider.
pub struct MotionCapability {
    backend: RwLock<Option<MotionBackend>>,
    permission_denied: RwLock<bool>,
}

impl Default for MotionCapability {
    fn default() -> Self {
        Self::new()
    }
}

impl MotionCapability {
    /// Creates an honest unconfigured motion capability returning `{"error":"unavailable"}`
    /// until an IMU sensor backend is attached via [`Self::set_backend`].
    #[must_use]
    pub fn new() -> Self {
        Self { backend: RwLock::new(None), permission_denied: RwLock::new(false) }
    }

    pub fn set_backend(&self, backend: Option<MotionBackend>) {
        if let Ok(mut g) = self.backend.write() {
            *g = backend;
        }
    }

    pub fn set_permission_denied(&self, denied: bool) {
        if let Ok(mut g) = self.permission_denied.write() {
            *g = denied;
        }
    }

    pub fn current_motion(&self) -> Result<MotionReading, MotionError> {
        if self.permission_denied.read().is_ok_and(|g| *g) {
            return Err(MotionError::PermissionDenied);
        }
        if let Ok(guard) = self.backend.read()
            && let Some(ref f) = *guard
        {
            return f();
        }
        Err(MotionError::Unavailable)
    }
}

impl FyreCapabilityProvider for MotionCapability {
    fn capability_id(&self) -> &'static str {
        capability_ids::MOTION
    }

    fn invoke(&self, method: &str, _payload_json: &str) -> Result<String, String> {
        match method {
            "requestCurrentMotion" => match self.current_motion() {
                Ok(mut r) => {
                    r.validate()?;
                    if r.timestamp_ms == 0 {
                        r.timestamp_ms = now_epoch_ms();
                    }
                    let mut acc = BTreeMap::new();
                    acc.insert("x".to_owned(), JsonValue::Number(r.acceleration_x));
                    acc.insert("y".to_owned(), JsonValue::Number(r.acceleration_y));
                    acc.insert("z".to_owned(), JsonValue::Number(r.acceleration_z));

                    let mut rot = BTreeMap::new();
                    rot.insert("alpha".to_owned(), JsonValue::Number(r.rotation_rate_alpha));
                    rot.insert("beta".to_owned(), JsonValue::Number(r.rotation_rate_beta));
                    rot.insert("gamma".to_owned(), JsonValue::Number(r.rotation_rate_gamma));

                    let mut root = BTreeMap::new();
                    root.insert("acceleration".to_owned(), JsonValue::Object(acc));
                    root.insert("rotationRate".to_owned(), JsonValue::Object(rot));
                    if let (Some(roll), Some(pitch), Some(yaw)) =
                        (r.attitude_roll, r.attitude_pitch, r.attitude_yaw)
                    {
                        let mut att = BTreeMap::new();
                        att.insert("roll".to_owned(), JsonValue::Number(roll));
                        att.insert("pitch".to_owned(), JsonValue::Number(pitch));
                        att.insert("yaw".to_owned(), JsonValue::Number(yaw));
                        root.insert("attitude".to_owned(), JsonValue::Object(att));
                    }
                    #[allow(clippy::cast_precision_loss)]
                    root.insert("timestamp".to_owned(), JsonValue::Number(r.timestamp_ms as f64));
                    Ok(JsonValue::Object(root).to_json_string())
                }
                Err(err) => Ok(format!("{{\"error\":\"{}\"}}", err.as_code())),
            },
            other => Err(format!("Unsupported fyre.motion method '{other}'")),
        }
    }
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
    fn motion_defaults_to_honest_unavailable_without_imu_backend() {
        let cap = MotionCapability::new();
        let raw = cap.invoke("requestCurrentMotion", "{}").expect("invoke");
        let parsed = JsonValue::parse(&raw).expect("json");
        assert_eq!(parsed.get("error").and_then(JsonValue::as_str), Some("unavailable"));
        assert!(parsed.get("acceleration").is_none());
    }

    #[test]
    fn motion_capability_invokes_through_crane_mock_host_and_rejects_non_finite() {
        let cap = Arc::new(MotionCapability::new());
        cap.set_backend(Some(Arc::new(|| {
            Ok(MotionReading {
                acceleration_x: 0.1,
                acceleration_y: -0.2,
                acceleration_z: -9.81,
                rotation_rate_alpha: 0.01,
                rotation_rate_beta: 0.02,
                rotation_rate_gamma: 0.03,
                attitude_roll: Some(0.0),
                attitude_pitch: Some(0.0),
                attitude_yaw: Some(0.0),
                timestamp_ms: 1_700_000_000_000,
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
            .invoke_capability("fyre.motion", "requestCurrentMotion", "{}")
            .expect("invoke succeeded");
        let parsed = JsonValue::parse(&raw).expect("valid json");
        assert_eq!(
            parsed
                .get("acceleration")
                .and_then(|a| a.get("z"))
                .and_then(JsonValue::as_f64),
            Some(-9.81)
        );
        assert_eq!(
            parsed
                .get("rotationRate")
                .and_then(|r| r.get("gamma"))
                .and_then(JsonValue::as_f64),
            Some(0.03)
        );
        assert_eq!(
            parsed.get("timestamp").and_then(JsonValue::as_u64),
            Some(1_700_000_000_000)
        );

        // Non-finite floats MUST be rejected.
        cap.set_backend(Some(Arc::new(|| {
            Ok(MotionReading {
                acceleration_x: f64::INFINITY,
                acceleration_y: 0.0,
                acceleration_z: 0.0,
                rotation_rate_alpha: 0.0,
                rotation_rate_beta: 0.0,
                rotation_rate_gamma: 0.0,
                attitude_roll: None,
                attitude_pitch: None,
                attitude_yaw: None,
                timestamp_ms: 1,
            })
        })));
        assert!(cap.invoke("requestCurrentMotion", "{}").is_err());
    }
}
