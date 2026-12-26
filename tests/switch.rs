use std::{
	fs,
	os::unix::fs::PermissionsExt,
	path::PathBuf,
	process::{Command, Output},
};
const ID: &str = "503f9c55-d01a-4d11-badc-eacfe823ed9c";
struct Fixture {
	root: tempfile::TempDir,
	a: PathBuf,
	b: PathBuf,
}
impl Fixture {
	fn new() -> Self {
		let root = tempfile::tempdir().unwrap();
		let a = root.path().join(".gemini/antigravity-cli");
		let b = root
			.path()
			.join("Library/Application Support/Seren/profiles/B/.gemini/antigravity-cli");
		for path in [&a, &b] {
			fs::create_dir_all(path.join("conversations")).unwrap();
			fs::create_dir(path.join("daemon")).unwrap();
		}
		fs::write(a.join("daemon/original"), "untouched").unwrap();
		fs::write(a.join(format!("conversations/{ID}.db")), "history").unwrap();
		fs::write(root.path().join("server"), "A").unwrap();
		for name in ["agy", "lsof", "ps"] {
			let bin = root.path().join(name);
			fs::write(&bin, include_str!("switch.sh")).unwrap();
			fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
		}
		Self { root, a, b }
	}
	fn run(&self, args: &[&str]) -> Output {
		Command::new(env!("CARGO_BIN_EXE_seren"))
			.arg("dual")
			.args(args)
			.env("HOME", self.root.path())
			.env("ROOT", self.root.path())
			.env("ID", ID)
			.env(
				"PATH",
				format!("{}:/usr/bin:/bin", self.root.path().display()),
			)
			.output()
			.unwrap()
	}
	fn switch(&self, target: &str) -> Output {
		self.run(&["switch", target, "--idle-checked"])
	}
	fn link(&self) -> PathBuf {
		self.b.join(format!("conversations/{ID}.db"))
	}
	fn server(&self) -> String {
		fs::read_to_string(self.root.path().join("server")).unwrap()
	}
	fn flag(&self, name: &str) {
		fs::write(self.root.path().join(name), "1").unwrap();
	}
	fn original(&self) {
		assert_eq!(self.server(), "A");
		assert!(!self.a.join("daemon").is_symlink());
		assert_eq!(
			fs::read_to_string(self.a.join("daemon/original")).unwrap(),
			"untouched"
		);
		assert!(self.link().symlink_metadata().is_err());
	}
}
#[test]
fn shared_switch_requires_idle_and_restores_original_paths() {
	let f = Fixture::new();
	assert!(!f.run(&["switch", "B"]).status.success());
	f.flag("busy");
	assert!(!f.switch("B").status.success());
	assert!(!f.root.path().join("stopped").exists());
	fs::remove_file(f.root.path().join("busy")).unwrap();
	let out = f.switch("B");
	assert!(
		out.status.success(),
		"{}",
		String::from_utf8_lossy(&out.stderr)
	);
	assert_eq!(f.server(), "B");
	assert_eq!(
		fs::read_link(f.a.join("daemon")).unwrap(),
		f.b.join("daemon")
	);
	assert_eq!(fs::read_to_string(f.link()).unwrap(), "history");
	fs::write(f.link(), "continued").unwrap();
	let out = f.switch("A");
	assert!(
		out.status.success(),
		"{}",
		String::from_utf8_lossy(&out.stderr)
	);
	f.original();
	assert_eq!(
		fs::read_to_string(f.a.join(format!("conversations/{ID}.db"))).unwrap(),
		"continued"
	);
}

#[test]
fn start_failure_in_either_direction_restores_the_previous_profile() {
	let f = Fixture::new();
	f.flag("fail-B");
	let err = f.switch("B");
	assert!(!err.status.success());
	assert!(String::from_utf8_lossy(&err.stderr).contains("已恢复原账号 A"));
	f.original();
	fs::remove_file(f.root.path().join("fail-B")).unwrap();
	assert!(f.switch("B").status.success());
	f.flag("fail-A");
	let err = f.switch("A");
	assert!(!err.status.success());
	assert!(String::from_utf8_lossy(&err.stderr).contains("已恢复原账号 B"));
	assert_eq!(f.server(), "B");
	assert_eq!(fs::read_to_string(f.link()).unwrap(), "history");
	assert_eq!(
		fs::read_link(f.a.join("daemon")).unwrap(),
		f.b.join("daemon")
	);
}
#[test]
fn recovery_failure_is_not_success_and_collisions_never_stop_the_server() {
	let f = Fixture::new();
	fs::write(f.link(), "private").unwrap();
	assert!(!f.switch("B").status.success());
	assert_eq!(fs::read_to_string(f.link()).unwrap(), "private");
	assert!(!f.root.path().join("stopped").exists());
	fs::remove_file(f.link()).unwrap();
	f.flag("fail-A");
	f.flag("fail-B");
	let err = f.switch("B");
	assert!(!err.status.success());
	assert!(String::from_utf8_lossy(&err.stderr).contains("恢复未确认"));
	assert_eq!(f.server(), "off");
}

