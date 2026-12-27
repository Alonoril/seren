use std::{
	collections::BTreeMap,
	time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{AccountId, AccountPool, Snapshot};

/// Reason for switching the active ACP account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwitchReason {
	Initial,
	Manual,
	LowQuota,
	CooldownActive,
	QuotaExhausted,
	HigherPriorityRecovered,
	Recovery,
}

/// Configuration for multi-account ACP auto-switching and recovery.
#[derive(Debug, Clone)]
pub struct AcpAutoSwitchConfig {
	/// Explicit account priority order (highest priority first). Empty uses registry order.
	pub priority: Vec<AccountId>,
	/// Trigger pre-turn switch when min remaining fraction is `<= threshold`.
	/// Set to `0.0` to disable proactive threshold switching.
	pub low_quota_threshold: f64,
	/// TTL for cached `agy usage --json` snapshots.
	pub quota_ttl: Duration,
	/// Cooldown duration applied after an explicit quota-exhausted or rate-limit error.
	pub exhausted_cooldown: Duration,
	/// Whether to switch back once a higher-priority account leaves cooldown and has enough quota.
	pub auto_return_to_higher_priority: bool,
	/// Maximum chars of incremental handoff context injected into a prompt.
	pub max_handoff_chars: usize,
	/// Per-RPC timeout for underlying `agy acp --stdio` requests.
	pub request_timeout: Duration,
	/// Optional upper bound for rollback/startup recovery retries (`None` retries indefinitely).
	pub recovery_timeout: Option<Duration>,
	/// Backoff sequence (milliseconds) between recovery attempts; last entry repeats.
	pub recovery_backoff_ms: Vec<u64>,
	/// Disable telemetry when spawning `agy acp --stdio`.
	pub disable_telemetry: bool,
}

impl Default for AcpAutoSwitchConfig {
	fn default() -> Self {
		Self {
			priority: Vec::new(),
			low_quota_threshold: 0.05,
			quota_ttl: Duration::from_secs(60),
			exhausted_cooldown: Duration::from_secs(300),
			auto_return_to_higher_priority: true,
			max_handoff_chars: 16_000,
			request_timeout: Duration::from_secs(90),
			recovery_timeout: None,
			recovery_backoff_ms: vec![1_000, 2_000, 4_000, 8_000, 10_000],
			disable_telemetry: true,
		}
	}
}

impl AcpAutoSwitchConfig {
	pub(super) fn backoff_for_attempt(&self, attempt: usize) -> Duration {
		let ms = self
			.recovery_backoff_ms
			.get(attempt)
			.or_else(|| self.recovery_backoff_ms.last())
			.copied()
			.unwrap_or(1_000);
		Duration::from_millis(ms)
	}
}

#[derive(Debug, Clone, Serialize)]
pub struct CachedQuotaStatus {
	pub account: AccountId,
	pub sampled_at_unix: Option<u64>,
	pub min_remaining_fraction: Option<f64>,
	pub stale: bool,
	pub in_cooldown: bool,
	pub cooldown_remaining_secs: u64,
}

struct QuotaCacheEntry {
	sampled_at_unix: Option<u64>,
	min_remaining_fraction: Option<f64>,
	fetched_at: Option<Instant>,
	stale: bool,
	cooldown_until: Option<Instant>,
}

impl QuotaCacheEntry {
	fn empty() -> Self {
		Self {
			sampled_at_unix: None,
			min_remaining_fraction: None,
			fetched_at: None,
			stale: true,
			cooldown_until: None,
		}
	}

	fn in_cooldown(&self, now: Instant) -> bool {
		self.cooldown_until.is_some_and(|until| until > now)
	}

	fn cooldown_remaining_secs(&self, now: Instant) -> u64 {
		self.cooldown_until
			.and_then(|until| until.checked_duration_since(now))
			.map(|d| d.as_secs())
			.unwrap_or(0)
	}
}

/// Priority-ordered account scheduler with TTL quota caching and cooldown tracking.
pub struct QuotaScheduler {
	config: AcpAutoSwitchConfig,
	entries: BTreeMap<AccountId, QuotaCacheEntry>,
}

impl QuotaScheduler {
	pub fn new(config: AcpAutoSwitchConfig) -> Self {
		Self {
			config,
			entries: BTreeMap::new(),
		}
	}

	pub fn config(&self) -> &AcpAutoSwitchConfig {
		&self.config
	}

	pub fn ordered_candidates(&self, ready_accounts: &[AccountId]) -> Vec<AccountId> {
		if self.config.priority.is_empty() {
			return ready_accounts.to_vec();
		}
		let mut ordered = Vec::with_capacity(ready_accounts.len());
		for id in &self.config.priority {
			if ready_accounts.contains(id) && !ordered.contains(id) {
				ordered.push(id.clone());
			}
		}
		for id in ready_accounts {
			if !ordered.contains(id) {
				ordered.push(id.clone());
			}
		}
		ordered
	}

	pub fn refresh_quota_if_stale(
		&mut self,
		pool: &AccountPool,
		account: &AccountId,
		now: Instant,
		force: bool,
	) -> Option<f64> {
		let entry = self
			.entries
			.entry(account.clone())
			.or_insert_with(QuotaCacheEntry::empty);
		let needs_refresh = force
			|| entry.fetched_at.is_none()
			|| entry
				.fetched_at
				.is_some_and(|t| now.saturating_duration_since(t) >= self.config.quota_ttl);
		if needs_refresh {
			let fetched = pool
				.work_dir()
				.and_then(|cwd| pool.agy_for(account)?.read_quota(&cwd));
			match fetched {
				Ok(snap) => {
					entry.sampled_at_unix = Some(snap.sampled_at_unix);
					entry.min_remaining_fraction = min_remaining_fraction(&snap);
					entry.fetched_at = Some(now);
					entry.stale = false;
				}
				Err(_) => {
					// Preserve last known snapshot and mark stale.
					entry.stale = true;
				}
			}
		}
		entry.min_remaining_fraction
	}

