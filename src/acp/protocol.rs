use std::{
	collections::BTreeSet,
	io::{BufRead, BufReader, Read, Write},
	path::Path,
	process::{Child, ChildStdin, Command, Stdio},
	sync::{
		Arc, Mutex,
		mpsc::{self, Receiver, RecvTimeoutError},
	},
	thread::{self, JoinHandle},
	time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::Agy;

use super::{
	protocol_types::{
		AcpLaunchOptions, InitializeInfo, PromptOutcome, RpcError, SessionAttachResult,
	},
	tracker::{TurnSideEffectTracker, extract_text_delta, sanitize_diagnostic, update_kind},
};

const MAX_STDERR_TAIL: usize = 4096;

#[derive(Clone)]
pub struct CancelHandle {
	stdin: Arc<Mutex<Option<ChildStdin>>>,
}

impl CancelHandle {
	pub fn cancel_session(&self, session_id: &str) -> Result<()> {
		let msg = json!({
			"jsonrpc": "2.0",
			"method": "session/cancel",
			"params": { "sessionId": session_id }
		});
		write_json_line(&self.stdin, &msg)
	}
}

enum Inbound {
	Message(Value),
	Eof,
}

/// Minimal stdio JSON-RPC 2.0 client for `agy acp --stdio`.
pub struct AcpClient {
	child: Option<Child>,
	stdin: Arc<Mutex<Option<ChildStdin>>>,
	rx: Receiver<Inbound>,
	next_id: u64,
	timeout: Duration,
	stderr_tail: Arc<Mutex<String>>,
	stdout_thread: Option<JoinHandle<()>>,
	stderr_thread: Option<JoinHandle<()>>,
}

impl AcpClient {
	pub fn spawn(agy: &Agy, options: &AcpLaunchOptions) -> Result<Self> {
		let mut cmd = agy.command(&options.cwd)?;
		Self::configure_args(&mut cmd, options);
		cmd.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped());
		let mut child = cmd.spawn().context("无法启动 agy acp --stdio")?;
		let stdin = child.stdin.take().context("缺少 ACP stdin 管道")?;
		let stdout = child.stdout.take().context("缺少 ACP stdout 管道")?;
		let stderr = child.stderr.take().context("缺少 ACP stderr 管道")?;
		let (tx, rx) = mpsc::channel();
		let stdout_thread = thread::spawn(move || read_stdout_loop(stdout, tx));
		let stderr_tail = Arc::new(Mutex::new(String::new()));
		let tail_clone = Arc::clone(&stderr_tail);
		let stderr_thread = thread::spawn(move || read_stderr_loop(stderr, tail_clone));
		Ok(Self {
			child: Some(child),
			stdin: Arc::new(Mutex::new(Some(stdin))),
			rx,
			next_id: 1,
			timeout: options.request_timeout,
			stderr_tail,
			stdout_thread: Some(stdout_thread),
			stderr_thread: Some(stderr_thread),
		})
	}

	fn configure_args(cmd: &mut Command, options: &AcpLaunchOptions) {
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

	pub fn cancel_handle(&self) -> CancelHandle {
		CancelHandle {
			stdin: Arc::clone(&self.stdin),
		}
	}

	pub fn initialize(&mut self) -> Result<InitializeInfo> {
		let params = json!({
			"protocolVersion": 1,
			"clientCapabilities": {},
			"clientInfo": { "name": "seren-acp-probe", "version": env!("CARGO_PKG_VERSION") }
		});
		let result = match self.call_raw("initialize", params)? {
			Ok(val) => val,
			Err(err) => bail!("ACP initialize 失败（{}）: {}", err.code, err.message),
		};
		Ok(InitializeInfo::from_result(&result))
	}

	pub fn session_new(&mut self, cwd: &Path) -> Result<String> {
		let params = json!({
			"cwd": cwd,
			"mcpServers": []
		});
		let result = match self.call_raw("session/new", params)? {
			Ok(val) => val,
			Err(err) => bail!("ACP session/new 失败（{}）: {}", err.code, err.message),
		};
		let id = result
			.get("sessionId")
			.or_else(|| result.get("session_id"))
			.and_then(Value::as_str)
			.context("ACP session/new 响应缺少 sessionId")?;
		ensure!(!id.is_empty(), "ACP session/new 返回空 sessionId");
		Ok(id.to_owned())
	}

	pub fn session_list(&mut self) -> Result<std::result::Result<Value, RpcError>> {
		self.call_raw("session/list", json!({}))
	}

	pub fn session_load(&mut self, session_id: &str, cwd: &Path) -> Result<SessionAttachResult> {
		self.session_attach("session/load", session_id, cwd)
	}

	pub fn session_resume(&mut self, session_id: &str, cwd: &Path) -> Result<SessionAttachResult> {
		self.session_attach("session/resume", session_id, cwd)
	}

	fn session_attach(
		&mut self,
		method: &str,
		session_id: &str,
		cwd: &Path,
	) -> Result<SessionAttachResult> {
		let id = self.send_request(
			method,
			json!({ "sessionId": session_id, "cwd": cwd, "mcpServers": [] }),
		)?;
		let deadline = Instant::now() + self.timeout;
		let mut replay_updates = 0usize;
		loop {
			let msg = self.recv_until(deadline)?;
			if msg.get("id").and_then(Value::as_u64) == Some(id) && msg.get("method").is_none() {
				return Ok(match extract_rpc_response(&msg) {
					Ok(_) => SessionAttachResult::Attached { replay_updates },
					Err(error) => SessionAttachResult::Failed { error },
				});
			}
			if msg.get("method").and_then(Value::as_str) == Some("session/update") {
				replay_updates += 1;
			} else if is_incoming_request(&msg) {
				self.reply_error(msg.get("id"), -32601, "unsupported during session attach")?;
			}
		}
	}

	pub fn session_prompt(
		&mut self,
		session_id: &str,
		prompt_text: &str,
		on_first_update: &mut dyn FnMut(),
		on_permission: &mut dyn FnMut(&Value) -> Value,
	) -> Result<PromptOutcome> {
		let params = json!({
			"sessionId": session_id,
			"prompt": [{ "type": "text", "text": prompt_text }]
		});
		let id = self.send_request("session/prompt", params)?;
		let deadline = Instant::now() + self.timeout;
		let mut tracker = TurnSideEffectTracker::new();
		let mut text = String::new();
		let mut update_count = 0usize;
		let mut update_kinds = BTreeSet::new();
		let mut first_hook_fired = false;

		loop {
			let msg = self.recv_until(deadline)?;
			if msg.get("id").and_then(Value::as_u64) == Some(id) && msg.get("method").is_none() {
				return Ok(match extract_rpc_response(&msg) {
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
				});
			}
			self.handle_turn_message(
				&msg,
				&mut tracker,
				&mut text,
				&mut update_count,
				&mut update_kinds,
				&mut first_hook_fired,
				on_first_update,
				on_permission,
			)?;
		}
	}

	#[allow(clippy::too_many_arguments)]
	fn handle_turn_message(
		&self,
		msg: &Value,
		tracker: &mut TurnSideEffectTracker,
		text: &mut String,
		update_count: &mut usize,
		update_kinds: &mut BTreeSet<String>,
		first_hook_fired: &mut bool,
		on_first_update: &mut dyn FnMut(),
		on_permission: &mut dyn FnMut(&Value) -> Value,
	) -> Result<()> {
		match msg.get("method").and_then(Value::as_str) {
			Some("session/update") => {
				if let Some(update) = msg.get("params").and_then(|p| p.get("update")) {
					*update_count += 1;
					update_kinds.insert(update_kind(update));
					tracker.observe_update(update);
					if let Some(delta) = extract_text_delta(update) {
						text.push_str(delta);
					}
					if !*first_hook_fired {
						*first_hook_fired = true;
						on_first_update();
					}
				}
			}
			Some("session/request_permission") => {
				tracker.observe_permission_request();
				let params = msg.get("params").unwrap_or(&Value::Null);
				let reply = on_permission(params);
				self.reply_result(msg.get("id"), reply)?;
			}
			Some(_) if is_incoming_request(msg) => {
				self.reply_error(msg.get("id"), -32601, "unsupported client method")?;
			}
			_ => {}
		}
		Ok(())
	}

	pub fn shutdown(mut self) {
		self.stop_inner();
	}

	fn stop_inner(&mut self) {
		if let Ok(mut guard) = self.stdin.lock() {
			guard.take();
		}
		if let Some(mut child) = self.child.take() {
			let wait_until = Instant::now() + Duration::from_secs(1);
			while Instant::now() < wait_until {
				if matches!(child.try_wait(), Ok(Some(_))) {
					break;
				}
				thread::sleep(Duration::from_millis(25));
			}
			let _ = child.kill();
			let _ = child.wait();
		}
		if let Some(handle) = self.stdout_thread.take() {
			let _ = handle.join();
		}
		if let Some(handle) = self.stderr_thread.take() {
			let _ = handle.join();
		}
	}

	fn call_raw(
		&mut self,
		method: &str,
		params: Value,
	) -> Result<std::result::Result<Value, RpcError>> {
		let id = self.send_request(method, params)?;
		let deadline = Instant::now() + self.timeout;
		loop {
			let msg = self.recv_until(deadline)?;
			if msg.get("id").and_then(Value::as_u64) == Some(id) && msg.get("method").is_none() {
				return Ok(extract_rpc_response(&msg));
			}
			if is_incoming_request(&msg) {
				self.reply_error(msg.get("id"), -32601, "unsupported client method")?;
			}
		}
	}

	fn send_request(&mut self, method: &str, params: Value) -> Result<u64> {
		let id = self.next_id;
		self.next_id += 1;
		let msg = json!({
			"jsonrpc": "2.0",
			"id": id,
			"method": method,
			"params": params
		});
		write_json_line(&self.stdin, &msg)?;
		Ok(id)
	}

	fn reply_result(&self, id: Option<&Value>, result: Value) -> Result<()> {
		let Some(id) = id else {
			return Ok(());
		};
		write_json_line(
			&self.stdin,
			&json!({ "jsonrpc": "2.0", "id": id, "result": result }),
		)
	}

	fn reply_error(&self, id: Option<&Value>, code: i64, message: &str) -> Result<()> {
		let Some(id) = id else {
			return Ok(());
		};
		write_json_line(
			&self.stdin,
			&json!({
				"jsonrpc": "2.0",
				"id": id,
				"error": { "code": code, "message": message }
			}),
		)
	}

	fn recv_until(&self, deadline: Instant) -> Result<Value> {
		let now = Instant::now();
		ensure!(now < deadline, "ACP 等待响应超时");
		match self.rx.recv_timeout(deadline - now) {
			Ok(Inbound::Message(val)) => Ok(val),
			Ok(Inbound::Eof) => {
				let tail = self
					.stderr_tail
					.lock()
					.map(|s| sanitize_diagnostic(&s))
					.unwrap_or_default();
				if tail.is_empty() {
					bail!("agy acp 进程提前关闭了 stdout")
				}
				bail!("agy acp 进程提前关闭了 stdout：{tail}")
			}
			Err(RecvTimeoutError::Timeout) => bail!("ACP 等待响应超时"),
			Err(RecvTimeoutError::Disconnected) => bail!("ACP 读取线程已退出"),
		}
	}
}

impl Drop for AcpClient {
	fn drop(&mut self) {
		self.stop_inner();
	}
}

fn write_json_line(stdin: &Arc<Mutex<Option<ChildStdin>>>, msg: &Value) -> Result<()> {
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

fn extract_rpc_response(msg: &Value) -> std::result::Result<Value, RpcError> {
	if let Some(err) = msg.get("error") {
		Err(RpcError::from_value(err))
	} else {
		Ok(msg.get("result").cloned().unwrap_or(Value::Null))
	}
}

fn is_incoming_request(msg: &Value) -> bool {
	msg.get("method").is_some() && msg.get("id").is_some()
}

fn read_stdout_loop(stdout: impl Read, tx: mpsc::Sender<Inbound>) {
	let reader = BufReader::new(stdout);
	for line in reader.lines() {
		let Ok(line) = line else {
			break;
		};
		if line.trim().is_empty() {
			continue;
		}
		if let Ok(val) = serde_json::from_str::<Value>(&line)
			&& tx.send(Inbound::Message(val)).is_err()
		{
			return;
		}
	}
	let _ = tx.send(Inbound::Eof);
}

fn read_stderr_loop(mut stderr: impl Read, tail: Arc<Mutex<String>>) {
	let mut buf = [0u8; 1024];
	while let Ok(n) = stderr.read(&mut buf) {
		if n == 0 {
			break;
		}
		let chunk = String::from_utf8_lossy(&buf[..n]);
		if let Ok(mut guard) = tail.lock() {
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
