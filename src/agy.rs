use std::{
	env,
	ffi::OsString,
	path::{Path, PathBuf},
	process::{Command, Output, Stdio},
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use uuid::Uuid;

const TOOL_POLICY: &str = r#"{
    "toolPermission":"strict",
    "permissions":{"deny":["read_file(*)","write_file(*)","command(*)","read_url(*)","execute_url(*)","mcp(*)"]}
}"#;

#[derive(Clone)]
pub struct Agy {
	executable: OsString,
	home: Option<PathBuf>,
}

impl Default for Agy {
	fn default() -> Self {
		Self::new("agy")
	}
}

impl Agy {
	/// Supply an absolute executable path or a program name resolved by PATH.
	pub fn new(executable: impl Into<OsString>) -> Self {
		Self {
			executable: executable.into(),
			home: None,
		}
	}

	pub(crate) fn in_home(&self, home: PathBuf) -> Self {
		Self {
			executable: self.executable.clone(),
			home: Some(home),
		}
	}

	pub(crate) fn command(&self, directory: &Path) -> Result<Command> {
		for key in [
			"GEMINI_API_KEY",
			"AGY_ADC_AUTH",
			"GOOGLE_APPLICATION_CREDENTIALS",
			"GOOGLE_GENAI_USE_VERTEXAI",
		] {
			ensure!(
				env::var_os(key).is_none_or(|s| s.is_empty()),
				"检测到 {key}，不能确认使用个人 Google 登录，已停止"
			);
		}
		let mut cmd = Command::new(&self.executable);
		if let Some(home) = &self.home {
			ensure!(home.is_absolute() && home.is_dir(), "缺少独立的 B 目录");
			cmd.env("HOME", home)
				.env("XDG_CONFIG_HOME", home.join("config"))
				.env("XDG_CACHE_HOME", home.join("cache"))
				.env("XDG_DATA_HOME", home.join("data"))
				.env("XDG_STATE_HOME", home.join("state"));
		}
		cmd.current_dir(directory).stdin(Stdio::null());
		Ok(cmd)
	}

	pub(crate) fn identity(&self, directory: &Path) -> Result<String> {
		self.signed_in(directory)?.context("未登录 Google 账号")
	}

	pub(crate) fn signed_in(&self, directory: &Path) -> Result<Option<String>> {
		let out = self
			.command(directory)?
			.args(["login", "--status"])
			.output()
			.context("无法运行 agy login --status")?;
		let text = std::str::from_utf8(&out.stdout)?.trim();
		let diagnostic = std::str::from_utf8(&out.stderr)?.trim();
		const SIGNED_OUT: &str = "Error: not signed in; run 'agy login' to sign in";
		if out.status.code() == Some(1)
			&& matches!((text, diagnostic), ("", SIGNED_OUT) | (SIGNED_OUT, ""))
		{
			return Ok(None);
		}
		ensure!(
			out.status.success() && diagnostic.is_empty(),
			"无法确认 Google 登录，请在官方 agy 中手动登录"
		);
		let email = text
			.strip_prefix("Signed in as ")
			.and_then(|s| s.strip_suffix(" (Google OAuth)."))
			.context("无法识别 agy 的 Google OAuth 身份格式，未继续")?;
		ensure!(
			email.split_once('@').is_some_and(|(user, domain)| {
				!user.is_empty() && !domain.is_empty() && !domain.contains('@')
			}) && !email.chars().any(char::is_whitespace),
			"无法确认唯一 Google 身份"
		);
		Ok(Some(email.to_lowercase()))
	}

