//! 设置页按使用场景分组，页签在当前会话中保留。
use crate::{
    app::AppView,
    config::{self, Client},
    dashboard::button,
    message,
    service::{PreCheckResult, ServiceDisplay},
};
use gpui::component::{
    button::{Button, ButtonVariants},
    scroll::ScrollableElement,
    select::Select,
    spinner::Spinner,
    switch::Switch,
    tab::TabBar,
    ActiveTheme, Disableable, Sizable, Size,
};
use gpui::{div, prelude::*, px, App, Div, FontWeight};

#[derive(Clone, Copy, Default, PartialEq)]
pub enum SettingsTab {
    #[default]
    General,
    Clients,
    Service,
}

pub fn render(view: &mut AppView, cx: &Context<AppView>) -> gpui::AnyElement {
    use SettingsTab::*;
    let tabs = TabBar::new("settings-tabs")
        .underline()
        .children(["常规", "客户端与更新", "Windows 服务"])
        .selected_index(view.settings_tab as usize)
        .on_click(cx.listener(|v, i: &usize, _, cx| {
            v.settings_tab = [General, Clients, Service][*i];
            cx.notify();
        }));
    let body = match view.settings_tab {
        General => general(view, cx),
        Clients => clients(view, cx),
        Service => service(view, cx),
    };
    let column = || {
        div()
            .w_full()
            .max_w(px(944.))
            .px(px(32.))
            .flex()
            .flex_col()
            .flex_shrink_0()
    };
    div()
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .bg(cx.theme().background)
        .text_color(cx.theme().foreground)
        .text_sm()
        .flex()
        .flex_col()
        .items_center()
        .child(
            column()
                .pt_6()
                .gap_y_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_xl().font_weight(FontWeight::BOLD).child("设置"))
                        .when_some(
                            view.updates
                                .downloading
                                .filter(|_| view.settings_tab != Clients),
                            |d, client| {
                                d.child(
                                    button(
                                        "return-download",
                                        format!("{} · {}%", client.label(), view.updates.percent),
                                    )
                                    .on_click(cx.listener(
                                        |v, _, _, cx| {
                                            v.settings_tab = Clients;
                                            cx.notify();
                                        },
                                    )),
                                )
                            },
                        ),
                )
                .child(tabs),
        )
        .child(
            div()
                .w_full()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .overflow_y_scrollbar()
                .child(column().pt_5().pb_8().child(body)),
        )
        .when_some(view.status_message.clone(), |el, msg| {
            el.child(message::toast(&view.status_level, &msg, cx.theme()))
        })
        .into_any_element()
}

fn stack() -> Div {
    div().flex().flex_col().gap_y_5().flex_shrink_0()
}
fn section(title: &'static str, content: Div) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_y_2()
        .flex_shrink_0()
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(content)
}
fn card(cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded_lg()
        .border_1()
        .border_color(cx.theme().border)
        .px_5()
}
fn divider(cx: &App) -> Div {
    div().h(px(1.)).bg(cx.theme().border).flex_shrink_0()
}
fn line() -> Div {
    div().flex().items_center().gap_x_3()
}
fn row(
    title: impl IntoElement,
    description: impl IntoElement,
    control: impl IntoElement,
    cx: &App,
) -> Div {
    line()
        .min_h(px(72.))
        .py_3()
        .gap_x_6()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_y_1()
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(description),
                ),
        )
        .child(line().flex_shrink_0().child(control))
}

fn busy(v: &AppView) -> bool {
    v.is_processing || !v.pending.is_empty() || v.updates.downloading.is_some()
}

#[derive(Clone, Copy)]
enum Preference {
    Tray,
    Exit,
    Notify,
    Delay,
}

fn preference(
    pref: Preference,
    disabled: bool,
    s: &config::AppSettings,
    cx: &Context<AppView>,
) -> Div {
    use Preference::*;
    let (id, title, hint, value) = match pref {
        Tray => (
            "tray",
            "关闭到托盘",
            "关闭窗口时保留 FrpDesk，可从系统托盘重新打开。",
            s.tray,
        ),
        Exit => (
            "exit",
            "退出时停止实例",
            "完全退出 FrpDesk 时停止运行中的客户端。",
            s.stop_on_exit,
        ),
        Notify => (
            "notify",
            "异常通知",
            "客户端出现异常时显示系统通知。",
            s.notifications,
        ),
        Delay => (
            "delay",
            "延迟自启",
            "让 Windows 在开机后延迟启动服务，注册服务后生效。",
            s.delayed,
        ),
    };
    row(
        title,
        hint,
        Switch::new(id)
            .accessibility_label(title)
            .checked(value)
            .disabled(disabled)
            .on_click(cx.listener(move |v, checked: &bool, _, cx| {
                let mut s = config::load_settings();
                match pref {
                    Tray => s.tray = *checked,
                    Exit => s.stop_on_exit = *checked,
                    Notify => s.notifications = *checked,
                    Delay => s.delayed = *checked,
                }
                if let Err(e) = config::save_settings(&s) {
                    v.feedback(Err(e), cx);
                    return;
                }
                match pref {
                    Tray => crate::tray::set_hide(s.tray),
                    Delay if v.service_status.registered() => v.service_action("delay", cx),
                    _ => {}
                }
                cx.notify();
            })),
        cx,
    )
}

