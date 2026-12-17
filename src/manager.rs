//! Per-instance operations used by the desktop in standalone mode and by SCM.
use crate::{
    client_process::ClientProcess,
    config::{self, ConfigMeta},
    ipc,
    process_snapshot::ProcessSnapshot,
    service, storage,
};
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Start,
    Stop,
    Restart,
    Inspect,
}
impl Action {
    pub fn label(self) -> &'static str {
        match self {
            Self::Start => "启动",
            Self::Stop => "停止",
            Self::Restart => "重启",
            Self::Inspect => "查询",
        }
    }
}

pub fn dispatch(name: &str, action: Action) -> Result<Option<ClientProcess>> {
    storage::valid(name)?;
    #[cfg(test)]
    if config::TEST_HOME.with_borrow(|r| r.is_some()) {
        return local(&config::find(name)?, action, Caller::Desktop);
    }
    match service::read_status() {
        service::PreCheckResult::Running => {
            ensure!(!service::path_changed()?, "服务使用其他程序路径，请先修复");
            ipc::request(name, action)
        }
        service::PreCheckResult::NotRegistered
        | service::PreCheckResult::DelayedStopped
        | service::PreCheckResult::StoppedUnverified
        | service::PreCheckResult::Manual
        | service::PreCheckResult::Stopped => {
            let result = local(&config::find(name)?, action, Caller::Desktop)?;
            if action != Action::Inspect {
                status(name, "");
            }
            Ok(result)
        }
        _ => anyhow::bail!("服务状态不确定，请稍后重试"),
    }
}

enum Caller {
    Desktop,
    Service,
}

fn local(meta: &ConfigMeta, action: Action, caller: Caller) -> Result<Option<ClientProcess>> {
    if action == Action::Inspect {
        return ClientProcess::lookup(meta);
    }
    let dir = config::conf_dir()?.join("runtime");
    fs::create_dir_all(&dir)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!("{}.lock", meta.name)))?;
    lock.try_lock()
        .map_err(|_| anyhow::anyhow!("该实例正在处理其他操作"))?;
    let current = match caller {
        Caller::Desktop => ClientProcess::observe(meta, &mut ProcessSnapshot::default())?,
        Caller::Service => ClientProcess::lookup(meta)?,
    };
    if let Some(p) = current {
        if action == Action::Start {
            return Ok(Some(p));
        }
        // Keep the per-instance lock across the consent prompt and any restart.
        match caller {
            Caller::Desktop => p.stop_from_desktop(&meta.name)?,
            Caller::Service => p.stop()?,
        }
    }
    if action == Action::Stop {
        return Ok(None);
    }
    Ok(Some(ClientProcess::start(meta)?))
}

// A successful CreateProcess does not mean the first login succeeded. During
// boot, keep each instance under observation through the initial dial timeout.
pub const BOOT_FAILED: &str = "自启失败";
const STARTUP_GRACE: Duration = Duration::from_secs(30);
const BACKOFF: [u64; 5] = [3, 5, 10, 30, 60];
#[derive(Default)]
struct Watch {
    failures: usize,
    due: Option<Instant>,
    started: Option<Instant>,
}
impl Watch {
    fn fail(&mut self, now: Instant) -> Option<u64> {
        let delay = BACKOFF.get(self.failures).copied();
        self.failures += 1;
        self.started = None;
        self.due = delay.map(|d| now + Duration::from_secs(d));
        delay
    }
}
#[derive(Default)]
pub struct Supervisor {
    guard: bool,
    watched: HashMap<String, Watch>,
}
fn state_path(name: &str) -> Result<std::path::PathBuf> {
    storage::valid(name)?;
    Ok(config::conf_dir()?
        .join("runtime")
        .join(format!("{name}.retry")))
}
fn status(name: &str, s: &str) {
    if let Ok(p) = state_path(name) {
        if s.is_empty() {
            let _ = fs::remove_file(p);
        } else {
            let _ = storage::write(&p, s);
        }
    }
}
pub fn failure(name: &str) -> Option<String> {
    fs::read_to_string(state_path(name).ok()?).ok()
}
impl Supervisor {
    pub fn boot(&mut self, guard: bool) -> Result<()> {
        let configs = config::get_auto_start_configs()?;
        log::info!(
            "执行开机自启，共 {} 个实例，进程守护：{guard}",
            configs.len()
        );
        self.guard = guard;
        self.watched.clear();
        for meta in &configs {
            status(&meta.name, "");
            self.watched.insert(meta.name.clone(), Watch::default());
        }
        self.reconcile(&configs, Instant::now());
        Ok(())
    }

