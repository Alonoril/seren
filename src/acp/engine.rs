use std::{
	collections::{BTreeMap, BTreeSet},
	path::{Path, PathBuf},
	sync::{Arc, Condvar, Mutex},
	time::Instant,
};

use anyhow::{Context, Result, bail, ensure};
use uuid::Uuid;

use crate::{AccountId, AccountPool, Agy, Snapshot};

use super::{
	engine_spawn::{
		RecoveryNotifier, emit, ready_account_ids, spawn_initialized, spawn_with_retry,
		verify_and_spawn,
	},
	engine_types::{AcpProxyStatus, AcpSwitchReport},
	protocol_types::InitializeInfo,
	recovery::{
		AcpLock, AcpRecoveryEvent, AcpStateJournal, AcpStatePhase, guard_pool_coexistence,
		load_journal, lock_acp_exclusive, save_journal,
	},
	scheduler::{AcpAutoSwitchConfig, QuotaScheduler, SwitchReason},
	session_store::{LogicalSessionSummary, SessionStore},
	transport::AcpTransport,
};

pub(super) struct RuntimeState {
	pub(super) active_account: AccountId,
	pub(super) transport: Option<Arc<AcpTransport>>,
	pub(super) initialize: InitializeInfo,
	pub(super) sessions: SessionStore,
	pub(super) attached_on_pid: BTreeMap<String, u32>,
	pub(super) scheduler: QuotaScheduler,
	pub(super) in_flight_turns: usize,
	pub(super) draining: bool,
	pub(super) failed_accounts: BTreeSet<AccountId>,
}

/// Strategy-1 multi-account ACP proxy engine.
/// Keeps stable external logical session IDs and zero internal agy directory dependencies.
pub struct AcpProxyEngine {
	pub(super) pool: AccountPool,
	pub(super) config: AcpAutoSwitchConfig,
	_acp_lock: AcpLock,
	pub(super) state: Mutex<RuntimeState>,
	pub(super) turn_cv: Condvar,
	pub(super) notify: RecoveryNotifier,
}

impl AcpProxyEngine {
	pub fn start<F>(
		agy: Agy,
		root: PathBuf,
		config: AcpAutoSwitchConfig,
		on_event: F,
	) -> Result<Self>
	where
		F: FnMut(AcpRecoveryEvent) + Send + 'static,
	{
		let pool = AccountPool::new(agy, root);
		let _acp_lock = lock_acp_exclusive(&pool)?;
		let _coexist = guard_pool_coexistence(&pool)?;
		let notify: RecoveryNotifier = Arc::new(Mutex::new(Box::new(on_event)));

		let journal = load_journal(&pool.root)?;
		let (active_account, transport, initialize, sessions) = match journal {
			Some(j) => {
				let mut store = SessionStore::from_persisted(&j.sessions);
				let target = j
					.recovery_target()
					.cloned()
					.unwrap_or_else(|| j.active_account.clone());
				let is_recovery = j.recovery_target().is_some();
				let (tp, info) = spawn_with_retry(&pool, &target, &config, &notify)?;
				if is_recovery {
					store.reset_account_sync(&target);
					emit(
						&notify,
						AcpRecoveryEvent::Recovered {
							account: target.clone(),
							restored_sessions: store.len(),
						},
					);
				}
				save_journal(
					&pool.root,
					&AcpStateJournal::new(
						target.clone(),
						AcpStatePhase::Ready,
						store.to_persisted(),
					),
				)?;
				(target, tp, info, store)
			}
			None => {
				let ready = ready_account_ids(&pool)?;
				let sched = QuotaScheduler::new(config.clone());
				let ordered = sched.ordered_candidates(&ready);
				let first = ordered
					.first()
					.cloned()
					.context("没有可用的已登录健康账号")?;
				let (tp, info) = spawn_initialized(&pool, &first, &config)?;
				let store = SessionStore::new();
				save_journal(
					&pool.root,
					&AcpStateJournal::new(first.clone(), AcpStatePhase::Ready, Vec::new()),
				)?;
				(first, tp, info, store)
			}
		};

		Ok(Self {
			pool,
			config: config.clone(),
			_acp_lock,
			state: Mutex::new(RuntimeState {
				active_account,
				transport: Some(Arc::new(transport)),
				initialize,
				sessions,
				attached_on_pid: BTreeMap::new(),
				scheduler: QuotaScheduler::new(config),
				in_flight_turns: 0,
				draining: false,
				failed_accounts: BTreeSet::new(),
			}),
			turn_cv: Condvar::new(),
			notify,
		})
	}

