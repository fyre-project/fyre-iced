//! `SafeAttributes` sanitization (`FYRE-ATTR-001`) and 13-attribute WAI-ARIA metadata
//! bridge (`SPEC.md` §5.3 & §10.4).

use std::collections::BTreeMap;

use fyre_bridge::{FyreDiagnostic, FyreNodeId, diag_codes};

/// Centralized safe attribute parsing and sanitization helper (`SPEC.md` §5.3).
pub struct SafeAttributes;

impl SafeAttributes {
    /// Parses a finite floating-point attribute (rejecting `NaN`, `±Infinity`, hex floats, and
    /// non-numeric strings with `FYRE-ATTR-001`).
    pub fn finite_f64(
        attrs: &BTreeMap<String, String>,
        key: &str,
        default: f64,
        node_id: FyreNodeId,
        diags: &mut Vec<FyreDiagnostic>,
    ) -> f64 {
        let Some(raw) = attrs.get(key) else {
            return default;
        };
        Self::parse_finite_f64(raw, key, default, node_id, diags)
    }

    pub fn parse_finite_f64(
        raw: &str,
        key: &str,
        default: f64,
        node_id: FyreNodeId,
        diags: &mut Vec<FyreDiagnostic>,
    ) -> f64 {
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        if trimmed.is_empty()
            || lower.starts_with("0x")
            || lower.starts_with("+0x")
            || lower.starts_with("-0x")
            || lower.contains("nan")
            || lower.contains("inf")
        {
            diags.push(
                FyreDiagnostic::warning(
                    diag_codes::ATTR_SANITIZED,
                    format!("Attribute '{key}' has non-finite or disallowed number '{raw}'; using {default}"),
                )
                .with_node(node_id),
            );
            return default;
        }
        match trimmed.parse::<f64>() {
            Ok(v) if v.is_finite() => v,
            _ => {
                diags.push(
                    FyreDiagnostic::warning(
                        diag_codes::ATTR_SANITIZED,
                        format!("Attribute '{key}' failed numeric parse ('{raw}'); using {default}"),
                    )
                    .with_node(node_id),
                );
                default
            }
        }
    }

    /// Parses a non-negative finite extent (`width`, `height`, `spacing`, `padding`, `cornerRadius`, `size`).
    pub fn non_negative_f32(
        attrs: &BTreeMap<String, String>,
        key: &str,
        default: f32,
        node_id: FyreNodeId,
        diags: &mut Vec<FyreDiagnostic>,
    ) -> f32 {
        let Some(raw) = attrs.get(key) else {
            return default;
        };
        let parsed = Self::parse_finite_f64(raw, key, f64::from(default), node_id, diags);
        if parsed < 0.0 {
            diags.push(
                FyreDiagnostic::warning(
                    diag_codes::ATTR_SANITIZED,
                    format!("Attribute '{key}' had negative extent {parsed}; clamping to 0.0"),
                )
                .with_node(node_id),
            );
            0.0
        } else {
            #[allow(clippy::cast_possible_truncation)]
            let v = parsed as f32;
            if v.is_finite() { v } else { default }
        }
    }

    /// Parses a closed numeric range from `in="min...max"` or `min`/`max` attributes,
    /// repairing inverted ranges (`min > max`) with `FYRE-ATTR-001`.
    pub fn closed_range(
        attrs: &BTreeMap<String, String>,
        default_min: f64,
        default_max: f64,
        node_id: FyreNodeId,
        diags: &mut Vec<FyreDiagnostic>,
    ) -> (f64, f64) {
        let (mut min_v, mut max_v) = if let Some(in_attr) = attrs.get("in") {
            let trimmed = in_attr.trim();
            if let Some((a, b)) = trimmed.split_once("...").or_else(|| trimmed.split_once("..=")) {
                (
                    Self::parse_finite_f64(a, "in(min)", default_min, node_id, diags),
                    Self::parse_finite_f64(b, "in(max)", default_max, node_id, diags),
                )
            } else {
                diags.push(
                    FyreDiagnostic::warning(
                        diag_codes::ATTR_SANITIZED,
                        format!("Invalid range attribute in=\"{in_attr}\"; using {default_min}...{default_max}"),
                    )
                    .with_node(node_id),
                );
                (default_min, default_max)
            }
        } else {
            (
                Self::finite_f64(attrs, "min", default_min, node_id, diags),
                Self::finite_f64(attrs, "max", default_max, node_id, diags),
            )
        };

        if min_v > max_v {
            diags.push(
                FyreDiagnostic::warning(
                    diag_codes::ATTR_SANITIZED,
                    format!("Inverted numeric range ({min_v} > {max_v}); normalizing to safe bounds"),
                )
                .with_node(node_id),
            );
            std::mem::swap(&mut min_v, &mut max_v);
        }
        if (max_v - min_v).abs() < f64::EPSILON {
            max_v = min_v + 1.0;
        }
        (min_v, max_v)
    }

