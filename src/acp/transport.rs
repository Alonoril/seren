use std::{
	collections::BTreeSet,
	path::Path,
	process::{Child, ChildStdin, Stdio},
	sync::{
		Arc, Mutex,
		atomic::{AtomicU64, Ordering},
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
	tracker::{TurnSideEffectTracker, extract_text_delta, update_kind},
	transport_router::{
		SharedRouter, TurnEvent, build_outcome, configure_args, read_stderr_loop, read_stdout_loop,
		write_json_line,
	},
};

/// Multiplexed stdio JSON-RPC 2.0 transport supporting concurrent ACP sessions.
pub struct AcpTransport {
	child: Mutex<Option<Child>>,
	pid: u32,
	stdin: Arc<Mutex<Option<ChildStdin>>>,
	next_id: AtomicU64,
	timeout: Duration,
	router: Arc<SharedRouter>,
	stdout_thread: Mutex<Option<JoinHandle<()>>>,
	stderr_thread: Mutex<Option<JoinHandle<()>>>,
}

impl AcpTransport {
	pub fn spawn(agy: &Agy, options: &AcpLaunchOptions) -> Result<Self> {
		let mut cmd = agy.command(&options.cwd)?;
		configure_args(&mut cmd, options);
		cmd.stdin(Stdio::piped())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped());
		let mut child = cmd.spawn().context("无法启动 agy acp --stdio")?;
		let pid = child.id();
		let stdin = child.stdin.take().context("缺少 ACP stdin 管道")?;
		let stdout = child.stdout.take().context("缺少 ACP stdout 管道")?;
		let stderr = child.stderr.take().context("缺少 ACP stderr 管道")?;
		let router = Arc::new(SharedRouter::new());
		let r_out = Arc::clone(&router);
		let r_err = Arc::clone(&router);
		let stdout_thread = thread::spawn(move || read_stdout_loop(stdout, r_out));
		let stderr_thread = thread::spawn(move || read_stderr_loop(stderr, r_err));
		Ok(Self {
			child: Mutex::new(Some(child)),
			pid,
			stdin: Arc::new(Mutex::new(Some(stdin))),
			next_id: AtomicU64::new(1),
			timeout: options.request_timeout,
			router,
			stdout_thread: Mutex::new(Some(stdout_thread)),
			stderr_thread: Mutex::new(Some(stderr_thread)),
		})
	}

	pub fn pid(&self) -> u32 {
		self.pid
	}

	pub fn is_alive(&self) -> bool {
		if self.router.dead.load(Ordering::Acquire) {
			return false;
		}
		if let Ok(mut guard) = self.child.lock()
			&& let Some(child) = guard.as_mut()
		{
			return matches!(child.try_wait(), Ok(None));
		}
		false
	}

	pub fn initialize(&self) -> Result<InitializeInfo> {
		let params = json!({
			"protocolVersion": 1,
			"clientCapabilities": {},
			"clientInfo": { "name": "seren-acp-proxy", "version": env!("CARGO_PKG_VERSION") }
		});
		let result = match self.call_raw("initialize", params)? {
			Ok(val) => val,
			Err(err) => bail!("ACP initialize 失败（{}）: {}", err.code, err.message),
		};
		Ok(InitializeInfo::from_result(&result))
	}

	pub fn session_new(&self, cwd: &Path) -> Result<String> {
		let params = json!({ "cwd": cwd, "mcpServers": [] });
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

	pub fn session_attach(
		&self,
		method: &str,
		session_id: &str,
		cwd: &Path,
	) -> Result<SessionAttachResult> {
		if let Ok(mut counters) = self.router.replay_counters.lock() {
			counters.insert(session_id.to_owned(), 0);
		}
		let outcome = self.call_raw(
			method,
			json!({ "sessionId": session_id, "cwd": cwd, "mcpServers": [] }),
		)?;
		let replay_updates = self
			.router
			.replay_counters
			.lock()
			.ok()
			.and_then(|mut c| c.remove(session_id))
			.unwrap_or(0);
		Ok(match outcome {
			Ok(_) => SessionAttachResult::Attached { replay_updates },
			Err(error) => SessionAttachResult::Failed { error },
		})
	}

	pub fn session_close(&self, session_id: &str) -> Result<()> {
		let _ = self.call_raw("session/close", json!({ "sessionId": session_id }))?;
		Ok(())
	}

	pub fn session_cancel(&self, session_id: &str) -> Result<()> {
		let msg = json!({
			"jsonrpc": "2.0",
			"method": "session/cancel",
			"params": { "sessionId": session_id }
		});
		write_json_line(&self.stdin, &msg)
	}

	pub fn session_prompt(
		&self,
		session_id: &str,
		prompt_text: &str,
		on_update: &mut dyn FnMut(&Value),
		on_permission: &mut dyn FnMut(&Value) -> Value,
	) -> Result<PromptOutcome> {
		let (ev_tx, ev_rx) = mpsc::channel();
		{
			let mut active = self
				.router
				.active_sessions
				.lock()
				.map_err(|_| anyhow::anyhow!("ACP 会话路由锁已损坏"))?;
			ensure!(
				!active.contains_key(session_id),
				"该会话已有在途轮次，不能并发发送"
			);
			active.insert(session_id.to_owned(), ev_tx);
		}

		let id = self.next_id.fetch_add(1, Ordering::Relaxed);
		let (res_tx, res_rx) = mpsc::sync_channel(1);
		{
			let mut pending = self
				.router
				.pending_calls
				.lock()
				.map_err(|_| anyhow::anyhow!("ACP 请求路由锁已损坏"))?;
			pending.insert(id, res_tx);
		}
		let send_res = write_json_line(
			&self.stdin,
			&json!({
				"jsonrpc": "2.0",
				"id": id,
				"method": "session/prompt",
				"params": {
					"sessionId": session_id,
					"prompt": [{ "type": "text", "text": prompt_text }]
				}
			}),
		);
		if let Err(err) = send_res {
			self.cleanup_prompt(id, session_id);
			return Err(err);
		}

		let outcome = self.drive_prompt_loop(&ev_rx, &res_rx, on_update, on_permission);
		self.cleanup_prompt(id, session_id);
		outcome
	}

	fn drive_prompt_loop(
		&self,
		ev_rx: &Receiver<TurnEvent>,
		res_rx: &Receiver<std::result::Result<Value, RpcError>>,
		on_update: &mut dyn FnMut(&Value),
		on_permission: &mut dyn FnMut(&Value) -> Value,
	) -> Result<PromptOutcome> {
		let deadline = Instant::now() + self.timeout;
		let mut tracker = TurnSideEffectTracker::new();
		let mut text = String::new();
		let mut update_count = 0usize;
		let mut update_kinds = BTreeSet::new();

		loop {
			if let Ok(resp) = res_rx.try_recv() {
				while let Ok(ev) = ev_rx.try_recv() {
					self.handle_event(
						ev,
						&mut tracker,
						&mut text,
						&mut update_count,
						&mut update_kinds,
						on_update,
						on_permission,
					)?;
				}
				return Ok(build_outcome(
					resp,
					text,
					update_count,
					update_kinds,
					tracker,
				));
			}
			let now = Instant::now();
			ensure!(now < deadline, "ACP 等待响应超时");
			let slice = (deadline - now).min(Duration::from_millis(25));
			match ev_rx.recv_timeout(slice) {
				Ok(TurnEvent::Closed(msg)) => bail!("{msg}"),
				Ok(ev) => self.handle_event(
					ev,
					&mut tracker,
					&mut text,
					&mut update_count,
					&mut update_kinds,
					on_update,
					on_permission,
				)?,
				Err(RecvTimeoutError::Timeout) => {}
				Err(RecvTimeoutError::Disconnected) => {
					if let Ok(resp) = res_rx.try_recv() {
						return Ok(build_outcome(
							resp,
							text,
							update_count,
							update_kinds,
							tracker,
						));
					}
					bail!("agy acp 进程提前关闭了 stdout")
				}
			}
		}
	}

	#[allow(clippy::too_many_arguments)]
	fn handle_event(
		&self,
		ev: TurnEvent,
		tracker: &mut TurnSideEffectTracker,
		text: &mut String,
		update_count: &mut usize,
		update_kinds: &mut BTreeSet<String>,
		on_update: &mut dyn FnMut(&Value),
		on_permission: &mut dyn FnMut(&Value) -> Value,
	) -> Result<()> {
		match ev {
			TurnEvent::Update(update) => {
				*update_count += 1;
				update_kinds.insert(update_kind(&update));
				tracker.observe_update(&update);
				if let Some(delta) = extract_text_delta(&update) {
					text.push_str(delta);
				}
				on_update(&update);
			}
			TurnEvent::Permission { id, params } => {
				tracker.observe_permission_request();
				let result = on_permission(&params);
				write_json_line(
					&self.stdin,
					&json!({ "jsonrpc": "2.0", "id": id, "result": result }),
				)?;
			}
			TurnEvent::Closed(msg) => bail!("{msg}"),
		}
		Ok(())
	}

	fn cleanup_prompt(&self, req_id: u64, session_id: &str) {
		if let Ok(mut pending) = self.router.pending_calls.lock() {
			pending.remove(&req_id);
		}
		if let Ok(mut active) = self.router.active_sessions.lock() {
			active.remove(session_id);
		}
	}

	fn call_raw(
		&self,
		method: &str,
		params: Value,
	) -> Result<std::result::Result<Value, RpcError>> {
		let id = self.next_id.fetch_add(1, Ordering::Relaxed);
		let (tx, rx) = mpsc::sync_channel(1);
		{
			let mut pending = self
				.router
				.pending_calls
				.lock()
				.map_err(|_| anyhow::anyhow!("ACP 请求路由锁已损坏"))?;
			pending.insert(id, tx);
		}
		let msg = json!({
			"jsonrpc": "2.0",
			"id": id,
			"method": method,
			"params": params
		});
		if let Err(err) = write_json_line(&self.stdin, &msg) {
			if let Ok(mut pending) = self.router.pending_calls.lock() {
				pending.remove(&id);
			}
			return Err(err);
		}
		match rx.recv_timeout(self.timeout) {
			Ok(res) => Ok(res),
			Err(RecvTimeoutError::Timeout) => {
				if let Ok(mut pending) = self.router.pending_calls.lock() {
					pending.remove(&id);
				}
				bail!("ACP {method} 等待响应超时")
			}
			Err(RecvTimeoutError::Disconnected) => bail!("ACP 读取线程已退出"),
		}
	}

	pub fn shutdown(&self) {
		self.router.dead.store(true, Ordering::Release);
		if let Ok(mut guard) = self.stdin.lock() {
			guard.take();
		}
		if let Ok(mut guard) = self.child.lock()
			&& let Some(mut child) = guard.take()
		{
			let wait_until = Instant::now() + Duration::from_secs(1);
			while Instant::now() < wait_until {
				if matches!(child.try_wait(), Ok(Some(_))) {
					break;
				}
				thread::sleep(Duration::from_millis(20));
			}
			let _ = child.kill();
			let _ = child.wait();
		}
		if let Ok(mut h) = self.stdout_thread.lock()
			&& let Some(handle) = h.take()
		{
			let _ = handle.join();
		}
		if let Ok(mut h) = self.stderr_thread.lock()
			&& let Some(handle) = h.take()
		{
			let _ = handle.join();
		}
	}
}

impl Drop for AcpTransport {
	fn drop(&mut self) {
		self.shutdown();
	}
}
