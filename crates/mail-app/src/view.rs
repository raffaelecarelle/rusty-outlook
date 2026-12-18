//! Outlook-style shell: title bar with search, app rail, command bar, folder pane,
//! message list and reading pane. Mirrors the layout of new Outlook the way Rusty Teams
//! mirrors Teams.

mod calendar_pane;
mod contact_form;
mod event_form;
mod organize;
mod people_pane;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use app_base::theme;
use chrono::{Local, TimeZone};
use gpui_kit::assets::IconName;
use gpui_kit::base::Scrollbar;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Icon, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use graph::{MailAttachment, NewAttachment, NewMail, Thread, ThreadKind};
use store::{MailFolderRecord, MailMessageRecord, Store};
use tokio::sync::mpsc::UnboundedSender;

use crate::layout::Layout;
use crate::layout::canvas::{SharedSelection, copy_text, mail_canvas, width_probe};
use crate::layout::engine::{LayoutEngine, Priority};
use crate::marks::Marks;
use crate::renders::{Renders, Show};
use crate::sync::{
    Attachments, Bodies, Calendar, Found, Opened, OpenedDraft, Outbox, Request, Status, Target,
};
use crate::{attachment, calendar, compose};
use calendar_pane::{CalendarState, CalendarView, DeleteState, DetailState, RespondState};

/// Messages read from the cache at first and added by each "Show more".
const LIST_LIMIT: usize = 200;
/// Lines of a body shown at first and added by each "Show more".
const BODY_LINES: usize = 1500;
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

/// The tab of the rail on show.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Mail,
    Calendar,
    People,
}

/// The sign-in the window waits for: what to tell the user meanwhile, and the mailbox once it
/// answers (its cache and the request channel of its sync thread).
#[derive(Default)]
pub struct SignIn {
    pub message: String,
    pub done: Option<Result<(Arc<Store>, UnboundedSender<Request>), String>>,
    pub failed: bool,
    /// Starts the sign-in again; the screen offers it after a failure.
    pub retry: Option<Arc<dyn Fn() + Send + Sync>>,
}

pub type Pending = Arc<Mutex<SignIn>>;

/// What a composer starts with.
struct Start {
    title: &'static str,
    to: String,
    cc: String,
    bcc: String,
    subject: String,
    text: String,
    thread: Option<Thread>,
    draft_id: Option<String>,
}

#[derive(Clone, Copy)]
enum ComposeKind {
    Blank,
    Reply,
    Forward,
    Draft,
}

/// The message being written; it replaces the reading pane.
struct Compose {
    title: &'static str,
    to: Entity<InputState>,
    cc: Entity<InputState>,
    bcc: Entity<InputState>,
    subject: Entity<InputState>,
    body: Entity<TextareaState>,
    /// Files to send with the message.
    files: Vec<NewAttachment>,
    /// Cc and Bcc show their rows when they hold something or the user asked for them.
    show_cc: bool,
    show_bcc: bool,
    /// The message this one answers or forwards.
    thread: Option<Thread>,
    /// The draft being edited, once it exists on the server.
    draft_id: Option<String>,
    sending: bool,
    /// A draft save is running.
    saving: bool,
    /// What the last save said, shown next to the buttons.
    notice: Option<String>,
    error: Option<String>,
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
    attachments: Attachments,
    found: Found,
    /// Ids the server found for the last Enter in the search box; the list shows them in place
    /// of the open folder until the query changes.
    hits: Option<Vec<String>>,
    searching: bool,
    seen_bodies: usize,
    search: Entity<InputState>,
    /// What the search box holds: the open folder shows only the messages that match.
    query: String,
    _search: Subscription,
    outbox: Outbox,
    /// The answer to Edit on a draft, and the draft it brought, waiting for a window.
    opened: Opened,
    section: Section,
    /// The contacts, what the read of them is doing, whether the book was longer than what was
    /// read, the search box and the contact on show (its id).
    people: Vec<graph::Contact>,
    people_state: CalendarState,
    people_more: bool,
    people_search: Entity<InputState>,
    selected_person: Option<String>,
    /// The contact being written, and where the deletion of the one on show stands.
    contact_form: Option<contact_form::ContactForm>,
    contact_delete: DeleteState,
    /// The box where a folder's name is typed, and the state of deleting the open folder.
    folder_name: Entity<InputState>,
    folder_delete: DeleteState,
    /// Desktop notifications are on (the setting, kept in a file).
    notifications: bool,
    /// The categories of the open message, once the server said.
    categories: Option<organize::MessageCategories>,
    /// People of the organization that Enter in the search box found, for the text it was asked.
    directory: Vec<graph::Contact>,
    directory_query: String,
    directory_state: CalendarState,
    /// A directory person being added to the contacts, until the server answers.
    directory_adding: Option<graph::NewContact>,
    _people_search: Subscription,
    /// The Monday of the week the calendar shows, its events and what the server said.
    week: chrono::NaiveDate,
    /// How the calendar shows its days, and the day it is on (the month, the week, or the day).
    calendar_view: calendar_pane::CalendarView,
    focus: chrono::NaiveDate,
    events: Vec<crate::calendar::Event>,
    calendar_state: CalendarState,
    calendar_slot: Calendar,
    /// The event whose detail panel is open (index into `events`) and what it shows.
    selected_event: Option<usize>,
    /// Scroll position of the day grid, set to the morning when the tab first opens.
    grid_scroll: ScrollHandle,
    event_detail: DetailState,
    respond_state: RespondState,
    delete_state: DeleteState,
    /// An event on the move: its id until the server answers.
    moving: Option<String>,
    /// Where the dragged event would land: the day (0 is Monday) and the minute it starts at.
    drag_over: Option<(usize, i64)>,
    /// How far below the top of its block the pointer took the dragged event.
    drag_grab: Pixels,
    /// Why the last move did not happen.
    move_failed: Option<String>,
    /// The calendars to pick from, and which of them show.
    calendars: Vec<calendar::Entry>,
    /// How many calendars of the week on show could not be read.
    calendar_failed: usize,
    /// The new event being written, when the form is open.
    event_form: Option<event_form::EventForm>,
    /// Set while the window waits for the sign-in; the mailbox is shown once it is done.
    pending: Option<Pending>,
    opening: bool,
    ready_draft: Option<OpenedDraft>,
    compose: Option<Compose>,
    /// How many messages of the open folder the list reads.
    limit: usize,
    /// How many lines of the open message's body show; "Show more" adds a page.
    body_lines: usize,
    /// Lays out HTML mail in the managed browser; `None` without a session, and then the
    /// simplified renderer shows every mail.
    engine: Option<LayoutEngine>,
    renders: Renders,
    /// The width of the reading pane, written while it is painted.
    pane_width: Rc<Cell<f32>>,
    /// The last width seen and when it first showed, so a resize settles before a new layout.
    width_seen: (u32, Instant),
    /// What the pane drew last (see `show_kind`), to redraw when it changes.
    drawn_kind: u8,
    pumping: bool,
    /// The text selected with the mouse in the reading pane, and the focus that lets Ctrl+C and
    /// Ctrl+A reach it.
    selection: SharedSelection,
    body_focus: FocusHandle,
    /// The mails marked with Ctrl+click or Shift+click for an action on all of them.
    marks: Marks,
    /// The message list builds only the rows on screen: this keeps their measured heights and
    /// the scroll position, and `list_rows` says what each index stands for.
    list_state: ListState,
    list_rows: Rc<RefCell<Vec<ListRow>>>,
    list_keys: RefCell<Vec<String>>,
}

/// One line of the message list.
#[derive(Clone)]
enum ListRow {
    /// The age group above its mails ("Today", "This week", …).
    Header(&'static str),
    /// A mail: its place in `MailView::messages`.
    Message(usize),
    /// The button that asks for more.
    More,
}

impl MailView {
    pub fn new(
        store: Arc<Store>,
        wanted: Option<UnboundedSender<Request>>,
        status: Status,
        bodies: Bodies,
        outbox: Outbox,
        attachments: Attachments,
        found: Found,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search this folder"));
        let subscription = cx.subscribe_in(&search, window, Self::on_search);
        let people_search = cx.new(|cx| InputState::new(window, cx).placeholder("Search people"));
        let people_subscription = cx.subscribe_in(
            &people_search,
            window,
            |this, _, event: &InputEvent, _, cx| {
                match event {
                    // New text: the directory hits of the old text no longer answer it.
                    InputEvent::Change => this.people_text_changed(cx),
                    InputEvent::PressEnter { .. } => this.search_directory(cx),
                    _ => {}
                }
            },
        );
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
            attachments,
            found,
            hits: None,
            searching: false,
            seen_bodies: 0,
            search,
            query: String::new(),
            _search: subscription,
            outbox,
            opened: Arc::new(Mutex::new(None)),
            section: Section::Mail,
            people: Vec::new(),
            people_state: CalendarState::Idle,
            people_more: false,
            people_search,
            selected_person: None,
            contact_form: None,
            contact_delete: DeleteState::Idle,
            folder_name: cx.new(|cx| InputState::new(window, cx).placeholder("Folder name")),
            folder_delete: DeleteState::Idle,
            notifications: crate::settings::Settings::load().notifications,
            categories: None,
            directory: Vec::new(),
            directory_query: String::new(),
            directory_state: CalendarState::Idle,
            directory_adding: None,
            _people_search: people_subscription,
            week: crate::calendar::monday_of(Local::now().date_naive()),
            calendar_view: calendar_pane::CalendarView::Week,
            focus: Local::now().date_naive(),
            events: Vec::new(),
            calendar_state: CalendarState::Idle,
            calendar_slot: Arc::new(Mutex::new(Vec::new())),
            selected_event: None,
            grid_scroll: ScrollHandle::new(),
            event_detail: DetailState::Loading,
            respond_state: RespondState::Idle,
            delete_state: DeleteState::Idle,
            moving: None,
            drag_over: None,
            drag_grab: px(0.),
            move_failed: None,
            calendars: calendar::placeholder(),
            calendar_failed: 0,
            event_form: None,
            pending: None,
            opening: false,
            ready_draft: None,
            compose: None,
            limit: LIST_LIMIT,
            body_lines: BODY_LINES,
            engine: None,
            renders: Renders::default(),
            pane_width: Rc::new(Cell::new(0.)),
            width_seen: (0, Instant::now()),
            drawn_kind: 0,
            pumping: false,
            selection: SharedSelection::default(),
            body_focus: cx.focus_handle(),
            marks: Marks::default(),
            list_state: ListState::new(0, ListAlignment::Top, px(300.)),
            list_rows: Rc::default(),
            list_keys: RefCell::default(),
        };
        view.engine = view.new_engine();
        view.load();
        view
    }

    /// The layout engine, when there is a browser for it: a real session, or the address in
    /// `RUSTY_OUTLOOK_LAYOUT_ENDPOINT` (also in the demo).
    fn new_engine(&self) -> Option<LayoutEngine> {
        (self.wanted.is_some() || std::env::var_os("RUSTY_OUTLOOK_LAYOUT_ENDPOINT").is_some())
            .then(|| LayoutEngine::start(crate::layout::engine::endpoint()))
    }

    /// Where the sync thread leaves the events asked for with `Request::Events`.
    pub fn with_calendar(mut self, calendar: Calendar) -> Self {
        self.calendar_slot = calendar;
        self
    }

    /// The window shows `pending` until the sign-in is done, then takes its mailbox.
    pub fn with_pending(mut self, pending: Pending) -> Self {
        self.pending = Some(pending);
        self
    }

    /// Where the sync thread leaves a draft asked for with Edit.
    pub fn with_opened(mut self, opened: Opened) -> Self {
        self.opened = opened;
        self
    }

