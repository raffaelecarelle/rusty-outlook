//! Rusty Outlook: a native Outlook mail client. `--demo` runs on synthetic data.

mod body;
mod compose;
mod demo;
mod sync;
mod view;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_base::theme;
use gpui_kit::*;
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

/// `--endpoint URL` reads the mailbox of the Outlook web tab of the browser on that debug
/// port; without it the window shows demo data. `--cache FILE` keeps the mailbox in that file,
/// so a later start resumes the sync instead of downloading again; without it the cache lives
/// in memory. One file per account.
fn main() {
    let endpoint = option("--endpoint");
    let store = match (&endpoint, option("--cache")) {
        (Some(_), Some(path)) => Store::open(Path::new(&path)).expect("cache file"),
        _ => Store::open_in_memory().expect("in-memory cache"),
    };
    let store = Arc::new(store);
    let status = Arc::new(Mutex::new(String::new()));
    let bodies = Arc::new(Mutex::new(HashMap::new()));
    let outbox = Arc::new(Mutex::new(None));
    let wanted = match endpoint {
        Some(endpoint) => Some(sync::spawn(
            endpoint,
            store.clone(),
            status.clone(),
            bodies.clone(),
            outbox.clone(),
        )),
        None => {
            demo::fill(&store, &bodies);
            None
        }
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
                cx.new(|cx| MailView::new(store, wanted, status, bodies, outbox, window, cx))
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
}