const NEW: &str = "7b4d2fed-a437-406d-bc47-a4eb5840e457.db";
const OLD: &str = "3314d05e-96e4-4aa9-a65e-9a4676b7dd9d.db";
#[test]
fn closed_new_sessions_follow_a_without_exposing_old_private_history() {
	let f = Fixture::new();
	let a = f.a.join("conversations");
	let b = f.b.join("conversations");
	fs::write(b.join(OLD), "private").unwrap();
	assert!(f.switch("B").status.success());
	fs::write(b.join(NEW), "new").unwrap();
	f.flag("fail-A");
	assert!(!f.switch("A").status.success());
	assert_eq!(f.server(), "B");
	assert!(a.join(NEW).symlink_metadata().is_err());
	fs::remove_file(f.root.path().join("fail-A")).unwrap();
	assert!(f.switch("A").status.success());
	assert_eq!(fs::read_link(a.join(NEW)).unwrap(), b.join(NEW));
	assert!(!a.join(OLD).exists());
	fs::write(a.join(NEW), "continued").unwrap();
	assert_eq!(fs::read_to_string(b.join(NEW)).unwrap(), "continued");
	assert!(f.switch("B").status.success());
	assert!(f.switch("A").status.success());
	assert_eq!(fs::read_link(a.join(NEW)).unwrap(), b.join(NEW));
}
#[test]
fn conflicting_new_session_keeps_b_running() {
	let f = Fixture::new();
	assert!(f.switch("B").status.success());
	fs::write(f.a.join("conversations").join(NEW), "A").unwrap();
	fs::write(f.b.join("conversations").join(NEW), "B").unwrap();
	assert!(!f.switch("A").status.success());
	assert_eq!(f.server(), "B");
	assert_eq!(
		fs::read_to_string(f.a.join("conversations").join(NEW)).unwrap(),
		"A"
	);
}

#[test]
fn never_stop_an_unowned_or_busy_target() {
	for marker in ["external-B", "busy-B"] {
		let f = Fixture::new();
		f.flag(marker);
		let err = f.switch("B");
		assert!(!err.status.success());
		assert!(String::from_utf8_lossy(&err.stderr).contains("恢复未确认"));
		assert_eq!(f.server(), "B");
		assert!(f.link().is_symlink());
	}
}

#[test]
fn lost_client_after_initial_reconnect_triggers_verified_rollback() {
	let f = Fixture::new();
	f.flag("drop");
	let err = f.switch("B");
	assert!(!err.status.success());
	assert!(String::from_utf8_lossy(&err.stderr).contains("已恢复原账号 A"));
	f.original();
}

#[test]
fn all_terminals_closed_still_returns_the_new_history() {
	let f = Fixture::new();
	assert!(f.switch("B").status.success());
	fs::write(f.b.join("conversations").join(NEW), "closed").unwrap();
	f.flag("closed");
	let out = f.switch("A");
	assert!(
		out.status.success(),
		"{}",
		String::from_utf8_lossy(&out.stderr)
	);
	assert_eq!(
		fs::read_to_string(f.a.join("conversations").join(NEW)).unwrap(),
		"closed"
	);
	f.original();
}

#[test]
fn an_open_b_session_stays_accessible_on_later_visits_without_a_link_cycle() {
	let f = Fixture::new();
	assert!(f.switch("B").status.success());
	fs::write(f.b.join("conversations").join(NEW), "active").unwrap();
	fs::write(f.root.path().join("other-id"), NEW.trim_end_matches(".db")).unwrap();
	for target in ["A", "B", "A"] {
		let out = f.switch(target);
		assert!(
			out.status.success(),
			"{}",
			String::from_utf8_lossy(&out.stderr)
		);
		assert_eq!(
			fs::read_to_string(f.a.join("conversations").join(NEW)).unwrap(),
			"active"
		);
		assert!(!f.b.join("conversations").join(NEW).is_symlink());
	}
}
#[test]
fn unknown_terminal_evidence_and_private_history_block_before_stop() {
	let f = Fixture::new();
	fs::write(f.root.path().join("other-id"), "not-a-uuid").unwrap();
	assert!(!f.switch("B").status.success());
	assert!(!f.root.path().join("stopped").exists());
	fs::remove_file(f.root.path().join("other-id")).unwrap();
	fs::write(f.b.join("conversations").join(OLD), "private").unwrap();
	assert!(f.switch("B").status.success());
	fs::write(f.root.path().join("other-id"), OLD.trim_end_matches(".db")).unwrap();
	assert!(!f.switch("A").status.success());
	assert_eq!(f.server(), "B");
	assert!(!f.a.join("conversations").join(OLD).exists());
}
