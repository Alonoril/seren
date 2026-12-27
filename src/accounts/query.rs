use std::{
	thread,
	time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

use super::{
	AccountHealth, AccountId, AccountIdentity, AccountPool, IdentityVisibility,
	registry::{AccountEntry, LoadedRegistry},
};
use crate::{ModelSnapshot, Snapshot};

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum QueryOutcome<T> {
	Ok { data: T },
	Error { message: String },
}

#[derive(Debug, Serialize)]
pub struct AccountModels {
	pub account: AccountIdentity,
	pub models: ModelSnapshot,
}

#[derive(Debug, Serialize)]
pub struct AccountQuota {
	pub account: AccountIdentity,
	pub quota: Snapshot,
}

#[derive(Debug, Serialize)]
pub struct AccountOverview {
	pub account: AccountIdentity,
	pub models: QueryOutcome<ModelSnapshot>,
	pub quota: QueryOutcome<Snapshot>,
}

#[derive(Debug, Serialize)]
pub struct MultiOverview {
	pub sampled_at_unix: u64,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub current_account: Option<AccountId>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub current_account_error: Option<String>,
	pub accounts: Vec<AccountOverview>,
}

fn now_unix() -> Result<u64> {
	Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

fn to_outcome<T>(res: Result<T>) -> QueryOutcome<T> {
	match res {
		Ok(data) => QueryOutcome::Ok { data },
		Err(e) => QueryOutcome::Error {
			message: format!("{e:#}"),
		},
	}
}

fn verify_entry_email(
	pool: &AccountPool,
	entry: &AccountEntry,
	loaded: &LoadedRegistry,
) -> Result<(String, AccountHealth)> {
	let cwd = pool.work_dir()?;
	let cli = pool.agy_for(&entry.id)?;
	let addr = cli
		.signed_in(&cwd)?
		.with_context(|| format!("账号 {} 未登录", entry.id))?;
	if entry.salt.is_some() && entry.fingerprint.is_some() && !entry.verify_email(&addr) {
		return Ok((addr, AccountHealth::IdentityDrifted));
	}
	if let Some(pair) = loaded.legacy_pair.as_ref()
		&& let (Ok(b_id), Ok(a_cli)) = (
			AccountId::secondary("B"),
			pool.agy_for(&AccountId::primary()),
		)
		&& (entry.id.is_primary() || entry.id.as_str() == "B")
	{
		let other = if entry.id.is_primary() {
			pool.agy_for(&b_id)
				.and_then(|c| c.signed_in(&cwd))
				.ok()
				.flatten()
		} else {
			a_cli.signed_in(&cwd).ok().flatten()
		};
		if let Some(other_addr) = other {
			let (a_addr, b_addr) = if entry.id.is_primary() {
				(addr.as_str(), other_addr.as_str())
			} else {
				(other_addr.as_str(), addr.as_str())
			};
			if super::registry::legacy_pair_digest(pair.salt, a_addr, b_addr) != pair.fingerprint {
				return Ok((addr, AccountHealth::IdentityDrifted));
			}
		}
	}
	Ok((addr, AccountHealth::Ready))
}

impl AccountPool {
	fn query_single_models(
		&self,
		entry: &AccountEntry,
		loaded: &LoadedRegistry,
		expected_email: &str,
	) -> Result<ModelSnapshot> {
		let cwd = self.work_dir()?;
		let cli = self.agy_for(&entry.id)?;
		let snap = cli.read_models(&cwd)?;
		let (after, health) = verify_entry_email(self, entry, loaded)?;
		ensure!(
			after == expected_email && health == AccountHealth::Ready,
			"查询模型期间账号 {} 身份发生变化",
			entry.id
		);
		Ok(snap)
	}

	fn query_single_quota(
		&self,
		entry: &AccountEntry,
		loaded: &LoadedRegistry,
		expected_email: &str,
	) -> Result<Snapshot> {
		let cwd = self.work_dir()?;
		let cli = self.agy_for(&entry.id)?;
		let snap = cli.read_quota(&cwd)?;
		let (after, health) = verify_entry_email(self, entry, loaded)?;
		ensure!(
			after == expected_email && health == AccountHealth::Ready,
			"查询额度期间账号 {} 身份发生变化",
			entry.id
		);
		Ok(snap)
	}

	fn resolve_single_ready<'a>(
		&self,
		loaded: &'a LoadedRegistry,
		id: &AccountId,
	) -> Result<(&'a AccountEntry, String)> {
		let entry = loaded
			.accounts
			.iter()
			.find(|e| e.id == *id)
			.with_context(|| format!("账号 {id} 未登记"))?;
		let (emails, healths) = self.observe_all_emails(loaded);
		let health = healths
			.get(id)
			.cloned()
			.unwrap_or(AccountHealth::Unavailable {
				reason: "无法确认账号状态".to_owned(),
			});
		ensure!(
			health == AccountHealth::Ready,
			"账号 {id} 状态异常：{health:?}"
		);
		let addr = emails
			.get(id)
			.and_then(|v| v.clone())
			.with_context(|| format!("账号 {id} 未登录"))?;
		Ok((entry, addr))
	}

	pub fn models(&self, id: &AccountId, visibility: IdentityVisibility) -> Result<AccountModels> {
		let _lock = self.lock_shared()?;
		self.ensure_no_pending()?;
		let loaded = self.load_registry()?;
		let (entry, addr) = self.resolve_single_ready(&loaded, id)?;
		let models = self.query_single_models(entry, &loaded, &addr)?;
		let account =
			AccountPool::build_identity(entry, AccountHealth::Ready, Some(&addr), visibility);
		Ok(AccountModels { account, models })
	}

	pub fn quota(&self, id: &AccountId, visibility: IdentityVisibility) -> Result<AccountQuota> {
		let _lock = self.lock_shared()?;
		self.ensure_no_pending()?;
		let loaded = self.load_registry()?;
		let (entry, addr) = self.resolve_single_ready(&loaded, id)?;
		let quota = self.query_single_quota(entry, &loaded, &addr)?;
		let account =
			AccountPool::build_identity(entry, AccountHealth::Ready, Some(&addr), visibility);
		Ok(AccountQuota { account, quota })
	}

	pub fn inspect_account(
		&self,
		id: &AccountId,
		visibility: IdentityVisibility,
	) -> Result<AccountOverview> {
		let _lock = self.lock_shared()?;
		self.ensure_no_pending()?;
		let loaded = self.load_registry()?;
		let entry = loaded
			.accounts
			.iter()
			.find(|e| e.id == *id)
			.with_context(|| format!("账号 {id} 未登记"))?;
		let (all_emails, all_healths) = self.observe_all_emails(&loaded);
		let pre = (
			all_emails.get(id).cloned().flatten(),
			all_healths
				.get(id)
				.cloned()
				.unwrap_or(AccountHealth::Unavailable {
					reason: "无法确认账号状态".to_owned(),
				}),
		);
		Ok(self.inspect_entry(entry, &loaded, pre, visibility))
	}

	pub fn inspect_all(&self, visibility: IdentityVisibility) -> Result<MultiOverview> {
		let _lock = self.lock_shared()?;
		self.ensure_no_pending()?;
		let loaded = self.load_registry()?;
		let ids: Vec<AccountId> = loaded.accounts.iter().map(|e| e.id.clone()).collect();
		self.inspect_selected_locked(&loaded, &ids, visibility)
	}

	pub fn inspect_accounts(
		&self,
		ids: &[AccountId],
		visibility: IdentityVisibility,
	) -> Result<MultiOverview> {
		let _lock = self.lock_shared()?;
		self.ensure_no_pending()?;
		let loaded = self.load_registry()?;
		for id in ids {
			if !loaded.accounts.iter().any(|e| e.id == *id) {
				bail!("账号 {id} 未登记");
			}
		}
		self.inspect_selected_locked(&loaded, ids, visibility)
	}

	fn inspect_selected_locked(
		&self,
		loaded: &LoadedRegistry,
		ids: &[AccountId],
		visibility: IdentityVisibility,
	) -> Result<MultiOverview> {
		let (all_emails, all_healths) = self.observe_all_emails(loaded);
		let selected: Vec<&AccountEntry> = ids
			.iter()
			.filter_map(|id| loaded.accounts.iter().find(|e| e.id == *id))
			.collect();
		let (current_res, accounts) = thread::scope(|scope| {
			let current_handle = scope.spawn(|| self.find_current_service(&loaded.accounts));
			let handles: Vec<_> = selected
				.iter()
				.map(|entry| {
					let pre = (
						all_emails.get(&entry.id).cloned().flatten(),
						all_healths
							.get(&entry.id)
							.cloned()
							.unwrap_or(AccountHealth::Unavailable {
								reason: "无法确认账号状态".to_owned(),
							}),
					);
					scope.spawn(move || self.inspect_entry(entry, loaded, pre, visibility))
				})
				.collect();
			let mut results = Vec::with_capacity(handles.len());
			for handle in handles {
				results.push(handle.join().unwrap_or_else(|_| {
					let dummy = AccountEntry {
						id: AccountId::primary(),
						alias: None,
						role: super::AccountRole::Primary,
						salt: None,
						fingerprint: None,
					};
					AccountOverview {
						account: Self::build_identity(
							&dummy,
							AccountHealth::Unavailable {
								reason: "查询线程异常退出".to_owned(),
							},
							None,
							visibility,
						),
						models: QueryOutcome::Error {
							message: "查询线程异常退出".to_owned(),
						},
						quota: QueryOutcome::Error {
							message: "查询线程异常退出".to_owned(),
						},
					}
				}));
			}
			let current = current_handle
				.join()
				.unwrap_or((None, Some("当前服务识别线程异常退出".to_owned())));
			(current, results)
		});
		Ok(MultiOverview {
			sampled_at_unix: now_unix()?,
			current_account: current_res.0,
			current_account_error: current_res.1,
			accounts,
		})
	}

	fn inspect_entry(
		&self,
		entry: &AccountEntry,
		loaded: &LoadedRegistry,
		pre_observed: (Option<String>, AccountHealth),
		visibility: IdentityVisibility,
	) -> AccountOverview {
		let (raw_email, health) = pre_observed;
		let account = Self::build_identity(entry, health.clone(), raw_email.as_deref(), visibility);
		if health != AccountHealth::Ready {
			let msg = format!("账号 {} 状态异常，已跳过查询：{health:?}", entry.id);
			return AccountOverview {
				account,
				models: QueryOutcome::Error {
					message: msg.clone(),
				},
				quota: QueryOutcome::Error { message: msg },
			};
		}
		let expected = raw_email.as_deref().unwrap_or_default();
		let (models_res, quota_res) = thread::scope(|scope| {
			let mh = scope.spawn(|| self.query_single_models(entry, loaded, expected));
			let qh = scope.spawn(|| self.query_single_quota(entry, loaded, expected));
			let m = mh
				.join()
				.unwrap_or_else(|_| Err(anyhow::anyhow!("模型查询线程异常退出")));
			let q = qh
				.join()
				.unwrap_or_else(|_| Err(anyhow::anyhow!("额度查询线程异常退出")));
			(m, q)
		});
		AccountOverview {
			account,
			models: to_outcome(models_res),
			quota: to_outcome(quota_res),
		}
	}
}