fn general(v: &AppView, cx: &Context<AppView>) -> Div {
    let s = config::load_settings();
    let open = Button::new("btn-open-logs")
        .label("打开日志目录")
        .on_click(cx.listener(|v, _, _, cx| {
            let result = std::env::current_exe().and_then(|path| {
                std::process::Command::new("explorer")
                    .arg(path.with_file_name("logs"))
                    .spawn()
            });
            if let Err(e) = result {
                v.feedback(Err(e.into()), cx);
            }
        }));
    stack()
        .child(section(
            "外观",
            card(cx).child(row(
                "界面主题",
                "选择主题后立即应用。",
                div().w(px(196.)).child(Select::new(&v.theme_select)),
                cx,
            )),
        ))
        .child(section(
            "窗口与通知",
            card(cx)
                .child(preference(Preference::Tray, busy(v), &s, cx))
                .child(divider(cx))
                .child(preference(Preference::Exit, busy(v), &s, cx))
                .child(divider(cx))
                .child(preference(Preference::Notify, busy(v), &s, cx)),
        ))
        .child(section(
            "日志",
            card(cx).child(row(
                "日志级别",
                "控制 FrpDesk 运行日志的详细程度。",
                line()
                    .child(open)
                    .child(div().w(px(196.)).child(Select::new(&v.log_level_select))),
                cx,
            )),
        ))
}

fn clients(v: &AppView, cx: &Context<AppView>) -> Div {
    let schedule = TabBar::new("schedule")
        .segmented()
        .children(["仅手动", "启动时", "每天"])
        .selected_index(config::load_settings().update_check.min(2) as usize)
        .on_click(cx.listener(|v, i: &usize, _, cx| {
            let mut s = config::load_settings();
            if s.update_check == *i as u8 {
                return;
            }
            s.update_check = *i as u8;
            s.last_check = 0;
            if let Err(e) = config::save_settings(&s) {
                v.feedback(Err(e), cx);
                return;
            }
            v.updates.next_check = None;
            cx.notify();
        }));
    stack()
        .child(section(
            "客户端版本",
            card(cx)
                .child(client_row(Client::Frpc, v, cx))
                .child(divider(cx))
                .child(client_row(Client::Rathole, v, cx))
                .when(v.updates.catalogs.is_empty(), |d| {
                    d.child(divider(cx)).child(
                        div()
                            .py_3()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("获取版本或检查更新后，可选择历史稳定版并下载到本地。"),
                    )
                }),
        ))
        .child(section(
            "自动检查",
            card(cx).child(row(
                "检查更新",
                "发现新版本时先询问，确认后再安装。",
                schedule,
                cx,
            )),
        ))
}

fn client_row(client: Client, v: &AppView, cx: &Context<AppView>) -> Div {
    let state = &v.updates;
    let disabled = busy(v) || state.checking.is_some();
    let name = client.label();
    let version = state
        .versions
        .get(&client)
        .map(String::as_str)
        .unwrap_or("检测中");
    let installed = version != "未安装" && version != "检测中";
    let mut actions = line();
    if state.downloading == Some(client) {
        actions = actions
            .child(Spinner::new())
            .child(if state.installing {
                "切换中".into()
            } else {
                format!("{}% · {} KB/s", state.percent, state.speed)
            })
            .when(!state.installing, |d| {
                d.child(
                    button("cancel-download", "取消").on_click(cx.listener(|v, _, _, _| {
                        v.updates
                            .cancel
                            .store(true, std::sync::atomic::Ordering::Relaxed)
                    })),
                )
            });
    } else {
        actions = actions
            .when(state.checking == Some(client), |d| d.child(Spinner::new()))
            .child(
                Button::new(format!("check-{name}"))
                    .disabled(disabled || version == "检测中")
                    .label(if installed {
                        "检查更新"
                    } else {
                        "获取版本"
                    })
                    .on_click(cx.listener(move |v, _, w, cx| v.check_versions(client, w, cx))),
            );
    }
    let mut panel = div().flex().flex_col().child(row(
        name,
        if version.starts_with('v') {
            format!("默认版本  {version}")
        } else {
            version.into()
        },
        actions,
        cx,
    ));
    if let Some(list) = state
        .catalogs
        .get(&client)
        .filter(|_| state.downloading != Some(client))
    {
        panel = panel.child(row(
            "选择版本",
            "仅缓存会保留当前默认版本，可在实例详情中指定版本。",
            line()
                .child(div().w(px(154.)).child(Select::new(&list.select)))
                .child(
                    Button::new(format!("cache-{name}"))
                        .disabled(disabled)
                        .label("仅缓存")
                        .on_click(cx.listener(move |v, _, _, cx| v.cache_selected(client, cx))),
                )
                .child(
                    Button::new(format!("install-{name}"))
                        .primary()
                        .disabled(disabled)
                        .label(if installed {
                            "切换版本"
                        } else {
                            "下载安装"
                        })
                        .on_click(
                            cx.listener(move |v, _, w, cx| v.install_selected(client, w, cx)),
                        ),
                ),
            cx,
        ));
    }
    let cached = client.versions();
    if !cached.is_empty() {
        let mut versions = line().flex_wrap().gap_2().pb_4().child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("本地缓存"),
        );
        for ver in cached {
            versions = versions.child(
                Button::new(format!("use-{name}-{ver}"))
                    .with_size(Size::Small)
                    .disabled(disabled)
                    .label(format!("v{ver}"))
                    .tooltip("切换为默认版本")
                    .on_click(
                        cx.listener(move |v, _, w, cx| v.use_cached(client, ver.clone(), w, cx)),
                    ),
            );
        }
        panel = panel.child(versions);
    }
    panel
}

