//! `SafeAttributes` sanitization (`FYRE-ATTR-001`) delegating URL policies to
//! [`fyre_bridge::sanitize_url`], plus the full 14-attribute WAI-ARIA metadata & live
//! [`FyreAccessibilityTree`] semantics bridge (`SPEC.md` §5.3 & §10.4).

use std::collections::BTreeMap;

use fyre_bridge::{
    FyreDiagnostic, FyreNodeId, UrlContext, diag_codes, sanitize_url, write_json_string,
};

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

    /// Sanitizes a URL attribute strictly via [`fyre_bridge::sanitize_url`] for `context`,
    /// recording `FYRE-ATTR-001` on rejection (`SPEC.md` §5.3).
    pub fn safe_url_for_context(
        raw: &str,
        key: &str,
        context: UrlContext,
        node_id: FyreNodeId,
        diags: &mut Vec<FyreDiagnostic>,
    ) -> Option<String> {
        match sanitize_url(raw, context) {
            Ok(clean) => Some(clean),
            Err(err) => {
                diags.push(
                    FyreDiagnostic::warning(
                        diag_codes::ATTR_SANITIZED,
                        format!("Rejected unsafe URL in attribute '{key}': {err}"),
                    )
                    .with_node(node_id),
                );
                None
            }
        }
    }

    /// Sanitizes a URL attribute using `UrlContext::Image` (when `allow_data_scheme == true`) or
    /// `UrlContext::Link` (when `false`), delegating to [`fyre_bridge::sanitize_url`].
    pub fn safe_url(
        raw: &str,
        key: &str,
        allow_data_scheme: bool,
        node_id: FyreNodeId,
        diags: &mut Vec<FyreDiagnostic>,
    ) -> Option<String> {
        let context = if allow_data_scheme { UrlContext::Image } else { UrlContext::Link };
        Self::safe_url_for_context(raw, key, context, node_id, diags)
    }

    /// Presence boolean (VML 2.1 §3.4): absent / `"false"` / `"0"` -> `false`;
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

/// All 14 standard WAI-ARIA attributes (`role` + 13 `aria-*`, `SPEC.md` §10.4):
///
/// 1. `role`
/// 2. `aria-label`
/// 3. `aria-description`
/// 4. `aria-hidden`
/// 5. `aria-level`
/// 6. `aria-checked`
/// 7. `aria-selected`
/// 8. `aria-expanded`
/// 9. `aria-disabled`
/// 10. `aria-valuenow`
/// 11. `aria-valuemin`
/// 12. `aria-valuemax`
/// 13. `aria-valuetext`
/// 14. `aria-live`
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
    /// Extracts all 14 standard WAI-ARIA attributes (`role` + 13 `aria-*`) from a node's attributes.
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

        let label = attrs.get("aria-label").cloned().filter(|s| !s.trim().is_empty());
        let description = attrs.get("aria-description").cloned().filter(|s| !s.trim().is_empty());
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
        let value_text = attrs.get("aria-valuetext").cloned().filter(|s| !s.trim().is_empty());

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

/// Resolved WAI-ARIA semantic entry recorded for a rendered node in [`FyreAccessibilityTree`].
#[derive(Debug, Clone, PartialEq)]
pub struct FyreAccessibilityNode {
    pub node_id: FyreNodeId,
    pub parent_id: Option<FyreNodeId>,
    pub tag: String,
    pub role: Option<String>,
    pub label: Option<String>,
    pub description: Option<String>,
    pub level: Option<u8>,
    pub checked: Option<String>,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
    pub disabled: bool,
    pub value_now: Option<f64>,
    pub value_min: Option<f64>,
    pub value_max: Option<f64>,
    pub value_text: Option<String>,
    pub live: Option<String>,
    pub text_value: Option<String>,
}

/// Live accessibility semantics tree produced alongside every Iced `render_tree` pass
/// (`SPEC.md` §10.4), capturing all 14 standard WAI-ARIA attributes, `aria-hidden` exclusion,
/// and `aria-live` polite/assertive announcements.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FyreAccessibilityTree {
    pub nodes: BTreeMap<FyreNodeId, FyreAccessibilityNode>,
    pub excluded_hidden_nodes: Vec<FyreNodeId>,
    pub live_announcements: Vec<(FyreNodeId, String, String)>,
}

