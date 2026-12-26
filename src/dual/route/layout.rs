use super::{Profile, Route, Visit, absent, db, file_id, linked, originals, real, vacant};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
	collections::{BTreeMap, BTreeSet},
	fs,
	path::Path,
};
use uuid::Uuid;

// Only logical operations and identifiers cross a restart. All paths are
// derived from HOME and the caller's profile root, never from the journal.
#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize, Debug)]
pub(in crate::dual) enum Step {
	StopSource,
	WriteVisit,
	Share(Uuid),
	BringBack(Uuid),
	StartTarget,
	ParkA,
	LinkB,
	UnlinkB,
	RestoreA,
	ConfirmTarget,
	Unshare(Uuid),
	RemoveVisit,
}

impl Step {
	pub fn file_operation(self) -> bool {
		!matches!(
			self,
			Self::StopSource | Self::StartTarget | Self::ConfirmTarget
		)
	}
}

type Identity = (u64, u64);
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::dual) struct Plan {
	visit: Visit,
	additions: BTreeSet<Uuid>,
	a_dir: Identity,
	b_dir: Option<Identity>,
	databases: BTreeMap<Uuid, Identity>,
}

#[derive(Eq, PartialEq)]
enum Discovery {
	A,
	Parked,
	B,
}

#[derive(PartialEq, Eq)]
struct Layout {
	discovery: Discovery,
	visit: bool,
	shared: BTreeSet<Uuid>,
	returned: BTreeSet<Uuid>,
}

impl Layout {
	fn advance(&mut self, step: Step) {
		use Step::*;
		match step {
			ParkA | UnlinkB => self.discovery = Discovery::Parked,
			LinkB => self.discovery = Discovery::B,
			RestoreA => self.discovery = Discovery::A,
			WriteVisit => self.visit = true,
			RemoveVisit => self.visit = false,
			Share(id) => {
				self.shared.insert(id);
			}
			Unshare(id) => {
				self.shared.remove(&id);
			}
			BringBack(id) => {
				self.returned.insert(id);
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

impl Plan {
	pub fn capture(r: &Route, from: Profile, sessions: &BTreeSet<Uuid>) -> Result<Self> {
		let mut databases = BTreeMap::new();
		for &id in r.visit.shared.iter().chain(&r.additions).chain(sessions) {
			let file = if r.visit.shared.contains(&id) {
				db(&r.a, id)
			} else {
				db(&r.b, id)
			};
			databases.insert(id, db_id(&file)?);
		}
		Ok(Self {
			a_dir: real_id(if from == Profile::A {
				&r.daemon
			} else {
				&r.parked
			})?,
			b_dir: if absent(&r.target)? {
				None
			} else {
				Some(real_id(&r.target)?)
			},
			visit: r.visit.clone(),
			additions: r.additions.clone(),
			databases,
		})
	}
	pub fn pin_target(&mut self, r: &Route) -> Result<()> {
		let current = real_id(&r.target)?;
		ensure!(
			*self.b_dir.get_or_insert(current) == current,
			"B 服务目录已被替换"
		);
		Ok(())
	}
	pub fn attach(&self, route: &mut Route) {
		route.visit = self.visit.clone();
		route.additions = self.additions.clone();
	}
	pub fn steps(&self, from: Profile) -> Vec<Step> {
		use Step::*;
		let mut steps = vec![StopSource];
		match from {
			Profile::A => {
				steps.push(WriteVisit);
				steps.extend(self.visit.shared.iter().copied().map(Share));
				steps.extend([StartTarget, ParkA, LinkB, ConfirmTarget]);
			}
			Profile::B => {
				steps.extend(self.additions.iter().copied().map(BringBack));
				steps.extend([UnlinkB, RestoreA, StartTarget, ConfirmTarget]);
				steps.extend(self.visit.shared.iter().copied().map(Unshare));
				steps.push(RemoveVisit);
			}
		}
		steps
	}

	fn initial(&self, from: Profile) -> Layout {
		let b = from == Profile::B;
		Layout {
			discovery: if b { Discovery::B } else { Discovery::A },
			visit: b,
			shared: if b {
				self.visit.shared.clone()
			} else {
				BTreeSet::new()
			},
			returned: BTreeSet::new(),
		}
	}
	fn discovery(&self, r: &Route) -> Result<Discovery> {
		if let Some(id) = self.b_dir {
			ensure!(real_id(&r.target)? == id, "B 服务目录已被替换");
		} else if !absent(&r.target)? {
			real(&r.target)?;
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
		ensure!(r.points_to_b(), "服务发现路径被占用");
		Ok(Discovery::B)
	}

	fn observe(&self, r: &Route) -> Result<Layout> {
		let discovery = self.discovery(r)?;
		let visit = !absent(&r.manifest)?;
		if visit {
			ensure!(
				!r.manifest.is_symlink()
					&& r.manifest.is_file()
					&& fs::read(&r.manifest)? == serde_json::to_vec(&self.visit)?,
				"访问期清单发生变化"
			);
		}
		ensure!(
			originals(&r.b)?
				== self
					.visit
					.existing
					.union(&self.additions)
					.copied()
					.collect(),
			"B 会话原件集合变化"
		);
		let mut shared = BTreeSet::new();
		let mut returned = BTreeSet::new();
		for (&id, &expected) in &self.databases {
			let a = db(&r.a, id);
			let b = db(&r.b, id);
			let owned_a = self.visit.shared.contains(&id);
			let (src, dst) = if owned_a { (&a, &b) } else { (&b, &a) };
			ensure!(db_id(src)? == expected, "会话数据库已被替换");
			if !owned_a && !self.additions.contains(&id) {
				ensure!(linked(dst, src), "此前带回的链接变化");
			} else if linked(dst, src) {
				if owned_a {
					shared.insert(id);
				} else {
					returned.insert(id);
				}
			} else {
				vacant(dst)?;
			}
		}
		Ok(Layout {
			discovery,
			visit,
			shared,
			returned,
		})
	}

	/// An intent with no receipt can have exactly two valid outcomes. Check
	/// every managed path before touching the service or undoing any effects.
	pub fn reconcile(
		&self,
		r: &Route,
		from: Profile,
		done: &[Step],
		uncertain: Option<Step>,
	) -> Result<usize> {
		let observed = self.observe(r)?;
		let mut state = self.initial(from);
		for &step in done {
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
		anyhow::bail!("目录、清单或链接与中断步骤不符，保留现场")
	}
}
