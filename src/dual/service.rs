use crate::Agy;
use anyhow::{Context, Result, ensure};
use std::{
	collections::{BTreeMap, BTreeSet},
	path::Path,
	process::Command,
};
use uuid::Uuid;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Live {
	pub pid: u32,
	port: u16,
	authenticated: bool,
	pub(crate) active: u32,
}

impl Agy {
	pub(crate) fn server(&self, dir: &Path) -> Result<Live> {
		let live = self.service(dir)?.context("没有运行中的服务")?;
		ensure!(live.authenticated, "没有可确认的已认证服务");
		Ok(live)
	}
	pub(crate) fn service(&self, cwd: &Path) -> Result<Option<Live>> {
		let out = self.command(cwd)?.args(["server", "status"]).output()?;
		ensure!(out.status.success(), "无法确认服务状态");
		let text = std::str::from_utf8(&out.stdout)?;
		if text.trim() == "Status: inactive" {
			return Ok(None);
		}
		let field = |key: &str| -> Result<&str> {
			let mut values = text
				.lines()
				.filter_map(|line| line.strip_prefix(key))
				.map(str::trim);
			let first = values.next().context("服务缺少状态字段")?;
			ensure!(values.next().is_none(), "服务状态有歧义");
			Ok(first)
		};
		ensure!(field("Status:")? == "running", "服务状态不明");
		let pid = field("PID:")?.parse()?;
		let port = field("Address:")?
			.strip_prefix("http://127.0.0.1:")
			.context("需要本机 IPv4 共享服务")?
			.parse()?;
		ensure!(pid > 0 && port > 0, "服务地址无效");
		Ok(Some(Live {
			pid,
			port,
			active: field("Active turns:")?.parse()?,
			authenticated: field("Auth:")? == "ok",
		}))
	}

	pub(crate) fn control(&self, cwd: &Path, action: &str) -> Result<Option<u32>> {
		let out = self.command(cwd)?.args(["server", action]).output()?;
		ensure!(out.status.success(), "agy server {action} 执行失败");
		if action == "stop" {
			return Ok(None);
		}
		let stdout = std::str::from_utf8(&out.stdout)?;
		let pid = stdout
			.lines()
			.find_map(|l| {
				l.strip_prefix("Shared CLI server started (pid ")?
					.split_once(',')?
					.0
					.parse::<u32>()
					.ok()
			})
			.context("无法核实本次启动的 PID")?;
		Ok(Some(pid))
	}
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Clients {
	pub sessions: BTreeSet<Uuid>,
	processes: BTreeMap<u32, String>,
}

impl Clients {
	pub fn originals_alive(&self) -> Result<()> {
		if self.processes.is_empty() {
			return Ok(());
		}
		let pids = self.processes.keys().copied().collect();
		ensure!(
			Live::terminal_rows(pids)? == self.processes,
			"原终端已退出或被替换"
		);
		Ok(())
	}
	pub fn contains(&self, found: &Self) -> bool {
		found
			.processes
			.iter()
			.all(|(pid, row)| self.processes.get(pid) == Some(row))
			&& found.sessions.is_subset(&self.sessions)
	}
	pub fn same_terminals(&self, other: &Self) -> bool {
		self.processes == other.processes
	}
}

fn observe(cmd: &mut Command) -> Result<String> {
	let out = cmd.output().context("无法运行 lsof 或 ps")?;
	ensure!(out.status.success(), "无法核对服务进程和终端");
	Ok(String::from_utf8(out.stdout)?)
}

#[derive(Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ServiceId {
	pub pid: u32,
	port: u16,
	process: String,
}

impl Live {
	pub fn identity(&self) -> Result<ServiceId> {
		let raw = observe(
			Command::new("ps")
				.args(["-p", &self.pid.to_string(), "-o", "pid=,lstart=,comm="])
				.env("LC_ALL", "C"),
		)?;
		let process = raw.trim();
		ensure!(
			process.lines().count() == 1
				&& process.split_whitespace().next() == Some(self.pid.to_string().as_str())
				&& Path::new(
					process
						.split_whitespace()
						.last()
						.context("缺少服务进程名")?
				)
				.file_name()
				.is_some_and(|x| x == "agy"),
			"无法识别 agy 服务进程"
		);
		Ok(ServiceId {
			pid: self.pid,
			port: self.port,
			process: process.to_owned(),
		})
	}

