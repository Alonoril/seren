use super::{Change, Clients, DualProbe, Profile, RecoveryEvent, Route};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
	fs::{self, File},
	io::Write,
	os::unix::fs::MetadataExt,
	path::PathBuf,
	time::Duration,
};
use tempfile::NamedTempFile;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
pub(super) enum Phase {
	Switching,
	Recovering,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal<T> {
	version: u8,
	phase: Phase,
	from: Profile,
	clients: T,
	fingerprint: String,
}

impl Change<'_> {
	fn fingerprint(&self, phase: Phase) -> Result<String> {
		// The enrolled pair is already salted. No login names or raw manifest in the journal.
		ensure!(
			self.probe.binding_digest(&self.pair)? == self.binding,
			"账号绑定变化，停止恢复"
		);
		let data = serde_json::to_vec(&(phase, self.from, &self.clients, &self.origin))?;
		Ok(format!(
			"{:x}",
			Sha256::new()
				.chain_update(self.binding)
				.chain_update(data)
				.finalize()
		))
	}

	pub(super) fn encoded(&self, phase: Phase) -> Result<Vec<u8>> {
		let record = Journal {
			version: 1,
			phase,
			from: self.from,
			clients: &self.clients,
			fingerprint: self.fingerprint(phase)?,
		};
		let mut data = serde_json::to_vec(&record)?;
		data.push(b'\n');
		Ok(data)
	}
	pub(super) fn verify_phase(&self, phase: Phase) -> Result<()> {
		let path = self.probe.pending_path();
		ensure!(
			!path.is_symlink() && fs::read(path)? == self.encoded(phase)?,
			"恢复记录已变化，保留现场"
		);
		Ok(())
	}
	pub(super) fn clear_pending(&self, phase: Phase) -> Result<()> {
		self.verify_phase(phase)?;
		fs::remove_file(self.probe.pending_path())?;
		File::open(&self.probe.directory)?.sync_all()?;
		Ok(())
	}
	pub(super) fn persist(&self, previous: Option<&[u8]>, bytes: &[u8]) -> Result<()> {
		let mut tmp = NamedTempFile::new_in(&self.probe.directory)?;
		tmp.write_all(bytes)?;
		tmp.as_file().sync_all()?;
		let path = self.probe.pending_path();
		if let Some(previous) = previous {
			self.check_previous(previous)?;
			tmp.persist(path)?;
		} else {
			ensure!(
				self.probe.binding_digest(&self.pair)? == self.binding,
				"账号绑定变化，停止切换"
			);
			tmp.persist_noclobber(path)?;
		}
		File::open(&self.probe.directory)?.sync_all()?;
		Ok(())
	}
	pub(super) fn check_previous(&self, previous: &[u8]) -> Result<()> {
		ensure!(
			self.probe.binding_digest(&self.pair)? == self.binding,
			"账号绑定变化，停止切换"
		);
		let path = self.probe.pending_path();
		let meta = path.symlink_metadata()?;
		ensure!(
			meta.is_file() && meta.mode() & 0o077 == 0 && fs::read(path)? == previous,
			"恢复日志变化，保留现场"
		);
		Ok(())
	}
	pub(super) fn commit(&self, previous: &[u8]) -> Result<()> {
		self.check_previous(previous)?;
		fs::remove_file(self.probe.pending_path())?;
		File::open(&self.probe.directory)?.sync_all()?;
		Ok(())
	}
}
impl DualProbe {
	fn pending_path(&self) -> PathBuf {
		self.directory.join(".seren-recovery.json")
	}
	pub(super) fn binding_digest(&self, pair: &super::Pair) -> Result<[u8; 32]> {
		let bytes = fs::read(self.directory.join(".seren-pair.json"))?;
		let known: super::super::Binding = serde_json::from_slice(&bytes)?;
		ensure!(
			super::super::Binding::for_pair(known.salt, pair).fingerprint == known.fingerprint,
			"账号绑定与原身份不符"
		);
		Ok(Sha256::digest(bytes).into())
	}

	/// Call at host startup before accepting work. Returns the recovered source,
	/// never runs the interrupted target selection or sends a conversation turn.
	pub fn recover_pending(
		&self,
		retry_for: Option<Duration>,
		mut notify: impl FnMut(RecoveryEvent),
	) -> Result<Option<Profile>> {
		let _lock = self.lock()?;
		self.resume_locked(retry_for, &mut notify)
	}
	pub(in crate::dual) fn resume_locked(
		&self,
		retry_for: Option<Duration>,
		notify: &mut impl FnMut(RecoveryEvent),
	) -> Result<Option<Profile>> {
		let path = self.pending_path();
		let meta = match path.symlink_metadata() {
			Ok(m) => m,
			Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
			Err(e) => return Err(e.into()),
		};
		ensure!(
			meta.is_file() && meta.mode() & 0o077 == 0,
			"恢复日志类型或权限异常"
		);
		let raw = fs::read(&path)?;
		#[derive(Deserialize)]
		struct Header {
			version: u8,
		}
		let header: Header = serde_json::from_slice(&raw).context("无法读取恢复日志，保留现场")?;
		if header.version == 2 {
			return super::handoff::Pending::resume(self, raw, retry_for, notify).map(Some);
		}
		let record: Journal<Clients> =
			serde_json::from_slice(&raw).context("无法读取恢复日志，保留现场")?;
		ensure!(
			record.version == 1 && record.phase == Phase::Recovering,
			"切换中断阶段不明确，保留现场，需核查服务及目录"
		);
		ensure!(
			self.directory.join(".seren-pair.json").is_file(),
			"原账号绑定丢失"
		);
		let pair = self.pair()?;
		let from = record.from;
		let to = match from {
			Profile::A => Profile::B,
			Profile::B => Profile::A,
		};
		let mut route = Route::new(&self.directory)?;
		route.preflight(from, &record.clients.sessions)?;
		let origin = route.origin(from, &record.clients.sessions)?;
		let change = Change {
			binding: self.binding_digest(&pair)?,
			probe: self,
			route,
			pair,
			from,
			to,
			clients: record.clients,
			started: None,
			origin,
		};
		ensure!(
			change.fingerprint(record.phase)? == record.fingerprint,
			"恢复日志与原现场不符，停止接管"
		);
		change
			.recover(retry_for, notify)
			.context("接管恢复未完成，已保留日志")?;
		change.clear_pending(Phase::Recovering)?;
		Ok(Some(from))
	}
}
