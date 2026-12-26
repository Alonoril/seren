//! Run the real public API in separate processes with a controlled CLI and filesystem.
//! Exit without unwinding to leave the exact durable state at an interruption.
use crate::{Agy, DualProbe, HostWork, Profile};
use std::{
	env, fs,
	os::unix::fs::PermissionsExt,
	path::PathBuf,
	process::{self, Command},
};

const ID: &str = "503f9c55-d01a-4d11-badc-eacfe823ed9c";

pub(crate) fn cut(at: &str) {
	if env::var("SEREN_TEST_CUT").as_deref() == Ok(at) {
		process::exit(86)
	}
}

#[test]
fn worker() {
	let Ok(action) = env::var("SEREN_TEST_ACTION") else {
		return;
	};
	let home = PathBuf::from(env::var_os("HOME").unwrap());
	let probe = DualProbe::new(
		Agy::default(),
		home.join("Library/Application Support/Seren/profiles/B"),
	);
	let result = match action.as_str() {
		"A" => probe
			.switch(Profile::A, HostWork::Idle)
			.map(|_| Some(Profile::A)),
		"B" => probe
			.switch(Profile::B, HostWork::Idle)
			.map(|_| Some(Profile::B)),
		"recover" => probe.recover_pending(Some(std::time::Duration::ZERO), |_| {}),
		_ => unreachable!(),
	};
	match result {
		Ok(Some(Profile::A)) => process::exit(10),
		Ok(Some(Profile::B)) => process::exit(11),
		Ok(None) => process::exit(12),
		Err(e) => {
			eprintln!("{e:#}");
			process::exit(13)
		}
	}
}

struct Site {
	root: tempfile::TempDir,
	a: PathBuf,
	b: PathBuf,
	home_b: PathBuf,
}
impl Site {
	fn new() -> Self {
		let root = tempfile::tempdir().unwrap();
		let home_b = root
			.path()
			.join("Library/Application Support/Seren/profiles/B");
		let a = root.path().join(".gemini/antigravity-cli");
		let b = home_b.join(".gemini/antigravity-cli");
		for dir in [&a, &b] {
			fs::create_dir_all(dir.join("conversations")).unwrap();
			fs::create_dir(dir.join("daemon")).unwrap();
		}
		fs::write(a.join("daemon/original"), "owned").unwrap();
		fs::write(a.join(format!("conversations/{ID}.db")), "history").unwrap();
		fs::write(root.path().join("server"), "A").unwrap();
		for name in ["agy", "lsof", "ps"] {
			let bin = root.path().join(name);
			fs::write(&bin, include_str!("../../../tests/switch.sh")).unwrap();
			fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
		}
		Self { root, a, b, home_b }
	}
	fn run(&self, action: &str, cut: &str, expected: i32) {
		let out = Command::new(env::current_exe().unwrap())
			.args([
				"--exact",
				"dual::switch::crash_tests::worker",
				"--nocapture",
			])
			.env("HOME", self.root.path())
			.env("ROOT", self.root.path())
			.env("ID", ID)
			.env("SEREN_TEST_CUT", cut)
			.env("SEREN_TEST_ACTION", action)
			.env(
				"PATH",
				format!("{}:/usr/bin:/bin", self.root.path().display()),
			)
			.output()
			.unwrap();
		assert_eq!(
			out.status.code(),
			Some(expected),
			"{action} at {cut}: {}",
			String::from_utf8_lossy(&out.stderr)
		);
	}
	fn server(&self) -> String {
		fs::read_to_string(self.root.path().join("server")).unwrap()
	}
	fn original(&self) {
		assert_eq!(self.server(), "A");
		assert_eq!(
			fs::read_to_string(self.a.join("daemon/original")).unwrap(),
			"owned"
		);
		assert!(!self.a.join("daemon.seren-inactive").exists());
		assert!(!self.home_b.join(".seren-visit.json").exists());
		assert!(!self.home_b.join(".seren-recovery.json").exists());
		assert!(
			self.b
				.join(format!("conversations/{ID}.db"))
				.symlink_metadata()
				.is_err()
		);
		assert_eq!(
			fs::read_to_string(self.a.join(format!("conversations/{ID}.db"))).unwrap(),
			"history"
		);
	}
}

