use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, time::Duration};

use seren::{AccountId, AcpGateProbe, Agy, QuotaErrorKind, SessionAttachResult};

struct Fixture {
	_temp: tempfile::TempDir,
	root: PathBuf,
	probe: AcpGateProbe,
}

impl Fixture {
	fn new(cross_mode: &str) -> Self {
		let temp = tempfile::tempdir().unwrap();
		let inner = temp.path().join("mock-acp-inner.sh");
		fs::write(&inner, include_str!("mock-acp.sh")).unwrap();
		fs::set_permissions(&inner, fs::Permissions::from_mode(0o700)).unwrap();

		let bin = temp.path().join("mock-agy");
		let wrapper = format!(
			"#!/bin/sh\nMOCK_ACP_STATE=\"{}\" MOCK_CROSS_MODE=\"{cross_mode}\" exec \"{}\" \"$@\"\n",
			temp.path().display(),
			inner.display(),
		);
		fs::write(&bin, wrapper).unwrap();
		fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();

		let root = temp.path().join("Seren");
		fs::create_dir_all(root.join("profiles/B")).unwrap();
		fs::write(temp.path().join("user-A"), "alice@example.com").unwrap();
		fs::write(temp.path().join("user-B"), "bob@example.com").unwrap();

		let probe =
			AcpGateProbe::new(Agy::new(bin), root.clone()).with_timeout(Duration::from_secs(10));
		Self {
			_temp: temp,
			root,
			probe,
		}
	}
}

#[test]
fn capabilities_check_gemini_dir_and_reject_coexistence_conflicts() {
	let fx = Fixture::new("deny");
	let a = AccountId::primary();
	let b = AccountId::secondary("B").unwrap();

	let cap = fx.probe.probe_capabilities(&b, true).unwrap();
	assert!(cap.identity_stable);
	assert!(cap.initialize.load_session);
	assert!(cap.initialize.declares_turn_usage);
	assert!(!cap.initialize.declares_account_quota_rpc);
	let gdir = cap.gemini_dir_auth.unwrap();
	assert!(gdir.auth_required);
	assert!(!gdir.list_succeeded);

	let recovery = fx.root.join(".seren-recovery.json");
	fs::write(&recovery, "{}").unwrap();
	assert!(fx.probe.probe_capabilities(&a, false).is_err());
	fs::remove_file(&recovery).unwrap();

	let visit = fx.root.join("profiles/B/.seren-visit.json");
	fs::write(&visit, "{}").unwrap();
	assert!(fx.probe.probe_capabilities(&a, false).is_err());
	fs::remove_file(&visit).unwrap();
}

#[test]
fn overlap_quota_runs_b_usage_while_a_acp_turn_is_active() {
	let fx = Fixture::new("deny");
	let a = AccountId::primary();
	let b = AccountId::secondary("B").unwrap();

	let report = fx.probe.probe_overlap_quota(&a, &b).unwrap();
	assert!(report.identities_distinct_and_stable);
	assert!(report.acp_first_update_seen);
	assert!(report.acp_turn_completed);
	assert!(report.overlapped);
	assert!(!report.quota.groups.is_empty());
}

#[test]
fn cross_account_reports_negative_fact_without_touching_internal_dirs() {
	let fx = Fixture::new("deny");
	let a = AccountId::primary();
	let b = AccountId::secondary("B").unwrap();

	let report = fx.probe.probe_cross_account(&a, &b, 3).unwrap();
	assert!(!report.touched_internal_dirs);
	assert!(!report.cross_account_load_supported);
	assert!(!report.cross_account_resume_supported);
	assert!(!report.roundtrip_verified);
	assert_eq!(report.sessions.len(), 3);
	for s in &report.sessions {
		assert!(s.created_ok);
		assert!(!s.source_side_effect);
		match &s.target_load {
			SessionAttachResult::Failed { error } => {
				assert_eq!(error.kind, QuotaErrorKind::SessionNotFound);
			}
			SessionAttachResult::Attached { .. } => panic!("expected load failure"),
		}
		assert!(matches!(
			s.target_resume,
			Some(SessionAttachResult::Failed { .. })
		));
	}
	assert!(
		!fx.root
			.join("profiles/B/.gemini/antigravity-cli/conversations")
			.exists()
	);
	assert!(
		!fx.root
			.join("profiles/B/.gemini/antigravity-cli/daemon")
			.exists()
	);
}

#[test]
fn cross_account_roundtrip_verifies_three_sessions_when_supported() {
	let fx = Fixture::new("load");
	let a = AccountId::primary();
	let b = AccountId::secondary("B").unwrap();

	let report = fx.probe.probe_cross_account(&a, &b, 3).unwrap();
	assert!(report.cross_account_load_supported);
	assert!(report.roundtrip_verified);
	assert!(!report.touched_internal_dirs);
	for s in &report.sessions {
		assert_eq!(s.target_recalled_source_label, Some(true));
		assert_eq!(s.return_recalled_target_label, Some(true));
	}
}

#[test]
fn control_probe_verifies_cancel_and_conservative_permission_taint() {
	let fx = Fixture::new("deny");
	let a = AccountId::primary();

	let report = fx.probe.probe_control(&a).unwrap();
	assert!(report.identity_stable);
	assert!(report.cancel.first_update_seen);
	assert!(report.cancel.cancel_sent);
	assert_eq!(report.cancel.stop_reason.as_deref(), Some("cancelled"));

	assert_eq!(report.permission.permission_requests, 1);
	assert!(report.permission.tool_updates >= 1);
	assert!(report.permission.side_effect_observed);
	assert!(!report.permission.safe_to_auto_retry_on_quota);
	assert!(report.permission.deny_enforced);
}
