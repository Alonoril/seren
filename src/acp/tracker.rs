use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Classified category of an ACP JSON-RPC error without storing sensitive details.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaErrorKind {
	None,
	QuotaExhausted,
	RateLimited,
	AuthRequired,
	SessionNotFound,
	PermissionDenied,
	Cancelled,
	Other,
}

impl QuotaErrorKind {
	pub fn is_quota_or_rate_limit(self) -> bool {
		matches!(self, Self::QuotaExhausted | Self::RateLimited)
	}
}

/// Classify an ACP JSON-RPC error code and message conservatively.
pub fn classify_rpc_error(code: i64, message: &str) -> QuotaErrorKind {
	let lower = message.to_lowercase();
	if lower.contains("authentication required")
		|| lower.contains("not signed in")
		|| lower.contains("unauthenticated")
		|| (code == -32000 && lower.contains("auth"))
	{
		QuotaErrorKind::AuthRequired
	} else if lower.contains("resource_exhausted")
		|| lower.contains("quota")
		|| lower.contains("exhausted")
		|| lower.contains("limit reached")
	{
		QuotaErrorKind::QuotaExhausted
	} else if lower.contains("rate limit") || lower.contains("429") || lower.contains("too many") {
		QuotaErrorKind::RateLimited
	} else if (lower.contains("not found") || lower.contains("no such"))
		&& (lower.contains("session") || lower.contains("conversation"))
	{
		QuotaErrorKind::SessionNotFound
	} else if lower.contains("permission denied") || lower.contains("access denied") {
		QuotaErrorKind::PermissionDenied
	} else if lower.contains("cancel") || lower.contains("aborted") {
		QuotaErrorKind::Cancelled
	} else {
		QuotaErrorKind::Other
	}
}

/// Strip email-like tokens and clamp length before putting diagnostics in reports.
pub fn sanitize_diagnostic(raw: &str) -> String {
	let cleaned: Vec<String> = raw
		.split_whitespace()
		.map(|tok| {
			if tok.contains('@') && tok.contains('.') {
				"<redacted-email>".to_owned()
			} else if tok.len() > 80 && tok.bytes().all(|b| b.is_ascii_graphic()) {
				"<redacted-token>".to_owned()
			} else {
				tok.to_owned()
			}
		})
		.collect();
	let joined = cleaned.join(" ");
	if joined.chars().count() <= 240 {
		joined
	} else {
		let prefix: String = joined.chars().take(237).collect();
		format!("{prefix}...")
	}
}

/// Conservative per-turn tracker: any tool call, permission request, or unknown
/// non-text update taints the turn and blocks automatic switch-and-replay.
#[derive(Debug, Clone, Default, Serialize)]
pub struct TurnSideEffectTracker {
	side_effect_observed: bool,
	permission_requests: usize,
	tool_updates: usize,
	unknown_updates: usize,
	reasons: BTreeSet<String>,
}

impl TurnSideEffectTracker {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn observe_update(&mut self, update: &Value) {
		let kind = update_kind(update);
		let has_tool_field = has_any_key(
			update,
			&[
				"toolCall",
				"tool_call",
				"toolCallId",
				"tool_call_id",
				"toolName",
				"tool_name",
				"toolInfo",
				"tool_info",
				"subagent",
				"subagent_info",
			],
		);
		if has_tool_field {
			self.tool_updates += 1;
			self.mark("tool_field");
		}
		match kind.as_str() {
			"tool_call" | "tool_call_update" => {
				self.tool_updates += 1;
				self.mark(&kind);
			}
			"agent_message_chunk"
			| "agent_thought_chunk"
			| "text_chunk"
			| "thought_chunk"
			| "user_message_chunk"
			| "plan"
			| "usage_update"
			| "available_commands_update"
			| "current_mode_update"
			| "session_info_update" => {}
			other => {
				self.unknown_updates += 1;
				self.mark(&format!("unknown_update:{other}"));
			}
		}
	}

	pub fn observe_permission_request(&mut self) {
		self.permission_requests += 1;
		self.mark("permission_request");
	}

	pub fn side_effect_observed(&self) -> bool {
		self.side_effect_observed
	}

