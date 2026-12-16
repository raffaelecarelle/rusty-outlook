//! Outlook-style shell: title bar with search, app rail, command bar, folder pane,
//! message list and reading pane. Mirrors the layout of new Outlook the way Rusty Teams
//! mirrors Teams.

use std::sync::Arc;

use app_base::theme;
use chrono::{Local, TimeZone};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use store::{MailFolderRecord, MailMessageRecord, Store};
use tokio::sync::mpsc::UnboundedSender;

use crate::sync::{Bodies, Request, Status, Target};

const LIST_LIMIT: usize = 200;
const TITLE_BAR_HEIGHT: f32 = 48.;
const SEARCH_WIDTH: f32 = 470.;
const RAIL_WIDTH: f32 = 56.;
const FOLDER_WIDTH: f32 = 240.;
const LIST_WIDTH: f32 = 400.;
/// Outlook blue: text and bars on the dark surface, button fill.
const BLUE_TEXT: u32 = 0x479ef5;
const BLUE_FILL: u32 = 0x0f6cbd;

fn blue() -> Hsla {
    theme::color(BLUE_TEXT)
}

fn ic(name: IconName, size: f32, color: Hsla) -> Icon {
    Icon::new(name).size(px(size)).text_color(color)
}

pub struct MailView {
    store: Arc<Store>,
    folders: Vec<MailFolderRecord>,
    folder: Option<String>,
    messages: Vec<MailMessageRecord>,
    selected: Option<String>,
    unread_only: bool,
    /// Asks the sync thread to read a folder; `None` in demo mode.
    wanted: Option<UnboundedSender<Request>>,
    status: Status,
    bodies: Bodies,
    seen_bodies: usize,
    search: Entity<InputState>,
    /// What the search box holds: the open folder shows only the messages that match.
    query: String,
    _search: Subscription,
}

impl MailView {
    pub fn new(
        store: Arc<Store>,
        wanted: Option<UnboundedSender<Request>>,
        status: Status,
        bodies: Bodies,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search this folder"));
        let subscription = cx.subscribe_in(&search, window, Self::on_search);
        let mut view = MailView {
            store,
            folders: Vec::new(),
            folder: None,
            messages: Vec::new(),
            selected: None,
            unread_only: false,
            wanted,
            status,
            bodies,
            seen_bodies: 0,
            search,
            query: String::new(),
            _search: subscription,
        };
        view.load();
        view
    }

    fn on_search(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let InputEvent::Change = event {
            self.query = input.read(cx).value().to_string();
            self.load();
            cx.notify();
        }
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
            .and_then(|id| self.store.search_mail(id, &self.query, LIST_LIMIT).ok())
            .unwrap_or_default();
        if !self
            .messages
            .iter()
            .any(|message| Some(&message.id) == self.selected.as_ref())
        {
            self.selected = None;
        }
    }

    /// Called twice a second: a new body redraws at once, the cache is read again when `full`.
    pub fn tick(&mut self, full: bool, cx: &mut Context<Self>) {
        let bodies = self.bodies.lock().map(|bodies| bodies.len()).unwrap_or(0);
        if full {
            self.load();
        }
        if full || bodies != self.seen_bodies {
            cx.notify();
        }
        self.seen_bodies = bodies;
    }

    fn select_folder(&mut self, id: String, cx: &mut Context<Self>) {
        if let Some(wanted) = &self.wanted {
            let _ = wanted.send(Request::Folder(id.clone()));
        }
        self.folder = Some(id);
        self.selected = None;
        self.load();
        cx.notify();
    }

    /// Updates the cache now and tells the server; a failure undoes the cache.
    fn set_read(&mut self, id: String, read: bool, cx: &mut Context<Self>) {
        if self.store.set_mail_read(&id, read).unwrap_or(false) {
            if let Some(wanted) = &self.wanted {
                let _ = wanted.send(Request::Read(id, read));
            }
            self.load();
            cx.notify();
        }
    }

    /// Delete and Archive: a move on the server, then the cache drops the message. In demo
    /// mode there is no server, so the cache drops it at once.
    fn move_selected(&mut self, target: Target, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        match &self.wanted {
            Some(wanted) => {
                let _ = wanted.send(Request::Move(id, target));
            }
            None => {
                let _ = self.store.remove_mail(&id);
                self.load();
                cx.notify();
            }
        }
    }

