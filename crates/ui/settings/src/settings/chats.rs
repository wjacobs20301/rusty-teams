use crate::views::widgets::icon;
use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use teams_core::{ChatSection, ChatSettingChange};

use super::account::{DENSITY, ENTER_KEY, Labeled, account_select, label_of};
use crate::app_state::{AppState, Selection, selection_title};
use crate::chat_settings_actions::ChannelPostOrder;
use crate::i18n::tr;
use crate::theme;
use crate::views::settings_rows::{Choice, caption, control_row, select, toggle_row};

const CHANNEL_POST_ORDER: [Labeled<ChannelPostOrder>; 2] = [
    Labeled {
        label: "settings.chats.channel_newest_first",
        value: ChannelPostOrder::NewestFirst,
    },
    Labeled {
        label: "settings.chats.channel_oldest_first",
        value: ChannelPostOrder::OldestFirst,
    },
];

pub fn render(app: &Entity<AppState>, cx: &App) -> Div {
    let state = app.read(cx);
    let combined = state.combined_chat_view();
    let show_chat_layout = state.mode.capabilities().teams_and_channels;
    let read_only = state.mode.read_only;
    let section_settings = &state.directory.section_settings;
    let message_previews = section_settings.enabled(ChatSection::MessagePreviews);
    let muted_section = section_settings.enabled(ChatSection::Muted);
    let settings = state.account_chat_settings();
    let markdown_mode = state.markdown_mode;
    let actions_on_right_click = state.actions_on_right_click;
    let channel_post_order = state.channel_post_order;
    let previews_app = app.clone();
    let (section_app, markdown_app, receipts_app, actions_app) =
        (app.clone(), app.clone(), app.clone(), app.clone());
    v_flex()
        .w_full()
        .child(caption(tr("settings.caption.chat_list")))
        .when(show_chat_layout, |panel| {
            let options = [
                ("settings.chats.combined", true),
                ("settings.chats.separate", false),
            ];
            let choices = options
                .into_iter()
                .map(|(label, enabled)| {
                    let app = app.clone();
                    Choice::new(tr(label), enabled == combined, move |cx| {
                        app.update(cx, |state, cx| {
                            state.set_chat_section(ChatSection::CombinedView, enabled, cx)
                        })
                    })
                })
                .collect();
            panel.child(control_row(
                tr("settings.chats.viewing_chats_channels"),
                tr("settings.chats.viewing_chats_channels_detail"),
                select(
                    "settings-chat-list-layout",
                    tr(if combined { options[0].0 } else { options[1].0 }),
                    read_only,
                    choices,
                ),
            ))
        })
        .child(
            toggle_row(
                "settings-message-previews",
                tr("sidebar.show_message_previews"),
                tr("settings.chats.read_from_account"),
                theme::text_muted(),
                message_previews,
            )
            .on_click(move |_, _, cx| {
                previews_app.update(cx, |state, cx| {
                    state.set_chat_section(ChatSection::MessagePreviews, !message_previews, cx)
                })
            }),
        )
        .child(
            toggle_row(
                "settings-muted-section",
                tr("settings.chats.muted_section"),
                tr("settings.chats.read_from_account"),
                theme::text_muted(),
                muted_section,
            )
            .on_click(move |_, _, cx| {
                section_app.update(cx, |state, cx| {
                    state.set_chat_section(ChatSection::Muted, !muted_section, cx)
                })
            }),
        )
        .child(caption(tr("settings.caption.chats")))
        .child(account_select(
            app,
            (
                "settings-message-density",
                tr("settings.chats.density"),
                tr("settings.chats.density_detail"),
            ),
            &DENSITY,
            settings.message_density,
            ChatSettingChange::MessageDensity,
        ))
        .child(super::appearance::choice_group(
            tr("settings.chats.channel_posts"),
            tr("settings.chats.channel_posts_detail"),
            [true, false].into_iter().map(|threads| {
                let app = app.clone();
                layout_card(threads, channel_post_order).on_click(move |_, _, cx| {
                    app.update(cx, |state, cx| {
                        if threads {
                            state.set_channel_post_order(ChannelPostOrder::Threads, cx);
                        } else {
                            state.show_channel_posts(cx);
                        }
                    })
                })
            }),
        ))
        .when_some(
            state
                .selection
                .as_ref()
                .filter(|s| matches!(s, Selection::Channel(_))),
            |panel, selection| {
                let channel = selection.conversation_id();
                let selected = state.channel_overrides.get(channel).copied();
                let options = [
                    (None, "settings.chats.channel_default"),
                    (
                        Some(ChannelPostOrder::Threads),
                        "settings.chats.channel_threads",
                    ),
                    (
                        Some(ChannelPostOrder::NewestFirst),
                        "settings.chats.channel_newest_first",
                    ),
                    (
                        Some(ChannelPostOrder::OldestFirst),
                        "settings.chats.channel_oldest_first",
                    ),
                ];
                let label = options.iter().find(|(v, _)| *v == selected).unwrap().1;
                let choices = options
                    .into_iter()
                    .map(|(value, key)| {
                        let app = app.clone();
                        let id = channel.to_owned();
                        Choice::new(tr(key), value == selected, move |cx| {
                            app.update(cx, |state, cx| {
                                state.set_channel_override(id.clone(), value, cx)
                            })
                        })
                    })
                    .collect();
                panel.child(control_row(
                    tr("settings.chats.channel_override"),
                    selection_title(&state.sidebar, selection),
                    select("settings-channel-override", tr(label), false, choices),
                ))
            },
        )
        .when(channel_post_order != ChannelPostOrder::Threads, |panel| {
            let channel_order_choices = CHANNEL_POST_ORDER
                .iter()
                .map(|option| {
                    let (app, value) = (app.clone(), option.value);
                    Choice::new(tr(option.label), value == channel_post_order, move |cx| {
                        app.update(cx, |state, cx| state.set_channel_post_order(value, cx))
                    })
                })
                .collect();
            panel.child(control_row(
                tr("settings.chats.channel_post_order"),
                "",
                select(
                    "settings-channel-post-order",
                    label_of(&CHANNEL_POST_ORDER, channel_post_order),
                    false,
                    channel_order_choices,
                ),
            ))
        })
        .child(account_select(
            app,
            (
                "settings-enter-key",
                tr("settings.chats.enter_to"),
                tr("settings.chats.enter_detail"),
            ),
            &ENTER_KEY,
            settings.enter_key,
            ChatSettingChange::EnterKey,
        ))
        .child(
            toggle_row(
                "settings-markdown",
                tr("settings.chats.markdown"),
                tr("settings.chats.markdown_detail"),
                theme::text_muted(),
                markdown_mode,
            )
            .on_click(move |_, _, cx| {
                markdown_app.update(cx, |state, cx| state.set_markdown_mode(!markdown_mode, cx))
            }),
        )
        .child(
            toggle_row(
                "settings-actions-on-right-click",
                tr("settings.chats.message_actions"),
                tr("settings.chats.message_actions_detail"),
                theme::text_muted(),
                actions_on_right_click,
            )
            .on_click(move |_, _, cx| {
                actions_app.update(cx, |state, cx| {
                    state.set_actions_on_right_click(!actions_on_right_click, cx)
                })
            }),
        )
        .child(
            toggle_row(
                "settings-read-receipts",
                tr("settings.chats.read_receipts"),
                tr("settings.chats.read_receipts_detail"),
                theme::text_muted(),
                settings.read_receipts,
            )
            .on_click(move |_, _, cx| {
                receipts_app.update(cx, |state, cx| {
                    state.save_chat_setting(
                        ChatSettingChange::ReadReceipts(!settings.read_receipts),
                        cx,
                    )
                })
            }),
        )
}

