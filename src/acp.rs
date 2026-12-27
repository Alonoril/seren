//! Independent official `agy acp --stdio` client, phase-1 gate probe, and
//! Strategy-1 multi-account ACP proxy (zero internal directory dependencies).
mod engine;
mod engine_spawn;
mod engine_turn;
mod engine_types;
mod gate;
mod gate_cross;
mod protocol;
mod protocol_types;
mod recovery;
mod scheduler;
mod session_store;
mod stdio_server;
mod tracker;
mod transport;
mod transport_router;
mod verify;

pub use engine::AcpProxyEngine;
pub use engine_types::{
	AcpPromptError, AcpPromptFailureKind, AcpPromptResult, AcpProxyStatus, AcpSwitchReport,
};
pub use gate::{
	AcpGateProbe, CancelProbeReport, CapabilityReport, ControlProbeReport, FullGateReport,
	GeminiDirAuthProbe, OverlapQuotaReport, PermissionProbeReport,
};
pub use gate_cross::{CrossAccountGateReport, CrossSessionResult};
pub use protocol::{AcpClient, CancelHandle};
pub use protocol_types::{
	AcpLaunchOptions, AuthMethodSummary, InitializeInfo, PromptOutcome, RpcError,
	SessionAttachResult, reject_permission_result,
};
pub use recovery::{
	ACP_STATE_VERSION, AcpRecoveryEvent, AcpStateJournal, AcpStatePhase, PersistedSession,
	load_journal, save_journal, state_journal_path,
};
pub use scheduler::{AcpAutoSwitchConfig, CachedQuotaStatus, QuotaScheduler, SwitchReason};
pub use session_store::{HistoryTurn, LogicalSessionSummary, SessionStore};
pub use stdio_server::run_stdio_proxy;
pub use tracker::{QuotaErrorKind, TurnSideEffectTracker, classify_rpc_error, sanitize_diagnostic};
pub use transport::AcpTransport;
pub use verify::{
	ClosedSessionCheck, RoundtripSessionCheck, RoundtripVerifyReport, verify_roundtrip,
};