impl FyreAccessibilityTree {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    #[must_use]
    pub fn get(&self, id: FyreNodeId) -> Option<&FyreAccessibilityNode> {
        self.nodes.get(&id)
    }

    #[must_use]
    pub fn is_excluded_hidden(&self, id: FyreNodeId) -> bool {
        self.excluded_hidden_nodes.contains(&id)
    }

    /// Returns all accessible nodes matching a given WAI-ARIA `role`.
    #[must_use]
    pub fn find_by_role(&self, role: &str) -> Vec<&FyreAccessibilityNode> {
        let target = role.trim().to_ascii_lowercase();
        self.nodes
            .values()
            .filter(|n| n.role.as_deref() == Some(target.as_str()))
            .collect()
    }

    /// Records a rendered accessible node and emits a live-region announcement when
    /// `aria-live` is `"polite"` or `"assertive"`.
    pub fn record(&mut self, entry: FyreAccessibilityNode) {
        if let Some(ref politeness) = entry.live
            && matches!(politeness.as_str(), "polite" | "assertive")
        {
            let message = entry
                .label
                .as_deref()
                .or(entry.text_value.as_deref())
                .unwrap_or("")
                .trim();
            if !message.is_empty() {
                self.live_announcements.push((
                    entry.node_id,
                    politeness.clone(),
                    message.to_owned(),
                ));
            }
        }
        self.nodes.insert(entry.node_id, entry);
    }

    /// Marks `node_id` as excluded from the accessibility tree due to `aria-hidden="true"`.
    pub fn record_hidden(&mut self, node_id: FyreNodeId) {
        if !self.excluded_hidden_nodes.contains(&node_id) {
            self.excluded_hidden_nodes.push(node_id);
        }
    }

    /// Serializes the accessibility tree into canonical JSON (for DevTools/inspection).
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\"nodeCount\":");
        out.push_str(&self.nodes.len().to_string());
        out.push_str(",\"excludedHiddenCount\":");
        out.push_str(&self.excluded_hidden_nodes.len().to_string());
        out.push_str(",\"nodes\":[");
        for (idx, n) in self.nodes.values().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            out.push_str("{\"nodeId\":");
            out.push_str(&n.node_id.0.to_string());
            out.push_str(",\"tag\":");
            write_json_string(&mut out, &n.tag);
            if let Some(ref role) = n.role {
                out.push_str(",\"role\":");
                write_json_string(&mut out, role);
            }
            if let Some(ref label) = n.label {
                out.push_str(",\"ariaLabel\":");
                write_json_string(&mut out, label);
            }
            if let Some(ref desc) = n.description {
                out.push_str(",\"ariaDescription\":");
                write_json_string(&mut out, desc);
            }
            if let Some(level) = n.level {
                out.push_str(&format!(",\"ariaLevel\":{level}"));
            }
            if let Some(ref checked) = n.checked {
                out.push_str(",\"ariaChecked\":");
                write_json_string(&mut out, checked);
            }
            if let Some(sel) = n.selected {
                out.push_str(&format!(",\"ariaSelected\":{sel}"));
            }
            if let Some(exp) = n.expanded {
                out.push_str(&format!(",\"ariaExpanded\":{exp}"));
            }
            out.push_str(&format!(",\"ariaDisabled\":{}", n.disabled));
            if let Some(v) = n.value_now {
                out.push_str(&format!(",\"ariaValueNow\":{v}"));
            }
            if let Some(v) = n.value_min {
                out.push_str(&format!(",\"ariaValueMin\":{v}"));
            }
            if let Some(v) = n.value_max {
                out.push_str(&format!(",\"ariaValueMax\":{v}"));
            }
            if let Some(ref vt) = n.value_text {
                out.push_str(",\"ariaValueText\":");
                write_json_string(&mut out, vt);
            }
            if let Some(ref live) = n.live {
                out.push_str(",\"ariaLive\":");
                write_json_string(&mut out, live);
            }
            out.push('}');
        }
        out.push_str("]}");
        out
    }
}

fn parse_explicit_opt(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}
