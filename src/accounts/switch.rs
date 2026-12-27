#[cfg(test)]
pub(super) mod crash_tests;
mod handoff;
mod recovery;

use std::{
	collections::BTreeMap,
	thread,
	time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::{
	AccountHealth, AccountId, AccountPool,
	registry::{AccountEntry, LoadedRegistry},
	route::{MultiOrigin, MultiRoute},
};
use crate::{
	HostWork,
	dual::service::{Clients, Live},
};

pub use recovery::AccountRecoveryEvent;

#[derive(Debug, Serialize)]
pub struct AccountSwitchReport {
	pub account: AccountId,
	pub server_pid: u32,
	pub reconnected: usize,
	pub brought_back: usize,
}

pub(super) struct MultiChange<'a> {
	pub pool: &'a AccountPool,
	pub route: MultiRoute,
	pub from: AccountId,
	pub to: AccountId,
	pub emails: BTreeMap<AccountId, String>,
	pub clients: Clients,
	pub started: Option<u32>,
	pub origin: MultiOrigin,
	pub binding: [u8; 32],
}

pub(super) fn pair_binding(
	loaded: &LoadedRegistry,
	from: &AccountId,
	to: &AccountId,
) -> Result<[u8; 32]> {
	let from_entry = loaded
		.accounts
		.iter()
		.find(|e| e.id == *from)
		.with_context(|| format!("账号 {from} 未登记"))?;
	let to_entry = loaded
		.accounts
		.iter()
		.find(|e| e.id == *to)
		.with_context(|| format!("账号 {to} 未登记"))?;
	let fb = from_entry.binding_digest()?;
	let tb = to_entry.binding_digest()?;
	Ok(Sha256::new()
		.chain_update(fb)
		.chain_update(tb)
		.finalize()
		.into())
}

fn verify_pair_ready(
	pool: &AccountPool,
	loaded: &LoadedRegistry,
	from: &AccountId,
	to: &AccountId,
) -> Result<BTreeMap<AccountId, String>> {
	let cwd = pool.work_dir()?;
	let mut emails = BTreeMap::new();
	for acc in [from, to] {
		let entry: &AccountEntry = loaded
			.accounts
			.iter()
			.find(|e| e.id == *acc)
			.with_context(|| format!("账号 {acc} 未登记"))?;
		let addr = pool
			.agy_for(acc)?
			.signed_in(&cwd)?
			.with_context(|| format!("账号 {acc} 未登录"))?;
		if entry.salt.is_some() && entry.fingerprint.is_some() && !entry.verify_email(&addr) {
			bail!(
				"账号 {acc} 的登录身份已漂移：{:?}",
				AccountHealth::IdentityDrifted
			);
		}
		emails.insert(acc.clone(), addr);
	}
	ensure!(
		emails.get(from) != emails.get(to),
		"来源账号 {from} 与目标账号 {to} 登录了同一邮箱，拒绝切换"
	);
	if let Some(pair) = loaded.legacy_pair.as_ref()
		&& let (Some(a), Some(b)) = (
			emails.get(&AccountId::primary()),
			emails.get(&AccountId::secondary("B")?),
		) {
		ensure!(
			super::registry::legacy_pair_digest(pair.salt, a, b) == pair.fingerprint,
			"旧双账号绑定与当前身份不符"
		);
	}
	Ok(emails)
}

impl AccountPool {
	pub fn switch(&self, to: &AccountId, work: HostWork) -> Result<AccountSwitchReport> {
		self.switch_with_recovery(to, work, None, |_| {})
	}

