use std::{fs::File, path::PathBuf, process::Stdio};

use anyhow::{Context, Result, ensure};
use serde::Serialize;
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
	pub fn login_b(&self) -> Result<PairStatus> {
		let _lock = self.lock()?;
		let (before, account, _) = self.inspect()?;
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
		let (after, original, _) = self.inspect()?;
		if original != account {
			return Ok(PairStatus::ChangedDuringCheck);
		}
		ensure!(result.success(), "B 的官方授权未成功，请先检查状态");
		Ok(after)
	}

	pub fn new(agy: Agy, home_b: PathBuf) -> Self {
		Self {
			b: agy.in_home(home_b.clone()),
			a: agy,
			directory: home_b,
		}
	}

	fn inspect(&self) -> Result<(PairStatus, Option<String>, Option<String>)> {
		ensure!(
			self.directory.is_absolute() && self.directory.is_dir(),
			"B 目录必须是存在的绝对路径"
		);
		let a = self.a.signed_in(&self.directory)?;
		let b = self.b.signed_in(&self.directory)?;
		let again_a = self.a.signed_in(&self.directory)?;
		let again_b = self.b.signed_in(&self.directory)?;
		let status = if a != again_a || b != again_b {
			PairStatus::ChangedDuringCheck
		} else {
			match (&a, &b) {
				(None, _) => PairStatus::MissingA,
				(_, None) => PairStatus::MissingB,
				(Some(x), Some(y)) if x == y => PairStatus::SameAccount,
				_ => PairStatus::Distinct,
			}
		};
		Ok((status, a, b))
	}

	/// Check A/B/A/B without changing the parent environment or performing a login.
	pub fn status(&self) -> Result<PairStatus> {
		Ok(self.inspect()?.0)
	}

	fn pair(&self) -> Result<(String, String)> {
		let (status, a, b) = self.inspect()?;
		ensure!(
			status == PairStatus::Distinct,
			"双账号未就绪，已停止：{status:?}"
		);
		Ok((a.context("缺少 A 登录")?, b.context("缺少 B 登录")?))
	}

	/// Sample the A server on both sides of B's quota query. The host still needs
	/// to verify the exact running conversation and its identity.
	pub fn during_task(&self) -> Result<Overlap> {
		let _lock = self.lock()?;
		let pair = self.pair()?;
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
				&pair.0,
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
			.turn(cwd.path(), Some(id), &second_prompt, &pair.1)
			.context("B 按原 ID 加载未通过")?;
		ensure!(recall == first, "B 未准确回忆 A 的标记");
		check()?;
		let (_, back) = self
			.a
			.turn(
				cwd.path(),
				Some(id),
				"Return only the earlier SECOND label. No tools or files. Reply MISSING if unknown.",
				&pair.0,
			)
			.context("回到 A 后按原 ID 加载未通过")?;
		ensure!(back == second, "A 未准确回忆 B 的标记");
		check()?;
		Ok(id)
	}

	/// Choose three fresh CLI subprocesses in sequence. This never rebinds a running server.
	pub fn round_trip(&self) -> Result<Vec<crate::Snapshot>> {
		let _lock = self.lock()?;
		let pair = self.pair()?;
		let start = self.a.server(&self.directory)?;
		ensure!(start.active == 0, "存在活跃任务，停止往返验证");
		let mut samples = Vec::with_capacity(3);
		for (cli, expected) in [(&self.a, &pair.0), (&self.b, &pair.1), (&self.a, &pair.0)] {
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
			samples.push(snapshot);
		}
		ensure!(pair == self.pair()?, "往返后登录发生变化");
		Ok(samples)
	}
}
