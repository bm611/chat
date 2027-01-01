mod app;
mod attach;
mod diagram;
mod images;
mod markdown;
mod math;
mod ollama;
mod providers;
mod store;
mod theme;
mod usage;
mod web;
mod widgets;

use gpui_kit::{component::TitleBar, *};

use crate::{app::ChatApp, ollama::Ollama, store::Store};

actions!(
    chat,
    [
        NewChat,
        Quit,
        SearchChats,
        ToggleSidebar,
        StopGenerating,
        OpenSettings
    ]
);

/// The key context of the main window's view.
pub const KEY_CONTEXT: &str = "Chat";

const IS_MAC: bool = cfg!(target_os = "macos");
const NEW_CHAT_KEY: &str = if IS_MAC { "cmd-n" } else { "ctrl-n" };
const QUIT_KEY: &str = if IS_MAC { "cmd-q" } else { "ctrl-q" };
const SEARCH_KEY: &str = if IS_MAC { "cmd-k" } else { "ctrl-k" };
const SIDEBAR_KEY: &str = if IS_MAC { "cmd-b" } else { "ctrl-b" };
const STOP_KEY: &str = "escape";
const SETTINGS_KEY: &str = if IS_MAC { "cmd-," } else { "ctrl-," };

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx| {
            gpui_kit::init(cx);
            theme::init(cx);

            cx.bind_keys([
                KeyBinding::new(NEW_CHAT_KEY, NewChat, Some(KEY_CONTEXT)),
                KeyBinding::new(SEARCH_KEY, SearchChats, Some(KEY_CONTEXT)),
                KeyBinding::new(SIDEBAR_KEY, ToggleSidebar, Some(KEY_CONTEXT)),
                KeyBinding::new(STOP_KEY, StopGenerating, Some(KEY_CONTEXT)),
                KeyBinding::new(SETTINGS_KEY, OpenSettings, Some(KEY_CONTEXT)),
                KeyBinding::new(QUIT_KEY, Quit, None),
            ]);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.set_menus([
                Menu::new("Chat").items([
                    MenuItem::action("Settings…", OpenSettings),
                    MenuItem::action("Search Chats", SearchChats),
                    MenuItem::action("Toggle Sidebar", ToggleSidebar),
                    MenuItem::action("Stop Generating", StopGenerating),
                    MenuItem::action("Quit Chat", Quit),
                ]),
                Menu::new("File").items([MenuItem::action("New Chat", NewChat)]),
            ]);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(1200.), px(800.)), cx)),
                window_min_size: Some(size(px(640.), px(400.))),
                titlebar: Some(TitlebarOptions {
                    traffic_light_position: Some(point(px(13.), px(13.))),
                    ..TitleBar::title_bar_options()
                }),
                ..TitleBar::window_options()
            };
            let store = Store::new(Store::default_dir());
            let settings = store.load_settings();
            let ollama = if settings.ollama_host.trim().is_empty() {
                Ollama::from_env()
            } else {
                Ollama::new(&settings.ollama_host)
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    let mut app = ChatApp::new(store, ollama, window, cx);
                    app.find_keys(cx);
                    app.find_studio();
                    app.watch_usage(cx);
                    app
                })
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
