use std::{
	collections::BTreeMap,
	io::{self, BufRead, Write},
	path::PathBuf,
	sync::{
		Arc, Mutex,
		atomic::{AtomicU64, Ordering},
		mpsc,
	},
	thread,
};

use anyhow::Result;
use serde_json::{Value, json};

use crate::{AccountId, Agy};

use super::{
	engine::AcpProxyEngine,
	engine_types::AcpPromptFailureKind,
	recovery::AcpRecoveryEvent,
	scheduler::{AcpAutoSwitchConfig, SwitchReason},
};

struct ProxyIo {
	stdout: Mutex<io::Stdout>,
	next_perm_id: AtomicU64,
	pending_perms: Mutex<BTreeMap<u64, mpsc::SyncSender<Value>>>,
}

impl ProxyIo {
	fn new() -> Self {
		Self {
			stdout: Mutex::new(io::stdout()),
			next_perm_id: AtomicU64::new(100_000),
			pending_perms: Mutex::new(BTreeMap::new()),
		}
	}

	fn send(&self, msg: &Value) {
		if let Ok(mut out) = self.stdout.lock()
			&& let Ok(bytes) = serde_json::to_vec(msg)
		{
			let _ = out.write_all(&bytes);
			let _ = out.write_all(b"\n");
			let _ = out.flush();
		}
	}

	fn reply_result(&self, id: Option<&Value>, result: Value) {
		if let Some(id) = id {
			self.send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
		}
	}

	fn reply_error(&self, id: Option<&Value>, code: i64, message: &str) {
		if let Some(id) = id {
			self.send(&json!({
				"jsonrpc": "2.0",
				"id": id,
				"error": { "code": code, "message": message }
			}));
		}
	}

	fn request_permission(&self, logical_id: &str, params: &Value) -> Value {
		let perm_id = self.next_perm_id.fetch_add(1, Ordering::Relaxed);
		let (tx, rx) = mpsc::sync_channel(1);
		if let Ok(mut map) = self.pending_perms.lock() {
			map.insert(perm_id, tx);
		}
		let mut rewritten = params.clone();
		if let Some(obj) = rewritten.as_object_mut() {
			obj.insert("sessionId".to_owned(), Value::String(logical_id.to_owned()));
		}
		self.send(&json!({
			"jsonrpc": "2.0",
			"id": perm_id,
			"method": "session/request_permission",
			"params": rewritten
		}));
		let reply = rx
			.recv()
			.unwrap_or_else(|_| json!({ "outcome": { "outcome": "cancelled" } }));
		if let Ok(mut map) = self.pending_perms.lock() {
			map.remove(&perm_id);
		}
		reply
	}

	fn deliver_client_response(&self, msg: &Value) {
		let Some(id) = msg.get("id").and_then(Value::as_u64) else {
			return;
		};
		let tx = self
			.pending_perms
			.lock()
			.ok()
			.and_then(|mut map| map.remove(&id));
		if let Some(tx) = tx {
			let result = msg
				.get("result")
				.cloned()
				.unwrap_or_else(|| json!({ "outcome": { "outcome": "cancelled" } }));
			let _ = tx.send(result);
		}
	}
}

/// Run the standard ACP stdio JSON-RPC proxy server backed by `AcpProxyEngine`.
pub fn run_stdio_proxy(agy: Agy, root: PathBuf, config: AcpAutoSwitchConfig) -> Result<()> {
	let engine = Arc::new(AcpProxyEngine::start(agy, root, config, |event| {
		log_recovery_event(&event);
	})?);
	let io = Arc::new(ProxyIo::new());
	let mut workers = Vec::new();

	let stdin = io::stdin();
	for line in stdin.lock().lines() {
		let Ok(line) = line else {
			break;
		};
		if line.trim().is_empty() {
			continue;
		}
		let Ok(msg) = serde_json::from_str::<Value>(&line) else {
			continue;
		};
		if msg.get("method").is_none() && msg.get("id").is_some() {
			io.deliver_client_response(&msg);
			continue;
		}
		let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
		if method == "session/prompt" {
			let eng = Arc::clone(&engine);
			let pio = Arc::clone(&io);
			workers.push(thread::spawn(move || handle_prompt(&eng, &pio, msg)));
		} else if method == "seren/switch" {
			let eng = Arc::clone(&engine);
			let pio = Arc::clone(&io);
			workers.push(thread::spawn(move || handle_switch(&eng, &pio, msg)));
		} else {
			handle_control(&engine, &io, msg);
		}
	}

	engine.shutdown();
	for w in workers {
		let _ = w.join();
	}
	Ok(())
}