fn layout_card(threads: bool, order: ChannelPostOrder) -> Stateful<Div> {
    let selected = threads == (order == ChannelPostOrder::Threads);
    let (id, label) = if threads {
        ("settings-layout-threads", "settings.chats.channel_threads")
    } else {
        ("settings-layout-posts", "conversation.tab.posts")
    };
    v_flex()
        .id(id)
        .debug_selector(move || id.into())
        .w(px(208.))
        .max_w_full()
        .p(px(8.))
        .gap(px(8.))
        .rounded(px(12.))
        .border_2()
        .border_color(if selected {
            theme::accent()
        } else {
            theme::border()
        })
        .bg(theme::surface_raised())
        .cursor_pointer()
        .hover(|tile| tile.bg(theme::popup_hover()))
        .child(
            div()
                .w_full()
                .h(px(108.))
                .rounded(px(5.))
                .overflow_hidden()
                .bg(theme::background())
                .child(if threads {
                    threads_preview()
                } else {
                    posts_preview(order)
                }),
        )
        .child(
            h_flex()
                .px(px(4.))
                .w_full()
                .items_center()
                .justify_between()
                .text_color(theme::text())
                .text_size(px(14.))
                .line_height(px(20.))
                .child(tr(label))
                .when(selected, |row| {
                    row.child(
                        h_flex()
                            .size(px(18.))
                            .rounded_full()
                            .items_center()
                            .justify_center()
                            .bg(theme::accent())
                            .child(icon(IconName::Check, 13., theme::on_accent())),
                    )
                }),
        )
        .child(
            div()
                .w_full()
                .px(px(4.))
                .text_size(px(13.))
                .line_height(px(18.))
                .text_color(theme::text_muted())
                .child(tr(if threads {
                    "settings.chats.threads_description"
                } else {
                    "settings.chats.posts_description"
                })),
        )
}

