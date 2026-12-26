use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

use seren::{Agy, Probe};
use tempfile::TempDir;

struct Fixture {
	directory: TempDir,
	probe: Probe,
}

impl Fixture {
	fn new() -> Self {
		let directory = tempfile::tempdir().unwrap();
		let fake = directory.path().join("agy");
		fs::write(&fake, include_str!("mock-agy.sh")).unwrap();
		fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
		let probe = Probe::new(directory.path().join("runs"), Agy::new(fake));
		let fixture = Self { directory, probe };
		fixture.set("account", "alpha");
		fixture.set("scenario", "ok");
		fixture
	}

	fn path(&self, file: &str) -> PathBuf {
		self.directory.path().join(file)
	}

	fn set(&self, file: &str, value: &str) {
		fs::write(self.path(file), value).unwrap();
	}

	fn requests(&self) -> usize {
		fs::read_to_string(self.path("requests"))
			.unwrap()
			.lines()
			.count()
	}
}

#[test]
fn correct_recall_requires_a_different_login_and_a_single_attempt() {
	let f = Fixture::new();
	let (run, receipt) = f.probe.prepare().unwrap();
	assert!(f.probe.resume(run).is_err());
	assert_eq!(f.requests(), 2);
	let raw = serde_json::to_string(&receipt).unwrap();
	assert!(!raw.contains("alpha"));
	for key in ["first", "second"] {
		assert!(!raw.contains(&fs::read_to_string(f.path(key)).unwrap()));
	}
	f.set("account", "beta");
	let outcome = f.probe.resume(run).unwrap();
	assert_eq!(outcome.conversation_id, receipt.conversation_id);
	assert!(outcome.context_matched);
	assert!(f.probe.resume(run).is_err());
	assert_eq!(f.requests(), 3);
}

#[test]
fn same_id_without_prior_context_does_not_pass() {
	let f = Fixture::new();
	let (run, _) = f.probe.prepare().unwrap();
	f.set("account", "beta");
	f.set("scenario", "missing");
	assert!(!f.probe.resume(run).unwrap().context_matched);
}

#[test]
fn rejects_invalid_evidence_and_does_not_resend() {
	for fault in [
		"wrong-id",
		"tool",
		"timeout",
		"failure",
		"account-change",
		"wrong-step",
		"duplicate",
	] {
		let f = Fixture::new();
		let (run, _) = f.probe.prepare().unwrap();
		f.set("account", "beta");
		f.set("scenario", fault);
		assert!(f.probe.resume(run).is_err(), "{fault}");
		assert!(f.probe.resume(run).is_err());
		assert_eq!(f.requests(), 3);
	}
}

#[test]
fn same_account_control_must_recover_the_first_turn() {
	let f = Fixture::new();
	f.set("scenario", "no-baseline");
	assert!(f.probe.prepare().is_err());
	assert_eq!(f.requests(), 2);
}
