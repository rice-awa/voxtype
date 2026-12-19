//! Opt-in final recognition. Only the stop/release path may invoke this module.
//! No audio cache, retries, redirects, proxy, prompt, transcript or response logging.
use anyhow::{anyhow, bail, Result};
use reqwest::{multipart, Client, Url};
use std::{ops::Range, sync::OnceLock, time::Duration};

const RATE: usize = 16_000;
const MAX_SECONDS: usize = 115;
const MAX_FILE: usize = 8 * 1024 * 1024;
const MAX_REPLY: usize = 256 * 1024;
const OFFICIAL: &str = "https://api.deepseek.com/v1/tools/asr";

pub async fn finalize(pcm: &[f32], config: &super::HybridCloudConfig) -> Result<String> {
    if !config.enabled {
        bail!("cloud ASR is disabled");
    }
    if config.api_key_env.is_empty()
        || !config
            .api_key_env
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
    {
        bail!("invalid cloud API key environment variable name");
    }
    let key = std::env::var(&config.api_key_env).map_err(|_| anyhow!("cloud API key not set"))?;
    recognize(pcm, &config.endpoint, key.trim(), config.timeout_ms).await
}

fn target(endpoint: &str) -> Result<Url> {
    let url = Url::parse(endpoint).map_err(|_| anyhow!("invalid ASR endpoint"))?;
    if url.as_str() == OFFICIAL {
        return Ok(url);
    }
    // Unit tests send only synthetic audio to an explicitly supplied loopback server.
    #[cfg(test)]
    if url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/v1/tools/asr"
        && url.query().is_none()
        && url.fragment().is_none()
    {
        return Ok(url);
    }
    bail!("ASR endpoint must be the official HTTPS endpoint");
}

// Prefer the quietest 40ms window in the last 15 seconds, cut inside that window.
// The hard fallback boundary and consecutive half-open ranges never skip or replay audio.
fn segments(pcm: &[f32]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    let max = RATE * MAX_SECONDS;
    // Don't create a tiny last segment if a suitably balanced split is possible.
    while pcm.len() - start > max {
        let end = start + max;
        let win = RATE / 25;
        let from = end - 15 * RATE;
        let mut best = f64::INFINITY;
        let mut cut = end;
        for (i, frame) in pcm[from..end].chunks_exact(win).enumerate() {
            let energy = frame.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / win as f64;
            if energy < best && energy < 0.0001 {
                best = energy;
                cut = from + i * win + win / 2;
            }
        }
        out.push(start..cut);
        start = cut;
    }
    if start < pcm.len() {
        out.push(start..pcm.len());
    }
    out
}

fn wav(pcm: &[f32]) -> Result<Vec<u8>> {
    if pcm.is_empty() || pcm.len() > MAX_SECONDS * RATE {
        bail!("invalid ASR segment duration");
    }
    let size = (pcm.len() * 2) as u32;
    if size as usize + 44 > MAX_FILE {
        bail!("ASR file exceeds size limit");
    }
    let mut w = Vec::with_capacity(44 + size as usize);
    w.extend(b"RIFF");
    w.extend((36 + size).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes()); // format = PCM
    w.extend(1u16.to_le_bytes()); // mono
    w.extend((RATE as u32).to_le_bytes());
    w.extend((RATE as u32 * 2).to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend(size.to_le_bytes());
    for &s in pcm {
        if !s.is_finite() {
            bail!("invalid PCM sample");
        }
        let v = (s.clamp(-1.0, 1.0) * 32768.0).round() as i16;
        w.extend(v.to_le_bytes());
    }
    Ok(w)
}

fn join_text(out: &mut String, text: &str) {
    let a = out.chars().next_back();
    let b = text.chars().next();
    if a.is_some_and(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '.' | ',' | '?' | '!' | ';' | ':')
    }) && b.is_some_and(|c| c.is_ascii_alphanumeric())
    {
        out.push(' ');
    }
    out.push_str(text);
}

