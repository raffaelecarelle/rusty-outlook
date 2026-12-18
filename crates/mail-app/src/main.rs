//! Rusty Outlook: a native Outlook mail client. It starts a browser of its own and asks for the
//! Outlook sign-in once; `--endpoint URL` uses a browser the user started, `--demo` runs on
//! synthetic data.

mod attachment;
mod body;
mod calendar;
mod compose;
mod demo;
mod images;
mod layout;
mod login;
mod notify;
mod people;
mod prepare;
mod marks;
mod renders;
mod settings;
mod sync;
mod view;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_base::theme;
use gpui_kit::*;
use graph::OutlookMail;
use session::{Session, SessionConfig};
use store::Store;

use view::MailView;

const APP_ID: &str = "rusty-outlook";

fn window_options(cx: &App) -> WindowOptions {
    let mut options = gpui_kit::component::TitleBar::window_options();
    if let Some(titlebar) = options.titlebar.as_mut() {
        titlebar.title = Some("Rusty Outlook".into());
    }
    // The frame is drawn by the app; KWin would otherwise stack its own title bar on ours.
    #[cfg(target_os = "linux")]
    {
        options.window_decorations = Some(WindowDecorations::Client);
    }
    options.window_bounds = Some(WindowBounds::Windowed(Bounds::centered(
        None,
        size(px(1280.), px(800.)),
        cx,
    )));
    options.window_min_size = Some(size(px(860.), px(480.)));
    options.app_id = Some(APP_ID.into());
    options
}

/// The value after `--name` on the command line.
fn option(name: &str) -> Option<String> {
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        if argument == name {
            return arguments.next();
        }
    }
    None
}

fn flag(name: &str) -> bool {
    std::env::args().skip(1).any(|argument| argument == name)
}

/// File name of an account's cache. The address comes from the server, so anything outside
/// letters, digits and `@ . - _` becomes `_`, and no name starts with a dot.
fn cache_file_name(address: &str) -> Option<String> {
    let name: String = address
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'a'..='z' | '0'..='9' | '@' | '.' | '-' | '_' => c,
            _ => '_',
        })
        .take(100)
        .collect();
    let name = name.trim_start_matches('.');
    (!name.is_empty()).then(|| format!("{name}.mail.db"))
}

/// Where the mailbox of `address` is kept between runs.
fn default_cache_path(address: &str) -> Option<PathBuf> {
    let dirs = directories::ProjectDirs::from("", "", APP_ID)?;
    Some(dirs.data_dir().join(cache_file_name(address)?))
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| error.to_string())
}

/// Reads the mailbox of the Outlook tab of the browser on `endpoint`, which the user started and
/// signed in. The runtime must outlive the session, so it is returned with it.
fn connect(endpoint: &str) -> Result<(tokio::runtime::Runtime, OutlookMail, String), String> {
    let runtime = runtime()?;
    let (mail, address) = runtime.block_on(async {
        let session = Session::connect_with(endpoint, SessionConfig::for_outlook())
            .await
            .map_err(|error| error.to_string())?;
        let mail = OutlookMail::new(session);
        let address = mail.my_address().await.map_err(|error| error.to_string())?;
        Ok::<_, String>((mail, address))
    })?;
    Ok((runtime, mail, address))
}

/// Opens the cache of `address` and starts the sync thread of the mailbox.
fn start_sync(
    (runtime, mail, address): (tokio::runtime::Runtime, OutlookMail, String),
    shared: &Shared,
) -> (
    Arc<Store>,
    tokio::sync::mpsc::UnboundedSender<sync::Request>,
) {
    let store = Arc::new(open_store(&address));
    let wanted = sync::spawn(
        runtime,
        mail,
        store.clone(),
        shared.status.clone(),
        shared.bodies.clone(),
        shared.attachments.clone(),
        shared.outbox.clone(),
        shared.found.clone(),
        shared.opened.clone(),
        shared.calendar.clone(),
    );
    (store, wanted)
}

/// What the window and the sync thread share.
#[derive(Clone)]
struct Shared {
    status: sync::Status,
    bodies: sync::Bodies,
    attachments: sync::Attachments,
    outbox: sync::Outbox,
    found: sync::Found,
    opened: sync::Opened,
    calendar: sync::Calendar,
}

/// Starts a browser of the app's own and signs in through it (see `login`) on a thread of its
/// own, so the window can open at once and say what is going on. The browser goes into `slot`
/// before anything else, so closing the window during the sign-in still closes it.
fn connect_managed(
    pending: view::Pending,
    slot: Arc<Mutex<Option<browser::Browser>>>,
    shared: Shared,
) {
    // The screen's "Try again" runs this whole function once more.
    let retry: Arc<dyn Fn() + Send + Sync> = {
        let (pending, slot, shared) = (pending.clone(), slot.clone(), shared.clone());
        Arc::new(move || connect_managed(pending.clone(), slot.clone(), shared.clone()))
    };
    if let Ok(mut state) = pending.lock() {
        state.retry = Some(retry);
    }
    std::thread::spawn(move || {
        let say = |message: &str| {
            if let Ok(mut state) = pending.lock() {
                state.message = message.to_owned();
            }
        };
        let outcome = (|| {
            let runtime = runtime()?;
            // A browser left by an attempt that failed is closed before the next one starts.
            let old = slot.lock().map_err(|error| error.to_string())?.take();
            if let Some(old) = old {
                let _ = runtime.block_on(old.stop());
            }
            let browser = login::browser()?;
            *slot.lock().map_err(|error| error.to_string())? = Some(browser.clone());
            let (mail, address) = runtime.block_on(login::sign_in(&browser, say))?;
            Ok::<_, String>(start_sync((runtime, mail, address), &shared))
        })();
        if let Ok(mut state) = pending.lock() {
            state.done = Some(outcome);
        }
    });
}

