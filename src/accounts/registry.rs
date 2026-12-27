mod manage;

use std::{
	collections::BTreeMap,
	fs::{self, File},
	io::Write,
	os::unix::fs::MetadataExt,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;
use uuid::Uuid;

use super::{AccountHealth, AccountId, AccountPool, AccountRole};

const REGISTRY_VERSION: u8 = 1;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AccountEntry {
	pub id: AccountId,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub alias: Option<String>,
	pub role: AccountRole,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub salt: Option<Uuid>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub fingerprint: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegistryFile {
	pub version: u8,
	pub accounts: Vec<AccountEntry>,
}

#[derive(Clone, Deserialize)]
pub(crate) struct LegacyBinding {
	pub salt: Uuid,
	pub fingerprint: String,
}

pub(crate) struct LoadedRegistry {
	pub accounts: Vec<AccountEntry>,
	pub from_legacy: bool,
	pub legacy_pair: Option<LegacyBinding>,
}

pub(crate) fn email_digest(salt: Uuid, email: &str) -> String {
	format!(
		"{:x}",
		Sha256::new()
			.chain_update(salt.as_bytes())
			.chain_update(email.as_bytes())
			.finalize()
	)
}

pub(crate) fn legacy_pair_digest(salt: Uuid, a: &str, b: &str) -> String {
	format!(
		"{:x}",
		Sha256::new()
			.chain_update(salt.as_bytes())
			.chain_update(a.as_bytes())
			.chain_update([0])
			.chain_update(b.as_bytes())
			.finalize()
	)
}

impl AccountEntry {
	pub(crate) fn verify_email(&self, email: &str) -> bool {
		match (self.salt, self.fingerprint.as_deref()) {
			(Some(salt), Some(fp)) => email_digest(salt, email) == fp,
			_ => false,
		}
	}

	pub(crate) fn set_email(&mut self, email: &str) {
		let salt = Uuid::new_v4();
		self.salt = Some(salt);
		self.fingerprint = Some(email_digest(salt, email));
	}

	pub(crate) fn binding_digest(&self) -> Result<[u8; 32]> {
		let salt = self
			.salt
			.with_context(|| format!("账号 {} 缺少身份绑定记录", self.id))?;
		let fp = self
			.fingerprint
			.as_deref()
			.with_context(|| format!("账号 {} 缺少身份指纹", self.id))?;
		Ok(Sha256::new()
			.chain_update(self.id.as_str().as_bytes())
			.chain_update([0])
			.chain_update(salt.as_bytes())
			.chain_update(fp.as_bytes())
			.finalize()
			.into())
	}
}

impl AccountPool {
	pub(crate) fn load_registry(&self) -> Result<LoadedRegistry> {
		let path = self.registry_path();
		match path.symlink_metadata() {
			Ok(meta) => {
				ensure!(
					meta.is_file() && meta.mode() & 0o077 == 0,
					"账号注册表类型或权限异常"
				);
				let raw = fs::read(&path)?;
				let reg: RegistryFile =
					serde_json::from_slice(&raw).context("无法解析账号注册表")?;
				ensure!(reg.version == REGISTRY_VERSION, "不支持的账号注册表版本");
				ensure!(
					reg.accounts.iter().any(|a| a.id.is_primary()),
					"账号注册表缺少主号 A"
				);
				let mut seen = BTreeMap::new();
				for entry in &reg.accounts {
					let key = entry.id.as_str().to_ascii_lowercase();
					ensure!(
						seen.insert(key, ()).is_none(),
						"账号注册表存在冲突 ID: {}",
						entry.id
					);
				}
				let needs_legacy_pair = reg
					.accounts
					.iter()
					.filter(|a| a.id.is_primary() || a.id.as_str() == "B")
					.any(|a| a.fingerprint.is_none());
				let legacy_pair = if needs_legacy_pair {
					self.read_legacy_pair()?
				} else {
					None
				};
				Ok(LoadedRegistry {
					accounts: reg.accounts,
					from_legacy: false,
					legacy_pair,
				})
			}
			Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.load_legacy_registry(),
			Err(e) => Err(e.into()),
		}
	}

	fn read_legacy_pair(&self) -> Result<Option<LegacyBinding>> {
		let b_dir = self.legacy_b_dir();
		if b_dir.is_dir() && !b_dir.is_symlink() {
			let pair_path = b_dir.join(".seren-pair.json");
			if pair_path.is_file() && !pair_path.is_symlink() {
				let bytes = fs::read(&pair_path)?;
				return Ok(Some(
					serde_json::from_slice::<LegacyBinding>(&bytes)
						.context("无法读取旧双账号绑定文件")?,
				));
			}
		}
		Ok(None)
	}

	fn load_legacy_registry(&self) -> Result<LoadedRegistry> {
		let mut accounts = vec![AccountEntry {
			id: AccountId::primary(),
			alias: None,
			role: AccountRole::Primary,
			salt: None,
			fingerprint: None,
		}];
		let mut legacy_pair = None;
		let b_dir = self.legacy_b_dir();
		if b_dir.is_dir() && !b_dir.is_symlink() {
			accounts.push(AccountEntry {
				id: AccountId::secondary("B")?,
				alias: None,
				role: AccountRole::Secondary,
				salt: None,
				fingerprint: None,
			});
			legacy_pair = self.read_legacy_pair()?;
		}
		Ok(LoadedRegistry {
			accounts,
			from_legacy: true,
			legacy_pair,
		})
	}

	pub(crate) fn save_registry(&self, accounts: &[AccountEntry]) -> Result<()> {
		self.ensure_root()?;
		let payload = serde_json::to_vec_pretty(&RegistryFile {
			version: REGISTRY_VERSION,
			accounts: accounts.to_vec(),
		})?;
		let mut bytes = payload;
		bytes.push(b'\n');
		let mut tmp = NamedTempFile::new_in(&self.root)?;
		tmp.write_all(&bytes)?;
		tmp.as_file().sync_all()?;
		tmp.persist(self.registry_path())?;
		File::open(&self.root)?.sync_all()?;
		Ok(())
	}

	pub(crate) fn observe_all_emails(
		&self,
		loaded: &LoadedRegistry,
	) -> (
		BTreeMap<AccountId, Option<String>>,
		BTreeMap<AccountId, AccountHealth>,
	) {
		let mut emails: BTreeMap<AccountId, Option<String>> = BTreeMap::new();
		let mut healths: BTreeMap<AccountId, AccountHealth> = BTreeMap::new();
		let cwd = match self.work_dir() {
			Ok(d) => d,
			Err(e) => {
				for entry in &loaded.accounts {
					emails.insert(entry.id.clone(), None);
					healths.insert(
						entry.id.clone(),
						AccountHealth::Unavailable {
							reason: format!("{e:#}"),
						},
					);
				}
				return (emails, healths);
			}
		};
		for entry in &loaded.accounts {
			let res = self.agy_for(&entry.id).and_then(|cli| cli.signed_in(&cwd));
			match res {
				Ok(Some(addr)) => {
					let health = match (entry.salt, entry.fingerprint.as_deref()) {
						(Some(_), Some(_)) if !entry.verify_email(&addr) => {
							AccountHealth::IdentityDrifted
						}
						_ => AccountHealth::Ready,
					};
					emails.insert(entry.id.clone(), Some(addr));
					healths.insert(entry.id.clone(), health);
				}
				Ok(None) => {
					emails.insert(entry.id.clone(), None);
					healths.insert(entry.id.clone(), AccountHealth::SignedOut);
				}
				Err(e) => {
					emails.insert(entry.id.clone(), None);
					healths.insert(
						entry.id.clone(),
						AccountHealth::Unavailable {
							reason: format!("{e:#}"),
						},
					);
				}
			}
		}
		self.apply_legacy_pair_check(loaded, &emails, &mut healths);
		super::check_duplicates(&loaded.accounts, &emails, &mut healths);
		(emails, healths)
	}

	fn apply_legacy_pair_check(
		&self,
		loaded: &LoadedRegistry,
		emails: &BTreeMap<AccountId, Option<String>>,
		healths: &mut BTreeMap<AccountId, AccountHealth>,
	) {
		let Some(pair) = loaded.legacy_pair.as_ref() else {
			return;
		};
		let a_id = AccountId::primary();
		let Ok(b_id) = AccountId::secondary("B") else {
			return;
		};
		if let (Some(Some(a)), Some(Some(b))) = (emails.get(&a_id), emails.get(&b_id))
			&& legacy_pair_digest(pair.salt, a, b) != pair.fingerprint
		{
			healths.insert(a_id, AccountHealth::IdentityDrifted);
			healths.insert(b_id, AccountHealth::IdentityDrifted);
		}
	}

	pub(crate) fn hydrate_legacy_entries(&self, loaded: &mut LoadedRegistry) {
		if !loaded.from_legacy {
			return;
		}
		let (emails, healths) = self.observe_all_emails(loaded);
		for entry in &mut loaded.accounts {
			if entry.fingerprint.is_some() {
				continue;
			}
			if healths.get(&entry.id) == Some(&AccountHealth::Ready)
				&& let Some(Some(addr)) = emails.get(&entry.id)
			{
				entry.set_email(addr);
			}
		}
	}
}
