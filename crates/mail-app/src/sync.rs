//! Background sync of the signed-in Outlook mailbox into the shared cache, plus message bodies
//! on demand.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use graph::{
    CalendarCatalog, CalendarEvent, CalendarSource, EventDetail, MailAttachment, MailMessage,
    MailRecipient, NewEvent, NewMail, OutlookMail, Rsvp,
};
use store::{RENDERED_CAP, Rendered, Store};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::watch;

use crate::{attachment, body, images, prepare};

/// What the header shows next to the folder name: empty when idle.
pub type Status = Arc<Mutex<String>>;
/// Result of the last send or draft save: `None` while it runs or before any. A save answers
/// with the draft's id.
pub type Outbox = Arc<Mutex<Option<Result<Option<String>, String>>>>;
/// A loaded message body: always as text (to quote and to notify). An HTML mail also has the
/// document for the layout engine (`prepared`) and a simplified copy (`html`) for when the
/// engine is not there.
#[derive(Debug, Clone)]
pub struct Body {
    pub text: String,
    pub prepared: Option<String>,
    pub html: Option<String>,
    /// False while the pictures of the web are still being fetched.
    pub complete: bool,
}

impl Default for Body {
    fn default() -> Self {
        Body::from(String::new())
    }
}

impl From<String> for Body {
    fn from(text: String) -> Self {
        Self {
            text,
            prepared: None,
            html: None,
            complete: true,
        }
    }
}

impl Body {
    /// An HTML mail from its prepared document (see `prepare::prepare`).
    pub fn html(text: String, prepared: String, complete: bool) -> Self {
        let html = body::to_rich("HTML", &prepared, &prepare::embedded_pictures(&prepared));
        Self {
            text,
            prepared: Some(prepared),
            html,
            complete,
        }
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

/// The body kept for this message, if the cache has it.
fn cached_body(store: &Store, id: &str, now: i64) -> Option<Body> {
    let row = store.rendered_get(id, now).ok()??;
    Some(Body::html(row.text, row.prepared, row.complete))
}

/// Keeps an HTML body for good. A draft is never kept (it changes), nor a mail with no HTML.
fn cache_body(store: &Store, id: &str, body: &Body, is_draft: bool, now: i64) {
    let Some(prepared) = &body.prepared else {
        return;
    };
    if is_draft {
        return;
    }
    let row = Rendered {
        prepared: prepared.clone(),
        text: body.text.clone(),
        complete: body.complete,
    };
    let _ = store.rendered_put(id, &row, now, RENDERED_CAP);
}

/// Bodies by message id, or why one could not be loaded.
pub type Bodies = Arc<Mutex<HashMap<String, Result<Body, String>>>>;
/// A draft as the composer needs it to continue editing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedDraft {
    pub id: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub body: String,
    /// The draft was formatted (HTML): the body above is its text, and saving keeps only that.
    pub was_html: bool,
}

/// The draft asked for by the last Edit, or why it could not be read.
pub type Opened = Arc<Mutex<Option<Result<OpenedDraft, String>>>>;
/// The last server search: its query, and the ids found or why it failed.
pub type Found = Arc<Mutex<Option<(String, Result<Vec<String>, String>)>>>;
/// What the sync thread read for the Calendar tab, or why it could not.
pub enum CalendarAnswer {
    /// The events of the range that starts at this instant.
    Week(DateTime<Utc>, Result<Vec<CalendarEvent>, String>),
    /// One event in full, by id.
    Detail(String, Result<EventDetail, String>),
    /// The answer to an invitation was sent (or not), for this event id.
    Responded(String, Rsvp, Result<(), String>),
    /// A new event was created (its id) or not.
    Created(Result<String, String>),
    /// The owner's contacts (and whether the book was longer than what was read), or why not. The
    /// calendar queue carries it too: it is the one the window already polls for other REST data.
    People(Result<(Vec<graph::Contact>, bool), String>),
    /// An event was changed (its id) or not.
    Updated(String, Result<(), String>),
    /// An event was deleted (its id) or not.
    Deleted(String, Result<(), String>),
    /// A contact was created (its id), changed or deleted (the id), or not.
    ContactCreated(Result<String, String>),
    ContactUpdated(String, Result<(), String>),
    ContactDeleted(String, Result<(), String>),
    /// The people of the directory that match the text that was searched, or why not.
    Directory(String, Result<Vec<graph::Contact>, String>),
    /// The categories of a message and all the categories there are, or why not.
    Categories(String, Result<(Vec<String>, Vec<String>), String>),
    /// A message got its categories, or the server refused.
    CategoriesSet(String, Result<(), String>),
    /// The calendars to pick from, or why they could not be listed.
    List(Result<CalendarCatalog, String>),
    /// One of the calendars asked for (its index in the list) could not be read.
    SourceFailed(usize),
}

/// Answers for the Calendar tab, oldest first; the window takes them all at each tick.
pub type Calendar = Arc<Mutex<Vec<CalendarAnswer>>>;
/// The file attachments of the messages opened so far, by message id.
pub type Attachments = Arc<Mutex<HashMap<String, Vec<MailAttachment>>>>;

/// Where Delete and Archive send a message.
#[derive(Clone, Copy)]
pub enum Target {
    /// Deleted Items: the message can still be recovered there.
    Deleted,
    Archive,
}

impl Target {
    fn well_known(self) -> &'static str {
        match self {
            Target::Deleted => "DeletedItems",
            Target::Archive => "Archive",
        }
    }
}

