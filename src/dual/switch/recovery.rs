use std::{
	thread,
	time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

use super::{Change, Profile};

/// Recovery is part of the failed switch, never a second switch attempt.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
pub enum RecoveryEvent {
	ServiceReady {
		profile: Profile,
		server_pid: u32,
	},
	Waiting {
		profile: Profile,
		retry_in: Duration,
	},
	/// The original clients are connected to the authenticated source.
	/// Normal user input can resume. Never replay a previous prompt.
	Reconnected {
		profile: Profile,
		server_pid: u32,
		terminals: usize,
	},
	Verified {
		profile: Profile,
		server_pid: u32,
		sessions: usize,
	},
}

impl Change<'_> {
	fn verify_origin(&self) -> Result<()> {
		self.verify_phase(super::journal::Phase::Recovering)?;
		ensure!(
			self.route.origin(self.from, &self.clients.sessions)? == self.origin,
			"来源服务目录、访问期或会话文件变化"
		);
		self.clients.originals_alive()?;
		if self.from == Profile::A {
			ensure!(
				self.status(Profile::B)?.is_none(),
				"目标服务已被外部启动，停止恢复"
			);
		}
		Ok(())
	}

	pub(super) fn recover(
		&self,
		retry_for: Option<Duration>,
		notify: &mut impl FnMut(RecoveryEvent),
	) -> Result<()> {
		let mut delay = Duration::from_secs(1);
		let mut since = None;
		loop {
			self.verify_origin()?;
			if self.status(self.from)?.is_some() {
				break;
			}
			ensure!(self.probe.pair()? == self.pair, "等待恢复时登录发生变化");
			self.verify_origin()?;
			if self.status(self.from)?.is_some() {
				break;
			}
			if let (Some(start), Some(limit)) = (since, retry_for) {
				ensure!(
					Instant::now().duration_since(start) < limit,
					"原服务启动重试超时，已保留现场"
				);
			}
			let attempt = self.control(self.from, "start");
			// A failed CLI call may already have spawned the service. Do not
			// blindly issue another start, and never stop an externally started PID.
			if self.status(self.from)?.is_some() {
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
			notify(RecoveryEvent::Waiting {
				profile: self.from,
				retry_in: wait,
			});
			thread::sleep(wait);
			delay = (delay * 2).min(Duration::from_secs(10));
		}
		self.wait_for_clients(notify)
	}

	fn wait_for_clients(&self, notify: &mut impl FnMut(RecoveryEvent)) -> Result<()> {
		let profile = self.from;
		let start = Instant::now();
		let mut ready = false;
		let mut connected = None;
		let mut pid = None;
		loop {
			let live = self.status(profile)?.context("来源服务启动后已退出")?;
			let server_pid = live.pid;
			ensure!(
				*pid.get_or_insert(server_pid) == server_pid,
				"来源服务进程被替换"
			);
			if connected.is_none() {
				live.idle()?;
			}
			if let Ok(found) = live.connections(self.route.base(profile)) {
				if !ready {
					self.verify_origin()?;
					notify(RecoveryEvent::ServiceReady {
						profile,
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
					self.verify_origin()?;
					ensure!(self.probe.pair()? == self.pair, "恢复前后登录发生变化");
					let again = self.status(Profile::A)?.context("客户端无法发现来源服务")?;
					ensure!(again.pid == server_pid, "客户端未连接来源服务");
					let checked = again.connections(self.route.base(profile))?;
					ensure!(
						self.clients.same_terminals(&checked)
							&& checked.sessions.is_subset(&self.clients.sessions),
						"原终端或会话发生变化"
					);
					let terminals = self.clients.sessions.len();
					if connected.is_none() {
						again.idle()?;
						notify(RecoveryEvent::Reconnected {
							profile,
							server_pid,
							terminals,
						});
						connected = Some(Instant::now());
					}
					if checked == self.clients {
						notify(RecoveryEvent::Verified {
							profile,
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
