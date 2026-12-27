mod acp_cli;
mod cli;

use std::{
	env,
	fs::DirBuilder,
	os::unix::fs::DirBuilderExt,
	path::{Path, PathBuf},
	time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use seren::{Agy, DualProbe, HostWork, Probe, Profile, RecoveryEvent};

fn progress(event: RecoveryEvent) {
	match event {
		RecoveryEvent::ServiceReady {
			profile,
			server_pid,
		} => eprintln!(
			"原账号 {} 服务已就绪（PID {server_pid}），等待终端重连",
			profile.name()
		),
		RecoveryEvent::Waiting { profile, retry_in } => eprintln!(
			"原账号 {} 服务未启动，保留现场，{:.1} 秒后重试",
			profile.name(),
			retry_in.as_secs_f64()
		),
		RecoveryEvent::Reconnected {
			profile, terminals, ..
		} => eprintln!(
			"原账号 {} 的 {terminals} 个终端已重连，可正常输入；等待核实原会话",
			profile.name()
		),
		RecoveryEvent::Verified {
			profile, sessions, ..
		} => eprintln!("原账号 {} 的 {sessions} 条原会话已核实", profile.name()),
	}
}

fn dual(
	home: &Path,
	action: &str,
	work: HostWork,
	target: Option<Profile>,
	retry_for: Option<Duration>,
) -> Result<()> {
	let b = home.join("Library/Application Support/Seren/profiles/B");
	DirBuilder::new().recursive(true).mode(0o700).create(&b)?;
	ensure!(!b.is_symlink(), "拒绝将符号链接作为 B 目录");
	let pool_pending = home
		.join("Library/Application Support/Seren/.seren-recovery.json")
		.symlink_metadata()
		.is_ok();
	if pool_pending {
		let recovered = cli::recover_any(home, retry_for)?;
		if action == "recover" {
			println!("{}", serde_json::json!({"recovered":recovered}));
			return Ok(());
		}
		if recovered.is_some() && !matches!(action, "status" | "quota") {
			bail!("已接管上次恢复，未执行新操作");
		}
	}
	let probe = DualProbe::new(Agy::default(), b);
	if action != "switch" {
		let recovered = probe.recover_pending(retry_for, progress)?;
		if action == "recover" {
			println!("{}", serde_json::json!({"recovered":recovered}));
			return Ok(());
		}
		if recovered.is_some() && !matches!(action, "status" | "quota") {
			bail!("已接管上次恢复，未执行新操作");
		}
	}
	if action == "startup" {
		return Ok(());
	}
	let result = match action {
		"quota" => serde_json::to_value(probe.quota(target.context("指定 A 或 B")?)?)?,
		"switch" => serde_json::to_value(probe.switch_with_recovery(
			target.context("指定 A 或 B")?,
			work,
			retry_for,
			progress,
		)?)?,
		"status" => serde_json::to_value(probe.status()?)?,
		"login-b" => serde_json::to_value(probe.login_b(work)?)?,
		"overlap" => serde_json::json!({
			"scope":"server_samples_only",
			"task_continuity":"unverified",
			"sample":probe.during_task()?
		}),
		"conversation" => serde_json::json!({
			"scope":"isolated_headless_processes",
			"conversation_id":probe.conversation_trip()?
		}),
		"roundtrip" => {
			probe.round_trip(|sample| {
				println!(
					"{}",
					serde_json::json!({"scope":"new_cli_processes_only","sample":sample})
				)
			})?;
			return Ok(());
		}
		_ => bail!(
			"seren dual status | login-b | quota A|B | switch A|B --idle-checked | overlap | roundtrip | conversation"
		),
	};
	println!("{}", serde_json::to_string_pretty(&result)?);
	Ok(())
}

fn main() -> Result<()> {
	let home = env::var_os("HOME").context("缺少 HOME")?;
	let home = PathBuf::from(home);
	let probe = Probe::new(home.join("agents-tmp/seren"), Agy::default());
	let args: Vec<_> = env::args().skip(1).collect();
	if args
		.first()
		.is_some_and(|x| matches!(x.as_str(), "prepare" | "resume"))
	{
		dual(&home, "startup", HostWork::BusyOrUnknown, None, None)?;
	}
	match args.as_slice() {
		[] => {
			let recovered = cli::recover_any(&home, None)?;
			println!("{}", serde_json::json!({"recovered": recovered}));
		}
		[group, rest @ ..] if group == "account" => cli::run_account(&home, rest)?,
		[group, rest @ ..] if group == "acp" => acp_cli::run_acp(&home, rest)?,
		[group, action, profile, rest @ ..]
			if group == "dual" && matches!(action.as_str(), "switch" | "quota") =>
		{
			let target = match profile.as_str() {
				"A" => Profile::A,
				"B" => Profile::B,
				_ => bail!("指定 A 或 B"),
			};
			let (work, limit) = match rest {
				[] if action == "quota" => (HostWork::BusyOrUnknown, None),
				[flag] if action == "switch" && flag == "--idle-checked" => (HostWork::Idle, None),
				[flag, option, value]
					if action == "switch"
						&& flag == "--idle-checked"
						&& option == "--recovery-timeout" =>
				{
					(
						HostWork::Idle,
						Some(Duration::from_secs(
							value.parse().context("恢复超时需为非负整数秒")?,
						)),
					)
				}
				_ => bail!("用法：seren dual quota A|B 或 seren dual switch A|B --idle-checked"),
			};
			dual(&home, action, work, Some(target), limit)?
		}
		[group, action, flag]
			if group == "dual" && action == "login-b" && flag == "--idle-checked" =>
		{
			dual(&home, action, HostWork::Idle, None, None)?
		}
		[group, action] if group == "dual" => {
			dual(&home, action, HostWork::BusyOrUnknown, None, None)?
		}
		[action] if action == "prepare" => {
			let (run, receipt) = probe.prepare()?;
			println!(
				"账号 A 两轮验证通过。原会话 ID 为 {}",
				receipt.conversation_id
			);
			println!("请在官方 agy 中手动切换到 B 后运行 seren resume {run}");
		}
		[action, run] if action == "resume" => {
			let evidence = probe.resume(run.parse()?)?;
			println!(
				"已检测到不同的 Google 登录，原会话 ID 为 {}",
				evidence.conversation_id
			);
			ensure!(
				evidence.context_matched,
				"回复未匹配两轮标记和顺序规则，不能确认上下文完整"
			);
			println!("两轮随机标记和顺序规则均匹配。此结果仅覆盖本次对话样本。");
		}
		_ => bail!(
			"用法：seren account ...、seren acp probe ...、seren prepare、seren resume <实验 ID> 或 seren dual status | login-b | quota A|B | switch A|B --idle-checked | overlap | roundtrip | conversation"
		),
	}
	Ok(())
}
