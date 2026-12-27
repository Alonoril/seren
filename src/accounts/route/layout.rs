use std::{
	collections::{BTreeMap, BTreeSet},
	fs,
	path::Path,
};

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{MultiRoute, VisitState, absent, db, file_id, linked, originals, real, vacant};
use crate::accounts::AccountId;

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize, Debug)]
pub(in crate::accounts) enum MultiStep {
	StopSource,
	BringBack {
		id: Uuid,
		owner: AccountId,
	},
	WriteVisit(AccountId),
	Share {
		id: Uuid,
		owner: AccountId,
		to: AccountId,
	},
	StartTarget,
	ParkA,
	UnlinkDaemon(AccountId),
	LinkDaemon(AccountId),
	RestoreA,
	ConfirmTarget,
	Unshare {
		id: Uuid,
		owner: AccountId,
		from: AccountId,
	},
	RemoveVisit(AccountId),
}

impl MultiStep {
	pub fn file_operation(&self) -> bool {
		!matches!(
			self,
			Self::StopSource | Self::StartTarget | Self::ConfirmTarget
		)
	}
}

type Identity = (u64, u64);

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::accounts) struct DbRecord {
	pub owner: AccountId,
	pub identity: Identity,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::accounts) struct MultiPlan {
	pub from_manifest: Option<Vec<u8>>,
	pub to_manifest: Option<Vec<u8>>,
	pub additions: BTreeSet<Uuid>,
	pub originals: BTreeMap<AccountId, BTreeSet<Uuid>>,
	pub pinned_links: BTreeMap<Uuid, AccountId>,
	pub a_dir: Identity,
	pub target_dirs: BTreeMap<AccountId, Option<Identity>>,
	pub databases: BTreeMap<Uuid, DbRecord>,
}

#[derive(Clone, Eq, PartialEq, Debug)]
enum Discovery {
	A,
	Parked,
	Linked(AccountId),
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Layout {
	discovery: Discovery,
	visits: BTreeMap<AccountId, bool>,
	links: BTreeSet<(AccountId, Uuid)>,
}

impl Layout {
	fn advance(&mut self, step: &MultiStep) {
		use MultiStep::*;
		match step {
			ParkA | UnlinkDaemon(_) => self.discovery = Discovery::Parked,
			LinkDaemon(acc) => self.discovery = Discovery::Linked(acc.clone()),
			RestoreA => self.discovery = Discovery::A,
			WriteVisit(acc) => {
				self.visits.insert(acc.clone(), true);
			}
			RemoveVisit(acc) => {
				self.visits.insert(acc.clone(), false);
			}
			Share { id, to, .. } => {
				self.links.insert((to.clone(), *id));
			}
			Unshare { id, from, .. } => {
				self.links.remove(&(from.clone(), *id));
			}
			BringBack { id, .. } => {
				self.links.insert((AccountId::primary(), *id));
			}
			StopSource | StartTarget | ConfirmTarget => {}
		}
	}
}

fn real_id(path: &Path) -> Result<Identity> {
	real(path)?;
	file_id(path)
}

fn db_id(path: &Path) -> Result<Identity> {
	ensure!(path.is_file() && !path.is_symlink(), "原始会话库不可确认");
	file_id(path)
}

impl MultiPlan {
	pub fn capture(
		r: &MultiRoute,
		from: &AccountId,
		to: &AccountId,
		sessions: &BTreeSet<Uuid>,
	) -> Result<Self> {
		let a_id = AccountId::primary();
		let a_dir = real_id(if from.is_primary() {
			&r.daemon
		} else {
			&r.parked
		})?;
		let mut target_dirs = BTreeMap::new();
		for acc in [from, to] {
			if !acc.is_primary() {
				let dir = r.daemon_of(acc)?;
				let id = if absent(&dir)? {
					None
				} else {
					Some(real_id(&dir)?)
				};
				target_dirs.insert(acc.clone(), id);
			}
		}
		let mut originals_map = BTreeMap::new();
		if let Some(fv) = &r.from_visit {
			let expected: BTreeSet<Uuid> = fv.existing.union(&r.additions).copied().collect();
			originals_map.insert(from.clone(), expected);
		}
		if let Some(tv) = &r.to_visit {
			originals_map.insert(to.clone(), tv.existing.clone());
		}
		let mut databases = BTreeMap::new();
		if let Some(fv) = &r.from_visit {
			for (&id, owner) in &fv.shared {
				let file = db(r.base(owner)?, id);
				databases.insert(
					id,
					DbRecord {
						owner: owner.clone(),
						identity: db_id(&file)?,
					},
				);
			}
		}
		for &id in &r.additions {
			let file = db(r.base(from)?, id);
			databases.insert(
				id,
				DbRecord {
					owner: from.clone(),
					identity: db_id(&file)?,
				},
			);
		}
		if let Some(tv) = &r.to_visit {
			for (&id, owner) in &tv.shared {
				let file = db(r.base(owner)?, id);
				databases.insert(
					id,
					DbRecord {
						owner: owner.clone(),
						identity: db_id(&file)?,
					},
				);
			}
		}
		for (&id, owner) in &r.pinned_links {
			let file = db(r.base(owner)?, id);
			databases.insert(
				id,
				DbRecord {
					owner: owner.clone(),
					identity: db_id(&file)?,
				},
			);
		}
		for &id in sessions {
			if let std::collections::btree_map::Entry::Vacant(slot) = databases.entry(id) {
				let owner = if from.is_primary() {
					a_id.clone()
				} else {
					from.clone()
				};
				let file = db(r.base(&owner)?, id);
				slot.insert(DbRecord {
					owner,
					identity: db_id(&file)?,
				});
			}
		}
		Ok(Self {
			from_manifest: r.from_manifest_raw.clone(),
			to_manifest: r.to_visit.as_ref().map(|v| v.encode(to)).transpose()?,
			additions: r.additions.clone(),
			originals: originals_map,
			pinned_links: r.pinned_links.clone(),
			a_dir,
			target_dirs,
			databases,
		})
	}

