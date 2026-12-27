use std::{
	env, fs,
	path::{Path, PathBuf},
	sync::Arc,
	thread,
	time::Duration,
};

use anyhow::{Result, ensure};
use serde::Serialize;
use uuid::Uuid;

use crate::{AccountId, Agy};

use super::{
	engine::AcpProxyEngine,
	protocol_types::reject_permission_result,
	scheduler::{AcpAutoSwitchConfig, SwitchReason},
};

#[derive(Debug, Clone, Serialize)]
pub struct RoundtripSessionCheck {
	pub logical_session_id: String,
	pub created_ok: bool,
	pub target_handoff_injected: bool,
	pub target_recalled_source_label: bool,
	pub return_handoff_injected: bool,
	pub return_recalled_target_label: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClosedSessionCheck {
	pub logical_session_id: String,
	pub created_on_target_ok: bool,
	pub reopened_on_source_ok: bool,
	pub source_recalled_target_label: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RoundtripVerifyReport {
	pub from: AccountId,
	pub to: AccountId,
	pub touched_internal_dirs: bool,
	pub requested_sessions: usize,
	pub all_three_verified: bool,
	pub closed_target_session_verified: bool,
	pub sessions: Vec<RoundtripSessionCheck>,
	pub closed_target_session: ClosedSessionCheck,
}

/// End-to-end Strategy-1 verification across `from -> to -> from` with concurrent sessions
/// plus a session created on `to`, closed, and reopened on `from` under the same logical ID.
pub fn verify_roundtrip(
	agy: Agy,
	root: PathBuf,
	from: AccountId,
	to: AccountId,
	sessions: usize,
) -> Result<RoundtripVerifyReport> {
	ensure!((1..=8).contains(&sessions), "验证会话数必须在 1 到 8 之间");
	ensure!(from != to, "两个账号必须不同");
	let ws = scratch_dir("seren-acp-rt-")?;

	let config = AcpAutoSwitchConfig {
		priority: vec![from.clone(), to.clone()],
		low_quota_threshold: 0.0,
		auto_return_to_higher_priority: false,
		request_timeout: Duration::from_secs(90),
		recovery_timeout: Some(Duration::from_secs(30)),
		..AcpAutoSwitchConfig::default()
	};
	let engine = Arc::new(AcpProxyEngine::start(agy, root, config, |_| {})?);
	if engine.active_account() != from {
		engine.switch_to(&from, SwitchReason::Manual)?;
	}

	let mut seeded = Vec::with_capacity(sessions);
	for _ in 0..sessions {
		let id = engine.create_session(ws.path())?;
		let label_a = Uuid::new_v4().simple().to_string();
		seeded.push((id, label_a));
	}

	let seed_ok = run_concurrent(&engine, &seeded, |eng, (id, label)| {
		let prompt = format!(
			"FIRST {label} is a label for this conversation. No tools or files. Reply only READY."
		);
		let out = eng
			.prompt_session(id, &prompt, &mut |_| {}, &mut reject_permission_result)
			.ok()?;
		Some(out.text.trim() == "READY")
	});

	engine.switch_to(&to, SwitchReason::Manual)?;

	let mut target_labels = Vec::with_capacity(sessions);
	for (id, label_a) in &seeded {
		target_labels.push((
			id.clone(),
			label_a.clone(),
			Uuid::new_v4().simple().to_string(),
		));
	}
	let to_checks = run_concurrent(&engine, &target_labels, |eng, (id, label_a, label_b)| {
		let prompt = format!(
			"SECOND {label_b} is another label for this conversation. Return only the earlier FIRST label. No tools or files. Reply MISSING if unknown."
		);
		let out = eng
			.prompt_session(id, &prompt, &mut |_| {}, &mut reject_permission_result)
			.ok()?;
		Some((out.handoff_injected, out.text.trim() == label_a.as_str()))
	});

	let (extra_id, extra_label, created_on_target_ok) = seed_closed_extra(&engine, ws.path())?;

	engine.switch_to(&from, SwitchReason::Manual)?;

	let back_checks = run_concurrent(&engine, &target_labels, |eng, (id, _label_a, label_b)| {
		let out = eng
			.prompt_session(
				id,
				"Return only the earlier SECOND label. No tools or files. Reply MISSING if unknown.",
				&mut |_| {},
				&mut reject_permission_result,
			)
			.ok()?;
		Some((out.handoff_injected, out.text.trim() == label_b.as_str()))
	});

	let (reopened_ok, extra_recall) =
		reopen_and_recall_extra(&engine, &extra_id, ws.path(), &extra_label);

	engine.shutdown();

	let session_reports: Vec<_> = (0..sessions)
		.map(|i| {
			let (to_inj, to_ok) = to_checks[i].unwrap_or((false, false));
			let (bk_inj, bk_ok) = back_checks[i].unwrap_or((false, false));
			RoundtripSessionCheck {
				logical_session_id: seeded[i].0.clone(),
				created_ok: seed_ok[i].unwrap_or(false),
				target_handoff_injected: to_inj,
				target_recalled_source_label: to_ok,
				return_handoff_injected: bk_inj,
				return_recalled_target_label: bk_ok,
			}
		})
		.collect();
	let all_three_verified = session_reports
		.iter()
		.all(|s| s.created_ok && s.target_recalled_source_label && s.return_recalled_target_label);
	let closed_target_session_verified = created_on_target_ok && reopened_ok && extra_recall;

	Ok(RoundtripVerifyReport {
		from,
		to,
		touched_internal_dirs: false,
		requested_sessions: sessions,
		all_three_verified,
		closed_target_session_verified,
		sessions: session_reports,
		closed_target_session: ClosedSessionCheck {
			logical_session_id: extra_id,
			created_on_target_ok,
			reopened_on_source_ok: reopened_ok,
			source_recalled_target_label: extra_recall,
		},
	})
}

fn seed_closed_extra(engine: &AcpProxyEngine, ws: &Path) -> Result<(String, String, bool)> {
	let extra_id = engine.create_session(ws)?;
	let extra_label = Uuid::new_v4().simple().to_string();
	let extra_prompt = format!(
		"EXTRA {extra_label} is a label for this conversation. No tools or files. Reply only READY."
	);
	let ok = engine
		.prompt_session(
			&extra_id,
			&extra_prompt,
			&mut |_| {},
			&mut reject_permission_result,
		)
		.is_ok_and(|o| o.text.trim() == "READY");
	engine.close_session(&extra_id)?;
	Ok((extra_id, extra_label, ok))
}

fn reopen_and_recall_extra(
	engine: &AcpProxyEngine,
	extra_id: &str,
	ws: &Path,
	extra_label: &str,
) -> (bool, bool) {
	let reopened_ok = engine.load_session(extra_id, ws).is_ok();
	let recalled = reopened_ok
		&& engine
			.prompt_session(
				extra_id,
				"Return only the earlier EXTRA label. No tools or files. Reply MISSING if unknown.",
				&mut |_| {},
				&mut reject_permission_result,
			)
			.is_ok_and(|o| o.text.trim() == extra_label);
	(reopened_ok, recalled)
}

fn run_concurrent<T, R, F>(engine: &Arc<AcpProxyEngine>, items: &[T], f: F) -> Vec<Option<R>>
where
	T: Clone + Send + 'static,
	R: Send + 'static,
	F: Fn(&AcpProxyEngine, &T) -> Option<R> + Send + Sync + 'static,
{
	let f = Arc::new(f);
	let handles: Vec<_> = items
		.iter()
		.cloned()
		.map(|item| {
			let eng = Arc::clone(engine);
			let func = Arc::clone(&f);
			thread::spawn(move || func(&eng, &item))
		})
		.collect();
	handles
		.into_iter()
		.map(|h| h.join().unwrap_or(None))
		.collect()
}

fn scratch_dir(prefix: &str) -> Result<tempfile::TempDir> {
	let base = match env::var_os("TMPDIR") {
		Some(p) if !p.is_empty() && Path::new(&p).is_absolute() => PathBuf::from(p),
		_ => PathBuf::from(env::var_os("HOME").unwrap_or_default()).join("agents-tmp"),
	};
	fs::create_dir_all(&base)?;
	Ok(tempfile::Builder::new().prefix(prefix).tempdir_in(base)?)
}