async fn recognize(pcm: &[f32], endpoint: &str, key: &str, timeout_ms: u64) -> Result<String> {
    if key.is_empty() {
        bail!("cloud API key not set");
    }
    if !(1..=120_000).contains(&timeout_ms) {
        bail!("invalid cloud ASR timeout");
    }
    let timeout = Duration::from_millis(timeout_ms);
    let deadline = tokio::time::Instant::now() + timeout;
    let url = target(endpoint)?;
    if pcm.is_empty()
        || pcm.iter().any(|s| !s.is_finite())
        || !pcm.iter().any(|s| s.abs() > 1.0 / 32768.0)
    {
        bail!("empty, silent or invalid audio");
    }
    let ranges = segments(pcm);
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .build()
                .ok()
        })
        .as_ref()
        .ok_or_else(|| anyhow!("could not initialize cloud ASR"))?;
    // One end-to-end deadline shared by all segments. Late/missing segments discard
    // the entire cloud result; the caller still has the complete local transcript.
    tokio::time::timeout_at(deadline, async {
        let mut out = String::new();
        for range in ranges {
            let segment = &pcm[range];
            let file = multipart::Part::bytes(wav(segment)?)
                .file_name("speech.wav")
                .mime_str("audio/wav")
                .map_err(|_| anyhow!("could not construct WAV part"))?;
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                bail!("cloud ASR deadline exceeded");
            }
            let mut response = client
                .post(url.clone())
                .timeout(remaining)
                .bearer_auth(key)
                .multipart(multipart::Form::new().part("file", file))
                .send()
                .await
                .map_err(|_| anyhow!("cloud ASR request failed"))?;
            if response.status() != reqwest::StatusCode::OK {
                bail!("cloud ASR returned HTTP {}", response.status().as_u16());
            }
            if response.content_length().unwrap_or(0) > MAX_REPLY as u64 {
                bail!("cloud ASR response too large");
            }
            let mut body = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| anyhow!("invalid cloud response"))?
            {
                if chunk.len() > MAX_REPLY - body.len() {
                    bail!("cloud ASR response too large");
                }
                body.extend_from_slice(&chunk);
            }
            let v: serde_json::Value =
                serde_json::from_slice(&body).map_err(|_| anyhow!("invalid cloud response"))?;
            let text = v["text"].as_str().unwrap_or("").trim();
            let duration_ms = v["duration_ms"]
                .as_u64()
                .ok_or_else(|| anyhow!("missing cloud duration"))?;
            let expected = (segment.len() as u64 * 1000).div_ceil(RATE as u64);
            if text.is_empty()
                || duration_ms == 0
                || duration_ms.abs_diff(expected) > 1
                || text
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
            {
                bail!("empty, invalid or incomplete cloud transcription");
            }
            join_text(&mut out, text);
        }
        if out.is_empty() {
            bail!("empty cloud transcription");
        }
        Ok(out)
    })
    .await
    .map_err(|_| anyhow!("cloud ASR deadline exceeded"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    #[test]
    fn wav_header_and_audio() {
        let w = wav(&[-1.0, 0.0, 0.5, 1.0]).unwrap();
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(&w[8..16], b"WAVEfmt ");
        assert_eq!(&w[22..24], &1u16.to_le_bytes());
        assert_eq!(&w[24..28], &16000u32.to_le_bytes());
        assert_eq!(&w[34..36], &16u16.to_le_bytes());
        assert_eq!(&w[36..40], b"data");
        assert_eq!(&w[40..44], &8u32.to_le_bytes());
        assert_eq!(&w[44..], &[0, 128, 0, 0, 0, 64, 255, 127]);
        assert!(wav(&[f32::NAN]).is_err());
    }

    #[test]
    fn long_capture_uses_quiet_cut_preserves_every_sample() {
        let mut pcm = vec![0.5; 289 * RATE + 15];
        pcm[107 * RATE..108 * RATE].fill(0.0);
        let cuts = segments(&pcm);
        assert_eq!(cuts.len(), 3);
        assert!((107 * RATE..108 * RATE).contains(&cuts[0].end));
        assert_eq!(cuts[0].start, 0);
        assert!(cuts.windows(2).all(|w| w[0].end == w[1].start));
        assert_eq!(cuts.last().unwrap().end, pcm.len());
        assert!(cuts
            .iter()
            .all(|c| c.len() <= 115 * RATE && 44 + 2 * c.len() < MAX_FILE));
    }

    #[test]
    fn ordinary_endpoints_and_unicode_boundaries() {
        assert!(target(OFFICIAL).is_ok());
        for u in [
            "http://api.deepseek.com/v1/tools/asr",
            "https://api.deepseek.com.bad/v1/tools/asr",
            "https://key@api.deepseek.com/v1/tools/asr",
            "https://api.deepseek.com/v1/tools/asr?key=secret",
        ] {
            assert!(target(u).is_err());
        }
        let mut s = String::from("今天");
        for text in ["天气", "不错。", "Good", "morning!", "Thanks."] {
            join_text(&mut s, text);
        }
        assert_eq!(s, "今天天气不错。Good morning! Thanks.");
    }

    // Synthetic audio and a fake token ONLY. Capture body to assert the entire
    // original WAV is transmitted rather than just the most recent partial.
    async fn server(
        replies: Vec<(u16, &'static str, u64)>,
    ) -> (String, tokio::task::JoinHandle<Vec<Vec<u8>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1/tools/asr", listener.local_addr().unwrap());
        let h = tokio::spawn(async move {
            let mut bodies = Vec::new();
            for (status, body, delay) in replies {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut input = Vec::new();
                let mut buf = [0; 8192];
                loop {
                    let n = socket.read(&mut buf).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    input.extend_from_slice(&buf[..n]);
                    if let Some(pos) = input.windows(4).position(|x| x == b"\r\n\r\n") {
                        let header = String::from_utf8_lossy(&input[..pos]).to_lowercase();
                        assert!(header.starts_with("post /v1/tools/asr "));
                        assert!(header.contains("authorization: bearer mock-token"));
                        let len = header
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length: "))
                            .unwrap()
                            .parse::<usize>()
                            .unwrap();
                        if input.len() >= pos + 4 + len {
                            bodies.push(input.split_off(pos + 4));
                            break;
                        }
                    }
                }
                if delay > 0 {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
                let reply=format!("HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len());
                let _ = socket.write_all(reply.as_bytes()).await;
            }
            bodies
        });
        (url, h)
    }

    #[tokio::test]
    async fn mock_posts_correct_pcm_and_reads_text() {
        let (u, h) = server(vec![(200, r#"{"text":" 测试 ","duration_ms":1000}"#, 0)]).await;
        let pcm = vec![0.25; RATE];
        assert_eq!(
            recognize(&pcm, &u, "mock-token", 5000).await.unwrap(),
            "测试"
        );
        let bodies = h.await.unwrap();
        assert_eq!(bodies.len(), 1);
        let data = &bodies[0];
        assert!(data.windows(11).any(|w| w == b"name=\"file\""));
        let offset = data.windows(4).position(|s| s == b"RIFF").unwrap();
        let expected = wav(&pcm).unwrap();
        assert_eq!(&data[offset..offset + expected.len()], expected);
    }

    #[tokio::test]
    async fn all_cloud_errors_are_sanitized_no_retries() {
        for (code, body) in [
            (401, "leaked private detail"),
            (429, "private"),
            (503, "error"),
            (302, "redirect"),
            (200, "garbage"),
            (200, r#"{"text":" "}"#),
            (200, r#"{"text":"wrong duration","duration_ms":2}"#),
        ] {
            let (u, h) = server(vec![(code, body, 0)]).await;
            let e = recognize(&vec![0.2; RATE], &u, "mock-token", 3000)
                .await
                .unwrap_err()
                .to_string();
            assert!(
                !e.contains("mock-token")
                    && !e.contains("private")
                    && !e.contains("wrong duration")
            );
            assert_eq!(h.await.unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn deadline_connection_and_silent_input() {
        let (u, h) = server(vec![(200, "{}", 400)]).await;
        assert!(recognize(&vec![0.2; RATE], &u, "mock-token", 100)
            .await
            .is_err());
        h.abort();
        // The listener was destroyed, connection must fail cleanly.
        let _ = h.await;
        assert!(recognize(&[0.2], &u, "mock-token", 100).await.is_err());
        assert!(recognize(&[0.0], &u, "mock-token", 100).await.is_err());
        assert!(recognize(&[], &u, "mock-token", 100).await.is_err());
        assert!(recognize(&[0.2], &u, "", 100).await.is_err());
    }

    #[tokio::test]
    async fn multi_segment_result_is_ordered_or_entirely_discarded() {
        let pcm = vec![0.4; 116 * RATE];
        for status in [200, 503] {
            let (u, h) = server(vec![
                (200, r#"{"text":"hello","duration_ms":115000}"#, 0),
                (status, r#"{"text":"world","duration_ms":1000}"#, 0),
            ])
            .await;
            let result = recognize(&pcm, &u, "mock-token", 10000).await;
            if status == 200 {
                assert_eq!(result.unwrap(), "hello world")
            } else {
                assert!(result.is_err())
            }
            assert_eq!(h.await.unwrap().len(), 2);
        }
    }
    #[tokio::test]
    async fn local_only_no_key_and_silence_never_connect() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = super::super::HybridCloudConfig {
            enabled: false,
            api_key_env: "VOXTYPE_TEST_KEY_NEVER_SET_4A5819".into(),
            endpoint: format!("http://{}/v1/tools/asr", listener.local_addr().unwrap()),
            ..Default::default()
        };
        let pcm = [0.1; 100];
        assert!(finalize(&pcm, &config)
            .await
            .unwrap_err()
            .to_string()
            .contains("disabled"));
        config.enabled = true;
        assert!(finalize(&pcm, &config)
            .await
            .unwrap_err()
            .to_string()
            .contains("not set"));
        assert!(recognize(&[0.0; 100], &config.endpoint, "mock-token", 500)
            .await
            .is_err());
        assert!(
            tokio::time::timeout(Duration::from_millis(40), listener.accept())
                .await
                .is_err()
        );
    }
    #[tokio::test]
    async fn cancelling_in_flight_never_uploads_next_chunk() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1/tools/asr", listener.local_addr().unwrap());
        let job = tokio::spawn(async move {
            let pcm = vec![0.2; 116 * RATE];
            recognize(&pcm, &endpoint, "mock-token", 5000).await
        });
        let (mut first, _) = tokio::time::timeout(Duration::from_secs(4), listener.accept())
            .await
            .unwrap()
            .unwrap();
        // One already-started request cannot be unsent. Do not finish its response.
        let mut initial = [0u8; 8];
        first.read_exact(&mut initial).await.unwrap();
        assert_eq!(&initial[..4], b"POST");
        job.abort();
        assert!(job.await.unwrap_err().is_cancelled());
        assert!(
            tokio::time::timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
    }
}
