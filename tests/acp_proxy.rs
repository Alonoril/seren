use std::{
	collections::BTreeMap,
	fs,
	io::{BufRead, BufReader, Write},
	os::unix::fs::{MetadataExt, PermissionsExt},
	path::{Path, PathBuf},
	process::{Command, Stdio},
	sync::Arc,
	thread,
	time::{Duration, Instant},
};

use serde_json::{Value, json};
use seren::{
	AccountId, AcpAutoSwitchConfig, AcpPromptFailureKind, AcpProxyEngine, AcpRecoveryEvent,
	AcpStateJournal, AcpStatePhase, Agy, PersistedSession, SwitchReason, load_journal,
	reject_permission_result, save_journal, state_journal_path, verify_roundtrip,
};

struct ProxyFixture {
	temp: tempfile::TempDir,
	home: PathBuf,
	root: PathBuf,
	bin_dir: PathBuf,
	bin: PathBuf,
}

impl ProxyFixture {
	fn new(accounts: &[(&str, &str)]) -> Self {
		let temp = tempfile::tempdir().unwrap();
		let inner = temp.path().join("mock-acp-inner.sh");
		fs::write(&inner, include_str!("mock-acp.sh")).unwrap();
		fs::set_permissions(&inner, fs::Permissions::from_mode(0o700)).unwrap();

		let bin_dir = temp.path().join("bin");
		fs::create_dir_all(&bin_dir).unwrap();
		let bin = bin_dir.join("agy");
		let wrapper = format!(
			"#!/bin/sh\nMOCK_ACP_STATE=\"{}\" MOCK_CROSS_MODE=\"deny\" exec \"{}\" \"$@\"\n",
			temp.path().display(),
			inner.display(),
		);
		fs::write(&bin, wrapper).unwrap();
		fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();

		let home = temp.path().join("home");
		let root = home.join("Library/Application Support/Seren");
		fs::create_dir_all(root.join("profiles")).unwrap();
		let mut reg_accounts = Vec::new();
		for (id, email) in accounts {
			let role = if *id == "A" { "primary" } else { "secondary" };
			if *id != "A" {
				fs::create_dir_all(root.join("profiles").join(id)).unwrap();
			}
			fs::write(temp.path().join(format!("user-{id}")), email).unwrap();
			reg_accounts.push(json!({ "id": id, "role": role }));
		}
		let reg_path = root.join("accounts.json");
		fs::write(
			&reg_path,
			serde_json::to_vec_pretty(&json!({ "version": 1, "accounts": reg_accounts })).unwrap(),
		)
		.unwrap();
		fs::set_permissions(&reg_path, fs::Permissions::from_mode(0o600)).unwrap();

		Self {
			temp,
			home,
			root,
			bin_dir,
			bin,
		}
	}

	fn agy(&self) -> Agy {
		Agy::new(&self.bin)
	}

	fn set_state(&self, name: &str, value: &str) {
		fs::write(self.temp.path().join(name), value).unwrap();
	}

	fn workspace(&self) -> PathBuf {
		let ws = self.temp.path().join("ws");
		fs::create_dir_all(&ws).unwrap();
		ws
	}
}