    fn on_search(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                self.query = input.read(cx).value().to_string();
                self.limit = LIST_LIMIT;
                self.hits = None;
                self.searching = false;
                self.load();
                cx.notify();
            }
            InputEvent::PressEnter { .. } => self.search_server(cx),
            _ => {}
        }
    }

    /// Enter in the search box: ask the server to search every folder.
    fn search_server(&mut self, cx: &mut Context<Self>) {
        let query = self.query.trim().to_owned();
        if query.is_empty() {
            return;
        }
        match &self.wanted {
            Some(wanted) => {
                if let Ok(mut found) = self.found.lock() {
                    *found = None;
                }
                let _ = wanted.send(Request::Search(query));
                self.searching = true;
            }
            None => {
                if let Ok(mut status) = self.status.lock() {
                    *status = "Server search is not available in the demo".into();
                }
            }
        }
        cx.notify();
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
        self.messages = match &self.hits {
            Some(ids) => self.store.mail_messages_by_ids(ids).unwrap_or_default(),
            None => self
                .folder
                .as_deref()
                .and_then(|id| self.store.search_mail(id, &self.query, self.limit).ok())
                .unwrap_or_default(),
        };
        if !self
            .messages
            .iter()
            .any(|message| Some(&message.id) == self.selected.as_ref())
        {
            self.selected = None;
        }
        let shown = self.shown_ids();
        self.marks.prune(&shown);
    }

    /// The ids of the mails the list shows, in the order it shows them.
    fn shown_ids(&self) -> Vec<String> {
        self.messages
            .iter()
            .filter(|message| !self.unread_only || !message.is_read)
            .map(|message| message.id.clone())
            .collect()
    }

    /// The mails an action works on: the marked ones, else the open one.
    fn targets(&self) -> Vec<String> {
        self.marks
            .targets(&self.shown_ids(), self.selected.as_deref())
    }

    /// A click on a row. Plain: open it. Ctrl: add it to (or take it off) the marked ones.
    /// Shift: mark everything from the last plain or Ctrl click to this one.
    fn click_message(&mut self, id: String, ctrl: bool, shift: bool, cx: &mut Context<Self>) {
        let shown = self.shown_ids();
        if shift {
            self.marks.shift(&shown, self.selected.as_deref(), &id);
        } else if ctrl {
            self.marks.ctrl(&shown, self.selected.as_deref(), &id);
        } else {
            self.marks.plain(&id);
            self.select_message(id, cx);
            return;
        }
        cx.notify();
    }

    /// Called twice a second: a new body redraws at once, the cache is read again when `full`.
    pub fn tick(&mut self, full: bool, cx: &mut Context<Self>) {
        if let Some(pending) = self.pending.clone() {
            let done = pending.lock().ok().and_then(|mut state| {
                let done = state.done.take();
                if let Some(Err(error)) = &done {
                    state.message = format!("Could not sign in: {error}");
                    state.failed = true;
                }
                done
            });
            if let Some(Ok((store, wanted))) = done {
                self.store = store;
                self.wanted = Some(wanted);
                self.pending = None;
                self.engine = self.new_engine();
                self.load();
            }
            cx.notify();
            return;
        }
        let bodies = self.bodies.lock().map(|bodies| bodies.len()).unwrap_or(0)
            + self
                .attachments
                .lock()
                .map(|files| files.len())
                .unwrap_or(0);
        if full {
            self.load();
        }
        let mut sent = self.poll_calendar();
        if self.searching {
            let answer = self.found.lock().ok().and_then(|mut found| found.take());
            if let Some((query, result)) = answer {
                // An answer to an older query is dropped.
                if query == self.query.trim() {
                    self.searching = false;
                    match result {
                        Ok(ids) => self.hits = Some(ids),
                        Err(error) => {
                            if let Ok(mut status) = self.status.lock() {
                                *status = format!("Search failed: {error}");
                            }
                        }
                    }
                    self.load();
                    sent = true;
                }
            }
        }
        if self
            .compose
            .as_ref()
            .is_some_and(|compose| compose.sending || compose.saving)
        {
            let result = self.outbox.lock().ok().and_then(|mut outbox| outbox.take());
            let finished = result.is_some();
            match result {
                // A send closes the composer; a save keeps it open on the draft.
                Some(Ok(id)) => match &mut self.compose {
                    Some(compose) if compose.saving => {
                        compose.saving = false;
                        compose.draft_id = id.or(compose.draft_id.take());
                        compose.notice = Some("Draft saved".into());
                    }
                    _ => self.compose = None,
                },
                Some(Err(error)) => {
                    if let Some(compose) = &mut self.compose {
                        compose.sending = false;
                        compose.saving = false;
                        compose.error = Some(error);
                    }
                }
                None => {}
            }
            sent = finished;
        }
        if self.opening {
            let result = self.opened.lock().ok().and_then(|mut opened| opened.take());
            match result {
                Some(Ok(draft)) => {
                    self.opening = false;
                    self.ready_draft = Some(draft);
                    sent = true;
                }
                Some(Err(error)) => {
                    self.opening = false;
                    if let Ok(mut status) = self.status.lock() {
                        *status = format!("Could not open the draft: {error}");
                    }
                }
                None => {}
            }
        }
        if full || sent || bodies != self.seen_bodies {
            cx.notify();
        }
        self.seen_bodies = bodies;
        // Settles a resize, and picks up a mail that finished loading.
        self.pump(cx);
    }

    /// The text of a message to quote: its body when loaded, else the preview.
    fn original_text(&self, message: &MailMessageRecord) -> String {
        let loaded = self
            .bodies
            .lock()
            .ok()
            .and_then(|bodies| bodies.get(&message.id).cloned());
        match loaded {
            Some(Ok(body)) => body.text,
            _ => message.preview.clone(),
        }
    }

    fn open_compose(&mut self, kind: ComposeKind, window: &mut Window, cx: &mut Context<Self>) {
        // Reply and Forward work on one mail; with several marked there is no single source.
        if self.compose.is_some() || (self.marks.len() > 1 && !matches!(kind, ComposeKind::Blank)) {
            return;
        }
        let source = self
            .messages
            .iter()
            .find(|message| Some(&message.id) == self.selected.as_ref())
            .cloned();
        let (title, to, subject, text) = match (kind, &source) {
            (ComposeKind::Blank, _) => ("New message", String::new(), String::new(), String::new()),
            (ComposeKind::Reply, Some(message)) => (
                "Reply",
                message.from_address.clone().unwrap_or_default(),
                compose::reply_subject(&message.subject),
                compose::reply_text(
                    &sender_name(message),
                    &long_date(message.received_at),
                    &self.original_text(message),
                ),
            ),
            (ComposeKind::Forward, Some(message)) => (
                "Forward",
                String::new(),
                compose::forward_subject(&message.subject),
                compose::forward_text(
                    &sender_name(message),
                    &long_date(message.received_at),
                    &message.subject,
                    &self.original_text(message),
                ),
            ),
            // Reply and Forward need a message; a draft opens through `edit_draft`.
            _ => return,
        };
        let thread = match (kind, &source) {
            (ComposeKind::Reply, Some(message)) => Some(Thread {
                kind: ThreadKind::Reply,
                message_id: message.id.clone(),
            }),
            (ComposeKind::Forward, Some(message)) => Some(Thread {
                kind: ThreadKind::Forward,
                message_id: message.id.clone(),
            }),
            _ => None,
        };
        self.start_compose(
            Start {
                title,
                to,
                cc: String::new(),
                bcc: String::new(),
                subject,
                text,
                thread,
                draft_id: None,
            },
            kind,
            window,
            cx,
        );
    }

    /// Asks the sync thread for a draft in full; the composer opens when it arrives.
    fn edit_draft(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(wanted) = &self.wanted else { return };
        if self.opening || self.compose.is_some() {
            return;
        }
        if let Ok(mut opened) = self.opened.lock() {
            *opened = None;
        }
        if wanted.send(Request::OpenDraft(id)).is_ok() {
            self.opening = true;
            cx.notify();
        }
    }

    fn start_compose(
        &mut self,
        start: Start,
        kind: ComposeKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Start {
            title,
            to,
            cc,
            bcc,
            subject,
            text,
            thread,
            draft_id,
        } = start;
        let to_input = cx.new(|cx| InputState::new(window, cx).placeholder("Name@example.com, …"));
        to_input.update(cx, |input, cx| input.set_value(to, window, cx));
        let (show_cc, show_bcc) = (!cc.trim().is_empty(), !bcc.trim().is_empty());
        let cc_input = cx.new(|cx| InputState::new(window, cx).placeholder("Optional"));
        cc_input.update(cx, |input, cx| input.set_value(cc, window, cx));
        let bcc_input = cx.new(|cx| InputState::new(window, cx).placeholder("Optional"));
        bcc_input.update(cx, |input, cx| input.set_value(bcc, window, cx));
        let subject_input = cx.new(|cx| InputState::new(window, cx).placeholder("Add a subject"));
        subject_input.update(cx, |input, cx| input.set_value(subject, window, cx));
        let body = cx.new(|cx| TextareaState::new(window, cx).auto_grow(10, 30));
        body.update(cx, |input, cx| input.set_value(text, window, cx));
        match kind {
            ComposeKind::Reply => body.update(cx, |input, cx| input.focus(window, cx)),
            _ => to_input.update(cx, |input, cx| input.focus(window, cx)),
        }
        self.compose = Some(Compose {
            title,
            to: to_input,
            cc: cc_input,
            bcc: bcc_input,
            subject: subject_input,
            body,
            files: Vec::new(),
            show_cc,
            show_bcc,
            thread,
            draft_id,
            sending: false,
            saving: false,
            notice: None,
            error: None,
        });
        cx.notify();
    }

    /// Asks for files with the system picker and attaches what was chosen.
    fn attach_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.compose.as_ref().is_none_or(|compose| compose.sending) {
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(chosen) = receiver.await else { return };
            let paths = match chosen {
                Ok(Some(paths)) => paths,
                Ok(None) => return,
                Err(error) => {
                    this.update(cx, |this, cx| this.set_compose_error(error.to_string(), cx))
                        .ok();
                    return;
                }
            };
            let read = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .iter()
                        .map(|path| compose::read_attachment(path))
                        .collect()
                })
                .await;
            this.update(cx, |this, cx| this.add_files(read, cx)).ok();
        })
        .detach();
    }

    fn set_compose_error(&mut self, error: String, cx: &mut Context<Self>) {
        if let Some(compose) = &mut self.compose {
            compose.error = Some(error);
            cx.notify();
        }
    }

    fn add_files(&mut self, read: Vec<Result<NewAttachment, String>>, cx: &mut Context<Self>) {
        if let Some(compose) = &mut self.compose {
            compose.error = compose::add_attachments(&mut compose.files, read);
            cx.notify();
        }
    }

    /// The composer's fields as a message. A draft may have no recipient yet; a send may not.
    fn compose_mail(&self, draft: bool, cx: &Context<Self>) -> Result<NewMail, String> {
        let compose = self.compose.as_ref().ok_or("nothing to send")?;
        let to = compose.to.read(cx).value().to_string();
        let to = if draft {
            compose::optional_recipients(&to)?
        } else {
            compose::recipients(&to)?
        };
        Ok(NewMail {
            subject: compose.subject.read(cx).value().to_string(),
            body: compose.body.read(cx).value().to_string(),
            html: false,
            to,
            cc: compose::optional_recipients(compose.cc.read(cx).value().as_ref())?,
            bcc: compose::optional_recipients(compose.bcc.read(cx).value().as_ref())?,
            attachments: compose.files.clone(),
            thread: compose.thread.clone(),
            draft_id: compose.draft_id.clone(),
            save_to_sent: true,
        })
    }

    /// Sends the message, or saves it as a draft when `save` is set. The composer waits for the
    /// answer: a send closes it, a save keeps it open on the draft.
    fn submit_compose(&mut self, save: bool, cx: &mut Context<Self>) {
        if self
            .compose
            .as_ref()
            .is_none_or(|compose| compose.sending || compose.saving)
        {
            return;
        }
        let mail = match self.compose_mail(save, cx) {
            Ok(mail) => mail,
            Err(error) => {
                self.set_compose_error(error, cx);
                return;
            }
        };
        match &self.wanted {
            Some(wanted) => {
                if let Ok(mut outbox) = self.outbox.lock() {
                    *outbox = None;
                }
                let _ = wanted.send(if save {
                    Request::SaveDraft(mail)
                } else {
                    Request::Send(mail)
                });
                if let Some(compose) = &mut self.compose {
                    compose.sending = !save;
                    compose.saving = save;
                    compose.error = None;
                    compose.notice = None;
                }
            }
            // Demo mode has nowhere to send to.
            None => self.compose = None,
        }
        cx.notify();
    }

    fn send_compose(&mut self, cx: &mut Context<Self>) {
        self.submit_compose(false, cx);
    }

    fn compose_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(compose) = &self.compose else {
            return div().into_any_element();
        };
        let sending = compose.sending || compose.saving;
        let sending_label = compose.sending;
        let field = |label: &'static str, input: AnyElement| {
            h_flex()
                .gap(px(12.))
                .items_center()
                .pb(px(4.))
                .border_b_1()
                .border_color(theme::border())
                .child(
                    div()
                        .w(px(64.))
                        .flex_none()
                        .text_color(theme::text_muted())
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(input))
        };
        let send = h_flex()
            .id("compose-send")
            .h(px(32.))
            .px(px(14.))
            .gap(px(8.))
            .items_center()
            .rounded(px(6.))
            .bg(theme::color(BLUE_FILL))
            .text_color(white())
            .when(sending, |button| button.opacity(0.6))
            .when(!sending, |button| {
                button
                    .cursor_pointer()
                    .hover(|button| button.opacity(0.9))
                    .on_click(cx.listener(|this, _, _, cx| this.send_compose(cx)))
            })
            .child(ic(IconName::Send, 16., white()))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if sending_label { "Sending…" } else { "Send" }),
            );
        let attach = h_flex()
            .id("compose-attach")
            .h(px(32.))
            .px(px(12.))
            .gap(px(6.))
            .items_center()
            .rounded(px(6.))
            .text_size(px(13.))
            .when(!sending, |button| {
                button
                    .cursor_pointer()
                    .hover(|button| button.bg(theme::row_hover()))
                    .on_click(cx.listener(|this, _, window, cx| this.attach_files(window, cx)))
            })
            .child(ic(IconName::Paperclip, 16., theme::text()))
            .child("Attach");
        let chips =
            h_flex()
                .flex_wrap()
                .gap(px(8.))
                .children(compose.files.iter().enumerate().map(|(index, file)| {
                    h_flex()
                        .h(px(32.))
                        .max_w(px(300.))
                        .pl(px(10.))
                        .gap(px(8.))
                        .items_center()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::border())
                        .child(ic(IconName::Paperclip, 16., theme::text_muted()))
                        .child(div().truncate().text_size(px(13.)).child(file.name.clone()))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(theme::text_muted())
                                .child(attachment::size_label(file.bytes.len() as u64)),
                        )
                        .child(
                            div()
                                .id(format!("compose-remove-{index}"))
                                .size(px(28.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(6.))
                                .when(!sending, |button| {
                                    button
                                        .cursor_pointer()
                                        .hover(|button| button.bg(theme::row_hover()))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(compose) = &mut this.compose {
                                                if index < compose.files.len() {
                                                    compose.files.remove(index);
                                                }
                                            }
                                            cx.notify();
                                        }))
                                })
                                .child(ic(IconName::X, 14., theme::text_muted())),
                        )
                }));
        let save = h_flex()
            .id("compose-save")
            .h(px(32.))
            .px(px(12.))
            .items_center()
            .rounded(px(6.))
            .text_size(px(13.))
            .when(!sending, |button| {
                button
                    .cursor_pointer()
                    .hover(|button| button.bg(theme::row_hover()))
                    .on_click(cx.listener(|this, _, _, cx| this.submit_compose(true, cx)))
            })
            .child(if compose.saving {
                "Saving…"
            } else {
                "Save draft"
            });
        let discard = h_flex()
            .id("compose-discard")
            .h(px(32.))
            .px(px(12.))
            .items_center()
            .rounded(px(6.))
            .text_size(px(13.))
            .when(!sending, |button| {
                button
                    .cursor_pointer()
                    .hover(|button| button.bg(theme::row_hover()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.compose = None;
                        cx.notify();
                    }))
            })
            .child("Discard");
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .p(px(24.))
            .gap(px(12.))
            .child(
                h_flex()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(20.))
                            .font_weight(FontWeight::BOLD)
                            .child(compose.title),
                    )
                    .children(compose.notice.clone().map(|notice| {
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text_muted())
                            .child(notice)
                    }))
                    .child(attach)
                    .child(save)
                    .child(discard)
                    .child(send),
            )
            .child(field(
                "To",
                h_flex()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&compose.to).appearance(false).bordered(false)),
                    )
                    .when(!compose.show_cc, |row| {
                        row.child(
                            div()
                                .id("compose-show-cc")
                                .px(px(6.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .text_size(px(13.))
                                .text_color(theme::text_muted())
                                .hover(|link| link.bg(theme::row_hover()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(compose) = &mut this.compose {
                                        compose.show_cc = true;
                                    }
                                    cx.notify();
                                }))
                                .child("Cc"),
                        )
                    })
                    .when(!compose.show_bcc, |row| {
                        row.child(
                            div()
                                .id("compose-show-bcc")
                                .px(px(6.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .text_size(px(13.))
                                .text_color(theme::text_muted())
                                .hover(|link| link.bg(theme::row_hover()))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(compose) = &mut this.compose {
                                        compose.show_bcc = true;
                                    }
                                    cx.notify();
                                }))
                                .child("Bcc"),
                        )
                    })
                    .into_any_element(),
            ))
            .when(compose.show_cc, |pane| {
                pane.child(field(
                    "Cc",
                    Input::new(&compose.cc)
                        .appearance(false)
                        .bordered(false)
                        .into_any_element(),
                ))
            })
            .when(compose.show_bcc, |pane| {
                pane.child(field(
                    "Bcc",
                    Input::new(&compose.bcc)
                        .appearance(false)
                        .bordered(false)
                        .into_any_element(),
                ))
            })
            .child(field(
                "Subject",
                Input::new(&compose.subject)
                    .appearance(false)
                    .bordered(false)
                    .into_any_element(),
            ))
            .when(!compose.files.is_empty(), |pane| pane.child(chips))
            .child(
                div()
                    .id("compose-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(
                        Textarea::new(&compose.body)
                            .appearance(false)
                            .bordered(false),
                    ),
            )
            .children(compose.error.clone().map(|error| {
                div()
                    .text_size(px(12.))
                    .text_color(theme::red())
                    .child(error)
            }))
            .into_any_element()
    }

    fn select_folder(&mut self, id: String, cx: &mut Context<Self>) {
        if let Some(wanted) = &self.wanted {
            let _ = wanted.send(Request::Folder(id.clone()));
        }
        self.folder = Some(id);
        self.folder_delete = DeleteState::Idle;
        self.selected = None;
        self.marks.clear();
        self.limit = LIST_LIMIT;
        self.hits = None;
        self.searching = false;
        self.load();
        cx.notify();
    }

    /// Updates the cache now and tells the server; a failure undoes the cache.
    fn set_read(&mut self, id: String, read: bool, cx: &mut Context<Self>) {
        self.set_read_many(vec![id], read, cx);
    }

    fn set_read_many(&mut self, ids: Vec<String>, read: bool, cx: &mut Context<Self>) {
        let mut changed = false;
        for id in ids {
            if self.store.set_mail_read(&id, read).unwrap_or(false) {
                if let Some(wanted) = &self.wanted {
                    let _ = wanted.send(Request::Read(id, read));
                }
                changed = true;
            }
        }
        if changed {
            self.load();
            cx.notify();
        }
    }

    /// The read button: if any target is unread, all become read; else all become unread.
    fn toggle_read_targets(&mut self, cx: &mut Context<Self>) {
        let ids = self.targets();
        let any_unread = self
            .messages
            .iter()
            .any(|message| ids.contains(&message.id) && !message.is_read);
        self.set_read_many(ids, any_unread, cx);
    }

    /// The flag button: if any target is not flagged, all get flagged; else all lose the flag.
    fn toggle_flag_targets(&mut self, cx: &mut Context<Self>) {
        let ids = self.targets();
        let any_plain = self
            .messages
            .iter()
            .any(|message| ids.contains(&message.id) && !message.is_flagged);
        self.set_flag_many(ids, any_plain, cx);
    }

    /// Flags or unflags a message: the cache now, the server next; a failure undoes the cache.
    fn set_flag(&mut self, id: String, flagged: bool, cx: &mut Context<Self>) {
        self.set_flag_many(vec![id], flagged, cx);
    }

    fn set_flag_many(&mut self, ids: Vec<String>, flagged: bool, cx: &mut Context<Self>) {
        let mut changed = false;
        for id in ids {
            if self.store.set_mail_flag(&id, flagged).unwrap_or(false) {
                if let Some(wanted) = &self.wanted {
                    let _ = wanted.send(Request::Flag(id, flagged));
                }
                changed = true;
            }
        }
        if changed {
            self.load();
            cx.notify();
        }
    }

    /// Delete and Archive: a move on the server, then the cache drops the message. In demo
    /// mode there is no server, so the cache drops it at once.
    fn move_selected(&mut self, target: Target, cx: &mut Context<Self>) {
        let ids = self.targets();
        if ids.is_empty() {
            return;
        }
        match &self.wanted {
            Some(wanted) => {
                for id in ids {
                    let _ = wanted.send(Request::Move(id, target));
                }
            }
            None => {
                for id in &ids {
                    let _ = self.store.remove_mail(id);
                }
                self.load();
            }
        }
        self.marks.clear();
        cx.notify();
    }

    fn select_message(&mut self, id: String, cx: &mut Context<Self>) {
        if let Some(wanted) = &self.wanted {
            let known = self
                .bodies
                .lock()
                .is_ok_and(|bodies| matches!(bodies.get(&id), Some(Ok(body)) if body.complete));
            if !known {
                let _ = wanted.send(Request::Body(id.clone()));
            }
            let near = self.to_prepare(&id);
            if !near.is_empty() {
                let _ = wanted.send(Request::Prepare(near));
            }
        }
        // As Outlook does: opening a message reads it.
        self.set_read(id.clone(), true, cx);
        self.load_categories(&id);
        self.selected = Some(id);
        self.body_lines = BODY_LINES;
        self.selection.borrow_mut().clear();
        self.pump(cx);
        cx.notify();
    }

    /// The mails to get ready in the background when `id` opens: three above and three below
    /// it in the list, and the first ten unread, when not already loaded.
    fn to_prepare(&self, id: &str) -> Vec<String> {
        let at = self.messages.iter().position(|message| message.id == id);
        let around = at.into_iter().flat_map(|at| {
            let from = at.saturating_sub(3);
            self.messages[from..(at + 4).min(self.messages.len())].iter()
        });
        let unread = self
            .messages
            .iter()
            .filter(|message| !message.is_read)
            .take(10);
        let loaded = |id: &str| {
            self.bodies
                .lock()
                .is_ok_and(|bodies| matches!(bodies.get(id), Some(Ok(_))))
        };
        let mut ids: Vec<String> = Vec::new();
        for message in around.chain(unread) {
            if message.id != id && !ids.contains(&message.id) && !loaded(&message.id) {
                ids.push(message.id.clone());
            }
        }
        ids
    }

    /// What the body of `id` is: `None` while it has not arrived, else whether it has a prepared
    /// document and whether it is complete. Nothing is copied.
    fn body_state(&self, id: &str) -> Option<(bool, bool)> {
        let bodies = self.bodies.lock().ok()?;
        match bodies.get(id)? {
            Ok(body) => Some((body.prepared.is_some(), body.complete)),
            // An error will not change by itself.
            Err(_) => Some((false, true)),
        }
    }

    /// The prepared document of `id`, copied: it can be megabytes, so ask only when a layout is
    /// really wanted.
    fn prepared_copy(&self, id: &str) -> Option<String> {
        let bodies = self.bodies.lock().ok()?;
        let Some(Ok(body)) = bodies.get(id) else {
            return None;
        };
        body.prepared.clone()
    }

    fn ask_layout(
        &mut self,
        id: &str,
        prepared: String,
        complete: bool,
        width: u32,
        priority: Priority,
    ) {
        let answer = self
            .engine
            .as_ref()
            .map(|engine| engine.layout(id, prepared, width, priority));
        self.renders
            .start(id, width, complete, Instant::now(), answer);
    }

    /// One step of the layout work: ask for the layouts the open mail (and its neighbours)
    /// need, take the answers. True while there is more to wait for.
    fn step(&mut self, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        let mut changed = self.renders.poll(now);
        let width = self.pane_width.get().floor() as u32;
        if width != self.width_seen.0 {
            self.width_seen = (width, now);
        }
        let settled = now.saturating_duration_since(self.width_seen.1) >= Duration::from_millis(60);
        let mut more = false;
        if let Some(id) = self.selected.clone() {
            match self.body_state(&id) {
                Some((true, complete)) => {
                    if width == 0 {
                        more = true;
                    } else if self.renders.needs(&id, width, complete) {
                        // A new mail is laid out at once; a resize waits until it settles.
                        if settled || self.renders.show(&id, now).is_none() {
                            if let Some(prepared) = self.prepared_copy(&id) {
                                self.ask_layout(&id, prepared, complete, width, Priority::Now);
                                changed = true;
                            }
                        }
                        more = true;
                    }
                }
                // Plain text or an error: no layout will come, nothing to wait for.
                Some((false, _)) => {}
                // The body has not arrived yet.
                None => more = self.wanted.is_some(),
            }
            if width > 0 {
                let at = self.messages.iter().position(|message| message.id == id);
                let neighbours = at.into_iter().flat_map(|at| {
                    [at.checked_sub(1), Some(at + 1)]
                        .into_iter()
                        .flatten()
                        .filter_map(|n| self.messages.get(n))
                        .map(|message| message.id.clone())
                        .collect::<Vec<_>>()
                });
                for near in neighbours.collect::<Vec<_>>() {
                    if let Some((true, complete)) = self.body_state(&near)
                        && self.renders.needs(&near, width, complete)
                        && self.renders.show(&near, now).is_none()
                        && let Some(prepared) = self.prepared_copy(&near)
                    {
                        self.ask_layout(&near, prepared, complete, width, Priority::Near);
                    }
                }
            }
            let kind = self.show_kind(&id, now);
            if kind != self.drawn_kind {
                self.drawn_kind = kind;
                // Another picture: the old selection no longer points at anything.
                self.selection.borrow_mut().clear();
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
        more || self.renders.busy()
    }

    /// What the pane would draw for `id` right now, as a number that changes with the picture.
    fn show_kind(&self, id: &str, now: Instant) -> u8 {
        match self.renders.show(id, now) {
            Show::Layout(layout) => 10 + (Arc::as_ptr(&layout) as usize % 200) as u8,
            Show::Fallback => 1,
            Show::Placeholder => 2,
            Show::Quiet => 3,
            Show::None => 0,
        }
    }

    /// Runs `step` every 25 ms until nothing is left to wait for (at most 30 s: the tick starts
    /// it again).
    fn pump(&mut self, cx: &mut Context<Self>) {
        if self.pumping {
            return;
        }
        self.pumping = true;
        cx.spawn(async move |this, cx| {
            for _ in 0..1200 {
                cx.background_executor()
                    .timer(Duration::from_millis(25))
                    .await;
                match this.update(cx, |this, cx| this.step(cx)) {
                    Ok(true) => {}
                    _ => break,
                }
            }
            this.update(cx, |this, _| this.pumping = false).ok();
        })
        .detach();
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
                            .child("Rusty Outlook"),
                    ),
            );
        // Mail searches its folder, People its contacts; the calendar has no search.
        let input = match self.section {
            Section::Mail => &self.search,
            Section::People => &self.people_search,
            Section::Calendar => return div().relative().flex_none().w_full().child(bar),
        };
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
                    .child(Input::new(input).appearance(false).bordered(false)),
            );
        div()
            .relative()
            .flex_none()
            .w_full()
            .child(bar)
            .child(search)
    }

    fn rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                .cursor_pointer()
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
        v_flex()
            .w(px(RAIL_WIDTH))
            .h_full()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .child(
                item(IconName::Mail, "Mail", self.section == Section::Mail).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.section = Section::Mail;
                        cx.notify();
                    },
                )),
            )
            .child(
                item(
                    IconName::Calendar,
                    "Calendar",
                    self.section == Section::Calendar,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_calendar(cx))),
            )
            .child(
                item(IconName::Users, "People", self.section == Section::People)
                    .on_click(cx.listener(|this, _, _, cx| this.open_people(cx))),
            )
    }

    fn command_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
        // The read and flag buttons act on every marked mail; their labels say what they would
        // do to all of them.
        let ids = self.targets();
        let acted: Vec<&MailMessageRecord> = self
            .messages
            .iter()
            .filter(|message| ids.contains(&message.id))
            .collect();
        let selected = (!acted.is_empty()).then(|| {
            (
                String::new(),
                acted.iter().all(|message| message.is_read),
                acted.iter().all(|message| message.is_flagged),
            )
        });
        let draft = self
            .messages
            .iter()
            .find(|message| Some(&message.id) == self.selected.as_ref())
            .filter(|message| message.is_draft)
            .map(|message| message.id.clone());
        let (read_icon, read_label) = match selected {
            Some((_, true, _)) => (IconName::Mail, "Mark as unread"),
            _ => (IconName::MailOpen, "Mark as read"),
        };
        let flag_label = match selected {
            Some((_, _, true)) => "Unflag",
            _ => "Flag",
        };
        let flag = command("cmd-flag", IconName::Flag, flag_label)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_flag_targets(cx)));
        let toggle = command("cmd-read", read_icon, read_label)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_read_targets(cx)));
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
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_compose(ComposeKind::Blank, window, cx)
                    }))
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
            .children(draft.map(|id| {
                command("cmd-edit", IconName::Pencil, "Edit")
                    .on_click(cx.listener(move |this, _, _, cx| this.edit_draft(id.clone(), cx)))
            }))
            .child(command("cmd-reply", IconName::Reply, "Reply").on_click(
                cx.listener(|this, _, window, cx| {
                    this.open_compose(ComposeKind::Reply, window, cx)
                }),
            ))
            .child(
                command("cmd-forward", IconName::Forward, "Forward").on_click(cx.listener(
                    |this, _, window, cx| this.open_compose(ComposeKind::Forward, window, cx),
                )),
            )
            .child(toggle)
            .child(flag)
    }

    fn folder_row(
        &self,
        prefix: &str,
        folder: &MailFolderRecord,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = folder.id.clone();
        let active = Some(&folder.id) == self.folder.as_ref();
        h_flex()
            .id(ElementId::Name(format!("{prefix}-{}", folder.id).into()))
            .relative()
            .h(px(32.))
            .pl(px(10. + 16. * depth as f32))
            .pr(px(10.))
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
        let favorites: Vec<_> = folder_tree(&self.folders)
            .into_iter()
            .filter(|(depth, _)| *depth == 0)
            .map(|(_, folder)| folder)
            .filter(|folder| {
                matches!(
                    folder_icon(&folder.name),
                    IconName::Inbox | IconName::Send | IconName::File
                )
            })
            .map(|folder| self.folder_row("fav", folder, 0, cx))
            .collect();
        let all: Vec<_> = folder_tree(&self.folders)
            .into_iter()
            .map(|(depth, folder)| self.folder_row("all", folder, depth, cx))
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
            .child(self.folder_tools(cx))
            .child(self.settings_row(cx))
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
        let marked = self.marks.contains(&message.id);
        let unread = !message.is_read;
        let sender = sender_name(message);
        let tag = format!("message-{}", message.id);
        h_flex()
            .debug_selector(move || tag.clone())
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
            .when(marked, |row| row.bg(blue().opacity(0.22)))
            .hover(|row| row.bg(theme::row_hover()))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                let keys = event.modifiers();
                this.click_message(id.clone(), keys.control, keys.shift, cx)
            }))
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
                            .when(message.is_flagged, |line| {
                                line.child(ic(IconName::Flag, 13., theme::red()))
                            })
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

    fn show_more(&mut self, cx: &mut Context<Self>) {
        self.limit += LIST_LIMIT;
        self.load();
        cx.notify();
    }

    /// Beside the folder name: the search count, or the sync state with how many messages the
    /// folder holds so far.
    fn list_status(&self) -> String {
        if self.searching {
            return "Searching all folders…".into();
        }
        if self.hits.is_some() {
            return format!("{} found on the server", self.messages.len());
        }
        if !self.query.trim().is_empty() {
            return format!("{} found · Enter searches all folders", self.messages.len());
        }
        let status = self.status.lock().map(|s| s.clone()).unwrap_or_default();
        match &self.folder {
            Some(folder) if status.starts_with("Syncing") => {
                let held = self.store.mail_message_count(folder).unwrap_or(0);
                format!("{status} {held} messages")
            }
            _ => status,
        }
    }

    fn list_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self
            .folders
            .iter()
            .find(|folder| Some(&folder.id) == self.folder.as_ref())
            .map(|folder| folder.name.clone())
            .unwrap_or_default();
        self.sync_list();
        let rows = self.list_rows.clone();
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
                            .child(self.list_status()),
                    )
                    .child(self.pill("pill-all", "All", false, cx))
                    .child(self.pill("pill-unread", "Unread", true, cx)),
            )
            .child(
                div()
                    .id("message-list")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        list(
                            self.list_state.clone(),
                            cx.processor(move |this, index: usize, _, cx| {
                                let row = rows.borrow().get(index).cloned();
                                match row {
                                    Some(ListRow::Header(group)) => this.group_header(group),
                                    Some(ListRow::Message(at)) => match this.messages.get(at) {
                                        Some(message) => {
                                            let message = message.clone();
                                            this.message_row(&message, cx).into_any_element()
                                        }
                                        None => div().into_any_element(),
                                    },
                                    Some(ListRow::More) => this.show_more_button(cx),
                                    None => div().into_any_element(),
                                }
                            }),
                        )
                        .size_full(),
                    )
                    .child(Scrollbar::vertical(&self.list_state)),
            )
    }

    /// What the list shows, line by line: the mails that pass the filter under their age group,
    /// then the button for more when the limit was reached.
    fn build_rows(&self) -> Vec<ListRow> {
        let mut rows = Vec::new();
        let mut last_group = "";
        for (at, message) in self.messages.iter().enumerate() {
            if self.unread_only && message.is_read {
                continue;
            }
            let group = age_group(message.received_at);
            if group != last_group {
                last_group = group;
                rows.push(ListRow::Header(group));
            }
            rows.push(ListRow::Message(at));
        }
        if self.messages.len() >= self.limit {
            rows.push(ListRow::More);
        }
        rows
    }

    /// Brings the list in step with `build_rows`. The list forgets its scroll position when
    /// told the rows changed, so that happens only when the lines themselves differ (another
    /// folder, a search, a mail gone); reading or marking a mail changes none of them. When
    /// the line at the top is still the same, the list stays there.
    fn sync_list(&self) {
        let rows = self.build_rows();
        let keys: Vec<String> = rows
            .iter()
            .map(|row| match row {
                ListRow::Header(group) => format!("group:{group}"),
                ListRow::Message(at) => format!("mail:{}", self.messages[*at].id),
                ListRow::More => "more".into(),
            })
            .collect();
        *self.list_rows.borrow_mut() = rows;
        let mut known = self.list_keys.borrow_mut();
        if *known != keys {
            let top = self.list_state.logical_scroll_top();
            self.list_state.reset(keys.len());
            if known.get(top.item_ix).is_some() && known.get(top.item_ix) == keys.get(top.item_ix) {
                self.list_state.scroll_to(top);
            }
            *known = keys;
        }
    }

    fn group_header(&self, group: &'static str) -> AnyElement {
        div()
            .flex_none()
            .px(px(18.))
            .pt(px(10.))
            .pb(px(4.))
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::text_muted())
            .child(group)
            .into_any_element()
    }

    fn show_more_button(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("show-more")
            .flex_none()
            .mx(px(6.))
            .my(px(8.))
            .h(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(blue())
            .hover(|row| row.bg(theme::row_hover()))
            .on_click(cx.listener(|this, _, _, cx| this.show_more(cx)))
            .child("Show more messages")
            .into_any_element()
    }

    /// The body as lines, scrollable; the preview until the body arrives.
    fn body(&self, message: &MailMessageRecord, cx: &mut Context<Self>) -> AnyElement {
        let loaded = self
            .bodies
            .lock()
            .ok()
            .and_then(|bodies| bodies.get(&message.id).cloned());
        let (text, muted) = match loaded {
            Some(Ok(body)) if body.prepared.is_some() => {
                match self.renders.show(&message.id, Instant::now()) {
                    Show::Layout(layout) => return self.canvas_body(&layout, cx),
                    Show::Placeholder => return self.waiting_body("Loading…"),
                    Show::Quiet | Show::None => return self.waiting_body(""),
                    Show::Fallback => match body.html {
                        Some(html) => return Self::rich_body(&message.id, html),
                        None => (body.text, false),
                    },
                }
            }
            Some(Ok(body)) => match body.html {
                Some(html) => return Self::rich_body(&message.id, html),
                None => (body.text, false),
            },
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
            // ponytail: the lines shown so far are plain divs; a virtual list if real mails need
            // more than a few thousand.
            .children(
                text.lines()
                    .take(self.body_lines)
                    .map(|line| div().min_h(px(20.)).child(line.to_owned())),
            )
            .when(text.lines().count() > self.body_lines, |body| {
                body.child(
                    h_flex().py(px(8.)).child(
                        h_flex()
                            .id("body-more")
                            .h(px(28.))
                            .px(px(12.))
                            .items_center()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(theme::border_strong())
                            .text_size(px(13.))
                            .cursor_pointer()
                            .hover(|button| button.bg(theme::row_hover()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.body_lines += BODY_LINES;
                                cx.notify();
                            }))
                            .child("Show more"),
                    ),
                )
            })
            .into_any_element()
    }

    /// An HTML mail drawn from the layout the browser computed.
    fn canvas_body(&self, layout: &Arc<Layout>, cx: &mut Context<Self>) -> AnyElement {
        let width = self.pane_width.clone();
        let copied = layout.clone();
        let selection = self.selection.clone();
        v_flex()
            .id("body")
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .pb(px(12.))
            .track_focus(&self.body_focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| window.focus(&this.body_focus, cx)),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let keys = &event.keystroke;
                if keys.modifiers.control && !keys.modifiers.shift {
                    match keys.key.as_str() {
                        "c" => this.copy_selection(cx),
                        "a" => this.select_all_text(cx),
                        _ => {}
                    }
                }
            }))
            .child(width_probe(move |w| width.set(w)))
            .child(
                h_flex().justify_end().child(
                    div()
                        .id("copy-text")
                        .px(px(8.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .cursor_pointer()
                        .hover(|button| button.bg(theme::row_hover()))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            copy_text(&copied, &selection.borrow(), cx)
                        }))
                        .child("Copy text"),
                ),
            )
            .child(mail_canvas(layout.clone(), self.selection.clone()))
            .when(layout.truncated, |body| {
                body.child(
                    div()
                        .py(px(8.))
                        .text_size(px(12.))
                        .text_color(theme::text_muted())
                        .child("This message is very long: only the first part is shown."),
                )
            })
            .into_any_element()
    }

    /// The layout drawn for the open mail, if any.
    fn shown_layout(&self) -> Option<Arc<Layout>> {
        let id = self.selected.as_ref()?;
        match self.renders.show(id, Instant::now()) {
            Show::Layout(layout) => Some(layout),
            _ => None,
        }
    }

    /// Ctrl+C in the reading pane: the selected text, when there is some.
    fn copy_selection(&self, cx: &mut Context<Self>) {
        if let Some(layout) = self.shown_layout()
            && let Some(text) = self.selection.borrow().text(&layout)
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Ctrl+A in the reading pane.
    fn select_all_text(&mut self, cx: &mut Context<Self>) {
        if let Some(layout) = self.shown_layout() {
            self.selection.borrow_mut().select_all(&layout);
            cx.notify();
        }
    }

    /// The reading pane while the layout is on its way: it also measures the pane.
    fn waiting_body(&self, text: &str) -> AnyElement {
        let width = self.pane_width.clone();
        v_flex()
            .id("body")
            .flex_1()
            .min_h_0()
            .text_color(theme::text_muted())
            .child(width_probe(move |w| width.set(w)))
            .child(text.to_owned())
            .into_any_element()
    }

    /// HTML mail with its formatting. The text was cleaned in `body::to_rich`: no images, no
    /// styles; links only to web and mail addresses, opened in the default browser or mail app.
    /// This is the simplified layout, used when the browser cannot lay the mail out.
    fn rich_body(id: &str, html: String) -> AnyElement {
        v_flex()
            .id("body")
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .pb(px(12.))
            .child(
                div()
                    .py(px(4.))
                    .text_size(px(11.))
                    .text_color(theme::text_muted())
                    .child("Simplified layout"),
            )
            .child(
                TextView::html(SharedString::from(format!("body-{id}")), html)
                    .selectable(true)
                    .on_link_click(|url, _, _, cx| cx.open_url(url)),
            )
            .into_any_element()
    }

    /// Asks the sync thread to save an attachment of the open message.
    fn save_attachment(&mut self, message: &str, file: &MailAttachment) {
        match &self.wanted {
            Some(wanted) => {
                let _ = wanted.send(Request::Save(message.to_owned(), file.clone()));
                if let Ok(mut status) = self.status.lock() {
                    *status = format!("Saving {}…", file.name);
                }
            }
            None => {
                if let Ok(mut status) = self.status.lock() {
                    *status = "Saving is not available in the demo".into();
                }
            }
        }
    }

    /// One chip per file attachment of the message; a click saves it to Downloads.
    fn attachment_row(&self, message: &str, cx: &mut Context<Self>) -> Option<Div> {
        let files = self.attachments.lock().ok()?.get(message)?.clone();
        if files.is_empty() {
            return None;
        }
        Some(
            h_flex()
                .flex_wrap()
                .gap(px(8.))
                .children(files.into_iter().enumerate().map(|(index, file)| {
                    let id = message.to_owned();
                    let label = file.name.clone();
                    let size = attachment::size_label(file.size);
                    h_flex()
                        .id(format!("attachment-{index}"))
                        .h(px(36.))
                        .max_w(px(300.))
                        .px(px(10.))
                        .gap(px(8.))
                        .items_center()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::border())
                        .cursor_pointer()
                        .hover(|chip| chip.bg(theme::row_hover()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.save_attachment(&id, &file);
                            cx.notify();
                        }))
                        .child(ic(IconName::Paperclip, 16., theme::text_muted()))
                        .child(div().truncate().text_size(px(13.)).child(label))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(theme::text_muted())
                                .child(size),
                        )
                })),
        )
    }

    fn reading_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let message = self
            .messages
            .iter()
            .find(|message| Some(&message.id) == self.selected.as_ref());
        let pane = v_flex().flex_1().min_w_0().h_full();
        if self.marks.len() > 1 {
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
                        .child(format!("{} messages selected", self.marks.len())),
                )
                .child("Delete, Archive, Mark as read and Flag act on all of them");
        }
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
            .children(self.categories_row(&message.id, cx))
            .children(self.attachment_row(&message.id, cx))
            .child(self.body(message, cx))
    }
}

