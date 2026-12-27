use std::{
	collections::{BTreeMap, BTreeSet},
	io::{BufRead, BufReader, Read, Write},
	process::{ChildStdin, Command},
	sync::{
		Arc, Mutex,
		atomic::{AtomicBool, Ordering},
		mpsc::{self, SyncSender},
	},
};

use anyhow::{Context, Result};
use serde_json::Value;

use super::{
	protocol_types::{AcpLaunchOptions, PromptOutcome, RpcError},
	tracker::{QuotaErrorKind, TurnSideEffectTracker, sanitize_diagnostic},
};

const MAX_STDERR_TAIL: usize = 4096;

#[derive(Debug, Clone)]
pub enum TurnEvent {
	Update(Value),
	Permission { id: Value, params: Value },
	Closed(String),
}

pub(super) struct SharedRouter {
	pub(super) pending_calls:
		Mutex<BTreeMap<u64, SyncSender<std::result::Result<Value, RpcError>>>>,
	pub(super) active_sessions: Mutex<BTreeMap<String, mpsc::Sender<TurnEvent>>>,
	pub(super) replay_counters: Mutex<BTreeMap<String, usize>>,
	pub(super) dead: AtomicBool,
	pub(super) stderr_tail: Mutex<String>,
}

impl SharedRouter {
	pub(super) fn new() -> Self {
		Self {
			pending_calls: Mutex::new(BTreeMap::new()),
			active_sessions: Mutex::new(BTreeMap::new()),
			replay_counters: Mutex::new(BTreeMap::new()),
			dead: AtomicBool::new(false),
			stderr_tail: Mutex::new(String::new()),
		}
	}

	fn stderr_summary(&self) -> String {
		self.stderr_tail
			.lock()
			.map(|s| sanitize_diagnostic(&s))
			.unwrap_or_default()
	}

	fn fail_all(&self) {
		self.dead.store(true, Ordering::Release);
		let tail = self.stderr_summary();
		let reason = if tail.is_empty() {
			"agy acp 进程提前关闭了 stdout".to_owned()
		} else {
			format!("agy acp 进程提前关闭了 stdout：{tail}")
		};
		if let Ok(mut pending) = self.pending_calls.lock() {
			for (_, tx) in std::mem::take(&mut *pending) {
				let _ = tx.send(Err(RpcError {
					code: -32099,
					kind: QuotaErrorKind::Other,
					message: reason.clone(),
				}));
			}
		}
		if let Ok(mut sessions) = self.active_sessions.lock() {
			for (_, tx) in std::mem::take(&mut *sessions) {
				let _ = tx.send(TurnEvent::Closed(reason.clone()));
			}
		}
	}
}

pub(super) fn configure_args(cmd: &mut Command, options: &AcpLaunchOptions) {
	cmd.args(["acp", "--stdio"]);
	if options.disable_telemetry {
		cmd.arg("--disable-telemetry");
	}
	if let Some(dir) = &options.gemini_dir {
		cmd.arg("--gemini-dir").arg(dir);
	}
	if let Some(app_data) = &options.app_data_dir {
		cmd.arg("--app-data-dir").arg(app_data);
	}
}

pub(super) fn build_outcome(
	resp: std::result::Result<Value, RpcError>,
	text: String,
	update_count: usize,
	update_kinds: BTreeSet<String>,
	tracker: TurnSideEffectTracker,
) -> PromptOutcome {
	match resp {
		Ok(result) => PromptOutcome {
			completed: true,
			stop_reason: result
				.get("stopReason")
				.or_else(|| result.get("stop_reason"))
				.and_then(Value::as_str)
				.map(ToOwned::to_owned),
			text,
			error: None,
			update_count,
			update_kinds,
			tracker,
			usage_present: result.get("usage").is_some()
				|| result
					.get("_meta")
					.and_then(|m| m.get("usage").or_else(|| m.get("turnUsage")))
					.is_some(),
		},
		Err(error) => PromptOutcome {
			completed: false,
			stop_reason: None,
			text,
			error: Some(error),
			update_count,
			update_kinds,
			tracker,
			usage_present: false,
		},
	}
}

pub(super) fn write_json_line(stdin: &Arc<Mutex<Option<ChildStdin>>>, msg: &Value) -> Result<()> {
	let mut guard = stdin
		.lock()
		.map_err(|_| anyhow::anyhow!("ACP stdin 锁已损坏"))?;
	let pipe = guard.as_mut().context("ACP stdin 已关闭")?;
	let encoded = serde_json::to_vec(msg)?;
	pipe.write_all(&encoded)?;
	pipe.write_all(b"\n")?;
	pipe.flush()?;
	Ok(())
}

pub(super) fn read_stdout_loop(stdout: impl Read, router: Arc<SharedRouter>) {
	let reader = BufReader::new(stdout);
	for line in reader.lines() {
		let Ok(line) = line else {
			break;
		};
		if line.trim().is_empty() {
			continue;
		}
		let Ok(msg) = serde_json::from_str::<Value>(&line) else {
			continue;
		};
		route_inbound_message(msg, &router);
	}
	router.fail_all();
}

fn route_inbound_message(msg: Value, router: &SharedRouter) {
	if msg.get("method").is_none()
		&& let Some(id) = msg.get("id").and_then(Value::as_u64)
	{
		let sender = router
			.pending_calls
			.lock()
			.ok()
			.and_then(|mut map| map.remove(&id));
		if let Some(tx) = sender {
			let res = if let Some(err) = msg.get("error") {
				Err(RpcError::from_value(err))
			} else {
				Ok(msg.get("result").cloned().unwrap_or(Value::Null))
			};
			let _ = tx.send(res);
		}
		return;
	}
	let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
	let sid = msg
		.get("params")
		.and_then(|p| p.get("sessionId").or_else(|| p.get("session_id")))
		.and_then(Value::as_str);
	match (method, sid) {
		("session/update", Some(sid)) => {
			if let Some(update) = msg.get("params").and_then(|p| p.get("update")) {
				if let Ok(mut counters) = router.replay_counters.lock()
					&& let Some(c) = counters.get_mut(sid)
				{
					*c += 1;
				}
				let tx = router
					.active_sessions
					.lock()
					.ok()
					.and_then(|map| map.get(sid).cloned());
				if let Some(tx) = tx {
					let _ = tx.send(TurnEvent::Update(update.clone()));
				}
			}
		}
		("session/request_permission", Some(sid)) => {
			let Some(id) = msg.get("id").cloned() else {
				return;
			};
			let params = msg.get("params").cloned().unwrap_or(Value::Null);
			let tx = router
				.active_sessions
				.lock()
				.ok()
				.and_then(|map| map.get(sid).cloned());
			if let Some(tx) = tx {
				let _ = tx.send(TurnEvent::Permission { id, params });
			}
		}
		_ => {}
	}
}

pub(super) fn read_stderr_loop(mut stderr: impl Read, router: Arc<SharedRouter>) {
	let mut buf = [0u8; 1024];
	while let Ok(n) = stderr.read(&mut buf) {
		if n == 0 {
			break;
		}
		let chunk = String::from_utf8_lossy(&buf[..n]);
		if let Ok(mut guard) = router.stderr_tail.lock() {
			guard.push_str(&chunk);
			if guard.len() > MAX_STDERR_TAIL {
				let mut cut = guard.len() - MAX_STDERR_TAIL;
				while !guard.is_char_boundary(cut) {
					cut += 1;
				}
				guard.drain(..cut);
			}
		}
	}
}