	pub(crate) fn turn(
		&self,
		directory: &Path,
		expected: Option<Uuid>,
		prompt: &str,
		identity: &str,
	) -> Result<(Uuid, String)> {
		ensure!(self.identity(directory)? == identity, "请求前登录已变化");
		let mut cmd = self.command(directory)?;
		cmd.args([
			"--no-server",
			"--disable-slash-commands",
			"--settings",
			TOOL_POLICY,
			"--print-timeout",
			"120s",
			"--output-format",
			"stream-json",
		]);
		if let Some(id) = expected {
			cmd.arg("--conversation").arg(id.to_string());
		}
		let output = cmd.arg("-p").arg(prompt).output().context("无法启动 agy")?;
		ensure!(
			self.identity(directory)? == identity,
			"请求后登录已变化，无法归因"
		);
		read_turn(output, expected)
	}
}

// Never persist model output, error messages, prompts or raw event streams.
fn read_turn(output: Output, expected: Option<Uuid>) -> Result<(Uuid, String)> {
	if !output.status.success() {
		bail!("{} (agy {})", failure(&output), output.status);
	}
	let mut init = None;
	let mut answer = None;
	for line in std::str::from_utf8(&output.stdout)?
		.lines()
		.filter(|s| !s.trim().is_empty())
	{
		let obj: Value = serde_json::from_str(line).context("agy 输出不是有效的事件流")?;
		ensure!(answer.is_none(), "最终结果之后仍有事件");
		match obj["event"].as_str() {
			Some("init") => {
				let id = event_id(&obj)?;
				ensure!(
					init.is_none() && expected.is_none_or(|e| e == id),
					"会话 ID 与预期不符"
				);
				init = Some(id);
			}
			Some("step_update") => {
				let step = &obj["step_update"];
				let kind = step["step_type"]
					.as_str()
					.filter(|s| {
						s.len() < 48 && s.chars().all(|c| c.is_ascii_alphabetic() || c == '_')
					})
					.unwrap_or("unknown");
				ensure!(Some(event_id(step)?) == init, "步骤属于其他会话");
				ensure!(
					matches!(
						step["step_type"].as_str(),
						Some("user_input" | "agent_response" | "checkpoint" | "system_message")
					) && step.get("tool_name").is_none_or(Value::is_null)
						&& step.get("tool_info").is_none_or(Value::is_null)
						&& step.get("subagent_info").is_none_or(Value::is_null),
					"检测到工具、子代理或未知步骤 {kind}，无法证明仅凭上下文回答"
				);
			}
			Some("result") => {
				let result = &obj["result"];
				// A failed request can lack an ID. Never treat it as a successful resume.
				ensure!(result["status"] == "SUCCESS", "{}", failure(&output));
				let id = event_id(result)?;
				ensure!(Some(id) == init, "最终会话 ID 未匹配");
				let text = result["response"].as_str().context("缺少最终回答")?;
				answer = Some((id, text.trim().to_owned()));
			}
			_ => bail!("无法识别 agy 事件类型，未通过验证"),
		}
	}

	answer.context("未收到最终结果，不能确认本轮执行情况")
}

fn event_id(event: &Value) -> Result<Uuid> {
	let id = Uuid::parse_str(event["conversation_id"].as_str().context("缺少会话 ID")?)?;
	ensure!(!id.is_nil(), "会话 ID 为空");
	Ok(id)
}

fn failure(output: &Output) -> &'static str {
	let text = format!(
		"{} {}",
		String::from_utf8_lossy(&output.stderr),
		String::from_utf8_lossy(&output.stdout)
	)
	.to_lowercase();
	if text.contains("not found") && text.contains("conversation") {
		"agy 报告未找到目标会话"
	} else if text.contains("permission denied") || text.contains("access denied") {
		"agy 报告访问被拒绝"
	} else if text.contains("timeout") || text.contains("deadline exceeded") {
		"agy 请求超时，未判断上下文"
	} else if text.contains("quota") || text.contains("resource_exhausted") {
		"agy 请求失败，包含额度或资源限制提示"
	} else if text.contains("locked") || text.contains("already in use") {
		"agy 报告会话可能被占用"
	} else {
		"agy 调用未成功，不能据此判定跨账号恢复失败"
	}
}
