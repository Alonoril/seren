use std::{collections::BTreeMap, fs, process::Stdio};

use anyhow::{Context, Result, bail, ensure};

use super::{AccountEntry, LoadedRegistry};
use crate::{
	HostWork,
	accounts::{
		AccountHealth, AccountId, AccountIdentity, AccountPool, AccountRole, IdentityVisibility,
	},
};

impl AccountPool {
	pub fn list_accounts(&self, visibility: IdentityVisibility) -> Result<Vec<AccountIdentity>> {
		let _lock = self.lock_shared()?;
		self.ensure_no_pending()?;
		let loaded = self.load_registry()?;
		let (emails, healths) = self.observe_all_emails(&loaded);
		Ok(loaded
			.accounts
			.iter()
			.map(|entry| {
				let health =
					healths
						.get(&entry.id)
						.cloned()
						.unwrap_or(AccountHealth::Unavailable {
							reason: "无法确认账号状态".to_owned(),
						});
				let raw = emails.get(&entry.id).and_then(|v| v.as_deref());
				Self::build_identity(entry, health, raw, visibility)
			})
			.collect())
	}

	pub fn add_account(
		&self,
		id: AccountId,
		alias: Option<&str>,
		work: HostWork,
	) -> Result<AccountIdentity> {
		ensure!(
			work == HostWork::Idle,
			"未确认后台任务、审批和写操作状态，暂不新增账号"
		);
		ensure!(!id.is_primary(), "主号 A 已内置，无需重复登记");
		let alias = Self::check_alias(alias)?;
		let _lock = self.lock_exclusive()?;
		self.ensure_no_pending()?;
		let mut loaded = self.load_registry()?;
		ensure!(
			!loaded
				.accounts
				.iter()
				.any(|e| e.id.as_str().eq_ignore_ascii_case(id.as_str())),
			"账号 ID {id} 已存在"
		);
		self.ensure_idle_active_server(&loaded.accounts)?;
		self.hydrate_legacy_entries(&mut loaded);
		let before = self.snapshot_known_emails(&loaded);
		self.ensure_profile_dir(&id)?;
		let cli = self.agy_for(&id)?;
		let cwd = self.work_dir()?;
		let status = cli
			.command(&cwd)?
			.arg("login")
			.stdin(Stdio::inherit())
			.status()
			.context("无法发起官方授权")?;
		self.verify_others_unchanged(&before, None)?;
		ensure!(status.success(), "账号 {id} 的官方授权未成功");
		let signed = cli.signed_in(&cwd)?.context("授权完成后仍未检测到登录")?;
		self.ensure_no_email_collision(&loaded, &signed, None)?;
		let mut entry = AccountEntry {
			id: id.clone(),
			alias,
			role: AccountRole::Secondary,
			salt: None,
			fingerprint: None,
		};
		entry.set_email(&signed);
		loaded.accounts.push(entry.clone());
		self.save_registry(&loaded.accounts)?;
		Ok(Self::build_identity(
			&entry,
			AccountHealth::Ready,
			Some(&signed),
			IdentityVisibility::Masked,
		))
	}

	pub fn relogin(&self, id: &AccountId, work: HostWork) -> Result<AccountIdentity> {
		ensure!(
			work == HostWork::Idle,
			"未确认后台任务、审批和写操作状态，暂不重新授权"
		);
		let _lock = self.lock_exclusive()?;
		self.ensure_no_pending()?;
		let mut loaded = self.load_registry()?;
		ensure!(
			loaded.accounts.iter().any(|e| e.id == *id),
			"账号 {id} 未登记"
		);
		self.ensure_idle_active_server(&loaded.accounts)?;
		self.hydrate_legacy_entries(&mut loaded);
		let before = self.snapshot_known_emails(&loaded);
		if !id.is_primary() {
			self.ensure_profile_dir(id)?;
		}
		let cli = self.agy_for(id)?;
		let cwd = self.work_dir()?;
		let status = cli
			.command(&cwd)?
			.arg("login")
			.stdin(Stdio::inherit())
			.status()
			.context("无法发起官方授权")?;
		self.verify_others_unchanged(&before, Some(id))?;
		ensure!(status.success(), "账号 {id} 的官方授权未成功");
		let signed = cli.signed_in(&cwd)?.context("授权完成后仍未检测到登录")?;
		self.ensure_no_email_collision(&loaded, &signed, Some(id))?;
		let pos = loaded
			.accounts
			.iter()
			.position(|e| e.id == *id)
			.context("账号已消失")?;
		loaded.accounts[pos].set_email(&signed);
		self.save_registry(&loaded.accounts)?;
		Ok(Self::build_identity(
			&loaded.accounts[pos],
			AccountHealth::Ready,
			Some(&signed),
			IdentityVisibility::Masked,
		))
	}

