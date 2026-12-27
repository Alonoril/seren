mod query;
mod registry;
mod route;
mod switch;

use std::{
	collections::BTreeMap,
	fmt,
	fs::{DirBuilder, File, OpenOptions},
	os::unix::fs::DirBuilderExt,
	path::{Path, PathBuf},
	str::FromStr,
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::Agy;

pub use query::{AccountModels, AccountOverview, AccountQuota, MultiOverview, QueryOutcome};
pub use switch::{AccountRecoveryEvent, AccountSwitchReport};

pub const PRIMARY_ID: &str = "A";

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccountId(String);

impl AccountId {
	pub fn primary() -> Self {
		Self(PRIMARY_ID.to_owned())
	}

	pub fn is_primary(&self) -> bool {
		self.0 == PRIMARY_ID
	}

	pub fn as_str(&self) -> &str {
		&self.0
	}

	pub fn new(raw: &str) -> Result<Self> {
		ensure!(
			!raw.is_empty() && raw.len() <= 32,
			"账号 ID 长度必须在 1 到 32 个字符之间"
		);
		ensure!(
			!raw.starts_with(['.', '-'])
				&& raw
					.bytes()
					.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
			"账号 ID 只能包含 ASCII 字母、数字、下划线或连字符，且不能以 . 或 - 开头"
		);
		if raw.eq_ignore_ascii_case(PRIMARY_ID) {
			return Ok(Self::primary());
		}
		Ok(Self(raw.to_owned()))
	}

	pub fn secondary(raw: &str) -> Result<Self> {
		let id = Self::new(raw)?;
		ensure!(!id.is_primary(), "主号 A 已保留，请为副号指定其他 ID");
		Ok(id)
	}
}

impl fmt::Debug for AccountId {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_tuple("AccountId").field(&self.0).finish()
	}
}

impl fmt::Display for AccountId {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&self.0)
	}
}

impl FromStr for AccountId {
	type Err = anyhow::Error;
	fn from_str(s: &str) -> Result<Self> {
		Self::new(s)
	}
}

impl Serialize for AccountId {
	fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
		serializer.serialize_str(&self.0)
	}
}