fn handle_control(engine: &AcpProxyEngine, io: &ProxyIo, msg: Value) {
	let id = msg.get("id");
	let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
	let params = msg.get("params").unwrap_or(&Value::Null);
	match method {
		"initialize" => match engine.initialize_info() {
			Ok(info) => {
				let mut session_caps = serde_json::Map::new();
				for cap in ["load", "resume", "list", "close"] {
					session_caps.insert(cap.to_owned(), json!({}));
				}
				io.reply_result(
					id,
					json!({
						"protocolVersion": info.protocol_version.unwrap_or(1),
						"agentCapabilities": {
							"loadSession": true,
							"sessionCapabilities": session_caps,
							"_meta": {
								"seren": {
									"multiAccountAcp": true,
									"strategy": "logical_session_handoff",
									"activeAccount": engine.active_account()
								}
							}
						},
						"agentInfo": {
							"name": "Seren Multi-Account ACP Proxy",
							"version": env!("CARGO_PKG_VERSION")
						}
					}),
				);
			}
			Err(e) => io.reply_error(id, -32603, &format!("{e:#}")),
		},
		"session/new" => {
			let cwd = params
				.get("cwd")
				.and_then(Value::as_str)
				.map(PathBuf::from)
				.or_else(|| std::env::current_dir().ok());
			let Some(cwd) = cwd else {
				io.reply_error(id, -32602, "missing cwd");
				return;
			};
			match engine.create_session(&cwd) {
				Ok(sid) => io.reply_result(id, json!({ "sessionId": sid })),
				Err(e) => io.reply_error(id, -32603, &format!("{e:#}")),
			}
		}
		"session/load" | "session/resume" => {
			let Some(sid) = params.get("sessionId").and_then(Value::as_str) else {
				io.reply_error(id, -32602, "missing sessionId");
				return;
			};
			let cwd = params
				.get("cwd")
				.and_then(Value::as_str)
				.map(PathBuf::from)
				.or_else(|| std::env::current_dir().ok());
			let Some(cwd) = cwd else {
				io.reply_error(id, -32602, "missing cwd");
				return;
			};
			match engine.load_session(sid, &cwd) {
				Ok(()) => io.reply_result(id, json!({})),
				Err(e) => io.reply_error(id, -32603, &format!("{e:#}")),
			}
		}
		"session/list" => match engine.list_sessions() {
			Ok(list) => {
				let sessions: Vec<Value> = list
					.into_iter()
					.map(|s| {
						json!({
							"sessionId": s.logical_id,
							"cwd": s.cwd,
							"closed": s.closed,
							"turns": s.turns
						})
					})
					.collect();
				io.reply_result(id, json!({ "sessions": sessions }));
			}
			Err(e) => io.reply_error(id, -32603, &format!("{e:#}")),
		},
		"session/close" => {
			let Some(sid) = params.get("sessionId").and_then(Value::as_str) else {
				io.reply_error(id, -32602, "missing sessionId");
				return;
			};
			match engine.close_session(sid) {
				Ok(()) => io.reply_result(id, json!({})),
				Err(e) => io.reply_error(id, -32603, &format!("{e:#}")),
			}
		}
		"session/cancel" => {
			if let Some(sid) = params.get("sessionId").and_then(Value::as_str) {
				let _ = engine.cancel_session(sid);
			}
			io.reply_result(id, json!({}));
		}
		"seren/status" => match engine.status() {
			Ok(st) => io.reply_result(id, serde_json::to_value(st).unwrap_or(Value::Null)),
			Err(e) => io.reply_error(id, -32603, &format!("{e:#}")),
		},
		"seren/quota" => {
			let Some(raw) = params.get("account").and_then(Value::as_str) else {
				io.reply_error(id, -32602, "missing account");
				return;
			};
			match AccountId::new(raw).and_then(|acc| engine.refresh_quota(&acc)) {
				Ok(snap) => io.reply_result(id, serde_json::to_value(snap).unwrap_or(Value::Null)),
				Err(e) => io.reply_error(id, -32603, &format!("{e:#}")),
			}
		}
		_ => io.reply_error(id, -32601, "method not found"),
	}
}

