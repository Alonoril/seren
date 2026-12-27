use std::{
	collections::BTreeMap,
	path::{Path, PathBuf},
};

use serde::Serialize;

use crate::AccountId;

use super::recovery::PersistedSession;

/// In-memory conversation turn used strictly for handoff context injection.
/// Never serialized to disk.
#[derive(Debug, Clone)]
pub struct HistoryTurn {
	pub turn_index: u64,
	pub account: AccountId,
	pub user_text: String,
	pub assistant_text: String,
	pub had_side_effect: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct LogicalSessionSummary {
	pub logical_id: String,
	pub cwd: PathBuf,
	pub closed: bool,
	pub turns: usize,
	pub bound_accounts: Vec<AccountId>,
}

struct LogicalSession {
	logical_id: String,
	cwd: PathBuf,
	native_by_account: BTreeMap<AccountId, String>,
	synced_turn_by_account: BTreeMap<AccountId, usize>,
	history: Vec<HistoryTurn>,
	closed: bool,
}

/// Strategy-1 session table: stable external logical IDs mapped to per-account
/// native sessions, with in-memory incremental handoff context.
#[derive(Default)]
pub struct SessionStore {
	sessions: BTreeMap<String, LogicalSession>,
}

impl SessionStore {
	pub fn new() -> Self {
		Self::default()
	}

	pub fn from_persisted(persisted: &[PersistedSession]) -> Self {
		let mut sessions = BTreeMap::new();
		for item in persisted {
			sessions.insert(
				item.logical_id.clone(),
				LogicalSession {
					logical_id: item.logical_id.clone(),
					cwd: item.cwd.clone(),
					native_by_account: item.native_by_account.clone(),
					synced_turn_by_account: BTreeMap::new(),
					history: Vec::new(),
					closed: item.closed,
				},
			);
		}
		Self { sessions }
	}

	pub fn to_persisted(&self) -> Vec<PersistedSession> {
		self.sessions
			.values()
			.map(|s| PersistedSession {
				logical_id: s.logical_id.clone(),
				cwd: s.cwd.clone(),
				native_by_account: s.native_by_account.clone(),
				closed: s.closed,
			})
			.collect()
	}

	pub fn register_created(
		&mut self,
		logical_id: String,
		cwd: PathBuf,
		account: AccountId,
		native_id: String,
	) {
		let mut native_by_account = BTreeMap::new();
		native_by_account.insert(account.clone(), native_id);
		let mut synced_turn_by_account = BTreeMap::new();
		synced_turn_by_account.insert(account, 0);
		self.sessions.insert(
			logical_id.clone(),
			LogicalSession {
				logical_id,
				cwd,
				native_by_account,
				synced_turn_by_account,
				history: Vec::new(),
				closed: false,
			},
		);
	}

	pub fn ensure_entry(&mut self, logical_id: &str, cwd: &Path) {
		self.sessions
			.entry(logical_id.to_owned())
			.or_insert_with(|| LogicalSession {
				logical_id: logical_id.to_owned(),
				cwd: cwd.to_path_buf(),
				native_by_account: BTreeMap::new(),
				synced_turn_by_account: BTreeMap::new(),
				history: Vec::new(),
				closed: false,
			})
			.closed = false;
	}

	pub fn contains(&self, logical_id: &str) -> bool {
		self.sessions.contains_key(logical_id)
	}

	pub fn cwd(&self, logical_id: &str) -> Option<PathBuf> {
		self.sessions.get(logical_id).map(|s| s.cwd.clone())
	}

	pub fn native_id(&self, logical_id: &str, account: &AccountId) -> Option<String> {
		self.sessions
			.get(logical_id)
			.and_then(|s| s.native_by_account.get(account).cloned())
	}

	pub fn bind_native(&mut self, logical_id: &str, account: AccountId, native_id: String) {
		if let Some(s) = self.sessions.get_mut(logical_id) {
			s.native_by_account.insert(account, native_id);
		}
	}

	pub fn mark_closed(&mut self, logical_id: &str) {
		if let Some(s) = self.sessions.get_mut(logical_id) {
			s.closed = true;
		}
	}

	pub fn mark_open(&mut self, logical_id: &str) {
		if let Some(s) = self.sessions.get_mut(logical_id) {
			s.closed = false;
		}
	}

	pub fn record_turn(
		&mut self,
		logical_id: &str,
		account: AccountId,
		user_text: String,
		assistant_text: String,
		had_side_effect: bool,
	) {
		let Some(s) = self.sessions.get_mut(logical_id) else {
			return;
		};
		let turn_index = s.history.len() as u64;
		s.history.push(HistoryTurn {
			turn_index,
			account: account.clone(),
			user_text,
			assistant_text,
			had_side_effect,
		});
		s.synced_turn_by_account.insert(account, s.history.len());
	}

