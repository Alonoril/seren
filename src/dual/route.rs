mod layout;
use super::Profile;
use anyhow::{Context, Result, ensure};
pub(super) use layout::{Plan, Step};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde::{Deserialize, Serialize};
use std::{
	collections::BTreeSet,
	fs::{self, File},
	io::Write,
	os::unix::fs::symlink,
	path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Visit {
	shared: BTreeSet<Uuid>,
	existing: BTreeSet<Uuid>,
}

pub(super) struct Route {
	pub a: PathBuf,
	pub b: PathBuf,
	daemon: PathBuf,
	parked: PathBuf,
	target: PathBuf,
	manifest: PathBuf,
	visit: Visit,
	additions: BTreeSet<Uuid>,
}

fn real(path: &Path) -> Result<()> {
	ensure!(
		path.is_dir() && path.canonicalize()? == path,
		"需要真实的 agy 数据目录"
	);
	Ok(())
}
fn absent(path: &Path) -> Result<bool> {
	match path.symlink_metadata() {
		Ok(_) => Ok(false),
		Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
		Err(e) => Err(e.into()),
	}
}
fn linked(path: &Path, source: &Path) -> bool {
	path.read_link().is_ok_and(|x| x == source)
}
fn db(base: &Path, id: Uuid) -> PathBuf {
	base.join("conversations").join(format!("{id}.db"))
}

fn originals(base: &Path) -> Result<BTreeSet<Uuid>> {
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
fn vacant(path: &Path) -> Result<()> {
	for ext in ["db", "db-wal", "db-shm", "db-journal"] {
		ensure!(
			absent(&path.with_extension(ext))?,
			"同 ID 会话文件冲突，保留原件"
		);
	}
	Ok(())
}
impl Route {
	pub fn new(home_b: &Path) -> Result<Self> {
		let a = PathBuf::from(std::env::var_os("HOME").context("缺少 HOME")?)
			.join(".gemini/antigravity-cli");
		let b = home_b.join(".gemini/antigravity-cli");
		for base in [&a, &b] {
			real(base)?;
			real(&base.join("conversations"))?;
		}
		ensure!(a != b, "账号目录重合");
		let daemon = a.join("daemon");
		let parked = a.join("daemon.seren-inactive");
		let target = b.join("daemon");
		let manifest = home_b.join(".seren-visit.json");
		if !absent(&target)? {
			real(&target)?;
		}
		Ok(Self {
			a,
			b,
			daemon,
			parked,
			target,
			manifest,
			visit: Visit::default(),
			additions: BTreeSet::new(),
		})
	}

	pub fn base(&self, p: Profile) -> &Path {
		match p {
			Profile::A => &self.a,
			Profile::B => &self.b,
		}
	}
	pub fn preflight(&mut self, from: Profile, ids: &BTreeSet<Uuid>) -> Result<()> {
		if from == Profile::A {
			real(&self.daemon)?;
			ensure!(
				absent(&self.parked)? && absent(&self.manifest)?,
				"存在未恢复的切换现场"
			);
			self.visit.existing = originals(&self.b)?;
			for &id in ids {
				let source = db(&self.a, id);
				let dest = db(&self.b, id);
				if linked(&source, &dest) && self.visit.existing.contains(&id) {
					continue;
				}
				vacant(&dest)?;
				ensure!(
					source.is_file() && !source.is_symlink(),
					"会话不存在或 B 已有同名数据库"
				);
				self.visit.shared.insert(id);
			}
		} else {
			real(&self.parked)?;
			ensure!(
				linked(&self.daemon, &self.target) && !self.manifest.is_symlink(),
				"无法确认原服务目录"
			);
			self.visit = serde_json::from_reader(File::open(&self.manifest)?)?;
			for &id in &self.visit.shared {
				let src = db(&self.a, id);
				ensure!(
					src.is_file() && !src.is_symlink() && linked(&db(&self.b, id), &src),
					"共享会话已变化"
				);
			}
			let current = originals(&self.b)?;
			self.additions = current.difference(&self.visit.existing).copied().collect();
			for &id in &self.additions {
				vacant(&db(&self.a, id))?;
			}
			for &id in ids {
				ensure!(
					self.visit.shared.contains(&id)
						|| self.additions.contains(&id)
						|| (current.contains(&id) && linked(&db(&self.a, id), &db(&self.b, id))),
					"存在未共享的 B 私有会话"
				);
			}
		}
		Ok(())
	}

	pub fn added(&self) -> usize {
		self.additions.len()
	}
	pub fn a_is_real(&self) -> bool {
		self.daemon.is_dir() && !self.daemon.is_symlink()
	}
	pub fn points_to_b(&self) -> bool {
		linked(&self.daemon, &self.target)
	}
}
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Origin {
	daemon: (u64, u64),
	databases: Vec<(u64, u64)>,
	visit: Option<((u64, u64), Vec<u8>)>,
}

fn file_id(path: &Path) -> Result<(u64, u64)> {
	use std::os::unix::fs::MetadataExt;
	let data = fs::metadata(path)?;
	Ok((data.dev(), data.ino()))
}

impl Route {
	pub fn origin(&self, from: Profile, ids: &BTreeSet<Uuid>) -> Result<Origin> {
		let visit = match from {
			Profile::A => {
				real(&self.daemon)?;
				ensure!(
					absent(&self.parked)? && absent(&self.manifest)?,
					"A 的服务路径未复原"
				);
				None
			}
			Profile::B => {
				real(&self.target)?;
				real(&self.parked)?;
				ensure!(
					self.points_to_b() && !self.manifest.is_symlink(),
					"B 的服务路径或访问期发生变化"
				);
				for &id in &self.visit.shared {
					ensure!(
						linked(&db(&self.b, id), &db(&self.a, id)),
						"B 的共享会话链接发生变化"
					);
				}
				Some((file_id(&self.parked)?, fs::read(&self.manifest)?))
			}
		};
		let databases = ids
			.iter()
			.map(|&id| file_id(&db(self.base(from), id)))
			.collect::<Result<_>>()?;
		Ok(Origin {
			daemon: file_id(&self.daemon)?,
			databases,
			visit,
		})
	}
}

// Each operation has one filesystem effect. A crash can leave the recorded
// intent either side of that effect. Inverses use the same guarded operations.
impl Route {
	fn link_file(&self, owner: Profile, id: Uuid, create: bool) -> Result<()> {
		let (src, dst) = match owner {
			Profile::A => (db(&self.a, id), db(&self.b, id)),
			Profile::B => (db(&self.b, id), db(&self.a, id)),
		};
		ensure!(src.is_file() && !src.is_symlink(), "原会话库缺失或被替换");
		if create {
			vacant(&dst)?;
			symlink(src, &dst)?;
		} else {
			ensure!(linked(&dst, &src), "拒绝删除未知会话链接");
			fs::remove_file(&dst)?;
		}
		sync_parent(&dst)
	}

	fn visit_file(&self, create: bool) -> Result<()> {
		let bytes = serde_json::to_vec(&self.visit)?;
		if create {
			let mut tmp =
				tempfile::NamedTempFile::new_in(self.manifest.parent().context("访问期目录缺失")?)?;
			tmp.write_all(&bytes)?;
			tmp.as_file().sync_all()?;
			tmp.persist_noclobber(&self.manifest)?;
		} else {
			ensure!(
				!self.manifest.is_symlink() && fs::read(&self.manifest)? == bytes,
				"访问期清单已被替换"
			);
			fs::remove_file(&self.manifest)?;
		}
		sync_parent(&self.manifest)
	}

	pub fn mutate(&self, step: Step, undo: bool) -> Result<()> {
		use Step::*;
		match (step, undo) {
			(WriteVisit, false) | (RemoveVisit, true) => self.visit_file(true),
			(WriteVisit, true) | (RemoveVisit, false) => self.visit_file(false),
			(Share(id), _) => self.link_file(Profile::A, id, !undo),
			(Unshare(id), _) => self.link_file(Profile::A, id, undo),
			(BringBack(id), _) => self.link_file(Profile::B, id, !undo),
			(ParkA, false) | (RestoreA, true) => {
				real(&self.daemon)?;
				ensure!(absent(&self.parked)?, "拒绝覆盖已有暂存目录");
				renameat_with(CWD, &self.daemon, CWD, &self.parked, RenameFlags::NOREPLACE)?;
				sync_parent(&self.daemon)
			}
			(RestoreA, false) | (ParkA, true) => {
				real(&self.parked)?;
				ensure!(absent(&self.daemon)?, "拒绝覆盖已有服务目录");
				renameat_with(CWD, &self.parked, CWD, &self.daemon, RenameFlags::NOREPLACE)?;
				sync_parent(&self.daemon)
			}
			(LinkB, false) | (UnlinkB, true) => {
				real(&self.target)?;
				real(&self.parked)?;
				symlink(&self.target, &self.daemon)?;
				sync_parent(&self.daemon)
			}
			(UnlinkB, false) | (LinkB, true) => {
				ensure!(self.points_to_b(), "拒绝删除未知服务链接");
				fs::remove_file(&self.daemon)?;
				sync_parent(&self.daemon)
			}
			(StopSource | StartTarget | ConfirmTarget, _) => anyhow::bail!("服务步骤不修改目录"),
		}
	}
}
fn sync_parent(path: &Path) -> Result<()> {
	File::open(path.parent().context("缺少父目录")?)?.sync_all()?;
	Ok(())
}
