//! Per-instance operations used by the desktop in standalone mode and by SCM.
use crate::{
    client_process::ClientProcess,
    config::{self, ConfigMeta},
    ipc, service, storage,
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
        return local(&config::find(name)?, action);
    }
    match service::read_status() {
        service::PreCheckResult::Running => {
            ensure!(!service::path_changed()?, "服务使用其他程序路径，请先修复");
            ipc::request(name, action)
        }
        service::PreCheckResult::NotRegistered
        | service::PreCheckResult::StoppedUnverified
        | service::PreCheckResult::Manual
        | service::PreCheckResult::Stopped => local(&config::find(name)?, action),
        _ => anyhow::bail!("服务状态不确定，请稍后重试"),
    }
}
fn local(meta: &ConfigMeta, action: Action) -> Result<Option<ClientProcess>> {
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
    if let Some(p) = ClientProcess::lookup(meta)? {
        if action == Action::Start {
            return Ok(Some(p));
        }
        p.stop()?;
    }
    if action == Action::Stop {
        return Ok(None);
    }
    Ok(Some(ClientProcess::start(meta)?))
}

const BACKOFF: [u64; 5] = [3, 5, 10, 30, 60];
#[derive(Default)]
struct Watch {
    failures: usize,
    due: Option<Instant>,
    started: Option<Instant>,
}
impl Watch {
    fn fail(&mut self) -> Option<u64> {
        let delay = BACKOFF.get(self.failures).copied();
        self.failures += 1;
        self.started = None;
        self.due = delay.map(|d| Instant::now() + Duration::from_secs(d));
        delay
    }
}
#[derive(Default)]
pub struct Supervisor {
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
        for meta in config::get_auto_start_configs()? {
            status(&meta.name, "");
            if guard {
                self.watched.insert(meta.name, Watch::default());
            } else if let Err(e) = local(&meta, Action::Start) {
                log::error!("{} 启动失败：{e:#}", meta.name);
            }
        }
        self.tick();
        Ok(())
    }
    pub fn apply(&mut self, name: &str, action: Action) -> Result<Option<ClientProcess>> {
        let meta = config::find(name)?;
        ensure!(meta.name == name, "配置不存在");
        if action == Action::Inspect {
            return ClientProcess::lookup(&meta);
        }
        let result = local(&meta, action)?;
        status(name, "");
        if action == Action::Stop || !meta.auto_start {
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
        let Ok(configs) = config::get_auto_start_configs() else {
            return;
        };
        self.watched.retain(|name, w| {
            let Some(meta) = configs.iter().find(|m| m.name == *name) else {
                status(name, "");
                return false;
            };
            if w.failures > BACKOFF.len() || w.due.is_some_and(|t| Instant::now() < t) {
                return true;
            }
            let current = ClientProcess::lookup(meta);
            if matches!(current, Ok(Some(_))) {
                if w.started.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(120)
                {
                    w.failures = 0;
                }
                w.due = None;
                return true;
            }
            if w.started.is_none() {
                match local(meta, Action::Start) {
                    Ok(_) => {
                        w.started = Some(Instant::now());
                        w.due = None;
                        status(name, "");
                        return true;
                    }
                    Err(e) => log::error!("[{name}] 守护启动失败：{e:#}"),
                }
            }
            let message = match w.fail() {
                Some(seconds) => format!("{seconds} 秒后重试"),
                None => "已暂停重试".into(),
            };
            log::warn!("[{name}] {message}");
            status(name, &message);
            true
        });
    }
}

#[test]
fn capped_retries() {
    let mut w = Watch::default();
    for t in BACKOFF {
        assert_eq!(w.fail(), Some(t))
    }
    assert_eq!(w.fail(), None);
}

pub fn observed(meta: &ConfigMeta) -> Result<Option<ClientProcess>> {
    match ClientProcess::lookup(meta) {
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
