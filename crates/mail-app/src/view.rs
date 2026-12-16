//! The three panes: folders, message list, reading pane.

use std::sync::Arc;

use app_base::theme;
use chrono::{Local, TimeZone};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use store::{MailFolderRecord, MailMessageRecord, Store};
use tokio::sync::mpsc::UnboundedSender;

use crate::sync::Status;

const LIST_LIMIT: usize = 200;

pub struct MailView {
    store: Arc<Store>,
    folders: Vec<MailFolderRecord>,
    folder: Option<String>,
    messages: Vec<MailMessageRecord>,
    selected: Option<String>,
    /// Asks the sync thread to read a folder; `None` in demo mode.
    wanted: Option<UnboundedSender<String>>,
    status: Status,
}

impl MailView {
    pub fn new(store: Arc<Store>, wanted: Option<UnboundedSender<String>>, status: Status) -> Self {
        let mut view = MailView {
            store,
            folders: Vec::new(),
            folder: None,
            messages: Vec::new(),
            selected: None,
            wanted,
            status,
        };
        view.load();
        view
    }

    /// Reads the cache again; keeps the open folder and message when they still exist.
    fn load(&mut self) {
        self.folders = self.store.mail_folders().unwrap_or_default();
        if !self
            .folders
            .iter()
            .any(|folder| Some(&folder.id) == self.folder.as_ref())
        {
            self.folder = self.folders.first().map(|folder| folder.id.clone());
            self.selected = None;
        }
        self.messages = self
            .folder
            .as_deref()
            .and_then(|id| self.store.mail_messages(id, LIST_LIMIT).ok())
            .unwrap_or_default();
        if !self
            .messages
            .iter()
            .any(|message| Some(&message.id) == self.selected.as_ref())
        {
            self.selected = None;
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.load();
        cx.notify();
    }

    fn select_folder(&mut self, id: String, cx: &mut Context<Self>) {
        if let Some(wanted) = &self.wanted {
            let _ = wanted.send(id.clone());
        }
        self.folder = Some(id);
        self.selected = None;
        self.load();
        cx.notify();
    }

    fn select_message(&mut self, id: String, cx: &mut Context<Self>) {
        self.selected = Some(id);
        cx.notify();
    }

    fn folder_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.folders.iter().map(|folder| {
            let id = folder.id.clone();
            let active = Some(&folder.id) == self.folder.as_ref();
            h_flex()
                .id(ElementId::Name(format!("folder-{}", folder.id).into()))
                .h(px(32.))
                .px(px(10.))
                .gap(px(8.))
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .when(active, |row| row.bg(theme::popup_hover()))
                .hover(|row| row.bg(theme::row_hover()))
                .on_click(cx.listener(move |this, _, _, cx| this.select_folder(id.clone(), cx)))
                .child(div().flex_1().truncate().child(folder.name.clone()))
                .when(folder.unread > 0, |row| {
                    row.child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::accent_text())
                            .child(folder.unread.to_string()),
                    )
                })
        });
        v_flex()
            .w(px(220.))
            .flex_none()
            .h_full()
            .p(px(8.))
            .gap(px(2.))
            .bg(theme::surface())
            .border_r_1()
            .border_color(theme::border())
            .children(rows)
    }

    fn list_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self
            .folders
            .iter()
            .find(|folder| Some(&folder.id) == self.folder.as_ref())
            .map(|folder| folder.name.clone())
            .unwrap_or_default();
        let rows = self.messages.iter().map(|message| {
            let id = message.id.clone();
            let active = Some(&message.id) == self.selected.as_ref();
            let unread = !message.is_read;
            let sender = message
                .from_name
                .clone()
                .or_else(|| message.from_address.clone())
                .unwrap_or_default();
            v_flex()
                .id(ElementId::Name(format!("message-{}", message.id).into()))
                .flex_none()
                .px(px(14.))
                .py(px(8.))
                .gap(px(2.))
                .border_b_1()
                .border_color(theme::border())
                .cursor_pointer()
                .when(active, |row| row.bg(theme::popup_hover()))
                .hover(|row| row.bg(theme::row_hover()))
                .on_click(cx.listener(move |this, _, _, cx| this.select_message(id.clone(), cx)))
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .when(unread, |name| name.font_weight(FontWeight::BOLD))
                                .child(sender),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme::text_muted())
                                .child(short_date(message.received_at)),
                        ),
                )
                .child(
                    div()
                        .truncate()
                        .when(unread, |subject| subject.font_weight(FontWeight::SEMIBOLD))
                        .child(message.subject.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child(message.preview.clone()),
                )
        });
        v_flex()
            .w(px(380.))
            .flex_none()
            .h_full()
            .border_r_1()
            .border_color(theme::border())
            .child(
                div()
                    .flex_none()
                    .h(px(44.))
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .font_weight(FontWeight::BOLD)
                    .border_b_1()
                    .border_color(theme::border())
                    .child(div().flex_1().child(title))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(theme::text_muted())
                            .child(self.status.lock().map(|s| s.clone()).unwrap_or_default()),
                    ),
            )
            .child(
                v_flex()
                    .id("message-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .children(rows),
            )
    }

    fn reading_pane(&self) -> impl IntoElement {
        let message = self
            .messages
            .iter()
            .find(|message| Some(&message.id) == self.selected.as_ref());
        let pane = v_flex().flex_1().min_w_0().h_full().p(px(24.)).gap(px(8.));
        let Some(message) = message else {
            return pane
                .items_center()
                .justify_center()
                .text_color(theme::text_muted())
                .child("Select a message to read it");
        };
        let from = match (&message.from_name, &message.from_address) {
            (Some(name), Some(address)) => format!("{name} <{address}>"),
            (Some(value), None) | (None, Some(value)) => value.clone(),
            (None, None) => String::new(),
        };
        pane.child(
            div()
                .text_size(px(20.))
                .font_weight(FontWeight::BOLD)
                .child(message.subject.clone()),
        )
        .child(div().text_color(theme::text_soft()).child(from))
        .child(
            div()
                .text_size(px(12.))
                .text_color(theme::text_muted())
                .child(format!(
                    "To: {} · {}",
                    message.to_addresses,
                    long_date(message.received_at)
                )),
        )
        .child(div().h(px(1.)).w_full().bg(theme::border()))
        .child(div().child(message.preview.clone()))
    }
}

impl Render for MailView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .size_full()
            .bg(theme::background())
            .text_color(theme::text())
            .text_size(px(14.))
            .child(self.folder_pane(cx))
            .child(self.list_pane(cx))
            .child(self.reading_pane())
    }
}

fn local(seconds: i64) -> Option<chrono::DateTime<Local>> {
    Local.timestamp_opt(seconds, 0).single()
}

/// Time today, day and month otherwise.
fn short_date(seconds: i64) -> String {
    match local(seconds) {
        Some(time) if time.date_naive() == Local::now().date_naive() => {
            time.format("%H:%M").to_string()
        }
        Some(time) => time.format("%d/%m").to_string(),
        None => String::new(),
    }
}

fn long_date(seconds: i64) -> String {
    local(seconds)
        .map(|time| time.format("%d/%m/%Y %H:%M").to_string())
        .unwrap_or_default()
}