impl<'de> Deserialize<'de> for AccountId {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
		let raw = String::deserialize(deserializer)?;
		Self::new(&raw).map_err(serde::de::Error::custom)
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountRole {
	Primary,
	Secondary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IdentityVisibility {
	#[default]
	Masked,
	Raw,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AccountHealth {
	Ready,
	SignedOut,
	IdentityDrifted,
	DuplicateAccount { conflicts_with: AccountId },
	Unavailable { reason: String },
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct AccountIdentity {
	pub id: AccountId,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub alias: Option<String>,
	pub role: AccountRole,
	pub health: AccountHealth,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub masked_email: Option<String>,
	#[serde(skip_serializing_if = "Option::is_none")]
	pub email: Option<String>,
}

impl fmt::Debug for AccountIdentity {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("AccountIdentity")
			.field("id", &self.id)
			.field("alias", &self.alias)
			.field("role", &self.role)
			.field("health", &self.health)
			.field("masked_email", &self.masked_email)
			.field("email", &self.email.as_ref().map(|_| "<redacted>"))
			.finish()
	}
}

/// Mask a verified email for display without leaking the full local part.
pub fn mask_email(email: &str) -> String {
	let Some((local, domain)) = email.split_once('@') else {
		return "***".to_owned();
	};
	let chars: Vec<char> = local.chars().collect();
	let prefix: String = match chars.len() {
		0 | 1 => return format!("***@{domain}"),
		2 => chars[..1].iter().collect(),
		_ => chars[..2].iter().collect(),
	};
	format!("{prefix}***@{domain}")
}

pub(crate) struct PoolLock {
	_pool: File,
	_legacy_b: Option<File>,
}

/// Multi-account manager backed by `$HOME` (primary `A`) and `root/profiles/<id>/`.
pub struct AccountPool {
	pub(crate) agy: Agy,
	pub(crate) root: PathBuf,
}

impl AccountPool {
	pub fn new(agy: Agy, root: PathBuf) -> Self {
		Self { agy, root }
	}

	pub fn default_root(home: &Path) -> PathBuf {
		home.join("Library/Application Support/Seren")
	}

	pub(crate) fn ensure_root(&self) -> Result<()> {
		ensure!(self.root.is_absolute(), "Seren 根目录必须为绝对路径");
		if self.root.symlink_metadata().is_ok() {
			ensure!(
				self.root.is_dir() && !self.root.is_symlink(),
				"Seren 根目录不能是符号链接或非目录"
			);
			return Ok(());
		}
		DirBuilder::new()
			.recursive(true)
			.mode(0o700)
			.create(&self.root)?;
		Ok(())
	}

	pub(crate) fn profiles_dir(&self) -> PathBuf {
		self.root.join("profiles")
	}

	pub(crate) fn registry_path(&self) -> PathBuf {
		self.root.join("accounts.json")
	}

	pub(crate) fn pending_path(&self) -> PathBuf {
		self.root.join(".seren-recovery.json")
	}

	pub(crate) fn profile_dir(&self, id: &AccountId) -> PathBuf {
		self.profiles_dir().join(id.as_str())
	}

	pub(crate) fn legacy_b_dir(&self) -> PathBuf {
		self.profiles_dir().join("B")
	}

	pub(crate) fn legacy_pending_path(&self) -> PathBuf {
		self.legacy_b_dir().join(".seren-recovery.json")
	}

	pub(crate) fn has_any_pending(&self) -> bool {
		self.pending_path().symlink_metadata().is_ok()
			|| self.legacy_pending_path().symlink_metadata().is_ok()
	}

	pub(crate) fn ensure_no_pending(&self) -> Result<()> {
		ensure!(
			!self.has_any_pending(),
			"存在未完成的恢复任务，请先执行恢复"
		);
		Ok(())
	}

	pub(crate) fn lock_shared(&self) -> Result<PoolLock> {
		self.ensure_root()?;
		let pool = OpenOptions::new()
			.read(true)
			.write(true)
			.create(true)
			.truncate(false)
			.open(self.root.join(".seren-pool.lock"))?;
		pool.try_lock_shared()
			.context("正在切换或维护账号，暂不能并发查询")?;
		let legacy_lock = self.legacy_b_dir().join(".seren-probe.lock");
		let legacy_b = match OpenOptions::new().read(true).open(&legacy_lock) {
			Ok(file) => {
				file.try_lock_shared()
					.context("旧双账号操作正在执行，暂不能并发查询")?;
				Some(file)
			}
			Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
			Err(e) => return Err(e.into()),
		};
		Ok(PoolLock {
			_pool: pool,
			_legacy_b: legacy_b,
		})
	}

	pub(crate) fn lock_exclusive(&self) -> Result<PoolLock> {
		self.ensure_root()?;
		let pool = OpenOptions::new()
			.read(true)
			.write(true)
			.create(true)
			.truncate(false)
			.open(self.root.join(".seren-pool.lock"))?;
		pool.try_lock()
			.context("已有账号查询、登录或切换操作正在执行")?;
		let b_dir = self.legacy_b_dir();
		let legacy_b = if b_dir.is_dir() && !b_dir.is_symlink() {
			let file = OpenOptions::new()
				.read(true)
				.write(true)
				.create(true)
				.truncate(false)
				.open(b_dir.join(".seren-probe.lock"))?;
			file.try_lock()
				.context("旧双账号操作正在执行，请稍后再试")?;
			Some(file)
		} else {
			None
		};
		Ok(PoolLock {
			_pool: pool,
			_legacy_b: legacy_b,
		})
	}

	pub(crate) fn primary_home(&self) -> Result<PathBuf> {
		let home = PathBuf::from(std::env::var_os("HOME").context("缺少 HOME")?);
		ensure!(home.is_absolute() && home.is_dir(), "主号 HOME 目录不可用");
		Ok(home)
	}

	pub(crate) fn home_for(&self, id: &AccountId) -> Result<PathBuf> {
		if id.is_primary() {
			self.primary_home()
		} else {
			let dir = self.profile_dir(id);
			ensure!(
				dir.is_absolute() && dir.is_dir() && !dir.is_symlink(),
				"账号 {id} 的隔离目录不存在或为符号链接"
			);
			Ok(dir)
		}
	}

	pub(crate) fn base_for(&self, id: &AccountId) -> Result<PathBuf> {
		Ok(self.home_for(id)?.join(".gemini/antigravity-cli"))
	}

	pub(crate) fn agy_for(&self, id: &AccountId) -> Result<Agy> {
		if id.is_primary() {
			Ok(self.agy.clone())
		} else {
			Ok(self.agy.in_home(self.home_for(id)?))
		}
	}

	pub(crate) fn work_dir(&self) -> Result<PathBuf> {
		self.ensure_root()?;
		Ok(self.root.clone())
	}

	pub(crate) fn ensure_profile_dir(&self, id: &AccountId) -> Result<PathBuf> {
		ensure!(!id.is_primary(), "主号目录由系统管理");
		let profiles = self.profiles_dir();
		if profiles.symlink_metadata().is_ok() {
			ensure!(
				profiles.is_dir() && !profiles.is_symlink(),
				"profiles 目录不能是符号链接"
			);
		} else {
			DirBuilder::new()
				.recursive(true)
				.mode(0o700)
				.create(&profiles)?;
		}
		let dir = self.profile_dir(id);
		if dir.symlink_metadata().is_ok() {
			ensure!(
				dir.is_dir() && !dir.is_symlink(),
				"账号 {id} 目录不能是符号链接或非目录"
			);
		} else {
			DirBuilder::new().mode(0o700).create(&dir)?;
		}
		Ok(dir)
	}

	pub(crate) fn check_alias(alias: Option<&str>) -> Result<Option<String>> {
		let Some(raw) = alias else {
			return Ok(None);
		};
		let trimmed = raw.trim();
		if trimmed.is_empty() {
			return Ok(None);
		}
		ensure!(
			trimmed.chars().count() <= 64 && !trimmed.chars().any(char::is_control),
			"别名长度不能超过 64 个字符，且不能包含控制字符"
		);
		Ok(Some(trimmed.to_owned()))
	}

	pub(crate) fn build_identity(
		entry: &registry::AccountEntry,
		health: AccountHealth,
		raw_email: Option<&str>,
		visibility: IdentityVisibility,
	) -> AccountIdentity {
		let (masked_email, email) = match raw_email {
			Some(addr) => (
				Some(mask_email(addr)),
				(visibility == IdentityVisibility::Raw).then(|| addr.to_owned()),
			),
			None => (None, None),
		};
		AccountIdentity {
			id: entry.id.clone(),
			alias: entry.alias.clone(),
			role: entry.role,
			health,
			masked_email,
			email,
		}
	}

	pub(crate) fn find_current_service(
		&self,
		entries: &[registry::AccountEntry],
	) -> (Option<AccountId>, Option<String>) {
		let a_base = match self.base_for(&AccountId::primary()) {
			Ok(p) => p,
			Err(e) => return (None, Some(format!("{e:#}"))),
		};
		let daemon = a_base.join("daemon");
		let owner = match detect_daemon_owner(self, entries, &daemon) {
			Ok(Some(id)) => id,
			Ok(None) => return (None, None),
			Err(e) => return (None, Some(format!("{e:#}"))),
		};
		let cli = match self.agy_for(&owner) {
			Ok(c) => c,
			Err(e) => return (None, Some(format!("{e:#}"))),
		};
		let cwd = match self.work_dir() {
			Ok(d) => d,
			Err(e) => return (None, Some(format!("{e:#}"))),
		};
		match cli.service(&cwd) {
			Ok(Some(live)) if live.is_authenticated() => (Some(owner), None),
			Ok(Some(_)) => (None, Some("共享服务未通过认证".to_owned())),
			Ok(None) => (None, None),
			Err(e) => (None, Some(format!("{e:#}"))),
		}
	}
}

fn detect_daemon_owner(
	pool: &AccountPool,
	entries: &[registry::AccountEntry],
	daemon: &Path,
) -> Result<Option<AccountId>> {
	let meta = match daemon.symlink_metadata() {
		Ok(m) => m,
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
		Err(e) => return Err(e.into()),
	};
	if meta.file_type().is_dir() {
		return Ok(Some(AccountId::primary()));
	}
	if !meta.file_type().is_symlink() {
		bail!("主号 daemon 路径异常");
	}
	let link = std::fs::read_link(daemon)?;
	let canon = daemon.canonicalize().ok();
	for entry in entries.iter().filter(|e| !e.id.is_primary()) {
		let target = pool
			.profile_dir(&entry.id)
			.join(".gemini/antigravity-cli/daemon");
		if link == target || (canon.is_some() && target.canonicalize().ok() == canon) {
			return Ok(Some(entry.id.clone()));
		}
	}
	bail!("主号 daemon 符号链接指向未知账号目录")
}

pub(crate) fn check_duplicates(
	entries: &[registry::AccountEntry],
	emails: &BTreeMap<AccountId, Option<String>>,
	healths: &mut BTreeMap<AccountId, AccountHealth>,
) {
	let mut seen: BTreeMap<&str, &AccountId> = BTreeMap::new();
	for entry in entries {
		if healths.get(&entry.id) != Some(&AccountHealth::Ready) {
			continue;
		}
		let Some(Some(email)) = emails.get(&entry.id) else {
			continue;
		};
		if let Some(&first) = seen.get(email.as_str()) {
			healths.insert(
				entry.id.clone(),
				AccountHealth::DuplicateAccount {
					conflicts_with: first.clone(),
				},
			);
		} else {
			seen.insert(email.as_str(), &entry.id);
		}
	}
}