pub enum Request {
    /// Read the events of this range from these calendars (each with its index in the list of
    /// the window); the answer lands in the `Calendar`.
    Events(DateTime<Utc>, DateTime<Utc>, Vec<(usize, CalendarSource)>),
    /// List the calendars to pick from; the answer lands in the `Calendar` as `List`.
    Calendars,
    /// Read the contacts; the answer lands in the `Calendar` as `People`.
    Contacts,
    /// Read this event in full (attendees, body); the answer lands in the `Calendar`.
    EventDetail(String),
    /// Answer this invitation; the answer lands in the `Calendar` as `Responded`.
    Respond(String, Rsvp),
    /// Create this event; the answer lands in the `Calendar` as `Created`.
    CreateEvent(NewEvent, CalendarSource),
    /// Delete this event; the answer lands in the `Calendar` as `Deleted`.
    DeleteEvent(String),
    /// Change the title, times and place of this event; the answer lands as `Updated`.
    /// The guest list goes too when it is `Some`.
    UpdateEvent(String, NewEvent, Option<Vec<graph::Guest>>),
    /// Creates a contact.
    CreateContact(graph::NewContact),
    /// Changes the contact with this id.
    UpdateContact(String, graph::NewContact),
    DeleteContact(String),
    /// Searches the people of the organization (`/me/people`) for this text.
    SearchPeople(String),
    /// Moves a timed event to other times (start, end), changing nothing else.
    RescheduleEvent(String, DateTime<Utc>, DateTime<Utc>),
    /// Creates a folder with this name (under the mailbox root).
    NewFolder(String),
    /// Gives the folder with this id a new name.
    RenameFolder(String, String),
    /// Deletes the folder with this id.
    DeleteFolder(String),
    /// Reads the categories of this message and the ones the owner has set up; the answer lands
    /// in the `Calendar` as `Categories`.
    Categories(String),
    /// Sets the categories of this message to exactly these; the answer lands as `CategoriesSet`.
    SetCategories(String, Vec<String>),
    /// Sync this folder next.
    Folder(String),
    /// Fetch this message's body.
    Body(String),
    /// Get these messages ready in the background (body and attached pictures, no web
    /// pictures), so they open at once. Dropped when anything else is waiting.
    Prepare(Vec<String>),
    /// Write the read flag to the server. The cache is already updated; a failure undoes it.
    Read(String, bool),
    /// Write the flag to the server. The cache is already updated; a failure undoes it.
    Flag(String, bool),
    /// Read this draft in full; the answer lands in `Opened`.
    OpenDraft(String),
    /// Save a draft (a new one, or `draft_id` updated); the answer lands in the `Outbox`.
    SaveDraft(NewMail),
    /// Send a new message; the answer lands in the `Outbox`.
    Send(NewMail),
    /// Move the message; the cache drops it once the server has.
    Move(String, Target),
    /// Search every folder on the server; the answer lands in `Found`, and the messages in the cache.
    Search(String),
    /// Download the attachment (of this message) into the Downloads folder.
    Save(String, MailAttachment),
}

const POLL: Duration = Duration::from_secs(60);

fn say(status: &Status, text: impl Into<String>) {
    if let Ok(mut status) = status.lock() {
        *status = text.into();
    }
}

/// Starts the sync thread on the runtime that connected `mail`, which must stay alive for the
/// session to work. The open folder is read again every minute.
pub fn spawn(
    runtime: tokio::runtime::Runtime,
    mail: OutlookMail,
    store: Arc<Store>,
    status: Status,
    bodies: Bodies,
    attachments: Attachments,
    outbox: Outbox,
    found: Found,
    opened: Opened,
    calendar: Calendar,
) -> UnboundedSender<Request> {
    let (wanted, requests) = unbounded_channel::<Request>();
    std::thread::spawn(move || {
        runtime.block_on(async move {
            let (folder_tx, folder_rx) = watch::channel(None::<String>);
            // Same task, so a long folder sync never holds up a body.
            tokio::join!(
                remind_loop(&mail),
                sync_loop(&mail, &store, &status, folder_rx),
                serve(
                    &mail,
                    &store,
                    &status,
                    &bodies,
                    &attachments,
                    &outbox,
                    &found,
                    &opened,
                    &calendar,
                    requests,
                    folder_tx
                ),
            );
        });
    });
    wanted
}