#[test]
fn a5_global_single_active_drains_three_concurrent_sessions_and_queues_new_input() {
	let fx = ProxyFixture::new(&[("A", "alice@example.com"), ("B", "bob@example.com")]);
	fx.set_state("prompt-delay-ms", "220");
	let ws = fx.workspace();
	let cfg = AcpAutoSwitchConfig {
		priority: vec![AccountId::primary(), AccountId::secondary("B").unwrap()],
		low_quota_threshold: 0.0,
		auto_return_to_higher_priority: false,
		request_timeout: Duration::from_secs(10),
		recovery_timeout: Some(Duration::from_secs(5)),
		recovery_backoff_ms: vec![20, 40],
		..AcpAutoSwitchConfig::default()
	};
	let eng = Arc::new(AcpProxyEngine::start(fx.agy(), fx.root.clone(), cfg, |_| {}).unwrap());
	let sids: Vec<String> = (0..3).map(|_| eng.create_session(&ws).unwrap()).collect();

	let in_flight: Vec<_> = sids
		.iter()
		.cloned()
		.map(|sid| {
			let e = Arc::clone(&eng);
			thread::spawn(move || {
				e.prompt_session(&sid, "hello-a", &mut |_| {}, &mut reject_permission_result)
					.unwrap()
			})
		})
		.collect();

	let wait_in_flight = Instant::now() + Duration::from_secs(3);
	while eng.status().unwrap().in_flight_turns < 3 && Instant::now() < wait_in_flight {
		thread::sleep(Duration::from_millis(10));
	}
	assert_eq!(eng.status().unwrap().in_flight_turns, 3);
	let switch_start = Instant::now();
	let e_sw = Arc::clone(&eng);
	let switcher = thread::spawn(move || {
		let b = AccountId::secondary("B").unwrap();
		let rep = e_sw.switch_to(&b, SwitchReason::Manual).unwrap();
		(rep, switch_start.elapsed())
	});

	let wait_drain = Instant::now() + Duration::from_secs(3);
	while !eng.status().unwrap().draining && Instant::now() < wait_drain {
		thread::sleep(Duration::from_millis(5));
	}
	let e_q = Arc::clone(&eng);
	let queued_sid = sids[0].clone();
	let queued = thread::spawn(move || {
		e_q.prompt_session(
			&queued_sid,
			"after-switch",
			&mut |_| {},
			&mut reject_permission_result,
		)
		.unwrap()
	});

	for h in in_flight {
		let res = h.join().unwrap();
		assert_eq!(res.account, AccountId::primary());
		assert!(res.text.contains("echo:A:hello-a"));
	}
	let (rep, elapsed) = switcher.join().unwrap();
	assert_eq!(rep.to, AccountId::secondary("B").unwrap());
	assert!(elapsed >= Duration::from_millis(120));

	let queued_res = queued.join().unwrap();
	assert_eq!(queued_res.account, AccountId::secondary("B").unwrap());
	assert!(queued_res.text.contains("echo:B:after-switch"));
	assert!(queued_res.handoff_injected);
	eng.shutdown();
}

#[test]
fn a6_priority_queue_low_quota_auto_switch_exhaustion_retry_and_cooldown_return() {
	let fx = ProxyFixture::new(&[
		("A", "alice@example.com"),
		("B", "bob@example.com"),
		("C", "carol@example.com"),
	]);
	let a = AccountId::primary();
	let b = AccountId::secondary("B").unwrap();
	let c = AccountId::secondary("C").unwrap();
	let ws = fx.workspace();

	// A starts low, B is healthy, C is healthy -> proactive switch to B.
	fx.set_state("quota-frac-A", "0.02");
	fx.set_state("quota-frac-B", "0.80");
	fx.set_state("quota-frac-C", "0.90");
	let cfg = AcpAutoSwitchConfig {
		priority: vec![a.clone(), b.clone(), c.clone()],
		low_quota_threshold: 0.05,
		quota_ttl: Duration::from_millis(20),
		exhausted_cooldown: Duration::from_secs(15),
		auto_return_to_higher_priority: true,
		request_timeout: Duration::from_secs(10),
		recovery_timeout: Some(Duration::from_secs(5)),
		recovery_backoff_ms: vec![20, 40],
		..AcpAutoSwitchConfig::default()
	};
	let eng = AcpProxyEngine::start(fx.agy(), fx.root.clone(), cfg, |_| {}).unwrap();
	let sid = eng.create_session(&ws).unwrap();

	let r1 = eng
		.prompt_session(&sid, "turn-1", &mut |_| {}, &mut reject_permission_result)
		.unwrap();
	assert_eq!(r1.account, b);
	assert_eq!(r1.switch_reason, Some(SwitchReason::LowQuota));

	// B exhausts cleanly (pure text) -> failover to C and retry same turn.
	fx.set_state("prompt-err-B", "quota:1");
	let r2 = eng
		.prompt_session(&sid, "turn-2", &mut |_| {}, &mut reject_permission_result)
		.unwrap();
	assert_eq!(r2.account, c);
	assert_eq!(r2.switch_reason, Some(SwitchReason::QuotaExhausted));

	// A recovers above threshold -> next turn automatically returns to highest-priority A.
	fx.set_state("quota-frac-A", "0.85");
	thread::sleep(Duration::from_millis(35));
	let r3 = eng
		.prompt_session(&sid, "turn-3", &mut |_| {}, &mut reject_permission_result)
		.unwrap();
	assert_eq!(r3.account, a);
	assert_eq!(
		r3.switch_reason,
		Some(SwitchReason::HigherPriorityRecovered)
	);
	eng.shutdown();
}