	pub fn set_alias(&self, id: &AccountId, alias: Option<&str>) -> Result<AccountIdentity> {
		let alias = Self::check_alias(alias)?;
		let _lock = self.lock_exclusive()?;
		self.ensure_no_pending()?;
		let mut loaded = self.load_registry()?;
		self.hydrate_legacy_entries(&mut loaded);
		let pos = loaded
			.accounts
			.iter()
			.position(|e| e.id == *id)
			.with_context(|| format!("账号 {id} 未登记"))?;
		loaded.accounts[pos].alias = alias;
		self.save_registry(&loaded.accounts)?;
		Ok(Self::build_identity(
			&loaded.accounts[pos],
			AccountHealth::Ready,
			None,
			IdentityVisibility::Masked,
		))
	}

	pub fn remove_account(&self, id: &AccountId, delete_dir: bool) -> Result<()> {
		ensure!(!id.is_primary(), "禁止删除主号 A");
		let _lock = self.lock_exclusive()?;
		self.ensure_no_pending()?;
		let mut loaded = self.load_registry()?;
		let pos = loaded
			.accounts
			.iter()
			.position(|e| e.id == *id)
			.with_context(|| format!("账号 {id} 未登记"))?;
		self.hydrate_legacy_entries(&mut loaded);
		let dir = self.profile_dir(id);
		let mut blockers: Vec<String> = Vec::new();
		if dir.join(".seren-visit.json").symlink_metadata().is_ok() {
			blockers.push("仍存在未结束的访问期清单".to_owned());
		}
		if let Err(e) = self.ensure_daemon_not_pointing_to(id) {
			blockers.push(format!("{e:#}"));
		}
		if let (Some(current), _) = self.find_current_service(&loaded.accounts)
			&& current == *id
		{
			blockers.push("是当前活跃服务".to_owned());
		}
		if dir.is_dir() && !dir.is_symlink() {
			let cwd = self.work_dir()?;
			match self.agy_for(id).and_then(|cli| cli.service(&cwd)) {
				Ok(Some(_)) => blockers.push("共享服务仍在运行".to_owned()),
				Ok(None) => {}
				Err(e) => blockers.push(format!("无法核实服务状态：{e:#}")),
			}
			if let Err(e) = self.ensure_no_symlink_refs(&loaded.accounts, id) {
				blockers.push(format!("{e:#}"));
			}
		}
		if !blockers.is_empty() {
			bail!("拒绝删除账号 {id}：{}", blockers.join("；"));
		}
		loaded.accounts.remove(pos);
		self.save_registry(&loaded.accounts)?;
		if delete_dir && dir.exists() {
			ensure!(!dir.is_symlink(), "拒绝删除符号链接目录");
			fs::remove_dir_all(&dir).with_context(|| format!("无法删除账号 {id} 的目录"))?;
		}
		Ok(())
	}

	fn ensure_daemon_not_pointing_to(&self, id: &AccountId) -> Result<()> {
		let Ok(a_base) = self.base_for(&AccountId::primary()) else {
			return Ok(());
		};
		let daemon = a_base.join("daemon");
		if daemon.is_symlink()
			&& let Ok(link) = fs::read_link(&daemon)
		{
			let target = self.profile_dir(id).join(".gemini/antigravity-cli/daemon");
			let same = link == target
				|| (daemon.canonicalize().is_ok()
					&& daemon.canonicalize().ok() == target.canonicalize().ok());
			ensure!(!same, "主号 daemon 发现路径仍指向账号 {id}，拒绝删除");
		}
		Ok(())
	}