	pub fn involved_accounts(&self, from: &AccountId, to: &AccountId) -> Vec<AccountId> {
		let mut set = BTreeSet::new();
		set.insert(AccountId::primary());
		set.insert(from.clone());
		set.insert(to.clone());
		for rec in self.databases.values() {
			set.insert(rec.owner.clone());
		}
		set.into_iter().collect()
	}

	pub fn pin_target(&mut self, r: &MultiRoute, to: &AccountId) -> Result<()> {
		if to.is_primary() {
			return Ok(());
		}
		let current = real_id(&r.daemon_of(to)?)?;
		let slot = self.target_dirs.entry(to.clone()).or_insert(Some(current));
		ensure!(
			*slot.get_or_insert(current) == current,
			"目标服务目录已被替换"
		);
		Ok(())
	}

	pub fn attach(&self, route: &mut MultiRoute, from: &AccountId, to: &AccountId) -> Result<()> {
		if let Some(raw) = &self.from_manifest {
			route.from_visit = Some(VisitState::parse(raw)?);
			route.from_manifest_raw = Some(raw.clone());
			route.visit_bytes.insert(from.clone(), raw.clone());
		}
		if let Some(raw) = &self.to_manifest {
			route.to_visit = Some(VisitState::parse(raw)?);
			route.visit_bytes.insert(to.clone(), raw.clone());
		}
		route.additions = self.additions.clone();
		route.pinned_links = self.pinned_links.clone();
		Ok(())
	}

	pub fn steps(&self, from: &AccountId, to: &AccountId) -> Result<Vec<MultiStep>> {
		use MultiStep::*;
		let mut steps = vec![StopSource];
		if !from.is_primary() {
			for &id in &self.additions {
				steps.push(BringBack {
					id,
					owner: from.clone(),
				});
			}
		}
		if !to.is_primary() {
			let raw = self
				.to_manifest
				.as_deref()
				.ok_or_else(|| anyhow::anyhow!("缺少目标访问期清单"))?;
			let tv = VisitState::parse(raw)?;
			steps.push(WriteVisit(to.clone()));
			for (id, owner) in tv.shared {
				steps.push(Share {
					id,
					owner,
					to: to.clone(),
				});
			}
		}
		if from.is_primary() {
			steps.extend([StartTarget, ParkA, LinkDaemon(to.clone()), ConfirmTarget]);
		} else if to.is_primary() {
			steps.extend([
				UnlinkDaemon(from.clone()),
				RestoreA,
				StartTarget,
				ConfirmTarget,
			]);
		} else {
			steps.extend([
				StartTarget,
				UnlinkDaemon(from.clone()),
				LinkDaemon(to.clone()),
				ConfirmTarget,
			]);
		}
		if !from.is_primary() {
			let raw = self
				.from_manifest
				.as_deref()
				.ok_or_else(|| anyhow::anyhow!("缺少来源访问期清单"))?;
			let fv = VisitState::parse(raw)?;
			for (id, owner) in fv.shared {
				steps.push(Unshare {
					id,
					owner,
					from: from.clone(),
				});
			}
			steps.push(RemoveVisit(from.clone()));
		}
		Ok(steps)
	}

	fn initial(&self, from: &AccountId, to: &AccountId) -> Result<Layout> {
		let mut visits = BTreeMap::new();
		let mut links = BTreeSet::new();
		if !from.is_primary() {
			visits.insert(from.clone(), true);
			if let Some(raw) = &self.from_manifest {
				let fv = VisitState::parse(raw)?;
				for id in fv.shared.keys() {
					links.insert((from.clone(), *id));
				}
			}
		}
		if !to.is_primary() {
			visits.insert(to.clone(), false);
		}
		let discovery = if from.is_primary() {
			Discovery::A
		} else {
			Discovery::Linked(from.clone())
		};
		Ok(Layout {
			discovery,
			visits,
			links,
		})
	}

