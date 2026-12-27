use std::{
	sync::{Arc, Mutex},
	thread,
	time::Instant,
};

use anyhow::{Context, Result, ensure};

use crate::{AccountHealth, AccountId, AccountPool, IdentityVisibility};

use super::{
	protocol_types::{AcpLaunchOptions, InitializeInfo},
	recovery::AcpRecoveryEvent,
	scheduler::AcpAutoSwitchConfig,
	transport::AcpTransport,
};

pub(super) type RecoveryNotifier = Arc<Mutex<Box<dyn FnMut(AcpRecoveryEvent) + Send>>>;

pub(super) fn ready_account_ids(pool: &AccountPool) -> Result<Vec<AccountId>> {
	let list = pool.list_accounts(IdentityVisibility::Masked)?;
	Ok(list
		.into_iter()
		.filter(|a| a.health == AccountHealth::Ready)
		.map(|a| a.id)
		.collect())
}

pub(super) fn verify_and_spawn(
	pool: &AccountPool,
	account: &AccountId,
	config: &AcpAutoSwitchConfig,
) -> Result<(AcpTransport, InitializeInfo)> {
	let list = pool.list_accounts(IdentityVisibility::Masked)?;
	let entry = list
		.iter()
		.find(|a| a.id == *account)
		.with_context(|| format!("账号 {account} 未登记"))?;
	ensure!(
		entry.health == AccountHealth::Ready,
		"账号 {account} 状态异常：{:?}",
		entry.health
	);
	spawn_initialized(pool, account, config)
}

pub(super) fn spawn_initialized(
	pool: &AccountPool,
	account: &AccountId,
	config: &AcpAutoSwitchConfig,
) -> Result<(AcpTransport, InitializeInfo)> {
	let cwd = pool.work_dir()?;
	let agy = pool.agy_for(account)?;
	let opts = AcpLaunchOptions {
		cwd,
		gemini_dir: None,
		app_data_dir: None,
		disable_telemetry: config.disable_telemetry,
		request_timeout: config.request_timeout,
	};
	let tp = AcpTransport::spawn(&agy, &opts)?;
	match tp.initialize() {
		Ok(info) => Ok((tp, info)),
		Err(err) => {
			tp.shutdown();
			Err(err)
		}
	}
}

pub(super) fn spawn_with_retry(
	pool: &AccountPool,
	account: &AccountId,
	config: &AcpAutoSwitchConfig,
	notify: &RecoveryNotifier,
) -> Result<(AcpTransport, InitializeInfo)> {
	let start = Instant::now();
	let mut attempt = 0usize;
	loop {
		match verify_and_spawn(pool, account, config) {
			Ok(pair) => {
				emit(
					notify,
					AcpRecoveryEvent::ServiceReady {
						account: account.clone(),
					},
				);
				return Ok(pair);
			}
			Err(err) => {
				if let Some(limit) = config.recovery_timeout
					&& start.elapsed() >= limit
				{
					return Err(err.context(format!("恢复账号 {account} 超时")));
				}
				let delay = config.backoff_for_attempt(attempt);
				attempt += 1;
				emit(
					notify,
					AcpRecoveryEvent::Waiting {
						account: account.clone(),
						retry_in: delay,
					},
				);
				thread::sleep(delay);
			}
		}
	}
}

pub(super) fn emit(notify: &RecoveryNotifier, event: AcpRecoveryEvent) {
	if let Ok(mut cb) = notify.lock() {
		cb(event);
	}
}
