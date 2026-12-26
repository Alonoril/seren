//! Version 2 covers the interval in which the normal source paths may be
//! unusable. Once they are restored we atomically hand back to v1 Recovering.
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
	Change, Clients, DualProbe, Live, Origin, Profile, RecoveryEvent, Route, SwitchReport,
	journal::Phase,
};
use crate::dual::{
	route::{Plan, Step},
	service::ServiceId,
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Stage {
	Switching(Step),
	Completed(Step),
	StoppingTarget(usize),
	TargetStopped(usize),
	Undoing(Step),
	Undone(Step),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
	from: Profile,
	source: ServiceId,
	target: Option<ServiceId>,
	clients: Clients,
	origin: Origin,
	plan: Plan,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record<T> {
	version: u8,
	phase: Stage,
	evidence: T,
	fingerprint: String,
}

pub(super) struct Pending {
	evidence: Evidence,
	phase: Stage,
	previous: Vec<u8>,
}

impl Pending {
	fn encode(&self, binding: &[u8; 32]) -> Result<Vec<u8>> {
		let data = serde_json::to_vec(&(2, self.phase, &self.evidence))?;
		let digest = Sha256::new()
			.chain_update(binding)
			.chain_update(data)
			.finalize();
		let mut bytes = serde_json::to_vec(&Record {
			version: 2,
			phase: self.phase,
			evidence: &self.evidence,
			fingerprint: format!("{digest:x}"),
		})?;
		bytes.push(b'\n');
		Ok(bytes)
	}

	pub(super) fn begin(change: &Change<'_>, source: &Live) -> Result<Self> {
		let evidence = Evidence {
			from: change.from,
			source: source.identity()?,
			target: None,
			clients: change.clients.clone(),
			origin: change.origin.clone(),
			plan: Plan::capture(&change.route, change.from, &change.clients.sessions)?,
		};
		let mut pending = Self {
			evidence,
			phase: Stage::Switching(Step::StopSource),
			previous: Vec::new(),
		};
		pending.check_layout(change, &[], None)?;
		let bytes = pending.encode(&change.binding)?;
		change.persist(None, &bytes)?;
		pending.previous = bytes;
		Ok(pending)
	}

	fn advance(&mut self, change: &Change<'_>, phase: Stage) -> Result<()> {
		self.phase = phase;
		let bytes = self.encode(&change.binding)?;
		change.persist(Some(&self.previous), &bytes)?;
		self.previous = bytes;
		Ok(())
	}

	pub(super) fn resume(
		probe: &DualProbe,
		raw: Vec<u8>,
		retry_for: Option<Duration>,
		notify: &mut impl FnMut(RecoveryEvent),
	) -> Result<Profile> {
		let record: Record<Evidence> =
			serde_json::from_slice(&raw).context("切换步骤损坏，保留现场")?;
		let mut pending = Self {
			evidence: record.evidence,
			phase: record.phase,
			previous: raw,
		};
		let evidence = &pending.evidence;
		let from = evidence.from;
		ensure!(
			probe.directory.join(".seren-pair.json").is_file(),
			"原账号绑定丢失"
		);
		let pair = probe.pair()?;
		let binding = probe.binding_digest(&pair)?;
		ensure!(
			pending.encode(&binding)? == pending.previous,
			"切换记录或绑定已变化，停止接管"
		);
		let mut route = Route::new(&probe.directory)?;
		evidence.plan.attach(&mut route);
		let change = Change {
			probe,
			route,
			from,
			to: match from {
				Profile::A => Profile::B,
				Profile::B => Profile::A,
			},
			clients: evidence.clients.clone(),
			origin: evidence.origin.clone(),
			pair,
			binding,
			started: evidence.target.as_ref().map(|v| v.pid),
		};
		pending
			.restore(&change, retry_for, notify)
			.context("中断切换未完成恢复，已保留日志")?;
		Ok(from)
	}

	fn source_stopped(change: &Change<'_>) -> Result<()> {
		ensure!(
			Self::visible(change, change.from)?.is_none(),
			"来源服务已经重新启动，停止切换"
		);
		Ok(())
	}
	fn target_ready(&self, change: &Change<'_>) -> Result<Live> {
		let target = Self::visible(change, change.to)?.context("目标服务不可用")?;
		target.ready()?;
		ensure!(
			self.evidence.target.as_ref() == Some(&target.identity()?),
			"目标服务已变化"
		);
		Ok(target)
	}
	fn commit(&self, change: &Change<'_>) -> Result<()> {
		let steps = self.evidence.plan.steps(change.from);
		self.check_layout(change, &steps, None)?;
		let target = self.target_ready(change)?;
		ensure!(
			target.clients(change.route.base(change.to))? == change.clients
				&& change.status(Profile::A)?.as_ref() == Some(&target),
			"提交时服务或终端状态变化"
		);
		Self::source_stopped(change)?;
		change.commit(&self.previous)
	}

	pub(super) fn apply(&mut self, change: &mut Change<'_>) -> Result<SwitchReport> {
		let steps = self.evidence.plan.steps(change.from);
		let mut report = None;
		for (index, &step) in steps.iter().enumerate() {
			if index > 0 {
				self.advance(change, Stage::Switching(step))?;
			}
			#[cfg(test)]
			super::crash_tests::cut(&format!("before:{step:?}"));
			match step {
				Step::StopSource => {
					let live = change.status(change.from)?.context("来源服务已退出")?;
					live.ready()?;
					ensure!(live.identity()? == self.evidence.source, "来源服务进程变化");
					change.stop(change.from)?;
				}
				Step::StartTarget => {
					self.check_layout(change, &steps[..index], None)?;
					ensure!(change.status(change.to)?.is_none(), "目标服务状态发生变化");
					Self::source_stopped(change)?;
					change.started = change.control(change.to, "start")?;
					let target = change.status(change.to)?.context("目标服务启动后不可见")?;
					ensure!(
						Some(target.pid) == change.started,
						"目标服务 PID 与启动回执不符"
					);
					self.evidence.target = Some(target.identity()?);
					if change.to == Profile::B {
						self.evidence.plan.pin_target(&change.route)?;
					}
				}
				Step::ConfirmTarget => report = Some(change.confirm(change.to)?),
				op => {
					if matches!(
						op,
						Step::ParkA
							| Step::LinkB
							| Step::UnlinkB
							| Step::RestoreA
							| Step::RemoveVisit
					) {
						self.check_layout(change, &steps[..index], None)?;
						if self.evidence.target.is_some() {
							self.target_ready(change)?;
						}
						Self::source_stopped(change)?;
					}
					change.route.mutate(op, false)?;
				}
			}
			#[cfg(test)]
			super::crash_tests::cut(&format!("during:{step:?}"));
			self.advance(change, Stage::Completed(step))?;
			#[cfg(test)]
			super::crash_tests::cut(&format!("after:{step:?}"));
		}
		let verified = report.context("未核实切换结果")?;
		self.commit(change)?;
		Ok(verified)
	}

	fn check_layout(&self, ch: &Change<'_>, done: &[Step], pending: Option<Step>) -> Result<usize> {
		self.evidence
			.plan
			.reconcile(&ch.route, ch.from, done, pending)
	}

	fn position(&self, ch: &Change<'_>, steps: &[Step]) -> Result<usize> {
		let index = |step| {
			steps
				.iter()
				.position(|s| *s == step)
				.context("恢复记录的步骤与方向不符")
		};
		let (count, pending) = match self.phase {
			Stage::Switching(step) | Stage::Undoing(step) => (index(step)?, Some(step)),
			Stage::Completed(step) => (index(step)? + 1, None),
			Stage::Undone(step) => (index(step)?, None),
			Stage::StoppingTarget(n) | Stage::TargetStopped(n) => (n, None),
		};
		self.check_layout(ch, steps.get(..count).context("无效的恢复进度")?, pending)
	}

	fn visible(ch: &Change<'_>, p: Profile) -> Result<Option<Live>> {
		// Querying A while its discovery path is absent or forwards to B
		// cannot tell us whether the real A service is running.
		if p == Profile::A && !ch.route.a_is_real() {
			return Ok(None);
		}
		ch.status(p)
	}

	fn stop_target(&mut self, ch: &Change<'_>, count: usize) -> Result<()> {
		let source = Self::visible(ch, ch.from)?;
		let target = Self::visible(ch, ch.to)?;
		if let Some(live) = source {
			ensure!(
				target.is_none() && count == 0 && live.identity()? == self.evidence.source,
				"来源服务意外运行，保留现场"
			);
			live.ready()?;
		}
		if let Some(live) = target {
			let owned = self
				.evidence
				.target
				.as_ref()
				.context("目标服务归属不明，保留现场")?;
			ensure!(
				matches!(
					self.phase,
					Stage::Switching(_) | Stage::Completed(_) | Stage::StoppingTarget(_)
				),
				"目标服务已被重新启动"
			);
			live.ready()?;
			ensure!(&live.identity()? == owned, "目标服务已被替换");
			let attached = live.connections(ch.route.base(ch.to))?;
			ensure!(
				ch.clients.contains(&attached),
				"目标有其他连接或会话，拒绝停止"
			);
			self.advance(ch, Stage::StoppingTarget(count))?;
			let again = Self::visible(ch, ch.to)?.context("目标在核实期间退出")?;
			ensure!(
				again == live && self.evidence.target.as_ref() == Some(&again.identity()?),
				"目标状态变化，拒绝停止"
			);
			ch.stop(ch.to)?;
			#[cfg(test)]
			super::crash_tests::cut("during:StopTarget");
		}
		Ok(())
	}

	pub(super) fn restore(
		&mut self,
		ch: &Change<'_>,
		retry_for: Option<Duration>,
		notify: &mut impl FnMut(RecoveryEvent),
	) -> Result<()> {
		ch.check_previous(&self.previous)?;
		ch.clients.originals_alive()?;
		let steps = self.evidence.plan.steps(ch.from);
		let count = self.position(ch, &steps)?;
		ensure!(ch.probe.pair()? == ch.pair, "回滚前身份变化");
		self.stop_target(ch, count)?;
		self.advance(ch, Stage::TargetStopped(count))?;
		self.check_layout(ch, &steps[..count], None)?;
		for &step in steps[..count].iter().rev().filter(|s| s.file_operation()) {
			self.advance(ch, Stage::Undoing(step))?;
			#[cfg(test)]
			super::crash_tests::cut(&format!("undo-before:{step:?}"));
			ch.route.mutate(step, true)?;
			#[cfg(test)]
			super::crash_tests::cut(&format!("undo-during:{step:?}"));
			self.advance(ch, Stage::Undone(step))?;
			#[cfg(test)]
			super::crash_tests::cut(&format!("undo-after:{step:?}"));
		}
		self.check_layout(ch, &[], None)?;
		ensure!(
			ch.route.origin(ch.from, &ch.clients.sessions)? == ch.origin,
			"来源现场不符，禁止启动"
		);
		ch.persist(Some(&self.previous), &ch.encoded(Phase::Recovering)?)?;
		ch.recover(retry_for, notify)?;
		ch.clear_pending(Phase::Recovering)
	}
}
