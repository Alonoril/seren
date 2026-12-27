use std::{
	path::Path,
	time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::Agy;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
	pub id: String,
	pub display_name: String,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub family: Option<String>,
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSnapshot {
	pub sampled_at_unix: u64,
	pub models: Vec<ModelInfo>,
}

fn split_effort(display_name: &str) -> (Option<String>, Option<String>) {
	let Some(prefix) = display_name.strip_suffix(')') else {
		return (None, None);
	};
	let Some((family, tag)) = prefix.rsplit_once(" (") else {
		return (None, None);
	};
	let family = family.trim();
	if family.is_empty() {
		return (None, None);
	}
	let effort = match tag.to_ascii_lowercase().as_str() {
		"none" => "none",
		"low" => "low",
		"medium" => "medium",
		"high" => "high",
		"xhigh" => "xhigh",
		"max" => "max",
		_ => return (None, None),
	};
	(Some(family.to_owned()), Some(effort.to_owned()))
}

pub(crate) fn parse_models(raw: &str) -> Result<Vec<ModelInfo>> {
	let mut models = Vec::new();
	for line in raw.lines() {
		let line = line.trim();
		if line.is_empty()
			|| (models.is_empty() && line.starts_with("Fetching ") && !line.contains('\t'))
		{
			continue;
		}
		let Some((id, display_name)) = line.split_once('\t') else {
			bail!("无法解析模型列表行格式");
		};
		let id = id.trim();
		let display_name = display_name.trim();
		ensure!(
			!id.is_empty() && !id.chars().any(char::is_whitespace),
			"模型条目缺少有效 ID"
		);
		ensure!(!display_name.is_empty(), "模型条目缺少显示名称");
		ensure!(!display_name.contains('\t'), "模型列表行包含意外分隔符");
		let (family, effort) = split_effort(display_name);
		models.push(ModelInfo {
			id: id.to_owned(),
			display_name: display_name.to_owned(),
			family,
			effort,
		});
	}
	ensure!(!models.is_empty(), "没有可用的模型条目");
	Ok(models)
}

impl Agy {
	pub(crate) fn read_models(&self, dir: &Path) -> Result<ModelSnapshot> {
		let out = self.command(dir)?.arg("models").output()?;
		ensure!(out.status.success(), "官方模型列表查询失败");
		let text = std::str::from_utf8(&out.stdout)?;
		let models = parse_models(text)?;
		Ok(ModelSnapshot {
			sampled_at_unix: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
			models,
		})
	}
}
