use std::{
	env, fs,
	os::unix::fs::{PermissionsExt, symlink},
	path::PathBuf,
	process::Command,
	thread,
	time::Duration,
};

use seren::{
	AccountHealth, AccountId, AccountPool, Agy, HostWork, IdentityVisibility, QueryOutcome,
	mask_email,
};
use tempfile::TempDir;

fn in_isolated_home(case: &str, root: &PathBuf) {
	if env::var("SEREN_QUERY_CASE").as_deref() == Ok(case) {
		return;
	}
	let out = Command::new(env::current_exe().unwrap())
		.args(["--exact", case, "--nocapture"])
		.env("SEREN_QUERY_CASE", case)
		.env("HOME", root)
		.env("ROOT", root)
		.env("PATH", format!("{}:/usr/bin:/bin", root.display()))
		.output()
		.unwrap();
	assert!(
		out.status.success(),
		"{case} failed:\nstdout:\n{}\nstderr:\n{}",
		String::from_utf8_lossy(&out.stdout),
		String::from_utf8_lossy(&out.stderr)
	);
}

fn setup_root() -> (TempDir, PathBuf, PathBuf, AccountPool) {
	let root = tempfile::tempdir().unwrap();
	let seren_root = AccountPool::default_root(root.path());
	let bin = root.path().join("agy");
	fs::write(&bin, include_str!("accounts-query.sh")).unwrap();
	fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
	let a_conv = root.path().join(".gemini/antigravity-cli/conversations");
	fs::create_dir_all(&a_conv).unwrap();
	fs::create_dir_all(root.path().join(".gemini/antigravity-cli/daemon")).unwrap();
	fs::write(root.path().join("server"), "A").unwrap();
	fs::write(root.path().join("user-A"), "alice@example.org").unwrap();
	let pool = AccountPool::new(Agy::new(&bin), seren_root.clone());
	(root, seren_root, bin, pool)
}

fn current_pool() -> (PathBuf, PathBuf, PathBuf, AccountPool) {
	let root = PathBuf::from(env::var_os("HOME").unwrap());
	let seren_root = AccountPool::default_root(&root);
	let bin = root.join("agy");
	let pool = AccountPool::new(Agy::new(&bin), seren_root.clone());
	(root, seren_root, bin, pool)
}

fn set(root: &std::path::Path, name: &str, val: &str) {
	fs::write(root.join(name), val).unwrap();
}

fn run_cli(root: &std::path::Path, args: &[&str]) -> std::process::Output {
	Command::new(env!("CARGO_BIN_EXE_seren"))
		.args(args)
		.env("HOME", root)
		.env("ROOT", root)
		.env("PATH", format!("{}:/usr/bin:/bin", root.display()))
		.output()
		.unwrap()
}

#[test]
fn mask_email_protects_local_part() {
	assert_eq!(mask_email("a@example.org"), "***@example.org");
	assert_eq!(mask_email("ab@example.org"), "a***@example.org");
	assert_eq!(mask_email("alice@example.org"), "al***@example.org");
	assert_eq!(mask_email("invalid"), "***");
}

#[test]
fn legacy_profiles_b_is_recognized_without_rewriting_and_pair_stays_masked() {
	let case = "legacy_profiles_b_is_recognized_without_rewriting_and_pair_stays_masked";
	if env::var("SEREN_QUERY_CASE").as_deref() != Ok(case) {
		let (root, _, _, _) = setup_root();
		in_isolated_home(case, &root.path().to_path_buf());
		return;
	}
	let (root, seren_root, _, pool) = current_pool();
	let b_dir = seren_root.join("profiles/B");
	fs::create_dir_all(&b_dir).unwrap();
	set(&root, "user-B", "bob@example.org");
	let list = pool.list_accounts(IdentityVisibility::Masked).unwrap();
	let ids: Vec<&str> = list.iter().map(|a| a.id.as_str()).collect();
	assert_eq!(ids, ["A", "B"]);
	assert!(!seren_root.join("accounts.json").exists());
	for acc in &list {
		assert!(acc.email.is_none());
		assert!(acc.masked_email.as_deref().unwrap().contains("***"));
		assert!(!format!("{acc:?}").contains("alice@example.org"));
		assert!(!format!("{acc:?}").contains("bob@example.org"));
	}
	let raw = pool.list_accounts(IdentityVisibility::Raw).unwrap();
	assert_eq!(raw[0].email.as_deref(), Some("alice@example.org"));
	assert_eq!(raw[1].email.as_deref(), Some("bob@example.org"));
}