/// The cache of the mailbox: its file, or memory for `--no-cache`, for `--demo` data and when
/// the file cannot be opened.
fn open_store(address: &str) -> Store {
    if !flag("--no-cache") {
        let path = option("--cache")
            .map(PathBuf::from)
            .or_else(|| default_cache_path(address));
        if let Some(path) = path {
            match Store::open(&path) {
                Ok(store) => return store,
                Err(error) => eprintln!("cache {} unusable, using memory: {error}", path.display()),
            }
        }
    }
    Store::open_in_memory().expect("in-memory cache")
}

/// By default the app starts a headless browser with a profile of its own and, when that profile
/// has no Outlook sign-in, opens a window for it (`login`). `--endpoint URL` reads the Outlook
/// web tab of a browser the user started on that debug port instead; `--demo` shows synthetic
/// data. The mailbox is kept in a file of the user's
/// data folder, one per account, so a later start resumes the sync; `--cache FILE` picks the
/// file and `--no-cache` keeps it in memory.
fn main() {
    let status = Arc::new(Mutex::new(String::new()));
    let bodies = Arc::new(Mutex::new(HashMap::new()));
    let outbox = Arc::new(Mutex::new(None));
    let attachments = Arc::new(Mutex::new(HashMap::new()));
    let found = Arc::new(Mutex::new(None));
    let opened = Arc::new(Mutex::new(None));
    let calendar = Arc::new(Mutex::new(Vec::new()));
    let shared = Shared {
        status: status.clone(),
        bodies: bodies.clone(),
        attachments: attachments.clone(),
        outbox: outbox.clone(),
        found: found.clone(),
        opened: opened.clone(),
        calendar: calendar.clone(),
    };
    // The browser the app started, closed again when the window is.
    let managed = Arc::new(Mutex::new(None));
    // Set while the app signs in through its own browser: the window waits for it.
    let mut pending = None;
    let (store, wanted) = if flag("--demo") {
        let store = Arc::new(Store::open_in_memory().expect("in-memory cache"));
        demo::fill(&store, &bodies);
        demo::attachments(&attachments);
        (store, None)
    } else if let Some(endpoint) = option("--endpoint") {
        match connect(&endpoint) {
            Ok(connected) => {
                let (store, wanted) = start_sync(connected, &shared);
                (store, Some(wanted))
            }
            Err(error) => {
                *status.lock().unwrap() = format!("Cannot connect: {error}");
                (
                    Arc::new(Store::open_in_memory().expect("in-memory cache")),
                    None,
                )
            }
        }
    } else {
        let state = Arc::new(Mutex::new(view::SignIn::default()));
        connect_managed(state.clone(), managed.clone(), shared);
        pending = Some(state);
        (
            Arc::new(Store::open_in_memory().expect("in-memory cache")),
            None,
        )
    };
    Application::with_platform(gpui_kit::platform::current_platform(false))
        .with_assets(app_base::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            theme::load_fonts(cx);
            theme::apply(cx);
            #[cfg(target_os = "linux")]
            {
                cx.set_global(gpui_kit::component::WindowCornerRadius(px(10.)));
                gpui_kit::component::preload_window_controls();
            }
            cx.set_quit_mode(QuitMode::Explicit);
            let options = window_options(cx);
            let (_, view) = gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    let view = MailView::new(
                        store,
                        wanted,
                        status,
                        bodies,
                        outbox,
                        attachments,
                        found,
                        window,
                        cx,
                    )
                    .with_opened(opened)
                    .with_calendar(calendar);
                    match pending {
                        Some(pending) => view.with_pending(pending),
                        None => view,
                    }
                })
            })
            .expect("failed to open the window");
            // The sync thread writes the cache; read it again now and then.
            let view = view.downgrade();
            cx.spawn(async move |cx| {
                for tick in 0u32.. {
                    cx.background_executor()
                        .timer(Duration::from_millis(500))
                        .await;
                    if view
                        .update(cx, |view, cx| view.tick(tick % 2 == 1, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            cx.activate(true);
        });
    let browser = managed.lock().ok().and_then(|mut slot| slot.take());
    if let Some(browser) = browser {
        // The sync thread's runtime is gone with its thread; a small one closes the browser.
        if let Ok(runtime) = runtime() {
            let _ = runtime.block_on(browser.stop());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::cache_file_name;

    #[test]
    fn the_cache_file_name_is_safe_for_any_address() {
        assert_eq!(
            cache_file_name("Ann@Example.org").as_deref(),
            Some("ann@example.org.mail.db")
        );
        assert_eq!(cache_file_name("../x/y").as_deref(), Some("_x_y.mail.db"));
        assert_eq!(cache_file_name("a b\\c").as_deref(), Some("a_b_c.mail.db"));
        assert_eq!(cache_file_name(".."), None);
        assert_eq!(cache_file_name(""), None);
        assert!(cache_file_name(&"a".repeat(500)).unwrap().len() < 120);
    }
}
