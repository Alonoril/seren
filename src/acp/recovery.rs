use std::{
	collections::BTreeMap,
	fs::{self, File, OpenOptions},
	io::Write,
	os::unix::fs::MetadataExt,
	path::{Path, PathBuf},
	time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{AccountId, AccountPool, accounts::PoolLock};

pub const ACP_STATE_VERSION: u8 = 1;
const ACP_STATE_FILE: &str = ".seren-acp-state.json";
const ACP_LOCK_FILE: &str = ".seren-acp.lock";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum AcpStatePhase {
	Ready,
	Switching { from: AccountId, to: AccountId },
	Recovering { source: AccountId },
}

/// Persisted logical session mapping without prompts, outputs, emails, or tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PersistedSession {
	pub logical_id: String,
	pub cwd: PathBuf,
	#[serde(default)]
	pub native_by_account: BTreeMap<AccountId, String>,
	#[serde(default)]
	pub closed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcpStateJournal {
	pub version: u8,
	pub active_account: AccountId,
	pub phase: AcpStatePhase,
	#[serde(default)]
	pub sessions: Vec<PersistedSession>,
	pub updated_at_unix: u64,
}

impl AcpStateJournal {
	pub fn new(
		active_account: AccountId,
		phase: AcpStatePhase,
		sessions: Vec<PersistedSession>,
	) -> Self {
		let updated_at_unix = SystemTime::now()
			.duration_since(UNIX_EPOCH)
			.map(|d| d.as_secs())
			.unwrap_or(0);
		Self {
			version: ACP_STATE_VERSION,
			active_account,
			phase,
			sessions,
			updated_at_unix,
		}
	}

	pub fn recovery_target(&self) -> Option<&AccountId> {
		match &self.phase {
			AcpStatePhase::Ready => None,
			AcpStatePhase::Switching { from, .. } => Some(from),
			AcpStatePhase::Recovering { source } => Some(source),
		}
	}
}

/// Progress events emitted during ACP rollback, crash restart, or journal recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AcpRecoveryEvent {
	Waiting {
		account: AccountId,
		retry_in: Duration,
	},
	ServiceReady {
		account: AccountId,
	},
	Recovered {
		account: AccountId,
		restored_sessions: usize,
	},
	CrashedAndRestarted {
		account: AccountId,
	},
}

pub(super) struct AcpLock {
	_file: File,
}

pub(super) fn lock_acp_exclusive(pool: &AccountPool) -> Result<AcpLock> {
	pool.ensure_root()?;
	let file = OpenOptions::new()
		.read(true)
		.write(true)
		.create(true)
		.truncate(false)
		.open(pool.root.join(ACP_LOCK_FILE))?;
	file.try_lock()
		.context("已有 seren acp 代理进程正在运行或锁定该账号池")?;
	Ok(AcpLock { _file: file })
}

/// Verify no `dual` or `account` switch/recovery is active before starting or switching ACP.
pub(super) fn guard_pool_coexistence(pool: &AccountPool) -> Result<PoolLock> {
	let lock = pool.lock_shared()?;
	pool.ensure_no_pending()?;
	let root_visit = pool.root.join(".seren-visit.json");
	ensure!(
		root_visit.symlink_metadata().is_err(),
		"检测到未完成的双账号访问期现场（.seren-visit.json），拒绝启动或切换 ACP"
	);
	let profiles = pool.root.join("profiles");
	if let Ok(entries) = fs::read_dir(profiles) {
		for entry in entries.flatten() {
			let visit = entry.path().join(".seren-visit.json");
			ensure!(
				visit.symlink_metadata().is_err(),
				"检测到账号处于双账号切换访问期（.seren-visit.json），拒绝启动或切换 ACP"
			);
		}
	}
	Ok(lock)
}

pub fn state_journal_path(root: &Path) -> PathBuf {
	root.join(ACP_STATE_FILE)
}

pub fn load_journal(root: &Path) -> Result<Option<AcpStateJournal>> {
	let path = state_journal_path(root);
	let meta = match path.symlink_metadata() {
		Ok(m) => m,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
		Err(e) => return Err(e.into()),
	};
	ensure!(
		meta.is_file() && meta.mode() & 0o077 == 0,
		"ACP 恢复日志类型或权限异常，已保留现场"
	);
	let raw = fs::read(&path)?;
	let journal: AcpStateJournal =
		serde_json::from_slice(&raw).context("ACP 恢复日志损坏，已保留现场")?;
	ensure!(
		journal.version == ACP_STATE_VERSION,
		"不支持的 ACP 恢复日志版本，已保留现场"
	);
	Ok(Some(journal))
}

pub fn save_journal(root: &Path, journal: &AcpStateJournal) -> Result<()> {
	let path = state_journal_path(root);
	if let Ok(meta) = path.symlink_metadata() {
		ensure!(meta.is_file(), "拒绝覆盖非普通文件 ACP 恢复日志");
	}
	let mut bytes = serde_json::to_vec_pretty(journal)?;
	bytes.push(b'\n');
	let mut tmp = NamedTempFile::new_in(root)?;
	tmp.write_all(&bytes)?;
	tmp.as_file().sync_all()?;
	tmp.persist(&path)?;
	File::open(root)?.sync_all()?;
	Ok(())
}
