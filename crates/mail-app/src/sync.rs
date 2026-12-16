//! Background sync of the signed-in Outlook mailbox into the shared cache, plus message bodies
//! on demand.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use graph::{NewMail, OutlookMail};
use session::{Session, SessionConfig};
use store::Store;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::watch;

use crate::body;

/// What the header shows next to the folder name: empty when idle.
pub type Status = Arc<Mutex<String>>;
/// Plain-text bodies by message id, or why one could not be loaded.
/// Result of the last send: `None` while it runs or before any.
pub type Outbox = Arc<Mutex<Option<Result<(), String>>>>;
pub type Bodies = Arc<Mutex<HashMap<String, Result<String, String>>>>;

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
    /// Send a new message; the answer lands in the `Outbox`.
    Send(NewMail),
    /// Move the message; the cache drops it once the server has.
    Move(String, Target),
}

const POLL: Duration = Duration::from_secs(60);

fn say(status: &Status, text: impl Into<String>) {
    if let Ok(mut status) = status.lock() {
        *status = text.into();
    }
}

/// Starts the sync thread. The open folder is read again every minute.
pub fn spawn(
    endpoint: String,
    store: Arc<Store>,
    status: Status,
    bodies: Bodies,
    outbox: Outbox,
) -> UnboundedSender<Request> {
    let (wanted, requests) = unbounded_channel::<Request>();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("sync runtime");
        runtime.block_on(async move {
            say(&status, "Connecting…");
            let session = match Session::connect_with(&endpoint, SessionConfig::for_outlook()).await
            {
                Ok(session) => session,
                Err(error) => return say(&status, format!("Cannot connect: {error}")),
            };
            let mail = OutlookMail::new(session);
            let (folder_tx, folder_rx) = watch::channel(None::<String>);
            // Same task, so a long folder sync never holds up a body.
            tokio::join!(
                sync_loop(&mail, &store, &status, folder_rx),
                serve(
                    &mail, &store, &status, &bodies, &outbox, requests, folder_tx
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
    outbox: &Outbox,
    mut requests: UnboundedReceiver<Request>,
    folder: watch::Sender<Option<String>>,
) {
    while let Some(first) = requests.recv().await {
        // Several clicks in a row: only the last folder and the last body matter.
        let (mut wanted_folder, mut wanted_body) = (None, None);
        let (mut reads, mut moves, mut sends) = (Vec::new(), Vec::new(), Vec::new());
        let queued = std::iter::from_fn(|| requests.try_recv().ok());
        for request in std::iter::once(first).chain(queued) {
            match request {
                Request::Folder(id) => wanted_folder = Some(id),
                Request::Body(id) => wanted_body = Some(id),
                Request::Read(id, read) => reads.push((id, read)),
                Request::Move(id, target) => moves.push((id, target)),
                Request::Send(draft) => sends.push(draft),
            }
        }
        for (id, read) in reads {
            if let Err(error) = mail.mark_read(&id, read).await {
                let _ = store.set_mail_read(&id, !read);
                say(status, format!("Could not change the read flag: {error}"));
            }
        }
        for draft in sends {
            let result = mail.send(&draft).await.map_err(|error| error.to_string());
            if let Ok(mut outbox) = outbox.lock() {
                *outbox = Some(result);
            }
        }
        for (id, target) in moves {
            match mail.move_to(&id, target.well_known()).await {
                Ok(()) => {
                    let _ = store.remove_mail(&id);
                }
                Err(error) => say(status, format!("Could not move the message: {error}")),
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
            Ok(message) => Ok(message
                .body
                .map(|body| body::to_text(&body.content_type, &body.content))
                .unwrap_or_default()),
            Err(error) => Err(error.to_string()),
        };
        if let Ok(mut bodies) = bodies.lock() {
            bodies.insert(id, outcome);
        }
    }
}
