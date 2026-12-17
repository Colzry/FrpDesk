use crate::{
    app::{AppView, Page},
    client_process::ClientProcess,
    config::{self, ConfigMeta},
    manager::{self, Action},
    message::{self, MessageLevel},
    runtime, service, tray,
};
use gpui::{
    component::{
        button::{Button, ButtonVariants},
        input::{Input, InputEvent, InputState},
        ActiveTheme, Disableable, Sizable, Size,
    },
    prelude::*,
    *,
};
use std::collections::{HashMap, HashSet};

pub struct Panel {
    pub search: Entity<InputState>,
    pub group: Entity<InputState>,
    pub tags: Entity<InputState>,
    pub query: Entity<InputState>,
    pub filter: usize,
    pub kind: usize,
    pub sort: usize,
    pub detail: Option<String>,
    pub original: Option<String>,
    pub paused: bool,
    pub logs: Vec<String>,
    pub level: usize,
    pub scroll: ScrollHandle,
    pub changed: bool,
    pub error: Option<String>,
    pub files: HashMap<String, u128>,
    pub selected: HashSet<String>,
    pub history: usize,
    pub pin: Option<String>,
    pub path_changed: bool,
    pub file_busy: bool,
}
impl Panel {
    pub fn new(window: &mut Window, cx: &mut Context<AppView>) -> Self {
        let mut input =
            |label: &'static str| cx.new(|cx| InputState::new(window, cx).placeholder(label));
        let search = input("搜索名称、地址、分组或标签");
        let group = input("分组");
        let tags = input("标签，逗号分隔");
        let query = input("搜索日志");
        cx.subscribe(&search, |view, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                view.config_offset = 0;
                cx.notify()
            }
        })
        .detach();
        cx.observe(&query, |_, _, cx| cx.notify()).detach();
        Self {
            search,
            group,
            tags,
            query,
            filter: 0,
            kind: 0,
            sort: 0,
            detail: None,
            original: None,
            paused: false,
            logs: vec![],
            level: 0,
            scroll: ScrollHandle::new(),
            changed: false,
            error: None,
            files: HashMap::new(),
            selected: HashSet::new(),
            history: 0,
            pin: None,
            path_changed: false,
            file_busy: false,
        }
    }
}
pub struct Snapshot {
    status: service::PreCheckResult,
    states: Vec<(String, anyhow::Result<Option<ClientProcess>>, String)>,
    detail: Option<String>,
    logs: Option<Vec<String>>,
    files: HashMap<String, u128>,
    error: Option<String>,
    path_changed: bool,
}
pub fn snapshot(detail: Option<String>, paused: bool) -> Snapshot {
    let status = service::read_status();
    let path_changed = status.registered() && service::path_changed().unwrap_or(true);
    let mut processes = crate::process_snapshot::ProcessSnapshot::default();
    let mut states = vec![];
    let mut error = None;
    match config::load_configs() {
        Ok(all) => {
            for m in all {
                let p = manager::observed_in(&m, &mut processes);
                let state = match &p {
                    Ok(Some(_)) => runtime::connection(&m.name),
                    Ok(None) if status == service::PreCheckResult::Running => {
                        manager::failure(&m.name).unwrap_or_default()
                    }
                    Ok(None) if m.auto_start && status.registered() => manager::failure(&m.name)
                        .filter(|reason| reason == manager::BOOT_FAILED)
                        .unwrap_or_default(),
                    Ok(None) => String::new(),
                    Err(_) => "状态未知".into(),
                };
                states.push((m.name, p, state));
            }
        }
        Err(e) => error = Some(format!("配置索引读取失败：{e}")),
    }
    let mut files = HashMap::new();
    if let Ok(dir) = config::conf_dir().and_then(|d| Ok(std::fs::read_dir(d)?)) {
        for f in dir.flatten() {
            if f.path().extension().is_some_and(|e| e == "toml") {
                let stamp = f
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|v| v.as_nanos())
                    .unwrap_or_default();
                files.insert(
                    f.path().file_stem().unwrap().to_string_lossy().to_string(),
                    stamp,
                );
            }
        }
    }
    let logs = detail
        .as_ref()
        .filter(|_| !paused)
        .map(|n| runtime::tail(n, 128 * 1024).unwrap_or_default());
    Snapshot {
        status,
        states,
        detail,
        logs,
        files,
        error,
        path_changed,
    }
}