fn stroke(width: f32, color: Hsla) -> Div {
    div().w(px(width)).h(px(3.)).rounded_full().bg(color)
}

fn threads_preview() -> Div {
    let bubble = |width, own| {
        h_flex()
            .w_full()
            .gap(px(4.))
            .items_center()
            .when(own, |row| row.justify_end())
            .when(!own, |row| {
                row.child(div().size(px(9.)).rounded_full().bg(theme::accent()))
            })
            .child(
                div()
                    .rounded(px(6.))
                    .p(px(5.))
                    .bg(if own {
                        theme::bubble_own()
                    } else {
                        theme::bubble_other()
                    })
                    .child(stroke(width, theme::text().opacity(0.45))),
            )
    };
    let composer = || {
        h_flex()
            .w_full()
            .h(px(15.))
            .rounded(px(4.))
            .bg(theme::row_hover())
            .px(px(4.))
            .items_center()
            .justify_between()
            .child(stroke(18., theme::text_muted()))
            .child(div().size(px(6.)).rounded_full().bg(theme::accent()))
    };
    h_flex()
        .size_full()
        .child(
            v_flex()
                .flex_1()
                .h_full()
                .p(px(8.))
                .justify_between()
                .child(bubble(42., false))
                .child(div().pl(px(13.)).child(stroke(30., theme::accent())))
                .child(bubble(34., true))
                .child(bubble(55., false))
                .child(composer()),
        )
        .child(
            v_flex()
                .w(px(72.))
                .h_full()
                .p(px(7.))
                .justify_between()
                .bg(theme::surface())
                .border_l_1()
                .border_color(theme::border_strong())
                .child(stroke(32., theme::text_muted()))
                .child(bubble(24., false))
                .child(bubble(22., true))
                .child(bubble(16., false))
                .child(composer()),
        )
}

fn posts_preview(order: ChannelPostOrder) -> Div {
    let post = |width| {
        v_flex()
            .w_full()
            .gap(px(4.))
            .p(px(6.))
            .rounded(px(4.))
            .bg(theme::surface_raised())
            .child(
                h_flex()
                    .gap(px(5.))
                    .items_center()
                    .child(div().size(px(8.)).rounded_full().bg(theme::accent()))
                    .child(stroke(width, theme::text())),
            )
            .child(stroke(122., theme::text_muted().opacity(0.65)))
            .child(
                h_flex()
                    .pl(px(12.))
                    .gap(px(4.))
                    .items_center()
                    .child(div().size(px(5.)).rounded_full().bg(theme::text_muted()))
                    .child(stroke(45., theme::accent())),
            )
    };
    let button = || {
        div()
            .w(px(55.))
            .h(px(10.))
            .rounded(px(3.))
            .bg(theme::accent())
    };
    let bottom = order == ChannelPostOrder::OldestFirst;
    v_flex()
        .size_full()
        .p(px(7.))
        .justify_between()
        .when(!bottom, |col| col.child(button()))
        .child(post(70.))
        .child(post(48.))
        .when(bottom, |col| col.child(button()))
}
