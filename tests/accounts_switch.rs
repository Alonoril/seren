use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command};

use seren::{AccountId, AccountPool, Agy, HostWork};
use tempfile::TempDir;

const ID_A: &str = "503f9c55-d01a-4d11-badc-eacfe823ed9c";
const ID_B_ACTIVE: &str = "7b4d05e2-d2fa-47a8-aa12-aa64c2722b03";
const ID_B_CLOSED: &str = "7ca95e57-f006-4119-b951-0404cd325405";
const ID_C_PRIVATE: &str = "9f10b7d8-7c18-4d04-a813-22b4ad8e13a9";

struct SwitchSite {
	root: TempDir,
	seren_root: PathBuf,
	a: PathBuf,
	b: PathBuf,
	c: PathBuf,
	pool: AccountPool,
}

impl SwitchSite {
	fn new() -> Self {
		let root = tempfile::tempdir().unwrap();
		let seren_root = AccountPool::default_root(root.path());
		let a = root.path().join(".gemini/antigravity-cli");
		let b = seren_root.join("profiles/B/.gemini/antigravity-cli");
		let c = seren_root.join("profiles/C/.gemini/antigravity-cli");
		let d = seren_root.join("profiles/D/.gemini/antigravity-cli");
		for dir in [&a, &b, &c, &d] {
			fs::create_dir_all(dir.join("conversations")).unwrap();
			fs::create_dir(dir.join("daemon")).unwrap();
		}
		fs::write(a.join("daemon/original"), "owned").unwrap();
		fs::write(a.join(format!("conversations/{ID_A}.db")), "from-a").unwrap();
		fs::write(
			c.join(format!("conversations/{ID_C_PRIVATE}.db")),
			"c-private",
		)
		.unwrap();
		fs::write(root.path().join("server"), "A").unwrap();
		fs::write(root.path().join("sessions"), format!("{ID_A}\n")).unwrap();
		fs::write(root.path().join("user-A"), "alice@example.org").unwrap();
		fs::write(root.path().join("user-B"), "bob@example.org").unwrap();
		fs::write(root.path().join("user-C"), "carol@example.org").unwrap();
		// Account D is broken/signed-out to verify fault isolation during B -> C
		fs::write(root.path().join("out-D"), "1").unwrap();
		for name in ["agy", "lsof", "ps"] {
			let bin = root.path().join(name);
			fs::write(&bin, include_str!("multi-switch.sh")).unwrap();
			fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
		}
		let reg = serde_json::json!({
			"version": 1,
			"accounts": [
				{ "id": "A", "role": "primary" },
				{ "id": "B", "alias": "work", "role": "secondary" },
				{ "id": "C", "alias": "backup", "role": "secondary" },
				{ "id": "D", "alias": "broken", "role": "secondary" }
			]
		});
		let reg_path = seren_root.join("accounts.json");
		fs::write(&reg_path, serde_json::to_vec(&reg).unwrap()).unwrap();
		fs::set_permissions(&reg_path, fs::Permissions::from_mode(0o600)).unwrap();
		let pool = AccountPool::new(Agy::new(root.path().join("agy")), seren_root.clone());
		Self {
			root,
			seren_root,
			a,
			b,
			c,
			pool,
		}
	}

	fn run_cli(&self, args: &[&str]) -> std::process::Output {
		Command::new(env!("CARGO_BIN_EXE_seren"))
			.args(args)
			.env("HOME", self.root.path())
			.env("ROOT", self.root.path())
			.env(
				"PATH",
				format!("{}:/usr/bin:/bin", self.root.path().display()),
			)
			.output()
			.unwrap()
	}

	fn run_switch(&self, target: &str) -> std::process::Output {
		self.run_cli(&["account", "switch", target, "--idle-checked"])
	}
}

