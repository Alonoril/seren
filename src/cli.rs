use std::{path::Path, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use seren::{AccountId, AccountPool, AccountRecoveryEvent, Agy, HostWork, IdentityVisibility};

fn account_progress(event: AccountRecoveryEvent) {
	match event {
		AccountRecoveryEvent::ServiceReady {
			account,
			server_pid,
		} => eprintln!("原账号 {account} 服务已就绪（PID {server_pid}），等待终端重连"),
		AccountRecoveryEvent::Waiting { account, retry_in } => eprintln!(
			"原账号 {account} 服务未启动，保留现场，{:.1} 秒后重试",
			retry_in.as_secs_f64()
		),
		AccountRecoveryEvent::Reconnected {
			account, terminals, ..
		} => eprintln!("原账号 {account} 的 {terminals} 个终端已重连，可正常输入；等待核实原会话"),
		AccountRecoveryEvent::Verified {
			account, sessions, ..
		} => eprintln!("原账号 {account} 的 {sessions} 条原会话已核实"),
	}
}

pub fn run_account(home: &Path, args: &[String]) -> Result<()> {
	let pool = AccountPool::new(Agy::default(), AccountPool::default_root(home));
	let output = match args {
		[cmd, rest @ ..] if cmd == "list" => {
			let vis = parse_visibility(rest)?;
			serde_json::to_value(pool.list_accounts(vis)?)?
		}
		[cmd, id, rest @ ..] if cmd == "add" => {
			let id = AccountId::secondary(id)?;
			let (alias, work) = parse_add_args(rest)?;
			serde_json::to_value(pool.add_account(id, alias.as_deref(), work)?)?
		}
		[cmd, id, flag] if cmd == "login" && flag == "--idle-checked" => {
			let id = AccountId::new(id)?;
			serde_json::to_value(pool.relogin(&id, HostWork::Idle)?)?
		}
		[cmd, id, flag] if cmd == "alias" && flag == "--clear" => {
			let id = AccountId::new(id)?;
			serde_json::to_value(pool.set_alias(&id, None)?)?
		}
		[cmd, id, name] if cmd == "alias" => {
			let id = AccountId::new(id)?;
			serde_json::to_value(pool.set_alias(&id, Some(name))?)?
		}
		[cmd, id, rest @ ..] if cmd == "remove" => {
			let id = AccountId::secondary(id)?;
			let delete_dir = match rest {
				[] => false,
				[flag] if flag == "--delete-dir" => true,
				_ => bail!("用法：seren account remove <id> [--delete-dir]"),
			};
			pool.remove_account(&id, delete_dir)?;
			serde_json::json!({ "removed": id, "deleted_dir": delete_dir })
		}
		[cmd, id, rest @ ..] if cmd == "models" => {
			let id = AccountId::new(id)?;
			let vis = parse_visibility(rest)?;
			serde_json::to_value(pool.models(&id, vis)?)?
		}
		[cmd, id, rest @ ..] if cmd == "quota" => {
			let id = AccountId::new(id)?;
			let vis = parse_visibility(rest)?;
			serde_json::to_value(pool.quota(&id, vis)?)?
		}
		[cmd, rest @ ..] if cmd == "inspect" => {
			let (ids, vis) = parse_inspect_args(rest)?;
			if ids.is_empty() {
				serde_json::to_value(pool.inspect_all(vis)?)?
			} else {
				serde_json::to_value(pool.inspect_accounts(&ids, vis)?)?
			}
		}
		[cmd, id, rest @ ..] if cmd == "switch" => {
			let id = AccountId::new(id)?;
			let (work, limit) = parse_switch_args(rest)?;
			serde_json::to_value(pool.switch_with_recovery(&id, work, limit, account_progress)?)?
		}
		[cmd, rest @ ..] if cmd == "recover" => {
			let limit = parse_recover_args(rest)?;
			let recovered = pool.recover_pending(limit, account_progress)?;
			serde_json::json!({ "recovered": recovered })
		}
		_ => bail!(
			"用法：seren account list [--show-email] | add <id> [--alias <name>] --idle-checked | login <id> --idle-checked | alias <id> <name|--clear> | remove <id> [--delete-dir] | models <id> [--show-email] | quota <id> [--show-email] | inspect [<id>...] [--show-email] | switch <id> --idle-checked [--recovery-timeout <secs>] | recover [--recovery-timeout <secs>]"
		),
	};
	println!("{}", serde_json::to_string_pretty(&output)?);
	Ok(())
}

pub fn recover_any(home: &Path, retry_for: Option<Duration>) -> Result<Option<AccountId>> {
	let pool = AccountPool::new(Agy::default(), AccountPool::default_root(home));
	pool.recover_pending(retry_for, account_progress)
}

fn parse_visibility(rest: &[String]) -> Result<IdentityVisibility> {
	match rest {
		[] => Ok(IdentityVisibility::Masked),
		[flag] if flag == "--show-email" => Ok(IdentityVisibility::Raw),
		_ => bail!("不支持的参数，仅支持可选的 --show-email"),
	}
}

fn parse_add_args(rest: &[String]) -> Result<(Option<String>, HostWork)> {
	let mut alias = None;
	let mut idle = false;
	let mut i = 0;
	while i < rest.len() {
		match rest[i].as_str() {
			"--idle-checked" => {
				idle = true;
				i += 1;
			}
			"--alias" => {
				let value = rest.get(i + 1).context("--alias 需要指定别名")?;
				ensure!(alias.is_none(), "重复指定 --alias");
				alias = Some(value.clone());
				i += 2;
			}
			other => bail!("不支持的参数：{other}"),
		}
	}
	ensure!(idle, "请确认全体空闲后传入 --idle-checked");
	Ok((alias, HostWork::Idle))
}

fn parse_inspect_args(rest: &[String]) -> Result<(Vec<AccountId>, IdentityVisibility)> {
	let mut ids = Vec::new();
	let mut vis = IdentityVisibility::Masked;
	for arg in rest {
		if arg == "--show-email" {
			vis = IdentityVisibility::Raw;
		} else if arg.starts_with('-') {
			bail!("不支持的参数：{arg}");
		} else {
			ids.push(AccountId::new(arg)?);
		}
	}
	Ok((ids, vis))
}

fn parse_recovery_timeout(value: &str) -> Result<Duration> {
	Ok(Duration::from_secs(
		value.parse().context("恢复超时需为非负整数秒")?,
	))
}

fn parse_switch_args(rest: &[String]) -> Result<(HostWork, Option<Duration>)> {
	match rest {
		[flag] if flag == "--idle-checked" => Ok((HostWork::Idle, None)),
		[flag, opt, value] if flag == "--idle-checked" && opt == "--recovery-timeout" => {
			Ok((HostWork::Idle, Some(parse_recovery_timeout(value)?)))
		}
		_ => bail!("用法：seren account switch <id> --idle-checked [--recovery-timeout <secs>]"),
	}
}

fn parse_recover_args(rest: &[String]) -> Result<Option<Duration>> {
	match rest {
		[] => Ok(None),
		[opt, value] if opt == "--recovery-timeout" => Ok(Some(parse_recovery_timeout(value)?)),
		_ => bail!("用法：seren account recover [--recovery-timeout <secs>]"),
	}
}
