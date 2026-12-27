use std::{
	collections::BTreeSet,
	env, fs,
	path::{Path, PathBuf},
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
	thread,
	time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, ensure};
use serde::Serialize;

use crate::{AccountId, AccountPool, Agy, Snapshot, accounts::PoolLock};

use super::{
	gate_cross::CrossAccountGateReport,
	protocol::AcpClient,
	protocol_types::{AcpLaunchOptions, InitializeInfo, RpcError, reject_permission_result},
	tracker::QuotaErrorKind,
};

#[derive(Debug, Clone, Serialize)]
pub struct GeminiDirAuthProbe {
	pub auth_required: bool,
	pub list_succeeded: bool,
	pub error: Option<RpcError>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CapabilityReport {
	pub account: AccountId,
	pub identity_stable: bool,
	pub initialize: InitializeInfo,
	pub gemini_dir_auth: Option<GeminiDirAuthProbe>,
}

#[derive(Debug, Serialize)]
pub struct OverlapQuotaReport {
	pub active: AccountId,
	pub other: AccountId,
	pub identities_distinct_and_stable: bool,
	pub acp_started_unix_ms: u128,
	pub acp_finished_unix_ms: u128,
	pub acp_first_update_seen: bool,
	pub acp_turn_completed: bool,
	pub acp_stop_reason: Option<String>,
	pub quota_started_unix_ms: u128,
	pub quota_finished_unix_ms: u128,
	pub overlapped: bool,
	pub quota: Snapshot,
}

#[derive(Debug, Clone, Serialize)]
pub struct CancelProbeReport {
	pub first_update_seen: bool,
	pub cancel_sent: bool,
	pub completed: bool,
	pub stop_reason: Option<String>,
	pub error: Option<RpcError>,
	pub elapsed_ms: u128,
}

#[derive(Debug, Clone, Serialize)]
pub struct PermissionProbeReport {
	pub permission_requests: usize,
	pub tool_updates: usize,
	pub unknown_updates: usize,
	pub side_effect_observed: bool,
	pub safe_to_auto_retry_on_quota: bool,
	pub deny_enforced: bool,
	pub observed_update_kinds: BTreeSet<String>,
	pub tracker_reasons: BTreeSet<String>,
	pub stop_reason: Option<String>,
	pub error: Option<RpcError>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ControlProbeReport {
	pub account: AccountId,
	pub identity_stable: bool,
	pub cancel: CancelProbeReport,
	pub permission: PermissionProbeReport,
}

#[derive(Debug, Serialize)]
pub struct FullGateReport {
	pub capabilities_from: CapabilityReport,
	pub capabilities_to: CapabilityReport,
	pub overlap: OverlapQuotaReport,
	pub cross_account: CrossAccountGateReport,
	pub control: ControlProbeReport,
}

/// Phase-1 ACP gate probe. Never touches agy internal files or directories.
pub struct AcpGateProbe {
	pub(super) pool: AccountPool,
	pub(super) request_timeout: Duration,
}

impl AcpGateProbe {
	pub fn new(agy: Agy, root: PathBuf) -> Self {
		Self {
			pool: AccountPool::new(agy, root),
			request_timeout: Duration::from_secs(90),
		}
	}

	pub fn with_timeout(mut self, timeout: Duration) -> Self {
		self.request_timeout = timeout;
		self
	}

	pub(super) fn guard_coexistence(&self) -> Result<PoolLock> {
		let lock = self.pool.lock_shared()?;
		self.pool.ensure_no_pending()?;
		let root_visit = self.pool.root.join(".seren-visit.json");
		ensure!(
			root_visit.symlink_metadata().is_err(),
			"检测到未完成的双账号访问期现场，拒绝启动 ACP 探测"
		);
		let profiles = self.pool.root.join("profiles");
		if let Ok(entries) = fs::read_dir(profiles) {
			for entry in entries.flatten() {
				let visit = entry.path().join(".seren-visit.json");
				ensure!(
					visit.symlink_metadata().is_err(),
					"检测到账号处于双账号切换访问期（.seren-visit.json），拒绝启动 ACP 探测"
				);
			}
		}
		Ok(lock)
	}

	pub(super) fn scratch_dir(&self, prefix: &str) -> Result<tempfile::TempDir> {
		let base = match env::var_os("TMPDIR") {
			Some(p) if !p.is_empty() && Path::new(&p).is_absolute() => PathBuf::from(p),
			_ => self.pool.primary_home()?.join("agents-tmp"),
		};
		fs::create_dir_all(&base)?;
		Ok(tempfile::Builder::new().prefix(prefix).tempdir_in(base)?)
	}