fn service(v: &AppView, cx: &Context<AppView>) -> Div {
    let mode = v.service_display();
    let registered = v.service_status.registered();
    let disabled = busy(v) || v.service_status.busy();
    let action = |id: &'static str, label: &'static str| {
        Button::new(id)
            .label(label)
            .disabled(disabled)
            .on_click(cx.listener(move |v, _, _, cx| {
                let confirmed = match id {
                    "install" | "repair" => confirm_service(),
                    "uninstall" => {
                        rfd::MessageDialog::new()
                            .set_title("注销 Windows 服务？")
                            .set_description("将停用进程守护和开机启动，已运行的客户端将继续运行。")
                            .set_buttons(rfd::MessageButtons::OkCancel)
                            .show()
                            == rfd::MessageDialogResult::Ok
                    }
                    _ => true,
                };
                if confirmed {
                    v.service_action(id, cx);
                }
            }))
    };
    let controls = line().when(v.is_processing, |d| d.child(Spinner::new()));
    let controls = if !registered {
        controls.child(action("install", "注册服务").primary())
    } else if v.service_status == PreCheckResult::Running {
        controls
            .child(action("restart", "重启服务"))
            .child(action("stop", "停止服务"))
    } else {
        controls.child(
            action(
                "start",
                match mode {
                    ServiceDisplay::Interrupted => "恢复守护",
                    ServiceDisplay::AutoStart => "立即执行自启",
                    _ => "启动服务",
                },
            )
            .primary(),
        )
    };
    let status = card(cx).child(row(
        super::service_badge(mode, cx),
        mode.hint(),
        controls,
        cx,
    ));
    let guard = Switch::new("switch-process-guard")
        .accessibility_label("进程守护")
        .checked(v.process_guard)
        .disabled(!registered || disabled)
        .on_click(cx.listener(|v, _, _, cx| v.toggle_process_guard(cx)));
    let options = card(cx)
        .child(row(
            "进程守护",
            if registered {
                "开启时立即启动自启实例，异常退出后自动重试。关闭守护不会停止客户端。"
            } else {
                "请先注册服务，再开启进程守护。"
            },
            guard,
            cx,
        ))
        .child(divider(cx))
        .child(preference(
            Preference::Delay,
            disabled,
            &config::load_settings(),
            cx,
        ));
    stack()
        .child(section("服务状态", status))
        .child(section("启动与守护", options))
        .when(registered, |d| {
            d.child(section(
                "服务维护",
                card(cx)
                    .child(row(
                        "修复服务",
                        div()
                            .when(v.panel.path_changed, |d| d.text_color(cx.theme().danger))
                            .child(if v.panel.path_changed {
                                "服务路径不一致或不可读，请检查后修复。"
                            } else {
                                "使用当前程序路径重新配置服务账户、启动参数和恢复策略。"
                            }),
                        action("repair", "修复服务"),
                        cx,
                    ))
                    .child(divider(cx))
                    .child(row(
                        "注销服务",
                        "停用开机启动和进程守护，已运行的客户端将继续运行。",
                        action("uninstall", "注销服务").danger(),
                        cx,
                    )),
            ))
        })
}

fn confirm_service() -> bool {
    rfd::MessageDialog::new().set_title("配置 FrpDesk Windows 服务").set_description("将注册或修复为 LocalService 账户，授权本程序文件的用户所有者和管理员控制实例，允许服务读取程序、bin 和 conf，并写入日志和运行记录。服务异常时自动恢复。请使用可信的独立安装目录。").set_buttons(rfd::MessageButtons::OkCancel).show()==rfd::MessageDialogResult::Ok
}