/// With `RUSTY_OUTLOOK_TRACE` set, one line on stderr per step with the time since the sync thread
/// started and how long the step took: names and durations only, never mail, names or addresses.
async fn timed<T>(label: &str, step: impl std::future::Future<Output = T>) -> T {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = *START.get_or_init(std::time::Instant::now);
    if std::env::var_os("RUSTY_OUTLOOK_TRACE").is_none() {
        return step.await;
    }
    let began = std::time::Instant::now();
    eprintln!("[{:>7} ms] {label}: start", start.elapsed().as_millis());
    let out = step.await;
    eprintln!(
        "[{:>7} ms] {label}: done in {} ms",
        start.elapsed().as_millis(),
        began.elapsed().as_millis()
    );
    out
}

/// Every minute, rings the reminders of the events of the default calendar that start soon.
// ponytail: only the default calendar and only the next day, polled; no push from the server.
async fn remind_loop(mail: &OutlookMail) {
    let mut seen = std::collections::HashSet::new();
    loop {
        let now = Utc::now();
        let day = chrono::Duration::days(1);
        if !crate::settings::Settings::load().notifications {
            tokio::time::sleep(POLL).await;
            continue;
        }
        if let Ok(events) = timed(
            "remind events_in",
            mail.events_in(&graph::CalendarSource::Default, now, now + day),
        )
        .await
        {
            for (title, text) in crate::notify::due_reminders(&events, now, &mut seen) {
                crate::notify::show(&title, &text);
            }
        }
        tokio::time::sleep(POLL).await;
    }
}

async fn sync_loop(
    mail: &OutlookMail,
    store: &Store,
    status: &Status,
    mut folder: watch::Receiver<Option<String>>,
) {
    // New-mail notifications: only what comes in after the app started rings, each message once.
    // A folder other than the Inbox is read when its unread count rises (a server rule filing mail
    // there); the first sight of a folder only records its count.
    // ponytail: a message arriving in the same round as another is read, or a count that falls and
    // rises between two rounds, is missed.
    let started = Utc::now().timestamp();
    let mut rung = std::collections::HashSet::<String>::new();
    let mut unread_counts = std::collections::HashMap::<String, u32>::new();
    loop {
        let mut current = folder.borrow_and_update().clone();
        say(status, "Syncing…");
        let round = async {
            timed("sync_folders", mail_sync::sync_folders(mail, store)).await?;
            if current.is_none() {
                current = store
                    .mail_folders()?
                    .first()
                    .map(|folder| folder.id.clone());
            }
            if let Some(id) = &current {
                timed(
                    "sync_folder (open folder)",
                    mail_sync::sync_folder(mail, store, id),
                )
                .await?;
            }
            if crate::settings::Settings::load().notifications {
                let inbox = mail.inbox_id().await?;
                for folder in store.mail_folders()? {
                    let is_inbox = folder.id == inbox;
                    if !is_inbox && crate::notify::quiet_folder(&folder.name) {
                        continue;
                    }
                    let before = unread_counts.insert(folder.id.clone(), folder.unread);
                    let rose = before.is_some_and(|before| folder.unread > before);
                    // The Inbox is read every round, even when another folder is open.
                    if !(is_inbox || rose) {
                        continue;
                    }
                    if current.as_deref() != Some(folder.id.as_str()) {
                        timed(
                            "sync_folder (watched)",
                            mail_sync::sync_folder(mail, store, &folder.id),
                        )
                        .await?;
                    }
                    let unread = store.mail_messages(&folder.id, 50)?;
                    let place = (!is_inbox).then_some(folder.name.as_str());
                    for (title, text) in crate::notify::new_mail(&mut rung, started, place, &unread)
                    {
                        crate::notify::show(&title, &text);
                    }
                }
            }
            Ok::<_, mail_sync::Error>(())
        };
        tokio::select! {
            outcome = round => say(status, match outcome {
                Ok(()) => String::new(),
                Err(error) => format!("Sync failed: {error}"),
            }),
            // A click on another folder drops the round; what it stored stays.
            // ponytail: a 20k folder left half-synced starts its first round again on return.
            changed = folder.changed() => {
                if changed.is_err() { return }
                continue;
            }
        }
        tokio::select! {
            changed = folder.changed() => if changed.is_err() { return },
            _ = tokio::time::sleep(POLL) => {}
        }
    }
}

