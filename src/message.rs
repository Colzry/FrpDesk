//! 消息提示组件：悬浮在顶部中间，支持 info / success / warning / error 四种类型

use crate::icons::AppIcon;
use gpui::component::{IconNamed, ThemeColor};
use gpui::prelude::*;
use gpui::{div, img, px, SharedString};

/// 消息类型
#[derive(Clone, Debug, PartialEq)]
#[allow(dead_code)]
pub enum MessageLevel {
    Info,
    Success,
    Warning,
    Error,
}

/// 获取消息类型对应的图标路径
fn message_icon(level: &MessageLevel) -> SharedString {
    match level {
        MessageLevel::Info => AppIcon::InfoBlue.path(),
        MessageLevel::Success => AppIcon::CircleCheckGreen.path(),
        MessageLevel::Warning => AppIcon::InfoYellow.path(),
        MessageLevel::Error => AppIcon::CircleXRed.path(),
    }
}

/// 构建消息提示的 div，供各页面使用
pub fn toast(level: &MessageLevel, msg: &str, theme: &ThemeColor) -> gpui::Div {
    let icon_path = message_icon(level);

    div()
        .absolute()
        .top(px(16.0))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(
            div()
                .flex()
                .items_center()
                .gap_x(px(8.0))
                .px(px(16.0))
                .py(px(8.0))
                .rounded(px(6.0))
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .shadow_sm()
                .child(img(icon_path.as_ref()).w(px(16.0)).h(px(16.0)))
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.foreground)
                        .child(msg.to_string()),
                ),
        )
}

/// 在 GPUI 事件循环内确认，避免同步 Win32 对话框在点击回调期间重入窗口。
pub fn confirm(
    window: &mut gpui::Window,
    cx: &mut Context<crate::app::AppView>,
    title: &'static str,
    description: impl Into<SharedString>,
    ok_label: &'static str,
    accept: impl Fn(&mut crate::app::AppView, &mut Context<crate::app::AppView>) + 'static,
) {
    use gpui::component::{dialog::DialogButtonProps, WindowExt};
    let view = cx.weak_entity();
    let description = description.into();
    let accept = std::rc::Rc::new(accept);
    window.open_alert_dialog(cx, move |alert, _, _| {
        let view = view.clone();
        let accept = accept.clone();
        alert
            .title(title)
            .description(description.clone())
            .button_props(
                DialogButtonProps::default()
                    .ok_text(ok_label)
                    .cancel_text("取消")
                    .show_cancel(true),
            )
            .on_ok(move |_, _, cx| {
                let _ = view.update(cx, |v, cx| accept(v, cx));
                true
            })
    });
}