	/// Recover any pending `.seren-acp-state.json` transaction without starting a proxy loop.
	pub fn recover_pending<F>(
		agy: Agy,
		root: PathBuf,
		config: AcpAutoSwitchConfig,
		on_event: F,
	) -> Result<Option<AccountId>>
	where
		F: FnMut(AcpRecoveryEvent) + Send + 'static,
	{
		let pool = AccountPool::new(agy, root);
		let _acp_lock = lock_acp_exclusive(&pool)?;
		let _coexist = guard_pool_coexistence(&pool)?;
		let Some(journal) = load_journal(&pool.root)? else {
			return Ok(None);
		};
		let Some(target) = journal.recovery_target().cloned() else {
			return Ok(None);
		};
		let notify: RecoveryNotifier = Arc::new(Mutex::new(Box::new(on_event)));
		let (tp, _info) = spawn_with_retry(&pool, &target, &config, &notify)?;
		tp.shutdown();
		save_journal(
			&pool.root,
			&AcpStateJournal::new(target.clone(), AcpStatePhase::Ready, journal.sessions),
		)?;
		emit(
			&notify,
			AcpRecoveryEvent::Recovered {
				account: target.clone(),
				restored_sessions: 0,
			},
		);
		Ok(Some(target))
	}

	pub fn active_account(&self) -> AccountId {
		self.state
			.lock()
			.map(|s| s.active_account.clone())
			.unwrap_or_else(|_| AccountId::primary())
	}

	pub fn active_pid(&self) -> Option<u32> {
		self.state
			.lock()
			.ok()
			.and_then(|s| s.transport.as_ref().map(|t| t.pid()))
	}

	pub fn initialize_info(&self) -> Result<InitializeInfo> {
		let guard = self
			.state
			.lock()
			.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
		Ok(guard.initialize.clone())
	}

	pub fn status(&self) -> Result<AcpProxyStatus> {
		let now = Instant::now();
		let ready = ready_account_ids(&self.pool).unwrap_or_default();
		let guard = self
			.state
			.lock()
			.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
		let candidates = guard.scheduler.ordered_candidates(&ready);
		Ok(AcpProxyStatus {
			active_account: guard.active_account.clone(),
			active_pid: guard.transport.as_ref().map(|t| t.pid()),
			transport_alive: guard.transport.as_ref().is_some_and(|t| t.is_alive()),
			in_flight_turns: guard.in_flight_turns,
			draining: guard.draining,
			sessions: guard.sessions.list_summaries(),
			quotas: guard.scheduler.cached_statuses(&candidates, now),
		})
	}

	pub fn list_sessions(&self) -> Result<Vec<LogicalSessionSummary>> {
		let guard = self
			.state
			.lock()
			.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
		Ok(guard.sessions.list_summaries())
	}

	pub fn refresh_quota(&self, account: &AccountId) -> Result<Snapshot> {
		let mut guard = self
			.state
			.lock()
			.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
		guard
			.scheduler
			.snapshot_for(&self.pool, account)
			.with_context(|| format!("无法获取账号 {account} 额度快照"))
	}

	pub fn create_session(&self, cwd: &Path) -> Result<String> {
		ensure!(
			cwd.is_absolute() && cwd.is_dir(),
			"会话工作目录必须为存在的绝对路径"
		);
		let (tp, account) = self.live_transport_or_heal()?;
		let pid = tp.pid();
		let native_id = tp.session_new(cwd)?;
		let logical_id = Uuid::new_v4().to_string();
		let mut guard = self
			.state
			.lock()
			.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
		guard
			.sessions
			.register_created(logical_id.clone(), cwd.to_path_buf(), account, native_id);
		guard.attached_on_pid.insert(logical_id.clone(), pid);
		self.persist_ready_locked(&guard)?;
		Ok(logical_id)
	}

	pub fn load_session(&self, logical_id: &str, cwd: &Path) -> Result<()> {
		ensure!(!logical_id.is_empty(), "logical_id 不能为空");
		ensure!(
			cwd.is_absolute() && cwd.is_dir(),
			"会话工作目录必须为存在的绝对路径"
		);
		let mut guard = self
			.state
			.lock()
			.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
		guard.sessions.ensure_entry(logical_id, cwd);
		guard.sessions.mark_open(logical_id);
		self.persist_ready_locked(&guard)?;
		Ok(())
	}

	pub fn close_session(&self, logical_id: &str) -> Result<()> {
		let (tp, native) = {
			let mut guard = self
				.state
				.lock()
				.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
			ensure!(
				guard.sessions.contains(logical_id),
				"未找到逻辑会话 {logical_id}"
			);
			guard.sessions.mark_closed(logical_id);
			let active = guard.active_account.clone();
			let native = guard.sessions.native_id(logical_id, &active);
			self.persist_ready_locked(&guard)?;
			(guard.transport.clone(), native)
		};
		if let (Some(tp), Some(native_id)) = (tp, native)
			&& tp.is_alive()
		{
			let _ = tp.session_close(&native_id);
		}
		Ok(())
	}

