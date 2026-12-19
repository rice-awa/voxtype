//! Exercise the production drive loop with synthetic PCM and an isolated mock surface.
use super::*;
use crate::error::AudioError;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use tokio::sync::Mutex;

struct Commands(mpsc::UnboundedReceiver<Control>);
#[async_trait::async_trait]
impl Inputs for Commands {
    async fn next(&mut self, _: bool) -> Control {
        self.0.recv().await.unwrap_or(Control::Quit)
    }
}
fn raw() -> Vec<f32> {
    let mut pcm = vec![0.0; 3200];
    for (i, x) in pcm[640..2240].iter_mut().enumerate() {
        *x = 0.25 * (i as f32 * 0.12).sin();
    }
    pcm
}
#[derive(Default)]
struct Counts {
    starts: AtomicUsize,
    stops: AtomicUsize,
    focused: AtomicBool,
    lost_ack: AtomicBool,
    uploads: std::sync::Mutex<Vec<Vec<f32>>>,
    commits: std::sync::Mutex<Vec<String>>,
    partials: std::sync::Mutex<Vec<String>>,
}
struct Mic(Arc<Counts>);
#[async_trait::async_trait]
impl AudioCapture for Mic {
    async fn start(&mut self) -> Result<mpsc::Receiver<Vec<f32>>, AudioError> {
        self.0.starts.fetch_add(1, SeqCst);
        Ok(mpsc::channel(1).1)
    }
    async fn stop(&mut self) -> Result<Vec<f32>, AudioError> {
        self.0.stops.fetch_add(1, SeqCst);
        Ok(raw())
    }
    async fn get_samples(&mut self) -> Vec<f32> {
        unreachable!("hybrid must use the original retained raw PCM")
    }
}
struct Screen(Arc<Counts>);
#[async_trait::async_trait]
impl Surface for Screen {
    async fn check(&mut self) -> Result<()> {
        ensure!(self.0.focused.load(SeqCst), "synthetic context lost");
        Ok(())
    }
    async fn partial(&mut self, text: &str) -> Result<()> {
        self.check().await?;
        self.0.partials.lock().unwrap().push(text.into());
        Ok(())
    }
    async fn level(&mut self, _: u8) {}
    async fn wait(&mut self) {}
    async fn commit(&mut self, text: &str) -> Result<()> {
        self.check().await?;
        self.0.commits.lock().unwrap().push(text.into());
        ensure!(
            !self.0.lost_ack.load(SeqCst),
            "synthetic lost acknowledgement"
        );
        Ok(())
    }
    async fn cancel(&mut self) {}
}
struct Rig {
    counts: Arc<Counts>,
    ids: mpsc::UnboundedSender<(Uuid, mpsc::UnboundedSender<Event>)>,
    upload_notice: mpsc::UnboundedSender<()>,
    replies: Mutex<mpsc::UnboundedReceiver<Option<String>>>,
}
#[async_trait::async_trait]
impl Backends for Rig {
    async fn begin(
        &self,
        events: &mpsc::UnboundedSender<Event>,
        _: &Config,
        _: &HybridConfig,
        _: PreviewMode,
    ) -> Result<Session> {
        let id = Uuid::new_v4();
        let mut cap = Mic(self.counts.clone());
        drop(cap.start().await?);
        self.ids.send((id, events.clone())).unwrap();
        Ok(Session {
            id,
            feed: Feed::new(),
            preview: Box::new(Screen(self.counts.clone())),
            capture: Some(Box::new(cap)),
            start: Instant::now(),
            drain_deadline: None,
            local: None,
            remote: None,
            rpc: None,
        })
    }
    async fn finalize(&self, pcm: Arc<Vec<f32>>, _: HybridCloudConfig) -> Option<String> {
        self.counts.uploads.lock().unwrap().push((*pcm).clone());
        self.upload_notice.send(()).unwrap();
        self.replies.lock().await.recv().await.flatten()
    }
}

async fn until(rx: &mut mpsc::UnboundedReceiver<String>, wanted: &str) {
    while rx.recv().await.as_deref().expect("driver ended") != wanted {}
}

