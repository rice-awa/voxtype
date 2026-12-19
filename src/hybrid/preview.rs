//! Private, focus-bound delivery. Never synthesize keyboard, edit the clipboard,
//! inspect the target, or retry an ambiguous COMMIT.
use crate::config::{HybridPreviewConfig, PreviewMode};
use anyhow::{anyhow, bail, ensure, Context, Result};
use std::{
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    process::{Child, Command},
    time::timeout,
};
use uuid::Uuid;

// This is the Fcitx5 bridge's native single-COMMIT payload limit. The overlay
// displays only a suffix; its narrower renderer frame must never truncate a final.
pub(super) const MAX_TEXT: usize = 256 * 1024;
fn overlay_excerpt(text: &str) -> &str {
    let mut from = text.len().saturating_sub(1200);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    &text[from..]
}
fn hex(text: &str) -> Result<String> {
    use std::fmt::Write;
    ensure!(
        text.len() <= MAX_TEXT,
        "transcript too large for safe delivery"
    );
    let mut out = String::with_capacity(text.len() * 2);
    for byte in text.bytes() {
        write!(&mut out, "{byte:02x}")?;
    }
    Ok(out)
}
fn valid_runtime(path: &Path, uid: u32) -> Result<()> {
    let meta = std::fs::symlink_metadata(path)?;
    ensure!(
        path.is_absolute()
            && meta.is_dir()
            && meta.uid() == uid
            && meta.permissions().mode() & 0o077 == 0,
        "not a private user runtime directory"
    );
    Ok(())
}
fn endpoint() -> Result<PathBuf> {
    let dir =
        PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR missing")?);
    let uid = nix::unistd::Uid::effective().as_raw();
    valid_runtime(&dir, uid)?;
    let path = dir.join("voxtype-hybrid-fcitx5.sock");
    let meta = std::fs::symlink_metadata(&path).context("Fcitx5 focus guard unavailable")?;
    ensure!(
        meta.file_type().is_socket() && meta.uid() == uid && meta.permissions().mode() & 0o077 == 0,
        "unsafe focus socket"
    );
    Ok(path)
}
async fn request(path: &Path, cmd: &str) -> Result<bool> {
    timeout(Duration::from_millis(220), async {
        let mut s = UnixStream::connect(path).await?;
        ensure!(
            s.peer_cred()?.uid() == nix::unistd::Uid::effective().as_raw(),
            "untrusted input-context peer"
        );
        s.write_all(cmd.as_bytes()).await?;
        s.write_all(b"\n").await?;
        // A lost COMMIT acknowledgement must remain terminal. Never repeat the write.
        read_ack(&mut s).await
    })
    .await
    .map_err(|_| anyhow!("focus guard timeout"))?
}