fn handle_prompt(engine: &AcpProxyEngine, io: &ProxyIo, msg: Value) {
	let id = msg.get("id");
	let params = msg.get("params").unwrap_or(&Value::Null);
	let Some(sid) = params.get("sessionId").and_then(Value::as_str) else {
		io.reply_error(id, -32602, "missing sessionId");
		return;
	};
	let prompt_text = extract_prompt_text(params);
	let sid_owned = sid.to_owned();
	let res = engine.prompt_session(
		sid,
		&prompt_text,
		&mut |update| {
			io.send(&json!({
				"jsonrpc": "2.0",
				"method": "session/update",
				"params": {
					"sessionId": sid_owned,
					"update": update
				}
			}));
		},
		&mut |perm_params| io.request_permission(&sid_owned, perm_params),
	);
	match res {
		Ok(out) => io.reply_result(
			id,
			json!({
				"stopReason": out.stop_reason.unwrap_or_else(|| "end_turn".to_owned()),
				"_meta": {
					"seren": {
						"account": out.account,
						"switchedTo": out.switched_to,
						"handoffInjected": out.handoff_injected
					}
				}
			}),
		),
		Err(err) => {
			let code = match err.kind {
				AcpPromptFailureKind::PausedAfterSideEffect => -32040,
				AcpPromptFailureKind::CrashedAndRestarted => -32041,
				AcpPromptFailureKind::ExhaustedNoAlternative => -32042,
				AcpPromptFailureKind::RpcError => {
					err.rpc_error.as_ref().map(|e| e.code).unwrap_or(-32603)
				}
			};
			io.reply_error(id, code, &err.message);
		}
	}
}

fn handle_switch(engine: &AcpProxyEngine, io: &ProxyIo, msg: Value) {
	let id = msg.get("id");
	let params = msg.get("params").unwrap_or(&Value::Null);
	let Some(raw) = params.get("account").and_then(Value::as_str) else {
		io.reply_error(id, -32602, "missing account");
		return;
	};
	let account = match AccountId::new(raw) {
		Ok(a) => a,
		Err(e) => {
			io.reply_error(id, -32602, &format!("{e:#}"));
			return;
		}
	};
	match engine.switch_to(&account, SwitchReason::Manual) {
		Ok(report) => io.reply_result(id, serde_json::to_value(report).unwrap_or(Value::Null)),
		Err(e) => io.reply_error(id, -32603, &format!("{e:#}")),
	}
}

fn extract_prompt_text(params: &Value) -> String {
	params
		.get("prompt")
		.and_then(Value::as_array)
		.map(|arr| {
			arr.iter()
				.filter_map(|block| block.get("text").and_then(Value::as_str))
				.collect::<Vec<_>>()
				.join("\n")
		})
		.unwrap_or_default()
}

fn log_recovery_event(event: &AcpRecoveryEvent) {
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
			eprintln!("ACP 底层进程退出，已自动拉起账号 {account}（未重发在途消息）")
		}
	}
}