#[tokio::test]
async fn real_loop_cancels_and_rejects_stale_finals_before_single_raw_fallback() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let counts = Arc::new(Counts::default());
        counts.focused.store(true, SeqCst);
        let (cmd, inputs) = mpsc::unbounded_channel();
        let (ids, mut events) = mpsc::unbounded_channel();
        let (upload_notice, mut upload) = mpsc::unbounded_channel();
        let (reply, replies) = mpsc::unbounded_channel();
        let (state, mut changes) = mpsc::unbounded_channel();
        let backend = Arc::new(Rig {
            counts: counts.clone(),
            ids,
            upload_notice,
            replies: Mutex::new(replies),
        });
        let mut config = Config::default();
        let h = config.hybrid.insert(HybridConfig {
            enabled: true,
            ..Default::default()
        });
        h.cloud.enabled = true;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("voxtype.toml");

        let driver = drive(
            &config,
            Some(&path),
            |s| {
                let _ = state.send(s.to_string());
            },
            || {},
            || false,
            Commands(inputs),
            backend,
        );
        let script = async {
            until(&mut changes, "idle").await;
            cmd.send(Control::Start(false)).unwrap();
            let (first, _) = events.recv().await.unwrap();
            until(&mut changes, "recording").await;
            cmd.send(Control::Start(false)).unwrap(); // repeat while pressed
            cmd.send(Control::Cancel).unwrap();
            until(&mut changes, "idle").await;
            assert!(counts.uploads.lock().unwrap().is_empty());
            assert_eq!(counts.starts.load(SeqCst), 1);
            // A broken local decoder never silently changes this recording
            // into a remote-only one.
            cmd.send(Control::Start(false)).unwrap();
            let (broken, broken_tx) = events.recv().await.unwrap();
            until(&mut changes, "recording").await;
            broken_tx.send(Event::LocalFinal(broken, None)).unwrap();
            until(&mut changes, "idle").await;
            assert!(counts.uploads.lock().unwrap().is_empty());

            cmd.send(Control::Start(false)).unwrap();
            let (waiting, _) = events.recv().await.unwrap();
            until(&mut changes, "recording").await;
            cmd.send(Control::Stop).unwrap();
            upload.recv().await.unwrap();
            cmd.send(Control::Cancel).unwrap();
            until(&mut changes, "idle").await;
            cmd.send(Control::Remote(waiting, Some("late network".into())))
                .unwrap();
            assert!(counts.commits.lock().unwrap().is_empty());

            cmd.send(Control::Start(false)).unwrap();
            let (lost_target, _) = events.recv().await.unwrap();
            until(&mut changes, "recording").await;
            cmd.send(Control::Stop).unwrap();
            upload.recv().await.unwrap();
            counts.focused.store(false, SeqCst);
            cmd.send(Control::Remote(lost_target, Some("wrong window".into())))
                .unwrap();
            until(&mut changes, "idle").await;
            assert!(counts.commits.lock().unwrap().is_empty());
            counts.focused.store(true, SeqCst);

            cmd.send(Control::Start(false)).unwrap();
            let (live, local) = events.recv().await.unwrap();
            until(&mut changes, "recording").await;
            cmd.send(Control::Local(Event::Partial(live, "中文".into())))
                .unwrap();
            cmd.send(Control::Stop).unwrap();
            upload.recv().await.unwrap();
            cmd.send(Control::Remote(first, Some("old session".into())))
                .unwrap();
            cmd.send(Control::Local(Event::LocalFinal(
                first,
                Some("stale".into()),
            )))
            .unwrap();
            counts.lost_ack.store(true, SeqCst);
            local
                .send(Event::LocalFinal(live, Some("中文 test".into())))
                .unwrap();
            reply.send(None).unwrap(); // the real remote task receives the mock service failure
            until(&mut changes, "idle").await;
            cmd.send(Control::Remote(live, Some("duplicate".into())))
                .unwrap();
            cmd.send(Control::Quit).unwrap();
        };
        let (result, ()) = tokio::join!(driver, script);
        result.unwrap();
        assert_eq!(*counts.uploads.lock().unwrap(), vec![raw(); 3]);
        assert_eq!(counts.starts.load(SeqCst), 5);
        assert_eq!(counts.stops.load(SeqCst), 5);
        assert_eq!(*counts.partials.lock().unwrap(), vec!["中文"]);
        assert_eq!(*counts.commits.lock().unwrap(), vec!["中文 test"]);
    })
    .await
    .expect("drive loop or test script stalled");
}
