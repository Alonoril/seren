use super::{
	DualProbe, HostWork, Pair, Profile,
	route::Route,
	service::{Clients, Live},
};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use std::{
	thread,
	time::{Duration, Instant},
};

#[derive(Debug, Serialize)]
pub struct SwitchReport {
	pub profile: Profile,
	pub server_pid: u32,
	pub reconnected: usize,
	pub brought_back: usize,
}

struct Change<'a> {
	probe: &'a DualProbe,
	route: Route,
	pair: Pair,
	from: Profile,
	to: Profile,
	clients: Clients,
	started: Option<u32>,
}

impl DualProbe {
	/// The host must block new input until this returns, and attest to all
	/// background work, approvals and pending writes across attached terminals.
	pub fn switch(&self, to: Profile, work: HostWork) -> Result<SwitchReport> {
		ensure!(work == HostWork::Idle, "请先确认全部终端空闲");
		let _lock = self.lock()?;
		let pair = self.pair()?;
		let from = match to {
			Profile::A => Profile::B,
			Profile::B => Profile::A,
		};
		let mut route = Route::new(&self.directory)?;
		let server = self
			.cli(from)
			.service(&self.directory)?
			.context("来源服务未运行")?;
		let clients = server.clients(route.base(from))?;
		route.preflight(from, &clients.sessions)?;
		if from == Profile::A {
			ensure!(self.b.service(&self.directory)?.is_none(), "B 服务已在运行");
		}
		ensure!(
			self.a.service(&self.directory)?.as_ref() == Some(&server),
			"客户端没有使用来源服务"
		);
		ensure!(
			server.clients(route.base(from))? == clients,
			"切换前终端发生变化"
		);
		ensure!(
			self.cli(from).service(&self.directory)?.as_ref() == Some(&server),
			"切换前服务状态发生变化"
		);
		let mut change = Change {
			probe: self,
			route,
			pair,
			from,
			to,
			clients,
			started: None,
		};
		match change.apply() {
			Ok(report) => Ok(report),
			Err(error) => match change.restore() {
				Ok(_) => bail!("切换失败，已恢复原账号 {}：{error:#}", from.name()),
				Err(restore) => bail!(
					"切换失败：{error:#}；原账号 {} 恢复未确认：{restore:#}",
					from.name()
				),
			},
		}
	}
}

impl Change<'_> {
	fn status(&self, p: Profile) -> Result<Option<Live>> {
		self.probe.cli(p).service(&self.probe.directory)
	}
	fn control(&self, p: Profile, action: &str) -> Result<Option<u32>> {
		self.probe.cli(p).control(&self.probe.directory, action)
	}
	fn stop(&self, p: Profile) -> Result<()> {
		self.control(p, "stop")?;
		ensure!(self.status(p)?.is_none(), "服务未停止");
		Ok(())
	}
	fn apply(&mut self) -> Result<SwitchReport> {
		self.stop(self.from)?;
		if self.to == Profile::B {
			self.route.share()?;
		} else {
			self.route.bring_back()?;
			self.route.point(Profile::A)?;
		}
		ensure!(self.status(self.to)?.is_none(), "目标服务状态发生变化");
		self.started = self.control(self.to, "start")?;
		self.route.point(self.to)?;
		let result = self.confirm(self.to)?;
		if self.to == Profile::A {
			self.route.release()?;
		}
		Ok(result)
	}
	fn confirm(&self, p: Profile) -> Result<SwitchReport> {
		let deadline = Instant::now() + Duration::from_secs(25);
		let server = loop {
			let live = self.status(p)?.context("目标服务未启动")?;
			if p == self.to {
				ensure!(Some(live.pid) == self.started, "目标服务进程变化");
			}
			live.idle()?;
			match live.clients(self.route.base(p)) {
				Ok(current) if current == self.clients => break live,
				_ if Instant::now() < deadline => thread::sleep(Duration::from_millis(400)),
				_ => bail!("无法确认全部终端重连并保留原会话"),
			}
		};
		ensure!(self.probe.pair()? == self.pair, "账号身份发生变化");
		ensure!(
			self.status(Profile::A)?.as_ref() == Some(&server)
				&& server.clients(self.route.base(p))? == self.clients,
			"重连后服务或会话变化"
		);
		Ok(SwitchReport {
			profile: p,
			server_pid: server.pid,
			reconnected: self.clients.sessions.len(),
			brought_back: self.route.added(),
		})
	}
	fn restore(&self) -> Result<SwitchReport> {
		// Before restoring A's real directory its discovery path still refers to B.
		if !(self.to == Profile::A && self.route.points_to_b())
			&& let Some(target) = self.status(self.to)?
		{
			ensure!(
				self.started == Some(target.pid),
				"目标服务归属不明，保留现场"
			);
			target.idle()?;
			self.stop(self.to)?;
		}
		self.route.point(self.from)?;
		let cleanup = self.route.undo();
		if self.status(self.from)?.is_none() {
			self.control(self.from, "start")?;
		}
		let report = self.confirm(self.from)?;
		cleanup.context("来源服务已连接，但临时路径未完全恢复")?;
		Ok(report)
	}
}