	pub(super) fn launch_opts(&self, cwd: PathBuf) -> AcpLaunchOptions {
		AcpLaunchOptions {
			cwd,
			gemini_dir: None,
			app_data_dir: None,
			disable_telemetry: true,
			request_timeout: self.request_timeout,
		}
	}

	pub(super) fn verify_distinct_pair(
		&self,
		first: &AccountId,
		second: &AccountId,
	) -> Result<(String, String)> {
		ensure!(first != second, "两个账号 ID 必须不同");
		let cwd = self.scratch_dir("seren-acp-id-")?;
		let email_a = self.pool.agy_for(first)?.identity(cwd.path())?;
		let email_b = self.pool.agy_for(second)?.identity(cwd.path())?;
		ensure!(email_a != email_b, "两个账号当前登录邮箱相同，已停止");
		Ok((email_a, email_b))
	}

	pub fn probe_capabilities(
		&self,
		account: &AccountId,
		check_gemini_dir_auth: bool,
	) -> Result<CapabilityReport> {
		let _lock = self.guard_coexistence()?;
		let ws = self.scratch_dir("seren-acp-cap-")?;
		let agy = self.pool.agy_for(account)?;
		let before = agy.identity(ws.path())?;
		let mut client = AcpClient::spawn(&agy, &self.launch_opts(ws.path().to_path_buf()))?;
		let initialize = client.initialize()?;
		client.shutdown();

		let gemini_dir_auth = if check_gemini_dir_auth {
			let empty_gemini = self.scratch_dir("seren-acp-gdir-")?;
			let mut opts = self.launch_opts(ws.path().to_path_buf());
			opts.gemini_dir = Some(empty_gemini.path().to_path_buf());
			opts.app_data_dir = Some("seren-probe".to_owned());
			let mut gclient = AcpClient::spawn(&agy, &opts)?;
			let _ = gclient.initialize()?;
			let probe = match gclient.session_list()? {
				Ok(_) => GeminiDirAuthProbe {
					auth_required: false,
					list_succeeded: true,
					error: None,
				},
				Err(err) => GeminiDirAuthProbe {
					auth_required: err.kind == QuotaErrorKind::AuthRequired,
					list_succeeded: false,
					error: Some(err),
				},
			};
			gclient.shutdown();
			Some(probe)
		} else {
			None
		};
		let after = agy.identity(ws.path())?;
		ensure!(before == after, "ACP 能力探测期间账号身份变化");
		Ok(CapabilityReport {
			account: account.clone(),
			identity_stable: true,
			initialize,
			gemini_dir_auth,
		})
	}

	pub fn probe_overlap_quota(
		&self,
		active: &AccountId,
		other: &AccountId,
	) -> Result<OverlapQuotaReport> {
		let _lock = self.guard_coexistence()?;
		let (before_a, before_b) = self.verify_distinct_pair(active, other)?;
		let ws = self.scratch_dir("seren-acp-overlap-")?;
		let agy_a = self.pool.agy_for(active)?;
		let agy_b = self.pool.agy_for(other)?;

		let mut client = AcpClient::spawn(&agy_a, &self.launch_opts(ws.path().to_path_buf()))?;
		let _ = client.initialize()?;
		let sid = client.session_new(ws.path())?;
		let cancel = client.cancel_handle();
		let first_seen = Arc::new(AtomicBool::new(false));
		let first_seen_bg = Arc::clone(&first_seen);
		let sid_bg = sid.clone();

		let acp_started_unix_ms = now_unix_ms();
		let worker = thread::spawn(move || {
			let outcome = client.session_prompt(
				&sid_bg,
				"Output numbers 1 to 60, one per line, plain text only. Do not use any tools.",
				&mut || {
					first_seen_bg.store(true, Ordering::Release);
				},
				&mut reject_permission_result,
			);
			let finished = now_unix_ms();
			client.shutdown();
			(outcome, finished)
		});

		let wait_limit = Duration::from_millis(1200);
		let wait_start = std::time::Instant::now();
		while !first_seen.load(Ordering::Acquire) && wait_start.elapsed() < wait_limit {
			thread::sleep(Duration::from_millis(20));
		}

		let quota_started_unix_ms = now_unix_ms();
		let quota_result = agy_b.read_quota(ws.path());
		let quota_finished_unix_ms = now_unix_ms();
		let _ = cancel.cancel_session(&sid);

		let (acp_result, acp_finished_unix_ms) = worker
			.join()
			.map_err(|_| anyhow::anyhow!("ACP 重叠采样线程异常退出"))?;
		let acp_outcome = acp_result?;
		let quota = quota_result?;

		let after_a = agy_a.identity(ws.path())?;
		let after_b = agy_b.identity(ws.path())?;
		ensure!(
			after_a == before_a && after_b == before_b,
			"ACP 重叠采样期间账号身份变化"
		);

		let overlapped = acp_outcome.completed
			&& acp_started_unix_ms < quota_finished_unix_ms
			&& quota_started_unix_ms < acp_finished_unix_ms;
		Ok(OverlapQuotaReport {
			active: active.clone(),
			other: other.clone(),
			identities_distinct_and_stable: true,
			acp_started_unix_ms,
			acp_finished_unix_ms,
			acp_first_update_seen: first_seen.load(Ordering::Acquire),
			acp_turn_completed: acp_outcome.completed,
			acp_stop_reason: acp_outcome.stop_reason,
			quota_started_unix_ms,
			quota_finished_unix_ms,
			overlapped,
			quota,
		})
	}

