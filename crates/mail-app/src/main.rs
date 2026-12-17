//! Rusty Outlook: a native Outlook mail client. It starts a browser of its own and asks for the
//! Outlook sign-in once; `--endpoint URL` uses a browser the user started, `--demo` runs on
//! synthetic data.

mod attachment;
mod body;
mod compose;
mod demo;
mod login;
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

/// A mailbox ready to read, with the runtime that its session needs and, when the app started
/// the browser itself, that browser.
type Connected = (
    tokio::runtime::Runtime,
    OutlookMail,
    String,
    Option<browser::Browser>,
);

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| error.to_string())
}

/// Reads the mailbox of the Outlook tab of the browser on `endpoint`, which the user started and
/// signed in. The runtime must outlive the session, so it is returned with it.
fn connect(endpoint: &str) -> Result<Connected, String> {
    let runtime = runtime()?;
    let (mail, address) = runtime.block_on(async {
        let session = Session::connect_with(endpoint, SessionConfig::for_outlook())
            .await
            .map_err(|error| error.to_string())?;
        let mail = OutlookMail::new(session);
        let address = mail.my_address().await.map_err(|error| error.to_string())?;
        Ok::<_, String>((mail, address))
    })?;
    Ok((runtime, mail, address, None))
}

/// Starts a browser of the app's own and signs in through it (see `login`).
fn connect_managed() -> Result<Connected, String> {
    let runtime = runtime()?;
    let browser = login::browser()?;
    let (mail, address) =
        runtime.block_on(login::sign_in(&browser, |message| eprintln!("{message}")))?;
    Ok((runtime, mail, address, Some(browser)))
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
    // The browser the app started, closed again when the window is.
    let mut managed = None;
    let connected = if flag("--demo") {
        None
    } else if let Some(endpoint) = option("--endpoint") {
        Some(connect(&endpoint))
    } else {
        Some(connect_managed())
    };
    let (store, wanted) = match connected {
        None => {
            let store = Arc::new(Store::open_in_memory().expect("in-memory cache"));
            demo::fill(&store, &bodies);
            demo::attachments(&attachments);
            (store, None)
        }
        Some(connected) => match connected {
            Ok((runtime, mail, address, browser)) => {
                managed = browser;
                let store = Arc::new(open_store(&address));
                let wanted = sync::spawn(
                    runtime,
                    mail,
                    store.clone(),
                    status.clone(),
                    bodies.clone(),
                    attachments.clone(),
                    outbox.clone(),
                    found.clone(),
                    opened.clone(),
                );
                (store, Some(wanted))
            }
            Err(error) => {
                *status.lock().unwrap() = format!("Cannot connect: {error}");
                (
                    Arc::new(Store::open_in_memory().expect("in-memory cache")),
                    None,
                )
            }
        },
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
                    MailView::new(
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
    if let Some(browser) = managed {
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
