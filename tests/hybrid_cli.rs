//! Black-box CLI acceptance. Runs with no inherited desktop, key, model, or
//! user configuration. These tests never open audio devices or make requests.
#![cfg(all(target_os = "linux", feature = "hybrid-asr"))]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Output, Stdio},
    time::{Duration, Instant},
};
use tempfile::TempDir;

struct Fixture {
    home: TempDir,
    config: PathBuf,
}
impl Fixture {
    fn new(source: &str) -> Self {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("chosen.toml");
        for dir in ["config/voxtype", "data", "state", "cache", "runtime"] {
            fs::create_dir_all(home.path().join(dir)).unwrap();
        }
        fs::set_permissions(
            home.path().join("runtime"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        fs::write(&config, source).unwrap();
        Self { home, config }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_voxtype"));
        cmd.env_clear()
            .env("HOME", self.home.path())
            .env("XDG_CONFIG_HOME", self.home.path().join("config"))
            .env("XDG_CACHE_HOME", self.home.path().join("cache"))
            .env("XDG_STATE_HOME", self.home.path().join("state"))
            .env("XDG_RUNTIME_DIR", self.home.path().join("runtime"))
            .env("XDG_DATA_HOME", self.home.path().join("data"))
            .env("RUST_LOG", "off")
            .stdin(Stdio::null())
            .arg("--config")
            .arg(&self.config)
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }
    fn stdout(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }
}

#[test]
fn preview_mode_persists_for_fresh_process_without_editing_legacy_config() {
    let old = "# existing legacy settings\nengine = \"whisper\"\n[whisper]\nmodel = \"base.en\"\n";
    let f = Fixture::new(old);
    let default = f.home.path().join("config/voxtype/config.toml");
    fs::write(&default, old).unwrap();

    for mode in ["none", "overlay", "fcitx5", "auto"] {
        f.stdout(&["preview", "set", mode]);
        assert_eq!(f.stdout(&["preview", "status"]).trim(), mode);
    }
    let preference = f.home.path().join("chosen.toml.preview-mode");
    assert_eq!(fs::read_to_string(&preference).unwrap().trim(), "auto");
    assert!(!f
        .home
        .path()
        .join("config/voxtype/config.toml.preview-mode")
        .exists());

    f.stdout(&["preview", "set", "fcitx5"]);
    f.stdout(&["preview", "toggle"]);
    assert_eq!(f.stdout(&["preview", "status"]).trim(), "overlay");

    let source = fs::read_to_string(&f.config).unwrap();
    assert_eq!(
        source, old,
        "preview preference must not rewrite config TOML"
    );
    let table = source.parse::<toml::Table>().unwrap();
    assert_eq!(table["engine"].as_str(), Some("whisper"));
    assert_eq!(table["whisper"]["model"].as_str(), Some("base.en"));
    assert_eq!(fs::read_to_string(default).unwrap(), old);

    assert!(!f.run(&["preview", "set", "incorrect"]).status.success());
    assert_eq!(fs::read_to_string(&f.config).unwrap(), source);
}

#[test]
fn model_listing_is_read_only_and_reports_online_bilingual_model() {
    let old = "[hybrid]\nmodel_dir = \"/nonexistent/voxtype-test-models\"\n";
    let f = Fixture::new(old);
    let stdout = f.stdout(&["hybrid-model", "list"]);
    assert!(stdout.contains("zipformer-zh-en-int8"));
    assert!(stdout.contains("/nonexistent/voxtype-test-models"));
    assert_eq!(fs::read_to_string(&f.config).unwrap(), old);
    assert!(!f.home.path().join("data/voxtype/models").exists());
}

#[test]
fn malformed_hybrid_config_cannot_silently_fall_back_to_legacy() {
    let old = "engine = \"whisper\"\n[hybrid]\nenabled = \"yes\"\n";
    let f = Fixture::new(old);
    assert!(!f.run(&["preview", "status"]).status.success());
    assert_eq!(fs::read_to_string(&f.config).unwrap(), old);
}

#[test]
fn daemon_rejects_missing_local_model_at_startup() {
    let old = "engine = \"whisper\"\n[hybrid]\nenabled = true\n";
    let f = Fixture::new(old);
    let mut child = f
        .command(&["daemon"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let end = Instant::now() + Duration::from_secs(12);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            panic!("hybrid daemon did not fail closed on missing model");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("voxtype hybrid-model install"), "{stderr}");
    assert_eq!(fs::read_to_string(&f.config).unwrap(), old);
}

#[test]
fn side_by_side_name_defaults_to_separate_config_and_never_controls_stock() {
    use std::os::unix::process::CommandExt;
    let f = Fixture::new("");
    let main = f.home.path().join("config/voxtype/config.toml");
    fs::write(&main, "# preserved\nengine='whisper'\n").unwrap();
    let legacy = &fs::read(&main).unwrap();
    let command = |args: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_voxtype"));
        c.arg0("voxtype-hybrid")
            .env_clear()
            .env("HOME", f.home.path())
            .env("XDG_CONFIG_HOME", f.home.path().join("config"))
            .env("XDG_RUNTIME_DIR", f.home.path().join("runtime"))
            .env("XDG_DATA_HOME", f.home.path().join("data"))
            .env("XDG_STATE_HOME", f.home.path().join("state"))
            .env("XDG_CACHE_HOME", f.home.path().join("cache"))
            .args(args)
            .output()
            .unwrap()
    };
    assert!(command(&["preview", "set", "none"]).status.success());
    assert_eq!(
        fs::read_to_string(
            f.home
                .path()
                .join("config/voxtype/hybrid.toml.preview-mode")
        )
        .unwrap(),
        "none\n"
    );
    assert!(!f
        .home
        .path()
        .join("config/voxtype/config.toml.preview-mode")
        .exists());
    assert_eq!(&fs::read(&main).unwrap(), legacy);
    let daemon = command(&["daemon"]);
    assert!(!daemon.status.success());
    assert!(String::from_utf8_lossy(&daemon.stderr).contains("No legacy daemon"));
    let run = f.home.path().join("runtime/voxtype");
    fs::create_dir_all(&run).unwrap();
    fs::write(run.join("voxtype.lock"), std::process::id().to_string()).unwrap();
    // cancel uses a temp-file edge, never sends a signal, even if the guard regresses.
    let cancel = command(&["record", "cancel"]);
    assert!(!cancel.status.success());
    assert!(String::from_utf8_lossy(&cancel.stderr).contains("not a ready Hybrid daemon"));
    assert!(!run.join("cancel").exists());
}
