//! Run AccountPool switches in isolated child processes and exit abruptly
//! at chosen step boundaries to verify Journal v3 rollback and legacy compat.
use std::{
	env, fs,
	os::unix::fs::PermissionsExt,
	path::PathBuf,
	process::{self, Command},
	time::Duration,
};

use crate::{AccountId, AccountPool, Agy, HostWork};

const ID: &str = "503f9c55-d01a-4d11-badc-eacfe823ed9c";
const NEW_B: &str = "7b4d05e2-d2fa-47a8-aa12-aa64c2722b03";
const CLOSED_B: &str = "7ca95e57-f006-4119-b951-0404cd325405";

pub(crate) fn cut(at: &str) {
	if env::var("SEREN_MULTI_CUT").as_deref() == Ok(at) {
		process::exit(86);
	}
}

#[test]
fn multi_worker() {
	let Ok(action) = env::var("SEREN_MULTI_ACTION") else {
		return;
	};
	let home = PathBuf::from(env::var_os("HOME").unwrap());
	let pool = AccountPool::new(Agy::default(), AccountPool::default_root(&home));
	let res = if action == "recover" {
		pool.recover_pending(Some(Duration::ZERO), |_| {})
	} else {
		let target = AccountId::new(&action).unwrap();
		pool.switch(&target, HostWork::Idle)
			.map(|r| Some(r.account))
	};
	match res {
		Ok(Some(id)) => match id.as_str() {
			"A" => process::exit(10),
			"B" => process::exit(11),
			"C" => process::exit(12),
			_ => process::exit(14),
		},
		Ok(None) => process::exit(15),
		Err(e) => {
			eprintln!("{e:#}");
			process::exit(13);
		}
	}
}

struct MultiSite {
	root: tempfile::TempDir,
	seren_root: PathBuf,
	a: PathBuf,
	b: PathBuf,
	c: PathBuf,
}

impl MultiSite {
	fn new() -> Self {
		let root = tempfile::tempdir().unwrap();
		let seren_root = AccountPool::default_root(root.path());
		let a = root.path().join(".gemini/antigravity-cli");
		let b = seren_root.join("profiles/B/.gemini/antigravity-cli");
		let c = seren_root.join("profiles/C/.gemini/antigravity-cli");
		for dir in [&a, &b, &c] {
			fs::create_dir_all(dir.join("conversations")).unwrap();
			fs::create_dir(dir.join("daemon")).unwrap();
		}
		fs::write(a.join("daemon/original"), "owned").unwrap();
		fs::write(a.join(format!("conversations/{ID}.db")), "history").unwrap();
		fs::write(root.path().join("server"), "A").unwrap();
		fs::write(root.path().join("sessions"), format!("{ID}\n")).unwrap();
		for name in ["agy", "lsof", "ps"] {
			let bin = root.path().join(name);
			fs::write(&bin, include_str!("../../../tests/multi-switch.sh")).unwrap();
			fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
		}
		// Register A, B, C directly via AccountPool using mock login
		let pool = AccountPool::new(Agy::new(root.path().join("agy")), seren_root.clone());
		fs::write(root.path().join("user-A"), "alice@example.org").unwrap();
		fs::write(root.path().join("user-B"), "bob@example.org").unwrap();
		fs::write(root.path().join("user-C"), "carol@example.org").unwrap();
		let mut reg_accounts = vec![serde_json::json!({
			"id": "A",
			"role": "primary"
		})];
		for (id, alias) in [("B", "work"), ("C", "backup")] {
			reg_accounts.push(serde_json::json!({
				"id": id,
				"alias": alias,
				"role": "secondary"
			}));
		}
		let reg = serde_json::json!({ "version": 1, "accounts": reg_accounts });
		let reg_path = seren_root.join("accounts.json");
		fs::write(&reg_path, serde_json::to_vec(&reg).unwrap()).unwrap();
		fs::set_permissions(&reg_path, fs::Permissions::from_mode(0o600)).unwrap();
		let _ = pool;
		Self {
			root,
			seren_root,
			a,
			b,
			c,
		}
	}