#[test]
fn restart_after_parking_a() {
	let site = Site::new();
	site.run("B", "during:ParkA", 86);
	assert_eq!(site.server(), "B");
	assert!(!site.a.join("daemon").exists());
	site.run("recover", "", 10);
	site.original();
	site.run("recover", "", 12);
}

const NEW: &str = "7b4d05e2-d2fa-47a8-aa12-aa64c2722b03";
const OTHER: &str = "7ca95e57-f006-4119-b951-0404cd325405";
impl Site {
	fn visit(&self) -> Vec<u8> {
		fs::read(self.home_b.join(".seren-visit.json")).unwrap()
	}
	fn journal(&self) -> Vec<u8> {
		fs::read(self.home_b.join(".seren-recovery.json")).unwrap()
	}
	fn b_session(&self, id: &str) -> PathBuf {
		self.b.join(format!("conversations/{id}.db"))
	}
	fn a_session(&self, id: &str) -> PathBuf {
		self.a.join(format!("conversations/{id}.db"))
	}
	fn begin_visit(&self) -> Vec<u8> {
		self.run("B", "", 11);
		fs::write(self.b_session(NEW), "new").unwrap();
		fs::write(self.b_session(OTHER), "other").unwrap();
		self.visit()
	}
	fn check_visit(&self, visit: &[u8]) {
		assert_eq!(self.server(), "B");
		assert_eq!(self.visit(), visit);
		assert_eq!(
			fs::read_link(self.a.join("daemon")).unwrap(),
			self.b.join("daemon")
		);
		assert_eq!(
			fs::read_link(self.b_session(ID)).unwrap(),
			self.a_session(ID)
		);
		assert_eq!(fs::read_to_string(self.b_session(NEW)).unwrap(), "new");
		assert_eq!(fs::read_to_string(self.b_session(OTHER)).unwrap(), "other");
		assert!(self.a_session(NEW).symlink_metadata().is_err());
		assert!(self.a_session(OTHER).symlink_metadata().is_err());
		assert!(!self.home_b.join(".seren-recovery.json").exists());
		assert!(!self.root.path().join("missing-access").exists());
	}
}

#[test]
fn restart_after_removing_b_link_preserves_visit_and_next_return() {
	let site = Site::new();
	let visit = site.begin_visit();
	site.run("A", "during:UnlinkB", 86);
	assert_eq!(site.server(), "off");
	assert!(site.a.join("daemon").symlink_metadata().is_err());
	assert_eq!(
		fs::read_link(site.a_session(NEW)).unwrap(),
		site.b_session(NEW)
	);
	site.run("recover", "", 11);
	site.check_visit(&visit);
	site.run("A", "", 10);
	site.original();
	assert_eq!(fs::read_to_string(site.a_session(NEW)).unwrap(), "new");
}

#[test]
fn before_and_after_filesystem_effects_are_distinguished() {
	for cut in [
		"before:StopSource",
		"during:StopSource",
		"during:WriteVisit",
		"before:ParkA",
		"after:ParkA",
		"during:LinkB",
		"after:ConfirmTarget",
		&format!("during:Share({ID})"),
	] {
		let site = Site::new();
		site.run("B", cut, 86);
		site.run("recover", "", 10);
		site.original();
		assert!(!site.root.path().join("missing-access").exists());
	}
}

#[test]
fn partial_return_and_partial_cleanup_are_reversed() {
	for cut in [
		&format!("during:BringBack({NEW})"),
		"before:UnlinkB",
		"after:UnlinkB",
		"during:RestoreA",
		"before:StartTarget",
		"after:StartTarget",
		&format!("during:Unshare({ID})"),
		"during:RemoveVisit",
		"after:RemoveVisit",
	] {
		let site = Site::new();
		let visit = site.begin_visit();
		site.run("A", cut, 86);
		site.run("recover", "", 11);
		site.check_visit(&visit);
	}
}

