//! 配置列表按窗口高度展示两行或三行，分页栏固定在底部。
use crate::config::ConfigMeta;
use crate::icons::AppIcon;
use crate::message;
use crate::message::MessageLevel;
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariant, ButtonVariants};
use gpui::component::dialog::DialogButtonProps;
use gpui::component::spinner::Spinner;
use gpui::component::{ActiveTheme, Disableable, Icon, Sizable, Size, WindowExt};
use gpui::prelude::*;
use gpui::{div, px, ClipboardItem, FontWeight};

use crate::app::AppView;

const COLUMNS: usize = 3;
const GAP: f32 = 16.;
const CARD_HEIGHT: f32 = 222.;
const MIN_CARD_HEIGHT: f32 = 202.;
const HEADER: f32 = 64.;
const TOOLBAR: f32 = 76.;
const FOOTER: f32 = 64.;

fn height_for(rows: usize, card: f32) -> f32 {
    HEADER + TOOLBAR + rows as f32 * card + (rows - 1) as f32 * GAP + FOOTER
}

pub fn min_height() -> f32 {
    height_for(2, MIN_CARD_HEIGHT)
}

pub fn initial_height(count: usize, available: f32) -> f32 {
    let rows = if count > COLUMNS * 2 && available >= height_for(3, MIN_CARD_HEIGHT) {
        3
    } else {
        2
    };
    height_for(rows, CARD_HEIGHT)
        .min(available)
        .max(min_height())
}

struct Page {
    capacity: usize,
    card_height: f32,
    index: usize,
    total: usize,
    start: usize,
    end: usize,
}

impl Page {
    fn new(height: f32, count: usize, anchor: usize) -> Self {
        let rows = if height >= height_for(3, MIN_CARD_HEIGHT) {
            3
        } else {
            2
        };
        let capacity = COLUMNS * rows;
        let card_height = ((height - HEADER - TOOLBAR - FOOTER - (rows - 1) as f32 * GAP)
            / rows as f32)
            .floor()
            .clamp(MIN_CARD_HEIGHT, CARD_HEIGHT);
        let total = count.div_ceil(capacity).max(1);
        let index = (anchor / capacity).min(total - 1);
        let start = index * capacity;
        Self {
            capacity,
            card_height,
            index,
            total,
            start,
            end: (start + capacity).min(count),
        }
    }
}

pub fn render(view: &mut AppView, height: f32, cx: &mut Context<AppView>) -> gpui::AnyElement {
    let configs = view.filtered(cx);
    let page = Page::new(height, configs.len(), view.config_offset);
    // Keep the previously visible item in view across changes from 6 to 9 and back.
    if view.config_offset >= configs.len() {
        view.config_offset = page.start;
    }
    // 顶部标题栏
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .px(px(24.0))
        .h(px(HEADER))
        .flex_shrink_0()
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::BOLD)
                .text_color(cx.theme().foreground)
                .child("配置列表"),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_x(px(8.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("共 {} 个配置", view.configs.len())),
                )
                .child(
                    Button::new("add-rathole")
                        .label("+ rathole")
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.open_add_config("", crate::config::RATHOLE_TEMPLATE, window, cx)
                        })),
                )
                .child(
                    Button::new("btn-add-config")
                        .primary()
                        .icon(AppIcon::Plus)
                        .label("frpc")
                        .on_click(cx.listener(|view, _event, window, cx| {
                            view.open_add_config("", crate::config::FRPC_TEMPLATE, window, cx);
                        })),
                ),
        );

    let mut grid = div()
        .grid()
        .grid_cols(COLUMNS as u16)
        .gap(px(GAP))
        .px(px(24.));
    for meta in &configs[page.start..page.end] {
        let card = render_config_card(
            meta,
            view.running.contains_key(&meta.name),
            page.card_height,
            view,
            cx,
        );
        grid = grid.child(card);
    }
    let body = div()
        .flex_1()
        .min_h_0()
        .id("config-list-scroll")
        .overflow_y_scroll()
        .when_else(
            configs.is_empty(),
            |el| {
                el.flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(if view.configs.is_empty() {
                        "点击右上角的 frpc 或 rathole 添加配置"
                    } else {
                        "没有符合筛选条件的配置"
                    })
            },
            |el| el.child(grid),
        );

    let pagination = pagination(page, view.is_processing, cx);
    let content = div()
        .flex()
        .flex_col()
        .size_full()
        .bg(cx.theme().background)
        .child(header)
        .child(crate::dashboard::toolbar(view, cx))
        .child(body)
        .child(pagination);
    div()
        .relative()
        .flex_1()
        .h_full()
        .child(content)
        .when_some(view.status_message.clone(), |el, msg| {
            el.child(message::toast(&view.status_level, &msg, cx.theme()))
        })
        .into_any_element()
}

