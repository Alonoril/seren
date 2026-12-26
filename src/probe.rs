use std::{
	fs::{DirBuilder, File, OpenOptions},
	io::Write,
	os::unix::fs::{DirBuilderExt, OpenOptionsExt},
	path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::Agy;

const QUESTION: &str = "SEREN-RECALL. Use the response rule and both labels from the earlier messages of this conversation. Output only the requested single line. If unavailable, reply MISSING. Do not use any tools or external resources.";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
	pub conversation_id: Uuid,
	run: Uuid,
	identity_digest: String,
	answer_digest: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Evidence {
	pub conversation_id: Uuid,
	pub context_matched: bool,
}

/// Probes use one empty workspace per run. State files live outside that workspace.
pub struct Probe {
	agy: Agy,
	root: PathBuf,
}

impl Probe {
	pub fn new(root: impl Into<PathBuf>, agy: Agy) -> Self {
		Self {
			agy,
			root: root.into(),
		}
	}

	/// Start a synthetic conversation, then perform a same-account native resume control.
	pub fn prepare(&self) -> Result<(Uuid, Receipt)> {
		let run = Uuid::new_v4();
		let dir = self.root.join(run.to_string());
		let work = dir.join("workspace");
		DirBuilder::new()
			.recursive(true)
			.mode(0o700)
			.create(&work)?;
		let identity = self.agy.identity(&work)?;
		let first = Uuid::new_v4().simple().to_string();
		let second = Uuid::new_v4().simple().to_string();
		let prompt = format!(
			"This is a harmless conversation memory check. Do not use tools, access files, or save memory. First label: {first}. When asked SEREN-RECALL, respond with the second label, a colon, then the full first label, without spaces or formatting. For this message reply only READY."
		);
		let (conversation_id, ack) = self
			.agy
			.turn(&work, None, &prompt, &identity)
			.context("A 第一次请求未通过")?;
		ensure!(ack == "READY", "A 首轮未按约定应答");
		let followup = format!(
			"Second label: {second}. Remember it in the current conversation only. For this message return only the first 12 characters of the first label with no formatting. Do not use tools or access files."
		);
		let (_, answer) = self
			.agy
			.turn(&work, Some(conversation_id), &followup, &identity)
			.context("A 在原会话重新加载时失败")?;
		ensure!(
			answer == first[..12],
			"同账号对照未能回忆第一轮，不能据此判断跨账号能力"
		);
		let receipt = Receipt {
			conversation_id,
			run,
			identity_digest: digest(run, &identity),
			answer_digest: digest(run, &format!("{second}:{first}")),
		};
		write_new(&dir.join("receipt.json"), &receipt)?;
		Ok((run, receipt))
	}

	pub fn receipt(&self, run: Uuid) -> Result<Receipt> {
		let path = self.root.join(run.to_string()).join("receipt.json");
		let receipt: Receipt =
			serde_json::from_reader(File::open(path).context("找不到本次实验记录")?)?;
		ensure!(
			receipt.run == run && !receipt.conversation_id.is_nil(),
			"实验记录与本次验证不匹配"
		);
		Ok(receipt)
	}

	/// Run once, only when the signed-in Google account has changed.
	pub fn resume(&self, run: Uuid) -> Result<Evidence> {
		let receipt = self.receipt(run)?;
		let dir = self.root.join(run.to_string());
		let work = dir.join("workspace");
		let identity = self.agy.identity(&work)?;
		ensure!(
			digest(run, &identity) != receipt.identity_digest,
			"仍是账号 A，未发送请求。请先在官方 agy 中手动切换到 B"
		);
		// Do not submit twice after a crash, timeout or ambiguous delivery.
		write_new(&dir.join("attempt.json"), &receipt.conversation_id)
			.context("不能登记本次尝试，可能已经提交过，未重复发送")?;
		let (conversation_id, response) = self
			.agy
			.turn(&work, Some(receipt.conversation_id), QUESTION, &identity)
			.context("B 的验证未完成，勿自动重发")?;
		let evidence = Evidence {
			conversation_id,
			context_matched: digest(run, &response) == receipt.answer_digest,
		};
		write_new(&dir.join("result.json"), &evidence)?;
		Ok(evidence)
	}
}

fn digest(run: Uuid, value: &str) -> String {
	format!(
		"{:x}",
		Sha256::new()
			.chain_update(run.as_bytes())
			.chain_update(value)
			.finalize()
	)
}

fn write_new(path: &Path, value: &impl Serialize) -> Result<()> {
	let mut file = OpenOptions::new()
		.create_new(true)
		.write(true)
		.mode(0o600)
		.open(path)?;
	file.write_all(&serde_json::to_vec_pretty(value)?)?;
	file.sync_all()?;
	Ok(())
}