	pub fn switch_with_recovery(
		&self,
		to: &AccountId,
		work: HostWork,
		retry_for: Option<Duration>,
		mut notify: impl FnMut(AccountRecoveryEvent),
	) -> Result<AccountSwitchReport> {
		ensure!(work == HostWork::Idle, "请先确认全部终端空闲");
		let _lock = self.lock_exclusive()?;
		if let Some(from) = self.resume_locked(retry_for, &mut notify)? {
			bail!("已恢复原账号 {from}，未重复执行切换");
		}
		let mut loaded = self.load_registry()?;
		ensure!(
			loaded.accounts.iter().any(|e| e.id == *to),
			"目标账号 {to} 未登记"
		);
		let (current, current_err) = self.find_current_service(&loaded.accounts);
		if let Some(err) = current_err {
			bail!("无法确认当前共享服务：{err}");
		}
		let from = current.context("来源服务未运行")?;
		ensure!(from != *to, "当前共享服务已是账号 {to}，无需切换");
		self.hydrate_legacy_entries(&mut loaded);
		let emails = verify_pair_ready(self, &loaded, &from, to)?;
		// Persist per-account bindings before journaling so v3 binding digest stays stable
		if loaded.from_legacy {
			self.save_registry(&loaded.accounts)?;
			loaded.from_legacy = false;
			loaded.legacy_pair = None;
		} else {
			let mut changed = false;
			for acc in [&from, to] {
				if let Some(entry) = loaded.accounts.iter_mut().find(|e| e.id == *acc)
					&& entry.fingerprint.is_none()
					&& let Some(addr) = emails.get(acc)
				{
					entry.set_email(addr);
					changed = true;
				}
			}
			if changed {
				self.save_registry(&loaded.accounts)?;
			}
		}
		let all_ids: Vec<AccountId> = loaded.accounts.iter().map(|e| e.id.clone()).collect();
		let mut route = MultiRoute::new(self, &all_ids)?;
		let cwd = self.work_dir()?;
		let server = self
			.agy_for(&from)?
			.service(&cwd)?
			.context("来源服务未运行")?;
		let clients = server.clients(route.base(&from)?)?;
		route.preflight(&from, to, &clients.sessions)?;
		if !to.is_primary() {
			ensure!(
				self.agy_for(to)?.service(&cwd)?.is_none(),
				"目标账号 {to} 服务已在运行"
			);
		}
		ensure!(
			self.agy_for(&AccountId::primary())?.service(&cwd)?.as_ref() == Some(&server),
			"客户端没有使用来源服务"
		);
		ensure!(
			server.clients(route.base(&from)?)? == clients,
			"切换前终端发生变化"
		);
		ensure!(
			self.agy_for(&from)?.service(&cwd)?.as_ref() == Some(&server),
			"切换前服务状态发生变化"
		);
		let origin = route.origin(&from, &clients.sessions)?;
		let binding = pair_binding(&loaded, &from, to)?;
		let mut change = MultiChange {
			pool: self,
			route,
			from: from.clone(),
			to: to.clone(),
			emails,
			clients,
			started: None,
			origin,
			binding,
		};
		let mut pending = handoff::PendingV3::begin(&change, &server)?;
		match pending.apply(&mut change) {
			Ok(report) => Ok(report),
			Err(error) => match pending.restore(&change, retry_for, &mut notify) {
				Ok(_) => bail!("切换失败，已恢复原账号 {from}：{error:#}"),
				Err(restore) => bail!("切换失败：{error:#}；原账号 {from} 恢复未确认：{restore:#}"),
			},
		}
	}
}

impl MultiChange<'_> {
	pub fn status(&self, id: &AccountId) -> Result<Option<Live>> {
		self.pool.agy_for(id)?.service(&self.pool.work_dir()?)
	}

	pub fn control(&self, id: &AccountId, action: &str) -> Result<Option<u32>> {
		self.pool
			.agy_for(id)?
			.control(&self.pool.work_dir()?, action)
	}

	pub fn stop(&self, id: &AccountId) -> Result<()> {
		self.control(id, "stop")?;
		ensure!(self.status(id)?.is_none(), "服务未停止");
		Ok(())
	}

	pub fn verify_pair_emails(&self) -> Result<()> {
		let loaded = self.pool.load_registry()?;
		ensure!(
			pair_binding(&loaded, &self.from, &self.to)? == self.binding,
			"账号绑定变化，停止操作"
		);
		let observed = verify_pair_ready(self.pool, &loaded, &self.from, &self.to)?;
		ensure!(observed == self.emails, "账号登录身份发生变化");
		Ok(())
	}

	pub fn confirm(&self, p: &AccountId) -> Result<AccountSwitchReport> {
		let deadline = Instant::now() + Duration::from_secs(25);
		let server = loop {
			let live = self.status(p)?.context("目标服务未启动")?;
			if p == &self.to {
				ensure!(Some(live.pid) == self.started, "目标服务进程变化");
			}
			live.idle()?;
			match live.clients(self.route.base(p)?) {
				Ok(current) if current == self.clients => break live,
				_ if Instant::now() < deadline => thread::sleep(Duration::from_millis(400)),
				_ => bail!("无法确认全部终端重连并保留原会话"),
			}
		};
		self.verify_pair_emails()?;
		ensure!(
			self.status(&AccountId::primary())?.as_ref() == Some(&server)
				&& server.clients(self.route.base(p)?)? == self.clients,
			"重连后服务或会话变化"
		);
		Ok(AccountSwitchReport {
			account: p.clone(),
			server_pid: server.pid,
			reconnected: self.clients.sessions.len(),
			brought_back: self.route.added(),
		})
	}
}