	pub fn list_summaries(&self) -> Vec<LogicalSessionSummary> {
		self.sessions
			.values()
			.map(|s| LogicalSessionSummary {
				logical_id: s.logical_id.clone(),
				cwd: s.cwd.clone(),
				closed: s.closed,
				turns: s.history.len(),
				bound_accounts: s.native_by_account.keys().cloned().collect(),
			})
			.collect()
	}

	/// Build the prompt to send to `account`. Returns `user_prompt` unchanged if
	/// `account` has already observed all prior turns in this logical session.
	pub fn build_prompt_for_account(
		&self,
		logical_id: &str,
		account: &AccountId,
		user_prompt: &str,
		max_handoff_chars: usize,
	) -> String {
		let Some(s) = self.sessions.get(logical_id) else {
			return user_prompt.to_owned();
		};
		let synced = s.synced_turn_by_account.get(account).copied().unwrap_or(0);
		if synced >= s.history.len() {
			return user_prompt.to_owned();
		}
		let missing = &s.history[synced..];
		let context = format_handoff_context(missing, max_handoff_chars);
		format!("{context}\n\n[Current User Message]\n{user_prompt}")
	}

	pub fn reset_account_sync(&mut self, account: &AccountId) {
		for s in self.sessions.values_mut() {
			s.synced_turn_by_account.remove(account);
			s.native_by_account.remove(account);
		}
	}

	pub fn reset_single_sync(&mut self, logical_id: &str, account: &AccountId) {
		if let Some(s) = self.sessions.get_mut(logical_id) {
			s.synced_turn_by_account.remove(account);
			s.native_by_account.remove(account);
		}
	}

	pub fn len(&self) -> usize {
		self.sessions.len()
	}

	pub fn is_empty(&self) -> bool {
		self.sessions.is_empty()
	}
}

fn format_handoff_context(turns: &[HistoryTurn], max_chars: usize) -> String {
	let header = "[Seren Handoff Context]\nThe conversation continues seamlessly from earlier turns on another account. Use this history as context only; do not repeat or mention this header unless asked.\n";
	let mut blocks: Vec<String> = turns
		.iter()
		.map(|t| {
			let note = if t.had_side_effect {
				" [tools/permissions used earlier; do not replay side effects]"
			} else {
				""
			};
			format!(
				"Turn {} (User): {}\nTurn {} (Assistant{}): {}",
				t.turn_index + 1,
				t.user_text.trim(),
				t.turn_index + 1,
				note,
				t.assistant_text.trim()
			)
		})
		.collect();

	let total_len: usize = header.len() + blocks.iter().map(|b| b.len() + 2).sum::<usize>();
	if total_len <= max_chars || blocks.len() <= 2 {
		return format!("{header}{}", blocks.join("\n\n"));
	}

	// Preserve the first turn (often sets instructions/labels) and as many recent turns as fit.
	let first = blocks.remove(0);
	let marker = "... [earlier turns truncated to fit handoff budget] ...";
	let mut budget = max_chars.saturating_sub(header.len() + first.len() + marker.len() + 8);
	let mut tail_rev = Vec::new();
	for block in blocks.into_iter().rev() {
		if block.len() + 2 <= budget {
			budget -= block.len() + 2;
			tail_rev.push(block);
		} else {
			break;
		}
	}
	tail_rev.reverse();
	let mut parts = vec![first, marker.to_owned()];
	parts.extend(tail_rev);
	format!("{header}{}", parts.join("\n\n"))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn incremental_handoff_injects_only_missing_turns_and_keeps_first_on_truncation() {
		let mut store = SessionStore::new();
		let a = AccountId::primary();
		let b = AccountId::secondary("B").unwrap();
		store.register_created(
			"log-1".into(),
			PathBuf::from("/tmp"),
			a.clone(),
			"na-1".into(),
		);
		store.record_turn(
			"log-1",
			a.clone(),
			"FIRST abc".into(),
			"READY".into(),
			false,
		);

		assert_eq!(
			store.build_prompt_for_account("log-1", &a, "next", 1000),
			"next"
		);
		let for_b = store.build_prompt_for_account("log-1", &b, "recall?", 1000);
		assert!(for_b.contains("[Seren Handoff Context]"));
		assert!(for_b.contains("FIRST abc"));
		assert!(for_b.contains("recall?"));

		store.record_turn("log-1", b.clone(), "SECOND xyz".into(), "abc".into(), false);
		let back_a = store.build_prompt_for_account("log-1", &a, "recall second?", 1000);
		assert!(!back_a.contains("FIRST abc"));
		assert!(back_a.contains("SECOND xyz"));

		for i in 0..10 {
			store.record_turn(
				"log-1",
				a.clone(),
				format!("msg-{i} {}", "x".repeat(40)),
				"ok".into(),
				false,
			);
		}
		let truncated = store.build_prompt_for_account("log-1", &b, "final", 480);
		assert!(truncated.contains("truncated"));
		assert!(truncated.contains("msg-9"));
	}
}
