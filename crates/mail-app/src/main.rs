//! Rusty Outlook: a native Outlook mail client. `--demo` runs on synthetic data.

mod demo;
mod view;

use std::sync::Arc;

use app_base::theme;
use gpui_kit::*;
use store::Store;

use view::MailView;

const APP_ID: &str = "rusty-outlook";

fn window_options(cx: &App) -> WindowOptions {
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("Rusty Outlook".into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1100.), px(700.)),
            cx,
        ))),
        window_min_size: Some(size(px(760.), px(420.))),
        app_id: Some(APP_ID.into()),
        ..Default::default()
    }
}

fn main() {
    let store = Arc::new(Store::open_in_memory().expect("in-memory cache"));
    demo::fill(&store);
    Application::with_platform(gpui_kit::platform::current_platform(false))
        .with_assets(app_base::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            theme::load_fonts(cx);
            theme::apply(cx);
            cx.set_quit_mode(QuitMode::Explicit);
            let options = window_options(cx);
            gpui_kit::open_window(options, cx, move |_, cx| cx.new(|_| MailView::new(store)))
                .expect("failed to open the window");
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            cx.activate(true);
        });
}