    fn select_message(&mut self, id: String, cx: &mut Context<Self>) {
        if let Some(wanted) = &self.wanted {
            let known = self
                .bodies
                .lock()
                .is_ok_and(|bodies| matches!(bodies.get(&id), Some(Ok(_))));
            if !known {
                let _ = wanted.send(Request::Body(id.clone()));
            }
        }
        // As Outlook does: opening a message reads it.
        self.set_read(id.clone(), true, cx);
        self.selected = Some(id);
        cx.notify();
    }

    fn title_bar(&self) -> impl IntoElement {
        let bar = TitleBar::new()
            .h(px(TITLE_BAR_HEIGHT))
            .border_b_0()
            .bg(theme::background())
            .child(
                h_flex()
                    .flex_1()
                    .h_full()
                    .gap(px(10.))
                    .items_center()
                    .child(ic(IconName::Mail, 18., blue()))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Outlook"),
                    ),
            );
        // ponytail: the search box is only drawn; wire it to an FTS query over the cache.
        let search = h_flex()
            .absolute()
            .top(px(8.))
            .left(relative(0.5))
            .ml(px(-SEARCH_WIDTH / 2.))
            .w(px(SEARCH_WIDTH))
            .h(px(32.))
            .px(px(12.))
            .gap(px(8.))
            .items_center()
            .rounded(px(6.))
            .bg(theme::surface_raised())
            .text_size(px(13.))
            .text_color(theme::text_muted())
            .child(ic(IconName::Search, 14., theme::text_muted()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.search).appearance(false).bordered(false)),
            );
        div()
            .relative()
            .flex_none()
            .w_full()
            .child(bar)
            .child(search)
    }

    fn rail(&self) -> impl IntoElement {
        let item = |icon: IconName, label: &'static str, active: bool| {
            let color = if active { blue() } else { theme::text_muted() };
            v_flex()
                .id(label)
                .w(px(48.))
                .h(px(52.))
                .flex_none()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .rounded(px(10.))
                .when(active, |item| item.bg(theme::surface_raised()))
                .when(!active, |item| {
                    item.hover(|item| item.bg(theme::row_hover()))
                })
                .child(ic(icon, 20., color))
                .child(
                    div()
                        .text_size(px(9.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(label),
                )
        };
        // ponytail: Calendar and People are placeholders until those tabs exist.
        v_flex()
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .child(item(IconName::Mail, "Mail", true))
            .child(item(IconName::Calendar, "Calendar", false))
            .child(item(IconName::Users, "People", false))
    }

    fn command_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // ponytail: Reply, Forward and Flag are drawn but inert; they come with the composer.
        let command = |id: &'static str, icon: IconName, label: &'static str| {
            h_flex()
                .id(id)
                .h(px(32.))
                .px(px(10.))
                .gap(px(6.))
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|button| button.bg(theme::row_hover()))
                .child(ic(icon, 16., theme::text_soft()))
                .child(div().text_size(px(13.)).child(label))
        };
        let selected = self
            .messages
            .iter()
            .find(|message| Some(&message.id) == self.selected.as_ref())
            .map(|message| (message.id.clone(), message.is_read));
        let (read_icon, read_label) = match selected {
            Some((_, true)) => (IconName::Mail, "Mark as unread"),
            _ => (IconName::MailOpen, "Mark as read"),
        };
        let toggle = command("cmd-read", read_icon, read_label).on_click(cx.listener(
            move |this, _, _, cx| {
                if let Some((id, read)) = &selected {
                    this.set_read(id.clone(), !read, cx);
                }
            },
        ));
        h_flex()
            .flex_none()
            .h(px(44.))
            .px(px(12.))
            .gap(px(4.))
            .items_center()
            .child(
                h_flex()
                    .id("new-mail")
                    .h(px(32.))
                    .px(px(14.))
                    .mr(px(8.))
                    .gap(px(8.))
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .bg(theme::color(BLUE_FILL))
                    .hover(|button| button.opacity(0.9))
                    .text_color(white())
                    .child(ic(IconName::Pencil, 16., white()))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("New mail"),
                    ),
            )
            .child(
                command("cmd-delete", IconName::Trash, "Delete").on_click(
                    cx.listener(|this, _, _, cx| this.move_selected(Target::Deleted, cx)),
                ),
            )
            .child(
                command("cmd-archive", IconName::Folder, "Archive").on_click(
                    cx.listener(|this, _, _, cx| this.move_selected(Target::Archive, cx)),
                ),
            )
            .child(command("cmd-reply", IconName::Reply, "Reply"))
            .child(command("cmd-forward", IconName::Forward, "Forward"))
            .child(toggle)
            .child(command("cmd-flag", IconName::Flag, "Flag"))
    }

    fn folder_row(
        &self,
        prefix: &str,
        folder: &MailFolderRecord,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = folder.id.clone();
        let active = Some(&folder.id) == self.folder.as_ref();
        h_flex()
            .id(ElementId::Name(format!("{prefix}-{}", folder.id).into()))
            .relative()
            .h(px(32.))
            .px(px(10.))
            .gap(px(10.))
            .items_center()
            .rounded(px(6.))
            .cursor_pointer()
            .when(active, |row| {
                row.bg(theme::surface_raised()).child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .top(px(8.))
                        .bottom(px(8.))
                        .w(px(3.))
                        .rounded_full()
                        .bg(blue()),
                )
            })
            .hover(|row| row.bg(theme::row_hover()))
            .on_click(cx.listener(move |this, _, _, cx| this.select_folder(id.clone(), cx)))
            .child(ic(
                folder_icon(&folder.name),
                16.,
                if active { blue() } else { theme::text_soft() },
            ))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .when(active || folder.unread > 0, |name| {
                        name.font_weight(FontWeight::SEMIBOLD)
                    })
                    .child(folder.name.clone()),
            )
            .when(folder.unread > 0, |row| {
                row.child(
                    div()
                        .text_size(px(12.))
                        .text_color(blue())
                        .child(folder.unread.to_string()),
                )
            })
    }

    fn folder_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let section = |label: &'static str| {
            h_flex()
                .h(px(32.))
                .px(px(6.))
                .gap(px(6.))
                .items_center()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(ic(IconName::ChevronDown, 14., theme::text_muted()))
                .child(label)
        };
        let favorites: Vec<_> = self
            .folders
            .iter()
            .filter(|folder| {
                matches!(
                    folder_icon(&folder.name),
                    IconName::Inbox | IconName::Send | IconName::File
                )
            })
            .map(|folder| self.folder_row("fav", folder, cx))
            .collect();
        let all: Vec<_> = self
            .folders
            .iter()
            .map(|folder| self.folder_row("all", folder, cx))
            .collect();
        v_flex()
            .id("folders")
            .w(px(FOLDER_WIDTH))
            .flex_none()
            .h_full()
            .px(px(8.))
            .py(px(4.))
            .gap(px(2.))
            .overflow_y_scrollbar()
            .child(section("Favorites"))
            .children(favorites)
            .child(div().h(px(8.)))
            .child(section("Folders"))
            .children(all)
    }

    fn pill(
        &self,
        id: &'static str,
        label: &'static str,
        unread: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.unread_only == unread;
        div()
            .id(id)
            .h(px(28.))
            .px(px(12.))
            .flex()
            .items_center()
            .rounded_full()
            .text_size(px(13.))
            .cursor_pointer()
            .when(active, |pill| {
                pill.bg(theme::color(BLUE_FILL)).text_color(white())
            })
            .when(!active, |pill| {
                pill.bg(theme::surface_raised())
                    .hover(|pill| pill.bg(theme::border_strong()))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.unread_only = unread;
                cx.notify();
            }))
            .child(label)
    }

    fn message_row(&self, message: &MailMessageRecord, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = message.id.clone();
        let active = Some(&message.id) == self.selected.as_ref();
        let unread = !message.is_read;
        let sender = sender_name(message);
        h_flex()
            .id(ElementId::Name(format!("message-{}", message.id).into()))
            .relative()
            .flex_none()
            .mx(px(6.))
            .px(px(12.))
            .py(px(8.))
            .gap(px(10.))
            .items_start()
            .rounded(px(6.))
            .cursor_pointer()
            .when(active, |row| row.bg(theme::surface_raised()))
            .hover(|row| row.bg(theme::row_hover()))
            .on_click(cx.listener(move |this, _, _, cx| this.select_message(id.clone(), cx)))
            .when(unread, |row| {
                row.child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .top(px(10.))
                        .bottom(px(10.))
                        .w(px(3.))
                        .rounded_full()
                        .bg(blue()),
                )
            })
            .child(avatar(&sender, 32.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .when(unread, |name| name.font_weight(FontWeight::BOLD))
                                    .child(sender),
                            )
                            .when(message.has_attachments, |line| {
                                line.child(ic(IconName::Paperclip, 13., theme::text_muted()))
                            })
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
                            .when(unread, |subject| {
                                subject.font_weight(FontWeight::SEMIBOLD).text_color(blue())
                            })
                            .child(message.subject.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(theme::text_muted())
                            .child(message.preview.clone()),
                    ),
            )
    }

    fn list_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self
            .folders
            .iter()
            .find(|folder| Some(&folder.id) == self.folder.as_ref())
            .map(|folder| folder.name.clone())
            .unwrap_or_default();
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut last_group = "";
        for message in self
            .messages
            .iter()
            .filter(|message| !self.unread_only || !message.is_read)
        {
            let group = age_group(message.received_at);
            if group != last_group {
                last_group = group;
                rows.push(
                    div()
                        .flex_none()
                        .px(px(18.))
                        .pt(px(10.))
                        .pb(px(4.))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_muted())
                        .child(group)
                        .into_any_element(),
                );
            }
            rows.push(self.message_row(message, cx).into_any_element());
        }
        v_flex()
            .w(px(LIST_WIDTH))
            .flex_none()
            .h_full()
            .child(
                h_flex()
                    .flex_none()
                    .h(px(48.))
                    .px(px(16.))
                    .gap(px(8.))
                    .items_center()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(16.))
                            .font_weight(FontWeight::BOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(theme::text_muted())
                            .child(if self.query.trim().is_empty() {
                                self.status.lock().map(|s| s.clone()).unwrap_or_default()
                            } else {
                                format!("{} found", self.messages.len())
                            }),
                    )
                    .child(self.pill("pill-all", "All", false, cx))
                    .child(self.pill("pill-unread", "Unread", true, cx)),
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

    /// The body as lines, scrollable; the preview until the body arrives.
    fn body(&self, message: &MailMessageRecord) -> impl IntoElement {
        let loaded = self
            .bodies
            .lock()
            .ok()
            .and_then(|bodies| bodies.get(&message.id).cloned());
        let (text, muted) = match loaded {
            Some(Ok(text)) => (text, false),
            Some(Err(error)) => (format!("Could not load the message: {error}"), true),
            None if self.wanted.is_some() => ("Loading…".to_owned(), true),
            None => (message.preview.clone(), false),
        };
        v_flex()
            .id("body")
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .when(muted, |body| body.text_color(theme::text_muted()))
            // ponytail: first 1500 lines; a virtual list if real mails need more.
            .children(
                text.lines()
                    .take(1500)
                    .map(|line| div().min_h(px(20.)).child(line.to_owned())),
            )
    }

    fn reading_pane(&self) -> impl IntoElement {
        let message = self
            .messages
            .iter()
            .find(|message| Some(&message.id) == self.selected.as_ref());
        let pane = v_flex().flex_1().min_w_0().h_full();
        let Some(message) = message else {
            return pane
                .items_center()
                .justify_center()
                .gap(px(8.))
                .text_color(theme::text_muted())
                .child(ic(IconName::Mail, 56., theme::text_faint()))
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_soft())
                        .child("Select an item to read"),
                )
                .child("Nothing is selected");
        };
        let sender = sender_name(message);
        let address = message.from_address.clone().unwrap_or_default();
        pane.p(px(24.))
            .gap(px(16.))
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight::BOLD)
                    .child(message.subject.clone()),
            )
            .child(
                h_flex()
                    .gap(px(12.))
                    .items_start()
                    .child(avatar(&sender, 40.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap(px(6.))
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child(sender))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(theme::text_muted())
                                            .child(format!("<{address}>")),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(theme::text_muted())
                                    .child(format!("To: {}", message.to_addresses)),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(theme::text_muted())
                            .child(long_date(message.received_at)),
                    ),
            )
            .child(div().h(px(1.)).w_full().bg(theme::border()))
            .child(self.body(message))
    }
}