impl MailView {
    /// The window while the browser starts and the user signs in.
    /// "Try again" on the sign-in screen: clears the failure and starts the sign-in once more.
    fn retry_signin(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = &self.pending else {
            return;
        };
        let retry = pending.lock().ok().and_then(|mut state| {
            let retry = state.retry.clone()?;
            *state = SignIn {
                message: "Signing in…".into(),
                retry: Some(retry.clone()),
                ..SignIn::default()
            };
            Some(retry)
        });
        if let Some(retry) = retry {
            retry();
        }
        cx.notify();
    }

    fn signin_screen(&self, pending: &Pending, cx: &mut Context<Self>) -> impl IntoElement {
        let (message, failed) = pending
            .lock()
            .map(|state| (state.message.clone(), state.failed))
            .unwrap_or_default();
        v_flex()
            .size_full()
            .bg(theme::background())
            .text_color(theme::text())
            .text_size(px(14.))
            .child(self.title_bar())
            .child(
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(px(10.))
                    .child(ic(IconName::Mail, 56., blue()))
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Sign in to Rusty Outlook"),
                    )
                    .child(
                        div()
                            .max_w(px(480.))
                            .text_center()
                            .text_color(if failed {
                                theme::color(0xd13438)
                            } else {
                                theme::text_muted()
                            })
                            .child(message),
                    )
                    .when(failed, |column| {
                        column.child(
                            h_flex()
                                .id("signin-retry")
                                .h(px(32.))
                                .px(px(16.))
                                .items_center()
                                .rounded(px(6.))
                                .bg(theme::color(BLUE_FILL))
                                .text_color(white())
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| this.retry_signin(cx)))
                                .child("Try again"),
                        )
                    }),
            )
    }
}

