//! A single thread owns anonymous pipes to the isolated resident ASR process.
//! Consume the retained, ordered CPAL samples by absolute offset, not its lossy
//! realtime tap. stop() hands off the same full recording plus its resampler tail.
use super::child::LocalProcess;
use anyhow::{anyhow, Context, Result};
use std::path::PathBuf;
use std::sync::{
    mpsc::{sync_channel, SyncSender},
    Arc, Condvar, Mutex,
};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct Feed(Arc<FeedInner>);
struct FeedInner {
    raw: Arc<Mutex<Vec<f32>>>,
    state: Mutex<FeedState>,
    wake: Condvar,
}
enum FeedState {
    Open,
    Released(Arc<Vec<f32>>),
    Cancelled,
}
enum Read {
    Chunk(Vec<f32>),
    End,
    Cancelled,
}
impl Feed {
    pub fn new() -> Self {
        Self(Arc::new(FeedInner {
            raw: Default::default(),
            state: Mutex::new(FeedState::Open),
            wake: Condvar::new(),
        }))
    }
    pub fn raw(&self) -> Arc<Mutex<Vec<f32>>> {
        self.0.raw.clone()
    }
    pub fn wake(&self) {
        self.0.wake.notify_one();
    }
    pub fn release(&self, all: Arc<Vec<f32>>) {
        *self.0.state.lock().unwrap() = FeedState::Released(all);
        self.wake();
    }
    pub fn cancel(&self) {
        *self.0.state.lock().unwrap() = FeedState::Cancelled;
        self.wake();
    }
    fn next(&self, offset: usize) -> Read {
        let mut state = self.0.state.lock().unwrap();
        loop {
            let chunk = |s: &[f32]| {
                s.get(offset..)
                    .filter(|v| !v.is_empty())
                    .map(|v| Read::Chunk(v[..v.len().min(3200)].to_vec()))
            };
            match &*state {
                FeedState::Cancelled => return Read::Cancelled,
                FeedState::Released(all) => return chunk(all).unwrap_or(Read::End),
                FeedState::Open => {
                    if let Some(next) = chunk(&self.0.raw.lock().unwrap()) {
                        return next;
                    }
                }
            }
            (state, _) = self
                .0
                .wake
                .wait_timeout(state, Duration::from_millis(80))
                .unwrap();
        }
    }
    pub fn level(&self) -> u8 {
        let s = self.0.raw.lock().unwrap();
        let tail = &s[s.len().saturating_sub(1280)..];
        let rms = (tail.iter().map(|v| v * v).sum::<f32>() / tail.len().max(1) as f32).sqrt();
        (rms * 320.).clamp(0., 100.) as u8
    }
}
pub(super) enum Event {
    Partial(Uuid, String),
    LocalFinal(Uuid, Option<String>),
}
struct Job {
    ready: oneshot::Sender<bool>,
    id: Uuid,
    feed: Feed,
    events: mpsc::UnboundedSender<Event>,
}
pub(super) struct Worker(SyncSender<Job>);
impl Worker {
    pub async fn load(dir: PathBuf, threads: usize) -> Result<Self> {
        let (tx, rx) = sync_channel::<Job>(1);
        let (ready, loaded) = oneshot::channel();
        let work = move || {
            let load = || LocalProcess::load(&dir, threads);
            let mut model = match load() {
                Ok(model) => model,
                Err(e) => {
                    let _ = ready.send(Err(anyhow!("isolated local decoder or online model unavailable ({e}); run: voxtype hybrid-model install (package: voxtype-hybrid hybrid-model install)")));
                    return;
                }
            };
            if ready.send(Ok(())).is_err() {
                return;
            }
            for job in rx {
                let Job {
                    ready,
                    id,
                    feed,
                    events,
                } = job;
                let outcome = match model.begin() {
                    Err(_) => {
                        let _ = ready.send(false);
                        Err(anyhow!("local worker unavailable"))
                    }
                    Ok(()) if ready.send(true).is_err() => model.cancel().map(|()| None),
                    Ok(()) => decode_job(&mut model, &feed, id, &events),
                };
                let broken = outcome.is_err();
                let _ = events.send(Event::LocalFinal(id, outcome.unwrap_or(None)));
                if broken {
                    // No automatic audio replay. Kill the failed child before one
                    // fresh model load for future, independently started sessions.
                    drop(model);
                    match load() {
                        Ok(next) => model = next,
                        Err(_) => break,
                    }
                }
            }
        };
        std::thread::Builder::new()
            .name("voxtype-zipformer".into())
            .spawn(work)?;
        loaded.await.context("local worker exited")??;
        Ok(Self(tx))
    }
    pub async fn start(
        &self,
        id: Uuid,
        feed: Feed,
        events: mpsc::UnboundedSender<Event>,
    ) -> Result<()> {
        let (ready, ack) = oneshot::channel();
        self.0
            .try_send(Job {
                ready,
                id,
                feed,
                events,
            })
            .map_err(|_| anyhow!("local worker is unavailable"))?;
        anyhow::ensure!(
            tokio::time::timeout(Duration::from_secs(4), ack)
                .await
                .context("local stream setup timeout")??,
            "local stream not ready"
        );
        Ok(())
    }
}
fn decode_job(
    model: &mut LocalProcess,
    feed: &Feed,
    id: Uuid,
    events: &mpsc::UnboundedSender<Event>,
) -> Result<Option<String>> {
    let mut offset = 0;
    loop {
        match feed.next(offset) {
            Read::Chunk(v) => {
                offset += v.len();
                if let Some(preview) = model.accept(&v)? {
                    let _ = events.send(Event::Partial(id, preview));
                }
            }
            Read::End => return Ok(Some(model.finish()?)),
            Read::Cancelled => {
                model.cancel()?;
                return Ok(None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retained_buffer_includes_flush_exactly_once() {
        let f = Feed::new();
        f.raw().lock().unwrap().extend([1., 2., 3.]);
        assert!(matches!(f.next(0),Read::Chunk(x) if x==[1.,2.,3.]));
        let mut raw = std::mem::take(&mut *f.raw().lock().unwrap());
        raw.extend([4., 5.]);
        f.release(Arc::new(raw));
        assert!(matches!(f.next(3),Read::Chunk(x) if x==[4.,5.]));
        assert!(matches!(f.next(5), Read::End));
        f.cancel();
        assert!(matches!(f.next(0), Read::Cancelled));
    }
}