#[test]
fn a7_stdio_proxy_passes_permission_and_cancel_and_blocks_retry_after_side_effect() {
	let fx = ProxyFixture::new(&[("A", "alice@example.com"), ("B", "bob@example.com")]);
	let ws = fx.workspace();
	let path_env = format!(
		"{}:{}",
		fx.bin_dir.display(),
		std::env::var("PATH").unwrap_or_default()
	);
	let mut child = Command::new(env!("CARGO_BIN_EXE_seren"))
		.args(["acp", "--accounts", "A,B", "--low-quota-threshold", "0.0"])
		.env("HOME", &fx.home)
		.env("PATH", path_env)
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::null())
		.spawn()
		.unwrap();

	let mut stdin = child.stdin.take().unwrap();
	let mut reader = BufReader::new(child.stdout.take().unwrap());
	let send = |stdin: &mut std::process::ChildStdin, v: Value| {
		writeln!(stdin, "{}", serde_json::to_string(&v).unwrap()).unwrap();
		stdin.flush().unwrap();
	};
	let recv = |reader: &mut BufReader<std::process::ChildStdout>| -> Value {
		let mut line = String::new();
		let n = reader.read_line(&mut line).unwrap();
		assert!(n > 0, "unexpected EOF from seren acp");
		serde_json::from_str(&line).unwrap()
	};

	send(
		&mut stdin,
		json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": 1 } }),
	);
	let init = recv(&mut reader);
	assert_eq!(
		init["result"]["agentCapabilities"]["_meta"]["seren"]["multiAccountAcp"],
		true
	);

	send(
		&mut stdin,
		json!({ "jsonrpc": "2.0", "id": 2, "method": "session/new", "params": { "cwd": ws } }),
	);
	let sid = recv(&mut reader)["result"]["sessionId"]
		.as_str()
		.unwrap()
		.to_owned();

	// Trigger permission request + tool_call, then quota exhaustion -> MUST NOT auto-retry on B.
	fx.set_state("prompt-err-A", "after-tool:1");
	send(
		&mut stdin,
		json!({
			"jsonrpc": "2.0", "id": 3, "method": "session/prompt",
			"params": { "sessionId": sid, "prompt": [{ "type": "text", "text": "mutate" }] }
		}),
	);
	let mut saw_perm = false;
	let err_resp = loop {
		let msg = recv(&mut reader);
		if msg.get("method").and_then(Value::as_str) == Some("session/request_permission") {
			saw_perm = true;
			assert_eq!(msg["params"]["sessionId"], sid);
			send(
				&mut stdin,
				json!({
					"jsonrpc": "2.0", "id": msg["id"],
					"result": { "outcome": { "outcome": "selected", "optionId": "reject_once" } }
				}),
			);
		} else if msg.get("id").and_then(Value::as_u64) == Some(3) {
			break msg;
		}
	};
	assert!(saw_perm);
	assert_eq!(err_resp["error"]["code"], -32040);

	// Verify session/cancel passthrough stops streaming prompt.
	send(
		&mut stdin,
		json!({
			"jsonrpc": "2.0", "id": 4, "method": "session/prompt",
			"params": { "sessionId": sid, "prompt": [{ "type": "text", "text": "numbers 1 to 200" }] }
		}),
	);
	let mut sent_cancel = false;
	let cancel_resp = loop {
		let msg = recv(&mut reader);
		if msg.get("method").and_then(Value::as_str) == Some("session/update") && !sent_cancel {
			sent_cancel = true;
			send(
				&mut stdin,
				json!({ "jsonrpc": "2.0", "id": 5, "method": "session/cancel", "params": { "sessionId": sid } }),
			);
		} else if msg.get("id").and_then(Value::as_u64) == Some(4) {
			break msg;
		}
	};
	assert!(sent_cancel);
	assert_eq!(cancel_resp["result"]["stopReason"], "cancelled");

	drop(stdin);
	let _ = child.wait();
}

