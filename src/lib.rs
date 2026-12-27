//! Use an isolated test conversation to check native agy resume across Google sign-ins.
mod accounts;
mod acp;
mod agy;
mod dual;
mod models;
mod probe;
mod quota;
pub use accounts::{
	AccountHealth, AccountId, AccountIdentity, AccountModels, AccountOverview, AccountPool,
	AccountQuota, AccountRecoveryEvent, AccountRole, AccountSwitchReport, IdentityVisibility,
	MultiOverview, QueryOutcome, mask_email,
};
pub use acp::{
	ACP_STATE_VERSION, AcpAutoSwitchConfig, AcpClient, AcpGateProbe, AcpLaunchOptions,
	AcpPromptError, AcpPromptFailureKind, AcpPromptResult, AcpProxyEngine, AcpProxyStatus,
	AcpRecoveryEvent, AcpStateJournal, AcpStatePhase, AcpSwitchReport, AcpTransport,
	AuthMethodSummary, CachedQuotaStatus, CancelHandle, CancelProbeReport, CapabilityReport,
	ClosedSessionCheck, ControlProbeReport, CrossAccountGateReport, CrossSessionResult,
	FullGateReport, GeminiDirAuthProbe, HistoryTurn, InitializeInfo, LogicalSessionSummary,
	OverlapQuotaReport, PermissionProbeReport, PersistedSession, PromptOutcome, QuotaErrorKind,
	QuotaScheduler, RoundtripSessionCheck, RoundtripVerifyReport, RpcError, SessionAttachResult,
	SessionStore, SwitchReason, TurnSideEffectTracker, classify_rpc_error, load_journal,
	reject_permission_result, run_stdio_proxy, sanitize_diagnostic, save_journal,
	state_journal_path, verify_roundtrip,
};
pub use agy::Agy;
pub use dual::{
	DualProbe, HostWork, Overlap, PairStatus, Profile, QuotaSample, RecoveryEvent, SwitchReport,
};
pub use models::{ModelInfo, ModelSnapshot};
pub use probe::{Evidence, Probe, Receipt};
pub use quota::{QuotaGroup, Snapshot, Window};