    /// Sanitizes a URL attribute against safe schemes (`http`, `https`, optional `data:`, and
    /// relative bundled `/...` routes). Rejects `javascript:`, `vbscript:`, `file:`, control bytes,
    /// backslashes, and `..` path traversal (`FYRE-ATTR-001`).
    pub fn safe_url(
        raw: &str,
        key: &str,
        allow_data_scheme: bool,
        node_id: FyreNodeId,
        diags: &mut Vec<FyreDiagnostic>,
    ) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f || b == b'\\')
            || lower.contains("%00")
            || lower.contains("%5c")
        {
            diags.push(
                FyreDiagnostic::warning(
                    diag_codes::ATTR_SANITIZED,
                    format!("Rejected unsafe URL in '{key}' containing control byte or backslash"),
                )
                .with_node(node_id),
            );
            return None;
        }
        if trimmed.starts_with('/') && !trimmed.starts_with("//") {
            let path_only = trimmed.split(['?', '#']).next().unwrap_or("");
            if path_only.split('/').any(|s| s == ".." || s.eq_ignore_ascii_case("%2e%2e")) {
                diags.push(
                    FyreDiagnostic::warning(
                        diag_codes::ATTR_SANITIZED,
                        format!("Rejected path-traversal URL '{trimmed}' in '{key}'"),
                    )
                    .with_node(node_id),
                );
                return None;
            }
            return Some(trimmed.to_owned());
        }
        if let Some((scheme_raw, _)) = trimmed.split_once(':') {
            let scheme = scheme_raw.to_ascii_lowercase();
            let allowed = matches!(scheme.as_str(), "http" | "https")
                || (allow_data_scheme && scheme == "data");
            if !allowed {
                diags.push(
                    FyreDiagnostic::warning(
                        diag_codes::ATTR_SANITIZED,
                        format!("Rejected forbidden URL scheme '{scheme}:' in attribute '{key}'"),
                    )
                    .with_node(node_id),
                );
                return None;
            }
            if scheme != "data" {
                let path_part = trimmed
                    .split_once("://")
                    .map(|(_, rest)| rest.split_once('/').map_or("", |(_, p)| p))
                    .unwrap_or("");
                let path_only = path_part.split(['?', '#']).next().unwrap_or("");
                if path_only.split('/').any(|s| s == ".." || s.eq_ignore_ascii_case("%2e%2e")) {
                    diags.push(
                        FyreDiagnostic::warning(
                            diag_codes::ATTR_SANITIZED,
                            format!("Rejected path-traversal URL '{trimmed}' in '{key}'"),
                        )
                        .with_node(node_id),
                    );
                    return None;
                }
            }
            return Some(trimmed.to_owned());
        }
        diags.push(
            FyreDiagnostic::warning(
                diag_codes::ATTR_SANITIZED,
                format!("Rejected malformed URL '{trimmed}' in attribute '{key}'"),
            )
            .with_node(node_id),
        );
        None
    }

    /// Presence boolean (VML 2.0 §3.4): absent / `"false"` / `"0"` -> `false`;
    /// `""` / matching attribute name / `"true"` / `"1"` -> `true`.
    #[must_use]
    pub fn presence_bool(attrs: &BTreeMap<String, String>, key: &str) -> bool {
        let Some(raw) = attrs.get(key) else {
            return false;
        };
        let lower = raw.trim().to_ascii_lowercase();
        if lower == "false" || lower == "0" {
            return false;
        }
        lower.is_empty() || lower == "true" || lower == "1" || lower.eq_ignore_ascii_case(key)
    }

    /// Explicit-value boolean (`isOn`, `showsIndicators`, `isExpanded`, `aria-*`).
    #[must_use]
    pub fn explicit_bool(attrs: &BTreeMap<String, String>, key: &str, default: bool) -> bool {
        match attrs.get(key).map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("true") => true,
            Some("false") => false,
            _ => default,
        }
    }
}