	fn ensure_no_symlink_refs(
		&self,
		entries: &[AccountEntry],
		target_id: &AccountId,
	) -> Result<()> {
		let target_conv = self
			.profile_dir(target_id)
			.join(".gemini/antigravity-cli/conversations");
		let target_canon = target_conv.canonicalize().ok();
		let mut refs: Vec<(AccountId, usize)> = Vec::new();
		for entry in entries.iter().filter(|e| e.id != *target_id) {
			let Ok(base) = self.base_for(&entry.id) else {
				continue;
			};
			let conv = base.join("conversations");
			if !conv.is_dir() {
				continue;
			}
			let mut count = 0usize;
			for item in fs::read_dir(&conv)? {
				let path = item?.path();
				if !path.is_symlink() {
					continue;
				}
				let Ok(link) = fs::read_link(&path) else {
					continue;
				};
				let resolved = if link.is_absolute() {
					link
				} else {
					conv.join(&link)
				};
				let points_to_target = resolved.starts_with(&target_conv)
					|| target_canon.as_ref().is_some_and(|canon| {
						resolved
							.parent()
							.and_then(|p| p.canonicalize().ok())
							.is_some_and(|pc| pc == *canon)
					});
				if points_to_target {
					count += 1;
				}
			}
			if count > 0 {
				refs.push((entry.id.clone(), count));
			}
		}
		if !refs.is_empty() {
			let detail = refs
				.iter()
				.map(|(acc, n)| format!("{acc}({n})"))
				.collect::<Vec<_>>()
				.join("、");
			bail!("账号 {target_id} 仍有被其他账号链接引用的会话原件：{detail}，拒绝删除");
		}
		Ok(())
	}

	fn ensure_idle_active_server(&self, entries: &[AccountEntry]) -> Result<()> {
		let (current, err) = self.find_current_service(entries);
		if let Some(reason) = err {
			bail!("无法确认共享服务状态：{reason}");
		}
		if let Some(acc) = current {
			let live = self.agy_for(&acc)?.server(&self.work_dir()?)?;
			ensure!(
				live.active == 0,
				"共享服务（账号 {acc}）还有活跃任务，未发起授权"
			);
		}
		Ok(())
	}

	fn snapshot_known_emails(&self, loaded: &LoadedRegistry) -> BTreeMap<AccountId, String> {
		let Ok(cwd) = self.work_dir() else {
			return BTreeMap::new();
		};
		let mut out = BTreeMap::new();
		for entry in &loaded.accounts {
			if let Ok(cli) = self.agy_for(&entry.id)
				&& let Ok(Some(addr)) = cli.signed_in(&cwd)
			{
				out.insert(entry.id.clone(), addr);
			}
		}
		out
	}

	fn verify_others_unchanged(
		&self,
		before: &BTreeMap<AccountId, String>,
		skip: Option<&AccountId>,
	) -> Result<()> {
		let cwd = self.work_dir()?;
		for (acc, prev) in before {
			if skip == Some(acc) {
				continue;
			}
			let now = self
				.agy_for(acc)
				.and_then(|cli| cli.signed_in(&cwd))
				.with_context(|| format!("授权后无法复核账号 {acc} 的登录"))?;
			ensure!(
				now.as_deref() == Some(prev.as_str()),
				"授权过程中账号 {acc} 的登录被覆盖或变化"
			);
		}
		Ok(())
	}

	fn ensure_no_email_collision(
		&self,
		loaded: &LoadedRegistry,
		candidate: &str,
		skip: Option<&AccountId>,
	) -> Result<()> {
		let cwd = self.work_dir()?;
		for entry in &loaded.accounts {
			if skip == Some(&entry.id) {
				continue;
			}
			if entry.verify_email(candidate) {
				bail!("DuplicateAccount: 新登录与已登记账号 {} 相同", entry.id);
			}
			if let Ok(cli) = self.agy_for(&entry.id)
				&& let Ok(Some(other)) = cli.signed_in(&cwd)
				&& other == candidate
			{
				bail!("DuplicateAccount: 新登录与已登记账号 {} 相同", entry.id);
			}
		}
		Ok(())
	}
}
