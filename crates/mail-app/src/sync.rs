//! Background sync of the signed-in Outlook mailbox into the shared cache.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use graph::OutlookMail;
use session::{Session, SessionConfig};
use store::Store;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

/// What the header shows next to the folder name: empty when idle.
pub type Status = Arc<Mutex<String>>;

const POLL: Duration = Duration::from_secs(60);

fn say(status: &Status, text: impl Into<String>) {
    if let Ok(mut status) = status.lock() {
        *status = text.into();
    }
}

/// Starts the sync thread. Send a folder id to sync that folder next; the open folder is
/// read again every minute.
pub fn spawn(endpoint: String, store: Arc<Store>, status: Status) -> UnboundedSender<String> {
    let (wanted, mut requests) = unbounded_channel::<String>();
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
            let mut current: Option<String> = None;
            loop {
                say(&status, "Syncing…");
                let outcome = async {
                    mail_sync::sync_folders(&mail, &store).await?;
                    if current.is_none() {
                        current = store
                            .mail_folders()?
                            .first()
                            .map(|folder| folder.id.clone());
                    }
                    if let Some(id) = &current {
                        mail_sync::sync_folder(&mail, &store, id).await?;
                    }
                    Ok::<_, mail_sync::Error>(())
                }
                .await;
                say(
                    &status,
                    match outcome {
                        Ok(()) => String::new(),
                        Err(error) => format!("Sync failed: {error}"),
                    },
                );
                match tokio::time::timeout(POLL, requests.recv()).await {
                    Ok(Some(id)) => {
                        // Several clicks while syncing: the last one wins.
                        let mut last = id;
                        while let Ok(next) = requests.try_recv() {
                            last = next;
                        }
                        current = Some(last);
                    }
                    Ok(None) => return,
                    Err(_) => {}
                }
            }
        });
    });
    wanted
}
