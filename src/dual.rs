mod route;
pub(crate) mod service;
mod switch;
use std::{fs::File, io::Write, os::unix::fs::OpenOptionsExt, path::PathBuf, process::Stdio};
pub use switch::{RecoveryEvent, SwitchReport};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::Agy;

/// Identity observations made by fresh CLI processes. No service or billing claim.
#[derive(Debug, Clone, Copy, Serialize, Eq, PartialEq)]
pub enum PairStatus {
	MissingA,
	MissingB,
	SameAccount,
	Distinct,
	ChangedDuringCheck,
	ChangedSinceEnrollment,
}

/// Caller checks background jobs, pending approvals and ambiguous side effects.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HostWork {
	BusyOrUnknown,
	Idle,
}

#[derive(Debug, Serialize)]
pub struct QuotaSample {
	pub profile: &'static str,
	pub quota: crate::Snapshot,
}

#[derive(PartialEq)]
struct Pair {
	a: String,
	b: String,
}

#[derive(Serialize, Deserialize)]
struct Binding {
	salt: Uuid,
	fingerprint: String,
}

impl Binding {
	fn for_pair(salt: Uuid, pair: &Pair) -> Self {
		let digest = Sha256::new()
			.chain_update(salt.as_bytes())
			.chain_update(&pair.a)
			.chain_update([0])
			.chain_update(&pair.b)
			.finalize();
		Self {
			salt,
			fingerprint: format!("{digest:x}"),
		}
	}
}

/// The current user's regular agy profile and a separate home for a second official login.
pub struct DualProbe {
	a: Agy,
	b: Agy,
	directory: PathBuf,
}

/// A time interval bracketed by active shared-server samples, not a billing receipt.
#[derive(Debug, Serialize)]
pub struct Overlap {
	pub server_pid: u32,
	pub observed_active_turns: [u32; 2],
	pub quota: crate::Snapshot,
}

impl DualProbe {
	fn lock(&self) -> Result<File> {
		ensure!(
			self.directory.is_absolute() && self.directory.is_dir() && !self.directory.is_symlink(),
			"B 必须是独立的实际目录，且使用绝对路径"
		);
		let file = File::options()
			.read(true)
			.write(true)
			.create(true)
			.truncate(false)
			.open(self.directory.join(".seren-probe.lock"))?;
		file.try_lock()
			.context("双账号实验已有操作正在执行或无法锁定")?;
		Ok(file)
	}

	/// Start only the official interactive login. The CLI may share Keychain
	/// storage even when HOME differs. Check the original identity again afterwards.
	pub fn login_b(&self, work: HostWork) -> Result<PairStatus> {
		ensure!(
			work == HostWork::Idle,
			"未确认后台任务、审批和写操作状态，暂不登录"
		);
		let _lock = self.lock()?;
		let account = self.a.identity(&self.directory)?;
		let (before, _) = self.inspect()?;
		ensure!(
			before == PairStatus::MissingB,
			"仅在 A 已登录且 B 未登录时允许授权"
		);
		let server = self.a.server(&self.directory)?;
		ensure!(server.active == 0, "共享服务还有任务，未发起登录");
		let result = self
			.b
			.command(&self.directory)?
			.arg("login")
			.stdin(Stdio::inherit())
			.status()
			.context("无法发起官方授权")?;
		if self.a.signed_in(&self.directory)?.as_ref() != Some(&account) {
			return Ok(PairStatus::ChangedDuringCheck);
		}
		ensure!(result.success(), "B 的官方授权未成功，请先检查状态");
		Ok(self.inspect()?.0)
	}

	pub fn new(agy: Agy, home_b: PathBuf) -> Self {
		Self {
			b: agy.in_home(home_b.clone()),
			a: agy,
			directory: home_b,
		}
	}

	fn inspect(&self) -> Result<(PairStatus, Option<Pair>)> {
		let a = self.a.signed_in(&self.directory)?;
		let b = self.b.signed_in(&self.directory)?;
		let again_a = self.a.signed_in(&self.directory)?;
		let again_b = self.b.signed_in(&self.directory)?;
		if a != again_a || b != again_b {
			return Ok((PairStatus::ChangedDuringCheck, None));
		}
		let (Some(a), Some(b)) = (a.as_ref(), b.as_ref()) else {
			return Ok((
				if a.is_none() {
					PairStatus::MissingA
				} else {
					PairStatus::MissingB
				},
				None,
			));
		};
		if a == b {
			return Ok((PairStatus::SameAccount, None));
		}
		let pair = Pair {
			a: a.to_owned(),
			b: b.to_owned(),
		};
		let path = self.directory.join(".seren-pair.json");
		if path.try_exists()? {
			let known: Binding = serde_json::from_reader(File::open(path)?)?;
			if Binding::for_pair(known.salt, &pair).fingerprint != known.fingerprint {
				return Ok((PairStatus::ChangedSinceEnrollment, None));
			}
		} else {
			let mut f = File::options()
				.write(true)
				.create_new(true)
				.mode(0o600)
				.open(path)?;
			f.write_all(&serde_json::to_vec(&Binding::for_pair(
				Uuid::new_v4(),
				&pair,
			))?)?;
			f.sync_all()?;
		}
		Ok((PairStatus::Distinct, Some(pair)))
	}

	/// Check A/B/A/B without changing the parent environment or performing a login.
	pub fn status(&self) -> Result<PairStatus> {
		let _lock = self.lock()?;
		Ok(self.inspect()?.0)
	}

