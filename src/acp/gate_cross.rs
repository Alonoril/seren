use std::path::Path;

use anyhow::{Result, ensure};
use serde::Serialize;
use uuid::Uuid;

use crate::{AccountId, Agy};

use super::{
	gate::AcpGateProbe,
	protocol::AcpClient,
	protocol_types::{SessionAttachResult, reject_permission_result},
};

#[derive(Debug, Clone, Serialize)]
pub struct CrossSessionResult {
	pub session_id: String,
	pub created_ok: bool,
	pub source_side_effect: bool,
	pub target_load: SessionAttachResult,
	pub target_resume: Option<SessionAttachResult>,
	pub target_recalled_source_label: Option<bool>,
	pub return_load: Option<SessionAttachResult>,
	pub return_recalled_target_label: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CrossAccountGateReport {
	pub from: AccountId,
	pub to: AccountId,
	pub requested_sessions: usize,
	pub identities_distinct_and_stable: bool,
	pub touched_internal_dirs: bool,
	pub cross_account_load_supported: bool,
	pub cross_account_resume_supported: bool,
	pub roundtrip_verified: bool,
	pub sessions: Vec<CrossSessionResult>,
}

struct TargetAttachBatch {
	results: Vec<CrossSessionResult>,
	to_labels: Vec<Option<String>>,
	all_attached: bool,
	load_ok_all: bool,
	resume_ok_all: bool,
}

impl AcpGateProbe {
	pub fn probe_cross_account(
		&self,
		from: &AccountId,
		to: &AccountId,
		sessions: usize,
	) -> Result<CrossAccountGateReport> {
		let _lock = self.guard_coexistence()?;
		ensure!((1..=8).contains(&sessions), "门禁会话数必须在 1 到 8 之间");
		let (before_a, before_b) = self.verify_distinct_pair(from, to)?;
		let ws = self.scratch_dir("seren-acp-cross-")?;
		let agy_from = self.pool.agy_for(from)?;
		let agy_to = self.pool.agy_for(to)?;

		let created = self.seed_source_sessions(&agy_from, ws.path(), sessions)?;
		let mut batch = self.attach_and_recall_on_target(&agy_to, ws.path(), &created)?;

		let mut roundtrip_verified = false;
		if batch.all_attached
			&& batch
				.results
				.iter()
				.all(|r| r.target_recalled_source_label == Some(true))
		{
			roundtrip_verified =
				self.recall_on_return(&agy_from, ws.path(), &mut batch.results, &batch.to_labels)?;
		}

		let after_a = agy_from.identity(ws.path())?;
		let after_b = agy_to.identity(ws.path())?;
		ensure!(
			after_a == before_a && after_b == before_b,
			"跨账号 ACP 门禁测试期间账号身份变化"
		);

		Ok(CrossAccountGateReport {
			from: from.clone(),
			to: to.clone(),
			requested_sessions: sessions,
			identities_distinct_and_stable: true,
			touched_internal_dirs: false,
			cross_account_load_supported: batch.load_ok_all,
			cross_account_resume_supported: batch.all_attached && batch.resume_ok_all,
			roundtrip_verified,
			sessions: batch.results,
		})
	}

	fn seed_source_sessions(
		&self,
		agy_from: &Agy,
		ws: &Path,
		sessions: usize,
	) -> Result<Vec<(String, String, bool, bool)>> {
		let mut created = Vec::with_capacity(sessions);
		let mut client = AcpClient::spawn(agy_from, &self.launch_opts(ws.to_path_buf()))?;
		let _ = client.initialize()?;
		for _ in 0..sessions {
			let id = client.session_new(ws)?;
			let label_a = Uuid::new_v4().simple().to_string();
			let prompt = format!(
				"FIRST {label_a} is a label for this conversation. No tools or files. Reply only READY."
			);
			let out =
				client.session_prompt(&id, &prompt, &mut || {}, &mut reject_permission_result)?;
			created.push((
				id,
				label_a,
				out.completed && out.text.trim() == "READY",
				out.tracker.side_effect_observed(),
			));
		}
		client.shutdown();
		Ok(created)
	}

	fn attach_and_recall_on_target(
		&self,
		agy_to: &Agy,
		ws: &Path,
		created: &[(String, String, bool, bool)],
	) -> Result<TargetAttachBatch> {
		let mut client = AcpClient::spawn(agy_to, &self.launch_opts(ws.to_path_buf()))?;
		let _ = client.initialize()?;
		let mut results = Vec::with_capacity(created.len());
		let mut to_labels = Vec::with_capacity(created.len());
		let mut all_attached = true;
		let mut load_ok_all = true;
		let mut resume_ok_all = true;

		for (id, label_a, created_ok, source_side_effect) in created {
			let target_load = client.session_load(id, ws)?;
			let (attached, target_resume) = match &target_load {
				SessionAttachResult::Attached { .. } => {
					resume_ok_all = false;
					(true, None)
				}
				SessionAttachResult::Failed { .. } => {
					load_ok_all = false;
					let res = client.session_resume(id, ws)?;
					let ok = matches!(res, SessionAttachResult::Attached { .. });
					if !ok {
						resume_ok_all = false;
					}
					(ok, Some(res))
				}
			};
			let mut target_recalled = None;
			let mut label_b = None;
			if attached {
				let second = Uuid::new_v4().simple().to_string();
				let prompt = format!(
					"SECOND {second} is another label for this conversation. Return only the earlier FIRST label. No tools or files. Reply MISSING if unknown."
				);
				let out = client.session_prompt(
					id,
					&prompt,
					&mut || {},
					&mut reject_permission_result,
				)?;
				target_recalled = Some(out.completed && out.text.trim() == *label_a);
				label_b = Some(second);
			} else {
				all_attached = false;
			}
			to_labels.push(label_b);
			results.push(CrossSessionResult {
				session_id: id.clone(),
				created_ok: *created_ok,
				source_side_effect: *source_side_effect,
				target_load,
				target_resume,
				target_recalled_source_label: target_recalled,
				return_load: None,
				return_recalled_target_label: None,
			});
		}
		client.shutdown();
		Ok(TargetAttachBatch {
			results,
			to_labels,
			all_attached,
			load_ok_all,
			resume_ok_all,
		})
	}

	fn recall_on_return(
		&self,
		agy_from: &Agy,
		ws: &Path,
		results: &mut [CrossSessionResult],
		to_labels: &[Option<String>],
	) -> Result<bool> {
		let mut client = AcpClient::spawn(agy_from, &self.launch_opts(ws.to_path_buf()))?;
		let _ = client.initialize()?;
		for (idx, res) in results.iter_mut().enumerate() {
			let attach = client.session_load(&res.session_id, ws)?;
			if matches!(attach, SessionAttachResult::Attached { .. })
				&& let Some(label_b) = &to_labels[idx]
			{
				let out = client.session_prompt(
					&res.session_id,
					"Return only the earlier SECOND label. No tools or files. Reply MISSING if unknown.",
					&mut || {},
					&mut reject_permission_result,
				)?;
				res.return_recalled_target_label =
					Some(out.completed && out.text.trim() == label_b.as_str());
			}
			res.return_load = Some(attach);
		}
		client.shutdown();
		Ok(results
			.iter()
			.all(|r| r.created_ok && r.return_recalled_target_label == Some(true)))
	}
}
