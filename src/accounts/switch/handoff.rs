use std::{
	fs::{self, File},
	io::Write,
	os::unix::fs::MetadataExt,
	time::Duration,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use super::{AccountId, AccountPool, AccountRecoveryEvent, AccountSwitchReport, MultiChange};
use crate::{
	accounts::route::{MultiOrigin, MultiPlan, MultiRoute, MultiStep},
	dual::service::{Clients, Live, ServiceId},
};

pub(super) const JOURNAL_VERSION: u8 = 3;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Stage {
	Switching(MultiStep),
	Completed(MultiStep),
	StoppingTarget(usize),
	TargetStopped(usize),
	Undoing(MultiStep),
	Undone(MultiStep),
	Recovering,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EvidenceV3 {
	pub from: AccountId,
	pub to: AccountId,
	pub source: ServiceId,
	pub target: Option<ServiceId>,
	pub clients: Clients,
	pub origin: MultiOrigin,
	pub plan: MultiPlan,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordV3<T> {
	version: u8,
	phase: Stage,
	evidence: T,
	fingerprint: String,
}

pub(super) struct PendingV3 {
	pub evidence: EvidenceV3,
	pub phase: Stage,
	pub previous: Vec<u8>,
}

impl MultiChange<'_> {
	pub(super) fn persist(&self, previous: Option<&[u8]>, bytes: &[u8]) -> Result<()> {
		self.pool.ensure_root()?;
		let mut tmp = NamedTempFile::new_in(&self.pool.root)?;
		tmp.write_all(bytes)?;
		tmp.as_file().sync_all()?;
		let path = self.pool.pending_path();
		if let Some(prev) = previous {
			self.check_previous(prev)?;
			tmp.persist(&path)?;
		} else {
			let loaded = self.pool.load_registry()?;
			ensure!(
				super::pair_binding(&loaded, &self.from, &self.to)? == self.binding,
				"账号绑定变化，停止切换"
			);
			tmp.persist_noclobber(&path)?;
		}
		File::open(&self.pool.root)?.sync_all()?;
		Ok(())
	}

	pub(super) fn check_previous(&self, previous: &[u8]) -> Result<()> {
		let loaded = self.pool.load_registry()?;
		ensure!(
			super::pair_binding(&loaded, &self.from, &self.to)? == self.binding,
			"账号绑定变化，停止切换"
		);
		let path = self.pool.pending_path();
		let meta = path.symlink_metadata()?;
		ensure!(
			meta.is_file() && meta.mode() & 0o077 == 0 && fs::read(&path)? == previous,
			"恢复日志变化，保留现场"
		);
		Ok(())
	}

	pub(super) fn commit(&self, previous: &[u8]) -> Result<()> {
		self.check_previous(previous)?;
		fs::remove_file(self.pool.pending_path())?;
		File::open(&self.pool.root)?.sync_all()?;
		Ok(())
	}
}

impl PendingV3 {
	pub(super) fn encode(&self, binding: &[u8; 32]) -> Result<Vec<u8>> {
		let data = serde_json::to_vec(&(JOURNAL_VERSION, &self.phase, &self.evidence))?;
		let digest = Sha256::new()
			.chain_update(binding)
			.chain_update(data)
			.finalize();
		let mut bytes = serde_json::to_vec(&RecordV3 {
			version: JOURNAL_VERSION,
			phase: self.phase.clone(),
			evidence: &self.evidence,
			fingerprint: format!("{digest:x}"),
		})?;
		bytes.push(b'\n');
		Ok(bytes)
	}

	pub(super) fn begin(change: &MultiChange<'_>, source: &Live) -> Result<Self> {
		let evidence = EvidenceV3 {
			from: change.from.clone(),
			to: change.to.clone(),
			source: source.identity()?,
			target: None,
			clients: change.clients.clone(),
			origin: change.origin.clone(),
			plan: MultiPlan::capture(
				&change.route,
				&change.from,
				&change.to,
				&change.clients.sessions,
			)?,
		};
		let mut pending = Self {
			evidence,
			phase: Stage::Switching(MultiStep::StopSource),
			previous: Vec::new(),
		};
		pending.check_layout(change, &[], None)?;
		let bytes = pending.encode(&change.binding)?;
		change.persist(None, &bytes)?;
		pending.previous = bytes;
		Ok(pending)
	}

	fn advance(&mut self, change: &MultiChange<'_>, phase: Stage) -> Result<()> {
		self.phase = phase;
		let bytes = self.encode(&change.binding)?;
		change.persist(Some(&self.previous), &bytes)?;
		self.previous = bytes;
		Ok(())
	}

	pub(super) fn resume(
		pool: &AccountPool,
		raw: Vec<u8>,
		retry_for: Option<Duration>,
		notify: &mut impl FnMut(AccountRecoveryEvent),
	) -> Result<AccountId> {
		let record: RecordV3<EvidenceV3> =
			serde_json::from_slice(&raw).context("切换步骤损坏，保留现场")?;
		ensure!(record.version == JOURNAL_VERSION, "恢复日志版本不匹配");
		let mut pending = Self {
			evidence: record.evidence,
			phase: record.phase,
			previous: raw,
		};
		let loaded = pool.load_registry()?;
		let from = pending.evidence.from.clone();
		let to = pending.evidence.to.clone();
		let binding = super::pair_binding(&loaded, &from, &to)?;
		ensure!(
			pending.encode(&binding)? == pending.previous,
			"切换记录或绑定已变化，停止接管"
		);
		let emails = super::verify_pair_ready(pool, &loaded, &from, &to)?;
		let involved = pending.evidence.plan.involved_accounts(&from, &to);
		let mut route = MultiRoute::new(pool, &involved)?;
		pending.evidence.plan.attach(&mut route, &from, &to)?;
		let change = MultiChange {
			pool,
			route,
			from: from.clone(),
			to,
			emails,
			clients: pending.evidence.clients.clone(),
			origin: pending.evidence.origin.clone(),
			binding,
			started: pending.evidence.target.as_ref().map(|v| v.pid),
		};
		if pending.phase == Stage::Recovering {
			change.check_previous(&pending.previous)?;
			change.recover(&pending.previous, retry_for, notify)?;
			change.commit(&pending.previous)?;
			return Ok(from);
		}
		pending
			.restore(&change, retry_for, notify)
			.context("中断切换未完成恢复，已保留日志")?;
		Ok(from)
	}

	fn source_stopped(change: &MultiChange<'_>) -> Result<()> {
		ensure!(
			Self::visible(change, &change.from)?.is_none(),
			"来源服务已经重新启动，停止切换"
		);
		Ok(())
	}

	fn target_ready(&self, change: &MultiChange<'_>) -> Result<Live> {
		let target = Self::visible(change, &change.to)?.context("目标服务不可用")?;
		target.ready()?;
		ensure!(
			self.evidence.target.as_ref() == Some(&target.identity()?),
			"目标服务已变化"
		);
		Ok(target)
	}

	fn commit(&self, change: &MultiChange<'_>) -> Result<()> {
		let steps = self.evidence.plan.steps(&change.from, &change.to)?;
		self.check_layout(change, &steps, None)?;
		let target = self.target_ready(change)?;
		ensure!(
			target.clients(change.route.base(&change.to)?)? == change.clients
				&& change.status(&AccountId::primary())?.as_ref() == Some(&target),
			"提交时服务或终端状态变化"
		);
		Self::source_stopped(change)?;
		change.commit(&self.previous)
	}

	pub(super) fn apply(&mut self, change: &mut MultiChange<'_>) -> Result<AccountSwitchReport> {
		let steps = self.evidence.plan.steps(&change.from, &change.to)?;
		let mut report = None;
		for (index, step) in steps.iter().enumerate() {
			if index > 0 {
				self.advance(change, Stage::Switching(step.clone()))?;
			}
			#[cfg(test)]
			super::crash_tests::cut(&format!("before:{step:?}"));
			match step {
				MultiStep::StopSource => {
					let live = change.status(&change.from)?.context("来源服务已退出")?;
					live.ready()?;
					ensure!(live.identity()? == self.evidence.source, "来源服务进程变化");
					change.stop(&change.from)?;
				}
				MultiStep::StartTarget => {
					self.check_layout(change, &steps[..index], None)?;
					ensure!(change.status(&change.to)?.is_none(), "目标服务状态发生变化");
					Self::source_stopped(change)?;
					change.started = change.control(&change.to, "start")?;
					let target = change.status(&change.to)?.context("目标服务启动后不可见")?;
					ensure!(
						Some(target.pid) == change.started,
						"目标服务 PID 与启动回执不符"
					);
					self.evidence.target = Some(target.identity()?);
					self.evidence.plan.pin_target(&change.route, &change.to)?;
				}
				MultiStep::ConfirmTarget => report = Some(change.confirm(&change.to)?),
				op => {
					if matches!(
						op,
						MultiStep::ParkA
							| MultiStep::UnlinkDaemon(_)
							| MultiStep::LinkDaemon(_)
							| MultiStep::RestoreA
							| MultiStep::RemoveVisit(_)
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
			self.advance(change, Stage::Completed(step.clone()))?;
			#[cfg(test)]
			super::crash_tests::cut(&format!("after:{step:?}"));
		}
		let verified = report.context("未核实切换结果")?;
		self.commit(change)?;
		Ok(verified)
	}

	fn check_layout(
		&self,
		ch: &MultiChange<'_>,
		done: &[MultiStep],
		pending: Option<&MultiStep>,
	) -> Result<usize> {
		self.evidence
			.plan
			.reconcile(&ch.route, &ch.from, &ch.to, done, pending)
	}

	fn position(&self, ch: &MultiChange<'_>, steps: &[MultiStep]) -> Result<usize> {
		let index = |step: &MultiStep| {
			steps
				.iter()
				.position(|s| s == step)
				.context("恢复记录的步骤与方向不符")
		};
		let (count, pending) = match &self.phase {
			Stage::Switching(step) | Stage::Undoing(step) => (index(step)?, Some(step)),
			Stage::Completed(step) => (index(step)? + 1, None),
			Stage::Undone(step) => (index(step)?, None),
			Stage::StoppingTarget(n) | Stage::TargetStopped(n) => (*n, None),
			Stage::Recovering => anyhow::bail!("恢复阶段不适用路径回滚"),
		};
		self.check_layout(ch, steps.get(..count).context("无效的恢复进度")?, pending)
	}

	pub(super) fn visible(ch: &MultiChange<'_>, id: &AccountId) -> Result<Option<Live>> {
		if id.is_primary() && !ch.route.a_is_real() {
			return Ok(None);
		}
		ch.status(id)
	}

	fn stop_target(&mut self, ch: &MultiChange<'_>, count: usize) -> Result<()> {
		let source = Self::visible(ch, &ch.from)?;
		let target = Self::visible(ch, &ch.to)?;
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
			let attached = live.connections(ch.route.base(&ch.to)?)?;
			ensure!(
				ch.clients.contains(&attached),
				"目标有其他连接或会话，拒绝停止"
			);
			self.advance(ch, Stage::StoppingTarget(count))?;
			let again = Self::visible(ch, &ch.to)?.context("目标在核实期间退出")?;
			ensure!(
				again == live && self.evidence.target.as_ref() == Some(&again.identity()?),
				"目标状态变化，拒绝停止"
			);
			ch.stop(&ch.to)?;
			#[cfg(test)]
			super::crash_tests::cut("during:StopTarget");
		}
		Ok(())
	}

	pub(super) fn restore(
		&mut self,
		ch: &MultiChange<'_>,
		retry_for: Option<Duration>,
		notify: &mut impl FnMut(AccountRecoveryEvent),
	) -> Result<()> {
		ch.check_previous(&self.previous)?;
		ch.clients.originals_alive()?;
		let steps = self.evidence.plan.steps(&ch.from, &ch.to)?;
		let count = self.position(ch, &steps)?;
		ch.verify_pair_emails()?;
		self.stop_target(ch, count)?;
		self.advance(ch, Stage::TargetStopped(count))?;
		self.check_layout(ch, &steps[..count], None)?;
		for step in steps[..count].iter().rev().filter(|s| s.file_operation()) {
			self.advance(ch, Stage::Undoing(step.clone()))?;
			#[cfg(test)]
			super::crash_tests::cut(&format!("undo-before:{step:?}"));
			ch.route.mutate(step, true)?;
			#[cfg(test)]
			super::crash_tests::cut(&format!("undo-during:{step:?}"));
			self.advance(ch, Stage::Undone(step.clone()))?;
			#[cfg(test)]
			super::crash_tests::cut(&format!("undo-after:{step:?}"));
		}
		self.check_layout(ch, &[], None)?;
		ensure!(
			ch.route.origin(&ch.from, &ch.clients.sessions)? == ch.origin,
			"来源现场不符，禁止启动"
		);
		self.advance(ch, Stage::Recovering)?;
		ch.recover(&self.previous, retry_for, notify)?;
		ch.commit(&self.previous)
	}
}
