mod layout;
mod visit;

use std::{
	collections::{BTreeMap, BTreeSet},
	fs,
	io::Write,
	os::unix::fs::symlink,
	path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use uuid::Uuid;

use super::{AccountId, AccountPool};

pub(super) use layout::{MultiPlan, MultiStep};
pub(super) use visit::VisitState;
use visit::{absent, db, file_id, linked, originals, real, sync_parent, vacant};

pub(super) struct MultiRoute {
	pub bases: BTreeMap<AccountId, PathBuf>,
	pub homes: BTreeMap<AccountId, PathBuf>,
	pub daemon: PathBuf,
	pub parked: PathBuf,
	pub from_visit: Option<VisitState>,
	pub from_manifest_raw: Option<Vec<u8>>,
	pub to_visit: Option<VisitState>,
	pub visit_bytes: BTreeMap<AccountId, Vec<u8>>,
	pub additions: BTreeSet<Uuid>,
	pub pinned_links: BTreeMap<Uuid, AccountId>,
}

impl MultiRoute {
	pub fn new(pool: &AccountPool, ids: &[AccountId]) -> Result<Self> {
		let mut bases = BTreeMap::new();
		let mut homes = BTreeMap::new();
		for id in ids {
			let home = pool.home_for(id)?;
			let base = home.join(".gemini/antigravity-cli");
			real(&base)?;
			real(&base.join("conversations"))?;
			bases.insert(id.clone(), base);
			homes.insert(id.clone(), home);
		}
		let a_base = bases
			.get(&AccountId::primary())
			.context("缺少主号 A 目录")?;
		let daemon = a_base.join("daemon");
		let parked = a_base.join("daemon.seren-inactive");
		Ok(Self {
			bases,
			homes,
			daemon,
			parked,
			from_visit: None,
			from_manifest_raw: None,
			to_visit: None,
			visit_bytes: BTreeMap::new(),
			additions: BTreeSet::new(),
			pinned_links: BTreeMap::new(),
		})
	}

	pub fn base(&self, id: &AccountId) -> Result<&Path> {
		self.bases
			.get(id)
			.map(PathBuf::as_path)
			.with_context(|| format!("未知账号目录：{id}"))
	}

	pub fn daemon_of(&self, id: &AccountId) -> Result<PathBuf> {
		Ok(self.base(id)?.join("daemon"))
	}

	pub fn manifest_of(&self, id: &AccountId) -> Result<PathBuf> {
		ensure!(!id.is_primary(), "主号 A 不使用访问期清单");
		Ok(self
			.homes
			.get(id)
			.with_context(|| format!("未知账号：{id}"))?
			.join(".seren-visit.json"))
	}

	pub fn a_is_real(&self) -> bool {
		self.daemon.is_dir() && !self.daemon.is_symlink()
	}

	pub fn points_to(&self, id: &AccountId) -> bool {
		self.daemon_of(id)
			.is_ok_and(|target| linked(&self.daemon, &target))
	}

	fn find_owner_from_a(&self, id: Uuid) -> Result<AccountId> {
		let a_base = self.base(&AccountId::primary())?;
		let a_db = db(a_base, id);
		if a_db.is_file() && !a_db.is_symlink() {
			return Ok(AccountId::primary());
		}
		if a_db.is_symlink() {
			let link = fs::read_link(&a_db)?;
			for (acc, base) in &self.bases {
				if acc.is_primary() {
					continue;
				}
				let orig = db(base, id);
				if link == orig && orig.is_file() && !orig.is_symlink() {
					return Ok(acc.clone());
				}
			}
		}
		bail!("会话 {id} 原件不存在或指向未知账号")
	}

	pub fn preflight(
		&mut self,
		from: &AccountId,
		to: &AccountId,
		sessions: &BTreeSet<Uuid>,
	) -> Result<()> {
		ensure!(from != to, "来源与目标账号相同");
		let a_id = AccountId::primary();
		let a_base = self.base(&a_id)?.to_path_buf();
		// 1. Validate discovery path and source visit manifest
		if from.is_primary() {
			real(&self.daemon)?;
			ensure!(absent(&self.parked)?, "存在未恢复的暂存服务目录");
		} else {
			let from_target = self.daemon_of(from)?;
			real(&self.parked)?;
			real(&from_target)?;
			ensure!(
				linked(&self.daemon, &from_target),
				"无法确认来源服务发现路径"
			);
			let manifest = self.manifest_of(from)?;
			ensure!(
				manifest.is_file() && !manifest.is_symlink(),
				"来源账号 {from} 缺少访问期清单"
			);
			let raw = fs::read(&manifest)?;
			let visit = VisitState::parse(&raw)?;
			let from_base = self.base(from)?.to_path_buf();
			for (&id, owner) in &visit.shared {
				let src = db(self.base(owner)?, id);
				ensure!(
					src.is_file() && !src.is_symlink() && linked(&db(&from_base, id), &src),
					"来源账号 {from} 的共享会话链接已变化"
				);
			}
			let current = originals(&from_base)?;
			let additions: BTreeSet<Uuid> = current.difference(&visit.existing).copied().collect();
			for &id in &additions {
				vacant(&db(&a_base, id))?;
			}
			for &id in sessions {
				if visit.shared.contains_key(&id) || additions.contains(&id) {
					continue;
				}
				ensure!(
					current.contains(&id) && linked(&db(&a_base, id), &db(&from_base, id)),
					"存在未共享的 {from} 私有会话"
				);
			}
			self.from_visit = Some(visit);
			self.from_manifest_raw = Some(raw.clone());
			self.visit_bytes.insert(from.clone(), raw);
			self.additions = additions;
		}
		// 2. Validate target visit manifest & compute single-hop share links
		if !to.is_primary() {
			let to_target = self.daemon_of(to)?;
			if !absent(&to_target)? {
				real(&to_target)?;
			}
			let to_manifest = self.manifest_of(to)?;
			ensure!(
				absent(&to_manifest)?,
				"目标账号 {to} 存在未清理的访问期清单"
			);
			let to_base = self.base(to)?.to_path_buf();
			let existing = originals(&to_base)?;
			let mut shared = BTreeMap::new();
			for &id in sessions {
				let owner = self.resolve_session_owner(from, id)?;
				if owner == *to {
					let a_db = db(&a_base, id);
					let t_db = db(&to_base, id);
					ensure!(
						existing.contains(&id) && linked(&a_db, &t_db),
						"目标账号 {to} 已有同名私有会话，拒绝覆盖"
					);
					self.pinned_links.insert(id, owner);
					continue;
				}
				let src = db(self.base(&owner)?, id);
				ensure!(
					src.is_file() && !src.is_symlink(),
					"会话 {id} 原件不存在或被替换"
				);
				vacant(&db(&to_base, id))?;
				shared.insert(id, owner);
			}
			let visit = VisitState { shared, existing };
			self.visit_bytes.insert(to.clone(), visit.encode(to)?);
			self.to_visit = Some(visit);
		}
		// 3. Record existing brought-back links in A referenced by active sessions
		for &id in sessions {
			if let Ok(owner) = self.find_owner_from_a(id)
				&& !owner.is_primary()
			{
				self.pinned_links.insert(id, owner);
			}
		}
		Ok(())
	}

	fn resolve_session_owner(&self, from: &AccountId, id: Uuid) -> Result<AccountId> {
		if from.is_primary() {
			return self.find_owner_from_a(id);
		}
		if let Some(visit) = &self.from_visit
			&& let Some(owner) = visit.shared.get(&id)
		{
			return Ok(owner.clone());
		}
		if self.additions.contains(&id) {
			return Ok(from.clone());
		}
		let from_db = db(self.base(from)?, id);
		let a_db = db(self.base(&AccountId::primary())?, id);
		if from_db.is_file() && !from_db.is_symlink() && linked(&a_db, &from_db) {
			return Ok(from.clone());
		}
		bail!("无法确认会话 {id} 的真实原件归属")
	}

	pub fn added(&self) -> usize {
		self.additions.len()
	}

	pub fn origin(&self, from: &AccountId, ids: &BTreeSet<Uuid>) -> Result<MultiOrigin> {
		let visit = if from.is_primary() {
			real(&self.daemon)?;
			ensure!(absent(&self.parked)?, "主号服务路径未复原");
			None
		} else {
			let target = self.daemon_of(from)?;
			real(&target)?;
			real(&self.parked)?;
			ensure!(self.points_to(from), "来源服务发现路径变化");
			let manifest = self.manifest_of(from)?;
			ensure!(
				manifest.is_file() && !manifest.is_symlink(),
				"来源访问期清单异常"
			);
			if let Some(v) = &self.from_visit {
				let from_base = self.base(from)?;
				for (&id, owner) in &v.shared {
					ensure!(
						linked(&db(from_base, id), &db(self.base(owner)?, id)),
						"来源共享会话链接变化"
					);
				}
			}
			Some((file_id(&self.parked)?, fs::read(&manifest)?))
		};
		let mut databases = BTreeMap::new();
		for &id in ids {
			let owner = self.resolve_session_owner(from, id)?;
			let path = db(self.base(&owner)?, id);
			databases.insert(id, file_id(&path)?);
		}
		Ok(MultiOrigin {
			daemon: file_id(&self.daemon)?,
			databases,
			visit,
		})
	}

	pub fn link_file(
		&self,
		owner: &AccountId,
		dst_account: &AccountId,
		id: Uuid,
		create: bool,
	) -> Result<()> {
		ensure!(owner != dst_account, "禁止自环符号链接");
		let src = db(self.base(owner)?, id);
		let dst = db(self.base(dst_account)?, id);
		ensure!(src.is_file() && !src.is_symlink(), "原会话库缺失或被替换");
		if create {
			vacant(&dst)?;
			symlink(&src, &dst)?;
		} else {
			ensure!(linked(&dst, &src), "拒绝删除未知会话链接");
			fs::remove_file(&dst)?;
		}
		sync_parent(&dst)
	}

	pub fn visit_file(&self, account: &AccountId, bytes: &[u8], create: bool) -> Result<()> {
		let manifest = self.manifest_of(account)?;
		if create {
			let parent = manifest.parent().context("访问期目录缺失")?;
			let mut tmp = NamedTempFile::new_in(parent)?;
			tmp.write_all(bytes)?;
			tmp.as_file().sync_all()?;
			tmp.persist_noclobber(&manifest)?;
		} else {
			ensure!(
				!manifest.is_symlink() && fs::read(&manifest)? == bytes,
				"访问期清单已被替换"
			);
			fs::remove_file(&manifest)?;
		}
		sync_parent(&manifest)
	}

	pub fn mutate(&self, step: &MultiStep, undo: bool) -> Result<()> {
		use MultiStep::*;
		match (step, undo) {
			(WriteVisit(acc), false) | (RemoveVisit(acc), true) => {
				let bytes = self.expected_visit_bytes(acc)?;
				self.visit_file(acc, &bytes, true)
			}
			(WriteVisit(acc), true) | (RemoveVisit(acc), false) => {
				let bytes = self.expected_visit_bytes(acc)?;
				self.visit_file(acc, &bytes, false)
			}
			(Share { id, owner, to }, _) => self.link_file(owner, to, *id, !undo),
			(Unshare { id, owner, from }, _) => self.link_file(owner, from, *id, undo),
			(BringBack { id, owner }, _) => {
				self.link_file(owner, &AccountId::primary(), *id, !undo)
			}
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
			(LinkDaemon(acc), false) | (UnlinkDaemon(acc), true) => {
				let target = self.daemon_of(acc)?;
				real(&target)?;
				real(&self.parked)?;
				symlink(&target, &self.daemon)?;
				sync_parent(&self.daemon)
			}
			(UnlinkDaemon(acc), false) | (LinkDaemon(acc), true) => {
				ensure!(self.points_to(acc), "拒绝删除未知服务链接");
				fs::remove_file(&self.daemon)?;
				sync_parent(&self.daemon)
			}
			(StopSource | StartTarget | ConfirmTarget, _) => bail!("服务步骤不修改目录"),
		}
	}

	fn expected_visit_bytes(&self, acc: &AccountId) -> Result<Vec<u8>> {
		self.visit_bytes
			.get(acc)
			.cloned()
			.with_context(|| format!("缺少账号 {acc} 的访问期清单内容"))
	}
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct MultiOrigin {
	pub daemon: (u64, u64),
	pub databases: BTreeMap<Uuid, (u64, u64)>,
	pub visit: Option<((u64, u64), Vec<u8>)>,
}