    pub fn needs_tick(&self) -> bool {
        self.guard || !self.watched.is_empty()
    }

    pub fn apply(&mut self, name: &str, action: Action) -> Result<Option<ClientProcess>> {
        let meta = config::find(name)?;
        ensure!(meta.name == name, "配置不存在");
        if action == Action::Inspect {
            return ClientProcess::lookup(&meta);
        }
        let result = local(&meta, action, Caller::Service)?;
        status(name, "");
        if !self.guard || action == Action::Stop || !meta.auto_start {
            self.watched.remove(name);
        } else {
            self.watched.insert(
                name.into(),
                Watch {
                    started: Some(Instant::now()),
                    ..Default::default()
                },
            );
        }
        Ok(result)
    }
    pub fn tick(&mut self) {
        match config::get_auto_start_configs() {
            Ok(configs) => self.reconcile(&configs, Instant::now()),
            Err(e) => {
                log::error!("无法读取自启配置：{e:#}");
                if !self.guard {
                    self.watched.clear();
                }
            }
        }
    }

    fn reconcile(&mut self, configs: &[ConfigMeta], now: Instant) {
        self.watched.retain(|name, w| {
            let Some(meta) = configs.iter().find(|m| m.name == *name) else {
                status(name, "");
                return false;
            };
            if w.due.is_some_and(|t| now < t) {
                return true;
            }
            if let Some(started) = w.started {
                match ClientProcess::lookup(meta) {
                    Ok(Some(_)) => {
                        let elapsed = now.saturating_duration_since(started);
                        if !self.guard && elapsed >= STARTUP_GRACE {
                            log::info!("[{name}] 已通过自启存活检查");
                            return false;
                        }
                        if elapsed >= Duration::from_secs(120) {
                            w.failures = 0;
                        }
                        return true;
                    }
                    Ok(None) => log::warn!("[{name}] 客户端提前退出，请查看实例日志"),
                    Err(e) => log::warn!("[{name}] 无法检查客户端进程：{e:#}"),
                }
            } else {
                // The instance lock and identity check in local prevent duplicate starts.
                match local(meta, Action::Start, Caller::Service) {
                    Ok(_) => {
                        w.started = Some(now);
                        w.due = None;
                        status(name, "");
                        return true;
                    }
                    Err(e) => log::error!("[{name}] 自启失败：{e:#}"),
                }
            }
            let message = match w.fail(now) {
                Some(seconds) => format!("{seconds} 秒后重试"),
                None if self.guard => "已暂停重试".into(),
                None => BOOT_FAILED.into(),
            };
            log::warn!("[{name}] {message}");
            status(name, &message);
            w.due.is_some()
        });
    }
}

#[test]
fn capped_retries() {
    let mut w = Watch::default();
    for t in BACKOFF {
        assert_eq!(w.fail(Instant::now()), Some(t))
    }
    assert_eq!(w.fail(Instant::now()), None);
}

pub fn observed(meta: &ConfigMeta) -> Result<Option<ClientProcess>> {
    observed_in(meta, &mut ProcessSnapshot::default())
}

pub fn observed_in(
    meta: &ConfigMeta,
    snapshot: &mut ProcessSnapshot,
) -> Result<Option<ClientProcess>> {
    match ClientProcess::observe(meta, snapshot) {
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::PermissionDenied)
                && service::read_status() == service::PreCheckResult::Running =>
        {
            ipc::request(&meta.name, Action::Inspect)
        }
        other => other,
    }
}