	pub fn cancel_session(&self, logical_id: &str) -> Result<()> {
		let (tp, native_id) = {
			let guard = self
				.state
				.lock()
				.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
			let tp = guard.transport.clone().context("当前没有活跃 ACP 进程")?;
			let active = guard.active_account.clone();
			let native = guard
				.sessions
				.native_id(logical_id, &active)
				.with_context(|| format!("逻辑会话 {logical_id} 在当前账号 {active} 尚未绑定"))?;
			(tp, native)
		};
		tp.session_cancel(&native_id)
	}

	/// Drain all in-flight turns, switch globally to `target`, and roll back on failure.
	pub fn switch_to(&self, target: &AccountId, reason: SwitchReason) -> Result<AcpSwitchReport> {
		let _coexist = guard_pool_coexistence(&self.pool)?;
		let mut guard = self
			.state
			.lock()
			.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
		while guard.draining {
			guard = self
				.turn_cv
				.wait(guard)
				.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
		}
		guard.draining = true;
		while guard.in_flight_turns > 0 {
			guard = self
				.turn_cv
				.wait(guard)
				.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
		}
		let result = self.switch_locked(&mut guard, target, reason);
		guard.draining = false;
		self.turn_cv.notify_all();
		result
	}

	fn switch_locked(
		&self,
		guard: &mut RuntimeState,
		target: &AccountId,
		reason: SwitchReason,
	) -> Result<AcpSwitchReport> {
		let from = guard.active_account.clone();
		if from == *target && guard.transport.as_ref().is_some_and(|t| t.is_alive()) {
			return Ok(AcpSwitchReport {
				from,
				to: target.clone(),
				reason,
				active_pid: guard.transport.as_ref().map(|t| t.pid()).unwrap_or(0),
				known_sessions: guard.sessions.len(),
			});
		}

		let persisted = guard.sessions.to_persisted();
		save_journal(
			&self.pool.root,
			&AcpStateJournal::new(
				from.clone(),
				AcpStatePhase::Switching {
					from: from.clone(),
					to: target.clone(),
				},
				persisted.clone(),
			),
		)?;

		if let Some(old_tp) = guard.transport.take() {
			old_tp.shutdown();
		}

		match verify_and_spawn(&self.pool, target, &self.config) {
			Ok((new_tp, new_info)) => {
				let pid = new_tp.pid();
				guard.active_account = target.clone();
				guard.transport = Some(Arc::new(new_tp));
				guard.initialize = new_info;
				guard.attached_on_pid.clear();
				guard.failed_accounts.remove(target);
				let _ = self.persist_ready_locked(guard);
				Ok(AcpSwitchReport {
					from,
					to: target.clone(),
					reason,
					active_pid: pid,
					known_sessions: guard.sessions.len(),
				})
			}
			Err(switch_err) => {
				save_journal(
					&self.pool.root,
					&AcpStateJournal::new(
						from.clone(),
						AcpStatePhase::Recovering {
							source: from.clone(),
						},
						persisted,
					),
				)?;
				match spawn_with_retry(&self.pool, &from, &self.config, &self.notify) {
					Ok((rb_tp, rb_info)) => {
						guard.active_account = from.clone();
						guard.transport = Some(Arc::new(rb_tp));
						guard.initialize = rb_info;
						guard.attached_on_pid.clear();
						let _ = self.persist_ready_locked(guard);
						bail!("切换至 {target} 失败，已回滚并恢复原账号 {from}：{switch_err:#}")
					}
					Err(rb_err) => bail!(
						"切换至 {target} 失败：{switch_err:#}；原账号 {from} 回滚未确认：{rb_err:#}"
					),
				}
			}
		}
	}

	pub(super) fn persist_ready_locked(&self, guard: &RuntimeState) -> Result<()> {
		save_journal(
			&self.pool.root,
			&AcpStateJournal::new(
				guard.active_account.clone(),
				AcpStatePhase::Ready,
				guard.sessions.to_persisted(),
			),
		)
	}

	pub fn shutdown(&self) {
		if let Ok(mut guard) = self.state.lock()
			&& let Some(tp) = guard.transport.take()
		{
			tp.shutdown();
		}
	}
}

impl Drop for AcpProxyEngine {
	fn drop(&mut self) {
		self.shutdown();
	}
}