#[test]
fn a_to_b_to_c_to_a_preserves_single_hop_links_and_closed_sessions() {
	let s = SwitchSite::new();
	let a_id = AccountId::primary();
	let b_id = AccountId::secondary("B").unwrap();
	let c_id = AccountId::secondary("C").unwrap();

	// A -> B via CLI
	let out = s.run_switch("B");
	assert!(
		out.status.success(),
		"{}",
		String::from_utf8_lossy(&out.stderr)
	);
	assert_eq!(
		fs::read_to_string(s.root.path().join("server")).unwrap(),
		"B"
	);
	assert_eq!(
		fs::read_link(s.b.join(format!("conversations/{ID_A}.db"))).unwrap(),
		s.a.join(format!("conversations/{ID_A}.db"))
	);

	// In B, create one active new session and one closed new session
	fs::write(
		s.b.join(format!("conversations/{ID_B_ACTIVE}.db")),
		"b-active",
	)
	.unwrap();
	fs::write(
		s.b.join(format!("conversations/{ID_B_CLOSED}.db")),
		"b-closed",
	)
	.unwrap();
	fs::write(
		s.root.path().join("sessions"),
		format!("{ID_A}\n{ID_B_ACTIVE}\n"),
	)
	.unwrap();

	// B -> C directly (even though D is signed out!)
	let out_c = s.run_switch("C");
	assert!(
		out_c.status.success(),
		"{}",
		String::from_utf8_lossy(&out_c.stderr)
	);
	let report_c: serde_json::Value = serde_json::from_slice(&out_c.stdout).unwrap();
	assert_eq!(report_c["account"], "C");
	assert_eq!(report_c["brought_back"], 2);
	assert_eq!(report_c["reconnected"], 2);

	// Single-hop invariant: C links directly to A's original and B's original (NOT C -> A -> B!)
	assert_eq!(
		fs::read_link(s.c.join(format!("conversations/{ID_A}.db"))).unwrap(),
		s.a.join(format!("conversations/{ID_A}.db"))
	);
	assert_eq!(
		fs::read_link(s.c.join(format!("conversations/{ID_B_ACTIVE}.db"))).unwrap(),
		s.b.join(format!("conversations/{ID_B_ACTIVE}.db"))
	);
	// Both new sessions from B were brought back to A
	assert_eq!(
		fs::read_link(s.a.join(format!("conversations/{ID_B_ACTIVE}.db"))).unwrap(),
		s.b.join(format!("conversations/{ID_B_ACTIVE}.db"))
	);
	assert_eq!(
		fs::read_link(s.a.join(format!("conversations/{ID_B_CLOSED}.db"))).unwrap(),
		s.b.join(format!("conversations/{ID_B_CLOSED}.db"))
	);
	// C's private history stays untouched and not exposed to A
	assert!(
		s.a.join(format!("conversations/{ID_C_PRIVATE}.db"))
			.symlink_metadata()
			.is_err()
	);
	// B's temporary share link and visit manifest are cleaned up
	assert!(
		s.b.join(format!("conversations/{ID_A}.db"))
			.symlink_metadata()
			.is_err()
	);
	assert!(!s.seren_root.join("profiles/B/.seren-visit.json").exists());

	// C -> A cleanly
	let out_a = s.run_switch("A");
	assert!(
		out_a.status.success(),
		"{}",
		String::from_utf8_lossy(&out_a.stderr)
	);
	assert_eq!(
		fs::read_to_string(s.root.path().join("server")).unwrap(),
		"A"
	);
	assert!(s.a.join("daemon").is_dir() && !s.a.join("daemon").is_symlink());
	assert!(!s.seren_root.join("profiles/C/.seren-visit.json").exists());
	// Returned links in A remain valid
	assert_eq!(
		fs::read_to_string(s.a.join(format!("conversations/{ID_B_CLOSED}.db"))).unwrap(),
		"b-closed"
	);
	// Confirm B still protected from deletion due to A's links to B originals
	let del_out = s.run_cli(&["account", "remove", "B", "--delete-dir"]);
	assert!(!del_out.status.success());
	assert!(String::from_utf8_lossy(&del_out.stderr).contains("引用"));
	// C has no links from A, so removing C is allowed
	let del_c = s.run_cli(&["account", "remove", "C", "--delete-dir"]);
	assert!(
		del_c.status.success(),
		"{}",
		String::from_utf8_lossy(&del_c.stderr)
	);
	let _ = (a_id, b_id, c_id);
}

#[test]
fn id_conflict_on_target_or_hub_blocks_switch_without_stopping_service() {
	let s = SwitchSite::new();
	let b_id = AccountId::secondary("B").unwrap();
	let c_id = AccountId::secondary("C").unwrap();

	// Place conflicting DB file in B before A -> B
	fs::write(s.b.join(format!("conversations/{ID_A}.db")), "conflict").unwrap();
	let out = s.run_switch("B");
	assert!(!out.status.success());
	assert_eq!(
		fs::read_to_string(s.root.path().join("server")).unwrap(),
		"A"
	);
	assert_eq!(
		fs::read_to_string(s.b.join(format!("conversations/{ID_A}.db"))).unwrap(),
		"conflict"
	);
	fs::remove_file(s.b.join(format!("conversations/{ID_A}.db"))).unwrap();

	// Also reject BusyOrUnknown
	assert!(s.pool.switch(&b_id, HostWork::BusyOrUnknown).is_err());

	// Switch A -> B cleanly, then create conflict in A for a new B session -> blocks B -> C
	assert!(s.run_switch("B").status.success());
	fs::write(s.b.join(format!("conversations/{ID_B_ACTIVE}.db")), "b-new").unwrap();
	fs::write(
		s.a.join(format!("conversations/{ID_B_ACTIVE}.db")),
		"hub-conflict",
	)
	.unwrap();
	let out_c = s.run_switch("C");
	assert!(!out_c.status.success());
	assert_eq!(
		fs::read_to_string(s.root.path().join("server")).unwrap(),
		"B"
	);
	assert!(s.seren_root.join("profiles/B/.seren-visit.json").exists());
	let _ = c_id;
}