enum FileAction {
    ImportToml,
    ExportToml(String),
    ExportLog(String),
}

enum FileOutcome {
    Draft { name: String, content: String },
    Exported(&'static str),
}

impl FileAction {
    fn run(self, path: &std::path::Path) -> anyhow::Result<FileOutcome> {
        match self {
            Self::ImportToml => {
                let name = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let content = std::fs::read_to_string(path)?;
                Ok(FileOutcome::Draft { name, content })
            }
            Self::ExportToml(name) => {
                crate::storage::write(path, config::read_config_content(&name)?)?;
                Ok(FileOutcome::Exported("配置已导出"))
            }
            Self::ExportLog(text) => {
                crate::storage::write(path, text)?;
                Ok(FileOutcome::Exported("日志已导出"))
            }
        }
    }
}

impl AppView {
    fn choose_file(&mut self, action: FileAction, window: &mut Window, cx: &mut Context<Self>) {
        if self.panel.file_busy {
            return;
        }
        self.panel.file_busy = true;
        // 同步的 Windows 文件对话框会嵌套处理窗口消息，导致 GPUI 重入。
        let dialog = rfd::AsyncFileDialog::new().set_parent(window);
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let file = match &action {
                FileAction::ImportToml => dialog.add_filter("TOML", &["toml"]).pick_file().await,
                FileAction::ExportToml(name) => {
                    dialog
                        .set_file_name(format!("{name}.toml"))
                        .save_file()
                        .await
                }
                FileAction::ExportLog(_) => dialog.set_file_name("instance.log").save_file().await,
            };
            let result = match file {
                Some(file) => Some(
                    cx.background_spawn(async move { action.run(file.path()) })
                        .await,
                ),
                None => None,
            };
            let _ = cx.update_window(handle, |_, window, cx| {
                this.update(cx, |view, cx| {
                    view.panel.file_busy = false;
                    cx.notify();
                    match result {
                        Some(Ok(FileOutcome::Draft { name, content })) => {
                            if view.page == Page::ConfigList && view.panel.detail.is_none() {
                                view.open_add_config(&name, &content, window, cx);
                            }
                        }
                        Some(Ok(FileOutcome::Exported(msg))) => view.feedback(Ok(msg.into()), cx),
                        Some(Err(err)) => view.feedback(Err(err), cx),
                        None => {}
                    }
                })
                .ok();
            });
        })
        .detach();
    }
    pub fn apply_snapshot(&mut self, s: Snapshot, cx: &mut Context<Self>) {
        let prefs = config::load_settings();
        if !self.is_processing {
            self.process_guard = prefs.process_guard;
            self.service_status = s.status;
        }
        self.panel.path_changed = s.path_changed;
        self.panel.error = s.error;
        if !self.panel.files.is_empty() && self.panel.files != s.files
            || s.files.len() != self.configs.len()
        {
            self.panel.changed = true
        }
        self.panel.files = s.files;
        if self.panel.detail == s.detail && !self.panel.paused {
            if let Some(lines) = s.logs {
                if self.panel.logs != lines {
                    self.panel.logs = lines;
                    self.panel.scroll.scroll_to_bottom();
                }
            }
        }
        for (name, result, state) in s.states {
            if self.busy(&name) {
                continue;
            }
            let previous = self.connection.get(&name).cloned().unwrap_or_default();
            match result {
                Ok(Some(p)) => {
                    self.running.insert(name.clone(), p);
                    self.failed.remove(&name);
                    if state == "连接异常" && previous != state && prefs.notifications {
                        tray::notify(&format!("{name} 连接异常"))
                    }
                    self.connection.insert(name, state);
                }
                Ok(None) => {
                    if self.running.remove(&name).is_some() {
                        if prefs.notifications {
                            tray::notify(&format!("{name} 进程退出"))
                        }
                        self.failed.insert(name.clone(), "意外退出".into());
                    }
                    if !state.is_empty() {
                        self.failed.insert(name.clone(), state);
                    } else if self.failed.get(&name).is_some_and(|s| s == "状态未知") {
                        self.failed.remove(&name);
                    }
                    self.connection.remove(&name);
                }
                Err(e) => {
                    if self.failed.get(&name) != Some(&state) {
                        log::warn!("[{name}] 无法确认客户端状态：{e:#}");
                    }
                    self.failed.insert(name, state);
                }
            }
        }
        tray::update(
            self.configs
                .iter()
                .map(|m| (m.name.clone(), self.running.contains_key(&m.name)))
                .collect(),
            prefs.tray,
        );
        let action = tray::ACTION.lock().unwrap().take();
        if let Some((n, start)) = action {
            self.act(&n, if start { Action::Start } else { Action::Stop }, cx);
        }
        cx.notify();
    }

    pub fn filtered(&self, cx: &App) -> Vec<ConfigMeta> {
        let q = self.panel.search.read(cx).value().trim().to_lowercase();
        let mut list: Vec<_> = self
            .configs
            .iter()
            .filter(|m| {
                let live = self.running.contains_key(&m.name);
                let bad = self.failed.contains_key(&m.name)
                    || self
                        .connection
                        .get(&m.name)
                        .is_some_and(|s| s == "连接异常");
                let status = match self.panel.filter {
                    1 => live,
                    2 => !live,
                    3 => bad,
                    4 => m.favorite,
                    _ => true,
                };
                status
                    && (self.panel.kind == 0
                        || self.panel.kind == 1 + (m.client == config::Client::Rathole) as usize)
                    && format!("{} {} {} {}", m.name, m.server_addr, m.group, m.tags)
                        .to_lowercase()
                        .contains(&q)
            })
            .cloned()
            .collect();
        list.sort_by_key(|m| {
            (
                !m.favorite,
                match self.panel.sort {
                    1 => m.name.clone(),
                    2 => format!("{} {}", m.group, m.name),
                    _ => String::new(),
                },
            )
        });
        list
    }
    pub fn show_detail(&mut self, n: &str, w: &mut Window, cx: &mut Context<Self>) {
        let Ok(m) = config::find(n) else { return };
        self.panel.detail = Some(n.into());
        self.panel.logs.clear();
        self.panel.paused = false;
        self.panel.level = 0;
        self.panel
            .group
            .update(cx, |s, cx| s.set_value(m.group, w, cx));
        self.panel
            .tags
            .update(cx, |s, cx| s.set_value(m.tags, w, cx));
        self.panel.query.update(cx, |s, cx| s.set_value("", w, cx));
        self.panel.pin = m.version;
        self.panel.history = 0;
        cx.notify()
    }
    pub fn feedback(&mut self, result: anyhow::Result<String>, cx: &mut Context<Self>) {
        match result {
            Ok(s) => self.set_status_message(s, MessageLevel::Success, cx),
            Err(e) => self.set_status_message(format!("{e:#}"), MessageLevel::Error, cx),
        }
    }
    pub fn rescan(&mut self, cx: &mut Context<Self>) {
        match crate::storage::rescan() {
            Ok(all) => {
                self.configs = all;
                self.panel.changed = false;
                self.panel.files.clear();
                self.config_offset = 0;
                self.feedback(Ok("配置已重新扫描".into()), cx)
            }
            Err(e) => self.feedback(Err(e), cx),
        }
    }
}
pub fn button(id: &'static str, label: impl Into<SharedString>) -> Button {
    Button::new(id).with_size(Size::Small).label(label)
}
pub fn toolbar(v: &AppView, cx: &mut Context<AppView>) -> impl IntoElement {
    let live = v.running.len();
    let total = v.configs.len();
    let errors = v
        .configs
        .iter()
        .filter(|m| {
            v.failed.contains_key(&m.name)
                || v.connection.get(&m.name).is_some_and(|s| s == "连接异常")
        })
        .count();
    let mut stats = div().flex().items_center().gap_x_2();
    for (i, (label, count)) in [
        ("全部", total),
        ("运行中", live),
        ("已停止", total.saturating_sub(live)),
        ("异常", errors),
        ("收藏", v.configs.iter().filter(|m| m.favorite).count()),
    ]
    .into_iter()
    .enumerate()
    {
        stats = stats.child(
            Button::new(format!("stat-{i}"))
                .with_size(Size::Small)
                .when(v.panel.filter == i, |b| b.primary())
                .label(format!("{label}  {count}"))
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.panel.filter = i;
                    v.config_offset = 0;
                    cx.notify()
                })),
        );
    }
    let visible = v.filtered(cx);
    let names: Vec<_> = visible.iter().map(|m| m.name.clone()).collect();
    let selected: Vec<_> = names
        .iter()
        .filter(|n| v.panel.selected.contains(*n))
        .cloned()
        .collect();
    let mut batch = div().flex().items_center().gap_x_2().child(
        button(
            "select-all",
            format!("选择  {}/{}", selected.len(), names.len()),
        )
        .on_click(cx.listener(move |v, _, _, cx| {
            let clear = names.iter().all(|n| v.panel.selected.contains(n));
            for n in &names {
                if clear {
                    v.panel.selected.remove(n);
                } else {
                    v.panel.selected.insert(n.clone());
                }
            }
            cx.notify()
        })),
    );
    for (id, action) in [
        ("start-all", Action::Start),
        ("stop-all", Action::Stop),
        ("restart-all", Action::Restart),
    ] {
        let items = selected.clone();
        batch = batch.child(
            button(id, action.label())
                .disabled(items.is_empty())
                .on_click(cx.listener(move |v, _, _, cx| {
                    for n in &items {
                        if action == Action::Start || v.running.contains_key(n) {
                            v.act(n, action, cx)
                        }
                    }
                })),
        );
    }
    div()
        .px_6()
        .pb_3()
        .flex()
        .flex_col()
        .gap_y_2()
        .child(
            stats
                .child(div().flex_1())
                .child(
                    button("import", "导入 TOML").on_click(cx.listener(move |v, _, w, cx| {
                        v.choose_file(FileAction::ImportToml, w, cx);
                    })),
                )
                .child(
                    button(
                        "rescan",
                        if v.panel.changed {
                            "检测到变更 · 扫描"
                        } else {
                            "重新扫描"
                        },
                    )
                    .on_click(cx.listener(|v, _, _, cx| v.rescan(cx))),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_x_2()
                .child(div().flex_1().child(Input::new(&v.panel.search)))
                .child(
                    button("kind", ["全部类型", "frpc", "rathole"][v.panel.kind]).on_click(
                        cx.listener(|v, _, _, cx| {
                            v.panel.kind = (v.panel.kind + 1) % 3;
                            v.config_offset = 0;
                            cx.notify()
                        }),
                    ),
                )
                .child(
                    button("sort", ["默认排序", "按名称", "按分组"][v.panel.sort]).on_click(
                        cx.listener(|v, _, _, cx| {
                            v.panel.sort = (v.panel.sort + 1) % 3;
                            v.config_offset = 0;
                            cx.notify()
                        }),
                    ),
                )
                .child(batch),
        )
        .when_some(v.panel.error.clone(), |d, s| {
            d.child(div().text_color(cx.theme().danger).child(s))
        })
}

