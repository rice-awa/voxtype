//! The side-by-side package must never signal an existing stock daemon. Bind
//! readiness to PID *and* kernel start time, not a stale or recycled PID alone.
use crate::config::Config;
use anyhow::{ensure, Context, Result};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

pub fn packaged_name() -> bool {
    std::env::args_os().next().is_some_and(|arg| {
        Path::new(&arg)
            .file_name()
            .is_some_and(|n| n == "voxtype-hybrid")
    })
}
fn process_tag(pid: i32) -> Result<String> {
    ensure!(pid > 1, "not a user daemon");
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    // comm can contain ')' or spaces. All fields after its final ')' are fixed ABI.
    let ticks = stat
        .rsplit_once(')')
        .and_then(|(_, tail)| tail.split_whitespace().nth(19))
        .and_then(|s| s.parse::<u64>().ok())
        .context("cannot identify the running daemon")?;
    Ok(format!("{pid}:{ticks}\n"))
}
fn marker() -> PathBuf {
    Config::runtime_dir().join("hybrid-ready")
}
pub(super) struct ReadyMarker(PathBuf);
impl ReadyMarker {
    pub fn publish() -> Result<Self> {
        let path = marker();
        let mut f = tempfile::NamedTempFile::new_in(Config::runtime_dir())?;
        f.write_all(process_tag(std::process::id() as i32)?.as_bytes())?;
        f.persist(&path)?;
        Ok(Self(path))
    }
}
impl Drop for ReadyMarker {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
pub fn require_target(pid: i32) -> Result<()> {
    let wanted = process_tag(pid)?;
    ensure!(std::fs::read_to_string(marker()).is_ok_and(|s|s==wanted),
        "the running daemon is not a ready Hybrid daemon; no signal was sent. Stop the stock daemon and start voxtype-hybrid.service");
    Ok(())
}
#[cfg(test)]
mod tests {
    #[test]
    fn process_identity_is_stable_and_rejects_signal_sentinels() {
        let pid = std::process::id() as i32;
        assert_eq!(
            super::process_tag(pid).unwrap(),
            super::process_tag(pid).unwrap()
        );
        for bad in [-1, 0, 1] {
            assert!(super::process_tag(bad).is_err());
        }
    }
}