	pub fn permission_requests(&self) -> usize {
		self.permission_requests
	}

	pub fn tool_updates(&self) -> usize {
		self.tool_updates
	}

	pub fn unknown_updates(&self) -> usize {
		self.unknown_updates
	}

	pub fn reasons(&self) -> &BTreeSet<String> {
		&self.reasons
	}

	/// Strictly allow automatic account switch + retry only for explicit quota
	/// or rate-limit errors when this turn observed zero tool, approval, or unknown steps.
	pub fn safe_to_auto_switch_retry(&self, error_kind: QuotaErrorKind) -> bool {
		error_kind.is_quota_or_rate_limit() && !self.side_effect_observed
	}

	fn mark(&mut self, reason: &str) {
		self.side_effect_observed = true;
		self.reasons.insert(sanitize_label(reason));
	}
}

pub fn update_kind(update: &Value) -> String {
	let raw = update
		.get("sessionUpdate")
		.or_else(|| update.get("session_update"))
		.or_else(|| update.get("type"))
		.and_then(Value::as_str)
		.unwrap_or("missing");
	sanitize_label(raw)
}

pub fn extract_text_delta(update: &Value) -> Option<&str> {
	let kind = update_kind(update);
	if !matches!(kind.as_str(), "agent_message_chunk" | "text_chunk") {
		return None;
	}
	update
		.get("content")
		.and_then(|c| c.get("text"))
		.and_then(Value::as_str)
		.or_else(|| update.get("delta").and_then(Value::as_str))
		.or_else(|| update.get("text").and_then(Value::as_str))
}

fn has_any_key(obj: &Value, keys: &[&str]) -> bool {
	keys.iter()
		.any(|key| obj.get(*key).is_some_and(|v| !v.is_null()))
}

fn sanitize_label(raw: &str) -> String {
	let out: String = raw
		.chars()
		.filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':'))
		.take(64)
		.collect();
	if out.is_empty() {
		"unknown".to_owned()
	} else {
		out
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn pure_text_quota_error_is_safe_but_tool_or_permission_blocks_retry() {
		let mut tracker = TurnSideEffectTracker::new();
		tracker.observe_update(&json!({
			"sessionUpdate": "agent_message_chunk",
			"content": { "type": "text", "text": "hello" }
		}));
		assert!(!tracker.side_effect_observed());
		assert!(tracker.safe_to_auto_switch_retry(QuotaErrorKind::QuotaExhausted));
		assert!(!tracker.safe_to_auto_switch_retry(QuotaErrorKind::Other));

		tracker.observe_update(&json!({
			"sessionUpdate": "tool_call",
			"toolCallId": "call_1"
		}));
		assert!(tracker.side_effect_observed());
		assert!(!tracker.safe_to_auto_switch_retry(QuotaErrorKind::QuotaExhausted));
	}

	#[test]
	fn permission_request_and_unknown_update_mark_side_effect() {
		let mut perm = TurnSideEffectTracker::new();
		perm.observe_permission_request();
		assert!(perm.side_effect_observed());
		assert_eq!(perm.permission_requests(), 1);
		assert!(!perm.safe_to_auto_switch_retry(QuotaErrorKind::RateLimited));

		let mut unknown = TurnSideEffectTracker::new();
		unknown.observe_update(&json!({ "sessionUpdate": "custom_side_effect" }));
		assert!(unknown.side_effect_observed());
		assert_eq!(unknown.unknown_updates(), 1);
	}

	#[test]
	fn error_classifier_and_sanitizer_redact_emails() {
		assert_eq!(
			classify_rpc_error(-32000, "Authentication required"),
			QuotaErrorKind::AuthRequired
		);
		assert_eq!(
			classify_rpc_error(-32001, "RESOURCE_EXHAUSTED: quota exceeded"),
			QuotaErrorKind::QuotaExhausted
		);
		assert_eq!(
			classify_rpc_error(-32004, "Session not found"),
			QuotaErrorKind::SessionNotFound
		);
		assert_eq!(
			sanitize_diagnostic("failed for user alice@example.com"),
			"failed for user <redacted-email>"
		);
	}
}