impl Render for MailView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panes = h_flex()
            .flex_1()
            .min_h_0()
            .mr(px(8.))
            .mb(px(8.))
            .rounded(px(10.))
            .overflow_hidden()
            .bg(theme::surface())
            .child(self.folder_pane(cx))
            .child(div().w(px(1.)).h_full().bg(theme::border()))
            .child(self.list_pane(cx))
            .child(div().w(px(1.)).h_full().bg(theme::border()))
            .child(self.reading_pane());
        v_flex()
            .size_full()
            .bg(theme::background())
            .text_color(theme::text())
            .text_size(px(14.))
            .child(self.title_bar())
            .child(
                h_flex().flex_1().min_h_0().child(self.rail()).child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(self.command_bar(cx))
                        .child(panes),
                ),
            )
    }
}

fn avatar(name: &str, size: f32) -> Div {
    let initials: String = name
        .split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    let hue = name.bytes().fold(0u32, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(u32::from(byte))
    }) % 360;
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(hsla(hue as f32 / 360., 0.45, 0.36, 1.))
        .text_color(white())
        .text_size(px(size * 0.38))
        .font_weight(FontWeight::SEMIBOLD)
        .child(initials)
}

fn sender_name(message: &MailMessageRecord) -> String {
    message
        .from_name
        .clone()
        .filter(|name| !name.is_empty())
        .or_else(|| message.from_address.clone())
        .unwrap_or_default()
}

