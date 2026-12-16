//! 版本列表和确认流程。下载阶段不打断正在运行的客户端。
use crate::{
    app::AppView,
    config::{self, Client},
    download::{self, Package},
    message::MessageLevel,
    versions,
};
use gpui::{
    component::{dialog::DialogButtonProps, select::SelectState, IndexPath, WindowExt},
    prelude::*,
    Entity, SharedString, Window,
};
use semver::Version;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

pub struct Catalog {
    pub select: Entity<SelectState<Vec<SharedString>>>,
    packages: Vec<Package>,
}

#[derive(Default)]
pub struct Updates {
    pub versions: HashMap<Client, String>,
    pub catalogs: HashMap<Client, Catalog>,
    pub checking: Option<Client>,
    pub downloading: Option<Client>,
    pub percent: u64,
    pub speed: u64,
    pub cancel: Arc<std::sync::atomic::AtomicBool>,
    pub installing: bool,
    pub queue: Vec<Package>,
    pub next_check: Option<std::time::Instant>,
}

fn current(client: Client) -> (String, Option<Version>) {
    match download::installed(client) {
        Ok(Some(v)) => (format!("v{v}"), Some(v)),
        Ok(None) => ("未安装".into(), None),
        Err(_) => ("版本未知".into(), None),
    }
}

impl AppView {
    pub fn detect_versions(&mut self, cx: &mut Context<Self>) {
        for client in [Client::Frpc, Client::Rathole] {
            let task = cx.background_spawn(async move { current(client).0 });
            cx.spawn(async move |this, cx| {
                let version = task.await;
                this.update(cx, |view, cx| {
                    view.updates.versions.insert(client, version);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    pub fn check_versions(&mut self, client: Client, window: &mut Window, cx: &mut Context<Self>) {
        self.updates.checking = Some(client);
        cx.notify();
        let handle = window.window_handle();
        let task = cx.background_spawn(async move { (current(client), download::catalog(client)) });
        cx.spawn(async move |this, cx| {
            let ((label, installed), result) = task.await;
            let _ = cx.update_window(handle, |_, window, cx| {
                this.update(cx, |view, cx| {
                    view.updates.checking = None;
                    view.updates.versions.insert(client, label);
                    cx.notify();
                    let packages = match result {
                        Ok(list) => list,
                        Err(e) => {
                            return view.set_status_message(
                                format!("版本获取失败：{e}"),
                                MessageLevel::Error,
                                cx,
                            )
                        }
                    };
                    let latest = packages[0].clone();
                    let labels: Vec<SharedString> = packages
                        .iter()
                        .map(|p| format!("v{}", p.version).into())
                        .collect();
                    let select = cx.new(|cx| {
                        SelectState::new(labels, Some(IndexPath::default().row(0)), window, cx)
                    });
                    view.updates
                        .catalogs
                        .insert(client, Catalog { select, packages });
                    if let Some(v) = installed {
                        if latest.version > v {
                            view.confirm_package(latest, window, cx);
                        } else {
                            view.set_status_message(
                                "没有更新的稳定版本，可选择其他版本".into(),
                                MessageLevel::Success,
                                cx,
                            );
                        }
                    }
                })
                .ok();
            });
        })
        .detach();
    }

    pub fn cache_selected(&mut self, client: Client, cx: &mut Context<Self>) {
        if let Some(pkg) = self
            .updates
            .catalogs
            .get(&client)
            .and_then(|list| {
                list.select
                    .read(cx)
                    .selected_index(cx)
                    .and_then(|i| list.packages.get(i.row))
            })
            .cloned()
        {
            self.download_package(pkg, true, cx);
        }
    }
    pub fn install_selected(
        &mut self,
        client: Client,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(catalog) = self.updates.catalogs.get(&client) else {
            return;
        };
        let Some(index) = catalog.select.read(cx).selected_index(cx) else {
            return;
        };
        if let Some(pkg) = catalog.packages.get(index.row) {
            self.confirm_package(pkg.clone(), window, cx);
        }
    }

    fn confirm_package(&mut self, pkg: Package, window: &mut Window, cx: &mut Context<Self>) {
        let current = &self.updates.versions[&pkg.client];
        let target = format!("v{}", pkg.version);
        if current == &target {
            self.set_status_message("当前已安装该版本".into(), MessageLevel::Success, cx);
            return;
        }
        let name = pkg.client.label();
        let action = match Version::parse(current.trim_start_matches('v')) {
            Ok(old) if old > pkg.version => "降级",
            Ok(_) => "更新",
            Err(_) => "安装",
        };
        let title = format!("确认{action} {name} 到 {target}？");
        let description = format!(
            "当前版本为 {current}。未固定版本的 {name} 配置将使用 {target}。下载后会短暂停止并恢复运行中的 {name} 实例。请确认配置与目标版本兼容。"
        );
        let description = format!("{description}\n\n{}\n{}", pkg.notes, pkg.url);
        let entity = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let pkg = pkg.clone();
            alert
                .title(title.clone())
                .description(description.clone())
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(format!("确认{action}"))
                        .cancel_text("取消")
                        .show_cancel(true),
                )
                .on_ok(move |_, _, cx| {
                    entity
                        .update(cx, |view, cx| view.download_package(pkg.clone(), false, cx))
                        .ok();
                    true
                })
        });
    }

    fn download_package(&mut self, pkg: Package, cache_only: bool, cx: &mut Context<Self>) {
        if self.updates.downloading.is_some() {
            return;
        }
        let client = pkg.client;
        self.updates.downloading = Some(client);
        self.updates.percent = 0;
        cx.notify();
        self.updates.cancel = Default::default();
        let cancel = self.updates.cancel.clone();
        let bytes = Arc::new(AtomicU64::new(0));
        let total = Arc::new(AtomicU64::new(1));
        let (b, t) = (bytes.clone(), total.clone());
        let started = std::time::Instant::now();
        cx.spawn(async move |this, cx| loop {
            cx.background_spawn(async { std::thread::sleep(Duration::from_millis(300)) })
                .await;
            if !this
                .update(cx, |v, cx| {
                    if v.updates.downloading != Some(client) {
                        return false;
                    }
                    let n = b.load(Ordering::Relaxed);
                    v.updates.percent = n * 100 / t.load(Ordering::Relaxed).max(1);
                    v.updates.speed = (n as f64 / 1024. / started.elapsed().as_secs_f64()) as u64;
                    cx.notify();
                    true
                })
                .unwrap_or(false)
            {
                break;
            }
        })
        .detach();
        let task = cx.background_spawn(async move {
            let version = pkg.version.to_string();
            if !client.cached(&version)?.is_file() {
                let file = download::prepare(&pkg, |n, size| {
                    total.store(size, Ordering::Relaxed);
                    bytes.store(n, Ordering::Relaxed);
                    !cancel.load(Ordering::Relaxed)
                })?;
                anyhow::ensure!(!cancel.load(Ordering::Relaxed), "已取消下载");
                versions::cache(client, &version, &file)?;
            }
            Ok::<_, anyhow::Error>(version)
        });
        cx.spawn(async move |this, cx| {
            let result = match task.await {
                Ok(_) if cache_only => Ok(()),
                Ok(version) => {
                    let ready = this
                        .update(cx, |view, cx| {
                            if view.updates.cancel.load(Ordering::Relaxed) {
                                return false;
                            }
                            view.updates.installing = true;
                            cx.notify();
                            true
                        })
                        .unwrap_or(false);
                    if ready {
                        cx.background_spawn(async move { versions::switch(client, &version) })
                            .await
                    } else {
                        Err(anyhow::anyhow!("已取消"))
                    }
                }
                Err(e) => Err(e),
            };
            this.update(cx, |v, cx| {
                if cache_only && result.is_ok() {
                    v.updates.downloading = None;
                    v.feedback(Ok("缓存完成，可在实例详情中固定版本".into()), cx);
                } else {
                    v.finish_update(client, result, cx)
                }
            })
            .ok();
        })
        .detach();
    }
    fn finish_update(
        &mut self,
        client: Client,
        result: anyhow::Result<()>,
        cx: &mut Context<Self>,
    ) {
        self.updates.downloading = None;
        self.updates.installing = false;
        self.generation += 1;
        self.detect_versions(cx);
        match result {
            Ok(()) => self.set_status_message(
                format!("{} 版本切换完成", client.label()),
                MessageLevel::Success,
                cx,
            ),
            Err(e) => self.set_status_message(format!("{e:#}"), MessageLevel::Error, cx),
        }
    }
    pub fn use_cached(
        &mut self,
        client: Client,
        version: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entity = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let entity = entity.clone();
            let version = version.clone();
            alert
                .title(format!("切换 {} 默认版本到 v{version}？", client.label()))
                .description("未固定版本的运行实例将重启。")
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("切换")
                        .cancel_text("取消")
                        .show_cancel(true),
                )
                .on_ok(move |_, _, cx| {
                    let version = version.clone();
                    entity
                        .update(cx, |v, cx| {
                            if v.updates.downloading.is_some() || !v.pending.is_empty() {
                                return;
                            }
                            v.updates.downloading = Some(client);
                            v.updates.installing = true;
                            cx.notify();
                            let task =
                                cx.background_spawn(
                                    async move { versions::switch(client, &version) },
                                );
                            cx.spawn(async move |this, cx| {
                                let result = task.await;
                                this.update(cx, |v, cx| v.finish_update(client, result, cx))
                                    .ok();
                            })
                            .detach();
                        })
                        .ok();
                    true
                })
        });
    }

