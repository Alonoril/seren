use std::{
	fs,
	os::unix::fs::MetadataExt,
	thread,
	time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

use super::{AccountId, AccountPool, MultiChange, handoff};
use crate::{DualProbe, RecoveryEvent};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub enum AccountRecoveryEvent {
	ServiceReady {
		account: AccountId,
		server_pid: u32,
	},
	Waiting {
		account: AccountId,
		retry_in: Duration,
	},
	Reconnected {
		account: AccountId,
		server_pid: u32,
		terminals: usize,
	},
	Verified {
		account: AccountId,
		server_pid: u32,
		sessions: usize,
	},
}

impl From<RecoveryEvent> for AccountRecoveryEvent {
	fn from(ev: RecoveryEvent) -> Self {
		match ev {
			RecoveryEvent::ServiceReady {
				profile,
				server_pid,
			} => Self::ServiceReady {
				account: AccountId::new(profile.name()).unwrap_or_else(|_| AccountId::primary()),
				server_pid,
			},
			RecoveryEvent::Waiting { profile, retry_in } => Self::Waiting {
				account: AccountId::new(profile.name()).unwrap_or_else(|_| AccountId::primary()),
				retry_in,
			},
			RecoveryEvent::Reconnected {
				profile,
				server_pid,
				terminals,
			} => Self::Reconnected {
				account: AccountId::new(profile.name()).unwrap_or_else(|_| AccountId::primary()),
				server_pid,
				terminals,
			},
			RecoveryEvent::Verified {
				profile,
				server_pid,
				sessions,
			} => Self::Verified {
				account: AccountId::new(profile.name()).unwrap_or_else(|_| AccountId::primary()),
				server_pid,
				sessions,
			},
		}
	}
}

impl AccountPool {
	pub fn recover_pending(
		&self,
		retry_for: Option<Duration>,
		mut notify: impl FnMut(AccountRecoveryEvent),
	) -> Result<Option<AccountId>> {
		let _lock = self.lock_exclusive()?;
		self.resume_locked(retry_for, &mut notify)
	}

	pub(super) fn resume_locked(
		&self,
		retry_for: Option<Duration>,
		notify: &mut impl FnMut(AccountRecoveryEvent),
	) -> Result<Option<AccountId>> {
		let v3_path = self.pending_path();
		match v3_path.symlink_metadata() {
			Ok(meta) => {
				ensure!(
					meta.is_file() && meta.mode() & 0o077 == 0,
					"恢复日志类型或权限异常"
				);
				let raw = fs::read(&v3_path)?;
				return handoff::PendingV3::resume(self, raw, retry_for, notify).map(Some);
			}
			Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
			Err(e) => return Err(e.into()),
		}
		let legacy_b = self.legacy_b_dir();
		if legacy_b.is_dir() && !legacy_b.is_symlink() {
			let probe = DualProbe::new(self.agy.clone(), legacy_b);
			if probe.has_pending() {
				let mut bridge = |ev: RecoveryEvent| notify(ev.into());
				let recovered = probe
					.recover_legacy_locked(retry_for, &mut bridge)
					.context("接管旧版恢复日志失败，已保留现场")?;
				if let Some(p) = recovered {
					return Ok(Some(AccountId::new(p.name())?));
				}
			}
		}
		Ok(None)
	}
}

impl MultiChange<'_> {
	fn verify_origin(&self, journal_bytes: &[u8]) -> Result<()> {
		self.check_previous(journal_bytes)?;
		ensure!(
			self.route.origin(&self.from, &self.clients.sessions)? == self.origin,
			"来源服务目录、访问期或会话文件变化"
		);
		self.clients.originals_alive()?;
		if !self.to.is_primary() {
			ensure!(
				self.status(&self.to)?.is_none(),
				"目标服务已被外部启动，停止恢复"
			);
		}
		Ok(())
	}

	pub(super) fn recover(
		&self,
		journal_bytes: &[u8],
		retry_for: Option<Duration>,
		notify: &mut impl FnMut(AccountRecoveryEvent),
	) -> Result<()> {
		let mut delay = Duration::from_secs(1);
		let mut since = None;
		loop {
			self.verify_origin(journal_bytes)?;
			if self.status(&self.from)?.is_some() {
				break;
			}
			self.verify_pair_emails()?;
			self.verify_origin(journal_bytes)?;
			if self.status(&self.from)?.is_some() {
				break;
			}
			if let (Some(start), Some(limit)) = (since, retry_for) {
				ensure!(
					Instant::now().duration_since(start) < limit,
					"原服务启动重试超时，已保留现场"
				);
			}
			let attempt = self.control(&self.from, "start");
			if self.status(&self.from)?.is_some() {
				break;
			}
			let start = *since.get_or_insert_with(Instant::now);
			let wait = retry_for.map_or(delay, |limit| {
				limit.saturating_sub(start.elapsed()).min(delay)
			});
			if wait.is_zero() {
				return attempt
					.context("原服务启动重试超时，已保留现场")
					.and_then(|_| bail!("原服务未运行，已保留现场"));
			}
			notify(AccountRecoveryEvent::Waiting {
				account: self.from.clone(),
				retry_in: wait,
			});
			thread::sleep(wait);
			delay = (delay * 2).min(Duration::from_secs(10));
		}
		self.wait_for_clients(journal_bytes, notify)
	}

	fn wait_for_clients(
		&self,
		journal_bytes: &[u8],
		notify: &mut impl FnMut(AccountRecoveryEvent),
	) -> Result<()> {
		let account = self.from.clone();
		let start = Instant::now();
		let mut ready = false;
		let mut connected = None;
		let mut pid = None;
		loop {
			let live = self.status(&account)?.context("来源服务启动后已退出")?;
			let server_pid = live.pid;
			ensure!(
				*pid.get_or_insert(server_pid) == server_pid,
				"来源服务进程被替换"
			);
			if connected.is_none() {
				live.idle()?;
			}
			if let Ok(found) = live.connections(self.route.base(&account)?) {
				if !ready {
					self.verify_origin(journal_bytes)?;
					notify(AccountRecoveryEvent::ServiceReady {
						account: account.clone(),
						server_pid,
					});
					ready = true;
				}
				ensure!(
					found.sessions.is_subset(&self.clients.sessions),
					"出现其他会话，停止确认"
				);
				if self.clients.same_terminals(&found)
					&& (connected.is_none() || found == self.clients)
				{
					self.verify_origin(journal_bytes)?;
					self.verify_pair_emails()?;
					let again = self
						.status(&AccountId::primary())?
						.context("客户端无法发现来源服务")?;
					ensure!(again.pid == server_pid, "客户端未连接来源服务");
					let checked = again.connections(self.route.base(&account)?)?;
					ensure!(
						self.clients.same_terminals(&checked)
							&& checked.sessions.is_subset(&self.clients.sessions),
						"原终端或会话发生变化"
					);
					let terminals = self.clients.sessions.len();
					if connected.is_none() {
						again.idle()?;
						notify(AccountRecoveryEvent::Reconnected {
							account: account.clone(),
							server_pid,
							terminals,
						});
						connected = Some(Instant::now());
					}
					if checked == self.clients {
						notify(AccountRecoveryEvent::Verified {
							account,
							server_pid,
							sessions: terminals,
						});
						return Ok(());
					}
				}
			}
			if let Some(at) = connected {
				ensure!(
					at.elapsed() < Duration::from_secs(30),
					"原服务和终端已重连，原会话尚未全部核实"
				);
			} else {
				ensure!(
					start.elapsed() < Duration::from_secs(25),
					"未能核实原服务及终端重连"
				);
			}
			thread::sleep(Duration::from_millis(400));
		}
	}
}
