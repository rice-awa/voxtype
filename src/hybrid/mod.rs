//! Linux opt-in hybrid dictation. Owns no text before the context ticket from Fcitx.
//! Partial text is only preedit/overlay, final text only a context-bound commit.
mod child;
mod cloud;
pub mod instance;
pub mod local;
mod preview;
mod wire;
mod worker;

use crate::{
    audio::{cpal_capture::CpalCapture, AudioCapture},
    cli::PreviewAction,
    config::{ActivationMode, Config, HybridCloudConfig, HybridConfig, PreviewMode},
    hotkey::{self, HotkeyEvent},
    text::TextProcessor,
};
use anyhow::{bail, ensure, Context, Result};
use preview::Preview;
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    signal::unix::{signal, SignalKind},
    sync::mpsc,
    task::JoinHandle,
};
use uuid::Uuid;
use worker::{Event, Feed, Worker};

fn pref_path(path: Option<&Path>) -> Result<PathBuf> {
    let path = path
        .map(Path::to_owned)
        .or_else(Config::default_path)
        .context("cannot determine user config path")?;
    let mut name = path
        .file_name()
        .context("invalid configuration path")?
        .to_os_string();
    name.push(".preview-mode");
    Ok(path.with_file_name(name))
}
fn current_preview(path: &Path, def: PreviewMode) -> Result<PreviewMode> {
    match std::fs::read_to_string(path) {
        Ok(value) => value.trim().parse().map_err(anyhow::Error::msg),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(def),
        Err(e) => Err(e.into()),
    }
}
pub fn preview_command(
    path: Option<&Path>,
    default: PreviewMode,
    action: PreviewAction,
) -> Result<()> {
    let path = pref_path(path)?;
    let mode = match action {
        PreviewAction::Status => {
            println!("{}", current_preview(&path, default)?);
            return Ok(());
        }
        PreviewAction::Set { mode } => mode.parse().map_err(anyhow::Error::msg)?,
        PreviewAction::Toggle => match current_preview(&path, default)? {
            PreviewMode::Overlay => PreviewMode::Fcitx5,
            _ => PreviewMode::Overlay,
        },
    };
    let parent = path.parent().context("invalid preference path")?;
    std::fs::create_dir_all(parent)?;
    // Do not rewrite, normalize or reserialize any user TOML.
    let mut f = tempfile::NamedTempFile::new_in(parent)?;
    writeln!(f, "{mode}")?;
    f.persist(&path)?;
    println!("{mode}");
    Ok(())
}
struct Session {
    id: Uuid,
    feed: Feed,
    preview: Box<dyn Surface>,
    capture: Option<Box<dyn AudioCapture>>,
    start: Instant,
    drain_deadline: Option<Instant>,
    local: Option<Option<String>>,
    remote: Option<Option<String>>,
    rpc: Option<JoinHandle<()>>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.feed.cancel();
        if let Some(t) = self.rpc.take() {
            t.abort();
        }
    }
}
impl Session {
    async fn cancel(&mut self) {
        self.feed.cancel();
        if let Some(t) = self.rpc.take() {
            t.abort();
        }
        let capture = self.capture.take();
        tokio::join!(self.preview.cancel(), async move {
            if let Some(mut c) = capture {
                let _ = c.stop().await;
            }
        });
    }
}
#[derive(Debug, PartialEq)]
enum Decision {
    Wait,
    Done(String),
    Empty,
}
/// Only the live, released session may consume a completion. All-or-nothing cloud
/// fallback uses the local full transcript, never an unaligned mixture.
fn decision(
    current: Uuid,
    event: Uuid,
    released: bool,
    local: Option<&Option<String>>,
    remote: Option<&Option<String>>,
) -> Decision {
    if current != event || !released {
        return Decision::Wait;
    }
    match remote {
        Some(Some(s)) if !s.trim().is_empty() => Decision::Done(s.clone()),
        Some(_) => match local {
            Some(Some(s)) if !s.trim().is_empty() => Decision::Done(s.clone()),
            Some(_) => Decision::Empty,
            None => Decision::Wait,
        },
        None => Decision::Wait,
    }
}
/// A tap, digital silence or an isolated click is not a dictation. This is a
/// conservative start gate, not a VAD filter: never trim or rewrite any sample.
fn has_usable_audio(pcm: &[f32]) -> bool {
    if pcm.len() < 1600 || pcm.iter().any(|x| !x.is_finite()) {
        return false;
    }
    pcm.chunks_exact(320)
        .filter(|frame| {
            frame.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() > 320.0 * 0.0001_f64.powi(2)
        })
        .take(2)
        .count()
        >= 2
}
enum Control {
    Start(bool),
    Stop,
    Cancel,
    Tick,
    Local(Event),
    Remote(Uuid, Option<String>),
    Quit,
    Ignore,
}
#[async_trait::async_trait]
trait Surface: Send + Sync {
    async fn check(&mut self) -> Result<()>;
    async fn partial(&mut self, text: &str) -> Result<()>;
    async fn level(&mut self, level: u8);
    async fn wait(&mut self);
    async fn commit(&mut self, text: &str) -> Result<()>;
    async fn cancel(&mut self);
    async fn completion_badge(&mut self, _cloud: bool) -> Option<tokio::process::Child> {
        None
    }
}
#[async_trait::async_trait]
trait Inputs: Send {
    async fn next(&mut self, recording: bool) -> Control;
}
#[async_trait::async_trait]
trait Backends: Send + Sync + 'static {
    async fn begin(
        &self,
        tx: &mpsc::UnboundedSender<Event>,
        config: &Config,
        h: &HybridConfig,
        mode: PreviewMode,
    ) -> Result<Session>;
    async fn finalize(&self, pcm: Arc<Vec<f32>>, config: HybridCloudConfig) -> Option<String>;
}
struct NativeInputs {
    start: tokio::signal::unix::Signal,
    stop: tokio::signal::unix::Signal,
    term: tokio::signal::unix::Signal,
    interrupt: tokio::signal::unix::Signal,
    hot: Option<mpsc::Receiver<HotkeyEvent>>,
    mode: ActivationMode,
}
#[async_trait::async_trait]
impl Inputs for NativeInputs {
    async fn next(&mut self, recording: bool) -> Control {
        tokio::select! {biased;
            _=self.term.recv()=>Control::Quit, _=self.interrupt.recv()=>Control::Quit,
            key=async{match &mut self.hot {Some(rx)=>rx.recv().await, None=>std::future::pending().await}}=>match key {
                Some(HotkeyEvent::Cancel)=>Control::Cancel,
                Some(HotkeyEvent::Pressed{..}) if self.mode==ActivationMode::Toggle && recording=>Control::Stop,
                Some(HotkeyEvent::Pressed{..})=>Control::Start(false),
                Some(HotkeyEvent::Released) if self.mode==ActivationMode::PushToTalk=>Control::Stop,
                None=>{self.hot=None;Control::Cancel},_=>Control::Ignore,
            },
            _=self.start.recv()=>Control::Start(true),_=self.stop.recv()=>Control::Stop,
        }
    }
}
struct NativeBackends(Worker);
#[async_trait::async_trait]
impl Backends for NativeBackends {
    async fn begin(
        &self,
        tx: &mpsc::UnboundedSender<Event>,
        config: &Config,
        h: &HybridConfig,
        mode: PreviewMode,
    ) -> Result<Session> {
        begin(&self.0, tx, config, h, mode).await
    }
    async fn finalize(&self, pcm: Arc<Vec<f32>>, config: HybridCloudConfig) -> Option<String> {
        cloud::finalize(&pcm, &config).await.ok()
    }
}
struct StateGuard<S: FnMut(&str)>(S);
impl<S: FnMut(&str)> Drop for StateGuard<S> {
    fn drop(&mut self) {
        (self.0)("stopped");
    }
}
pub async fn run<S: FnMut(&str), P: FnOnce(), C: FnMut() -> bool>(
    config: &Config,
    config_path: Option<&Path>,
    state: S,
    ready: P,
    check_cancel: C,
) -> Result<()> {
    let h = config.hybrid.as_ref().context("missing [hybrid]")?;
    ensure!(
        (1..=64).contains(&h.threads),
        "hybrid.threads must be 1..64"
    );
    ensure!(
        (50..=100).contains(&h.update_interval_ms),
        "hybrid.update_interval_ms must be 50..100"
    );
    ensure!(
        (1..=3600).contains(&h.max_recording_secs),
        "hybrid.max_recording_secs must be 1..3600"
    );
    ensure!(
        matches!(h.preview.position.as_str(), "bottom-center" | "top-center")
            && matches!(
                h.preview.theme.as_str(),
                "auto" | "system" | "dark" | "light"
            )
            && (1..=3).contains(&h.preview.max_lines)
            && (0.35..=1.).contains(&h.preview.opacity),
        "unsupported hybrid overlay position, theme, max_lines or opacity"
    );
    let worker = Worker::load(h.model_directory(), h.threads).await?;
    let mut listener = if config.hotkey.enabled {
        Some(hotkey::create_listener(&config.hotkey, None)?)
    } else {
        None
    };
    let input = NativeInputs {
        start: signal(SignalKind::user_defined1())?,
        stop: signal(SignalKind::user_defined2())?,
        term: signal(SignalKind::terminate())?,
        interrupt: signal(SignalKind::interrupt())?,
        mode: config.hotkey.mode,
        hot: listener.as_mut().map(|l| l.start()).transpose()?,
    };
    let _ready_guard = instance::ReadyMarker::publish()?;
    let result = drive(
        config,
        config_path,
        state,
        ready,
        check_cancel,
        input,
        Arc::new(NativeBackends(worker)),
    )
    .await;
    if let Some(mut l) = listener {
        let _ = l.stop();
    }
    result
}
async fn drive<I: Inputs, B: Backends, S: FnMut(&str), P: FnOnce(), C: FnMut() -> bool>(
    config: &Config,
    config_path: Option<&Path>,
    state: S,
    ready: P,
    mut check_cancel: C,
    mut input: I,
    backends: Arc<B>,
) -> Result<()> {
    let h = config.hybrid.as_ref().context("missing [hybrid]")?;
    let mut badge: Option<JoinHandle<()>> = None;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (remote_tx, mut remote_rx) = mpsc::unbounded_channel();
    let mut session: Option<Session> = None;
    let pref = pref_path(config_path)?;
    let mut state = StateGuard(state);
    let process = TextProcessor::new_for_language(&config.text, None);
    let mut tick = tokio::time::interval(Duration::from_millis(h.update_interval_ms));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    (state.0)("idle");
    ready();
    loop {
        let recording = session.as_ref().is_some_and(|s| s.capture.is_some());
        let action = tokio::select! { biased;
            item=input.next(recording)=>item,
            _=tick.tick(),if session.is_some()=>Control::Tick,
            Some((id,v))=remote_rx.recv()=>Control::Remote(id,v), Some(e)=rx.recv()=>Control::Local(e),
        };
        // CLI cancel is a stamped edge. Preserve a cancel that races before the
        // signal, also check it before any release POST or delivery.
        // A start and Esc can reach the daemon out of order. Only discard
        // an older idle cancel, never one issued after this start. Avoid
        // consuming a marker in synthetic non-OS test harnesses.
        let _stamp = if matches!(action, Control::Start(true)) {
            Some(crate::daemon::start_marker_guard(session.is_none()))
        } else {
            None
        };
        if matches!(action, Control::Start(_) | Control::Cancel | Control::Quit) {
            if let Some(old) = badge.take() {
                old.abort();
            }
        }
        let action = if matches!(action, Control::Quit) {
            action
        } else if (session.is_some() || matches!(action, Control::Start(_))) && check_cancel() {
            Control::Cancel
        } else {
            action
        };
        match action {
            Control::Quit | Control::Cancel => {
                if let Some(mut s) = session.take() {
                    s.cancel().await;
                }
                (state.0)("idle");
                if matches!(action, Control::Quit) {
                    break;
                }
            }
            Control::Start(_) => {
                if recording {
                    continue;
                }
                if let Some(mut s) = session.take() {
                    s.cancel().await;
                }
                let mode = current_preview(&pref, h.preview.mode)?;
                match backends.begin(&tx, config, h, mode).await {
                    Ok(mut s) => {
                        if check_cancel() {
                            s.cancel().await;
                            (state.0)("idle");
                        } else {
                            session = Some(s);
                            (state.0)("recording");
                        }
                    }
                    Err(e) => {
                        tracing::warn!("hybrid recording not started: {e}");
                        (state.0)("idle");
                    }
                }
            }
            Control::Stop => {
                if let Some(s) = session.as_mut() {
                    if let Some(mut cap) = s.capture.take() {
                        let raw = cap.stop().await;
                        if check_cancel()
                            || !raw.as_ref().is_ok_and(|v| has_usable_audio(v))
                            || s.preview.check().await.is_err()
                        {
                            let mut s = session.take().unwrap();
                            s.cancel().await;
                            (state.0)("idle");
                            continue;
                        }
                        let all = Arc::new(raw?);
                        // A dead decoder must not leave private text on screen indefinitely.
                        // Scale with the complete capture, not a fixed 120s truncation.
                        let seconds = all.len() as u64 / 16_000;
                        let local_budget = Duration::from_secs(30 + 4 * seconds);
                        let network_budget =
                            Duration::from_millis(h.cloud.timeout_ms.min(120_000) + 500);
                        s.drain_deadline = Some(Instant::now() + local_budget.max(network_budget));
                        s.feed.release(all.clone());
                        s.preview.wait().await;
                        (state.0)("transcribing");
                        if check_cancel() || s.preview.check().await.is_err() || check_cancel() {
                            let mut s = session.take().unwrap();
                            s.cancel().await;
                            (state.0)("idle");
                            continue;
                        }
                        if h.cloud.enabled {
                            let c = h.cloud.clone();
                            let id = s.id;
                            let tx = remote_tx.clone();
                            let backend = backends.clone();
                            s.rpc = Some(tokio::spawn(async move {
                                let result = backend.finalize(all, c).await;
                                let _ = tx.send((id, result));
                            }));
                        } else {
                            s.remote = Some(None);
                        }
                    }
                }
            }
            Control::Tick => {
                if let Some(s) = session.as_mut() {
                    if (s.capture.is_some()
                        && s.start.elapsed() >= Duration::from_secs(h.max_recording_secs))
                        || s.drain_deadline
                            .is_some_and(|limit| Instant::now() >= limit)
                        || s.preview.check().await.is_err()
                    {
                        let mut s = session.take().unwrap();
                        s.cancel().await;
                        (state.0)("idle");
                        continue;
                    }
                    if s.capture.is_some() {
                        s.feed.wake();
                        s.preview.level(s.feed.level()).await;
                    }
                }
            }
            Control::Local(Event::Partial(id, text)) => {
                if let Some(s) = session
                    .as_mut()
                    .filter(|s| s.id == id && s.capture.is_some())
                {
                    if s.preview.check().await.is_err() || s.preview.partial(&text).await.is_err() {
                        let mut s = session.take().unwrap();
                        s.cancel().await;
                        (state.0)("idle");
                    }
                }
            }
            Control::Local(Event::LocalFinal(id, v)) => {
                if let Some(s) = session.as_mut().filter(|s| s.id == id) {
                    if v.is_none() && s.capture.is_some() {
                        // Failed to initialize/decode the live local stream: do not
                        // silently continue as a cloud-only audio recorder.
                        let mut s = session.take().unwrap();
                        s.cancel().await;
                        (state.0)("idle");
                    } else {
                        s.local = Some(v);
                    }
                }
            }
            Control::Remote(id, v) => {
                if let Some(s) = session.as_mut().filter(|s| s.id == id) {
                    s.remote = Some(v);
                }
            }
            Control::Ignore => {}
        }
        if let Some(s) = session.as_ref() {
            match decision(
                s.id,
                s.id,
                s.capture.is_none(),
                s.local.as_ref(),
                s.remote.as_ref(),
            ) {
                Decision::Wait => {}
                finished => {
                    // Remove before calling native COMMIT, even if its ACK is lost.
                    let mut s = session.take().unwrap();
                    if let Decision::Done(final_text) = finished {
                        let text = process.process_recording(&final_text, None, false);
                        if !text.trim().is_empty()
                            && !check_cancel()
                            && s.preview.check().await.is_ok()
                            && !check_cancel()
                        {
                            match s.preview.commit(&text).await {
                                Err(_)=>tracing::warn!("hybrid: target changed or delivery acknowledgement unavailable; not retrying"),
                                Ok(())=>{
                                    // No private transcript is shown after the native context ticket is consumed.
                                    if let Some(child)=s.preview.completion_badge(s.remote.as_ref().is_some_and(Option::is_some)).await{
                                        if let Some(old)=badge.take(){old.abort();}
                                        badge=Some(tokio::spawn(async move {let _child=child;tokio::time::sleep(Duration::from_millis(950)).await;}));
                                    }
                                }
                            }
                        }
                    }
                    s.cancel().await;
                    (state.0)("idle");
                }
            }
        }
    }
    if let Some(old) = badge {
        old.abort();
    }
    Ok(())
}
async fn begin(
    worker: &Worker,
    tx: &mpsc::UnboundedSender<Event>,
    config: &Config,
    h: &HybridConfig,
    mode: PreviewMode,
) -> Result<Session> {
    let id = Uuid::new_v4();
    let mut preview = Preview::begin(id, mode, &h.preview, &h.cloud.api_key_env).await?;
    let feed = Feed::new();
    // Await a real native stream acknowledgement before opening the microphone.
    // A missing/crashed helper cannot silently turn this into cloud-only capture.
    if worker.start(id, feed.clone(), tx.clone()).await.is_err() || preview.check().await.is_err() {
        feed.cancel();
        preview.cancel().await;
        bail!("input focus or isolated local decoder unavailable");
    }
    let mut cap = match CpalCapture::for_hybrid(&config.audio, feed.raw()) {
        Ok(cap) => cap,
        Err(e) => {
            feed.cancel();
            preview.cancel().await;
            return Err(e.into());
        }
    };
    // Drop the best-effort tap; the worker reads absolute offsets from the retained PCM.
    if let Err(e) = cap.start().await {
        feed.cancel();
        preview.cancel().await;
        return Err(e.into());
    }
    if preview.check().await.is_err() {
        feed.cancel();
        preview.cancel().await;
        let _ = cap.stop().await;
        bail!("input focus no longer available");
    }
    Ok(Session {
        id,
        feed,
        preview: Box::new(preview),
        capture: Some(Box::new(cap)),
        start: Instant::now(),
        drain_deadline: None,
        local: None,
        remote: None,
        rpc: None,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn taps_digital_silence_and_invalid_pcm_do_not_upload_or_commit() {
        assert!(!has_usable_audio(&[0.75; 32]));
        assert!(!has_usable_audio(&[0.; 3200]));
        let mut click = [0.; 3200];
        click[182] = 1.;
        assert!(!has_usable_audio(&click));
        click[1500] = 1.;
        assert!(has_usable_audio(&click));
        click[2250] = f32::NAN;
        assert!(!has_usable_audio(&click));
    }
    #[test]
    fn independent_sessions_and_whole_fallback() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let local = Some("完整本地".into());
        let ok = Some("final".into());
        let none = None;
        assert_eq!(
            decision(a, b, true, Some(&local), Some(&ok)),
            Decision::Wait
        );
        assert_eq!(
            decision(a, a, false, Some(&local), Some(&ok)),
            Decision::Wait
        );
        assert_eq!(
            decision(a, a, true, Some(&local), Some(&none)),
            Decision::Done("完整本地".into())
        );
        assert_eq!(
            decision(a, a, true, None, Some(&ok)),
            Decision::Done("final".into())
        );
    }
}

#[cfg(test)]
mod flow_tests;
