//! The library: every picture from every chat, the newest first.

use gpui_kit::component::tooltip::Tooltip;

use super::*;
use crate::store::make_thumbnail;

const TILE_WIDTH: Pixels = px(170.);
const TILE_GAP: Pixels = px(12.);
const LIBRARY_PADDING: Pixels = px(28.);

/// A picture, and where it was made.
pub(super) struct LibraryItem {
    chat: String,
    message: usize,
    picture: Picture,
    prompt: SharedString,
    made: std::time::SystemTime,
}

impl ChatApp {
    pub(super) fn toggle_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == Page::Library {
            self.page = Page::Chat;
            self.input.update(cx, |input, cx| input.focus(window, cx));
        } else {
            self.page = Page::Library;
            self.refresh_library(cx);
        }
        cx.notify();
    }

    /// Bring the library in line with the chats, if it is on screen.
    pub(super) fn refresh_library(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Library {
            return;
        }
        let mut items = Vec::new();
        for chat in &self.chats {
            let mut prompt = "";
            for (message, data) in chat.data.messages.iter().enumerate() {
                let Some(picture) = &data.picture else {
                    prompt = &data.content;
                    continue;
                };
                // One that was deleted by hand has nothing to show.
                let path = self.store.picture_path(picture);
                let Ok(made) = path.metadata().and_then(|file| file.modified()) else {
                    continue;
                };
                items.push(LibraryItem {
                    chat: chat.data.id.clone(),
                    message,
                    picture: picture.clone(),
                    prompt: prompt.to_string().into(),
                    made,
                });
            }
        }
        items.sort_by_key(|item| std::cmp::Reverse(item.made));

        // Whole pictures would take up megabytes of memory each.
        let mut missing = Vec::new();
        for LibraryItem { picture, .. } in &items {
            let thumbnail = self.store.thumbnail_path(picture);
            if self.thumbnails.contains(&picture.file) {
                continue;
            } else if thumbnail.is_file() {
                self.thumbnails.insert(picture.file.clone());
            } else {
                let path = self.store.picture_path(picture);
                missing.push((picture.file.clone(), path, thumbnail));
            }
        }
        self.library = items;
        if missing.is_empty() {
            return;
        }
        let (tx, mut rx) = mpsc::unbounded();
        std::thread::spawn(move || {
            for (file, path, thumbnail) in missing {
                match make_thumbnail(&path, &thumbnail) {
                    Ok(()) if tx.unbounded_send(file).is_err() => break,
                    Ok(()) => {}
                    Err(err) => eprintln!("could not shrink {}: {err:#}", path.display()),
                }
            }
        });
        self.thumbnails_request = Some(cx.spawn(async move |this, cx| {
            while let Some(file) = rx.next().await {
                let updated = this.update(cx, |this, cx| {
                    this.thumbnails.insert(file);
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        }));
    }

    pub(super) fn render_library(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let sidebar = if self.sidebar_open {
            SIDEBAR_WIDTH
        } else {
            px(0.)
        };
        let width = window.viewport_size().width - sidebar - LIBRARY_PADDING * 2.;
        let columns = ((width + TILE_GAP) / (TILE_WIDTH + TILE_GAP)).max(1.) as u16;
        let count = match self.library.len() {
            1 => "1 image".to_string(),
            n => format!("{n} images"),
        };
        let folder = self.store.pictures_dir();
        let tiles: Vec<AnyElement> = self
            .library
            .iter()
            .map(|item| self.render_tile(item, cx))
            .collect();
        v_flex()
            .id("library")
            .test_support()
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .flex_shrink_0()
                    .px(LIBRARY_PADDING)
                    .pt(px(20.))
                    .pb(px(16.))
                    .items_center()
                    .justify_between()
                    .child(
                        v_flex()
                            .child(
                                div()
                                    .font_family(DISPLAY_FONT)
                                    .text_size(px(28.))
                                    .line_height(px(36.))
                                    .child("Library"),
                            )
                            .child(div().text_color(muted).child(count)),
                    )
                    .when(!tiles.is_empty(), |this| {
                        this.child(
                            chip(
                                "show-library",
                                LucideIcon::Folder,
                                if cfg!(target_os = "macos") {
                                    "Show in Finder"
                                } else {
                                    "Show folder"
                                },
                                false,
                                cx,
                            )
                            .on_click(move |_, _, cx| cx.reveal_path(&folder)),
                        )
                    }),
            )
            .child(if tiles.is_empty() {
                v_flex()
                    .flex_1()
                    .pb(px(80.))
                    .gap(px(10.))
                    .items_center()
                    .justify_center()
                    .text_color(muted)
                    .child(Icon::new(LucideIcon::Images).size(px(28.)))
                    .child("Images you create appear here.")
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .child(
                        v_flex()
                            .size_full()
                            .px(LIBRARY_PADDING)
                            .pb(LIBRARY_PADDING)
                            // Lets go of the images when the page is left.
                            .image_cache(retain_all("library-images"))
                            .child(
                                div()
                                    .grid()
                                    .grid_cols(columns)
                                    .gap(TILE_GAP)
                                    .children(tiles),
                            )
                            .overflow_y_scrollbar(),
                    )
                    .into_any_element()
            })
    }

    fn render_tile(&self, item: &LibraryItem, cx: &mut Context<Self>) -> AnyElement {
        let is_ready = self.thumbnails.contains(&item.picture.file);
        let (chat, message) = (item.chat.clone(), item.message);
        let prompt = item.prompt.clone();
        div()
            .id(SharedString::from(format!("tile-{}", item.picture.file)))
            .test_support()
            .tab_index(0)
            .role(gpui_kit::Role::Button)
            .aria_label(prompt.clone())
            .w_full()
            .aspect_ratio(1.)
            .rounded(px(16.))
            .bg(cx.theme().muted)
            .cursor_pointer()
            .hover(|this| this.opacity(0.88))
            .tooltip(move |window, cx| {
                let prompt = prompt.clone();
                Tooltip::element(move |_, _| div().max_w(px(320.)).child(prompt.clone()))
                    .build(window, cx)
            })
            .when(is_ready, |this| {
                this.child(
                    img(self.store.thumbnail_path(&item.picture))
                        .size_full()
                        .object_fit(ObjectFit::Cover)
                        .rounded(px(16.)),
                )
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_chat(Some(chat.clone()), window, cx);
                this.scroller
                    .update(cx, |s, cx| s.scroll_to_item(message, cx));
            }))
            .into_any_element()
    }
}