#[test]
fn add_relogin_alias_duplicate_and_remove_protection() {
	let case = "add_relogin_alias_duplicate_and_remove_protection";
	if env::var("SEREN_QUERY_CASE").as_deref() != Ok(case) {
		let (root, _, _, _) = setup_root();
		in_isolated_home(case, &root.path().to_path_buf());
		return;
	}
	let (root, seren_root, _, pool) = current_pool();
	let b = AccountId::secondary("B").unwrap();
	let c = AccountId::secondary("C").unwrap();
	let d = AccountId::secondary("D").unwrap();

	assert!(
		pool.add_account(b.clone(), Some("work"), HostWork::BusyOrUnknown)
			.is_err()
	);
	assert!(AccountId::secondary("../evil").is_err());
	assert!(AccountId::secondary("A").is_err());
	assert!(AccountId::secondary("a").is_err());

	set(&root, "login-email-B", "bob@example.org");
	set(&root, "login-email-C", "carol@example.org");
	let added_b = pool
		.add_account(b.clone(), Some("Work"), HostWork::Idle)
		.unwrap();
	assert_eq!(added_b.alias.as_deref(), Some("Work"));
	assert_eq!(added_b.masked_email.as_deref(), Some("bo***@example.org"));
	assert!(added_b.email.is_none());
	let _ = pool
		.add_account(c.clone(), Some("Backup"), HostWork::Idle)
		.unwrap();

	// Disk registry must never contain plaintext emails
	let reg_text = fs::read_to_string(seren_root.join("accounts.json")).unwrap();
	assert!(!reg_text.contains("alice@example.org"));
	assert!(!reg_text.contains("bob@example.org"));
	assert!(!reg_text.contains("carol@example.org"));

	// Duplicate email rejected
	set(&root, "login-email-D", "bob@example.org");
	let err = pool.add_account(d, None, HostWork::Idle).unwrap_err();
	assert!(format!("{err:#}").contains("DuplicateAccount"));

	// Cannot delete primary A
	assert!(pool.remove_account(&AccountId::primary(), false).is_err());

	// Symlink reference from A protects B from deletion
	let b_conv = seren_root.join("profiles/B/.gemini/antigravity-cli/conversations");
	fs::create_dir_all(&b_conv).unwrap();
	let sid = "7b4d05e2-d2fa-47a8-aa12-aa64c2722b03";
	let b_db = b_conv.join(format!("{sid}.db"));
	fs::write(&b_db, "orig").unwrap();
	let a_link = root.join(format!(".gemini/antigravity-cli/conversations/{sid}.db"));
	symlink(&b_db, &a_link).unwrap();
	let ref_err = pool.remove_account(&b, true).unwrap_err();
	assert!(format!("{ref_err:#}").contains("引用"));
	assert!(b_db.exists());

	// Unreferenced C can be renamed & removed with directory cleanup
	pool.set_alias(&c, Some("Backup-2")).unwrap();
	pool.remove_account(&c, true).unwrap();
	assert!(!seren_root.join("profiles/C").exists());

	// Fault isolation: drifted B does not block querying A
	set(&root, "drifted-B", "1");
	let a_res = pool
		.models(&AccountId::primary(), IdentityVisibility::Masked)
		.unwrap();
	assert!(!a_res.models.models.is_empty());
	let b_list = pool.list_accounts(IdentityVisibility::Masked).unwrap();
	assert_eq!(b_list[1].health, AccountHealth::IdentityDrifted);
}