#[cfg(test)]
pub(crate) fn build_fixture(
    src: &std::path::Path,
    exe: &std::path::Path,
    version: Option<&str>,
) -> Result<()> {
    let mut compiler = std::process::Command::new("rustc");
    compiler
        .current_dir(src.parent().unwrap())
        .arg(src)
        .arg("-o")
        .arg(exe);
    if let Some(version) = version {
        compiler.env("MOCK_VERSION", version);
    }
    let mut output = compiler.output()?;
    // Windows occasionally fails to initialize rustc itself. Never retry a compiler diagnostic.
    for _ in 0..2 {
        if output.status.code() != Some(windows_sys::Win32::Foundation::STATUS_DLL_INIT_FAILED) {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
        output = compiler.output()?;
    }
    ensure!(
        output.status.success(),
        "fixture build failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[cfg(test)]
mod startup_tests {
    use super::*;
    use crate::config::Client;

    // Keep the tests completely separate from installed clients, SCM and the network.
    struct Home(tempfile::TempDir);
    impl Home {
        fn new() -> Result<Self> {
            let home = Self(tempfile::tempdir()?);
            config::TEST_HOME.with_borrow_mut(|r| *r = Some(home.0.path().into()));
            fs::create_dir_all(config::bin_dir()?)?;
            Ok(home)
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = dispatch("boot", Action::Stop);
            config::TEST_HOME.with_borrow_mut(|r| *r = None);
        }
    }

    #[test]
    fn one_shot_retries_early_exit_and_leaves_recovered_client_running() -> Result<()> {
        let home = Home::new()?;
        let fixture = home.0.path().join("boot.rs");
        fs::write(
            &fixture,
            r#"fn main() {
            if !std::path::Path::new("online").exists() {
                std::thread::sleep(std::time::Duration::from_millis(150));
                std::process::exit(1);
            }
            std::thread::sleep(std::time::Duration::from_secs(45));
        }"#,
        )?;
        build_fixture(&fixture, &Client::Frpc.executable()?, None)?;
        let mut service = Supervisor::default();
        service.boot(false)?;
        assert!(!service.needs_tick());
        // A configuration added after registration must be discovered on the next boot.
        config::save_config("boot", config::FRPC_TEMPLATE, true)?;
        service.boot(false)?;
        assert!(service.needs_tick());
        let configs = config::get_auto_start_configs()?;
        let limit = Instant::now() + Duration::from_secs(5);
        // Poll via the real supervisor. A separate inspection can race the child's exit.
        while failure("boot").is_none() {
            ensure!(Instant::now() < limit, "fixture did not exit");
            std::thread::sleep(Duration::from_millis(20));
            service.tick();
        }
        assert_eq!(failure("boot").as_deref(), Some("3 秒后重试"));
        fs::write(config::conf_dir()?.join("online"), "")?;
        let due = service.watched["boot"].due.unwrap();
        service.reconcile(&configs, due - Duration::from_millis(1));
        assert!(dispatch("boot", Action::Inspect)?.is_none());
        service.reconcile(&configs, due);
        let recovered = dispatch("boot", Action::Inspect)?.expect("client was not retried");
        assert!(failure("boot").is_none());
        service.reconcile(&configs, due + STARTUP_GRACE);
        assert!(!service.needs_tick());
        assert_eq!(dispatch("boot", Action::Inspect)?, Some(recovered));
        Ok(())
    }

    #[test]
    fn one_shot_stops_on_cancel_or_exhaustion() -> Result<()> {
        let _home = Home::new()?;
        // An absent executable makes every attempt fail.
        config::save_config("boot", config::RATHOLE_TEMPLATE, true)?;
        let configs = config::get_auto_start_configs()?;
        let mut service = Supervisor::default();
        service.boot(false)?;
        assert!(service.needs_tick());
        service.apply("boot", Action::Stop)?;
        assert!(!service.needs_tick());
        assert!(failure("boot").is_none());
        service.boot(false)?;
        for _ in BACKOFF {
            let due = service.watched["boot"].due.unwrap();
            service.reconcile(&configs, due);
        }
        assert!(!service.needs_tick());
        assert_eq!(failure("boot").as_deref(), Some(BOOT_FAILED));
        Ok(())
    }
}