    pub fn check_schedule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.updates.downloading.is_some()
            || self.updates.checking.is_some()
            || self.is_processing
            || !self.pending.is_empty()
        {
            return;
        }
        if let Some(pkg) = self.updates.queue.pop() {
            self.confirm_package(pkg, window, cx);
            return;
        }
        let now = std::time::Instant::now();
        if self.updates.next_check.is_some_and(|t| now < t) {
            return;
        }
        let settings = config::load_settings();
        self.updates.next_check = Some(now + Duration::from_secs(3600));
        if settings.update_check == 0 {
            return;
        }
        if settings.update_check == 1 {
            self.updates.next_check = Some(now + Duration::from_secs(365 * 86400));
        }
        if settings.update_check == 2
            && chrono::Utc::now().timestamp() - settings.last_check < 86400
        {
            return;
        }
        let task = cx.background_spawn(async {
            let mut list = Vec::new();
            for c in [Client::Frpc, Client::Rathole] {
                if let Ok(Some(v)) = download::installed(c) {
                    if let Ok(pkgs) = download::catalog(c) {
                        if pkgs[0].version > v {
                            list.push((pkgs[0].clone(), v));
                        }
                    }
                }
            }
            list
        });
        cx.spawn(async move |this, cx| {
            let list = task.await;
            this.update(cx, |v, cx| {
                let mut settings = config::load_settings();
                settings.last_check = chrono::Utc::now().timestamp();
                let _ = config::save_settings(&settings);
                for (pkg, old) in list {
                    if v.updates.versions.get(&pkg.client) == Some(&format!("v{old}")) {
                        v.updates.queue.push(pkg)
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}