#[test]
fn models_and_enhanced_quota_and_partial_failure_isolation() {
	let case = "models_and_enhanced_quota_and_partial_failure_isolation";
	if env::var("SEREN_QUERY_CASE").as_deref() != Ok(case) {
		let (root, _, _, _) = setup_root();
		in_isolated_home(case, &root.path().to_path_buf());
		return;
	}
	let (root, _, _, pool) = current_pool();
	let b = AccountId::secondary("B").unwrap();
	let c = AccountId::secondary("C").unwrap();
	set(&root, "login-email-B", "bob@example.org");
	set(&root, "login-email-C", "carol@example.org");
	pool.add_account(b, Some("B-work"), HostWork::Idle).unwrap();
	pool.add_account(c, Some("C-lab"), HostWork::Idle).unwrap();

	set(&root, "fail-models-B", "1");
	set(&root, "out-C", "1");
	set(&root, "busy", "1");

	let overview = pool.inspect_all(IdentityVisibility::Masked).unwrap();
	assert_eq!(overview.current_account, Some(AccountId::primary()));
	assert_eq!(overview.accounts.len(), 3);

	let a_ov = &overview.accounts[0];
	assert_eq!(a_ov.account.health, AccountHealth::Ready);
	match &a_ov.models {
		QueryOutcome::Ok { data } => {
			assert_eq!(data.models.len(), 2);
			assert_eq!(data.models[0].family.as_deref(), Some("Gemini Neon"));
			assert_eq!(data.models[0].effort.as_deref(), Some("medium"));
			assert_eq!(data.models[1].display_name, "Orchestrator (Neon)");
			assert!(data.models[1].effort.is_none());
		}
		QueryOutcome::Error { message } => panic!("A models failed: {message}"),
	}
	match &a_ov.quota {
		QueryOutcome::Ok { data } => {
			assert_eq!(data.description.as_deref(), Some("Pool rules"));
			assert_eq!(data.groups[0].description.as_deref(), Some("Gemini group"));
			assert_eq!(
				data.groups[0].buckets[0].name.as_deref(),
				Some("Five Hour Limit")
			);
			assert_eq!(
				data.groups[0].buckets[0].description.as_deref(),
				Some("Refreshes soon")
			);
		}
		QueryOutcome::Error { message } => panic!("A quota failed: {message}"),
	}

	let b_ov = &overview.accounts[1];
	assert!(matches!(b_ov.models, QueryOutcome::Error { .. }));
	assert!(matches!(b_ov.quota, QueryOutcome::Ok { .. }));

	let c_ov = &overview.accounts[2];
	assert_eq!(c_ov.account.health, AccountHealth::SignedOut);
	assert!(matches!(c_ov.models, QueryOutcome::Error { .. }));
	assert!(matches!(c_ov.quota, QueryOutcome::Error { .. }));

	set(&root, "empty-models-A", "1");
	assert!(
		pool.models(&AccountId::primary(), IdentityVisibility::Masked)
			.is_err()
	);
	fs::remove_file(root.join("empty-models-A")).unwrap();

	set(&root, "drift-after-models-A", "1");
	assert!(
		pool.models(&AccountId::primary(), IdentityVisibility::Masked)
			.is_err()
	);
}

#[test]
fn shared_locks_allow_parallel_queries_and_exclusive_lock_blocks_immediately() {
	let case = "shared_locks_allow_parallel_queries_and_exclusive_lock_blocks_immediately";
	if env::var("SEREN_QUERY_CASE").as_deref() != Ok(case) {
		let (root, _, _, _) = setup_root();
		in_isolated_home(case, &root.path().to_path_buf());
		return;
	}
	let (root, seren_root, bin, pool) = current_pool();
	let b = AccountId::secondary("B").unwrap();
	set(&root, "login-email-B", "bob@example.org");
	pool.add_account(b, None, HostWork::Idle).unwrap();

	set(&root, "slow-models", "1");
	let pool1 = AccountPool::new(Agy::new(&bin), seren_root.clone());
	let pool2 = AccountPool::new(Agy::new(&bin), seren_root.clone());
	let t1 = thread::spawn(move || pool1.inspect_all(IdentityVisibility::Masked));
	let t2 = thread::spawn(move || pool2.inspect_all(IdentityVisibility::Masked));
	assert!(t1.join().unwrap().is_ok());
	assert!(t2.join().unwrap().is_ok());

	let lock_file = fs::OpenOptions::new()
		.read(true)
		.write(true)
		.create(true)
		.truncate(false)
		.open(seren_root.join(".seren-pool.lock"))
		.unwrap();
	lock_file.try_lock().unwrap();
	let start = std::time::Instant::now();
	let err = pool.inspect_all(IdentityVisibility::Masked).unwrap_err();
	assert!(start.elapsed() < Duration::from_secs(1));
	assert!(format!("{err:#}").contains("暂不能并发查询"));
	drop(lock_file);
}