impl Render for MailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A draft asked for with Edit arrived; the composer needs the window to build its inputs.
        if let Some(draft) = self.ready_draft.take() {
            let was_html = draft.was_html;
            if self.compose.is_none() {
                self.start_compose(
                    Start {
                        title: "Draft",
                        to: draft.to.join(", "),
                        cc: draft.cc.join(", "),
                        bcc: draft.bcc.join(", "),
                        subject: draft.subject,
                        text: draft.body,
                        thread: None,
                        draft_id: Some(draft.id),
                    },
                    ComposeKind::Draft,
                    window,
                    cx,
                );
                if let (true, Some(compose)) = (was_html, self.compose.as_mut()) {
                    compose.notice =
                        Some("This draft had formatting; saving it keeps only the text".into());
                }
            }
        }
        if let Some(pending) = &self.pending {
            return self.signin_screen(&pending.clone(), cx).into_any_element();
        }
        if self.section == Section::People {
            return v_flex()
                .size_full()
                .bg(theme::background())
                .text_color(theme::text())
                .text_size(px(14.))
                .child(self.title_bar())
                .child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .child(self.rail(cx))
                        .child(self.people_pane(cx)),
                )
                .into_any_element();
        }
        if self.section == Section::Calendar {
            return v_flex()
                .size_full()
                .bg(theme::background())
                .text_color(theme::text())
                .text_size(px(14.))
                .child(self.title_bar())
                .child(
                    h_flex()
                        .flex_1()
                        .min_h_0()
                        .child(self.rail(cx))
                        .child(self.calendar_pane(cx)),
                )
                .into_any_element();
        }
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
            .child(if self.compose.is_some() {
                self.compose_pane(cx).into_any_element()
            } else {
                self.reading_pane(cx).into_any_element()
            });
        v_flex()
            .size_full()
            .bg(theme::background())
            .text_color(theme::text())
            .text_size(px(14.))
            .child(self.title_bar())
            .child(
                h_flex().flex_1().min_h_0().child(self.rail(cx)).child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(self.command_bar(cx))
                        .child(panes),
                ),
            )
            .into_any_element()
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
/// The folders as the tree shows them: each with its depth, a parent followed by what is under
/// it, in the stored order among siblings. A folder whose parent is not in the list (the
/// mailbox root, never listed) starts a branch. One caught in a cycle is shown at the end.
fn folder_tree(folders: &[MailFolderRecord]) -> Vec<(usize, &MailFolderRecord)> {
    fn walk<'a>(
        folders: &'a [MailFolderRecord],
        parent: Option<&str>,
        depth: usize,
        seen: &mut std::collections::HashSet<&'a str>,
        out: &mut Vec<(usize, &'a MailFolderRecord)>,
    ) {
        for folder in folders.iter().filter(|folder| {
            let top = folder
                .parent_id
                .as_deref()
                .is_none_or(|id| !folders.iter().any(|other| other.id == id));
            match parent {
                None => top,
                Some(parent) => folder.parent_id.as_deref() == Some(parent),
            }
        }) {
            if seen.insert(&folder.id) {
                out.push((depth, folder));
                walk(folders, Some(&folder.id), depth + 1, seen, out);
            }
        }
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    walk(folders, None, 0, &mut seen, &mut out);
    out.extend(
        folders
            .iter()
            .filter(|folder| !seen.contains(folder.id.as_str()))
            .map(|folder| (0, folder)),
    );
    out
}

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

    use gpui_kit::{TestAppContext, px};
    use store::{MailFolderRecord, Store};

    use super::{MailView, folder_tree};

    #[gpui_kit::test]
    fn typing_in_the_search_box_filters_the_open_folder(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                store,
                None,
                Arc::default(),
                bodies,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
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

    fn record(id: &str, parent: Option<&str>) -> MailFolderRecord {
        MailFolderRecord {
            id: id.into(),
            name: id.into(),
            parent_id: parent.map(str::to_owned),
            unread: 0,
            total: 0,
        }
    }

    #[test]
    fn subfolders_nest_under_their_parent_whatever_the_stored_order() {
        // The sync puts the Inbox first, so its children are no longer next to it.
        let folders = [
            record("inbox", Some("root")),
            record("sent", Some("root")),
            record("a", Some("inbox")),
            record("a1", Some("a")),
            record("b", Some("inbox")),
        ];
        let tree: Vec<(usize, &str)> = folder_tree(&folders)
            .into_iter()
            .map(|(depth, folder)| (depth, folder.id.as_str()))
            .collect();
        assert_eq!(
            tree,
            [(0, "inbox"), (1, "a"), (2, "a1"), (1, "b"), (0, "sent")]
        );
    }

    #[test]
    fn a_folder_cycle_does_not_loop_and_no_folder_is_lost() {
        let folders = [
            record("a", Some("b")),
            record("b", Some("a")),
            record("c", None),
        ];
        let tree = folder_tree(&folders);
        let mut ids: Vec<&str> = tree.iter().map(|(_, folder)| folder.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["a", "b", "c"]);
    }

    /// A view of the demo mailbox plus `extra` more mails in the Inbox (`m-100`, `m-101`, …).
    fn crowded(
        extra: usize,
        cx: &mut TestAppContext,
    ) -> (gpui_kit::Entity<MailView>, &mut gpui_kit::VisualTestContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let more: Vec<store::MailMessageRecord> = (100..100 + extra)
            .map(|i| store::MailMessageRecord {
                id: format!("m-{i}"),
                folder_id: "inbox".into(),
                subject: format!("Subject number {i}"),
                preview: "preview text".into(),
                from_name: Some("Someone Else".into()),
                from_address: Some("x@example.test".into()),
                to_addresses: "you@example.test".into(),
                received_at: 1_797_000_000 - i as i64 * 600,
                is_read: true,
                has_attachments: false,
                is_flagged: false,
                is_draft: false,
                importance: None,
                conversation_id: None,
            })
            .collect();
        store.apply_mail_changes(&more, &[]).unwrap();
        cx.add_window_view(|window, cx| {
            MailView::new(
                store,
                None,
                Arc::default(),
                bodies,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        })
    }

    fn draw(cx: &mut gpui_kit::VisualTestContext) {
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx);
        });
    }

    #[gpui_kit::test]
    fn the_list_builds_only_the_rows_on_screen(cx: &mut TestAppContext) {
        let (_view, cx) = crowded(150, cx);
        draw(cx);
        assert!(
            cx.debug_bounds("message-demo-0").is_some(),
            "first row shows"
        );
        assert!(
            cx.debug_bounds("message-m-200").is_none(),
            "a row far below the screen is not built"
        );
    }

    #[gpui_kit::test]
    fn a_click_keeps_the_scroll_position_of_the_list(cx: &mut TestAppContext) {
        let (view, cx) = crowded(150, cx);
        draw(cx);
        let state = view.read_with(cx, |view, _| view.list_state.clone());
        state.scroll_by(px(3000.));
        draw(cx);
        let before = state.logical_scroll_top().item_ix;
        assert!(before > 10, "scrolled down, at row {before}");
        // Opening a mail reads it: the rows keep their places, the list stays where it is.
        view.update(cx, |view, cx| {
            view.click_message("m-130".into(), false, false, cx)
        });
        draw(cx);
        assert_eq!(state.logical_scroll_top().item_ix, before);
        // A mark does not move it either.
        view.update(cx, |view, cx| {
            view.click_message("m-140".into(), true, false, cx)
        });
        draw(cx);
        assert_eq!(state.logical_scroll_top().item_ix, before);
    }

    #[gpui_kit::test]
    fn ctrl_and_shift_clicks_mark_several_mails_and_one_action_moves_them_all(
        cx: &mut TestAppContext,
    ) {
        use crate::sync::{Request, Target};

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                store,
                Some(wanted),
                Arc::default(),
                bodies,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        let click = |cx: &mut gpui_kit::VisualTestContext, id: &str, ctrl: bool, shift: bool| {
            view.update(cx, |view, cx| {
                view.click_message(id.into(), ctrl, shift, cx)
            })
        };
        let marked =
            |cx: &mut gpui_kit::VisualTestContext| view.read_with(cx, |view, _| view.marks.len());
        click(cx, "demo-1", false, false);
        // Ctrl+click adds to the open mail; shift+click takes the range from the anchor.
        click(cx, "demo-3", true, false);
        click(cx, "demo-5", true, false);
        assert_eq!(marked(cx), 3);
        click(cx, "demo-1", false, false);
        assert_eq!(marked(cx), 0);
        click(cx, "demo-2", false, true);
        assert_eq!(marked(cx), 2, "demo-1 and demo-2");
        click(cx, "demo-4", false, true);
        assert_eq!(marked(cx), 4, "demo-1 to demo-4");
        while requests.try_recv().is_ok() {}

        // One Move per marked mail.
        view.update(cx, |view, cx| view.move_selected(Target::Deleted, cx));
        let mut moved = Vec::new();
        while let Ok(request) = requests.try_recv() {
            if let Request::Move(id, Target::Deleted) = request {
                moved.push(id);
            }
        }
        assert_eq!(moved, ["demo-1", "demo-2", "demo-3", "demo-4"]);
    }

    #[gpui_kit::test]
    fn marked_mails_are_read_and_flagged_together(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                store,
                None,
                Arc::default(),
                bodies,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        // demo-0, demo-3 and demo-6 are unread, demo-1 is read.
        view.update(cx, |view, cx| {
            view.click_message("demo-0".into(), false, false, cx)
        });
        view.update(cx, |view, cx| {
            view.click_message("demo-3".into(), true, false, cx)
        });
        view.update(cx, |view, cx| {
            view.click_message("demo-1".into(), true, false, cx)
        });
        let read = |cx: &mut gpui_kit::VisualTestContext| {
            view.read_with(cx, |view, _| {
                ["demo-0", "demo-1", "demo-3"]
                    .map(|id| view.messages.iter().find(|m| m.id == id).unwrap().is_read)
            })
        };
        // Opening demo-0 read it; demo-3 is still unread, so the action marks all as read.
        assert_eq!(read(cx), [true, true, false]);
        view.update(cx, |view, cx| view.toggle_read_targets(cx));
        assert_eq!(read(cx), [true, true, true]);
        // All read now: the same action marks all unread.
        view.update(cx, |view, cx| view.toggle_read_targets(cx));
        assert_eq!(read(cx), [false, false, false]);

        let flagged = |cx: &mut gpui_kit::VisualTestContext| {
            view.read_with(cx, |view, _| {
                ["demo-0", "demo-1", "demo-3"].map(|id| {
                    view.messages
                        .iter()
                        .find(|m| m.id == id)
                        .unwrap()
                        .is_flagged
                })
            })
        };
        view.update(cx, |view, cx| view.toggle_flag_targets(cx));
        assert_eq!(flagged(cx), [true, true, true]);
        view.update(cx, |view, cx| view.toggle_flag_targets(cx));
        assert_eq!(flagged(cx), [false, false, false]);
    }

    #[gpui_kit::test]
    fn a_plain_text_mail_leaves_nothing_to_wait_for(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let (wanted, _requests) = tokio::sync::mpsc::unbounded_channel();
        let kept = bodies.clone();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                store,
                Some(wanted),
                Arc::default(),
                bodies,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        let step = |cx: &mut gpui_kit::VisualTestContext| {
            view.update(cx, |view, cx| {
                // No browser in this test: neighbouring layouts fail at once instead of waiting.
                view.engine = None;
                view.pane_width.set(620.);
                view.step(cx)
            })
        };
        // demo-1 is plain text: no layout will ever be asked for it, so the pump can stop.
        view.update(cx, |view, cx| view.select_message("demo-1".into(), cx));
        assert!(!step(cx));
        // A body that has not arrived yet is still waited for.
        kept.lock().unwrap().remove("demo-1");
        assert!(step(cx));
    }

    #[gpui_kit::test]
    fn delete_and_archive_drop_the_selected_message(cx: &mut TestAppContext) {
        use crate::sync::Target;

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                store,
                None,
                Arc::default(),
                bodies,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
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

    #[gpui_kit::test]
    fn reply_is_prefilled_and_send_hands_a_draft_to_the_sync_thread(cx: &mut TestAppContext) {
        use super::ComposeKind;
        use crate::sync::Request;

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                store,
                Some(wanted),
                Arc::default(),
                bodies,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        let open = |cx: &mut gpui_kit::VisualTestContext, kind| {
            cx.update(|window, app| {
                view.update(app, |view, cx| view.open_compose(kind, window, cx))
            });
        };
        let value = |cx: &mut gpui_kit::VisualTestContext| {
            view.read_with(cx, |view, cx| {
                let compose = view.compose.as_ref().expect("composer open");
                (
                    compose.to.read(cx).value().to_string(),
                    compose.subject.read(cx).value().to_string(),
                    compose.body.read(cx).value().to_string(),
                )
            })
        };

        // A reply needs a message.
        open(cx, ComposeKind::Reply);
        assert!(view.read_with(cx, |view, _| view.compose.is_none()));

        view.update(cx, |view, cx| view.select_message("demo-1".into(), cx));
        // Selecting asked for the body and read the message; drain those requests.
        while requests.try_recv().is_ok() {}
        open(cx, ComposeKind::Reply);
        let (to, subject, body) = value(cx);
        assert_eq!(to, "bob@example.test");
        assert_eq!(subject, "Re: Invoice 2026-114 #2");
        assert!(body.contains("Bob Sample wrote:\n> Hi,"), "{body}");

        // A bad Cc keeps the composer open and sends nothing.
        let set = |cx: &mut gpui_kit::VisualTestContext, cc: &str, bcc: &str| {
            cx.update(|window, app| {
                view.update(app, |view, cx| {
                    let compose = view.compose.as_ref().unwrap();
                    compose
                        .cc
                        .update(cx, |input, cx| input.set_value(cc, window, cx));
                    compose
                        .bcc
                        .update(cx, |input, cx| input.set_value(bcc, window, cx));
                })
            });
        };
        set(cx, "nobody", "");
        view.update(cx, |view, cx| view.send_compose(cx));
        assert!(requests.try_recv().is_err());
        let error = view.read_with(cx, |view, _| view.compose.as_ref().unwrap().error.clone());
        assert_eq!(error.as_deref(), Some("\"nobody\" is not an email address"));

        // No recipient typed over: the reply's own is used; send it.
        set(cx, "c@example.test; d@example.test", "e@example.test");
        view.update(cx, |view, cx| view.send_compose(cx));
        match requests.try_recv() {
            Ok(Request::Send(draft)) => {
                assert_eq!(draft.to, ["bob@example.test"]);
                assert_eq!(draft.cc, ["c@example.test", "d@example.test"]);
                assert_eq!(draft.bcc, ["e@example.test"]);
                assert_eq!(draft.subject, "Re: Invoice 2026-114 #2");
                assert!(!draft.html && draft.save_to_sent);
                assert_eq!(
                    draft.thread,
                    Some(graph::Thread {
                        kind: graph::ThreadKind::Reply,
                        message_id: "demo-1".into()
                    })
                );
            }
            _ => panic!("expected a Send request"),
        }
        assert!(view.read_with(cx, |view, _| {
            view.compose.as_ref().is_some_and(|compose| compose.sending)
        }));
    }

    #[gpui_kit::test]
    fn a_draft_opens_with_edit_saves_in_place_and_is_sent_by_its_id(cx: &mut TestAppContext) {
        use crate::sync::{OpenedDraft, Request};

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let opened = Arc::new(Mutex::new(None));
        let outbox = Arc::new(Mutex::new(None));
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                store,
                Some(wanted),
                Arc::default(),
                bodies,
                outbox.clone(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_opened(opened.clone())
        });
        view.update(cx, |view, cx| {
            view.select_message("demo-1".into(), cx);
            for message in &mut view.messages {
                message.is_draft = message.id == "demo-1";
            }
        });
        while requests.try_recv().is_ok() {}

        view.update(cx, |view, cx| view.edit_draft("demo-1".into(), cx));
        match requests.try_recv() {
            Ok(Request::OpenDraft(id)) => assert_eq!(id, "demo-1"),
            _ => panic!("expected an OpenDraft request"),
        }
        *opened.lock().unwrap() = Some(Ok(OpenedDraft {
            id: "demo-1".into(),
            to: vec!["a@example.test".into(), "b@example.test".into()],
            cc: vec!["c@example.test".into()],
            bcc: Vec::new(),
            subject: "Plan".into(),
            body: "First lines".into(),
            was_html: true,
        }));
        view.update(cx, |view, cx| view.tick(false, cx));
        cx.run_until_parked();
        let fields = view.read_with(cx, |view, cx| {
            let compose = view.compose.as_ref().expect("the draft opened");
            (
                compose.to.read(cx).value().to_string(),
                compose.cc.read(cx).value().to_string(),
                compose.subject.read(cx).value().to_string(),
                compose.body.read(cx).value().to_string(),
                compose.draft_id.clone(),
                compose.notice.clone(),
            )
        });
        // The draft was HTML: the composer says that saving keeps only the text.
        assert!(
            fields
                .5
                .as_deref()
                .is_some_and(|notice| notice.contains("formatting"))
        );
        assert_eq!(fields.0, "a@example.test, b@example.test");
        assert_eq!(fields.1, "c@example.test");
        assert_eq!(
            (fields.2.as_str(), fields.3.as_str()),
            ("Plan", "First lines")
        );
        assert_eq!(fields.4.as_deref(), Some("demo-1"));

        // Save keeps the composer open and answers with the draft's id.
        view.update(cx, |view, cx| view.submit_compose(true, cx));
        match requests.try_recv() {
            Ok(Request::SaveDraft(mail)) => {
                assert_eq!(mail.draft_id.as_deref(), Some("demo-1"));
                assert_eq!(mail.to, ["a@example.test", "b@example.test"]);
            }
            _ => panic!("expected a SaveDraft request"),
        }
        *outbox.lock().unwrap() = Some(Ok(Some("demo-1".into())));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            let compose = view.compose.as_ref().expect("a save keeps the composer");
            assert!(!compose.saving);
            assert_eq!(compose.notice.as_deref(), Some("Draft saved"));
        });

        // Send names the draft and closes the composer when the server says yes.
        view.update(cx, |view, cx| view.send_compose(cx));
        match requests.try_recv() {
            Ok(Request::Send(mail)) => assert_eq!(mail.draft_id.as_deref(), Some("demo-1")),
            _ => panic!("expected a Send request"),
        }
        *outbox.lock().unwrap() = Some(Ok(None));
        view.update(cx, |view, cx| view.tick(false, cx));
        assert!(view.read_with(cx, |view, _| view.compose.is_none()));
    }

    #[gpui_kit::test]
    fn the_window_waits_for_the_sign_in_and_then_shows_the_mailbox(cx: &mut TestAppContext) {
        use super::SignIn;

        cx.update(gpui_kit::init);
        let pending = Arc::new(Mutex::new(SignIn {
            message: "Starting the browser…".into(),
            ..crate::view::SignIn::default()
        }));
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                None,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_pending(pending.clone())
        });
        // Nothing yet: still waiting, nothing listed.
        view.update(cx, |view, cx| view.tick(true, cx));
        assert!(view.read_with(cx, |view, _| view.pending.is_some()
            && view.folders.is_empty()));

        // A failure stays on screen with its reason.
        pending.lock().unwrap().done = Some(Err("no browser".into()));
        view.update(cx, |view, cx| view.tick(false, cx));
        assert!(view.read_with(cx, |view, _| view.pending.is_some()));
        {
            let state = pending.lock().unwrap();
            assert!(state.failed && state.message.contains("no browser"));
        }

        // The mailbox arrives: the window takes its cache and request channel.
        let store = Arc::new(Store::open_in_memory().unwrap());
        crate::demo::fill(&store, &Arc::new(Mutex::new(HashMap::new())));
        let (wanted, _requests) = tokio::sync::mpsc::unbounded_channel();
        pending.lock().unwrap().done = Some(Ok((store, wanted)));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            assert!(view.pending.is_none());
            assert!(view.wanted.is_some());
            assert!(!view.folders.is_empty());
        });
    }

    #[gpui_kit::test]
    fn the_calendar_asks_for_its_week_and_drops_answers_for_another(cx: &mut TestAppContext) {
        use chrono::Duration;
        use graph::{CalendarEvent, EventTime};

        use crate::sync::Request;

        cx.update(gpui_kit::init);
        let calendar = Arc::new(Mutex::new(Vec::new()));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                Some(wanted),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_calendar(calendar.clone())
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        let monday = view.read_with(cx, |view, _| view.week);
        let (from, to) = crate::calendar::range(monday);
        assert!(matches!(requests.try_recv(), Ok(Request::Calendars)));
        match requests.try_recv() {
            Ok(Request::Events(a, b, _)) => assert_eq!((a, b), (from, to)),
            _ => panic!("expected an Events request"),
        }
        assert!(view.read_with(cx, |view, _| view.calendar_state
            == super::calendar_pane::CalendarState::Loading));

        // Opening the tab again does not ask again; the next week does.
        view.update(cx, |view, cx| view.open_calendar(cx));
        assert!(requests.try_recv().is_err());
        view.update(cx, |view, cx| {
            view.show_week(monday + Duration::days(7), cx)
        });
        let (next_from, _) = crate::calendar::range(monday + Duration::days(7));
        match requests.try_recv() {
            Ok(Request::Events(a, _, _)) => assert_eq!(a, next_from),
            _ => panic!("expected an Events request for the next week"),
        }

        // An answer for the week that was left is dropped.
        let event = |title: &str| CalendarEvent {
            id: "e".into(),
            subject: Some(title.into()),
            start: EventTime {
                date_time: (next_from + Duration::hours(10))
                    .format("%Y-%m-%dT%H:%M:%S.0000000")
                    .to_string(),
                time_zone: "UTC".into(),
            },
            end: EventTime {
                date_time: (next_from + Duration::hours(11))
                    .format("%Y-%m-%dT%H:%M:%S.0000000")
                    .to_string(),
                time_zone: "UTC".into(),
            },
            is_all_day: false,
            is_cancelled: false,
            series_master_id: None,
            is_reminder_on: false,
            reminder_minutes_before_start: None,
            location: None,
            organizer: None,
            show_as: None,
            calendar: 0,
        };
        calendar
            .lock()
            .unwrap()
            .push(crate::sync::CalendarAnswer::Week(
                from,
                Ok(vec![event("old")]),
            ));
        view.update(cx, |view, cx| view.tick(false, cx));
        assert!(view.read_with(cx, |view, _| view.events.is_empty()));

        // The answer for this week shows; a cancelled event shows too, marked.
        let mut cancelled = event("gone");
        cancelled.is_cancelled = true;
        calendar
            .lock()
            .unwrap()
            .push(crate::sync::CalendarAnswer::Week(
                next_from,
                Ok(vec![event("here"), cancelled]),
            ));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            assert_eq!(view.events.len(), 2);
            let here = view.events.iter().find(|e| e.title == "here").unwrap();
            let gone = view.events.iter().find(|e| e.title == "gone").unwrap();
            assert!(!here.cancelled && gone.cancelled);
            assert!(view.calendar_state == super::calendar_pane::CalendarState::Ready);
        });

        // A failure shows its reason.
        view.update(cx, |view, cx| view.show_week(monday, cx));
        calendar
            .lock()
            .unwrap()
            .push(crate::sync::CalendarAnswer::Week(
                from,
                Err("no token".into()),
            ));
        view.update(cx, |view, cx| view.tick(false, cx));
        assert!(view.read_with(cx, |view, _| matches!(
            &view.calendar_state,
            super::calendar_pane::CalendarState::Failed(error) if error == "no token"
        )));
    }

    #[gpui_kit::test]
    fn clicking_an_event_asks_for_it_in_full_and_shows_only_its_own_answer(
        cx: &mut TestAppContext,
    ) {
        use chrono::Duration;
        use graph::{CalendarEvent, EventDetail, EventTime};

        use super::calendar_pane::DetailState;
        use crate::sync::{CalendarAnswer, Request};

        cx.update(gpui_kit::init);
        let calendar = Arc::new(Mutex::new(Vec::new()));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                Some(wanted),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_calendar(calendar.clone())
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        let monday = view.read_with(cx, |view, _| view.week);
        let (from, _) = crate::calendar::range(monday);
        let time = |hours: i64| EventTime {
            date_time: (from + Duration::hours(hours))
                .format("%Y-%m-%dT%H:%M:%S.0000000")
                .to_string(),
            time_zone: "UTC".into(),
        };
        let event = |id: &str, hours: i64| CalendarEvent {
            id: id.into(),
            subject: Some(id.into()),
            start: time(hours),
            end: time(hours + 1),
            is_all_day: false,
            is_cancelled: false,
            series_master_id: None,
            is_reminder_on: false,
            reminder_minutes_before_start: None,
            location: None,
            organizer: None,
            show_as: None,
            calendar: 0,
        };
        let detail = |id: &str, body: &str| -> EventDetail {
            serde_json::from_value(serde_json::json!({
                "Id": id,
                "Start": {"DateTime": "2026-12-14T09:00:00.0000000", "TimeZone": "UTC"},
                "End": {"DateTime": "2026-12-14T10:00:00.0000000", "TimeZone": "UTC"},
                "Body": {"ContentType": "Text", "Content": body}
            }))
            .unwrap()
        };
        calendar.lock().unwrap().push(CalendarAnswer::Week(
            from,
            Ok(vec![event("first", 10), event("second", 12)]),
        ));
        view.update(cx, |view, cx| view.tick(false, cx));
        while requests.try_recv().is_ok() {}

        // Clicking the second event asks for exactly that event, and the panel waits.
        view.update(cx, |view, cx| view.select_event(1, cx));
        match requests.try_recv() {
            Ok(Request::EventDetail(id)) => assert_eq!(id, "second"),
            _ => panic!("expected an EventDetail request"),
        }
        assert!(view.read_with(cx, |view, _| view.event_detail == DetailState::Loading));

        // The answer for the event that was clicked before is dropped; the right one shows.
        calendar.lock().unwrap().push(CalendarAnswer::Detail(
            "first".into(),
            Ok(detail("first", "wrong")),
        ));
        view.update(cx, |view, cx| view.tick(false, cx));
        assert!(view.read_with(cx, |view, _| view.event_detail == DetailState::Loading));
        calendar.lock().unwrap().push(CalendarAnswer::Detail(
            "second".into(),
            Ok(detail("second", "right")),
        ));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| match &view.event_detail {
            DetailState::Ready(detail) => assert_eq!(detail.body, "right"),
            _ => panic!("expected the detail to be ready"),
        });

        // A failure shows its reason, and moving to another week closes the panel.
        view.update(cx, |view, cx| view.select_event(0, cx));
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::Detail("first".into(), Err("gone".into())));
        view.update(cx, |view, cx| view.tick(false, cx));
        assert!(view.read_with(cx, |view, _| matches!(
            &view.event_detail,
            DetailState::Failed(error) if error == "gone"
        )));
        view.update(cx, |view, cx| {
            view.show_week(monday + Duration::days(7), cx)
        });
        assert!(view.read_with(cx, |view, _| view.selected_event.is_none()));
    }

    #[gpui_kit::test]
    fn answering_an_invitation_asks_the_server_then_rereads_or_drops_the_event(
        cx: &mut TestAppContext,
    ) {
        use chrono::Duration;
        use graph::{CalendarEvent, EventTime, Rsvp};

        use super::calendar_pane::{DetailState, RespondState};
        use crate::sync::{CalendarAnswer, Request};

        cx.update(gpui_kit::init);
        let calendar = Arc::new(Mutex::new(Vec::new()));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                Some(wanted),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_calendar(calendar.clone())
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        let monday = view.read_with(cx, |view, _| view.week);
        let (from, _) = crate::calendar::range(monday);
        let time = |hours: i64| EventTime {
            date_time: (from + Duration::hours(hours))
                .format("%Y-%m-%dT%H:%M:%S.0000000")
                .to_string(),
            time_zone: "UTC".into(),
        };
        calendar.lock().unwrap().push(CalendarAnswer::Week(
            from,
            Ok(vec![CalendarEvent {
                id: "e1".into(),
                subject: Some("Plan".into()),
                start: time(10),
                end: time(11),
                is_all_day: false,
                is_cancelled: false,
                series_master_id: None,
                is_reminder_on: false,
                reminder_minutes_before_start: None,
                location: None,
                organizer: None,
                show_as: None,
                calendar: 0,
            }]),
        ));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.update(cx, |view, cx| view.select_event(0, cx));
        while requests.try_recv().is_ok() {}

        // Accept: one request, a second click while it is out sends nothing.
        view.update(cx, |view, cx| view.respond(Rsvp::Accept, cx));
        view.update(cx, |view, cx| view.respond(Rsvp::Decline, cx));
        match requests.try_recv() {
            Ok(Request::Respond(id, answer)) => {
                assert_eq!((id.as_str(), answer), ("e1", Rsvp::Accept))
            }
            _ => panic!("expected a Respond request"),
        }
        assert!(requests.try_recv().is_err());
        assert!(view.read_with(cx, |view, _| view.respond_state == RespondState::Sending));

        // It worked: the event is read again to show the new answer.
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::Responded("e1".into(), Rsvp::Accept, Ok(())));
        view.update(cx, |view, cx| view.tick(false, cx));
        match requests.try_recv() {
            Ok(Request::EventDetail(id)) => assert_eq!(id, "e1"),
            _ => panic!("expected the event to be read again"),
        }
        view.read_with(cx, |view, _| {
            assert!(view.respond_state == RespondState::Idle);
            assert!(view.event_detail == DetailState::Loading);
        });

        // It failed: the reason shows and the buttons work again.
        view.update(cx, |view, cx| view.respond(Rsvp::Tentative, cx));
        while requests.try_recv().is_ok() {}
        calendar.lock().unwrap().push(CalendarAnswer::Responded(
            "e1".into(),
            Rsvp::Tentative,
            Err("busy".into()),
        ));
        view.update(cx, |view, cx| view.tick(false, cx));
        assert!(view.read_with(cx, |view, _| matches!(
            &view.respond_state,
            RespondState::Failed(error) if error == "busy"
        )));

        // A decline that worked closes the panel and reads the week again.
        view.update(cx, |view, cx| view.respond(Rsvp::Decline, cx));
        while requests.try_recv().is_ok() {}
        calendar.lock().unwrap().push(CalendarAnswer::Responded(
            "e1".into(),
            Rsvp::Decline,
            Ok(()),
        ));
        view.update(cx, |view, cx| view.tick(false, cx));
        match requests.try_recv() {
            Ok(Request::Events(a, _, _)) => assert_eq!(a, from),
            _ => panic!("expected the week to be read again"),
        }
        view.read_with(cx, |view, _| {
            assert!(view.selected_event.is_none());
            assert!(view.events.is_empty());
        });
    }

    #[gpui_kit::test]
    fn a_new_event_is_checked_sent_once_and_the_week_is_read_again_when_it_exists(
        cx: &mut TestAppContext,
    ) {
        use chrono::{Local, TimeZone};

        use crate::sync::{CalendarAnswer, Request};

        cx.update(gpui_kit::init);
        let calendar = Arc::new(Mutex::new(Vec::new()));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                Some(wanted),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_calendar(calendar.clone())
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        while requests.try_recv().is_ok() {}
        cx.update(|window, app| view.update(app, |view, cx| view.open_event_form(window, cx)));

        // No title: the form stays open with the reason and nothing is sent.
        view.update(cx, |view, cx| view.save_event_form(cx));
        assert!(requests.try_recv().is_err());
        let error = view.read_with(cx, |view, _| {
            view.event_form.as_ref().unwrap().error.clone()
        });
        assert_eq!(error.as_deref(), Some("Add a title"));

        // A filled form goes out once; a second click while it is out sends nothing.
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                let form = view.event_form.as_ref().unwrap();
                form.title
                    .update(cx, |input, cx| input.set_value("Plan", window, cx));
                form.set_when(
                    chrono::NaiveDate::from_ymd_opt(2027, 1, 12).unwrap(),
                    chrono::NaiveTime::from_hms_opt(9, 30, 0).unwrap(),
                    chrono::NaiveTime::from_hms_opt(10, 0, 0).unwrap(),
                    window,
                    cx,
                );
                form.attendees.update(cx, |input, cx| {
                    input.set_value("ann@example.test", window, cx)
                });
            })
        });
        view.update(cx, |view, cx| view.save_event_form(cx));
        view.update(cx, |view, cx| view.save_event_form(cx));
        match requests.try_recv() {
            Ok(Request::CreateEvent(event, source)) => {
                assert_eq!(source, graph::CalendarSource::Default);
                assert_eq!(event.subject, "Plan");
                assert_eq!(event.attendees, ["ann@example.test"]);
                let local = Local.from_utc_datetime(&event.start.naive_utc());
                assert_eq!(
                    local.format("%Y-%m-%d %H:%M").to_string(),
                    "2027-01-12 09:30"
                );
            }
            _ => panic!("expected a CreateEvent request"),
        }
        assert!(requests.try_recv().is_err());

        // A refusal keeps the form with the reason, and the buttons work again.
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::Created(Err("refused".into())));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            let form = view.event_form.as_ref().unwrap();
            assert_eq!(form.error.as_deref(), Some("refused"));
            assert!(!form.sending);
        });

        // Once created, the form closes and the week of the new event is read again.
        view.update(cx, |view, cx| view.save_event_form(cx));
        while requests.try_recv().is_ok() {}
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::Created(Ok("e1".into())));
        view.update(cx, |view, cx| view.tick(false, cx));
        let monday = chrono::NaiveDate::from_ymd_opt(2027, 1, 11).unwrap();
        view.read_with(cx, |view, _| {
            assert!(view.event_form.is_none());
            assert_eq!(view.week, monday);
        });
        match requests.try_recv() {
            Ok(Request::Events(from, _, _)) => assert_eq!(from, crate::calendar::range(monday).0),
            _ => panic!("expected the week to be read again"),
        }
    }

    #[gpui_kit::test]
    fn a_new_event_goes_to_the_picked_calendar_which_then_shows_and_a_read_only_one_is_refused(
        cx: &mut TestAppContext,
    ) {
        use graph::{CalendarCatalog, CalendarInfo, CalendarSource};

        use crate::sync::{CalendarAnswer, Request};

        cx.update(gpui_kit::init);
        let calendar = Arc::new(Mutex::new(Vec::new()));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                Some(wanted),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_calendar(calendar.clone())
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        let info = |id: &str, default: bool, mine: bool, can_edit: bool| CalendarInfo {
            id: id.into(),
            name: id.into(),
            color: None,
            can_edit,
            is_default: default,
            mine,
        };
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::List(Ok(CalendarCatalog {
                calendars: vec![
                    info("main", true, true, true),
                    info("team", false, false, true),
                    info("readonly", false, false, false),
                ],
                groups: vec![graph::GroupInfo {
                    id: "g".into(),
                    name: "Group".into(),
                }],
            })));
        view.update(cx, |view, cx| view.tick(false, cx));
        while requests.try_recv().is_ok() {}

        // The form starts on the first shown calendar that takes events.
        cx.update(|window, app| view.update(app, |view, cx| view.open_event_form(window, cx)));
        assert_eq!(
            view.read_with(cx, |view, _| view.event_form.as_ref().unwrap().calendar),
            0
        );
        let fill = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|window, app| {
                view.update(app, |view, cx| {
                    let form = view.event_form.as_ref().unwrap();
                    form.title
                        .update(cx, |input, cx| input.set_value("Plan", window, cx));
                    form.set_when(
                        chrono::NaiveDate::from_ymd_opt(2027, 1, 12).unwrap(),
                        chrono::NaiveTime::from_hms_opt(9, 30, 0).unwrap(),
                        chrono::NaiveTime::from_hms_opt(10, 0, 0).unwrap(),
                        window,
                        cx,
                    );
                })
            })
        };
        fill(cx);

        // A read-only calendar is refused, with nothing sent.
        for refused in [2] {
            view.update(cx, |view, cx| {
                view.event_form.as_mut().unwrap().calendar = refused
            });
            view.update(cx, |view, cx| view.save_event_form(cx));
            assert!(requests.try_recv().is_err());
            let error = view.read_with(cx, |view, _| {
                view.event_form.as_ref().unwrap().error.clone()
            });
            assert_eq!(error.as_deref(), Some("Pick a calendar that takes events"));
        }

        // A group's calendar takes events: the request names the group.
        view.update(cx, |view, cx| {
            view.event_form.as_mut().unwrap().calendar = 3
        });
        view.update(cx, |view, cx| view.save_event_form(cx));
        match requests.try_recv() {
            Ok(Request::CreateEvent(_, source)) => {
                assert_eq!(source, CalendarSource::Group("g".into()))
            }
            _ => panic!("expected a CreateEvent request for the group"),
        }
        view.update(cx, |view, _| {
            view.event_form.as_mut().unwrap().sending = false
        });

        // The team calendar: the request names it, and once created it shows.
        view.update(cx, |view, cx| {
            view.event_form.as_mut().unwrap().calendar = 1
        });
        view.update(cx, |view, cx| view.save_event_form(cx));
        match requests.try_recv() {
            Ok(Request::CreateEvent(_, source)) => {
                assert_eq!(source, CalendarSource::Calendar("team".into()))
            }
            _ => panic!("expected a CreateEvent request"),
        }
        assert!(!view.read_with(cx, |view, _| view.calendars[1].checked));
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::Created(Ok("e1".into())));
        view.update(cx, |view, cx| view.tick(false, cx));
        assert!(view.read_with(cx, |view, _| view.calendars[1].checked));
        match requests.try_recv() {
            Ok(Request::Events(_, _, sources)) => assert_eq!(
                sources,
                [
                    (0, CalendarSource::Default),
                    (1, CalendarSource::Calendar("team".into()))
                ]
            ),
            _ => panic!("expected the week to be read again"),
        }
    }

    #[gpui_kit::test]
    fn the_people_tab_reads_the_contacts_once_and_shows_what_the_server_said(
        cx: &mut TestAppContext,
    ) {
        use super::{CalendarState, Section};
        use crate::sync::{CalendarAnswer, Request};

        cx.update(gpui_kit::init);
        let calendar = Arc::new(Mutex::new(Vec::new()));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                Some(wanted),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_calendar(calendar.clone())
        });
        // Opening the tab asks once; opening it again while the answer is out asks nothing.
        view.update(cx, |view, cx| view.open_people(cx));
        view.update(cx, |view, cx| view.open_people(cx));
        assert!(matches!(requests.try_recv(), Ok(Request::Contacts)));
        assert!(requests.try_recv().is_err());
        assert!(view.read_with(cx, |view, _| view.section == Section::People));

        // A refusal shows its reason; the tab asks no more.
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::People(Err("denied".into())));
        view.update(cx, |view, cx| view.tick(false, cx));
        assert!(view.read_with(cx, |view, _| matches!(
            &view.people_state,
            CalendarState::Failed(error) if error == "denied"
        )));

        // The list that comes replaces nothing else and fills the tab.
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::People(Ok((crate::demo::contacts(), true))));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            assert_eq!(view.people.len(), crate::demo::contacts().len());
            assert!(view.people_more && view.people_state == CalendarState::Ready);
        });
        assert!(requests.try_recv().is_err());
    }

    #[gpui_kit::test]
    fn cc_and_bcc_rows_show_only_when_they_hold_something(cx: &mut TestAppContext) {
        use super::{ComposeKind, Start};

        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                None,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        let start = |cc: &str, bcc: &str| Start {
            title: "New message",
            to: String::new(),
            cc: cc.into(),
            bcc: bcc.into(),
            subject: String::new(),
            text: String::new(),
            thread: None,
            draft_id: None,
        };
        let shown = |cx: &mut gpui_kit::VisualTestContext| {
            view.read_with(cx, |view, _| {
                let compose = view.compose.as_ref().unwrap();
                (compose.show_cc, compose.show_bcc)
            })
        };
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.start_compose(start("", " "), ComposeKind::Blank, window, cx)
            })
        });
        assert_eq!(shown(cx), (false, false));
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.start_compose(start("a@example.test", ""), ComposeKind::Blank, window, cx)
            })
        });
        assert_eq!(shown(cx), (true, false));
        // A row the user opened stays open for the message.
        view.update(cx, |view, _| view.compose.as_mut().unwrap().show_bcc = true);
        assert_eq!(shown(cx), (true, true));
    }

    #[gpui_kit::test]
    fn a_contact_opens_a_new_message_to_its_address_in_the_mail_tab(cx: &mut TestAppContext) {
        use super::{CalendarState, Section};

        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                None,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        view.update(cx, |view, cx| view.open_people(cx));
        view.read_with(cx, |view, _| {
            assert!(!view.people.is_empty(), "the demo has contacts");
            assert!(view.people_state == CalendarState::Ready);
        });
        let address = view.read_with(cx, |view, _| view.people[0].emails[0].clone());
        cx.update(|window, app| view.update(app, |view, cx| view.write_to(&address, window, cx)));
        view.read_with(cx, |view, cx| {
            assert!(view.section == Section::Mail);
            let compose = view.compose.as_ref().expect("the composer opens");
            assert_eq!(compose.title, "New message");
            assert_eq!(compose.to.read(cx).value().as_ref(), address.as_str());
        });
    }

    #[gpui_kit::test]
    fn the_demo_adds_a_new_event_to_its_week_without_a_server(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                None,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        let before = view.read_with(cx, |view, _| view.events.len());
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.open_event_form(window, cx);
                let form = view.event_form.as_ref().unwrap();
                form.title
                    .update(cx, |input, cx| input.set_value("Demo plan", window, cx));
            })
        });
        view.update(cx, |view, cx| view.save_event_form(cx));
        view.read_with(cx, |view, _| {
            assert!(view.event_form.is_none());
            assert_eq!(view.events.len(), before + 1);
            assert!(view.events.iter().any(|event| event.title == "Demo plan"));
        });

        // A new event in another calendar shows that calendar too.
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.open_event_form(window, cx);
                let form = view.event_form.as_mut().unwrap();
                form.calendar = 1;
                form.title
                    .update(cx, |input, cx| input.set_value("Family plan", window, cx));
            })
        });
        view.update(cx, |view, cx| view.save_event_form(cx));
        view.read_with(cx, |view, _| {
            assert!(view.calendars[1].checked);
            assert!(
                view.events
                    .iter()
                    .any(|event| event.title == "Family plan" && event.calendar == 1)
            );
        });
    }

    #[gpui_kit::test]
    fn the_calendar_list_is_asked_for_and_a_pick_reads_the_week_again_from_the_picked_calendars(
        cx: &mut TestAppContext,
    ) {
        use chrono::Duration;
        use graph::{CalendarCatalog, CalendarEvent, CalendarInfo, CalendarSource, EventTime};

        use super::calendar_pane::CalendarState;
        use crate::sync::{CalendarAnswer, Request};

        cx.update(gpui_kit::init);
        let calendar = Arc::new(Mutex::new(Vec::new()));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                Some(wanted),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_calendar(calendar.clone())
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        // The list is asked for, then the week of the default calendar only.
        assert!(matches!(requests.try_recv(), Ok(Request::Calendars)));
        match requests.try_recv() {
            Ok(Request::Events(_, _, sources)) => {
                assert_eq!(sources, [(0, CalendarSource::Default)])
            }
            _ => panic!("expected an Events request"),
        }

        // The list arrives: own, shared and a group; only the default is ticked.
        let info = |id: &str, default: bool, mine: bool| CalendarInfo {
            id: id.into(),
            name: id.into(),
            color: None,
            can_edit: mine,
            is_default: default,
            mine,
        };
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::List(Ok(CalendarCatalog {
                calendars: vec![info("shared", false, false), info("main", true, true)],
                groups: vec![graph::GroupInfo {
                    id: "g".into(),
                    name: "Team".into(),
                }],
            })));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            let names: Vec<&str> = view.calendars.iter().map(|e| e.name.as_str()).collect();
            assert_eq!(names, ["main", "shared", "Team"]);
            assert_eq!(view.calendars.iter().filter(|e| e.checked).count(), 1);
        });

        // Ticking the group reads the week again from the default calendar and the group.
        view.update(cx, |view, cx| view.toggle_calendar(2, cx));
        match requests.try_recv() {
            Ok(Request::Events(_, _, sources)) => assert_eq!(
                sources,
                [
                    (0, CalendarSource::Default),
                    (2, CalendarSource::Group("g".into()))
                ]
            ),
            _ => panic!("expected the week to be read again"),
        }

        // Events come back tagged with their calendar and are shown in time order; one calendar
        // that could not be read is said, and the rest still shows.
        let (from, _) = crate::calendar::range(view.read_with(cx, |view, _| view.week));
        let event = |id: &str, hours: i64, calendar: usize| CalendarEvent {
            id: id.into(),
            subject: Some(id.into()),
            start: EventTime {
                date_time: (from + Duration::hours(hours))
                    .format("%Y-%m-%dT%H:%M:%S.0000000")
                    .to_string(),
                time_zone: "UTC".into(),
            },
            end: EventTime {
                date_time: (from + Duration::hours(hours + 1))
                    .format("%Y-%m-%dT%H:%M:%S.0000000")
                    .to_string(),
                time_zone: "UTC".into(),
            },
            is_all_day: false,
            is_cancelled: false,
            series_master_id: None,
            is_reminder_on: false,
            reminder_minutes_before_start: None,
            location: None,
            organizer: None,
            show_as: None,
            calendar,
        };
        {
            let mut slot = calendar.lock().unwrap();
            slot.push(CalendarAnswer::SourceFailed(1));
            slot.push(CalendarAnswer::Week(
                from,
                Ok(vec![event("late", 12, 2), event("early", 9, 0)]),
            ));
        }
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            let shown: Vec<(&str, usize)> = view
                .events
                .iter()
                .map(|e| (e.title.as_str(), e.calendar))
                .collect();
            assert_eq!(shown, [("early", 0), ("late", 2)]);
            assert_eq!(view.calendar_failed, 1);
            assert!(view.calendar_state == CalendarState::Ready);
        });

        // The week is read again while an event is open: the event stays the one open, even
        // when the new list puts it somewhere else.
        view.update(cx, |view, cx| view.select_event(1, cx));
        let open = view.read_with(cx, |view, _| view.events[1].id.clone());
        calendar.lock().unwrap().push(CalendarAnswer::Week(
            from,
            Ok(vec![
                event("first", 8, 0),
                event("late", 12, 2),
                event("early", 9, 0),
            ]),
        ));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            let index = view.selected_event.expect("the open event stays open");
            assert_eq!(view.events[index].id, open);
        });

        // Hiding every calendar shows an empty week without asking the server.
        view.update(cx, |view, cx| view.toggle_calendar(0, cx));
        while requests.try_recv().is_ok() {}
        view.update(cx, |view, cx| view.toggle_calendar(2, cx));
        assert!(requests.try_recv().is_err());
        view.read_with(cx, |view, _| {
            assert!(view.events.is_empty());
            assert!(view.calendar_state == CalendarState::Ready);
        });
    }

    #[gpui_kit::test]
    fn the_demo_lists_calendars_and_ticking_one_adds_its_events(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                None,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        let (calendars, before) =
            view.read_with(cx, |view, _| (view.calendars.len(), view.events.len()));
        assert_eq!(calendars, 5);
        view.update(cx, |view, cx| view.toggle_calendar(3, cx));
        view.read_with(cx, |view, _| {
            assert_eq!(view.events.len(), before + 1);
            assert!(view.events.iter().any(|event| event.calendar == 3));
        });
        view.update(cx, |view, cx| view.toggle_calendar(3, cx));
        assert_eq!(view.read_with(cx, |view, _| view.events.len()), before);
    }

    #[gpui_kit::test]
    fn deleting_an_event_needs_a_second_click_then_asks_the_server_and_reads_the_week_again(
        cx: &mut TestAppContext,
    ) {
        use chrono::Duration;
        use graph::{CalendarEvent, EventTime};

        use super::calendar_pane::DeleteState;
        use crate::sync::{CalendarAnswer, Request};

        cx.update(gpui_kit::init);
        let calendar = Arc::new(Mutex::new(Vec::new()));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                Some(wanted),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_calendar(calendar.clone())
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        let (from, _) = crate::calendar::range(view.read_with(cx, |view, _| view.week));
        let time = |hours: i64| EventTime {
            date_time: (from + Duration::hours(hours))
                .format("%Y-%m-%dT%H:%M:%S.0000000")
                .to_string(),
            time_zone: "UTC".into(),
        };
        calendar.lock().unwrap().push(CalendarAnswer::Week(
            from,
            Ok(vec![CalendarEvent {
                id: "e1".into(),
                subject: Some("Plan".into()),
                start: time(10),
                end: time(11),
                is_all_day: false,
                is_cancelled: false,
                series_master_id: None,
                is_reminder_on: false,
                reminder_minutes_before_start: None,
                location: None,
                organizer: None,
                show_as: None,
                calendar: 0,
            }]),
        ));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.update(cx, |view, cx| view.select_event(0, cx));
        while requests.try_recv().is_ok() {}

        // The first click only asks to confirm; "Keep" goes back.
        view.update(cx, |view, cx| view.delete_selected(cx));
        assert!(requests.try_recv().is_err());
        assert!(view.read_with(cx, |view, _| view.delete_state == DeleteState::Confirm));
        view.update(cx, |view, cx| view.delete_state = DeleteState::Idle);
        view.update(cx, |view, cx| view.delete_selected(cx));
        assert!(requests.try_recv().is_err());

        // The second click sends one request; more clicks while it is out send nothing.
        view.update(cx, |view, cx| view.delete_selected(cx));
        view.update(cx, |view, cx| view.delete_selected(cx));
        match requests.try_recv() {
            Ok(Request::DeleteEvent(id)) => assert_eq!(id, "e1"),
            _ => panic!("expected a DeleteEvent request"),
        }
        assert!(requests.try_recv().is_err());
        assert!(view.read_with(cx, |view, _| view.delete_state == DeleteState::Sending));

        // A refusal shows its reason; the next click asks to confirm again.
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::Deleted("e1".into(), Err("denied".into())));
        view.update(cx, |view, cx| view.tick(false, cx));
        assert!(view.read_with(cx, |view, _| matches!(
            &view.delete_state,
            DeleteState::Failed(error) if error == "denied"
        )));
        view.update(cx, |view, cx| view.delete_selected(cx));
        assert!(view.read_with(cx, |view, _| view.delete_state == DeleteState::Confirm));

        // Once deleted, the panel closes and the week is read again.
        view.update(cx, |view, cx| view.delete_selected(cx));
        while requests.try_recv().is_ok() {}
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::Deleted("e1".into(), Ok(())));
        view.update(cx, |view, cx| view.tick(false, cx));
        match requests.try_recv() {
            Ok(Request::Events(a, _, _)) => assert_eq!(a, from),
            _ => panic!("expected the week to be read again"),
        }
        view.read_with(cx, |view, _| {
            assert!(view.selected_event.is_none());
            assert!(view.delete_state == DeleteState::Idle);
        });
    }

    #[gpui_kit::test]
    fn editing_an_event_fills_the_form_from_it_and_sends_only_the_changes_then_reads_the_week_again(
        cx: &mut TestAppContext,
    ) {
        use chrono::Duration;
        use graph::{CalendarEvent, EventTime};

        use crate::sync::{CalendarAnswer, Request};

        cx.update(gpui_kit::init);
        let calendar = Arc::new(Mutex::new(Vec::new()));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                Some(wanted),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_calendar(calendar.clone())
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        let (from, _) = crate::calendar::range(view.read_with(cx, |view, _| view.week));
        let time = |hours: i64| EventTime {
            date_time: (from + Duration::hours(hours))
                .format("%Y-%m-%dT%H:%M:%S.0000000")
                .to_string(),
            time_zone: "UTC".into(),
        };
        let event = |id: &str, all_day: bool| CalendarEvent {
            id: id.into(),
            subject: Some(format!("Event {id}")),
            start: time(34),
            end: time(35),
            is_all_day: all_day,
            is_cancelled: false,
            series_master_id: None,
            is_reminder_on: false,
            reminder_minutes_before_start: None,
            location: None,
            organizer: None,
            show_as: None,
            calendar: 0,
        };
        calendar.lock().unwrap().push(CalendarAnswer::Week(
            from,
            Ok(vec![event("e1", false), event("day", true)]),
        ));
        view.update(cx, |view, cx| view.tick(false, cx));
        while requests.try_recv().is_ok() {}

        // The form starts from the event; only the title changes.
        let timed = view.read_with(cx, |view, _| {
            view.events.iter().position(|event| !event.all_day).unwrap()
        });
        let (start, end) = view.read_with(cx, |view, _| {
            (view.events[timed].start, view.events[timed].end)
        });
        view.update(cx, |view, cx| view.select_event(timed, cx));
        // The form waits for the event in full: it holds the guests.
        cx.update(|window, app| view.update(app, |view, cx| view.edit_selected(window, cx)));
        assert!(view.read_with(cx, |view, _| view.event_form.is_none()));
        let full: graph::EventDetail = serde_json::from_value(serde_json::json!({
            "Id": "e1", "IsOrganizer": true,
            "Start": {"DateTime": "2026-12-14T09:00:00.0000000", "TimeZone": "UTC"},
            "End": {"DateTime": "2026-12-14T10:00:00.0000000", "TimeZone": "UTC"},
            "Attendees": [
                {"EmailAddress": {"Address": "ann@example.test"}, "Type": "Required"},
                {"EmailAddress": {"Address": "bob@example.test"}, "Type": "Optional"},
            ]
        }))
        .unwrap();
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::Detail("e1".into(), Ok(full)));
        view.update(cx, |view, cx| view.tick(false, cx));
        cx.update(|window, app| view.update(app, |view, cx| view.edit_selected(window, cx)));
        view.read_with(cx, |view, cx| {
            let form = view.event_form.as_ref().expect("the form opens");
            assert_eq!(form.editing.as_deref(), Some("e1"));
            assert_eq!(
                form.attendees.read(cx).value().as_ref(),
                "ann@example.test, bob@example.test"
            );
            assert_eq!(form.title.read(cx).value().as_ref(), "Event e1");
            assert_eq!(form.start.read(cx).time(), start.time());
            assert_eq!(form.end.read(cx).time(), end.time());
            assert_eq!(form.date.read(cx).date().start(), Some(start.date()));
        });
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                let form = view.event_form.as_ref().unwrap();
                form.title
                    .update(cx, |input, cx| input.set_value("Renamed", window, cx));
            })
        });
        while let Ok(Request::EventDetail(_)) = requests.try_recv() {}
        view.update(cx, |view, cx| view.save_event_form(cx));
        match requests.try_recv() {
            Ok(Request::UpdateEvent(id, changed, guests)) => {
                assert_eq!(id, "e1");
                assert_eq!(guests, None, "the guests did not change, so none is sent");
                assert_eq!(changed.subject, "Renamed");
                assert_eq!(
                    changed.start.with_timezone(&chrono::Local).naive_local(),
                    start
                );
                assert_eq!(changed.end.with_timezone(&chrono::Local).naive_local(), end);
            }
            _ => panic!("expected an UpdateEvent request"),
        }
        assert!(requests.try_recv().is_err());

        // A refusal keeps the form open with the reason; a second save asks again.
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::Updated("e1".into(), Err("denied".into())));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            let form = view.event_form.as_ref().expect("the form stays open");
            assert!(!form.sending);
            assert_eq!(form.error.as_deref(), Some("denied"));
        });
        // Changing the guests sends the new list: one added, one removed, the kept one as it was.
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                let form = view.event_form.as_ref().unwrap();
                form.attendees.update(cx, |input, cx| {
                    input.set_value("ann@example.test, cy@example.test", window, cx)
                });
            })
        });
        view.update(cx, |view, cx| view.save_event_form(cx));
        match requests.try_recv() {
            Ok(Request::UpdateEvent(_, _, Some(guests))) => assert_eq!(
                guests,
                [
                    graph::Guest {
                        address: "ann@example.test".into(),
                        kind: "Required".into()
                    },
                    graph::Guest {
                        address: "cy@example.test".into(),
                        kind: "Required".into()
                    },
                ]
            ),
            _ => panic!("expected an UpdateEvent request with the guests"),
        }

        // Once changed, the form closes and the week is read again.
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::Updated("e1".into(), Ok(())));
        view.update(cx, |view, cx| view.tick(false, cx));
        assert!(view.read_with(cx, |view, _| view.event_form.is_none()));
        match requests.try_recv() {
            Ok(Request::Events(a, _, _)) => assert_eq!(a, from),
            _ => panic!("expected the week to be read again"),
        }
    }

    #[gpui_kit::test]
    fn a_whole_day_event_is_edited_by_its_dates_and_a_new_one_can_be_whole_day(
        cx: &mut TestAppContext,
    ) {
        use chrono::{Duration, Local, NaiveDate};
        use graph::{CalendarEvent, EventTime};

        use crate::sync::{CalendarAnswer, Request};

        cx.update(gpui_kit::init);
        let calendar = Arc::new(Mutex::new(Vec::new()));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                Some(wanted),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_calendar(calendar.clone())
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        let monday = view.read_with(cx, |view, _| view.week);
        let (from, _) = crate::calendar::range(monday);
        // A whole-day event comes from the server as midnight UTC of its dates, in any zone.
        let time = |days: i64| EventTime {
            date_time: (monday + Duration::days(days))
                .format("%Y-%m-%dT00:00:00.0000000")
                .to_string(),
            time_zone: "UTC".into(),
        };
        // Two whole days from Monday: the end is the midnight after Tuesday.
        calendar.lock().unwrap().push(CalendarAnswer::Week(
            from,
            Ok(vec![CalendarEvent {
                id: "off".into(),
                subject: Some("Off".into()),
                start: time(0),
                end: time(2),
                is_all_day: true,
                is_cancelled: false,
                series_master_id: None,
                is_reminder_on: false,
                reminder_minutes_before_start: None,
                location: None,
                organizer: None,
                show_as: None,
                calendar: 0,
            }]),
        ));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.update(cx, |view, cx| view.select_event(0, cx));
        let full: graph::EventDetail = serde_json::from_value(serde_json::json!({
            "Id": "off", "IsOrganizer": true, "IsAllDay": true,
            "Start": {"DateTime": time(0).date_time, "TimeZone": "UTC"},
            "End": {"DateTime": time(2).date_time, "TimeZone": "UTC"},
        }))
        .unwrap();
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::Detail("off".into(), Ok(full)));
        view.update(cx, |view, cx| view.tick(false, cx));
        while requests.try_recv().is_ok() {}

        // The form opens whole-day, from Monday to Tuesday, and saves the same days.
        cx.update(|window, app| view.update(app, |view, cx| view.edit_selected(window, cx)));
        view.read_with(cx, |view, cx| {
            let form = view
                .event_form
                .as_ref()
                .expect("a whole-day event opens the form");
            assert!(form.all_day);
            assert_eq!(form.date.read(cx).date().start(), Some(monday));
            assert_eq!(
                form.until.read(cx).date().start(),
                Some(monday + Duration::days(1))
            );
        });
        view.update(cx, |view, cx| view.save_event_form(cx));
        match requests.try_recv() {
            Ok(Request::UpdateEvent(id, changed, guests)) => {
                assert_eq!(id, "off");
                assert!(changed.all_day && guests.is_none());
                let day =
                    |time: chrono::DateTime<chrono::Utc>| time.with_timezone(&Local).naive_local();
                assert_eq!(day(changed.start), monday.and_hms_opt(0, 0, 0).unwrap());
                assert_eq!(
                    day(changed.end),
                    (monday + Duration::days(2)).and_hms_opt(0, 0, 0).unwrap()
                );
            }
            _ => panic!("expected an UpdateEvent request"),
        }

        // A new whole-day event: only the days are read, the times are not.
        view.update(cx, |view, cx| view.event_form = None);
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.open_event_form(window, cx);
                let form = view.event_form.as_mut().unwrap();
                form.all_day = true;
                form.title
                    .update(cx, |input, cx| input.set_value("Trip", window, cx));
                let day = NaiveDate::from_ymd_opt(2027, 1, 12).unwrap();
                form.set_when(
                    day,
                    chrono::NaiveTime::MIN,
                    chrono::NaiveTime::MIN,
                    window,
                    cx,
                );
                form.until.update(cx, |picker, cx| {
                    picker.set_date(day + Duration::days(2), window, cx)
                });
            })
        });
        view.update(cx, |view, cx| view.save_event_form(cx));
        match requests.try_recv() {
            Ok(Request::CreateEvent(event, _)) => {
                assert!(event.all_day);
                let end = event.end.with_timezone(&Local).naive_local();
                assert_eq!(
                    end,
                    NaiveDate::from_ymd_opt(2027, 1, 15)
                        .unwrap()
                        .and_hms_opt(0, 0, 0)
                        .unwrap()
                );
            }
            _ => panic!("expected a CreateEvent request"),
        }
    }

    #[gpui_kit::test]
    fn a_dragged_event_moves_keeps_its_length_and_comes_back_when_refused(cx: &mut TestAppContext) {
        use chrono::{Duration, Local, TimeZone};
        use graph::{CalendarEvent, EventTime};

        use crate::sync::{CalendarAnswer, Request};

        cx.update(gpui_kit::init);
        let calendar = Arc::new(Mutex::new(Vec::new()));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                Some(wanted),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_calendar(calendar.clone())
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        let monday = view.read_with(cx, |view, _| view.week);
        let (from, _) = crate::calendar::range(monday);
        let time = |minutes: i64| EventTime {
            date_time: (from + Duration::minutes(minutes))
                .format("%Y-%m-%dT%H:%M:%S.0000000")
                .to_string(),
            time_zone: "UTC".into(),
        };
        calendar.lock().unwrap().push(CalendarAnswer::Week(
            from,
            Ok(vec![CalendarEvent {
                id: "m".into(),
                subject: Some("Sync".into()),
                start: time(10 * 60),
                end: time(11 * 60 + 30),
                is_all_day: false,
                is_cancelled: false,
                series_master_id: None,
                is_reminder_on: false,
                reminder_minutes_before_start: None,
                location: None,
                organizer: None,
                show_as: None,
                calendar: 0,
            }]),
        ));
        view.update(cx, |view, cx| view.tick(false, cx));
        while requests.try_recv().is_ok() {}
        let before = view.read_with(cx, |view, _| view.events[0].clone());

        // Dropped on Wednesday at 14:00: the event is there at once and the request carries the
        // new instants, one and a half hours apart.
        view.update(cx, |view, cx| {
            view.drag_over = Some((2, 14 * 60));
            view.drop_event(0, cx);
        });
        let moved = view.read_with(cx, |view, _| view.events[0].clone());
        let at = (monday + Duration::days(2)).and_hms_opt(14, 0, 0).unwrap();
        assert_eq!(moved.start, at);
        assert_eq!(moved.end - moved.start, before.end - before.start);
        match requests.try_recv() {
            Ok(Request::RescheduleEvent(id, start, end)) => {
                assert_eq!(id, "m");
                assert_eq!(start, Local.from_local_datetime(&at).earliest().unwrap());
                assert_eq!(end - start, Duration::minutes(90));
            }
            _ => panic!("expected a RescheduleEvent request"),
        }

        // The server accepts: no new read of the week (it could still show the old times).
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::Updated("m".into(), Ok(())));
        view.update(cx, |view, cx| view.tick(false, cx));
        assert!(requests.try_recv().is_err());
        assert_eq!(view.read_with(cx, |view, _| view.events[0].start), at);

        // Dropped on the same place, nothing goes out; a refusal reads the week again and says why.
        view.update(cx, |view, cx| {
            view.drag_over = Some((2, 14 * 60));
            view.drop_event(0, cx);
        });
        assert!(requests.try_recv().is_err());
        view.update(cx, |view, cx| {
            view.drag_over = Some((3, 9 * 60));
            view.drop_event(0, cx);
        });
        while requests.try_recv().is_ok() {}
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::Updated("m".into(), Err("no right".into())));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            assert_eq!(view.move_failed.as_deref(), Some("no right"));
            assert!(view.moving.is_none());
        });
        assert!(matches!(requests.try_recv(), Ok(Request::Events(..))));
    }

    #[test]
    fn a_drop_snaps_to_the_quarter_hour_inside_the_day() {
        use super::calendar_pane::snap;
        assert_eq!(snap(9 * 60 + 7), 9 * 60);
        assert_eq!(snap(9 * 60 + 8), 9 * 60 + 15);
        assert_eq!(snap(-40), 0);
        assert_eq!(snap(30 * 60), 24 * 60 - 15);
    }

    #[gpui_kit::test]
    fn the_description_goes_only_when_it_changed_and_can_be_edited(cx: &mut TestAppContext) {
        use crate::sync::Request;

        cx.update(gpui_kit::init);
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                None,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        let index = view.read_with(cx, |view, _| {
            view.events
                .iter()
                .position(|event| event.title == "Design review")
                .unwrap()
        });
        // The demo has no server, so the detail is there at once; then the requests go to the test.
        view.update(cx, |view, cx| {
            view.select_event(index, cx);
            view.wanted = Some(wanted);
        });

        // The demo detail of an own event holds text and no meeting link: the form shows it.
        cx.update(|window, app| view.update(app, |view, cx| view.edit_selected(window, cx)));
        view.read_with(cx, |view, cx| {
            let form = view.event_form.as_ref().unwrap();
            assert!(form.body_editable);
            assert_eq!(form.body.read(cx).value().as_ref(), form.body_initial);
            assert!(!form.body_initial.is_empty());
        });
        // Untouched, the description stays out of the request.
        view.update(cx, |view, cx| view.save_event_form(cx));
        match requests.try_recv() {
            Ok(Request::UpdateEvent(_, event, _)) => assert!(!event.body_changed),
            _ => panic!("expected an UpdateEvent request"),
        }
        // Changed, it goes.
        view.update(cx, |view, cx| {
            view.event_form.as_mut().unwrap().sending = false;
            cx.notify()
        });
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                let form = view.event_form.as_ref().unwrap();
                form.body
                    .update(cx, |body, cx| body.set_value("New agenda", window, cx));
            })
        });
        view.update(cx, |view, cx| view.save_event_form(cx));
        match requests.try_recv() {
            Ok(Request::UpdateEvent(_, event, _)) => {
                assert!(event.body_changed);
                assert_eq!(event.body, "New agenda");
            }
            _ => panic!("expected an UpdateEvent request"),
        }
    }

    #[gpui_kit::test]
    fn a_new_event_can_repeat_and_ring_and_a_series_is_deleted_by_its_master(
        cx: &mut TestAppContext,
    ) {
        use graph::Every;

        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                None,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        // The form defaults: no series and a reminder 15 minutes before.
        cx.update(|window, app| view.update(app, |view, cx| view.open_event_form(window, cx)));
        view.read_with(cx, |view, _| {
            let form = view.event_form.as_ref().unwrap();
            assert!(form.repeat.is_none() && !form.repeat_ends);
            assert_eq!(form.reminder, Some(15));
        });
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                let form = view.event_form.as_mut().unwrap();
                form.title
                    .update(cx, |input, cx| input.set_value("Standing", window, cx));
                form.repeat = Some(Every::Week);
                form.repeat_ends = true;
                form.reminder = None;
                form.set_when(
                    chrono::NaiveDate::from_ymd_opt(2027, 1, 12).unwrap(),
                    chrono::NaiveTime::from_hms_opt(9, 30, 0).unwrap(),
                    chrono::NaiveTime::from_hms_opt(10, 0, 0).unwrap(),
                    window,
                    cx,
                );
                form.repeat_until.update(cx, |picker, cx| {
                    picker.set_date(
                        chrono::NaiveDate::from_ymd_opt(2027, 2, 12).unwrap(),
                        window,
                        cx,
                    )
                });
            })
        });
        let event = view.update(cx, |view, cx| view.form_event(cx)).unwrap();
        let repeat = event.repeat.unwrap();
        assert_eq!(repeat.every, Every::Week);
        assert_eq!(repeat.until, chrono::NaiveDate::from_ymd_opt(2027, 2, 12));
        assert_eq!(event.reminder, None);
        // A series that stops before it starts is refused.
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.event_form
                    .as_ref()
                    .unwrap()
                    .repeat_until
                    .update(cx, |picker, cx| {
                        picker.set_date(
                            chrono::NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(),
                            window,
                            cx,
                        )
                    });
            })
        });
        let refused = view.update(cx, |view, cx| view.form_event(cx));
        assert_eq!(
            refused.unwrap_err(),
            "The series must not stop before it starts"
        );

        // Deleting an occurrence of the demo stand-up: one asks, then chooses this one or the series.
        view.update(cx, |view, cx| view.event_form = None);
        let count = |view: &MailView| {
            view.events
                .iter()
                .filter(|event| event.series.is_some())
                .count()
        };
        let (before, index) = view.read_with(cx, |view, _| {
            (
                count(view),
                view.events
                    .iter()
                    .position(|event| event.series.is_some())
                    .unwrap(),
            )
        });
        assert!(before >= 2);
        view.update(cx, |view, cx| view.select_event(index, cx));
        // The series button works only after the first click.
        view.update(cx, |view, cx| view.delete_series(cx));
        assert_eq!(view.read_with(cx, |view, _| count(view)), before);
        view.update(cx, |view, cx| view.delete_selected(cx));
        view.update(cx, |view, cx| view.delete_series(cx));
        assert_eq!(view.read_with(cx, |view, _| count(view)), 0);
    }

    #[gpui_kit::test]
    fn the_calendar_shows_a_day_a_week_or_a_month_and_reads_what_each_needs(
        cx: &mut TestAppContext,
    ) {
        use chrono::{Datelike, Duration, NaiveDate};

        use super::CalendarView;
        use crate::sync::Request;

        cx.update(gpui_kit::init);
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                Some(wanted),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        while requests.try_recv().is_ok() {}
        let day = NaiveDate::from_ymd_opt(2026, 12, 17).unwrap();

        // A month reads six weeks from the Monday of its first day.
        view.update(cx, |view, cx| view.show_view(CalendarView::Month, day, cx));
        let first = NaiveDate::from_ymd_opt(2026, 11, 30).unwrap();
        assert_eq!(view.read_with(cx, |view, _| view.week), first);
        match requests.try_recv() {
            Ok(Request::Events(from, to, _)) => {
                assert_eq!((to - from).num_days(), 42);
                assert_eq!(from, crate::calendar::range(first).0);
            }
            _ => panic!("expected the month to be read"),
        }
        // Next month: the grid of January starts on Monday 28 December.
        view.update(cx, |view, cx| view.step_view(true, cx));
        assert_eq!(
            view.read_with(cx, |view, _| view.week),
            NaiveDate::from_ymd_opt(2026, 12, 28).unwrap()
        );
        while requests.try_recv().is_ok() {}

        // A day reads its week and steps by a day, into the next week at Sunday.
        view.update(cx, |view, cx| view.show_view(CalendarView::Day, day, cx));
        match requests.try_recv() {
            Ok(Request::Events(from, to, _)) => assert_eq!((to - from).num_days(), 7),
            _ => panic!("expected the week to be read"),
        }
        assert_eq!(view.read_with(cx, |view, _| view.day_index()), 3);
        view.update(cx, |view, cx| view.step_view(true, cx));
        assert_eq!(
            view.read_with(cx, |view, _| view.focus),
            day + Duration::days(1)
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.week.weekday().number_from_monday()),
            1
        );
        // The form opens on the day on show.
        cx.update(|window, app| view.update(app, |view, cx| view.open_event_form(window, cx)));
        view.read_with(cx, |view, cx| {
            let form = view.event_form.as_ref().unwrap();
            assert_eq!(
                form.date.read(cx).date().start(),
                Some(day + Duration::days(1))
            );
        });
    }

    #[test]
    fn a_contact_form_names_the_contact_after_its_address_and_checks_what_it_cannot_save() {
        use super::contact_form::new_contact;

        let ann = new_contact(
            " Ann Example ",
            "Example Ltd",
            "",
            "ann@example.test, ann2@example.test",
            "+39 02 000, +39 02 111,",
            " +39 333 000 ",
            "",
        )
        .unwrap();
        assert_eq!(ann.name, "Ann Example");
        assert_eq!(ann.emails.len(), 2);
        assert_eq!(ann.work_phones, ["+39 02 000", "+39 02 111"]);
        assert_eq!(ann.mobile_phone, "+39 333 000");
        // Only an address: it names the contact; nothing at all, or a bad address, is refused.
        assert_eq!(
            new_contact("", "", "", "bob@example.test", "", "", "")
                .unwrap()
                .name,
            "bob@example.test"
        );
        assert_eq!(
            new_contact("", "", "", "", "", "", "").unwrap_err(),
            "Add a name"
        );
        assert!(new_contact("Bob", "", "", "not an address", "", "", "").is_err());
    }

    #[gpui_kit::test]
    fn contacts_are_created_changed_and_deleted_and_the_list_follows_the_answers(
        cx: &mut TestAppContext,
    ) {
        use super::{DeleteState, Section};
        use crate::sync::{CalendarAnswer, Request};

        cx.update(gpui_kit::init);
        let calendar = Arc::new(Mutex::new(Vec::new()));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                Some(wanted),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_calendar(calendar.clone())
        });
        view.update(cx, |view, cx| view.open_people(cx));
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::People(Ok((Vec::new(), false))));
        view.update(cx, |view, cx| view.tick(false, cx));
        while requests.try_recv().is_ok() {}

        // A new contact: nothing goes out with an empty form; a filled one goes once.
        cx.update(|window, app| view.update(app, |view, cx| view.open_new_contact(window, cx)));
        view.update(cx, |view, cx| view.save_contact(cx));
        assert!(requests.try_recv().is_err());
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                let form = view.contact_form.as_ref().unwrap();
                form.name
                    .update(cx, |input, cx| input.set_value("Zed Last", window, cx));
                form.emails.update(cx, |input, cx| {
                    input.set_value("zed@example.test", window, cx)
                });
            })
        });
        view.update(cx, |view, cx| view.save_contact(cx));
        match requests.try_recv() {
            Ok(Request::CreateContact(contact)) => {
                assert_eq!(contact.name, "Zed Last");
                assert_eq!(contact.emails, ["zed@example.test"]);
            }
            _ => panic!("expected a CreateContact request"),
        }
        view.update(cx, |view, cx| view.save_contact(cx));
        assert!(requests.try_recv().is_err(), "a second click sends nothing");

        // The server's id puts it in the list, selected, and closes the form.
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::ContactCreated(Ok("c1".into())));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            assert!(view.contact_form.is_none());
            assert_eq!(view.selected_person.as_deref(), Some("c1"));
            assert_eq!(view.people.len(), 1);
            assert_eq!(view.people[0].emails, ["zed@example.test"]);
        });

        // Edit: the form starts from the contact; a refusal keeps it open with the reason.
        cx.update(|window, app| view.update(app, |view, cx| view.edit_person(window, cx)));
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                let form = view.contact_form.as_ref().unwrap();
                assert_eq!(form.editing.as_deref(), Some("c1"));
                assert_eq!(form.name.read(cx).value().as_ref(), "Zed Last");
                form.mobile
                    .update(cx, |input, cx| input.set_value("+39 333 000", window, cx));
            })
        });
        view.update(cx, |view, cx| view.save_contact(cx));
        match requests.try_recv() {
            Ok(Request::UpdateContact(id, contact)) => {
                assert_eq!(id, "c1");
                assert_eq!(contact.mobile_phone, "+39 333 000");
            }
            _ => panic!("expected an UpdateContact request"),
        }
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::ContactUpdated(
                "c1".into(),
                Err("no right".into()),
            ));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            let form = view.contact_form.as_ref().unwrap();
            assert!(!form.sending);
            assert_eq!(form.error.as_deref(), Some("no right"));
        });
        view.update(cx, |view, cx| view.save_contact(cx));
        while requests.try_recv().is_ok() {}
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::ContactUpdated("c1".into(), Ok(())));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            assert!(view.contact_form.is_none());
            assert_eq!(
                view.people[0].phones,
                [("Mobile", "+39 333 000".to_owned())]
            );
        });

        // Delete needs a second click, then the list drops it when the server says so.
        view.update(cx, |view, cx| view.delete_person(cx));
        assert!(requests.try_recv().is_err());
        assert!(view.read_with(cx, |view, _| view.contact_delete == DeleteState::Confirm));
        view.update(cx, |view, cx| view.delete_person(cx));
        match requests.try_recv() {
            Ok(Request::DeleteContact(id)) => assert_eq!(id, "c1"),
            _ => panic!("expected a DeleteContact request"),
        }
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::ContactDeleted("c1".into(), Ok(())));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            assert!(view.people.is_empty() && view.selected_person.is_none());
            assert!(view.section == Section::People);
        });
    }

    #[gpui_kit::test]
    fn enter_in_the_people_search_asks_the_directory_and_a_found_person_can_be_added(
        cx: &mut TestAppContext,
    ) {
        use super::Section;
        use crate::sync::{CalendarAnswer, Request};

        cx.update(gpui_kit::init);
        let calendar = Arc::new(Mutex::new(Vec::new()));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                Some(wanted),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_calendar(calendar.clone())
        });
        view.update(cx, |view, cx| view.open_people(cx));
        let known = graph::Contact {
            id: "c1".into(),
            name: "Ann Known".into(),
            emails: vec!["ann@example.test".into()],
            ..graph::Contact::default()
        };
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::People(Ok((vec![known], false))));
        view.update(cx, |view, cx| view.tick(false, cx));
        while requests.try_recv().is_ok() {}
        assert!(view.read_with(cx, |view, _| view.section == Section::People));

        // Enter with nothing typed asks nothing; with text it asks the directory for it.
        view.update(cx, |view, cx| view.search_directory(cx));
        assert!(requests.try_recv().is_err());
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.people_search
                    .update(cx, |input, cx| input.set_value("ann", window, cx))
            })
        });
        view.update(cx, |view, cx| view.search_directory(cx));
        match requests.try_recv() {
            Ok(Request::SearchPeople(query)) => assert_eq!(query, "ann"),
            _ => panic!("expected a SearchPeople request"),
        }
        let person = |id: &str, name: &str, email: &str| graph::Contact {
            id: id.into(),
            name: name.into(),
            emails: vec![email.into()],
            phones: vec![("Work", "+39 02 000".to_owned())],
            ..graph::Contact::default()
        };
        // An answer for other text is dropped; the right one shows, without who is already a
        // contact.
        calendar.lock().unwrap().push(CalendarAnswer::Directory(
            "bob".into(),
            Ok(vec![person("people-x", "Bob", "bob@example.test")]),
        ));
        calendar.lock().unwrap().push(CalendarAnswer::Directory(
            "ann".into(),
            Ok(vec![
                person("people-p1", "Ann Known", "ANN@example.test"),
                person("people-p2", "Ann Other", "other@example.test"),
            ]),
        ));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            assert_eq!(view.directory.len(), 1);
            assert_eq!(view.directory[0].name, "Ann Other");
        });

        // Adding it sends a contact with its data, and the list takes it when the server answers.
        view.update(cx, |view, cx| {
            view.selected_person = Some("people-p2".into());
            view.add_directory_person(cx);
        });
        match requests.try_recv() {
            Ok(Request::CreateContact(contact)) => {
                assert_eq!(contact.name, "Ann Other");
                assert_eq!(contact.work_phones, ["+39 02 000"]);
            }
            _ => panic!("expected a CreateContact request"),
        }
        calendar
            .lock()
            .unwrap()
            .push(CalendarAnswer::ContactCreated(Ok("c2".into())));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            assert_eq!(view.people.len(), 2);
            assert_eq!(view.selected_person.as_deref(), Some("c2"));
        });

        // Typing again (the box tells the view with this call) forgets the directory hits.
        view.update(cx, |view, cx| view.people_text_changed(cx));
        view.read_with(cx, |view, _| assert!(view.directory.is_empty()));
    }

    #[gpui_kit::test]
    fn the_demo_calendar_fills_the_week_without_a_server(cx: &mut TestAppContext) {
        use super::calendar_pane::DetailState;

        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                Arc::new(Store::open_in_memory().unwrap()),
                None,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        view.update(cx, |view, cx| view.open_calendar(cx));
        view.read_with(cx, |view, _| {
            assert!(!view.events.is_empty());
            assert!(view.calendar_state == super::calendar_pane::CalendarState::Ready);
        });
        // Without a server a click shows the synthetic detail at once.
        view.update(cx, |view, cx| view.select_event(0, cx));
        assert!(view.read_with(cx, |view, _| matches!(
            &view.event_detail,
            DetailState::Ready(_)
        )));

        // Editing changes the event in place.
        view.update(cx, |view, cx| view.select_event(0, cx));
        let edited = view.read_with(cx, |view, _| view.events[0].id.clone());
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.edit_selected(window, cx);
                let form = view.event_form.as_ref().expect("the form opens");
                form.title
                    .update(cx, |input, cx| input.set_value("Renamed", window, cx));
                form.location
                    .update(cx, |input, cx| input.set_value("Room 9", window, cx));
                view.save_event_form(cx);
            })
        });
        view.read_with(cx, |view, _| {
            assert!(view.event_form.is_none());
            let event = view.events.iter().find(|event| event.id == edited).unwrap();
            assert_eq!(
                (event.title.as_str(), event.location.as_str()),
                ("Renamed", "Room 9")
            );
        });

        // Deleting takes the event out of the week after the second click.
        view.update(cx, |view, cx| view.select_event(0, cx));
        let before_delete = view.read_with(cx, |view, _| view.events.len());
        view.update(cx, |view, cx| view.delete_selected(cx));
        assert_eq!(
            view.read_with(cx, |view, _| view.events.len()),
            before_delete
        );
        view.update(cx, |view, cx| view.delete_selected(cx));
        assert_eq!(
            view.read_with(cx, |view, _| view.events.len()),
            before_delete - 1
        );
        view.update(cx, |view, cx| view.select_event(0, cx));

        // An answer shows at once; a decline takes the event out of the week.
        view.update(cx, |view, cx| view.respond(graph::Rsvp::Tentative, cx));
        view.read_with(cx, |view, _| match &view.event_detail {
            DetailState::Ready(detail) => assert_eq!(detail.response, "Tentative"),
            _ => panic!("expected the detail"),
        });
        let before = view.read_with(cx, |view, _| view.events.len());
        view.update(cx, |view, cx| view.respond(graph::Rsvp::Decline, cx));
        view.read_with(cx, |view, _| {
            assert_eq!(view.events.len(), before - 1);
            assert!(view.selected_event.is_none());
        });
    }

    #[gpui_kit::test]
    fn a_draft_can_be_saved_without_a_recipient(cx: &mut TestAppContext) {
        use crate::sync::Request;

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                store,
                Some(wanted),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.open_compose(super::ComposeKind::Blank, window, cx)
            })
        });
        view.update(cx, |view, cx| view.send_compose(cx));
        assert!(requests.try_recv().is_err(), "a send needs a recipient");
        view.update(cx, |view, cx| view.submit_compose(true, cx));
        match requests.try_recv() {
            Ok(Request::SaveDraft(mail)) => {
                assert!(mail.to.is_empty() && mail.draft_id.is_none())
            }
            _ => panic!("expected a SaveDraft request"),
        }
    }

    #[gpui_kit::test]
    fn send_without_a_valid_recipient_stays_open_with_an_error(cx: &mut TestAppContext) {
        use super::ComposeKind;

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                store,
                None,
                Arc::default(),
                bodies,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.open_compose(ComposeKind::Blank, window, cx)
            })
        });
        view.update(cx, |view, cx| view.send_compose(cx));
        let error = view.read_with(cx, |view, _| {
            view.compose
                .as_ref()
                .and_then(|compose| compose.error.clone())
        });
        assert_eq!(error.as_deref(), Some("Add at least one recipient"));
    }

    #[gpui_kit::test]
    fn a_send_the_server_refuses_keeps_the_composer_and_what_was_typed(cx: &mut TestAppContext) {
        use super::ComposeKind;
        use crate::sync::Request;

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let outbox = Arc::new(Mutex::new(None));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view({
            let outbox = outbox.clone();
            move |window, cx| {
                MailView::new(
                    store,
                    Some(wanted),
                    Arc::default(),
                    bodies,
                    outbox,
                    Arc::default(),
                    Arc::default(),
                    window,
                    cx,
                )
            }
        });
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.open_compose(ComposeKind::Blank, window, cx);
                let compose = view.compose.as_ref().unwrap();
                compose.to.update(cx, |input, cx| {
                    input.set_value("a@example.test", window, cx)
                });
                compose
                    .subject
                    .update(cx, |input, cx| input.set_value("Plan", window, cx));
                compose.body.update(cx, |input, cx| {
                    input.set_value("Long text I typed", window, cx)
                });
            })
        });
        view.update(cx, |view, cx| view.send_compose(cx));
        while let Ok(request) = requests.try_recv() {
            assert!(
                matches!(request, Request::Send(_)),
                "only the send was asked"
            );
        }
        *outbox.lock().unwrap() = Some(Err("503 Service Unavailable".into()));
        view.update(cx, |view, cx| view.tick(false, cx));
        let kept = view.read_with(cx, |view, cx| {
            view.compose.as_ref().map(|compose| {
                (
                    compose.error.clone(),
                    compose.sending,
                    compose.body.read(cx).value().to_string(),
                    compose.subject.read(cx).value().to_string(),
                )
            })
        });
        let (error, sending, body, subject) = kept.expect("the composer stays open");
        assert_eq!(error.as_deref(), Some("503 Service Unavailable"));
        assert!(
            !sending,
            "the buttons work again, so Send can be tried once more"
        );
        assert_eq!(
            (body.as_str(), subject.as_str()),
            ("Long text I typed", "Plan")
        );
    }

    #[gpui_kit::test]
    fn try_again_on_the_sign_in_screen_clears_the_failure_and_starts_it_once_more(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let pending: crate::view::Pending = Arc::new(Mutex::new(crate::view::SignIn {
            message: "Could not sign in: timeout".into(),
            failed: true,
            retry: Some({
                let starts = starts.clone();
                Arc::new(move || {
                    starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                })
            }),
            ..crate::view::SignIn::default()
        }));
        let (view, cx) = cx.add_window_view({
            let pending = pending.clone();
            move |window, cx| {
                MailView::new(
                    Arc::new(Store::open_in_memory().unwrap()),
                    None,
                    Arc::default(),
                    Arc::default(),
                    Arc::default(),
                    Arc::default(),
                    Arc::default(),
                    window,
                    cx,
                )
                .with_pending(pending)
            }
        });
        view.update(cx, |view, cx| view.retry_signin(cx));
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 1);
        let state = pending.lock().unwrap();
        assert!(!state.failed);
        assert_eq!(state.message, "Signing in…");
        // The next failure can be retried too.
        assert!(state.retry.is_some());
    }

    #[gpui_kit::test]
    fn the_list_reads_a_page_and_show_more_reads_the_next(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = MailView::new(
                store,
                None,
                Arc::default(),
                bodies,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            );
            view.limit = 10;
            view.load();
            view
        });
        let shown = |cx: &mut gpui_kit::VisualTestContext| {
            view.read_with(cx, |view, _| view.messages.len())
        };
        assert_eq!(shown(cx), 10);
        view.update(cx, |view, cx| view.show_more(cx));
        assert_eq!(shown(cx), 24);
    }

    #[gpui_kit::test]
    fn clicking_an_attachment_asks_the_sync_thread_to_save_it(cx: &mut TestAppContext) {
        use crate::sync::Request;

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let attachments = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::attachments(&attachments);
        let status = Arc::new(Mutex::new(String::new()));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view({
            let (status, attachments) = (status.clone(), attachments.clone());
            move |window, cx| {
                MailView::new(
                    store,
                    Some(wanted),
                    status,
                    bodies,
                    Arc::default(),
                    attachments,
                    Arc::default(),
                    window,
                    cx,
                )
            }
        });
        view.update(cx, |view, cx| view.select_message("demo-0".into(), cx));
        while requests.try_recv().is_ok() {}
        let file = attachments.lock().unwrap()["demo-0"][0].clone();
        view.update(cx, |view, _| view.save_attachment("demo-0", &file));
        match requests.try_recv() {
            Ok(Request::Save(id, saved)) => {
                assert_eq!(
                    (id.as_str(), saved.name.as_str()),
                    ("demo-0", "Quarterly plan.pdf")
                );
            }
            _ => panic!("expected a Save request"),
        }
        assert_eq!(*status.lock().unwrap(), "Saving Quarterly plan.pdf…");
    }

    #[gpui_kit::test]
    fn attached_files_go_into_the_draft_and_can_be_removed(cx: &mut TestAppContext) {
        use super::{ComposeKind, NewAttachment};
        use crate::sync::Request;

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                store,
                Some(wanted),
                Arc::default(),
                bodies,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.open_compose(ComposeKind::Blank, window, cx);
                let compose = view.compose.as_ref().unwrap();
                compose.to.update(cx, |input, cx| {
                    input.set_value("a@example.test", window, cx)
                });
            })
        });
        let file = |name: &str, len: usize| {
            Ok(NewAttachment {
                name: name.into(),
                content_type: "application/octet-stream".into(),
                bytes: vec![1; len],
            })
        };
        view.update(cx, |view, cx| {
            view.add_files(vec![file("a.bin", 10), file("b.bin", 20)], cx)
        });
        // Removing the first leaves the second.
        view.update(cx, |view, _| {
            view.compose.as_mut().unwrap().files.remove(0);
        });
        view.update(cx, |view, cx| view.send_compose(cx));
        match requests.try_recv() {
            Ok(Request::Send(draft)) => {
                assert_eq!(draft.attachments.len(), 1);
                assert_eq!(draft.attachments[0].name, "b.bin");
                assert_eq!(draft.attachments[0].bytes.len(), 20);
            }
            _ => panic!("expected a Send request"),
        }
    }

    #[gpui_kit::test]
    fn flagging_updates_the_cache_and_asks_the_server(cx: &mut TestAppContext) {
        use crate::sync::Request;

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                store,
                Some(wanted),
                Arc::default(),
                bodies,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
        });
        let flagged = |cx: &mut gpui_kit::VisualTestContext| {
            view.read_with(cx, |view, _| {
                view.messages.iter().filter(|m| m.is_flagged).count()
            })
        };
        let before = flagged(cx);
        view.update(cx, |view, cx| view.set_flag("demo-1".into(), true, cx));
        assert_eq!(flagged(cx), before + 1);
        match requests.try_recv() {
            Ok(Request::Flag(id, on)) => assert_eq!((id.as_str(), on), ("demo-1", true)),
            _ => panic!("expected a Flag request"),
        }
        // Same state again: nothing to do, nothing asked.
        view.update(cx, |view, cx| view.set_flag("demo-1".into(), true, cx));
        assert!(requests.try_recv().is_err());
        view.update(cx, |view, cx| view.set_flag("demo-1".into(), false, cx));
        assert_eq!(flagged(cx), before);
    }

    #[gpui_kit::test]
    fn own_folders_are_made_renamed_and_deleted_and_messages_get_categories(
        cx: &mut TestAppContext,
    ) {
        use crate::sync::{CalendarAnswer, Request};

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        store
            .replace_mail_folders(&[
                store::MailFolderRecord {
                    id: "f-inbox".into(),
                    name: "Inbox".into(),
                    parent_id: None,
                    unread: 0,
                    total: 0,
                },
                store::MailFolderRecord {
                    id: "f-mine".into(),
                    name: "Projects".into(),
                    parent_id: None,
                    unread: 0,
                    total: 0,
                },
            ])
            .unwrap();
        let calendar = Arc::new(Mutex::new(Vec::new()));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            MailView::new(
                store,
                Some(wanted),
                Arc::default(),
                bodies,
                Arc::default(),
                Arc::default(),
                Arc::default(),
                window,
                cx,
            )
            .with_calendar(calendar.clone())
        });
        let type_name = |cx: &mut gpui_kit::VisualTestContext, text: &'static str| {
            cx.update(|window, app| {
                view.update(app, |view, cx| {
                    view.folder_name
                        .update(cx, |input, cx| input.set_value(text, window, cx))
                })
            })
        };

        // Nothing typed: nothing asked. A name typed: a folder is asked for.
        view.update(cx, |view, cx| view.create_folder(cx));
        assert!(requests.try_recv().is_err());
        type_name(cx, " Taxes ");
        view.update(cx, |view, cx| view.create_folder(cx));
        match requests.try_recv() {
            Ok(Request::NewFolder(name)) => assert_eq!(name, "Taxes"),
            _ => panic!("expected a NewFolder request"),
        }

        // The Inbox is the server's own: no rename, no delete. The folder of the owner has both,
        // and the deletion needs a second click.
        view.update(cx, |view, cx| view.select_folder("f-inbox".into(), cx));
        while requests.try_recv().is_ok() {}
        view.update(cx, |view, cx| {
            view.rename_folder(cx);
            view.delete_folder(cx);
        });
        assert!(requests.try_recv().is_err());
        view.update(cx, |view, cx| view.select_folder("f-mine".into(), cx));
        while requests.try_recv().is_ok() {}
        view.update(cx, |view, cx| view.rename_folder(cx));
        match requests.try_recv() {
            Ok(Request::RenameFolder(id, name)) => {
                assert_eq!((id.as_str(), name.as_str()), ("f-mine", "Taxes"))
            }
            _ => panic!("expected a RenameFolder request"),
        }
        view.update(cx, |view, cx| view.delete_folder(cx));
        assert!(requests.try_recv().is_err());
        view.update(cx, |view, cx| view.delete_folder(cx));
        match requests.try_recv() {
            Ok(Request::DeleteFolder(id)) => assert_eq!(id, "f-mine"),
            _ => panic!("expected a DeleteFolder request"),
        }

        // Opening a message asks for its categories; a click on one sends the whole new list.
        view.update(cx, |view, cx| view.select_message("demo-1".into(), cx));
        let mut asked = false;
        while let Ok(request) = requests.try_recv() {
            asked |= matches!(request, Request::Categories(id) if id == "demo-1");
        }
        assert!(asked);
        calendar.lock().unwrap().push(CalendarAnswer::Categories(
            "demo-1".into(),
            Ok((vec!["Red".into(), "Work".into()], vec!["Work".into()])),
        ));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.update(cx, |view, cx| view.toggle_category("Red", cx));
        match requests.try_recv() {
            Ok(Request::SetCategories(id, names)) => {
                assert_eq!(id, "demo-1");
                assert_eq!(names, ["Work", "Red"]);
            }
            _ => panic!("expected a SetCategories request"),
        }
        view.update(cx, |view, cx| view.toggle_category("Work", cx));
        match requests.try_recv() {
            Ok(Request::SetCategories(_, names)) => assert_eq!(names, ["Red"]),
            _ => panic!("expected a SetCategories request"),
        }
        // An answer for another message is dropped.
        calendar.lock().unwrap().push(CalendarAnswer::Categories(
            "other".into(),
            Ok((vec!["Blue".into()], Vec::new())),
        ));
        view.update(cx, |view, cx| view.tick(false, cx));
        view.read_with(cx, |view, _| {
            assert_eq!(view.categories.as_ref().unwrap().message, "demo-1")
        });
    }

    #[test]
    fn the_folders_the_mailbox_made_are_told_from_the_owners() {
        use super::organize::{is_system_folder, toggled};
        assert!(is_system_folder("Inbox"));
        assert!(is_system_folder(" Posta Inviata "));
        assert!(!is_system_folder("Projects"));
        assert_eq!(toggled(&["a".into()], "b"), ["a", "b"]);
        assert_eq!(toggled(&["a".into(), "b".into()], "a"), ["b"]);
    }

    #[gpui_kit::test]
    fn enter_asks_the_server_and_its_hits_replace_the_list(cx: &mut TestAppContext) {
        use crate::sync::Request;

        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let bodies = Arc::new(Mutex::new(HashMap::new()));
        crate::demo::fill(&store, &bodies);
        let found = Arc::new(Mutex::new(None));
        let (wanted, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let (view, cx) = cx.add_window_view({
            let found = found.clone();
            move |window, cx| {
                MailView::new(
                    store,
                    Some(wanted),
                    Arc::default(),
                    bodies,
                    Arc::default(),
                    Arc::default(),
                    found,
                    window,
                    cx,
                )
            }
        });
        let shown = |cx: &mut gpui_kit::VisualTestContext| {
            view.read_with(cx, |view, _| {
                view.messages
                    .iter()
                    .map(|m| m.id.clone())
                    .collect::<Vec<_>>()
            })
        };
        // Nothing to search for: nothing asked.
        view.update(cx, |view, cx| view.search_server(cx));
        assert!(requests.try_recv().is_err());

        view.update(cx, |view, _| {
            view.query = " inv ".into();
            view.load();
        });
        // The cache search already narrows the folder while typing.
        let local = shown(cx);
        assert!(local.len() < 24 && local.len() > 2);
        view.update(cx, |view, cx| view.search_server(cx));
        match requests.try_recv() {
            Ok(Request::Search(query)) => assert_eq!(query, "inv"),
            _ => panic!("expected a Search request"),
        }
        // The answer to an older query is dropped; the list stays the folder's.
        *found.lock().unwrap() = Some(("old".into(), Ok(vec!["demo-1".into()])));
        view.update(cx, |view, cx| view.tick(false, cx));
        assert_eq!(shown(cx), local);
        // The answer to this one replaces the list, oldest message last, unknown ids ignored.
        *found.lock().unwrap() = Some((
            "inv".into(),
            Ok(vec!["demo-3".into(), "demo-1".into(), "missing".into()]),
        ));
        view.update(cx, |view, cx| view.tick(false, cx));
        assert_eq!(shown(cx), ["demo-1", "demo-3"]);
        // Another folder leaves the server results.
        view.update(cx, |view, cx| view.select_folder("inbox".into(), cx));
        assert_eq!(shown(cx), local);
    }
}
