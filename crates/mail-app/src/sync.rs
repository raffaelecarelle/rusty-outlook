//! Background sync of the signed-in Outlook mailbox into the shared cache, plus message bodies
//! on demand.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use graph::{MailAttachment, NewMail, OutlookMail};
use store::Store;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::watch;

use crate::{attachment, body};

/// What the header shows next to the folder name: empty when idle.
pub type Status = Arc<Mutex<String>>;
/// Plain-text bodies by message id, or why one could not be loaded.
/// Result of the last send: `None` while it runs or before any.
pub type Outbox = Arc<Mutex<Option<Result<(), String>>>>;
pub type Bodies = Arc<Mutex<HashMap<String, Result<String, String>>>>;
/// The last server search: its query, and the ids found or why it failed.
pub type Found = Arc<Mutex<Option<(String, Result<Vec<String>, String>)>>>;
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
    /// Sync this folder next.
    Folder(String),
    /// Fetch this message's body.
    Body(String),
    /// Write the read flag to the server. The cache is already updated; a failure undoes it.
    Read(String, bool),
    /// Write the flag to the server. The cache is already updated; a failure undoes it.
    Flag(String, bool),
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
) -> UnboundedSender<Request> {
    let (wanted, requests) = unbounded_channel::<Request>();
    std::thread::spawn(move || {
        runtime.block_on(async move {
            let (folder_tx, folder_rx) = watch::channel(None::<String>);
            // Same task, so a long folder sync never holds up a body.
            tokio::join!(
                sync_loop(&mail, &store, &status, folder_rx),
                serve(
                    &mail,
                    &store,
                    &status,
                    &bodies,
                    &attachments,
                    &outbox,
                    &found,
                    requests,
                    folder_tx
                ),
            );
        });
    });
    wanted
}

async fn sync_loop(
    mail: &OutlookMail,
    store: &Store,
    status: &Status,
    mut folder: watch::Receiver<Option<String>>,
) {
    loop {
        let mut current = folder.borrow_and_update().clone();
        say(status, "Syncing…");
        let round = async {
            mail_sync::sync_folders(mail, store).await?;
            if current.is_none() {
                current = store
                    .mail_folders()?
                    .first()
                    .map(|folder| folder.id.clone());
            }
            if let Some(id) = &current {
                mail_sync::sync_folder(mail, store, id).await?;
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
    mut requests: UnboundedReceiver<Request>,
    folder: watch::Sender<Option<String>>,
) {
    while let Some(first) = requests.recv().await {
        // Several clicks in a row: only the last folder and the last body matter.
        let (mut wanted_folder, mut wanted_body, mut wanted_search) = (None, None, None);
        let (mut reads, mut flags, mut moves, mut sends, mut saves) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let queued = std::iter::from_fn(|| requests.try_recv().ok());
        for request in std::iter::once(first).chain(queued) {
            match request {
                Request::Folder(id) => wanted_folder = Some(id),
                Request::Body(id) => wanted_body = Some(id),
                Request::Search(query) => wanted_search = Some(query),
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
            let result = mail.send(&draft).await.map_err(|error| error.to_string());
            if let Ok(mut outbox) = outbox.lock() {
                *outbox = Some(result);
            }
        }
        for (id, file) in saves {
            say(status, save(mail, &id, &file).await);
        }
        for (id, target) in moves {
            match mail.move_to(&id, target.well_known()).await {
                Ok(()) => {
                    let _ = store.remove_mail(&id);
                }
                Err(error) => say(status, format!("Could not move the message: {error}")),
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
        let Some(id) = wanted_body else { continue };
        let known = bodies
            .lock()
            .is_ok_and(|bodies| matches!(bodies.get(&id), Some(Ok(_))));
        if known {
            continue;
        }
        let outcome = match mail.message(&id).await {
            Ok(message) => {
                // Before the body, so one redraw shows both.
                if message.has_attachments == Some(true) {
                    match mail.attachments(&id).await {
                        Ok(list) => {
                            let files = list
                                .into_iter()
                                .filter(|file| file.is_file() && !file.is_inline)
                                .collect();
                            if let Ok(mut attachments) = attachments.lock() {
                                attachments.insert(id.clone(), files);
                            }
                        }
                        Err(error) => {
                            say(status, format!("Could not list the attachments: {error}"))
                        }
                    }
                }
                Ok(message
                    .body
                    .map(|body| body::to_text(&body.content_type, &body.content))
                    .unwrap_or_default())
            }
            Err(error) => Err(error.to_string()),
        };
        if let Ok(mut bodies) = bodies.lock() {
            bodies.insert(id, outcome);
        }
    }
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