#[test]
fn interruption_while_undoing_can_be_resumed_more_than_once() {
	let site = Site::new();
	site.run("B", "after:LinkB", 86);
	for cut in [
		"during:StopTarget",
		"undo-during:LinkB",
		"undo-during:ParkA",
		&format!("undo-after:Share({ID})"),
		"undo-during:WriteVisit",
	] {
		site.run("recover", cut, 86);
	}
	site.run("recover", "", 10);
	site.original();
	let visit = site.begin_visit();
	site.run("A", "during:RemoveVisit", 86);
	for cut in [
		"undo-before:RemoveVisit",
		"undo-during:RemoveVisit",
		"undo-during:RestoreA",
		"undo-after:UnlinkB",
		&format!("undo-during:BringBack({OTHER})"),
	] {
		site.run("recover", cut, 86);
	}
	site.run("recover", "", 11);
	site.check_visit(&visit);
}

#[test]
fn unsafe_target_does_not_get_stopped_and_journal_is_retained() {
	for name in ["busy-B", "reused", "unexpected", "unknown-pid"] {
		let site = Site::new();
		let cut = if name == "unknown-pid" {
			"during:StartTarget"
		} else {
			"during:ParkA"
		};
		site.run("B", cut, 86);
		let bytes = site.journal();
		fs::write(site.root.path().join(name), "1").unwrap();
		site.run("recover", "", 13);
		assert_eq!(site.server(), "B");
		assert_eq!(site.journal(), bytes);
		assert!(site.b_session(ID).is_symlink());
	}
}

#[test]
fn disk_conflicts_are_rejected_before_stopping_target() {
	for marker in [
		"external", "parked", "manifest", "db", "link", "journal", "binding",
	] {
		let site = Site::new();
		site.run("B", "during:ParkA", 86);
		let parked = site.a.join("daemon.seren-inactive");
		match marker {
			"external" => fs::write(site.a.join("daemon"), "foreign").unwrap(),
			"parked" => {
				fs::rename(&parked, site.a.join("other")).unwrap();
				fs::create_dir(&parked).unwrap();
			}
			"manifest" => fs::write(site.home_b.join(".seren-visit.json"), "foreign").unwrap(),
			"db" => {
				fs::rename(site.a_session(ID), site.a_session(NEW)).unwrap();
				fs::write(site.a_session(ID), "other").unwrap();
			}
			"link" => {
				fs::remove_file(site.b_session(ID)).unwrap();
				fs::write(site.b_session(ID), "other").unwrap();
			}
			"journal" => fs::write(site.home_b.join(".seren-recovery.json"), "broken").unwrap(),
			"binding" => fs::write(site.root.path().join("drifted"), "1").unwrap(),
			_ => unreachable!(),
		}
		let bytes = site.journal();
		site.run("recover", "", 13);
		assert_eq!(site.server(), "B");
		assert_eq!(site.journal(), bytes);
		if marker == "external" {
			assert_eq!(
				fs::read_to_string(site.a.join("daemon")).unwrap(),
				"foreign"
			);
		}
	}
}

#[test]
fn external_restart_blocks_target_launch() {
	let site = Site::new();
	fs::write(site.root.path().join("race-start"), "1").unwrap();
	site.run("B", "", 13);
	assert_eq!(site.server(), "A");
	assert!(!site.root.path().join("unwanted").exists());
	assert!(site.home_b.join(".seren-recovery.json").exists());
}

#[test]
fn newly_created_b_directory_cannot_be_replaced() {
	let site = Site::new();
	fs::remove_dir(site.b.join("daemon")).unwrap();
	site.run("B", "during:ParkA", 86);
	fs::rename(site.b.join("daemon"), site.b.join("other")).unwrap();
	fs::create_dir(site.b.join("daemon")).unwrap();
	let bytes = site.journal();
	site.run("recover", "", 13);
	assert_eq!(site.server(), "B");
	assert_eq!(site.journal(), bytes);
}
