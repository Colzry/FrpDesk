//! 页面模块

pub mod config_editor;
pub mod config_list;
pub mod settings;

use crate::service::ServiceDisplay;
use gpui::{component::ActiveTheme, div, prelude::*, px};

pub fn service_badge(mode: ServiceDisplay, cx: &gpui::App) -> impl IntoElement {
    use ServiceDisplay::*;
    let theme = cx.theme();
    let color = match mode {
        Off | Interrupted => theme.danger,
        Guarding => theme.success,
        AutoStart | DelayedAutoStart | DelayedGuardStopped | Manual => theme.warning,
        Starting | Stopping | Launching | Changing => theme.info,
        Unknown => theme.muted_foreground,
    };
    div()
        .flex()
        .items_center()
        .gap_x(px(6.))
        .text_xs()
        .whitespace_nowrap()
        .text_color(color)
        .child(div().size(px(8.)).rounded_full().bg(color))
        .child(mode.label())
}