/// All 13 mandatory WAI-ARIA attributes + `aria-live` (`SPEC.md` §10.4).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FyreAriaMetadata {
    pub role: Option<String>,
    pub label: Option<String>,
    pub description: Option<String>,
    pub hidden: bool,
    pub level: Option<u8>,
    pub checked: Option<String>,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
    pub disabled: Option<bool>,
    pub value_now: Option<f64>,
    pub value_min: Option<f64>,
    pub value_max: Option<f64>,
    pub value_text: Option<String>,
    pub live: Option<String>,
}

impl FyreAriaMetadata {
    /// Extracts all 13 standard WAI-ARIA attributes + `aria-live` from a node's attributes.
    pub fn from_attributes(
        attrs: &BTreeMap<String, String>,
        default_role: Option<&str>,
        node_id: FyreNodeId,
        diags: &mut Vec<FyreDiagnostic>,
    ) -> Self {
        let role = attrs
            .get("role")
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .or_else(|| default_role.filter(|r| !r.is_empty()).map(str::to_owned));

        let label = attrs.get("aria-label").cloned().filter(|s| !s.is_empty());
        let description = attrs
            .get("aria-description")
            .or_else(|| attrs.get("aria-hint"))
            .cloned()
            .filter(|s| !s.is_empty());
        let hidden = SafeAttributes::explicit_bool(attrs, "aria-hidden", false);
        let level = attrs
            .get("aria-level")
            .and_then(|v| v.trim().parse::<u8>().ok())
            .map(|lvl| lvl.clamp(1, 6));
        let checked = attrs
            .get("aria-checked")
            .map(|v| v.trim().to_ascii_lowercase())
            .filter(|v| matches!(v.as_str(), "true" | "false" | "mixed"));
        let selected = attrs.get("aria-selected").and_then(|v| parse_explicit_opt(v));
        let expanded = attrs.get("aria-expanded").and_then(|v| parse_explicit_opt(v));
        let disabled = attrs.get("aria-disabled").and_then(|v| parse_explicit_opt(v));
        let value_now = attrs
            .get("aria-valuenow")
            .map(|v| SafeAttributes::parse_finite_f64(v, "aria-valuenow", 0.0, node_id, diags));
        let value_min = attrs
            .get("aria-valuemin")
            .map(|v| SafeAttributes::parse_finite_f64(v, "aria-valuemin", 0.0, node_id, diags));
        let value_max = attrs
            .get("aria-valuemax")
            .map(|v| SafeAttributes::parse_finite_f64(v, "aria-valuemax", 100.0, node_id, diags));
        let value_text = attrs.get("aria-valuetext").cloned().filter(|s| !s.is_empty());

        let live = attrs
            .get("aria-live")
            .map(|v| v.trim().to_ascii_lowercase())
            .filter(|v| matches!(v.as_str(), "off" | "polite" | "assertive"))
            .or_else(|| match role.as_deref() {
                Some("alert") => Some("assertive".to_owned()),
                Some("status") => Some("polite".to_owned()),
                _ => None,
            });

        Self {
            role,
            label,
            description,
            hidden,
            level,
            checked,
            selected,
            expanded,
            disabled,
            value_now,
            value_min,
            value_max,
            value_text,
            live,
        }
    }
}

fn parse_explicit_opt(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}
