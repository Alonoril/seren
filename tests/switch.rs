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
	let err = f.run(&["switch", "B", "--idle-checked", "--recovery-timeout", "0"]);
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

#[test]
fn automatic_recovery_only_retries_source_in_both_directions() {
	let f = Fixture::new();
	f.flag("fail-B");
	f.flag("once-A");
	let out = f.switch("B");
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(
		!out.status.success() && err.contains("已恢复原账号 A"),
		"{err}"
	);
	assert_eq!(
		fs::read_to_string(f.root.path().join("starts")).unwrap(),
		"B\nA\nA\n"
	);
	f.original();
	fs::remove_file(f.root.path().join("fail-B")).unwrap();
	assert!(f.switch("B").status.success());
	f.flag("fail-A");
	f.flag("once-B");
	let out = f.switch("A");
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(
		!out.status.success() && err.contains("已恢复原账号 B"),
		"{err}"
	);
	assert_eq!(
		fs::read_to_string(f.root.path().join("starts")).unwrap(),
		"B\nA\nA\nB\nA\nB\nB\n"
	);
	assert!(f.link().is_symlink());
	assert_eq!(f.server(), "B");
}

#[test]
fn retry_aborts_if_files_or_identities_have_changed() {
	for marker in ["replace", "drift"] {
		let f = Fixture::new();
		f.flag("fail-B");
		f.flag("once-A");
		f.flag(marker);
		let out = f.switch("B");
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(!out.status.success() && err.contains("恢复未确认"), "{err}");
		assert_eq!(
			fs::read_to_string(f.root.path().join("starts")).unwrap(),
			"B\nA\n"
		);
		assert_eq!(f.server(), "off");
	}
}
#[test]
fn a_late_start_is_adopted_without_launching_twice() {
	let f = Fixture::new();
	f.flag("fail-B");
	f.flag("once-A");
	f.flag("late");
	let out = f.switch("B");
	let err = String::from_utf8_lossy(&out.stderr);
	assert!(
		!out.status.success() && err.contains("已恢复原账号 A"),
		"{err}"
	);
	assert_eq!(
		fs::read_to_string(f.root.path().join("starts")).unwrap(),
		"B\nA\n"
	);
	f.original();
}

#[test]
fn client_reconnection_alone_does_not_attest_to_the_session() {
	for swapped in [false, true] {
		let f = Fixture::new();
		f.flag("fail-B");
		f.flag("defer");
		if swapped {
			f.flag("fork");
		}
		let out = f.switch("B");
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(
			!out.status.success() && err.contains("个终端已重连"),
			"{err}"
		);
		assert_eq!(err.contains("原会话已核实"), !swapped, "{err}");
		assert_eq!(err.contains("恢复未确认"), swapped, "{err}");
		f.original();
	}
}
#[test]
fn wait_keeps_switch_lock_and_accepts_external_recovery() {
	let f = Fixture::new();
	f.flag("fail-B");
	f.flag("fail-A");
	std::thread::scope(|scope| {
		let handle =
			scope.spawn(|| f.run(&["switch", "B", "--idle-checked", "--recovery-timeout", "8"]));
		let start = std::time::Instant::now();
		while fs::read_to_string(f.root.path().join("starts")).unwrap_or_default() != "B\nA\n" {
			assert!(start.elapsed().as_secs() < 5);
			std::thread::sleep(std::time::Duration::from_millis(20));
		}
		let other = f.switch("B");
		assert!(String::from_utf8_lossy(&other.stderr).contains("无法锁定"));
		fs::write(f.root.path().join("server"), "A").unwrap();
		let out = handle.join().unwrap();
		let err = String::from_utf8_lossy(&out.stderr);
		assert!(err.contains("已恢复原账号 A"), "{err}");
		assert_eq!(
			fs::read_to_string(f.root.path().join("starts")).unwrap(),
			"B\nA\n"
		);
		f.original();
	});
}

