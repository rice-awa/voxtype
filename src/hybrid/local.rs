//! Resident, CPU-only bilingual streaming recognizer. This module never sends audio.
use anyhow::{bail, ensure, Context, Result};
use reqwest::blocking::Client;
use sha2::{Digest, Sha256};
use sherpa_onnx::{OnlineRecognizer, OnlineRecognizerConfig, OnlineStream};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

pub const MODEL: &str = "sherpa-onnx-streaming-zipformer-bilingual-zh-en-2023-02-20";
const BASE: &str = "https://huggingface.co/csukuangfj/sherpa-onnx-streaming-zipformer-bilingual-zh-en-2023-02-20/resolve/98590b7ed6443e77b714204da2757d75e1a642f4";
struct Asset(&'static str, u64, &'static str);
const ASSETS: &[Asset] = &[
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
fn verify(path: &Path, spec: &Asset) -> Result<bool> {
    regular(path)?;
    let mut f = File::open(path)?;
    if f.metadata()?.len() != spec.1 {
        return Ok(false);
    }
    let mut hash = Sha256::new();
    io::copy(&mut f, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()) == spec.2)
}
fn safe_dir(path: &Path) -> Result<()> {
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

/// Instantiate on the dedicated decode thread; do not share native streams between sessions.
pub struct LocalRecognizer(OnlineRecognizer);
impl LocalRecognizer {
    pub fn load(dir: &Path, num_threads: usize) -> Result<Self> {
        safe_dir(dir)?;
        ensure!(
            (1..=64).contains(&num_threads),
            "expected 1–64 recognizer threads"
        );
        let files: Vec<PathBuf> = ASSETS.iter().map(|a| dir.join(a.0)).collect();
        for (p, a) in files.iter().zip(ASSETS) {
            ensure!(
                verify(p, a).with_context(|| format!("checking {} (run model setup)", a.0))?,
                "{} failed checksum",
                a.0
            );
        }
        let path = |i: usize| -> Result<Option<String>> {
            let s = files[i].to_str().context("model path must be UTF-8")?;
            ensure!(!s.as_bytes().contains(&0), "invalid model path");
            Ok(Some(s.to_owned()))
        };
        let mut c = OnlineRecognizerConfig::default();
        c.model_config.transducer.encoder = path(0)?;
        c.model_config.transducer.decoder = path(1)?;
        c.model_config.transducer.joiner = path(2)?;
        c.model_config.tokens = path(3)?;
        c.model_config.num_threads = num_threads as i32;
        c.model_config.model_type = Some("zipformer".into());
        c.decoding_method = Some("greedy_search".into());
        c.enable_endpoint = true;
        c.rule1_min_trailing_silence = 2.4;
        c.rule2_min_trailing_silence = 1.2;
        c.rule3_min_utterance_length = 20.0;
        Ok(Self(
            OnlineRecognizer::create(&c).context("could not initialize online Zipformer")?,
        ))
    }
    pub fn session(&self) -> Result<LocalSession<'_>> {
        Ok(LocalSession {
            engine: &self.0,
            stream: self.0.create_stream(),
            stable: String::new(),
            shown: String::new(),
            done: false,
        })
    }
}
pub struct LocalSession<'a> {
    engine: &'a OnlineRecognizer,
    stream: OnlineStream,
    stable: String,
    shown: String,
    done: bool,
}
fn append(prefix: &mut String, next: &str) {
    let next = next.trim();
    if next.is_empty() {
        return;
    }
    if prefix.ends_with(|c: char| c.is_ascii_alphanumeric())
        && next.starts_with(|c: char| c.is_ascii_alphanumeric())
    {
        prefix.push(' ');
    }
    prefix.push_str(next);
}
impl LocalSession<'_> {
    fn drain(&mut self) -> Result<()> {
        while self.engine.is_ready(&self.stream) {
            self.engine.decode(&self.stream);
            if self.engine.is_endpoint(&self.stream) {
                let result = self
                    .engine
                    .get_result(&self.stream)
                    .context("Zipformer endpoint result failed")?;
                append(&mut self.stable, &result.text);
                self.engine.reset(&self.stream);
            }
        }
        Ok(())
    }
    fn text(&self) -> Result<String> {
        let mut text = self.stable.clone();
        append(
            &mut text,
            &self
                .engine
                .get_result(&self.stream)
                .context("Zipformer result failed")?
                .text,
        );
        Ok(text)
    }
    pub fn accept(&mut self, chunk: &[f32]) -> Result<Option<String>> {
        ensure!(!self.done, "recognition already finished");
        ensure!(chunk.len() <= i32::MAX as usize, "audio chunk too large");
        if chunk.is_empty() {
            return Ok(None);
        }
        self.stream.accept_waveform(16000, chunk);
        self.drain()?;
        let text = self.text()?;
        if text == self.shown {
            Ok(None)
        } else {
            self.shown.clone_from(&text);
            Ok(Some(text))
        }
    }
    pub fn finish(&mut self) -> Result<String> {
        if self.done {
            bail!("recognition already finished");
        }
        self.done = true;
        // Right-context padding is for the local decoder only; never append to captured PCM.
        self.stream.accept_waveform(16000, &[0.0; 8000]);
        self.stream.input_finished();
        self.drain()?;
        self.text()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endpoint_join_handles_cjk_words_and_punctuation() {
        let mut x = String::new();
        for s in [" hello ", "world", "，", "你好", "世界", " "] {
            append(&mut x, s);
        }
        assert_eq!(x, "hello world，你好世界");
    }
    #[test]
    fn setup_never_follows_links() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let l = tmp.path().join("linked");
        symlink(tmp.path(), &l).unwrap();
        assert!(safe_dir(&l.join("missing")).is_err());
        assert!(regular(&l).is_err());
    }
    /// Opt-in smoke: use only public sherpa model test_wavs/0.wav, no microphone/network.
    #[test]
    #[ignore = "set VOXTYPE_TEST_ZIPFORMER_DIR and VOXTYPE_TEST_ZIPFORMER_WAV to public fixtures"]
    fn public_wav_incremental_decode() {
        let model = std::env::var("VOXTYPE_TEST_ZIPFORMER_DIR").unwrap();
        let wav = std::env::var("VOXTYPE_TEST_ZIPFORMER_WAV").unwrap();
        let mut reader = hound::WavReader::open(wav).unwrap();
        let s = reader.spec();
        assert_eq!(
            (s.sample_rate, s.channels, s.bits_per_sample),
            (16000, 1, 16)
        );
        let samples: Vec<f32> = reader
            .samples::<i16>()
            .map(|s| f32::from(s.unwrap()) / 32768.0)
            .collect();
        let cold = std::time::Instant::now();
        let engine = LocalRecognizer::load(Path::new(&model), 4).unwrap();
        let loaded = cold.elapsed();
        let decode = std::time::Instant::now();
        let mut session = engine.session().unwrap();
        let mut n = 0;
        let mut first = None;
        for (i, chunk) in samples.chunks(1280).enumerate() {
            if session.accept(chunk).unwrap().is_some() {
                n += 1;
                first.get_or_insert((i + 1) * 80);
            }
        }
        assert!(n > 0);
        let single = session.finish().unwrap();
        assert!(!single.is_empty());
        eprintln!("public fixture: audio_ms={} first_partial_audio_ms={} changed_partials={} load_ms={} decoder_wall_ms={}",samples.len()/16,first.unwrap(),n,loaded.as_millis(),decode.elapsed().as_millis());
        // Endpoints roll text forward but never end the session. Replay the same PUBLIC
        // clip on either side of a silent gap, and ensure the first turn survives.
        let mut turns = engine.session().unwrap();
        for audio in [samples.as_slice(), &[0.0; 48000], samples.as_slice()] {
            for c in audio.chunks(1280) {
                turns.accept(c).unwrap();
            }
        }
        let both = turns.finish().unwrap();
        assert!(both.starts_with(&single));
        assert!(both.chars().count() > single.chars().count());
        assert!(session.finish().is_err());
        let mut empty = engine.session().unwrap();
        assert!(empty.finish().unwrap().is_empty());
    }
}