fn pagination(page: Page, processing: bool, cx: &Context<AppView>) -> gpui::Div {
    let mut nav = div().flex().items_center().gap_x_2().child(
        Button::new("btn-prev-page")
            .label("上一页")
            .disabled(page.index == 0)
            .on_click(cx.listener(move |v, _, _, cx| {
                v.config_offset = page.start.saturating_sub(page.capacity);
                cx.notify();
            })),
    );
    let first = page
        .index
        .saturating_sub(2)
        .min(page.total.saturating_sub(5));
    for index in first..(first + 5).min(page.total) {
        let offset = index * page.capacity;
        nav = nav.child(
            Button::new(format!("config-page-{index}"))
                .label((index + 1).to_string())
                .min_w(px(32.))
                .when(index == page.index, |b| b.primary())
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.config_offset = offset;
                    cx.notify();
                })),
        );
    }
    let nav = nav.child(
        Button::new("btn-next-page")
            .label("下一页")
            .disabled(page.index + 1 == page.total)
            .on_click(cx.listener(move |v, _, _, cx| {
                v.config_offset = page.end;
                cx.notify();
            })),
    );
    div()
        .h(px(FOOTER))
        .flex_shrink_0()
        .px(px(24.))
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex()
                .items_center()
                .gap_x_2()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(format!(
                    "每页 {} 个  ·  第 {} / {} 页",
                    page.capacity,
                    page.index + 1,
                    page.total
                ))
                .when(processing, |d| d.child(Spinner::new()).child("处理中…")),
        )
        .child(nav)
}

