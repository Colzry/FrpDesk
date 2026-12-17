//! 主应用视图：AppView 结构体、事件处理、run_app 入口

use gpui::component::input::{EditorState, InputState};
use gpui::component::select::{SelectEvent, SelectState};
use gpui::component::{ActiveTheme, IndexPath, Root};
use gpui::{
    div, prelude::*, px, size, App, Bounds, Context, Entity, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowOptions,
};
use log::LevelFilter;
use std::collections::HashMap;
use std::time::Duration;

use crate::client_process::ClientProcess;
use crate::config::{self, ConfigMeta};

use crate::logger;
use crate::message::MessageLevel;
use crate::pages;
use crate::service::{self, PreCheckResult};
use crate::sidebar;
use crate::theme;

/// 自定义暗色主题 JSON
/// 当前页面
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Page {
    ConfigList,
    ConfigEditor { original_name: Option<String> },
    Settings,
}

/// 主界面视图
pub(crate) struct AppView {
    pub page: Page,
    pub settings_tab: pages::settings::SettingsTab,
    pub service_status: PreCheckResult,
    pub configs: Vec<ConfigMeta>,
    pub running: HashMap<String, ClientProcess>,
    pub pending: HashMap<String, crate::manager::Action>,
    pub failed: HashMap<String, String>,
    pub connection: HashMap<String, String>,
    pub generation: u64,
    pub closing: bool,
    pub panel: crate::dashboard::Panel,
    pub edit_name: String,
    pub edit_content: String,
    pub edit_auto_start: bool,
    pub name_input: Entity<InputState>,
    pub content_input: Entity<EditorState>,
    pub updates: crate::updates::Updates,
    pub is_processing: bool,
    pub status_message: Option<String>,
    pub validating: bool,
    toast_id: u64,
    pub status_level: MessageLevel,
    pub config_offset: usize,
    pub theme_select: Entity<SelectState<Vec<SharedString>>>,
    pub log_level_select: Entity<SelectState<Vec<SharedString>>>,
    pub process_guard: bool,
}

impl AppView {
    pub fn new(
        pre_check: PreCheckResult,
        name_input: Entity<InputState>,
        content_input: Entity<EditorState>,
        theme_select: Entity<SelectState<Vec<SharedString>>>,
        log_level_select: Entity<SelectState<Vec<SharedString>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let configs = match config::load_configs() {
            Ok(list) => list,
            Err(e) => {
                log::warn!("配置索引无法读取，尝试从 TOML 恢复：{e:#}");
                crate::storage::rescan().unwrap_or_else(|e| {
                    log::error!("重建索引失败：{e:#}");
                    Vec::new()
                })
            }
        };

        let s = Self {
            page: Page::ConfigList,
            settings_tab: Default::default(),
            service_status: pre_check,
            configs,
            running: Default::default(),
            pending: Default::default(),
            failed: Default::default(),
            connection: Default::default(),
            generation: 0,
            closing: false,
            panel: crate::dashboard::Panel::new(window, cx),
            edit_name: String::new(),
            edit_content: String::new(),
            edit_auto_start: false,
            name_input,
            content_input,
            updates: Default::default(),
            is_processing: false,
            status_message: None,
            validating: false,
            toast_id: 0,
            status_level: MessageLevel::Info,
            config_offset: 0,
            theme_select: theme_select.clone(),
            log_level_select: log_level_select.clone(),
            process_guard: config::load_settings().process_guard,
        };

        // 订阅主题下拉选择事件
        cx.subscribe_in(&theme_select, window, |view, _entity, event, window, cx| {
            view.on_theme_selected(event, window, cx);
        })
        .detach();

        // 订阅日志级别下拉选择事件
        cx.subscribe_in(
            &log_level_select,
            window,
            |view, _entity, event, window, cx| {
                view.on_log_level_selected(event, window, cx);
            },
        )
        .detach();

        s
    }

    pub fn switch_page(&mut self, page: Page, _cx: &mut Context<Self>) {
        self.panel.detail = None;
        self.page = page;
        self.status_message = None;
        self.config_offset = 0;
    }

