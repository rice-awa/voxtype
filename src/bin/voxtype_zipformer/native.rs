use crate::model::{safe_dir, verify, ASSETS};
use anyhow::{bail, ensure, Context, Result};
use sherpa_onnx::{OnlineRecognizer, OnlineRecognizerConfig, OnlineStream};
use std::path::{Path, PathBuf};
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
