use std::{fs, os::unix::fs::PermissionsExt};

use seren::{Agy, DualProbe, HostWork, PairStatus};

fn experiment() -> (tempfile::TempDir, DualProbe) {
	let temp = tempfile::tempdir().unwrap();
	let bin = temp.path().join("agy");
	fs::write(&bin, include_str!("dual-agy.sh")).unwrap();
	fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
	let b = temp.path().join("B");
	fs::create_dir(&b).unwrap();
	let probe = DualProbe::new(Agy::new(bin), b);
	(temp, probe)
}

#[test]
fn signed_out_or_colliding_profile_must_not_count_as_two_logins() {
	let (temp, probe) = experiment();
	assert_eq!(probe.status().unwrap(), PairStatus::MissingB);
	fs::write(temp.path().join("B/user"), "Alice").unwrap();
	assert_eq!(probe.status().unwrap(), PairStatus::SameAccount);
	fs::write(temp.path().join("B/user"), "bob").unwrap();
	assert_eq!(probe.status().unwrap(), PairStatus::Distinct);
}

#[test]
fn only_credit_b_quota_when_a_stays_active_and_identities_are_stable() {
	let (temp, probe) = experiment();
	fs::write(temp.path().join("B/user"), "bob").unwrap();
	fs::write(temp.path().join("turns"), "1").unwrap();
	let report = probe.during_task().unwrap();
	assert_eq!(
		fs::read_to_string(temp.path().join("queries")).unwrap(),
		"bob\n"
	);
	let report_json = serde_json::to_value(&report).unwrap();
	assert_eq!(report_json["quota"]["groups"][0]["name"], "Gemini");
	assert_eq!(report.observed_active_turns, [1, 1]);
	let buckets = &report.quota.groups[0].buckets;
	assert_eq!(buckets[0].remaining_fraction, Some(0.42));
	assert_eq!(buckets[1].remaining_fraction, Some(0.0));
	assert!(buckets[1].reset_time.is_none());
	fs::write(temp.path().join("end-turn"), "1").unwrap();
	assert!(probe.during_task().is_err());
	fs::remove_file(temp.path().join("end-turn")).unwrap();
	fs::write(temp.path().join("turns"), "1").unwrap();
	fs::write(temp.path().join("drift"), "1").unwrap();
	assert!(probe.during_task().is_err());
}

#[test]
fn round_trip_targets_a_b_a_without_logins_and_refuses_busy_service() {
	let (temp, probe) = experiment();
	fs::write(temp.path().join("B/user"), "bob").unwrap();
	fs::write(temp.path().join("turns"), "1").unwrap();
	assert!(probe.round_trip(|_| {}).is_err());
	assert!(!temp.path().join("queries").exists());
	fs::write(temp.path().join("turns"), "0").unwrap();
	let mut samples = Vec::new();
	probe.round_trip(|s| samples.push(s.profile)).unwrap();
	assert_eq!(samples, ["A", "B", "A"]);
	assert_eq!(
		fs::read_to_string(temp.path().join("queries")).unwrap(),
		"alice\nbob\nalice\n"
	);
	fs::write(temp.path().join("drift"), "1").unwrap();
	samples.clear();
	assert!(probe.round_trip(|s| samples.push(s.profile)).is_err());
	assert_eq!(samples, ["A"]);
}

#[test]
fn manual_enrollment_never_logs_out_or_reports_overwrite_as_success() {
	let (temp, probe) = experiment();
	fs::write(temp.path().join("turns"), "1").unwrap();
	assert!(probe.login_b(HostWork::Idle).is_err());
	assert!(!temp.path().join("B/user").exists());
	fs::write(temp.path().join("turns"), "0").unwrap();
	assert!(probe.login_b(HostWork::BusyOrUnknown).is_err());
	assert!(!temp.path().join("B/user").exists());
	assert_eq!(probe.login_b(HostWork::Idle).unwrap(), PairStatus::Distinct);
	assert!(probe.login_b(HostWork::Idle).is_err());
	fs::remove_file(temp.path().join("B/user")).unwrap();
	fs::write(temp.path().join("overwrite"), "1").unwrap();
	assert_eq!(
		probe.login_b(HostWork::Idle).unwrap(),
		PairStatus::ChangedDuringCheck
	);
}

#[test]
fn round_trip_requires_native_history_both_ways_and_stops_on_a_fork() {
	let (temp, probe) = experiment();
	fs::write(temp.path().join("B/user"), "bob").unwrap();
	fs::write(temp.path().join("turns"), "0").unwrap();
	let id = probe.conversation_trip().unwrap();
	assert_eq!(id.to_string(), "28cda94d-b09d-4434-af47-7722d572bdd9");
	assert_eq!(
		fs::read_to_string(temp.path().join("turn-log")).unwrap(),
		"alice\nbob\nalice\n"
	);
	fs::write(temp.path().join("fork"), "1").unwrap();
	assert!(probe.conversation_trip().is_err());
	assert_eq!(
		fs::read_to_string(temp.path().join("turn-log")).unwrap(),
		"alice\nbob\nalice\nalice\nbob\n"
	);
}

#[test]
fn a_different_second_account_cannot_silently_replace_the_enrolled_pair() {
	let (temp, probe) = experiment();
	fs::write(temp.path().join("B/user"), "bob").unwrap();
	assert_eq!(probe.status().unwrap(), PairStatus::Distinct);
	fs::write(temp.path().join("B/user"), "eve").unwrap();
	let reopened = DualProbe::new(Agy::new(temp.path().join("agy")), temp.path().join("B"));
	assert_ne!(reopened.status().unwrap(), PairStatus::Distinct);
	assert!(reopened.round_trip(|_| {}).is_err());
	assert!(!temp.path().join("queries").exists());
}

#[test]
fn contradictory_status_cannot_authorize_an_interactive_login() {
	let (temp, probe) = experiment();
	fs::write(temp.path().join("turns"), "0").unwrap();
	fs::write(temp.path().join("ambiguous"), "1").unwrap();
	assert!(probe.status().is_err());
	assert!(!temp.path().join("B/user").exists());
}

#[test]
fn either_profile_can_query_without_an_idle_or_running_server() {
	let (temp, probe) = experiment();
	fs::write(temp.path().join("B/user"), "bob").unwrap();
	for profile in [seren::Profile::B, seren::Profile::A] {
		let sample = probe.quota(profile).unwrap();
		assert_eq!(sample.profile, profile.name());
		assert_eq!(sample.quota.groups[0].name, "Gemini");
	}
	assert_eq!(
		fs::read_to_string(temp.path().join("queries")).unwrap(),
		"bob\nalice\n"
	);
	fs::write(temp.path().join("drift"), "1").unwrap();
	assert!(probe.quota(seren::Profile::B).is_err());
}
