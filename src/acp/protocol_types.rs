use std::{collections::BTreeSet, path::PathBuf, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::tracker::{
	QuotaErrorKind, TurnSideEffectTracker, classify_rpc_error, sanitize_diagnostic,
};

#[derive(Debug, Clone)]
pub struct AcpLaunchOptions {
	pub cwd: PathBuf,
	pub gemini_dir: Option<PathBuf>,
	pub app_data_dir: Option<String>,
	pub disable_telemetry: bool,
	pub request_timeout: Duration,
}

impl AcpLaunchOptions {
	pub fn new(cwd: PathBuf) -> Self {
		Self {
			cwd,
			gemini_dir: None,
			app_data_dir: None,
			disable_telemetry: true,
			request_timeout: Duration::from_secs(90),
		}
	}
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcError {
	pub code: i64,
	pub kind: QuotaErrorKind,
	pub message: String,
}

impl RpcError {
	pub(super) fn from_value(value: &Value) -> Self {
		let code = value.get("code").and_then(Value::as_i64).unwrap_or(-1);
		let raw_message = value
			.get("message")
			.and_then(Value::as_str)
			.unwrap_or("unknown rpc error");
		Self {
			code,
			kind: classify_rpc_error(code, raw_message),
			message: sanitize_diagnostic(raw_message),
		}
	}
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthMethodSummary {
	pub id: String,
	pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InitializeInfo {
	pub protocol_version: Option<u64>,
	pub agent_name: Option<String>,
	pub agent_version: Option<String>,
	pub load_session: bool,
	pub session_capabilities: Vec<String>,
	pub auth_methods: Vec<AuthMethodSummary>,
	pub antigravity_meta_keys: Vec<String>,
	pub declares_turn_usage: bool,
	pub declares_account_quota_rpc: bool,
}

impl InitializeInfo {
	pub(super) fn from_result(result: &Value) -> Self {
		let caps = result.get("agentCapabilities");
		let load_session = caps
			.and_then(|c| c.get("loadSession").or_else(|| c.get("load_session")))
			.and_then(Value::as_bool)
			.unwrap_or(false);
		let mut session_caps = BTreeSet::new();
		if let Some(obj) = caps
			.and_then(|c| {
				c.get("sessionCapabilities")
					.or_else(|| c.get("session_capabilities"))
			})
			.and_then(Value::as_object)
		{
			session_caps.extend(obj.keys().cloned());
		}
		let auth_methods = result
			.get("authMethods")
			.and_then(Value::as_array)
			.map(|arr| {
				arr.iter()
					.filter_map(|m| {
						Some(AuthMethodSummary {
							id: m.get("id")?.as_str()?.to_owned(),
							name: m
								.get("name")
								.and_then(Value::as_str)
								.unwrap_or("")
								.to_owned(),
						})
					})
					.collect()
			})
			.unwrap_or_default();
		let mut meta_keys = BTreeSet::new();
		if let Some(obj) = caps
			.and_then(|c| c.get("_meta"))
			.and_then(|m| m.get("antigravity"))
			.and_then(Value::as_object)
		{
			meta_keys.extend(obj.keys().cloned());
		}
		let declares_turn_usage = meta_keys.contains("turnUsage");
		let declares_account_quota_rpc = meta_keys.iter().any(|k| {
			let l = k.to_lowercase();
			l.contains("quota") || l == "accountusage" || l == "account_usage"
		}) || session_caps.iter().any(|k| {
			let l = k.to_lowercase();
			l.contains("quota") || l.contains("usage")
		});
		Self {
			protocol_version: result.get("protocolVersion").and_then(Value::as_u64),
			agent_name: result
				.get("agentInfo")
				.and_then(|i| i.get("name"))
				.and_then(Value::as_str)
				.map(ToOwned::to_owned),
			agent_version: result
				.get("agentInfo")
				.and_then(|i| i.get("version"))
				.and_then(Value::as_str)
				.map(ToOwned::to_owned),
			load_session,
			session_capabilities: session_caps.into_iter().collect(),
			auth_methods,
			antigravity_meta_keys: meta_keys.into_iter().collect(),
			declares_turn_usage,
			declares_account_quota_rpc,
		}
	}
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SessionAttachResult {
	Attached { replay_updates: usize },
	Failed { error: RpcError },
}

#[derive(Debug, Clone, Serialize)]
pub struct PromptOutcome {
	pub completed: bool,
	pub stop_reason: Option<String>,
	pub text: String,
	pub error: Option<RpcError>,
	pub update_count: usize,
	pub update_kinds: BTreeSet<String>,
	pub tracker: TurnSideEffectTracker,
	pub usage_present: bool,
}

/// Choose a reject option when offered, otherwise respond with cancelled.
pub fn reject_permission_result(params: &Value) -> Value {
	if let Some(options) = params.get("options").and_then(Value::as_array) {
		let found = options.iter().find(|opt| {
			let kind = opt
				.get("kind")
				.and_then(Value::as_str)
				.unwrap_or("")
				.to_lowercase();
			let id = opt
				.get("optionId")
				.or_else(|| opt.get("id"))
				.and_then(Value::as_str)
				.unwrap_or("")
				.to_lowercase();
			kind.contains("reject")
				|| id.contains("reject")
				|| id.contains("deny")
				|| id.contains("cancel")
		});
		if let Some(opt_id) = found
			.and_then(|opt| opt.get("optionId").or_else(|| opt.get("id")))
			.and_then(Value::as_str)
		{
			return json!({
				"outcome": { "outcome": "selected", "optionId": opt_id }
			});
		}
	}
	json!({ "outcome": { "outcome": "cancelled" } })
}