	fn observe_discovery(&self, r: &MultiRoute) -> Result<Discovery> {
		for (acc, expected) in &self.target_dirs {
			let dir = r.daemon_of(acc)?;
			if let Some(id) = expected {
				ensure!(real_id(&dir)? == *id, "账号 {acc} 的服务目录已被替换");
			} else if !absent(&dir)? {
				real(&dir)?;
			}
		}
		if absent(&r.parked)? {
			ensure!(real_id(&r.daemon)? == self.a_dir, "A 服务目录已被替换");
			return Ok(Discovery::A);
		}
		ensure!(real_id(&r.parked)? == self.a_dir, "暂存目录与原目录不符");
		ensure!(
			absent(&r.parked.join("cli-server.json"))?,
			"暂存目录仍有服务记录"
		);
		if absent(&r.daemon)? {
			return Ok(Discovery::Parked);
		}
		for acc in self.target_dirs.keys() {
			if r.points_to(acc) {
				return Ok(Discovery::Linked(acc.clone()));
			}
		}
		bail!("服务发现路径被未知目标占用")
	}

	fn observe(&self, r: &MultiRoute, from: &AccountId, to: &AccountId) -> Result<Layout> {
		let discovery = self.observe_discovery(r)?;
		let mut visits = BTreeMap::new();
		for (acc, raw_opt) in [(from, &self.from_manifest), (to, &self.to_manifest)] {
			if acc.is_primary() {
				continue;
			}
			let manifest = r.manifest_of(acc)?;
			let present = !absent(&manifest)?;
			if present {
				let expected = raw_opt
					.as_deref()
					.ok_or_else(|| anyhow::anyhow!("意外出现账号 {acc} 的访问期清单"))?;
				ensure!(
					!manifest.is_symlink()
						&& manifest.is_file()
						&& fs::read(&manifest)? == expected,
					"账号 {acc} 的访问期清单发生变化"
				);
			}
			visits.insert(acc.clone(), present);
		}
		for (acc, expected_set) in &self.originals {
			ensure!(
				originals(r.base(acc)?)? == *expected_set,
				"账号 {acc} 的会话原件集合变化"
			);
		}
		let mut links = BTreeSet::new();
		for (&id, rec) in &self.databases {
			let src = db(r.base(&rec.owner)?, id);
			ensure!(db_id(&src)? == rec.identity, "会话数据库 {id} 已被替换");
		}
		// Pinned brought-back links in A must remain intact
		let a_id = AccountId::primary();
		let a_base = r.base(&a_id)?;
		for (&id, owner) in &self.pinned_links {
			if !owner.is_primary() {
				ensure!(
					linked(&db(a_base, id), &db(r.base(owner)?, id)),
					"此前带回的会话链接 {id} 变化"
				);
			}
		}
		// Check BringBack candidate links in A
		for &id in &self.additions {
			let rec = self
				.databases
				.get(&id)
				.ok_or_else(|| anyhow::anyhow!("缺少新增会话记录 {id}"))?;
			let src = db(r.base(&rec.owner)?, id);
			let dst = db(a_base, id);
			if linked(&dst, &src) {
				links.insert((a_id.clone(), id));
			} else {
				vacant(&dst)?;
			}
		}
		// Check from/to share links
		for (acc, raw_opt) in [(from, &self.from_manifest), (to, &self.to_manifest)] {
			if acc.is_primary() {
				continue;
			}
			let Some(raw) = raw_opt else { continue };
			let visit = VisitState::parse(raw)?;
			let dst_base = r.base(acc)?;
			for (&id, owner) in &visit.shared {
				let src = db(r.base(owner)?, id);
				let dst = db(dst_base, id);
				if linked(&dst, &src) {
					links.insert((acc.clone(), id));
				} else {
					vacant(&dst)?;
				}
			}
		}
		Ok(Layout {
			discovery,
			visits,
			links,
		})
	}

	pub fn reconcile(
		&self,
		r: &MultiRoute,
		from: &AccountId,
		to: &AccountId,
		done: &[MultiStep],
		uncertain: Option<&MultiStep>,
	) -> Result<usize> {
		let observed = self.observe(r, from, to)?;
		let mut state = self.initial(from, to)?;
		for step in done {
			state.advance(step);
		}
		if state == observed {
			return Ok(done.len());
		}
		if let Some(step) = uncertain {
			state.advance(step);
			if state == observed {
				return Ok(done.len() + 1);
			}
		}
		bail!("目录、清单或链接与中断步骤不符，保留现场")
	}
}
