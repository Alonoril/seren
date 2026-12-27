use std::{
	collections::{BTreeMap, BTreeSet},
	fs::{self, File},
	os::unix::fs::MetadataExt,
	path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::accounts::AccountId;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(in crate::accounts) struct VisitState {
	pub shared: BTreeMap<Uuid, AccountId>,
	pub existing: BTreeSet<Uuid>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyVisit {
	shared: BTreeSet<Uuid>,
	existing: BTreeSet<Uuid>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct V2Visit {
	version: u8,
	shared: BTreeMap<Uuid, AccountId>,
	existing: BTreeSet<Uuid>,
}

impl VisitState {
	pub fn parse(raw: &[u8]) -> Result<Self> {
		if let Ok(v2) = serde_json::from_slice::<V2Visit>(raw) {
			ensure!(v2.version == 2, "不支持的访问期清单版本");
			return Ok(Self {
				shared: v2.shared,
				existing: v2.existing,
			});
		}
		let v1: LegacyVisit = serde_json::from_slice(raw).context("无法解析访问期清单")?;
		Ok(Self {
			shared: v1
				.shared
				.into_iter()
				.map(|id| (id, AccountId::primary()))
				.collect(),
			existing: v1.existing,
		})
	}

	pub fn encode(&self, target: &AccountId) -> Result<Vec<u8>> {
		let all_primary = self.shared.values().all(AccountId::is_primary);
		if target.as_str() == "B" && all_primary {
			let v1 = LegacyVisit {
				shared: self.shared.keys().copied().collect(),
				existing: self.existing.clone(),
			};
			Ok(serde_json::to_vec(&v1)?)
		} else {
			let v2 = V2Visit {
				version: 2,
				shared: self.shared.clone(),
				existing: self.existing.clone(),
			};
			Ok(serde_json::to_vec(&v2)?)
		}
	}
}

pub(super) fn real(path: &Path) -> Result<()> {
	ensure!(
		path.is_dir() && path.canonicalize()? == path,
		"需要真实的 agy 数据目录"
	);
	Ok(())
}

pub(super) fn absent(path: &Path) -> Result<bool> {
	match path.symlink_metadata() {
		Ok(_) => Ok(false),
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
		Err(e) => Err(e.into()),
	}
}

pub(super) fn linked(path: &Path, source: &Path) -> bool {
	path.read_link().is_ok_and(|x| x == source)
}

pub(super) fn db(base: &Path, id: Uuid) -> PathBuf {
	base.join("conversations").join(format!("{id}.db"))
}

pub(super) fn file_id(path: &Path) -> Result<(u64, u64)> {
	let data = fs::metadata(path)?;
	Ok((data.dev(), data.ino()))
}

pub(super) fn originals(base: &Path) -> Result<BTreeSet<Uuid>> {
	let mut ids = BTreeSet::new();
	for entry in fs::read_dir(base.join("conversations"))? {
		let path = entry?.path();
		if path.extension().is_none_or(|x| x != "db") || path.is_symlink() {
			continue;
		}
		let name = path
			.file_stem()
			.and_then(|x| x.to_str())
			.context("无法识别数据库名")?;
		let id = Uuid::parse_str(name)?;
		ensure!(
			path.is_file() && id.to_string() == name && !id.is_nil(),
			"会话数据库无效"
		);
		ids.insert(id);
	}
	Ok(ids)
}

pub(super) fn vacant(path: &Path) -> Result<()> {
	for ext in ["db", "db-wal", "db-shm", "db-journal"] {
		ensure!(
			absent(&path.with_extension(ext))?,
			"同 ID 会话文件冲突，保留原件"
		);
	}
	Ok(())
}

pub(super) fn sync_parent(path: &Path) -> Result<()> {
	File::open(path.parent().context("缺少父目录")?)?.sync_all()?;
	Ok(())
}