	pub fn mark_exhausted(&mut self, account: &AccountId, now: Instant) {
		let entry = self
			.entries
			.entry(account.clone())
			.or_insert_with(QuotaCacheEntry::empty);
		entry.cooldown_until = Some(now + self.config.exhausted_cooldown);
	}

	pub fn clear_cooldown(&mut self, account: &AccountId) {
		if let Some(entry) = self.entries.get_mut(account) {
			entry.cooldown_until = None;
		}
	}

	pub fn is_in_cooldown(&self, account: &AccountId, now: Instant) -> bool {
		self.entries
			.get(account)
			.is_some_and(|e| e.in_cooldown(now))
	}

	/// Decide whether to proactively switch before starting a new prompt turn.
	pub fn plan_before_turn(
		&mut self,
		pool: &AccountPool,
		current: &AccountId,
		ready_accounts: &[AccountId],
		now: Instant,
	) -> Option<(AccountId, SwitchReason)> {
		let ordered = self.ordered_candidates(ready_accounts);
		let threshold_enabled = self.config.low_quota_threshold > 0.0;
		let current_cooldown = self.is_in_cooldown(current, now);
		let current_frac = if threshold_enabled {
			self.refresh_quota_if_stale(pool, current, now, false)
		} else {
			None
		};
		let current_low =
			threshold_enabled && current_frac.is_some_and(|f| f <= self.config.low_quota_threshold);

		if current_cooldown || current_low {
			let reason = if current_cooldown {
				SwitchReason::CooldownActive
			} else {
				SwitchReason::LowQuota
			};
			for cand in &ordered {
				if cand == current || self.is_in_cooldown(cand, now) {
					continue;
				}
				if threshold_enabled
					&& self
						.refresh_quota_if_stale(pool, cand, now, false)
						.is_some_and(|f| f <= self.config.low_quota_threshold)
				{
					continue;
				}
				return Some((cand.clone(), reason));
			}
			return None;
		}

		if self.config.auto_return_to_higher_priority {
			let current_pos = ordered.iter().position(|id| id == current)?;
			for cand in &ordered[..current_pos] {
				if self.is_in_cooldown(cand, now) {
					continue;
				}
				if threshold_enabled {
					let frac = self.refresh_quota_if_stale(pool, cand, now, false);
					if frac.is_some_and(|f| f <= self.config.low_quota_threshold) {
						continue;
					}
				}
				return Some((cand.clone(), SwitchReason::HigherPriorityRecovered));
			}
		}
		None
	}

	/// Record exhaustion on `current` and pick the highest-priority healthy alternative.
	pub fn next_after_exhaustion(
		&mut self,
		pool: &AccountPool,
		current: &AccountId,
		ready_accounts: &[AccountId],
		now: Instant,
	) -> Option<AccountId> {
		self.mark_exhausted(current, now);
		let ordered = self.ordered_candidates(ready_accounts);
		let threshold_enabled = self.config.low_quota_threshold > 0.0;
		for cand in &ordered {
			if cand == current || self.is_in_cooldown(cand, now) {
				continue;
			}
			if threshold_enabled
				&& self
					.refresh_quota_if_stale(pool, cand, now, false)
					.is_some_and(|f| f <= self.config.low_quota_threshold)
			{
				continue;
			}
			return Some(cand.clone());
		}
		None
	}

	pub fn cached_statuses(&self, accounts: &[AccountId], now: Instant) -> Vec<CachedQuotaStatus> {
		accounts
			.iter()
			.map(|id| match self.entries.get(id) {
				Some(entry) => CachedQuotaStatus {
					account: id.clone(),
					sampled_at_unix: entry.sampled_at_unix,
					min_remaining_fraction: entry.min_remaining_fraction,
					stale: entry.stale,
					in_cooldown: entry.in_cooldown(now),
					cooldown_remaining_secs: entry.cooldown_remaining_secs(now),
				},
				None => CachedQuotaStatus {
					account: id.clone(),
					sampled_at_unix: None,
					min_remaining_fraction: None,
					stale: true,
					in_cooldown: false,
					cooldown_remaining_secs: 0,
				},
			})
			.collect()
	}

	pub fn snapshot_for(&mut self, pool: &AccountPool, account: &AccountId) -> Option<Snapshot> {
		let now = Instant::now();
		let cwd = pool.work_dir().ok()?;
		let entry = self
			.entries
			.entry(account.clone())
			.or_insert_with(QuotaCacheEntry::empty);
		match pool.agy_for(account).and_then(|cli| cli.read_quota(&cwd)) {
			Ok(snap) => {
				entry.sampled_at_unix = Some(snap.sampled_at_unix);
				entry.min_remaining_fraction = min_remaining_fraction(&snap);
				entry.fetched_at = Some(now);
				entry.stale = false;
				Some(snap)
			}
			Err(_) => {
				entry.stale = true;
				None
			}
		}
	}
}

pub fn min_remaining_fraction(snapshot: &Snapshot) -> Option<f64> {
	snapshot
		.groups
		.iter()
		.flat_map(|g| &g.buckets)
		.filter_map(|b| b.remaining_fraction)
		.reduce(f64::min)
}