	fn pair(&self) -> Result<Pair> {
		let (status, pair) = self.inspect()?;
		pair.with_context(|| format!("双账号未就绪，已停止：{status:?}"))
	}

	/// Sample the A server on both sides of B's quota query. The host still needs
	/// to verify the exact running conversation and its identity.
	pub fn during_task(&self) -> Result<Overlap> {
		let _lock = self.lock()?;
		let pair = self.pair()?;
		ensure!(
			!self.directory.join(".seren-visit.json").try_exists()?,
			"当前不是已确认的 A 服务"
		);
		let before = self.a.server(&self.directory)?;
		ensure!(before.active > 0, "A 没有正在执行的共享任务");
		let quota = self.b.read_quota(&self.directory)?;
		let after = self.a.server(&self.directory)?;
		ensure!(
			before.pid == after.pid && after.active > 0,
			"额度查询未被同一服务的活跃时段覆盖"
		);
		ensure!(pair == self.pair()?, "额度查询期间登录发生变化");
		Ok(Overlap {
			server_pid: before.pid,
			observed_active_turns: [before.active, after.active],
			quota,
		})
	}

	/// Test one synthetic conversation across A, B and A. Each call runs a
	/// new embedded CLI. Success does not establish a shared-server switch.
	pub fn conversation_trip(&self) -> Result<Uuid> {
		let _lock = self.lock()?;
		let pair = self.pair()?;
		let server = self.a.server(&self.directory)?;
		ensure!(server.active == 0, "仍有活跃任务，未启动原生对话实验");
		let cwd = tempfile::Builder::new().prefix("seren-dual-").tempdir()?;
		let first = Uuid::new_v4().simple().to_string();
		let second = Uuid::new_v4().simple().to_string();
		let check = || -> Result<()> {
			ensure!(
				self.a.server(&self.directory)? == server && self.pair()? == pair,
				"登录或共享服务发生变化，停止会话验证"
			);
			Ok(())
		};
		let (id, ready) = self
			.a
			.turn(
				cwd.path(),
				None,
				&format!(
					"FIRST {first} is a label for this conversation. No tools or files. Reply only READY."
				),
				&pair.a,
			)
			.context("A 首轮未通过")?;
		ensure!(ready == "READY", "A 未确认第一条标记");
		check()?;
		let second_prompt = format!(
			"SECOND {second} is another label for this conversation. Return only the earlier FIRST label. \
			 No tools or files. Reply MISSING if unknown."
		);
		let (_, recall) = self
			.b
			.turn(cwd.path(), Some(id), &second_prompt, &pair.b)
			.context("B 按原 ID 加载未通过")?;
		ensure!(recall == first, "B 未准确回忆 A 的标记");
		check()?;
		let (_, back) = self
			.a
			.turn(
				cwd.path(),
				Some(id),
				"Return only the earlier SECOND label. No tools or files. Reply MISSING if unknown.",
				&pair.a,
			)
			.context("回到 A 后按原 ID 加载未通过")?;
		ensure!(back == second, "A 未准确回忆 B 的标记");
		check()?;
		Ok(id)
	}

	/// Choose three fresh CLI subprocesses in sequence. This never rebinds a running server.
	pub fn round_trip(&self, mut record: impl FnMut(QuotaSample)) -> Result<()> {
		let _lock = self.lock()?;
		let pair = self.pair()?;
		let start = self.a.server(&self.directory)?;
		ensure!(start.active == 0, "存在活跃任务，停止往返验证");
		for (profile, cli, expected) in [
			("A", &self.a, &pair.a),
			("B", &self.b, &pair.b),
			("A", &self.a, &pair.a),
		] {
			ensure!(
				cli.identity(&self.directory)? == *expected,
				"查询前身份不符"
			);
			let snapshot = cli.read_quota(&self.directory)?;
			ensure!(
				cli.identity(&self.directory)? == *expected
					&& self.a.server(&self.directory)? == start,
				"查询后身份、服务或任务状态变化"
			);
			record(QuotaSample {
				profile,
				quota: snapshot,
			});
		}
		ensure!(pair == self.pair()?, "往返后登录发生变化");
		Ok(())
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Profile {
	A,
	B,
}

impl Profile {
	pub fn name(self) -> &'static str {
		match self {
			Self::A => "A",
			Self::B => "B",
		}
	}
}

impl DualProbe {
	fn cli(&self, profile: Profile) -> &Agy {
		match profile {
			Profile::A => &self.a,
			Profile::B => &self.b,
		}
	}

	pub(crate) fn has_pending(&self) -> bool {
		self.directory
			.join(".seren-recovery.json")
			.symlink_metadata()
			.is_ok()
	}
	pub(crate) fn recover_legacy_locked(
		&self,
		retry_for: Option<std::time::Duration>,
		notify: &mut impl FnMut(RecoveryEvent),
	) -> Result<Option<Profile>> {
		self.resume_locked(retry_for, notify)
	}
	/// Read one profile independently of the shared server, including during a turn.
	pub fn quota(&self, profile: Profile) -> Result<QuotaSample> {
		let _lock = self.lock()?;
		let pair = self.pair()?;
		let quota = self.cli(profile).read_quota(&self.directory)?;
		ensure!(pair == self.pair()?, "额度查询期间登录发生变化");
		Ok(QuotaSample {
			profile: profile.name(),
			quota,
		})
	}
}