/// Well-known folders by their (English or Italian) display name.
fn folder_icon(name: &str) -> IconName {
    let name = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if has(&["inbox", "posta in arrivo"]) {
        IconName::Inbox
    } else if has(&["sent", "inviata"]) {
        IconName::Send
    } else if has(&["draft", "bozze"]) {
        IconName::File
    } else if has(&["deleted", "eliminata", "trash"]) {
        IconName::Trash
    } else if has(&["junk", "indesiderata", "spam"]) {
        IconName::Ban
    } else {
        IconName::Folder
    }
}

fn local(seconds: i64) -> Option<chrono::DateTime<Local>> {
    Local.timestamp_opt(seconds, 0).single()
}

/// Section header of the list, as in Outlook.
fn age_group(seconds: i64) -> &'static str {
    let Some(time) = local(seconds) else {
        return "Older";
    };
    match (Local::now().date_naive() - time.date_naive()).num_days() {
        ..=0 => "Today",
        1 => "Yesterday",
        2..=6 => "This week",
        7..=13 => "Last week",
        _ => "Older",
    }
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

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use gpui_kit::TestAppContext;
    use store::Store;

    use super::MailView;

    #[gpui_kit::test]
    fn typing_in_the_search_box_filters_the_open_folder(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(store, None, Arc::default(), bodies, window, cx)
        });
        let shown = |cx: &mut gpui_kit::VisualTestContext| {
            view.read_with(cx, |view, _| view.messages.len())
        };
        assert_eq!(shown(cx), 24);

        cx.update(|window, cx| {
            let input = view.read(cx).search.clone();
            input.update(cx, |input, cx| input.focus(window, cx));
        });
        cx.simulate_input("invoice bob");
        assert_eq!(shown(cx), 2);
        cx.simulate_input(" nothing like this");
        assert_eq!(shown(cx), 0);
    }

    #[gpui_kit::test]
    fn delete_and_archive_drop_the_selected_message(cx: &mut TestAppContext) {
        use crate::sync::Target;

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(store, None, Arc::default(), bodies, window, cx)
        });
        let shown = |cx: &mut gpui_kit::VisualTestContext| {
            view.read_with(cx, |view, _| view.messages.len())
        };

        // Nothing selected: nothing happens.
        view.update(cx, |view, cx| view.move_selected(Target::Deleted, cx));
        assert_eq!(shown(cx), 24);

        view.update(cx, |view, cx| view.select_message("demo-0".into(), cx));
        view.update(cx, |view, cx| view.move_selected(Target::Deleted, cx));
        assert_eq!(shown(cx), 23);
        view.update(cx, |view, cx| view.select_message("demo-1".into(), cx));
        view.update(cx, |view, cx| view.move_selected(Target::Archive, cx));
        assert_eq!(shown(cx), 22);
        // Opening a message read it, so only the 7 other unread ones are left.
        let unread = view.read_with(cx, |view, _| view.folders[0].unread);
        assert_eq!(unread, 7);
    }
}