#[test]
fn identity_drift_during_target_failure_prevents_first_rollback_start() {
	let f = Fixture::new();
	f.flag("once-B");
	f.flag("drift");
	let out = f.switch("B");
	assert!(String::from_utf8_lossy(&out.stderr).contains("恢复未确认"));
	assert_eq!(
		fs::read_to_string(f.root.path().join("starts")).unwrap(),
		"B\n"
	);
	assert_eq!(f.server(), "off");
}

#[test]
fn restart_resumes_only_source_and_finishes_once() {
	let f = Fixture::new();
	f.flag("fail-B");
	f.flag("once-A");
	let err = f.run(&["switch", "B", "--idle-checked", "--recovery-timeout", "0"]);
	assert!(!err.status.success());
	assert_eq!(f.server(), "off");
	let out = f.run(&["status"]);
	assert!(
		out.status.success(),
		"{}",
		String::from_utf8_lossy(&out.stderr)
	);
	f.original();
	assert!(f.run(&["status"]).status.success());
	assert_eq!(
		fs::read_to_string(f.root.path().join("starts")).unwrap(),
		"B\nA\nA\n"
	);
}

fn leave_pending(f: &Fixture) {
	f.flag("fail-B");
	f.flag("once-A");
	let out = f.run(&["switch", "B", "--idle-checked", "--recovery-timeout", "0"]);
	assert!(!out.status.success());
	assert_eq!(f.server(), "off");
}
#[test]
fn interrupted_b_visit_keeps_its_new_history_and_does_not_replay_switch() {
	let f = Fixture::new();
	assert!(f.switch("B").status.success());
	fs::write(f.b.join("conversations").join(NEW), "session").unwrap();
	f.flag("once-A");
	f.flag("once-B");
	assert!(
		!f.run(&["switch", "A", "--idle-checked", "--recovery-timeout", "0"])
			.status
			.success()
	);
	assert_eq!(f.server(), "off");
	let out = f.switch("A");
	assert!(!out.status.success());
	assert_eq!(f.server(), "B");
	assert!(f.link().is_symlink());
	assert!(!f.a.join("conversations").join(NEW).exists());
	assert!(f.switch("A").status.success());
	assert_eq!(
		fs::read_to_string(f.a.join("conversations").join(NEW)).unwrap(),
		"session"
	);
}

#[test]
fn damaged_or_stale_journal_cannot_start_a_service() {
	for case in ["broken", "file", "identity", "phase"] {
		let f = Fixture::new();
		leave_pending(&f);
		let log =
			f.b.parent()
				.unwrap()
				.parent()
				.unwrap()
				.join(".seren-recovery.json");
		let record = fs::read_to_string(&log).unwrap();
		assert_eq!(fs::metadata(&log).unwrap().permissions().mode() & 0o077, 0);
		assert!(!record.contains("@example.org"));
		match case {
			"broken" => fs::write(&log, "{").unwrap(),
			"phase" => fs::write(&log, record.replace("Recovering", "Switching")).unwrap(),
			"identity" => f.flag("drifted"),
			_ => {
				let src = f.a.join(format!("conversations/{ID}.db"));
				fs::rename(&src, f.root.path().join("old")).unwrap();
				fs::write(src, "other").unwrap();
			}
		}
		let before = fs::read(&log).unwrap();
		assert!(!f.run(&["recover"]).status.success());
		assert_eq!(f.server(), "off");
		assert_eq!(fs::read(&log).unwrap(), before);
	}
}

#[test]
fn changed_record_or_pair_cannot_be_adopted_on_rollback() {
	for fault in ["break-log", "break-binding"] {
		let f = Fixture::new();
		f.flag("once-B");
		f.flag(fault);
		assert!(!f.switch("B").status.success());
		let path =
			f.b.parent()
				.unwrap()
				.parent()
				.unwrap()
				.join(".seren-recovery.json");
		let contents = fs::read_to_string(&path).unwrap();
		if fault == "break-log" {
			assert_eq!(contents, "damaged\n");
		} else {
			assert!(contents.contains("Switching"));
		}
		assert!(!f.run(&["recover"]).status.success());
		assert_eq!(fs::read_to_string(&path).unwrap(), contents);
		assert_eq!(f.server(), "off");
	}
}