	pub fn idle(&self) -> Result<()> {
		ensure!(self.active == 0, "共享服务还有活跃任务，拒绝停止");
		Ok(())
	}
	pub(crate) fn is_authenticated(&self) -> bool {
		self.authenticated
	}
	pub fn ready(&self) -> Result<()> {
		self.idle()?;
		ensure!(self.authenticated, "服务未通过认证");
		Ok(())
	}
	fn processes(&self) -> Result<BTreeMap<u32, String>> {
		let raw = observe(Command::new("lsof").args([
			"-nP",
			"-a",
			&format!("-iTCP:{}", self.port),
			"-sTCP:ESTABLISHED",
			"-Fpcn",
		]));
		let raw = match raw {
			Ok(raw) => raw,
			Err(_) => {
				// lsof returns 1 both for no matches and for errors. Verify a lone listener.
				let all = observe(Command::new("lsof").args([
					"-nP",
					&format!("-iTCP:{}", self.port),
					"-FpcnT",
				]))?;
				let expected = format!("p{}\ncagy\nn127.0.0.1:{}\nTST=LISTEN", self.pid, self.port);
				let fields = all
					.lines()
					.filter(|l| l.starts_with(['p', 'c', 'n']) || l.starts_with("TST="))
					.collect::<Vec<_>>()
					.join("\n");
				ensure!(fields == expected, "无法确认服务没有客户端");
				return Ok(BTreeMap::new());
			}
		};
		let mut pid = None;
		let mut clients = BTreeSet::new();
		let mut incoming = BTreeSet::new();
		let mut outgoing = BTreeSet::new();
		let address = format!("127.0.0.1:{}", self.port);
		for line in raw.lines() {
			if let Some(p) = line.strip_prefix('p') {
				pid = Some(p.parse::<u32>()?);
			}
			if let Some(name) = line.strip_prefix('c') {
				ensure!(name == "agy", "存在非 agy 客户端");
			}
			if let Some(value) = line.strip_prefix('n') {
				let (local, remote) = value.split_once("->").context("未知连接")?;
				let p = pid.context("缺少连接进程")?;
				if p == self.pid {
					ensure!(local == address, "服务端口不匹配");
					incoming.insert(remote);
				} else {
					ensure!(remote == address, "客户端端口不匹配");
					outgoing.insert(local);
					clients.insert(p);
				}
			}
		}
		ensure!(
			!clients.is_empty() && incoming == outgoing,
			"终端连接不完整"
		);
		Self::terminal_rows(clients)
	}
	fn terminal_rows(mut clients: BTreeSet<u32>) -> Result<BTreeMap<u32, String>> {
		let list = clients
			.iter()
			.map(u32::to_string)
			.collect::<Vec<_>>()
			.join(",");
		let rows = observe(
			Command::new("ps")
				.args(["-p", &list, "-o", "pid=,tty=,lstart=,comm="])
				.env("LC_ALL", "C"),
		)?;
		let mut result = BTreeMap::new();
		for row in rows.lines() {
			let mut fields = row.split_whitespace();
			let p = fields.next().context("终端 PID 缺失")?.parse()?;
			ensure!(
				clients.remove(&p)
					&& fields.next().is_some_and(|tty| tty.starts_with("tty"))
					&& row.trim_end().ends_with("agy"),
				"存在未知或非交互终端"
			);
			result.insert(p, row.trim().to_owned());
		}
		ensure!(clients.is_empty(), "有终端已退出");
		Ok(result)
	}

	pub fn clients(&self, base: &Path) -> Result<Clients> {
		self.ready()?;
		let clients = self.connections(base)?;
		ensure!(
			clients.sessions.len() == clients.processes.len(),
			"无法为全部终端确认会话"
		);
		Ok(clients)
	}
	pub fn connections(&self, base: &Path) -> Result<Clients> {
		ensure!(self.authenticated, "服务未通过认证");
		let processes = self.processes()?;
		let files =
			observe(Command::new("lsof").args(["-nP", "-p", &self.pid.to_string(), "-Fn"]))?;
		let paths = files
			.lines()
			.filter_map(|row| row.strip_prefix('n'))
			.map(Path::new);
		let mut sessions = BTreeSet::new();
		let mut summary = false;
		for path in paths {
			if path == base.join("conversation_summaries.db") {
				summary = true;
			}
			if path.parent().is_some_and(|p| p == base.join("presence")) {
				let name = path
					.file_name()
					.and_then(|x| x.to_str())
					.and_then(|x| x.strip_suffix(".lock"))
					.context("无法识别会话锁")?;
				let id = Uuid::parse_str(name)?;
				ensure!(!id.is_nil() && id.to_string() == name, "会话锁 ID 无效");
				sessions.insert(id);
			}
		}
		ensure!(summary, "服务没有打开目标账号的会话索引");

		Ok(Clients {
			sessions,
			processes,
		})
	}
}
