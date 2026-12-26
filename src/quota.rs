use std::{
	path::Path,
	time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::Agy;

/// Quota observations from a fresh agy invocation. Reset time may be absent.
#[derive(Debug, Serialize, Deserialize)]
pub struct Window {
	pub id: String,
	pub window: String,
	pub remaining_fraction: Option<f64>,
	pub remaining_amount: Option<serde_json::Number>,
	pub reset_time: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Snapshot {
	pub sampled_at_unix: u64,
	pub groups: Vec<QuotaGroup>,
}

#[derive(Deserialize)]
struct Usage {
	status: String,
	command: UsageCommand,
}
#[derive(Deserialize)]
struct UsageCommand {
	data: Groups,
}
#[derive(Deserialize)]
struct Groups {
	groups: Vec<QuotaGroup>,
}
#[derive(Debug, Deserialize, Serialize)]
pub struct QuotaGroup {
	pub name: String,
	pub buckets: Vec<Window>,
}

#[derive(PartialEq)]
pub(crate) struct Server {
	pub(crate) pid: u32,
	pub(crate) active: u32,
}

impl Agy {
	pub(crate) fn server(&self, dir: &Path) -> Result<Server> {
		let out = self.command(dir)?.args(["server", "status"]).output()?;
		ensure!(out.status.success(), "无法确认 agy server 状态");
		let text = std::str::from_utf8(&out.stdout)?;
		let field = |key: &str| -> Result<&str> {
			let mut it = text
				.lines()
				.filter_map(|l| l.strip_prefix(key))
				.map(str::trim);
			let value = it.next().context("服务状态缺少必要字段")?;
			ensure!(it.next().is_none(), "服务状态字段存在歧义");
			Ok(value)
		};
		ensure!(
			field("Status:")? == "running" && field("Auth:")? == "ok",
			"没有可确认的已认证服务"
		);
		let pid = field("PID:")?.parse()?;
		ensure!(pid > 0, "服务进程无效");
		Ok(Server {
			pid,
			active: field("Active turns:")?.parse()?,
		})
	}

	pub(crate) fn read_quota(&self, dir: &Path) -> Result<Snapshot> {
		let out = self.command(dir)?.args(["usage", "--json"]).output()?;
		ensure!(out.status.success(), "官方额度查询失败");
		let usage: Usage =
			serde_json::from_slice(&out.stdout).map_err(|_| anyhow::anyhow!("无法解析额度数据"))?;
		ensure!(usage.status == "SUCCESS", "官方额度查询未完成");
		let groups = usage.command.data.groups;
		ensure!(!groups.is_empty(), "没有可用的额度组");
		for group in &groups {
			ensure!(!group.name.trim().is_empty(), "缺少模型组名称");
			for window in ["5h", "weekly"] {
				ensure!(
					group.buckets.iter().any(|b| b.window == window
						&& (b.remaining_fraction.is_some() || b.remaining_amount.is_some())),
					"缺少 {window} 额度读数"
				);
			}
		}
		for bucket in groups.iter().flat_map(|g| &g.buckets) {
			ensure!(
				!bucket.id.is_empty() && !bucket.window.is_empty(),
				"额度窗口缺少标识"
			);
			if let Some(value) = bucket.remaining_fraction {
				ensure!((0.0..=1.0).contains(&value), "无效的额度比例")
			}
		}
		Ok(Snapshot {
			sampled_at_unix: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
			groups,
		})
	}
}