fn render_config_card(
    meta: &ConfigMeta,
    is_running: bool,
    card_height: f32,
    view: &AppView,
    cx: &mut Context<AppView>,
) -> gpui::AnyElement {
    let name = meta.name.clone();
    let name_for_action = name.clone();
    let name_for_edit = name.clone();
    let name_for_delete = name.clone();
    let name_for_copy = name.clone();

    let busy = view.busy(&name);
    let status_text = if let Some(act) = view.pending.get(&name) {
        format!("{}中", act.label())
    } else {
        view.failed
            .get(&name)
            .or_else(|| view.connection.get(&name))
            .cloned()
            .unwrap_or("已停止".into())
    };
    let n = name.clone();
    let fav = meta.clone();
    let select = name.clone();
    let version = meta
        .version
        .as_ref()
        .map(|v| format!("v{v}"))
        .or_else(|| view.updates.versions.get(&meta.client).cloned())
        .unwrap_or("默认".into());
    let elapsed = view
        .running
        .get(&name)
        .map(|p| format!(" · {}m", p.uptime() / 60))
        .unwrap_or_default();
    let status_color = if view.failed.contains_key(&name) || status_text == "连接异常" {
        cx.theme().danger
    } else if is_running {
        cx.theme().success
    } else {
        cx.theme().muted_foreground
    };

    let server_addr_display = if meta.server_addr.is_empty() {
        "未配置服务器".to_string()
    } else {
        meta.server_addr.clone()
    };
    let server_addr_raw = meta.server_addr.clone();
    let can_copy = !server_addr_raw.is_empty();

    // 构建代理显示数据
    let mut proxy_items: Vec<(String, String, String)> = Vec::new();
    for proxy in meta.proxies.iter().take(2) {
        let ptype = if proxy.proxy_type.is_empty() {
            "tcp".to_string()
        } else {
            proxy.proxy_type.clone()
        };
        let local = proxy
            .local_port
            .map(|p| p.to_string())
            .unwrap_or_else(|| "?".to_string());
        let remote = proxy
            .remote_port
            .map(|p| p.to_string())
            .unwrap_or_else(|| "?".to_string());
        proxy_items.push((ptype, local, remote));
    }
    let has_more = meta.proxies.len() > 2;
    let proxy_empty = meta.proxies.is_empty();

    div()
        .min_w_0()
        .w_full()
        .h(px(card_height))
        .rounded(px(8.0))
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().sidebar)
        .px(px(12.))
        .py(px(if card_height < CARD_HEIGHT { 8. } else { 12. }))
        .flex()
        .flex_col()
        .gap_y(px(4.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                // 悬停标题栏时显示复制按钮
                .group(format!("cfg-title-{}", name))
                .child(
                    div()
                        .flex_1()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(cx.theme().foreground)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(name.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_x(px(6.0))
                        .child(
                            div()
                                .invisible()
                                .group_hover(format!("cfg-title-{}", name), |s| s.visible())
                                .child(
                                    Button::new(format!("btn-copy-config-{}", name))
                                        .ghost()
                                        .with_size(Size::XSmall)
                                        .tooltip("复制配置")
                                        .icon(AppIcon::CopyPlus)
                                        .on_click(cx.listener(move |view, _event, _window, cx| {
                                            view.duplicate_config(&name_for_copy, cx);
                                        })),
                                ),
                        )
                        .child(div().text_xs().text_color(status_color).child(format!(
                            "{} · {}",
                            meta.client.label(),
                            status_text
                        )))
                        .child(
                            div()
                                .w(px(8.0))
                                .h(px(8.0))
                                .rounded(px(4.0))
                                .bg(status_color),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_x_1()
                .child(
                    Button::new(format!("sel-{name}"))
                        .with_size(Size::XSmall)
                        .ghost()
                        .label(if view.panel.selected.contains(&name) {
                            "☑"
                        } else {
                            "☐"
                        })
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if !v.panel.selected.insert(select.clone()) {
                                v.panel.selected.remove(&select);
                            }
                            cx.notify()
                        })),
                )
                .child(
                    Button::new(format!("fav-{name}"))
                        .with_size(Size::XSmall)
                        .ghost()
                        .label(if meta.favorite { "★" } else { "☆" })
                        .on_click(cx.listener(move |v, _, _, cx| {
                            let mut f = fav.clone();
                            f.favorite = !f.favorite;
                            if let Err(e) = crate::config::edit_meta(f) {
                                v.feedback(Err(e), cx)
                            }
                            v.reload_configs(cx)
                        })),
                )
                .child(
                    div()
                        .flex_1()
                        .text_xs()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{version}{elapsed} {}", meta.group)),
                )
                .child(
                    Button::new(format!("detail-{name}"))
                        .with_size(Size::XSmall)
                        .ghost()
                        .label("详情 / 日志")
                        .on_click(cx.listener(move |v, _, w, cx| v.show_detail(&n, w, cx))),
                ),
        )
        // 分割线
        .child(div().w_full().h(px(1.0)).bg(cx.theme().border))
        .child({
            let sa = server_addr_raw.clone();
            div().w_full().flex().justify_center().child(
                Button::new(format!("btn-copy-sa-{}", name))
                    .ghost()
                    .with_size(Size::XSmall)
                    .compact()
                    .tooltip("点击复制")
                    .label(server_addr_display)
                    .when(can_copy, |b| {
                        b.on_click(cx.listener(move |view, _event, _window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(sa.clone()));
                            view.set_status_message(
                                format!("已复制：{}", sa),
                                MessageLevel::Success,
                                cx,
                            );
                        }))
                    }),
            )
        })
        // 分割线
        .child(div().w_full().h(px(1.0)).bg(cx.theme().border))
        .child({
            let mut section = div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_y(px(2.0));

            if proxy_empty {
                section = section.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("无代理配置"),
                );
            } else {
                for (ptype, local, remote) in &proxy_items {
                    if meta.client == crate::config::Client::Rathole {
                        section = section.child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("{ptype} · 本地端口 {local}")),
                        );
                        continue;
                    }
                    let ptype = ptype.clone();
                    let local = local.clone();
                    let remote = remote.clone();
                    let sa = server_addr_raw.clone();
                    let remote_for_copy = remote.clone();
                    let btn_id = format!("btn-copy-remote-{}-{}-{}", name, ptype, local);
                    section = section.child(
                        div()
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_x(px(4.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(format!("{} {}", ptype, local)),
                                    )
                                    .child(
                                        Icon::new(AppIcon::ArrowRight)
                                            .text_color(cx.theme().muted_foreground)
                                            .with_size(Size::XSmall),
                                    ),
                            )
                            .child(
                                Button::new(btn_id)
                                    .ghost()
                                    .with_size(Size::XSmall)
                                    .compact()
                                    .tooltip("点击复制")
                                    .label(remote)
                                    .when(can_copy, |b| {
                                        b.on_click(cx.listener(move |view, _event, _window, cx| {
                                            let copy_text = format!("{}:{}", sa, remote_for_copy);
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy_text.clone(),
                                            ));
                                            view.set_status_message(
                                                format!("已复制：{}", copy_text),
                                                MessageLevel::Success,
                                                cx,
                                            );
                                        }))
                                    }),
                            ),
                    );
                }
                if has_more {
                    section = section.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("..."),
                    );
                }
            }

            section
        })
        // 分割线
        .child(div().w_full().h(px(1.0)).bg(cx.theme().border))
        .child({
            let border_color = cx.theme().border;
            let divider = || div().w(px(1.0)).h(px(16.0)).bg(border_color);
            let mut actions = div().flex().items_center().w_full();

            // 停止 / 启动
            actions = actions.child(div().flex_1().flex().justify_center().child(if is_running {
                Button::new(format!("btn-stop-{}", name))
                    .disabled(busy)
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .foreground(cx.theme().danger)
                            .hover(cx.theme().danger.opacity(0.15))
                            .active(cx.theme().danger.opacity(0.3)),
                    )
                    .tooltip("停止")
                    .icon(AppIcon::Square)
                    .on_click(cx.listener(move |view, _event, _window, cx| {
                        view.act(&name_for_action, crate::manager::Action::Stop, cx);
                    }))
                    .into_any_element()
            } else {
                Button::new(format!("btn-start-{}", name))
                    .disabled(busy)
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .foreground(cx.theme().success)
                            .hover(cx.theme().success.opacity(0.15))
                            .active(cx.theme().success.opacity(0.3)),
                    )
                    .tooltip("启动")
                    .icon(AppIcon::Play)
                    .on_click(cx.listener(move |view, _event, _window, cx| {
                        view.act(&name_for_action, crate::manager::Action::Start, cx);
                    }))
                    .into_any_element()
            }));

            // 重启（仅运行中的配置显示）
            if is_running {
                let name_for_restart = name.clone();
                actions = actions.child(divider()).child(
                    div().flex_1().flex().justify_center().child(
                        Button::new(format!("btn-restart-{}", name))
                            .disabled(busy)
                            .ghost()
                            .tooltip("重启")
                            .icon(AppIcon::RotateCcw)
                            .on_click(cx.listener(move |view, _event, _window, cx| {
                                view.act(&name_for_restart, crate::manager::Action::Restart, cx);
                            })),
                    ),
                );
            }

            actions = actions
                .child(divider())
                .child(
                    div().flex_1().flex().justify_center().child(
                        Button::new(format!("btn-edit-{}", name))
                            .disabled(busy || is_running)
                            .ghost()
                            .tooltip("编辑")
                            .icon(AppIcon::SquarePen)
                            .on_click(cx.listener(move |view, _event, window, cx| {
                                view.open_edit_config(&name_for_edit, window, cx);
                            })),
                    ),
                )
                .child(divider())
                .child(
                    div().flex_1().flex().justify_center().child(
                        Button::new(format!("btn-delete-{}", name))
                            .disabled(busy || is_running)
                            .ghost()
                            .tooltip("删除")
                            .icon(AppIcon::Trash)
                            .on_click(cx.listener(move |_view, _event, window, cx| {
                                // 弹窗确认后再删除
                                let entity = cx.entity();
                                let nc = name_for_delete.clone();
                                window.open_alert_dialog(cx, move |alert, _window, _cx| {
                                    let entity = entity.clone();
                                    let nc = nc.clone();
                                    alert
                                        .title("删除配置？")
                                        .description(format!(
                                            "确定要删除配置 '{}' 吗？此操作不可恢复。",
                                            nc
                                        ))
                                        .button_props(
                                            DialogButtonProps::default()
                                                .ok_text("删除")
                                                .ok_variant(ButtonVariant::Danger)
                                                .cancel_text("取消")
                                                .show_cancel(true),
                                        )
                                        .on_ok(move |_event, _window, cx| {
                                            entity
                                                .update(cx, |view, cx| view.delete_config(&nc, cx));
                                            true
                                        })
                                });
                            })),
                    ),
                );

            actions
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_complete_rows_with_footer() {
        for (count, available, expected, capacity) in [
            (0, 1080., 664., 6),
            (6, 1080., 664., 6),
            (7, 1080., 902., 9),
            (13, 842., 842., 9),
            (13, 841., 664., 6),
            (13, 624., 624., 6),
        ] {
            let height = initial_height(count, available);
            assert_eq!(height, expected);
            let page = Page::new(height, count, 0);
            assert_eq!(page.capacity, capacity);
            assert!(height_for(capacity / COLUMNS, page.card_height) <= height);
        }
    }

    #[test]
    fn paging_does_not_skip_or_duplicate_configs() {
        for (height, capacity) in [(664., 6), (902., 9)] {
            for count in 0usize..=100 {
                let mut anchor = 0;
                let mut visited = vec![];
                for index in 0..count.div_ceil(capacity).max(1) {
                    let page = Page::new(height, count, anchor);
                    assert_eq!(page.index, index);
                    assert_eq!(page.total, count.div_ceil(capacity).max(1));
                    visited.extend(page.start..page.end);
                    anchor = page.end;
                }
                assert_eq!(visited, (0..count).collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn resizing_and_removing_the_last_item_keep_a_valid_page() {
        let page = Page::new(902., 13, 12);
        assert_eq!((page.start, page.end), (9, 13));
        let page = Page::new(664., 12, 12);
        assert_eq!((page.start, page.end), (6, 12));
        let page = Page::new(664., 0, 12);
        assert_eq!((page.start, page.end, page.total), (0, 0, 1));
    }
}