	fn run(&self, action: &str, cut: &str, expected: i32) {
		let out = Command::new(env::current_exe().unwrap())
			.args([
				"--exact",
				"accounts::switch::crash_tests::multi_worker",
				"--nocapture",
			])
			.env("HOME", self.root.path())
			.env("ROOT", self.root.path())
			.env("ID", ID)
			.env("SEREN_MULTI_CUT", cut)
			.env("SEREN_MULTI_ACTION", action)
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

	fn journal(&self) -> Vec<u8> {
		fs::read(self.seren_root.join(".seren-recovery.json")).unwrap()
	}

	fn b_visit(&self) -> Vec<u8> {
		fs::read(self.seren_root.join("profiles/B/.seren-visit.json")).unwrap()
	}

	fn begin_b_visit(&self) -> Vec<u8> {
		self.run("B", "", 11);
		fs::write(self.b.join(format!("conversations/{NEW_B}.db")), "new-b").unwrap();
		fs::write(
			self.b.join(format!("conversations/{CLOSED_B}.db")),
			"closed-b",
		)
		.unwrap();
		self.b_visit()
	}

	fn check_b_visit(&self, visit: &[u8]) {
		assert_eq!(self.server(), "B");
		assert_eq!(self.b_visit(), visit);
		assert_eq!(
			fs::read_link(self.a.join("daemon")).unwrap(),
			self.b.join("daemon")
		);
		assert_eq!(
			fs::read_link(self.b.join(format!("conversations/{ID}.db"))).unwrap(),
			self.a.join(format!("conversations/{ID}.db"))
		);
		assert!(
			self.a
				.join(format!("conversations/{NEW_B}.db"))
				.symlink_metadata()
				.is_err()
		);
		assert!(
			self.a
				.join(format!("conversations/{CLOSED_B}.db"))
				.symlink_metadata()
				.is_err()
		);
		assert!(
			self.c
				.join(format!("conversations/{ID}.db"))
				.symlink_metadata()
				.is_err()
		);
		assert!(
			!self
				.seren_root
				.join("profiles/C/.seren-visit.json")
				.exists()
		);
		assert!(!self.seren_root.join(".seren-recovery.json").exists());
	}
}

#[test]
fn b_to_c_interrupted_at_directory_steps_rolls_back_to_b() {
	let cuts = [
		"before:StopSource".to_owned(),
		format!(
			"during:BringBack {{ id: {}, owner: AccountId(\"B\") }}",
			NEW_B
		),
		"during:WriteVisit(AccountId(\"C\"))".to_owned(),
		format!(
			"during:Share {{ id: {}, owner: AccountId(\"A\"), to: AccountId(\"C\") }}",
			ID
		),
		"before:StartTarget".to_owned(),
		"after:StartTarget".to_owned(),
		"during:UnlinkDaemon(AccountId(\"B\"))".to_owned(),
		"during:LinkDaemon(AccountId(\"C\"))".to_owned(),
		"after:ConfirmTarget".to_owned(),
		format!(
			"during:Unshare {{ id: {}, owner: AccountId(\"A\"), from: AccountId(\"B\") }}",
			ID
		),
		"during:RemoveVisit(AccountId(\"B\"))".to_owned(),
	];
	for cut in cuts {
		let site = MultiSite::new();
		let visit = site.begin_b_visit();
		site.run("C", &cut, 86);
		site.run("recover", "", 11);
		site.check_b_visit(&visit);
		site.run("recover", "", 15);
	}
}

#[test]
fn b_to_c_interrupted_during_undo_resumes_cleanly() {
	let site = MultiSite::new();
	let visit = site.begin_b_visit();
	site.run("C", "during:RemoveVisit(AccountId(\"B\"))", 86);
	for cut in [
		"during:StopTarget",
		"undo-during:RemoveVisit(AccountId(\"B\"))",
		"undo-during:LinkDaemon(AccountId(\"C\"))",
		"undo-during:UnlinkDaemon(AccountId(\"B\"))",
		"undo-during:WriteVisit(AccountId(\"C\"))",
		&format!(
			"undo-during:BringBack {{ id: {}, owner: AccountId(\"B\") }}",
			CLOSED_B
		),
	] {
		site.run("recover", cut, 86);
	}
	site.run("recover", "", 11);
	site.check_b_visit(&visit);
	// Now complete B -> C cleanly and verify brought-back sessions survive
	site.run("C", "", 12);
	assert_eq!(site.server(), "C");
	assert_eq!(
		fs::read_link(site.a.join(format!("conversations/{NEW_B}.db"))).unwrap(),
		site.b.join(format!("conversations/{NEW_B}.db"))
	);
	assert_eq!(
		fs::read_link(site.a.join(format!("conversations/{CLOSED_B}.db"))).unwrap(),
		site.b.join(format!("conversations/{CLOSED_B}.db"))
	);
}

#[test]
fn unknown_target_or_corrupt_journal_preserves_state() {
	let site = MultiSite::new();
	site.begin_b_visit();
	site.run("C", "during:StartTarget", 86);
	let saved = site.journal();
	site.run("recover", "", 13);
	assert_eq!(site.server(), "C");
	assert_eq!(site.journal(), saved);

	let site_busy = MultiSite::new();
	site_busy.begin_b_visit();
	site_busy.run("C", "after:StartTarget", 86);
	let saved_busy = site_busy.journal();
	fs::write(site_busy.root.path().join("busy-C"), "1").unwrap();
	site_busy.run("recover", "", 13);
	assert_eq!(site_busy.server(), "C");
	assert_eq!(site_busy.journal(), saved_busy);

	let site2 = MultiSite::new();
	site2.begin_b_visit();
	site2.run("C", "during:UnlinkDaemon(AccountId(\"B\"))", 86);
	fs::write(site2.seren_root.join(".seren-recovery.json"), "broken").unwrap();
	site2.run("recover", "", 13);
	assert_eq!(
		fs::read_to_string(site2.seren_root.join(".seren-recovery.json")).unwrap(),
		"broken"
	);
}

#[test]
fn legacy_v1_journal_is_still_recovered_via_account_pool() {
	let root = tempfile::tempdir().unwrap();
	let seren_root = AccountPool::default_root(root.path());
	let home_b = seren_root.join("profiles/B");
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
	// Trigger a legacy v2 crash through DualProbe, then recover via AccountPool
	let out = Command::new(env::current_exe().unwrap())
		.args([
			"--exact",
			"dual::switch::crash_tests::worker",
			"--nocapture",
		])
		.env("HOME", root.path())
		.env("ROOT", root.path())
		.env("ID", ID)
		.env("SEREN_TEST_CUT", "during:ParkA")
		.env("SEREN_TEST_ACTION", "B")
		.env("PATH", format!("{}:/usr/bin:/bin", root.path().display()))
		.output()
		.unwrap();
	assert_eq!(out.status.code(), Some(86));
	assert!(home_b.join(".seren-recovery.json").exists());
	let out_rec = Command::new(env::current_exe().unwrap())
		.args([
			"--exact",
			"accounts::switch::crash_tests::multi_worker",
			"--nocapture",
		])
		.env("HOME", root.path())
		.env("ROOT", root.path())
		.env("ID", ID)
		.env("SEREN_MULTI_ACTION", "recover")
		.env("PATH", format!("{}:/usr/bin:/bin", root.path().display()))
		.output()
		.unwrap();
	assert_eq!(
		out_rec.status.code(),
		Some(10),
		"{}",
		String::from_utf8_lossy(&out_rec.stderr)
	);
	assert!(!home_b.join(".seren-recovery.json").exists());
	assert_eq!(fs::read_to_string(root.path().join("server")).unwrap(), "A");
}