async fn read_ack<R: tokio::io::AsyncRead + Unpin>(s: &mut R) -> Result<bool> {
    let mut resp = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        s.read_exact(&mut byte)
            .await
            .context("incomplete focus acknowledgement")?;
        if byte[0] == b'\n' {
            break;
        }
        ensure!(resp.len() < 15, "invalid focus acknowledgement");
        resp.push(byte[0]);
    }
    match resp.as_slice() {
        b"OK" => Ok(true),
        b"NO_PREEDIT" => Ok(false),
        _ => bail!("input context is not safe for dictation"),
    }
}
pub(super) struct Preview {
    id: String,
    path: PathBuf,
    pub preedit: bool,
    overlay: Option<Child>,
    committed: bool,
    overlay_config: HybridPreviewConfig,
    overlay_allowed: bool,
    never_export: String,
    overlay_attempted: bool,
}
impl Preview {
    pub async fn begin(
        id: Uuid,
        mode: PreviewMode,
        config: &HybridPreviewConfig,
        never_export: &str,
    ) -> Result<Self> {
        let path = endpoint()?;
        let id = id.simple().to_string();
        let preedit = request(&path, &format!("BEGIN\t{id}\t{mode}")).await?;
        let mut p = Self {
            id,
            path,
            preedit,
            overlay: None,
            committed: false,
            overlay_config: config.clone(),
            never_export: never_export.into(),
            overlay_allowed: mode != PreviewMode::None,
            overlay_attempted: false,
        };
        if mode != PreviewMode::None && (mode == PreviewMode::Overlay || !preedit) {
            if let Err(e) = p.open_overlay() {
                let _ = p.command("CANCEL", None).await;
                return Err(e);
            }
        }
        Ok(p)
    }
    fn open_overlay(&mut self) -> Result<()> {
        if self.overlay_allowed && !std::mem::replace(&mut self.overlay_attempted, true) {
            let executable = if super::instance::packaged_name() {
                std::env::current_exe()?.with_file_name("voxtype-hybrid-overlay")
            } else {
                PathBuf::from("voxtype-hybrid-overlay")
            };
            let mut command = Command::new(executable);
            // Captions travel through the child's stdin; credentials do not
            // need to travel into a graphical process at all.
            command.env_clear();
            for k in [
                "PATH",
                "HOME",
                "LANG",
                "LC_ALL",
                "LC_CTYPE",
                "XDG_RUNTIME_DIR",
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME",
                "XDG_DATA_DIRS",
                "XDG_CURRENT_DESKTOP",
                "WAYLAND_DISPLAY",
                "GTK_THEME",
                "GDK_SCALE",
                "GDK_DPI_SCALE",
                "DBUS_SESSION_BUS_ADDRESS",
            ] {
                if k == self.never_export {
                    continue;
                }
                if let Some(v) = std::env::var_os(k) {
                    command.env(k, v);
                }
            }
            if !self.overlay_config.waveform {
                command.arg("--no-waveform");
            }
            if !self.overlay_config.animations {
                command.arg("--no-animation");
            }
            self.overlay = Some(
                command
                    .args([
                        "--position",
                        &self.overlay_config.position,
                        "--theme",
                        &self.overlay_config.theme,
                        "--max-lines",
                        &self.overlay_config.max_lines.to_string(),
                        "--opacity",
                        &self.overlay_config.opacity.to_string(),
                        "--width",
                        &self.overlay_config.max_width.clamp(220, 1600).to_string(),
                        "--font-size",
                        &self.overlay_config.font_size.clamp(10, 35).to_string(),
                        "--margin",
                        &self.overlay_config.bottom_margin.min(500).to_string(),
                    ])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true)
                    .spawn()
                    .context(
                        "Wayland caption helper unavailable; install voxtype-hybrid-overlay",
                    )?,
            );
        }
        Ok(())
    }
    fn downgrade(&mut self) -> Result<()> {
        self.preedit = false;
        self.open_overlay()
    }
    async fn command(&self, cmd: &str, text: Option<&str>) -> Result<bool> {
        let mut s = format!("{cmd}\t{}", self.id);
        if let Some(t) = text {
            s.push('\t');
            s.push_str(&hex(t)?);
        }
        request(&self.path, &s).await
    }
    async fn overlay(&mut self, line: String) {
        if let Some(stdin) = self.overlay.as_mut().and_then(|c| c.stdin.as_mut()) {
            let mut bytes = line.into_bytes();
            bytes.push(b'\n');
            if !matches!(
                timeout(Duration::from_millis(35), stdin.write_all(&bytes)).await,
                Ok(Ok(()))
            ) {
                self.overlay = None;
            }
        }
    }
}
#[async_trait::async_trait]
impl super::Surface for Preview {
    async fn check(&mut self) -> Result<()> {
        if self.overlay_attempted {
            let overlay = self.overlay.as_mut().context("caption channel closed")?;
            ensure!(
                overlay.try_wait()?.is_none(),
                "Wayland caption helper stopped"
            );
        }
        if !self.command("CHECK", None).await? && self.preedit {
            self.downgrade()?;
        }
        Ok(())
    }
    async fn partial(&mut self, text: &str) -> Result<()> {
        if self.preedit && !self.command("PARTIAL", Some(text)).await? {
            self.downgrade()?;
        }
        if self.overlay.is_some() {
            self.overlay(format!("P\t{}", hex(overlay_excerpt(text))?))
                .await;
        }
        Ok(())
    }
    async fn level(&mut self, level: u8) {
        if self.overlay.is_some() {
            self.overlay(format!("L\t{level}")).await;
        }
    }
    async fn wait(&mut self) {
        if self.overlay.is_some() {
            self.overlay("W".into()).await;
        }
    }
    async fn commit(&mut self, text: &str) -> Result<()> {
        ensure!(
            !std::mem::replace(&mut self.committed, true),
            "terminal session"
        );
        ensure!(
            self.command("COMMIT", Some(text)).await?,
            "focus guard did not acknowledge the commit"
        );
        Ok(())
    }
    async fn completion_badge(&mut self, cloud: bool) -> Option<Child> {
        if self.overlay.is_some() {
            let (command, label) = if cloud {
                ("S", "已提交")
            } else {
                ("F", "已使用本地结果")
            };
            if let Ok(payload) = hex(label) {
                self.overlay(format!("{command}\t{payload}")).await;
            }
        }
        self.overlay.take()
    }
    async fn cancel(&mut self) {
        self.overlay = None;
        let _ = self.command("CANCEL", None).await;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn only_complete_bounded_replies_can_authorize_focus() {
        for bad in [
            &b"OK"[..],
            b"NO_PREEDIT",
            b"UNSAFE\n",
            b"OK\r\n",
            b"XXXXXXXXXXXXXXXXXXXX\n",
        ] {
            assert!(read_ack(&mut &*bad).await.is_err());
        }
        assert!(read_ack(&mut &b"OK\n"[..]).await.unwrap());
        assert!(!read_ack(&mut &b"NO_PREEDIT\n"[..]).await.unwrap());
    }
    #[test]
    fn unicode_wire_is_unambiguous() {
        assert_eq!(hex("中\t\n😸").unwrap(), "e4b8ad090af09f98b8");
        assert!(hex(&"a".repeat(MAX_TEXT + 1)).is_err());
        let long = "中文🌱".repeat(9000);
        assert!(hex(&long).is_ok()); // 90 kB, above the overlay line limit in hex
        let visible = overlay_excerpt(&long);
        assert!(visible.len() <= 1200 && long.ends_with(visible));
    }
}
