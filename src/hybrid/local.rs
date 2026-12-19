//! Resident, CPU-only bilingual streaming recognizer. This module never sends audio.
use anyhow::{ensure, Result};
use reqwest::blocking::Client;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    time::Duration,
};

pub const MODEL: &str = "sherpa-onnx-streaming-zipformer-bilingual-zh-en-2023-02-20";
const BASE: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-streaming-zipformer-bilingual-zh-en-2023-02-20/resolve/98590b7ed6443e77b714204da2757d75e1a642f4";
pub(crate) struct Asset(pub(crate) &'static str, u64, &'static str);
pub(crate) const ASSETS: &[Asset] = &[
    Asset(
        "encoder-epoch-99-avg-1.int8.onnx",
        181895032,
        "8fa764187a261844f859d7143ebaa563af5d10adfece4c18a8f414c88cba2a9b",
    ),
    Asset(
        "decoder-epoch-99-avg-1.int8.onnx",
        13091040,
        "1a70c593d71e53f023f5f55b0b4cfff5055abb786ee3992e5f63dc2e273cc4fa",
    ),
    Asset(
        "joiner-epoch-99-avg-1.int8.onnx",
        3228404,
        "1ed689c5ed19dbaa725d9d191bb4822b5f4855a39e1ffd28cbc1f340d25b2ee0",
    ),
    Asset(
        "tokens.txt",
        56317,
        "a8e0e4ec53810e433789b54a5c0134a7eaa2ffca595a6334d54c00da858841d3",
    ),
];

fn regular(p: &Path) -> Result<()> {
    ensure!(
        p.symlink_metadata()?.file_type().is_file(),
        "not a regular model file: {}",
        p.display()
    );
    Ok(())
}
pub(crate) fn verify(path: &Path, spec: &Asset) -> Result<bool> {
    regular(path)?;
    let mut f = File::open(path)?;
    if f.metadata()?.len() != spec.1 {
        return Ok(false);
    }
    let mut hash = Sha256::new();
    io::copy(&mut f, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()) == spec.2)
}
pub(crate) fn safe_dir(path: &Path) -> Result<()> {
    ensure!(!path.as_os_str().is_empty(), "empty model directory");
    ensure!(
        !path
            .components()
            .any(|part| part == std::path::Component::ParentDir),
        "model directory must not contain '..'"
    );
    for p in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        match p.symlink_metadata() {
            Ok(m) => ensure!(
                m.is_dir() && !m.file_type().is_symlink(),
                "unsafe model directory: {}",
                p.display()
            ),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

pub fn setup_model(dir: &Path, force: bool) -> Result<()> {
    safe_dir(dir)?;
    fs::create_dir_all(dir)?;
    let meta = dir.symlink_metadata()?;
    // Shared writable directories permit replacement between checks. Never install there.
    // SAFETY: geteuid takes no arguments and cannot dereference a caller pointer.
    let uid = unsafe { libc::geteuid() };
    ensure!(
        meta.permissions().mode() & 0o022 == 0 && meta.uid() == uid,
        "model directory must be owned by you and not writable by others"
    );
    let mut builder = Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600));
    // On Ubuntu/KDE the OS trust store also contains locally administered CAs.
    // Retain TLS verification and separately enforce pinned asset SHA-256 values.
    match fs::read("/etc/ssl/certs/ca-certificates.crt") {
        Ok(bundle) => {
            for cert in reqwest::Certificate::from_pem_bundle(&bundle)? {
                builder = builder.add_root_certificate(cert);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let client = builder.build()?;
    for a in ASSETS {
        let p = dir.join(a.0);
        let existing = match p.symlink_metadata() {
            Ok(_) => {
                if verify(&p, a)? {
                    eprintln!("Verified {}", a.0);
                    continue;
                }
                ensure!(
                    force,
                    "{} failed checksum; rerun setup with --force to replace",
                    a.0
                );
                true
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        let mut last = None;
        for attempt in 1..=3 {
            let downloaded = (|| -> Result<_> {
                let rsp = client
                    .get(format!("{BASE}/{}", a.0))
                    .send()?
                    .error_for_status()?;
                let mut r = rsp.take(a.1 + 1);
                let mut f = tempfile::NamedTempFile::new_in(dir)?;
                let mut hash = Sha256::new();
                let mut buf = [0u8; 65536];
                let mut n = 0u64;
                let mut next = 0;
                loop {
                    let k = r.read(&mut buf)?;
                    if k == 0 {
                        break;
                    }
                    n += k as u64;
                    ensure!(n <= a.1, "oversized model download");
                    hash.update(&buf[..k]);
                    f.write_all(&buf[..k])?;
                    if n >= next {
                        eprintln!("{}: {} / {} MiB", a.0, n >> 20, a.1 >> 20);
                        next = n + (8 << 20);
                    }
                }
                ensure!(
                    n == a.1 && format!("{:x}", hash.finalize()) == a.2,
                    "download length or SHA-256 mismatch"
                );
                f.as_file().sync_all()?;
                Ok(f)
            })();
            match downloaded {
                Ok(f) => {
                    if existing {
                        regular(&p)?;
                        f.persist(&p)?;
                    } else {
                        f.persist_noclobber(&p)?;
                    }
                    last = None;
                    break;
                }
                Err(e) => {
                    last = Some(e);
                    if attempt < 3 {
                        eprintln!("{}: retrying download", a.0);
                        std::thread::sleep(Duration::from_secs(attempt));
                    }
                }
            }
        }
        if let Some(err) = last {
            return Err(err.context(format!("downloading {}", a.0)));
        }
    }
    File::open(dir)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn setup_never_follows_links() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let l = tmp.path().join("linked");
        symlink(tmp.path(), &l).unwrap();
        assert!(safe_dir(&l.join("missing")).is_err());
        assert!(regular(&l).is_err());
    }
}
