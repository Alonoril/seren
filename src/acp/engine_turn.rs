use std::{collections::BTreeSet, sync::Arc, time::Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

use crate::AccountId;

use super::{
	engine::AcpProxyEngine,
	engine_spawn::{emit, ready_account_ids, spawn_with_retry},
	engine_types::{AcpPromptError, AcpPromptFailureKind, AcpPromptResult},
	protocol_types::{RpcError, SessionAttachResult},
	recovery::AcpRecoveryEvent,
	scheduler::SwitchReason,
	tracker::{QuotaErrorKind, sanitize_diagnostic},
	transport::AcpTransport,
};

impl AcpProxyEngine {
	/// Execute a turn on `logical_id`, applying proactive quota checks, conservative
	/// exhaustion failover, and crash auto-restart without replaying uncertain prompts.
	pub fn prompt_session(
		&self,
		logical_id: &str,
		user_prompt: &str,
		on_update: &mut dyn FnMut(&Value),
		on_permission: &mut dyn FnMut(&Value) -> Value,
	) -> std::result::Result<AcpPromptResult, Box<AcpPromptError>> {
		let mut attempted_accounts = BTreeSet::new();
		let mut switched_to: Option<AccountId> = None;
		let mut switch_reason: Option<SwitchReason> = None;

		loop {
			let (tp, account, native_id, effective_prompt, handoff_injected) = match self
				.prepare_turn(
					logical_id,
					user_prompt,
					&mut switched_to,
					&mut switch_reason,
				) {
				Ok(tuple) => tuple,
				Err(e) => {
					return Err(Box::new(AcpPromptError {
						kind: AcpPromptFailureKind::RpcError,
						account: self.active_account(),
						message: format!("{e:#}"),
						rpc_error: None,
						tracker: Default::default(),
					}));
				}
			};
			attempted_accounts.insert(account.clone());

			let prompt_res =
				tp.session_prompt(&native_id, &effective_prompt, on_update, on_permission);
			self.finish_in_flight();

			let outcome = match prompt_res {
				Ok(out) => out,
				Err(err) => {
					let msg = format!("{err:#}");
					if !tp.is_alive() {
						let _ = self.heal_crashed_active(&account);
						return Err(Box::new(AcpPromptError {
							kind: AcpPromptFailureKind::CrashedAndRestarted,
							account,
							message: format!(
								"底层 agy acp 意外退出，已尝试拉起新进程但未重发本轮消息：{}",
								sanitize_diagnostic(&msg)
							),
							rpc_error: None,
							tracker: Default::default(),
						}));
					}
					return Err(Box::new(AcpPromptError {
						kind: AcpPromptFailureKind::RpcError,
						account,
						message: sanitize_diagnostic(&msg),
						rpc_error: None,
						tracker: Default::default(),
					}));
				}
			};

			if outcome.completed {
				let had_side_effect = outcome.tracker.side_effect_observed();
				if let Ok(mut guard) = self.state.lock() {
					guard.sessions.record_turn(
						logical_id,
						account.clone(),
						user_prompt.to_owned(),
						outcome.text.clone(),
						had_side_effect,
					);
					let _ = self.persist_ready_locked(&guard);
				}
				return Ok(AcpPromptResult {
					logical_session_id: logical_id.to_owned(),
					account,
					native_session_id: native_id,
					stop_reason: outcome.stop_reason,
					text: outcome.text,
					update_count: outcome.update_count,
					tracker: outcome.tracker,
					switched_to,
					switch_reason,
					handoff_injected,
					usage_present: outcome.usage_present,
				});
			}

			let rpc_err = outcome.error.unwrap_or_else(|| RpcError {
				code: -1,
				kind: QuotaErrorKind::Other,
				message: "unknown prompt error".to_owned(),
			});
			if rpc_err.kind.is_quota_or_rate_limit() {
				if !outcome.tracker.safe_to_auto_switch_retry(rpc_err.kind) {
					let message = format!(
						"账号 {account} 额度耗尽，但本轮已观察到工具/审批/未知步骤，按安全策略暂停且不自动重放"
					);
					return Err(Box::new(AcpPromptError {
						kind: AcpPromptFailureKind::PausedAfterSideEffect,
						account,
						message,
						rpc_error: Some(rpc_err),
						tracker: outcome.tracker,
					}));
				}
				if let Some(next) = self.pick_exhaustion_target(&account, &attempted_accounts)
					&& self.switch_to(&next, SwitchReason::QuotaExhausted).is_ok()
				{
					switched_to = Some(next);
					switch_reason = Some(SwitchReason::QuotaExhausted);
					continue;
				}
				let message = format!("账号 {account} 额度耗尽且没有可切换的健康替代账号");
				return Err(Box::new(AcpPromptError {
					kind: AcpPromptFailureKind::ExhaustedNoAlternative,
					account,
					message,
					rpc_error: Some(rpc_err),
					tracker: outcome.tracker,
				}));
			}

			return Err(Box::new(AcpPromptError {
				kind: AcpPromptFailureKind::RpcError,
				account,
				message: format!("ACP 轮次失败（{}）: {}", rpc_err.code, rpc_err.message),
				rpc_error: Some(rpc_err),
				tracker: outcome.tracker,
			}));
		}
	}

	fn prepare_turn(
		&self,
		logical_id: &str,
		user_prompt: &str,
		switched_to: &mut Option<AccountId>,
		switch_reason: &mut Option<SwitchReason>,
	) -> Result<(Arc<AcpTransport>, AccountId, String, String, bool)> {
		let now = Instant::now();
		let ready = ready_account_ids(&self.pool).unwrap_or_default();
		let proactive_plan = {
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
			let current = guard.active_account.clone();
			guard
				.scheduler
				.plan_before_turn(&self.pool, &current, &ready, now)
		};
		if let Some((target, reason)) = proactive_plan
			&& self.switch_to(&target, reason).is_ok()
		{
			*switched_to = Some(target);
			*switch_reason = Some(reason);
		}

		let (tp, account, cwd, existing_native, already_attached) = {
			let (tp, account) = self.live_transport_or_heal()?;
			let guard = self
				.state
				.lock()
				.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
			ensure!(
				guard.sessions.contains(logical_id),
				"未找到逻辑会话 {logical_id}"
			);
			let cwd = guard.sessions.cwd(logical_id).context("缺少会话工作目录")?;
			let native = guard.sessions.native_id(logical_id, &account);
			let attached = guard.attached_on_pid.get(logical_id) == Some(&tp.pid());
			(tp, account, cwd, native, attached)
		};

		let tp_pid = tp.pid();
		let native_id = match existing_native {
			Some(id) if already_attached => id,
			Some(id) => match tp.session_attach("session/load", &id, &cwd) {
				Ok(SessionAttachResult::Attached { .. }) => id,
				_ => match tp.session_attach("session/resume", &id, &cwd) {
					Ok(SessionAttachResult::Attached { .. }) => id,
					_ => {
						if let Ok(mut guard) = self.state.lock() {
							guard.sessions.reset_single_sync(logical_id, &account);
						}
						tp.session_new(&cwd)?
					}
				},
			},
			None => tp.session_new(&cwd)?,
		};

		let mut guard = self
			.state
			.lock()
			.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
		while guard.draining || guard.active_account != account {
			if guard.active_account != account {
				bail!("准备发送期间活跃账号发生变化，请重试");
			}
			guard = self
				.turn_cv
				.wait(guard)
				.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
		}
		guard
			.sessions
			.bind_native(logical_id, account.clone(), native_id.clone());
		guard.attached_on_pid.insert(logical_id.to_owned(), tp_pid);
		let effective_prompt = guard.sessions.build_prompt_for_account(
			logical_id,
			&account,
			user_prompt,
			self.config.max_handoff_chars,
		);
		let handoff_injected = effective_prompt != user_prompt;
		guard.in_flight_turns += 1;
		let _ = self.persist_ready_locked(&guard);
		Ok((tp, account, native_id, effective_prompt, handoff_injected))
	}

	fn finish_in_flight(&self) {
		if let Ok(mut guard) = self.state.lock() {
			guard.in_flight_turns = guard.in_flight_turns.saturating_sub(1);
			if guard.in_flight_turns == 0 {
				self.turn_cv.notify_all();
			}
		}
	}

	fn pick_exhaustion_target(
		&self,
		current: &AccountId,
		attempted: &BTreeSet<AccountId>,
	) -> Option<AccountId> {
		let ready: Vec<AccountId> = ready_account_ids(&self.pool)
			.unwrap_or_default()
			.into_iter()
			.filter(|id| !attempted.contains(id))
			.collect();
		let mut guard = self.state.lock().ok()?;
		guard
			.scheduler
			.next_after_exhaustion(&self.pool, current, &ready, Instant::now())
	}

	pub(super) fn live_transport_or_heal(&self) -> Result<(Arc<AcpTransport>, AccountId)> {
		let (account, alive_tp) = {
			let guard = self
				.state
				.lock()
				.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
			let alive = guard.transport.as_ref().filter(|t| t.is_alive()).cloned();
			(guard.active_account.clone(), alive)
		};
		if let Some(tp) = alive_tp {
			return Ok((tp, account));
		}
		self.heal_crashed_active(&account)?;
		let guard = self
			.state
			.lock()
			.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
		let tp = guard.transport.clone().context("自动拉起 ACP 进程失败")?;
		Ok((tp, guard.active_account.clone()))
	}

	fn heal_crashed_active(&self, expected_account: &AccountId) -> Result<()> {
		let mut guard = self
			.state
			.lock()
			.map_err(|_| anyhow::anyhow!("ACP 状态锁已损坏"))?;
		if guard.active_account != *expected_account {
			return Ok(());
		}
		if guard.transport.as_ref().is_some_and(|t| t.is_alive()) {
			return Ok(());
		}
		let (tp, info) =
			spawn_with_retry(&self.pool, expected_account, &self.config, &self.notify)?;
		guard.transport = Some(Arc::new(tp));
		guard.initialize = info;
		guard.attached_on_pid.clear();
		emit(
			&self.notify,
			AcpRecoveryEvent::CrashedAndRestarted {
				account: expected_account.clone(),
			},
		);
		let _ = self.persist_ready_locked(&guard);
		Ok(())
	}
}
