use std::{path::Path, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use seren::{
	AccountId, AccountPool, AcpAutoSwitchConfig, AcpGateProbe, AcpProxyEngine, AcpRecoveryEvent,
	Agy, load_journal, run_stdio_proxy, verify_roundtrip,
};

pub fn run_acp(home: &Path, args: &[String]) -> Result<()> {
	let root = AccountPool::default_root(home);
	match args {
		[] => run_stdio_proxy(Agy::default(), root, AcpAutoSwitchConfig::default()),
		[flag, ..] if flag.starts_with('-') => {
			let config = parse_proxy_config(args)?;
			run_stdio_proxy(Agy::default(), root, config)
		}
		[cmd] if cmd == "status" => {
			let journal = load_journal(&root)?;
			println!(
				"{}",
				serde_json::to_string_pretty(&serde_json::json!({ "journal": journal }))?
			);
			Ok(())
		}
		[cmd, rest @ ..] if cmd == "recover" => {
			let timeout = parse_timeout_opt(rest)?;
			let config = AcpAutoSwitchConfig {
				recovery_timeout: timeout,
				..AcpAutoSwitchConfig::default()
			};
			let recovered =
				AcpProxyEngine::recover_pending(Agy::default(), root, config, print_recovery)?;
			println!(
				"{}",
				serde_json::to_string_pretty(&serde_json::json!({ "recovered": recovered }))?
			);
			Ok(())
		}
		[cmd, from, to, rest @ ..] if cmd == "verify-roundtrip" => {
			let a = AccountId::new(from)?;
			let b = AccountId::new(to)?;
			let sessions = parse_sessions_opt(rest)?;
			let report = verify_roundtrip(Agy::default(), root, a, b, sessions)?;
			println!("{}", serde_json::to_string_pretty(&report)?);
			Ok(())
		}
		[group, rest @ ..] if group == "probe" => run_probe(root, rest),
		_ => bail!(
			"用法：seren acp [--accounts A,B] [--low-quota-threshold <0..1>] [--quota-ttl <secs>] [--recovery-timeout <secs>] | status | recover [--recovery-timeout <secs>] | verify-roundtrip <from> <to> [--sessions <n>] | probe ..."
		),
	}
}

fn run_probe(root: std::path::PathBuf, args: &[String]) -> Result<()> {
	let probe = AcpGateProbe::new(Agy::default(), root);
	let output = match args {
		[cmd, id, rest @ ..] if cmd == "capabilities" => {
			let account = AccountId::new(id)?;
			let check_gdir = match rest {
				[] => false,
				[flag] if flag == "--check-gemini-dir-auth" => true,
				_ => bail!("用法：seren acp probe capabilities <id> [--check-gemini-dir-auth]"),
			};
			serde_json::to_value(probe.probe_capabilities(&account, check_gdir)?)?
		}
		[cmd, active, other] if cmd == "overlap" => {
			let a = AccountId::new(active)?;
			let b = AccountId::new(other)?;
			serde_json::to_value(probe.probe_overlap_quota(&a, &b)?)?
		}
		[cmd, from, to, rest @ ..] if cmd == "cross-account" => {
			let a = AccountId::new(from)?;
			let b = AccountId::new(to)?;
			let sessions = parse_sessions_opt(rest)?;
			serde_json::to_value(probe.probe_cross_account(&a, &b, sessions)?)?
		}
		[cmd, id] if cmd == "control" => {
			let account = AccountId::new(id)?;
			serde_json::to_value(probe.probe_control(&account)?)?
		}
		[cmd, from, to, rest @ ..] if cmd == "all" => {
			let a = AccountId::new(from)?;
			let b = AccountId::new(to)?;
			let sessions = parse_sessions_opt(rest)?;
			serde_json::to_value(probe.probe_all(&a, &b, sessions)?)?
		}
		_ => bail!(
			"用法：seren acp probe capabilities <id> [--check-gemini-dir-auth] | overlap <active> <other> | cross-account <from> <to> [--sessions <n>] | control <id> | all <from> <to> [--sessions <n>]"
		),
	};
	println!("{}", serde_json::to_string_pretty(&output)?);
	Ok(())
}

fn parse_proxy_config(args: &[String]) -> Result<AcpAutoSwitchConfig> {
	let mut cfg = AcpAutoSwitchConfig::default();
	let mut i = 0;
	while i < args.len() {
		match args[i].as_str() {
			"--accounts" => {
				let raw = args
					.get(i + 1)
					.context("--accounts 需要逗号分隔的账号列表")?;
				cfg.priority = raw
					.split(',')
					.filter(|s| !s.trim().is_empty())
					.map(|s| AccountId::new(s.trim()))
					.collect::<Result<_>>()?;
				i += 2;
			}
			"--low-quota-threshold" => {
				let val: f64 = args
					.get(i + 1)
					.context("--low-quota-threshold 需要 0..1 的浮点数")?
					.parse()
					.context("无效的额度阈值")?;
				ensure!((0.0..=1.0).contains(&val), "额度阈值必须在 0.0 到 1.0 之间");
				cfg.low_quota_threshold = val;
				i += 2;
			}
			"--quota-ttl" => {
				let secs: u64 = args
					.get(i + 1)
					.context("--quota-ttl 需要非负整数秒")?
					.parse()
					.context("无效的 quota-ttl")?;
				cfg.quota_ttl = Duration::from_secs(secs);
				i += 2;
			}
			"--recovery-timeout" => {
				let secs: u64 = args
					.get(i + 1)
					.context("--recovery-timeout 需要非负整数秒")?
					.parse()
					.context("无效的 recovery-timeout")?;
				cfg.recovery_timeout = Some(Duration::from_secs(secs));
				i += 2;
			}
			other => bail!("不支持的参数：{other}"),
		}
	}
	Ok(cfg)
}

fn parse_timeout_opt(rest: &[String]) -> Result<Option<Duration>> {
	match rest {
		[] => Ok(None),
		[flag, value] if flag == "--recovery-timeout" => Ok(Some(Duration::from_secs(
			value.parse().context("恢复超时需为非负整数秒")?,
		))),
		_ => bail!("不支持的参数，仅支持可选的 --recovery-timeout <secs>"),
	}
}

fn parse_sessions_opt(rest: &[String]) -> Result<usize> {
	match rest {
		[] => Ok(3),
		[flag, value] if flag == "--sessions" => value.parse().context("--sessions 需为正整数"),
		_ => bail!("不支持的参数，仅支持可选的 --sessions <n>"),
	}
}

fn print_recovery(event: AcpRecoveryEvent) {
	match event {
		AcpRecoveryEvent::Waiting { account, retry_in } => eprintln!(
			"ACP 账号 {account} 暂不可用，{:.1} 秒后重试",
			retry_in.as_secs_f64()
		),
		AcpRecoveryEvent::ServiceReady { account } => eprintln!("ACP 账号 {account} 已就绪"),
		AcpRecoveryEvent::Recovered {
			account,
			restored_sessions,
		} => eprintln!("ACP 已恢复账号 {account}（保留 {restored_sessions} 条逻辑会话映射）"),
		AcpRecoveryEvent::CrashedAndRestarted { account } => {
			eprintln!("ACP 底层进程退出，已自动拉起账号 {account}")
		}
	}
}