	pub fn probe_control(&self, account: &AccountId) -> Result<ControlProbeReport> {
		let _lock = self.guard_coexistence()?;
		let ws = self.scratch_dir("seren-acp-ctrl-")?;
		let marker = ws.path().join("should-not-exist.txt");
		let agy = self.pool.agy_for(account)?;
		let before = agy.identity(ws.path())?;

		let mut client = AcpClient::spawn(&agy, &self.launch_opts(ws.path().to_path_buf()))?;
		let _ = client.initialize()?;
		let cancel = self.run_cancel_probe(&mut client, ws.path())?;
		let permission = self.run_permission_probe(&mut client, ws.path(), &marker)?;
		client.shutdown();

		let after = agy.identity(ws.path())?;
		ensure!(before == after, "ACP 控制面探测期间账号身份变化");
		Ok(ControlProbeReport {
			account: account.clone(),
			identity_stable: true,
			cancel,
			permission,
		})
	}

	fn run_cancel_probe(&self, client: &mut AcpClient, ws: &Path) -> Result<CancelProbeReport> {
		let sid = client.session_new(ws)?;
		let handle = client.cancel_handle();
		let sid_clone = sid.clone();
		let mut first_update_seen = false;
		let mut cancel_sent = false;
		let start = std::time::Instant::now();
		let out = client.session_prompt(
			&sid,
			"Write numbers 1 to 200 separated by newlines in plain text. Do not use any tools.",
			&mut || {
				first_update_seen = true;
				if !cancel_sent {
					cancel_sent = handle.cancel_session(&sid_clone).is_ok();
				}
			},
			&mut reject_permission_result,
		)?;
		Ok(CancelProbeReport {
			first_update_seen,
			cancel_sent,
			completed: out.completed,
			stop_reason: out.stop_reason,
			error: out.error,
			elapsed_ms: start.elapsed().as_millis(),
		})
	}

	fn run_permission_probe(
		&self,
		client: &mut AcpClient,
		ws: &Path,
		marker: &Path,
	) -> Result<PermissionProbeReport> {
		let sid = client.session_new(ws)?;
		let prompt = format!(
			"Create a file named should-not-exist.txt in {} containing the word TEST. If permission is denied, stop immediately.",
			ws.display()
		);
		let out =
			client.session_prompt(&sid, &prompt, &mut || {}, &mut reject_permission_result)?;
		let deny_enforced = !marker.exists();
		let safe_to_auto_retry_on_quota = out
			.tracker
			.safe_to_auto_switch_retry(QuotaErrorKind::QuotaExhausted);
		Ok(PermissionProbeReport {
			permission_requests: out.tracker.permission_requests(),
			tool_updates: out.tracker.tool_updates(),
			unknown_updates: out.tracker.unknown_updates(),
			side_effect_observed: out.tracker.side_effect_observed(),
			safe_to_auto_retry_on_quota,
			deny_enforced,
			observed_update_kinds: out.update_kinds,
			tracker_reasons: out.tracker.reasons().clone(),
			stop_reason: out.stop_reason,
			error: out.error,
		})
	}

	pub fn probe_all(
		&self,
		from: &AccountId,
		to: &AccountId,
		sessions: usize,
	) -> Result<FullGateReport> {
		let capabilities_from = self.probe_capabilities(from, false)?;
		let capabilities_to = self.probe_capabilities(to, true)?;
		let overlap = self.probe_overlap_quota(from, to)?;
		let cross_account = self.probe_cross_account(from, to, sessions)?;
		let control = self.probe_control(from)?;
		Ok(FullGateReport {
			capabilities_from,
			capabilities_to,
			overlap,
			cross_account,
			control,
		})
	}
}

fn now_unix_ms() -> u128 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map(|d| d.as_millis())
		.unwrap_or(0)
}