#[test]
fn a8_switch_failure_rollback_crash_auto_restart_and_journal_restart_recovery_without_secrets() {
	let fx = ProxyFixture::new(&[("A", "alice@example.com"), ("B", "bob@example.com")]);
	let a = AccountId::primary();
	let b = AccountId::secondary("B").unwrap();
	let ws = fx.workspace();
	let cfg = AcpAutoSwitchConfig {
		priority: vec![a.clone(), b.clone()],
		low_quota_threshold: 0.0,
		request_timeout: Duration::from_secs(10),
		recovery_timeout: Some(Duration::from_secs(5)),
		recovery_backoff_ms: vec![20, 40],
		..AcpAutoSwitchConfig::default()
	};
	let eng = AcpProxyEngine::start(fx.agy(), fx.root.clone(), cfg.clone(), |_| {}).unwrap();
	let sid = eng.create_session(&ws).unwrap();
	eng.prompt_session(
		&sid,
		"SECRET_PHRASE_XYZ",
		&mut |_| {},
		&mut reject_permission_result,
	)
	.unwrap();

	// 1. Switch to B fails, rollback to A retries once after transient failure and succeeds.
	fx.set_state("fail-init-B", "always");
	fx.set_state("fail-init-A", "1");
	let err = eng.switch_to(&b, SwitchReason::Manual).unwrap_err();
	assert!(format!("{err:#}").contains("已回滚并恢复原账号 A"));
	assert_eq!(eng.active_account(), a);

	// 2. Kill underlying mock child process during an in-flight turn -> auto-restart, no replay.
	let old_pid = eng.active_pid().unwrap();
	let eng_ref = &eng;
	let sid_kill = sid.clone();
	let kill_thread = thread::spawn(move || {
		thread::sleep(Duration::from_millis(80));
		let _ = Command::new("kill")
			.args(["-9", &old_pid.to_string()])
			.status();
	});
	let crash_err = eng_ref
		.prompt_session(
			&sid_kill,
			"HANG",
			&mut |_| {},
			&mut reject_permission_result,
		)
		.unwrap_err();
	kill_thread.join().unwrap();
	assert!(matches!(
		crash_err.kind,
		AcpPromptFailureKind::CrashedAndRestarted
	));
	let new_pid = eng.active_pid().unwrap();
	assert_ne!(old_pid, new_pid);
	drop(eng);

	// 3. Journal permissions and zero secrets check.
	let jpath = state_journal_path(&fx.root);
	let mode = fs::metadata(&jpath).unwrap().mode() & 0o777;
	assert_eq!(mode, 0o600);
	let raw = fs::read_to_string(&jpath).unwrap();
	assert!(!raw.contains("alice@example.com"));
	assert!(!raw.contains("bob@example.com"));
	assert!(!raw.contains("SECRET_PHRASE_XYZ"));

	// 4. Restart recovery from persisted Switching journal recovers source account A.
	let mut map = BTreeMap::new();
	map.insert(a.clone(), "native-old".to_owned());
	save_journal(
		&fx.root,
		&AcpStateJournal::new(
			a.clone(),
			AcpStatePhase::Switching {
				from: a.clone(),
				to: b,
			},
			vec![PersistedSession {
				logical_id: sid,
				cwd: ws,
				native_by_account: map,
				closed: false,
			}],
		),
	)
	.unwrap();
	let seen_recovered = Arc::new(std::sync::atomic::AtomicBool::new(false));
	let seen_bg = Arc::clone(&seen_recovered);
	let recovered = AcpProxyEngine::recover_pending(fx.agy(), fx.root.clone(), cfg, move |ev| {
		if matches!(ev, AcpRecoveryEvent::Recovered { .. }) {
			seen_bg.store(true, std::sync::atomic::Ordering::Release);
		}
	})
	.unwrap();
	assert!(seen_recovered.load(std::sync::atomic::Ordering::Acquire));
	assert_eq!(recovered, Some(a.clone()));
	let loaded = load_journal(&fx.root).unwrap().unwrap();
	assert_eq!(loaded.phase, AcpStatePhase::Ready);
	assert_eq!(loaded.active_account, a);
}

#[test]
fn a9_three_sessions_roundtrip_plus_closed_b_session_handoff_zero_internal_dir_touch() {
	let fx = ProxyFixture::new(&[("A", "alice@example.com"), ("B", "bob@example.com")]);
	let a = AccountId::primary();
	let b = AccountId::secondary("B").unwrap();
	let report = verify_roundtrip(fx.agy(), fx.root.clone(), a, b, 3).unwrap();
	assert!(!report.touched_internal_dirs);
	assert!(report.all_three_verified);
	assert!(report.closed_target_session_verified);
	assert_eq!(report.sessions.len(), 3);
	for s in &report.sessions {
		assert!(s.created_ok);
		assert!(s.target_handoff_injected);
		assert!(s.target_recalled_source_label);
		assert!(s.return_handoff_injected);
		assert!(s.return_recalled_target_label);
	}
	assert!(
		!Path::new(&fx.root)
			.join("profiles/B/.gemini/antigravity-cli/conversations")
			.exists()
	);
}