async fn serve(
    mail: &OutlookMail,
    store: &Store,
    status: &Status,
    bodies: &Bodies,
    attachments: &Attachments,
    outbox: &Outbox,
    found: &Found,
    opened: &Opened,
    calendar: &Calendar,
    mut requests: UnboundedReceiver<Request>,
    folder: watch::Sender<Option<String>>,
) {
    while let Some(first) = requests.recv().await {
        // Several clicks in a row: only the last folder and the last body matter.
        let (mut wanted_folder, mut wanted_body, mut wanted_search, mut wanted_draft) =
            (None, None, None, None);
        let mut wanted_events = None;
        let mut wanted_prepare: Vec<String> = Vec::new();
        let mut wanted_list = false;
        let mut wanted_people = false;
        let mut wanted_detail = None;
        let mut wanted_answers = Vec::new();
        let mut wanted_created = Vec::new();
        let mut wanted_deleted = Vec::new();
        let mut wanted_updated = Vec::new();
        let mut wanted_moved = Vec::new();
        let mut contact_writes = Vec::new();
        let mut wanted_directory = None;
        let mut folder_writes = Vec::new();
        let mut category_requests = Vec::new();
        let (mut reads, mut flags, mut moves, mut sends, mut saves, mut drafts) = (
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        let queued = std::iter::from_fn(|| requests.try_recv().ok());
        for request in std::iter::once(first).chain(queued) {
            match request {
                Request::Folder(id) => wanted_folder = Some(id),
                Request::Body(id) => wanted_body = Some(id),
                Request::Prepare(ids) => wanted_prepare = ids,
                Request::Search(query) => wanted_search = Some(query),
                Request::Events(from, to, sources) => wanted_events = Some((from, to, sources)),
                Request::Calendars => wanted_list = true,
                Request::Contacts => wanted_people = true,
                Request::EventDetail(id) => wanted_detail = Some(id),
                Request::Respond(id, answer) => wanted_answers.push((id, answer)),
                Request::CreateEvent(event, source) => wanted_created.push((event, source)),
                Request::DeleteEvent(id) => wanted_deleted.push(id),
                Request::UpdateEvent(id, event, guests) => wanted_updated.push((id, event, guests)),
                Request::RescheduleEvent(id, start, end) => wanted_moved.push((id, start, end)),
                Request::SearchPeople(query) => wanted_directory = Some(query),
                request @ (Request::NewFolder(_)
                | Request::RenameFolder(..)
                | Request::DeleteFolder(_)) => folder_writes.push(request),
                request @ (Request::Categories(_) | Request::SetCategories(..)) => {
                    category_requests.push(request)
                }
                request @ (Request::CreateContact(_)
                | Request::UpdateContact(..)
                | Request::DeleteContact(_)) => contact_writes.push(request),
                Request::OpenDraft(id) => wanted_draft = Some(id),
                Request::SaveDraft(draft) => drafts.push(draft),
                Request::Read(id, read) => reads.push((id, read)),
                Request::Flag(id, flagged) => flags.push((id, flagged)),
                Request::Move(id, target) => moves.push((id, target)),
                Request::Send(draft) => sends.push(draft),
                Request::Save(id, file) => saves.push((id, file)),
            }
        }
        for (id, read) in reads {
            if let Err(error) = mail.mark_read(&id, read).await {
                let _ = store.set_mail_read(&id, !read);
                say(status, format!("Could not change the read flag: {error}"));
            }
        }
        for (id, flagged) in flags {
            if let Err(error) = mail.set_flag(&id, flagged).await {
                let _ = store.set_mail_flag(&id, !flagged);
                say(status, format!("Could not change the flag: {error}"));
            }
        }
        for draft in sends {
            let result = mail.send(&draft).await;
            // A sent draft is gone from Drafts.
            if let (Ok(()), Some(id)) = (&result, &draft.draft_id) {
                let _ = store.remove_mail(id);
            }
            let result = result.map(|()| None).map_err(|error| error.to_string());
            if let Ok(mut outbox) = outbox.lock() {
                *outbox = Some(result);
            }
        }
        for draft in drafts {
            let result = mail
                .save_draft(&draft)
                .await
                .map(Some)
                .map_err(|error| error.to_string());
            if let Ok(mut outbox) = outbox.lock() {
                *outbox = Some(result);
            }
        }
        if let Some(id) = wanted_draft {
            let result = mail
                .message(&id)
                .await
                .map(|message| opened_draft(&message))
                .map_err(|error| error.to_string());
            if let Ok(mut opened) = opened.lock() {
                *opened = Some(result);
            }
        }
        for (id, file) in saves {
            say(status, save(mail, &id, &file).await);
        }
        for (id, target) in moves {
            match mail.move_to(&id, target.well_known()).await {
                Ok(_) => {
                    let _ = store.remove_mail(&id);
                }
                Err(error) => say(status, format!("Could not move the message: {error}")),
            }
        }
        if wanted_people {
            let result = mail.contacts().await.map_err(|error| error.to_string());
            if let Ok(mut calendar) = calendar.lock() {
                calendar.push(CalendarAnswer::People(result));
            }
        }
        if let Some(query) = wanted_directory {
            let result = mail
                .search_people(&query)
                .await
                .map_err(|error| error.to_string());
            if let Ok(mut calendar) = calendar.lock() {
                calendar.push(CalendarAnswer::Directory(query, result));
            }
        }
        if wanted_list {
            let result = timed("calendars", mail.calendars())
                .await
                .map_err(|error| error.to_string());
            if let Ok(mut calendar) = calendar.lock() {
                calendar.push(CalendarAnswer::List(result));
            }
        }
        if let Some((from, to, sources)) = wanted_events {
            let mut events = Vec::new();
            let mut failed = Vec::new();
            let mut last_error = String::new();
            for (index, source) in &sources {
                match timed("events_in", mail.events_in(source, from, to)).await {
                    Ok(mut found) => {
                        for event in &mut found {
                            event.calendar = *index;
                        }
                        events.extend(found);
                    }
                    Err(error) => {
                        last_error = error.to_string();
                        failed.push(*index);
                    }
                }
            }
            // One calendar that cannot be read does not hide the others; all of them failing is
            // an error of the week.
            let result = if !sources.is_empty() && failed.len() == sources.len() {
                Err(last_error)
            } else {
                Ok(events)
            };
            if let Ok(mut calendar) = calendar.lock() {
                calendar.extend(failed.into_iter().map(CalendarAnswer::SourceFailed));
                calendar.push(CalendarAnswer::Week(from, result));
            }
        }
        for (id, event, guests) in wanted_updated {
            let result = mail
                .update_event(&id, &event, guests.as_deref())
                .await
                .map_err(|error| error.to_string());
            if let Ok(mut calendar) = calendar.lock() {
                calendar.push(CalendarAnswer::Updated(id, result));
            }
        }
        for request in folder_writes {
            let result = match request {
                Request::NewFolder(name) => mail.create_folder(&name, None).await.map(|_| ()),
                Request::RenameFolder(id, name) => mail.rename_folder(&id, &name).await,
                Request::DeleteFolder(id) => mail.delete_folder(&id).await,
                _ => continue,
            };
            match result {
                // The list of folders is read again now, not at the next round.
                Ok(()) => {
                    if let Err(error) = mail_sync::sync_folders(mail, store).await {
                        say(status, format!("Could not read the folders: {error}"));
                    }
                }
                Err(error) => say(status, format!("Could not change the folder: {error}")),
            }
        }
        for request in category_requests {
            let answer = match request {
                Request::Categories(id) => {
                    let result = async {
                        let all = mail.master_categories().await?;
                        let mine = mail.message(&id).await?.categories;
                        Ok::<_, graph::Error>((all, mine))
                    }
                    .await
                    .map_err(|error| error.to_string());
                    CalendarAnswer::Categories(id, result)
                }
                Request::SetCategories(id, names) => {
                    let result = mail
                        .set_categories(&id, &names)
                        .await
                        .map_err(|error| error.to_string());
                    CalendarAnswer::CategoriesSet(id, result)
                }
                _ => continue,
            };
            if let Ok(mut calendar) = calendar.lock() {
                calendar.push(answer);
            }
        }
        for request in contact_writes {
            let answer = match request {
                Request::CreateContact(contact) => CalendarAnswer::ContactCreated(
                    mail.create_contact(&contact)
                        .await
                        .map_err(|error| error.to_string()),
                ),
                Request::UpdateContact(id, contact) => {
                    let result = mail
                        .update_contact(&id, &contact)
                        .await
                        .map_err(|error| error.to_string());
                    CalendarAnswer::ContactUpdated(id, result)
                }
                Request::DeleteContact(id) => {
                    let result = mail
                        .delete_contact(&id)
                        .await
                        .map_err(|error| error.to_string());
                    CalendarAnswer::ContactDeleted(id, result)
                }
                _ => continue,
            };
            if let Ok(mut calendar) = calendar.lock() {
                calendar.push(answer);
            }
        }
        for (id, start, end) in wanted_moved {
            let result = mail
                .reschedule_event(&id, start, end)
                .await
                .map_err(|error| error.to_string());
            if let Ok(mut calendar) = calendar.lock() {
                calendar.push(CalendarAnswer::Updated(id, result));
            }
        }
        for id in wanted_deleted {
            let result = mail
                .delete_event(&id)
                .await
                .map_err(|error| error.to_string());
            if let Ok(mut calendar) = calendar.lock() {
                calendar.push(CalendarAnswer::Deleted(id, result));
            }
        }
        for (event, source) in wanted_created {
            let result = mail
                .create_event_in(&source, &event)
                .await
                .map_err(|error| error.to_string());
            if let Ok(mut calendar) = calendar.lock() {
                calendar.push(CalendarAnswer::Created(result));
            }
        }
        for (id, answer) in wanted_answers {
            let result = mail
                .respond(&id, answer)
                .await
                .map_err(|error| error.to_string());
            if let Ok(mut calendar) = calendar.lock() {
                calendar.push(CalendarAnswer::Responded(id, answer, result));
            }
        }
        if let Some(id) = wanted_detail {
            let result = mail.event(&id).await.map_err(|error| error.to_string());
            if let Ok(mut calendar) = calendar.lock() {
                calendar.push(CalendarAnswer::Detail(id, result));
            }
        }
        if let Some(query) = wanted_search {
            let result = search(mail, store, &query).await;
            if let Ok(mut found) = found.lock() {
                *found = Some((query, result));
            }
        }
        if let Some(id) = wanted_folder {
            let _ = folder.send(Some(id));
        }
        let known = wanted_body.as_ref().is_some_and(|id| {
            bodies
                .lock()
                .is_ok_and(|bodies| matches!(bodies.get(id), Some(Ok(body)) if body.complete))
        });
        let plan = plan_mails(wanted_body, known, wanted_prepare);
        if let Some(id) = plan.open {
            open_body(mail, store, &id, bodies, attachments, status).await;
        }
        for id in plan.prepare {
            // A click while preparing goes first.
            if !requests.is_empty() {
                break;
            }
            prepare_one(mail, store, &id, bodies).await;
        }
    }
}

/// What the loop does about mails once the other requests are done.
struct Mails {
    open: Option<String>,
    prepare: Vec<String>,
}

/// The mail to open (unless its body is already complete) comes first; the ones to prepare
/// follow in every case, also next to an open (the list of neighbours rides with the click).
fn plan_mails(body: Option<String>, known: bool, prepare: Vec<String>) -> Mails {
    Mails {
        open: body.filter(|_| !known),
        prepare,
    }
}

/// A body is complete, and so cached for good, when the attachment list that the `cid:`
/// pictures need was read and no web picture is still to come.
fn is_complete(listing_failed: bool, web_pending: bool) -> bool {
    !listing_failed && !web_pending
}

/// Wait this long for the web pictures before showing the mail without the missing ones.
const PICTURES_FIRST: Duration = Duration::from_millis(1500);
/// Give up on the web pictures that are still missing after this long.
const PICTURES_TOTAL: Duration = Duration::from_secs(20);

fn publish(bodies: &Bodies, id: &str, body: Result<Body, String>) {
    if let Ok(mut bodies) = bodies.lock() {
        bodies.insert(id.to_owned(), body);
    }
}

fn is_cid(src: &str) -> bool {
    src.get(..4)
        .is_some_and(|head| head.eq_ignore_ascii_case("cid:"))
}

/// Remembers the file attachments of a message (not the pictures sent along) for the list.
fn remember_files(attachments: &Attachments, id: &str, listed: &[MailAttachment]) {
    let files = listed
        .iter()
        .filter(|file| file.is_file() && !file.is_inline)
        .cloned()
        .collect();
    if let Ok(mut attachments) = attachments.lock() {
        attachments.insert(id.to_owned(), files);
    }
}

/// Puts the body of `id` in `bodies`: from the cache when it is there, else from the server
/// (kept for next time). A body whose web pictures are still coming goes in first without
/// them, then complete.
async fn open_body(
    mail: &OutlookMail,
    store: &Store,
    id: &str,
    bodies: &Bodies,
    attachments: &Attachments,
    status: &Status,
) {
    let cached = cached_body(store, id, now());
    if let Some(body) = &cached {
        publish(bodies, id, Ok(body.clone()));
        if body.complete {
            // The file list is not kept: it is read again when the message has any.
            let has_files = store
                .mail_messages_by_ids(&[id.to_owned()])
                .ok()
                .and_then(|found| found.first().map(|record| record.has_attachments))
                .unwrap_or(false);
            if has_files && let Ok(listed) = mail.attachments(id).await {
                remember_files(attachments, id, &listed);
            }
            return;
        }
    }
    let message = match mail.message(id).await {
        Ok(message) => message,
        Err(error) => {
            if cached.is_none() {
                publish(bodies, id, Err(error.to_string()));
            }
            return;
        }
    };
    let is_draft = message.is_draft();
    let has_files = message.has_attachments == Some(true);
    let Some(content) = message.body else {
        publish(bodies, id, Ok(Body::default()));
        return;
    };
    let wanted = body::image_sources(&content.content_type, &content.content);
    // Pictures sent along are attachments the server does not count in `HasAttachments`, so a
    // `cid:` picture asks for the list too.
    let mut listing_failed = false;
    let listed = if has_files || wanted.iter().any(|src| is_cid(src)) {
        match mail.attachments(id).await {
            Ok(list) => list,
            Err(error) => {
                say(status, format!("Could not list the attachments: {error}"));
                listing_failed = true;
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    // Before the body, so one redraw shows both.
    if has_files {
        remember_files(attachments, id, &listed);
    }
    let text = body::to_text(&content.content_type, &content.content);
    let build = |images: &HashMap<String, String>, complete: bool| {
        prepare::prepare(&content.content_type, &content.content, images)
            .map(|prepared| Body::html(text.clone(), prepared, complete))
    };
    let images = if wanted.is_empty() {
        HashMap::new()
    } else {
        images::load(
            mail,
            id,
            &wanted,
            &listed,
            PICTURES_FIRST,
            PICTURES_TOTAL,
            |partial| {
                if let Some(body) = build(partial, false) {
                    publish(bodies, id, Ok(body));
                }
            },
        )
        .await
    };
    let body = build(&images, is_complete(listing_failed, false))
        .unwrap_or_else(|| Body::from(text.clone()));
    cache_body(store, id, &body, is_draft, now());
    publish(bodies, id, Ok(body));
}

/// Gets a message ready without opening it: its body and the pictures sent along. The web
/// pictures wait for the day it is opened (fetching them now would tell the sender it was
/// read). Nothing is shown to the user; the result lands in the cache and in `bodies`.
async fn prepare_one(mail: &OutlookMail, store: &Store, id: &str, bodies: &Bodies) {
    let have = bodies
        .lock()
        .is_ok_and(|bodies| matches!(bodies.get(id), Some(Ok(_))));
    if have {
        return;
    }
    if let Some(body) = cached_body(store, id, now()) {
        publish(bodies, id, Ok(body));
        return;
    }
    let Ok(message) = mail.message(id).await else {
        return;
    };
    if message.is_draft() {
        return;
    }
    let Some(content) = message.body else { return };
    if !content.content_type.eq_ignore_ascii_case("html") {
        return;
    }
    let wanted = body::image_sources(&content.content_type, &content.content);
    let (cids, web): (Vec<String>, Vec<String>) = wanted.into_iter().partition(|src| is_cid(src));
    let mut listing_failed = false;
    let images = if cids.is_empty() {
        HashMap::new()
    } else {
        match mail.attachments(id).await {
            Ok(listed) => images::load_cid(mail, id, &cids, &listed).await,
            Err(_) => {
                listing_failed = true;
                HashMap::new()
            }
        }
    };
    let text = body::to_text(&content.content_type, &content.content);
    let Some(prepared) = prepare::prepare(&content.content_type, &content.content, &images) else {
        return;
    };
    let body = Body::html(text, prepared, is_complete(listing_failed, !web.is_empty()));
    cache_body(store, id, &body, false, now());
    publish(bodies, id, Ok(body));
}

/// Downloads one attachment into the Downloads folder; the text says how it went.
async fn save(mail: &OutlookMail, message: &str, file: &MailAttachment) -> String {
    if file.size > attachment::MAX_BYTES {
        return format!(
            "{} is larger than {}",
            file.name,
            attachment::size_label(attachment::MAX_BYTES)
        );
    }
    let Some(dir) = attachment::downloads() else {
        return "No Downloads folder to save to".into();
    };
    let bytes = match mail.attachment_bytes(message, &file.id).await {
        Ok(bytes) => bytes,
        Err(error) => return format!("Could not download {}: {error}", file.name),
    };
    match attachment::save_to(&dir, &file.name, &bytes) {
        Ok(path) => format!(
            "Saved {} to {}",
            path.file_name().unwrap_or_default().to_string_lossy(),
            dir.file_name().unwrap_or_default().to_string_lossy()
        ),
        Err(error) => format!("Could not save {}: {error}", file.name),
    }
}

/// Searches the server and puts what it found into the cache, so the list and the actions on a
/// message work as for any other. Only messages of known folders are kept (the cache ties a
/// message to its folder). Returns their ids, in the server's order.
async fn search(mail: &OutlookMail, store: &Store, query: &str) -> Result<Vec<String>, String> {
    let items = mail
        .search(query)
        .await
        .map_err(|error| error.to_string())?;
    let folders: std::collections::HashSet<String> = store
        .mail_folders()
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|folder| folder.id)
        .collect();
    let records: Vec<_> = items
        .into_iter()
        .filter_map(mail_sync::found_record)
        .filter(|record| folders.contains(&record.folder_id))
        .collect();
    store
        .apply_mail_changes(&records, &[])
        .map_err(|error| error.to_string())?;
    Ok(records.into_iter().map(|record| record.id).collect())
}

/// What the composer needs of a draft: addresses, subject and the body as plain text.
// ponytail: an HTML draft becomes plain text here, and saving it again keeps only the text; the
// composer says so (`was_html`) instead of editing HTML.
fn opened_draft(message: &MailMessage) -> OpenedDraft {
    let addresses = |list: &[MailRecipient]| -> Vec<String> {
        list.iter()
            .filter_map(|recipient| recipient.email_address.address.clone())
            .collect()
    };
    OpenedDraft {
        id: message.id.clone(),
        to: addresses(&message.to_recipients),
        cc: addresses(&message.cc_recipients),
        bcc: addresses(&message.bcc_recipients),
        subject: message.subject.clone().unwrap_or_default(),
        body: message
            .body
            .as_ref()
            .map(|body| body::to_text(&body.content_type, &body.content))
            .unwrap_or_default(),
        was_html: message
            .body
            .as_ref()
            .is_some_and(|body| body.content_type.eq_ignore_ascii_case("html")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_mails_to_prepare_are_kept_beside_a_body_to_open() {
        let ids = vec!["near".to_owned()];
        let plan = plan_mails(Some("open".into()), false, ids.clone());
        assert_eq!(plan.open.as_deref(), Some("open"));
        assert_eq!(plan.prepare, ids);
        // A body already complete is not opened again, the others are still prepared.
        let plan = plan_mails(Some("open".into()), true, ids.clone());
        assert_eq!(plan.open, None);
        assert_eq!(plan.prepare, ids);
        assert_eq!(plan_mails(None, false, ids.clone()).prepare, ids);
    }

    #[test]
    fn a_body_is_complete_only_if_the_attachment_list_was_read_and_no_web_picture_waits() {
        assert!(is_complete(false, false));
        assert!(!is_complete(true, false));
        assert!(!is_complete(false, true));
    }

    #[test]
    fn cached_body_returns_none_for_unknown_and_some_for_stored() {
        let store = Store::open_in_memory().unwrap();
        assert!(cached_body(&store, "m", 1).is_none());
        let body = Body::html("testo".into(), "<p>x</p>".into(), true);
        cache_body(&store, "m", &body, false, 5);
        let back = cached_body(&store, "m", 6).unwrap();
        assert_eq!(back.text, "testo");
        assert_eq!(back.prepared.as_deref(), Some("<p>x</p>"));
        assert!(back.complete);
        assert!(back.html.is_some());
    }

    #[test]
    fn a_draft_is_not_cached() {
        let store = Store::open_in_memory().unwrap();
        cache_body(
            &store,
            "d",
            &Body::html("t".into(), "<p>x</p>".into(), true),
            true,
            5,
        );
        assert!(cached_body(&store, "d", 6).is_none());
    }

    #[test]
    fn an_incomplete_row_is_returned_but_flagged() {
        let store = Store::open_in_memory().unwrap();
        cache_body(
            &store,
            "m",
            &Body::html("t".into(), "<p>x</p>".into(), false),
            false,
            5,
        );
        assert!(!cached_body(&store, "m", 6).unwrap().complete);
    }

    #[test]
    fn plain_text_mail_has_no_prepared_and_is_complete() {
        let store = Store::open_in_memory().unwrap();
        let body = Body::from("ciao".to_owned());
        assert!(body.prepared.is_none() && body.complete);
        cache_body(&store, "t", &body, false, 5);
        assert!(cached_body(&store, "t", 6).is_none());
    }

    #[test]
    fn the_fallback_html_keeps_the_pictures_of_the_prepared_mail() {
        let images = HashMap::from([("cid:l".to_owned(), "data:image/png;base64,QQ==".to_owned())]);
        let prepared =
            crate::prepare::prepare("HTML", "<p>a</p><img src=\"cid:l\">", &images).unwrap();
        let body = Body::html("a".into(), prepared, true);
        assert!(
            body.html
                .unwrap()
                .contains("<img src=\"data:image/png;base64,QQ==\">")
        );
    }

    #[test]
    fn a_draft_is_opened_with_every_recipient_and_a_plain_body() {
        let message: MailMessage = serde_json::from_value(json!({
            "Id": "d1", "Subject": "Plan", "IsDraft": true,
            "ToRecipients": [{"EmailAddress": {"Address": "a@example.test"}}],
            "CcRecipients": [{"EmailAddress": {"Address": "b@example.test"}},
                             {"EmailAddress": {"Name": "No address"}}],
            "BccRecipients": [{"EmailAddress": {"Address": "c@example.test"}}],
            "Body": {"ContentType": "HTML", "Content": "<p>Hello</p><p>there</p>"}
        }))
        .unwrap();
        let draft = opened_draft(&message);
        assert_eq!(draft.id, "d1");
        assert_eq!(draft.to, ["a@example.test"]);
        assert_eq!(draft.cc, ["b@example.test"]);
        assert_eq!(draft.bcc, ["c@example.test"]);
        assert_eq!(draft.body, "Hello\n\nthere");
        assert!(draft.was_html);
        let plain: MailMessage = serde_json::from_value(
            json!({"Id": "d2", "Body": {"ContentType": "Text", "Content": "x"}}),
        )
        .unwrap();
        assert!(!opened_draft(&plain).was_html);
    }
}
