use super::Profile;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
	collections::BTreeSet,
	fs::{self, File},
	io::Write,
	os::unix::fs::{OpenOptionsExt, symlink},
	path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Serialize, Deserialize, Default)]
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
	created: Vec<(PathBuf, PathBuf)>,
	removed: Vec<(PathBuf, PathBuf)>,
	wrote_manifest: bool,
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
			created: Vec::new(),
			removed: Vec::new(),
			wrote_manifest: false,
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

	pub fn bring_back(&mut self) -> Result<()> {
		ensure!(
			self.additions
				== originals(&self.b)?
					.difference(&self.visit.existing)
					.copied()
					.collect(),
			"B 会话在切换期间发生变化"
		);
		for &id in &self.additions {
			let src = db(&self.b, id);
			let dst = db(&self.a, id);
			vacant(&dst)?;
			symlink(&src, &dst)?;
			self.created.push((dst, src));
		}
		Ok(())
	}
	pub fn added(&self) -> usize {
		self.additions.len()
	}
	pub fn share(&mut self) -> Result<()> {
		ensure!(self.visit.existing == originals(&self.b)?, "B 会话基线变化");
		let mut file = File::options()
			.create_new(true)
			.write(true)
			.mode(0o600)
			.open(&self.manifest)?;
		self.wrote_manifest = true;
		file.write_all(&serde_json::to_vec(&self.visit)?)?;
		file.sync_all()?;
		for &id in &self.visit.shared {
			let src = db(&self.a, id);
			let dst = db(&self.b, id);
			vacant(&dst)?;
			symlink(&src, &dst)?;
			self.created.push((dst, src));
		}
		Ok(())
	}

	pub fn undo(&self) -> Result<()> {
		for (dest, source) in &self.removed {
			symlink(source, dest)?;
		}
		for (dest, source) in &self.created {
			ensure!(linked(dest, source), "拒绝删除外部文件");
			fs::remove_file(dest)?;
		}
		if self.wrote_manifest {
			fs::remove_file(&self.manifest)?;
		}
		Ok(())
	}
	pub fn release(&mut self) -> Result<()> {
		for &id in &self.visit.shared {
			let dest = db(&self.b, id);
			if !absent(&dest)? {
				ensure!(linked(&dest, &db(&self.a, id)), "拒绝删除外部文件");
				fs::remove_file(&dest)?;
				self.removed.push((dest, db(&self.a, id)));
			}
		}
		if !absent(&self.manifest)? {
			fs::remove_file(&self.manifest)?;
		}
		Ok(())
	}

	pub fn points_to_b(&self) -> bool {
		linked(&self.daemon, &self.target)
	}
	pub fn point(&self, p: Profile) -> Result<()> {
		match p {
			Profile::B => {
				real(&self.target)?;
				if linked(&self.daemon, &self.target) {
					return real(&self.parked);
				}
				if absent(&self.parked)? {
					real(&self.daemon)?;
					fs::rename(&self.daemon, &self.parked)?;
				}
				ensure!(absent(&self.daemon)?, "服务路径被占用");
				symlink(&self.target, &self.daemon)?;
			}
			Profile::A => {
				if absent(&self.parked)? {
					return real(&self.daemon);
				}
				real(&self.parked)?;
				if linked(&self.daemon, &self.target) {
					fs::remove_file(&self.daemon)?;
				}
				ensure!(absent(&self.daemon)?, "拒绝覆盖已有服务目录");
				fs::rename(&self.parked, &self.daemon)?;
			}
		}
		Ok(())
	}
}

#[derive(PartialEq, Serialize)]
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