pub fn detail(v: &AppView, cx: &mut Context<AppView>) -> AnyElement {
    let name = v.panel.detail.clone().unwrap();
    let Some(meta) = v.configs.iter().find(|m| m.name == name).cloned() else {
        return div().child("配置不存在").into_any_element();
    };
    let live = v.running.get(&name);
    let state = live
        .map(|p| {
            format!(
                "PID {}  ·  {} 分钟  ·  {}",
                p.pid,
                p.uptime() / 60,
                v.connection
                    .get(&name)
                    .map(String::as_str)
                    .unwrap_or("运行中")
            )
        })
        .unwrap_or_else(|| v.failed.get(&name).cloned().unwrap_or("已停止".into()));
    let busy = v.busy(&name) || live.is_some();
    let versions = meta.client.versions();
    let pin = v
        .panel
        .pin
        .as_ref()
        .map(|s| format!("固定 v{s}"))
        .unwrap_or("跟随默认版本".into());
    let q = v.panel.query.read(cx).value().to_lowercase();
    let lines: Vec<_> = v
        .panel
        .logs
        .iter()
        .filter(|line| {
            let l = line.to_lowercase();
            l.contains(&q)
                && l.contains(["", "info", "warn", "error", "debug", "trace"][v.panel.level])
        })
        .cloned()
        .collect();
    let mut log = div()
        .id("instance-log")
        .track_scroll(&v.panel.scroll)
        .flex_1()
        .overflow_y_scroll()
        .p_3()
        .rounded_md()
        .bg(cx.theme().sidebar)
        .text_xs();
    for line in lines.iter().skip(lines.len().saturating_sub(500)) {
        let lower = line.to_lowercase();
        log = log.child(
            div()
                .when(lower.contains("error") || lower.contains("failed"), |d| {
                    d.text_color(cx.theme().danger)
                })
                .child(line.clone()),
        );
    }
    if lines.is_empty() {
        log = log.child("暂无匹配的日志")
    }
    let text = lines.join("\r\n");
    let copy = text.clone();
    let m = meta.clone();
    let exp = name.clone();
    let clr = name.clone();
    let backups = crate::storage::backups(&name).unwrap_or_default();
    let count = backups.len();
    let idx = v.panel.history % count.max(1);
    let backup = backups.get(idx).cloned();
    let mut page = div()
        .flex_1()
        .h_full()
        .p_6()
        .flex()
        .flex_col()
        .gap_y_3()
        .relative()
        .bg(cx.theme().background)
        .child(
            div()
                .flex()
                .items_center()
                .gap_x_3()
                .child(button("back", "返回").on_click(cx.listener(|v, _, _, cx| {
                    v.panel.detail = None;
                    cx.notify()
                })))
                .child(div().text_lg().child(name.clone()))
                .child(meta.client.label())
                .child(state),
        )
        .child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(format!(
                    "{}  ·  {} 条映射  ·  {}",
                    meta.server_addr,
                    meta.proxies.len(),
                    meta.executable().unwrap_or_default().display()
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_x_2()
                .child(div().w(px(152.)).child(Input::new(&v.panel.group)))
                .child(div().flex_1().child(Input::new(&v.panel.tags)))
                .child(
                    button("pin", pin)
                        .disabled(busy)
                        .tooltip("循环选择已缓存版本，运行中需先停止")
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let next = v
                                .panel
                                .pin
                                .as_ref()
                                .and_then(|p| versions.iter().position(|s| s == p))
                                .map(|i| i + 1)
                                .unwrap_or(0);
                            v.panel.pin = versions.get(next).cloned();
                            if versions.is_empty() {
                                v.feedback(Ok("请先在设置中缓存版本".into()), cx)
                            }
                            cx.notify()
                        })),
                )
                .child(
                    button("save-meta", "保存属性")
                        .primary()
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let mut meta = m.clone();
                            meta.group = v.panel.group.read(cx).value().to_string();
                            meta.tags = v.panel.tags.read(cx).value().to_string();
                            if meta.version != v.panel.pin
                                && (v.busy(&meta.name) || v.running.contains_key(&meta.name))
                            {
                                return;
                            }
                            meta.version = v.panel.pin.clone();
                            v.feedback(config::edit_meta(meta).map(|_| "属性已保存".into()), cx);
                            v.reload_configs(cx);
                        })),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_x_2()
                .child(
                    button("export", "导出配置")
                        .tooltip("导出文件包含明文令牌")
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.choose_file(FileAction::ExportToml(exp.clone()), w, cx);
                        })),
                )
                .child(
                    button(
                        "history",
                        if count == 0 {
                            "无历史版本".into()
                        } else {
                            format!(
                                "历史 {}/{} · {}",
                                idx + 1,
                                count,
                                backup
                                    .as_ref()
                                    .unwrap()
                                    .file_stem()
                                    .unwrap()
                                    .to_string_lossy()
                            )
                        },
                    )
                    .disabled(count == 0)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.panel.history += 1;
                        cx.notify()
                    })),
                )
                .child(
                    button("restore", "在编辑器恢复")
                        .disabled(busy || count == 0)
                        .on_click(cx.listener(move |v, _, w, cx| {
                            if let Some(p) = &backup {
                                match std::fs::read_to_string(p) {
                                    Ok(s) => {
                                        v.open_edit_config(&name, w, cx);
                                        v.content_input.update(cx, |i, cx| i.set_value(s, w, cx));
                                    }
                                    Err(e) => v.feedback(Err(e.into()), cx),
                                }
                            }
                        })),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_x_2()
                .child("实时日志")
                .child(div().flex_1().child(Input::new(&v.panel.query)))
                .child(
                    button(
                        "level",
                        ["全部级别", "INFO", "WARN", "ERROR", "DEBUG", "TRACE"][v.panel.level],
                    )
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.panel.level = (v.panel.level + 1) % 6;
                        cx.notify()
                    })),
                )
                .child(
                    button("pause", if v.panel.paused { "继续" } else { "暂停" }).on_click(
                        cx.listener(|v, _, _, cx| {
                            v.panel.paused = !v.panel.paused;
                            cx.notify()
                        }),
                    ),
                )
                .child(button("copy", "复制").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                }))
                .child(
                    button("save-log", "导出").on_click(cx.listener(move |v, _, w, cx| {
                        v.choose_file(FileAction::ExportLog(text.clone()), w, cx);
                    })),
                )
                .child(
                    button("clear", "清空").on_click(cx.listener(move |_, _, window, cx| {
                        let name = clr.clone();
                        message::confirm(
                            window,
                            cx,
                            "清空当前实例日志？",
                            format!("将清空「{name}」的日志，此操作无法撤销。"),
                            "清空",
                            move |v, cx| {
                                match runtime::clear(&name) {
                                    Ok(()) => v.panel.logs.clear(),
                                    Err(e) => v.feedback(Err(e), cx),
                                }
                                cx.notify()
                            },
                        );
                    })),
                ),
        )
        .child(log)
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("显示最近 128 KiB 中的 500 条匹配记录 · 已隐藏常见令牌字段，分享前请复核"),
        );
    if let Some(msg) = &v.status_message {
        page = page.child(message::toast(&v.status_level, msg, cx.theme()))
    }
    page.into_any_element()
}

#[cfg(test)]
mod file_tests {
    use super::{config, FileAction, FileOutcome};

    #[test]
    fn import_builds_a_draft_without_changing_the_file() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        for (name, text) in [
            ("frpc-demo", config::FRPC_TEMPLATE),
            ("rathole-demo", config::RATHOLE_TEMPLATE),
        ] {
            let path = dir.path().join(format!("{name}.toml"));
            std::fs::write(&path, text)?;
            let FileOutcome::Draft {
                name: draft_name,
                content,
            } = FileAction::ImportToml.run(&path)?
            else {
                panic!("expected a configuration draft");
            };
            assert_eq!(draft_name, name);
            assert_eq!(content, text);
            assert_eq!(std::fs::read_to_string(&path)?, text);
        }
        Ok(())
    }

    #[test]
    fn import_reports_missing_or_invalid_utf8_files() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("bad.toml");
        assert!(FileAction::ImportToml.run(&path).is_err());
        std::fs::write(&path, [0xff])?;
        assert!(FileAction::ImportToml.run(&path).is_err());
        Ok(())
    }
}