#[test]
fn cli_masks_email_by_default_and_shows_with_flag() {
	let case = "cli_masks_email_by_default_and_shows_with_flag";
	if env::var("SEREN_QUERY_CASE").as_deref() != Ok(case) {
		let (root, _, _, _) = setup_root();
		in_isolated_home(case, &root.path().to_path_buf());
		return;
	}
	let (root, _, _, pool) = current_pool();
	let b = AccountId::secondary("B").unwrap();
	set(&root, "login-email-B", "bob@example.org");
	pool.add_account(b, Some("Work"), HostWork::Idle).unwrap();

	let masked = run_cli(&root, &["account", "inspect"]);
	assert!(
		masked.status.success(),
		"{}",
		String::from_utf8_lossy(&masked.stderr)
	);
	let out = String::from_utf8_lossy(&masked.stdout);
	assert!(out.contains("al***@example.org"));
	assert!(out.contains("bo***@example.org"));
	assert!(!out.contains("alice@example.org"));
	assert!(!out.contains("bob@example.org"));

	let shown = run_cli(&root, &["account", "inspect", "--show-email"]);
	assert!(
		shown.status.success(),
		"{}",
		String::from_utf8_lossy(&shown.stderr)
	);
	let out_raw = String::from_utf8_lossy(&shown.stdout);
	assert!(out_raw.contains("alice@example.org"));
	assert!(out_raw.contains("bob@example.org"));
}

#[test]
fn review_regressions_unauth_legacy_drift_dup_and_remove_blockers() {
	let case = "review_regressions_unauth_legacy_drift_dup_and_remove_blockers";
	if env::var("SEREN_QUERY_CASE").as_deref() != Ok(case) {
		let (root, _, _, _) = setup_root();
		in_isolated_home(case, &root.path().to_path_buf());
		return;
	}
	let (root, seren_root, _, pool) = current_pool();
	let b_dir = seren_root.join("profiles/B");
	fs::create_dir_all(&b_dir).unwrap();
	// Prepare legacy pair binding for (alice, bob) using DualProbe's formula
	set(&root, "user-B", "bob@example.org");
	let pair_probe = seren::DualProbe::new(Agy::new(root.join("agy")), b_dir.clone());
	assert_eq!(pair_probe.status().unwrap(), seren::PairStatus::Distinct);
	assert!(b_dir.join(".seren-pair.json").is_file());

	// 1. Unauthenticated server must not be reported as current_account
	set(&root, "unauth", "1");
	let ov = pool.inspect_all(IdentityVisibility::Masked).unwrap();
	assert!(ov.current_account.is_none());
	assert!(ov.current_account_error.is_some());
	fs::remove_file(root.join("unauth")).unwrap();

	// 2. When A drifts to match B's email, legacy .seren-pair.json must flag IdentityDrifted
	set(&root, "user-A", "bob@example.org");
	let drifted_list = pool.list_accounts(IdentityVisibility::Masked).unwrap();
	assert_eq!(drifted_list[0].health, AccountHealth::IdentityDrifted);
	assert_eq!(drifted_list[1].health, AccountHealth::IdentityDrifted);

	// 3. Migrating alias while B is signed out keeps .seren-pair.json active afterwards
	set(&root, "user-A", "alice@example.org");
	set(&root, "out-B", "1");
	pool.set_alias(&AccountId::secondary("B").unwrap(), Some("LegacyB"))
		.unwrap();
	fs::remove_file(root.join("out-B")).unwrap();
	set(&root, "user-B", "eve@example.org");
	let after_alias = pool.list_accounts(IdentityVisibility::Masked).unwrap();
	assert_eq!(after_alias[1].health, AccountHealth::IdentityDrifted);

	// 4. DuplicateAccount blocks single models()/quota() too
	set(&root, "user-B", "alice@example.org");
	let b = AccountId::secondary("B").unwrap();
	fs::remove_file(b_dir.join(".seren-pair.json")).unwrap();
	let reg = serde_json::json!({
		"version": 1,
		"accounts": [
			{ "id": "A", "role": "primary" },
			{ "id": "B", "role": "secondary" }
		]
	});
	let reg_path = seren_root.join("accounts.json");
	fs::write(&reg_path, serde_json::to_vec(&reg).unwrap()).unwrap();
	fs::set_permissions(&reg_path, fs::Permissions::from_mode(0o600)).unwrap();
	assert!(pool.models(&b, IdentityVisibility::Masked).is_err());
	assert!(pool.quota(&b, IdentityVisibility::Masked).is_err());

	// 5. remove_account aggregates all blocking reasons (manifest + service query error)
	fs::write(b_dir.join(".seren-visit.json"), "{}").unwrap();
	set(&root, "fail-server-B", "1");
	let err = pool.remove_account(&b, true).unwrap_err();
	let msg = format!("{err:#}");
	assert!(msg.contains("访问期清单"), "{msg}");
	assert!(msg.contains("无法核实服务状态"), "{msg}");
}