    pub fn service_display(&self) -> service::ServiceDisplay {
        self.service_status.display(self.process_guard)
    }

    pub fn toggle_process_guard(&mut self, cx: &mut Context<Self>) {
        if !self.service_status.registered() {
            self.set_status_message(
                "请先注册服务后再开启进程守护".to_string(),
                MessageLevel::Warning,
                cx,
            );
            return;
        }
        if self.is_processing || self.service_status.busy() {
            return;
        }
        let enable = !self.process_guard;
        self.generation += 1;
        self.service_status = if enable {
            PreCheckResult::Starting
        } else {
            PreCheckResult::Stopping
        };
        self.is_processing = true;
        cx.notify();
        let task = cx.background_spawn(async move {
            let mut settings = config::load_settings();
            let previous = settings.process_guard;
            settings.process_guard = enable;
            config::save_settings(&settings)?;
            let result = if enable && service::read_status() == PreCheckResult::Running {
                // The one-shot service read guard=false at launch. Reload it without stopping clients.
                service::manage("restart")
            } else if enable {
                service::manage("start")
            } else {
                service::manage("stop")
            };
            if let Err(e) = result {
                let mut settings = config::load_settings();
                settings.process_guard = previous;
                config::save_settings(&settings)?;
                return Err(e);
            }
            Ok(())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |view, cx| {
                view.is_processing = false;
                view.generation += 1;
                view.service_status = service::read_status();
                view.process_guard = config::load_settings().process_guard;
                match result {
                    Ok(()) => view.set_status_message(
                        if enable {
                            "进程守护已开启"
                        } else {
                            "进程守护已关闭"
                        }
                        .into(),
                        MessageLevel::Success,
                        cx,
                    ),
                    Err(e) => view.set_status_message(
                        format!("修改守护失败：{e:#}"),
                        MessageLevel::Error,
                        cx,
                    ),
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn on_theme_selected(
        &mut self,
        event: &SelectEvent<Vec<SharedString>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let SelectEvent::Confirm(Some(name)) = event {
            let name = name.to_string();
            theme::apply_theme(&name, cx);
            theme::save_theme_preference(&name);
            self.set_status_message(
                format!("主题已切换为 '{}'", name),
                MessageLevel::Success,
                cx,
            );
        }
    }

    pub fn on_log_level_selected(
        &mut self,
        event: &SelectEvent<Vec<SharedString>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let SelectEvent::Confirm(Some(level)) = event {
            let level_str = level.to_string().to_lowercase();
            let filter = match level_str.as_str() {
                "off" => LevelFilter::Off,
                "error" => LevelFilter::Error,
                "warn" => LevelFilter::Warn,
                "debug" => LevelFilter::Debug,
                "trace" => LevelFilter::Trace,
                _ => LevelFilter::Info,
            };
            match logger::set_log_level(filter) {
                Ok(()) => {
                    // 持久化设置
                    let mut settings = config::load_settings();
                    settings.log_level = level_str.clone();
                    match config::save_settings(&settings) {
                        Ok(()) => {
                            self.set_status_message(
                                format!("日志级别已切换为 '{}'", level_str),
                                MessageLevel::Success,
                                cx,
                            );
                        }
                        Err(e) => {
                            log::error!("保存日志级别设置失败: {}", e);
                            self.set_status_message(
                                format!("保存设置失败：{}", e),
                                MessageLevel::Error,
                                cx,
                            );
                        }
                    }
                }
                Err(e) => {
                    log::error!("切换日志级别失败: {}", e);
                    self.set_status_message(
                        format!("切换日志级别失败：{}", e),
                        MessageLevel::Error,
                        cx,
                    );
                }
            }
        }
    }

    pub fn switch_page_with_message(
        &mut self,
        page: Page,
        msg: String,
        level: MessageLevel,
        cx: &mut Context<Self>,
    ) {
        self.panel.detail = None;
        self.page = page;
        self.config_offset = 0;
        self.set_status_message(msg, level, cx)
    }

    pub fn set_status_message(&mut self, msg: String, level: MessageLevel, cx: &mut Context<Self>) {
        self.toast_id += 1;
        let id = self.toast_id;
        self.status_message = Some(msg);
        self.status_level = level;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_spawn(async { std::thread::sleep(std::time::Duration::from_secs(3)) })
                .await;
            this.update(cx, |v, cx| {
                if v.toast_id != id {
                    return;
                }
                v.status_message = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn reload_configs(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.panel.files.clear();
        if let Ok(list) = config::load_configs() {
            self.panel
                .selected
                .retain(|n| list.iter().any(|m| m.name == *n));
            self.failed.retain(|n, _| list.iter().any(|m| m.name == *n));
            self.configs = list;
        }
        cx.notify();
    }

    pub fn open_add_config(
        &mut self,
        name: &str,
        content: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.panel.original = None;
        self.edit_name = name.into();
        self.edit_content = content.into();
        self.edit_auto_start = true;
        self.status_message = None;
        self.name_input
            .update(cx, |s, cx| s.set_value(name, window, cx));
        self.content_input
            .update(cx, |s, cx| s.set_value(content, window, cx));
        self.switch_page(
            Page::ConfigEditor {
                original_name: None,
            },
            cx,
        );
    }

    pub fn open_edit_config(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_name = name.to_string();
        self.edit_content = match config::read_config_content(name) {
            Ok(s) => s,
            Err(e) => return self.set_status_message(e.to_string(), MessageLevel::Error, cx),
        };
        self.panel.original = Some(self.edit_content.clone());
        self.edit_auto_start = self
            .configs
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.auto_start)
            .unwrap_or(false);
        self.status_message = None;
        self.name_input
            .update(cx, |s, cx| s.set_value(name, window, cx));
        self.content_input.update(cx, |s, cx| {
            s.set_value(&self.edit_content.clone(), window, cx)
        });
        self.switch_page(
            Page::ConfigEditor {
                original_name: Some(name.to_string()),
            },
            cx,
        );
    }

    pub fn validate_editor(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.validating {
            return;
        }
        let text = self.content_input.read(cx).value().to_string();
        let name = self.name_input.read(cx).value().to_string();
        if let Err(e) = config::validate_toml(&text) {
            if let Some(pos) = config::error_position(&text) {
                self.content_input
                    .update(cx, |editor, cx| editor.set_cursor_position(pos, window, cx));
            }
            self.feedback(Err(e), cx);
            return;
        }
        let page = self.page.clone();
        let meta = match &page {
            Page::ConfigEditor {
                original_name: Some(n),
            } => config::find(n).ok(),
            _ => None,
        };
        self.validating = true;
        cx.notify();
        let value = text.clone();
        let task = cx.background_spawn(async move { crate::versions::verify(&value, meta) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |v, cx| {
                v.validating = false;
                cx.notify();
                if v.page != page
                    || v.content_input.read(cx).value().as_ref() != text
                    || v.name_input.read(cx).value().as_ref() != name
                {
                    return;
                }
                match result {
                    Ok(_) if save => v.save_config(cx),
                    other => v.feedback(other, cx),
                }
            })
            .ok();
        })
        .detach()
    }
    pub fn save_config(&mut self, cx: &mut Context<Self>) {
        self.edit_name = self.name_input.read(cx).value().to_string();
        self.edit_content = self.content_input.read(cx).value().to_string();
        let name = self.edit_name.trim().to_string();
        if name.is_empty() {
            self.set_status_message("配置名称不能为空".to_string(), MessageLevel::Error, cx);
            return;
        }
        if !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            self.set_status_message(
                "配置名称只能包含字母、数字、下划线和连字符".to_string(),
                MessageLevel::Error,
                cx,
            );
            return;
        }
        if self.edit_content.trim().is_empty() {
            self.set_status_message("配置内容不能为空".to_string(), MessageLevel::Error, cx);
            return;
        }
        let original = match &self.page {
            Page::ConfigEditor { original_name } => original_name.clone(),
            _ => return,
        };
        if original.as_ref() != Some(&name) && config::config_exists(&name) {
            self.set_status_message(format!("配置 '{name}' 已存在"), MessageLevel::Error, cx);
            return;
        }
        if original
            .as_ref()
            .is_some_and(|n| self.running.contains_key(n))
        {
            self.set_status_message("请先停止实例再编辑配置".into(), MessageLevel::Warning, cx);
            return;
        }
        if let Some(n) = &original {
            if config::find(n)
                .and_then(|m| ClientProcess::lookup(&m))
                .map_or(true, |p| p.is_some())
                || self.busy(n)
                || config::read_config_content(n).ok() != self.panel.original
            {
                return self.set_status_message(
                    "配置已被修改或正忙，请重新打开".into(),
                    MessageLevel::Warning,
                    cx,
                );
            }
        }
        match config::save_with_source(
            &name,
            &self.edit_content,
            self.edit_auto_start,
            original.as_deref(),
        ) {
            Ok(()) => {
                if let Some(old) = original.filter(|old| old != &name) {
                    if let Err(err) = config::delete_config(&old) {
                        self.reload_configs(cx);
                        self.set_status_message(
                            format!("新配置已保存，删除旧配置失败：{err}"),
                            MessageLevel::Warning,
                            cx,
                        );
                        return;
                    }
                }
                self.reload_configs(cx);
                self.switch_page_with_message(
                    Page::ConfigList,
                    format!("配置 '{}' 保存成功", name),
                    MessageLevel::Success,
                    cx,
                );
            }
            Err(e) => {
                self.set_status_message(format!("保存失败：{}", e), MessageLevel::Error, cx);
            }
        }
    }

    pub fn delete_config(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.busy(name)
            || self.running.contains_key(name)
            || config::find(name)
                .and_then(|m| ClientProcess::lookup(&m))
                .map_or(true, |p| p.is_some())
        {
            return self.set_status_message(
                "请先停止实例并确认进程状态".into(),
                MessageLevel::Warning,
                cx,
            );
        }
        match config::delete_config(name) {
            Ok(()) => {
                log::info!("配置 '{}' 已删除", name);
                self.reload_configs(cx);
                self.set_status_message(
                    format!("配置 '{}' 已删除", name),
                    MessageLevel::Success,
                    cx,
                );
            }
            Err(e) => {
                log::error!("删除配置 '{}' 失败: {}", name, e);
                self.set_status_message(format!("删除失败：{}", e), MessageLevel::Error, cx);
            }
        }
    }

    /// 复制配置：以源配置的 toml 内容创建一个新配置，名称自动追加 -copy 后缀
    pub fn duplicate_config(&mut self, name: &str, cx: &mut Context<Self>) {
        let content = match config::read_config_content(name) {
            Ok(c) => c,
            Err(e) => {
                log::error!("复制配置 '{}' 失败: {}", name, e);
                self.set_status_message(format!("复制失败：{}", e), MessageLevel::Error, cx);
                return;
            }
        };

        // 继承源配置的元数据（自启动、服务器地址、代理列表）
        let source_meta = self.configs.iter().find(|c| c.name == name).cloned();
        let auto_start = source_meta.as_ref().map(|m| m.auto_start).unwrap_or(false);
        // 生成不重复的新名称：xxx-copy、xxx-copy-2、xxx-copy-3 ...
        let mut new_name = format!("{}-copy", name);
        if config::config_exists(&new_name) {
            let mut i = 2;
            while config::config_exists(&format!("{}-copy-{}", name, i)) {
                i += 1;
            }
            new_name = format!("{}-copy-{}", name, i);
        }

        match config::save_with_source(&new_name, &content, auto_start, Some(name)) {
            Ok(()) => {
                log::info!("配置 '{}' 已复制为 '{}'", name, new_name);
                self.reload_configs(cx);
                self.set_status_message(
                    format!("已复制配置为 '{}'", new_name),
                    MessageLevel::Success,
                    cx,
                );
            }
            Err(e) => {
                log::error!("复制配置 '{}' 失败: {}", name, e);
                self.set_status_message(format!("复制失败：{}", e), MessageLevel::Error, cx);
            }
        }
    }

    pub fn busy(&self, name: &str) -> bool {
        self.pending.contains_key(name)
            || self.is_processing
            || self.updates.downloading.is_some_and(|client| {
                self.configs
                    .iter()
                    .any(|m| m.client == client && m.name == name)
            })
    }
    pub fn act(&mut self, name: &str, action: crate::manager::Action, cx: &mut Context<Self>) {
        if self.busy(name) {
            return;
        }
        let n = name.to_owned();
        self.pending.insert(n.clone(), action);
        self.failed.remove(name);
        self.generation += 1;
        cx.notify();
        let key = n.clone();
        let task = cx.background_spawn(async move { crate::manager::dispatch(&key, action) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |v, cx| {
                v.generation += 1;
                v.pending.remove(&n);
                match result {
                    Ok(Some(p)) => {
                        v.running.insert(n.clone(), p);
                        v.connection.insert(n, "运行中".into());
                    }
                    Ok(None) => {
                        v.running.remove(&n);
                        v.connection.remove(&n);
                    }
                    Err(e) => {
                        v.failed
                            .insert(n.clone(), format!("{}失败", action.label()));
                        v.set_status_message(format!("{n}：{e:#}"), MessageLevel::Error, cx);
                    }
                }
                if v.closing && v.pending.is_empty() {
                    v.closing = false;
                    if v.running.is_empty() {
                        cx.quit();
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn service_action(&mut self, action: &'static str, cx: &mut Context<Self>) {
        if self.is_processing || !self.pending.is_empty() || self.updates.downloading.is_some() {
            return;
        }
        self.is_processing = true;
        cx.notify();
        self.generation += 1;
        self.service_status = match action {
            "start" => PreCheckResult::Starting,
            "stop" => PreCheckResult::Stopping,
            "restart" | "repair" => PreCheckResult::Pending,
            _ => self.service_status,
        };
        let task = cx.background_spawn(async move {
            log::info!("开始执行 Windows 服务操作 {action}");
            let result = service::manage(action);
            match &result {
                Ok(()) => log::info!("Windows 服务操作 {action} 已完成"),
                Err(e) => log::error!("Windows 服务操作 {action} 失败：{e:#}"),
            }
            result
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |v, cx| {
                v.is_processing = false;
                v.generation += 1;
                v.service_status = service::read_status();
                if result.is_ok() && action == "uninstall" {
                    v.process_guard = false;
                    let mut settings = config::load_settings();
                    settings.process_guard = false;
                    if let Err(e) = config::save_settings(&settings) {
                        v.set_status_message(e.to_string(), MessageLevel::Error, cx);
                        return;
                    }
                }
                if result.is_err() && action == "delay" {
                    let mut s = config::load_settings();
                    s.delayed = !s.delayed;
                    let _ = config::save_settings(&s);
                }
                match result {
                    Ok(()) if v.service_display() == service::ServiceDisplay::Interrupted => v
                        .set_status_message(
                            "服务已停止，进程守护已中断".into(),
                            MessageLevel::Warning,
                            cx,
                        ),
                    Ok(()) => v.set_status_message(
                        format!("服务操作完成 · {}", v.service_display().label()),
                        MessageLevel::Success,
                        cx,
                    ),
                    Err(e) => v.set_status_message(
                        format!("服务操作失败：{e:#}"),
                        MessageLevel::Error,
                        cx,
                    ),
                }
            })
            .ok();
        })
        .detach();
    }
    pub fn start_health_monitor(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            let Ok((generation, details, paused)) = this.update(cx, |v, _| {
                (v.generation, v.panel.detail.clone(), v.panel.paused)
            }) else {
                break;
            };
            let snapshot = cx
                .background_spawn(async move {
                    std::thread::sleep(Duration::from_millis(950));
                    crate::dashboard::snapshot(details, paused)
                })
                .await;
            if this
                .update(cx, |v, cx| {
                    if generation == v.generation {
                        v.apply_snapshot(snapshot, cx)
                    }
                })
                .is_err()
            {
                break;
            }
        })
        .detach();
    }
}

impl gpui::Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui::component::WindowExt;
        if !window.has_active_dialog(cx) && !self.validating && !self.panel.file_busy {
            self.check_schedule(window, cx);
        }
        let sb = sidebar::render(self, cx);
        let content = if self.panel.detail.is_some() {
            crate::dashboard::detail(self, cx)
        } else {
            match &self.page {
                Page::ConfigList => {
                    pages::config_list::render(self, window.viewport_size().height.into(), cx)
                }
                Page::ConfigEditor { .. } => pages::config_editor::render(self, cx),
                Page::Settings => pages::settings::render(self, cx),
            }
        };
        div()
            .flex()
            .flex_row()
            .size_full()
            .bg(cx.theme().background)
            .child(sb)
            .child(div().w(px(1.0)).h_full().bg(cx.theme().border))
            .child(content)
    }
}

pub fn run_app(pre_check: PreCheckResult) {
    let app = gpui::application().with_assets(crate::icons::AppAssets);
    app.run(move |cx: &mut App| {
        gpui::init(cx);
        theme::load_all_themes(cx);
        let saved_theme = theme::load_theme_preference();
        theme::apply_theme(&saved_theme, cx);
        let count = config::load_configs().map_or(0, |list| list.len());
        // Leave room for the native title bar and borders outside the client area.
        let available = cx
            .primary_display()
            .map_or(0., |d| f32::from(d.visible_bounds().size.height) - 56.);
        let height = pages::config_list::initial_height(count, available);
        let bounds = Bounds::centered(None, size(px(1050.), px(height)), cx);
        let init = pre_check.clone();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(1024.), px(pages::config_list::min_height()))),
                titlebar: Some(TitlebarOptions {
                    title: Some(SharedString::from("FrpDesk")),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                crate::tray::attach(window);
                let name_input = cx.new(|cx| InputState::new(window, cx));
                let content_input = cx.new(|cx| EditorState::new(window, cx).language("toml"));

                // 创建主题下拉选择
                let themes = theme::available_themes();
                let current = theme::current_theme_name();
                let theme_names: Vec<SharedString> =
                    themes.iter().map(|t| t.name.clone().into()).collect();
                let selected = themes.iter().position(|t| t.name == current);
                let selected_index = selected.map(|i| IndexPath::default().row(i));
                let theme_select =
                    cx.new(|cx| SelectState::new(theme_names, selected_index, window, cx));

                // 日志级别下拉
                let log_levels: Vec<SharedString> =
                    ["off", "error", "warn", "info", "debug", "trace"]
                        .iter()
                        .map(|s| SharedString::from(*s))
                        .collect();
                let current_level = config::load_settings().log_level.to_lowercase();
                let selected = log_levels
                    .iter()
                    .position(|s| s.to_string() == current_level);
                let selected_index = selected.map(|i| IndexPath::default().row(i));
                let log_level_select =
                    cx.new(|cx| SelectState::new(log_levels, selected_index, window, cx));

                let app_view = cx.new(|cx| {
                    let mut v = AppView::new(
                        init,
                        name_input,
                        content_input,
                        theme_select.clone(),
                        log_level_select.clone(),
                        window,
                        cx,
                    );
                    v.detect_versions(cx);
                    AppView::start_health_monitor(cx);
                    v
                });

                let entity = app_view.downgrade();
                window.on_window_should_close(cx, move |_, cx| {
                    entity
                        .update(cx, |view, cx| {
                            if view.updates.downloading.is_some()
                                || !view.pending.is_empty()
                                || view.is_processing
                            {
                                view.set_status_message(
                                    "操作进行中，请稍后退出".into(),
                                    MessageLevel::Warning,
                                    cx,
                                );
                                return false;
                            }
                            if config::load_settings().stop_on_exit && !view.running.is_empty() {
                                view.closing = true;
                                let names: Vec<_> = view.running.keys().cloned().collect();
                                for n in names {
                                    view.act(&n, crate::manager::Action::Stop, cx)
                                }
                                return false;
                            }
                            true
                        })
                        .unwrap_or(true)
                });
                cx.new(|cx| Root::new(app_view, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
