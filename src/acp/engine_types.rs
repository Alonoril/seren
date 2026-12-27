use serde::Serialize;

use crate::AccountId;

use super::{
	protocol_types::RpcError,
	scheduler::{CachedQuotaStatus, SwitchReason},
	session_store::LogicalSessionSummary,
	tracker::TurnSideEffectTracker,
};

#[derive(Debug, Clone, Serialize)]
pub struct AcpSwitchReport {
	pub from: AccountId,
	pub to: AccountId,
	pub reason: SwitchReason,
	pub active_pid: u32,
	pub known_sessions: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct AcpProxyStatus {
	pub active_account: AccountId,
	pub active_pid: Option<u32>,
	pub transport_alive: bool,
	pub in_flight_turns: usize,
	pub draining: bool,
	pub sessions: Vec<LogicalSessionSummary>,
	pub quotas: Vec<CachedQuotaStatus>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AcpPromptResult {
	pub logical_session_id: String,
	pub account: AccountId,
	pub native_session_id: String,
	pub stop_reason: Option<String>,
	pub text: String,
	pub update_count: usize,
	pub tracker: TurnSideEffectTracker,
	pub switched_to: Option<AccountId>,
	pub switch_reason: Option<SwitchReason>,
	pub handoff_injected: bool,
	pub usage_present: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AcpPromptFailureKind {
	PausedAfterSideEffect,
	CrashedAndRestarted,
	RpcError,
	ExhaustedNoAlternative,
}

#[derive(Debug, Clone, Serialize)]
pub struct AcpPromptError {
	pub kind: AcpPromptFailureKind,
	pub account: AccountId,
	pub message: String,
	pub rpc_error: Option<RpcError>,
	pub tracker: TurnSideEffectTracker,
}

impl std::fmt::Display for AcpPromptError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		write!(f, "{}", self.message)
	}
}

impl std::error::Error for AcpPromptError {}
