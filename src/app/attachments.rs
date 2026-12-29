//! Attaching files to the prompt, and showing the ones that were sent.

use std::path::Path;

use super::*;
use crate::{
    attach::{self, Body, Draft},
    images::MAX_ATTACHED,
    store::{Attachment, AttachmentContent, attachment_path},
};

const FILE_HEIGHT: Pixels = px(40.);
const SENT_IMAGE_SIZE: Pixels = px(140.);

impl ChatApp {
    /// Whether the selected model has any use for attachments.
    fn takes_attachments(&self) -> bool {
        self.image_model()
            .is_none_or(|model| model.supports_editing)
    }

    /// Whether a chat model can be shown images.
    pub(super) fn can_see(&self, model: &str) -> bool {
        let mut models = self.model_list.iter();
        models.any(|info| info.name == model && info.can_see())
    }

    /// Why the selected model can't be sent what is attached.
    pub(super) fn attachment_problem(&self) -> Option<String> {
        if self.drafts.is_empty() {
            return None;
        }
        if let Some(model) = self.image_model() {
            return if !model.supports_editing {
                Some(format!("{} can’t work from attachments.", model.name))
            } else if !self.drafts.iter().all(Draft::is_image) {
                Some(format!("{} can only work from images.", model.name))
            } else if self.drafts.len() > MAX_ATTACHED {
                Some(format!(
                    "{} takes up to {MAX_ATTACHED} images at a time.",
                    model.name
                ))
            } else {
                None
            };
        }
        let model = self.selected.as_ref()?;
        if self.can_see(model) || !self.drafts.iter().any(Draft::is_image) {
            return None;
        }
        Some(format!(
            "{} can’t see images. Remove them, or pick a model that can.",
            display_name(model)
        ))
    }

    /// Ask for files to attach.
    fn pick_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            this.update_in(cx, |this, window, cx| {
                match answer {
                    Ok(Ok(Some(paths))) => this.attach_files(paths, cx),
                    Ok(Err(err)) => this.attach_error = Some(format!("{err:#}").into()),
                    _ => {}
                }
                this.input.update(cx, |input, cx| input.focus(window, cx));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Read files on another thread, and add those that can be read.
    pub(super) fn attach_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.attach_error = None;
        let (tx, rx) = oneshot::channel();
        std::thread::spawn(move || {
            let files: Vec<_> = paths.iter().map(|path| attach::read(path)).collect();
            tx.send(files).ok();
        });
        self.attaching = Some(cx.spawn(async move |this, cx| {
            let files = rx.await;
            this.update(cx, |this, cx| {
                this.attaching = None;
                let mut errors = Vec::new();
                match files {
                    Ok(files) => {
                        for file in files {
                            match file {
                                Ok(draft) => this.drafts.push(draft),
                                Err(err) => errors.push(format!("{err:#}.")),
                            }
                        }
                    }
                    Err(_) => errors.push("The files can’t be read.".into()),
                }
                if !errors.is_empty() {
                    this.attach_error = Some(errors.join("\n").into());
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// The button below the prompt.
    pub(super) fn render_attach_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        let tooltip = match self.image_model() {
            Some(_) => "Attach images to work from",
            None => "Attach files or images: PDFs, text, code or pictures",
        };
        self.takes_attachments().then(|| {
            icon_button("attach", LucideIcon::Plus, cx)
                .with_size(px(26.))
                .tooltip(tooltip)
                .disabled(self.attaching.is_some())
                .on_click(cx.listener(|this, _, window, cx| this.pick_files(window, cx)))
        })
    }

    /// What is attached to the prompt, and what is wrong with it.
    pub(super) fn render_drafts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let is_reading = self.attaching.is_some();
        let problem = self.attachment_problem().map(SharedString::from);
        let notes: Vec<_> = [self.attach_error.clone(), problem]
            .into_iter()
            .flatten()
            .collect();
        if self.drafts.is_empty() && notes.is_empty() && !is_reading {
            return None;
        }
        let files = self.drafts.iter().enumerate().map(|(ix, draft)| {
            let remove = icon_button(("remove-attachment", ix), LucideIcon::X, cx)
                .size(px(24.))
                .tooltip("Remove")
                .on_click(cx.listener(move |this, _, window, cx| {
                    if ix < this.drafts.len() {
                        this.drafts.remove(ix);
                    }
                    this.attach_error = None;
                    this.input.update(cx, |input, cx| input.focus(window, cx));
                    cx.notify();
                }));
            let preview = match &draft.body {
                Body::Image(image) => Some(img(image.clone())),
                Body::Text(_) => None,
            };
            file_chip(("attachment", ix).into(), &draft.name, preview, cx)
                .bg(cx.theme().background)
                .pr(px(8.))
                .child(remove)
        });
        Some(
            v_flex()
                .id("attachments")
                .test_support()
                .gap(px(8.))
                .when(!self.drafts.is_empty() || is_reading, |this| {
                    this.child(
                        h_flex()
                            .id("attached-files")
                            // Many files scroll, rather than push the prompt away.
                            .max_h(px(96.))
                            .overflow_y_scroll()
                            .flex_wrap()
                            .gap(px(8.))
                            .children(files)
                            .when(is_reading, |this| {
                                this.child(
                                    h_flex()
                                        .h(FILE_HEIGHT)
                                        .px(px(8.))
                                        .gap(px(8.))
                                        .items_center()
                                        .text_size(px(13.))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(Spinner::new().small())
                                        .child("Reading…"),
                                )
                            }),
                    )
                })
                .children(notes.into_iter().map(|note| {
                    h_flex()
                        .gap(px(8.))
                        .px(px(6.))
                        .items_start()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .size(px(15.))
                                .mt(px(2.))
                                .text_color(cx.theme().danger),
                        )
                        .child(div().flex_1().min_w_0().child(note))
                }))
                .into_any_element(),
        )
    }

    /// The files that were sent with a message.
    pub(super) fn render_sent(
        &self,
        id: &SharedString,
        files: &[Attachment],
        cx: &App,
    ) -> Option<impl IntoElement + use<>> {
        let dir = self.store.attachments_dir();
        let files: Vec<_> = files
            .iter()
            .enumerate()
            .map(|(ix, file)| {
                let id = SharedString::from(format!("sent-{id}-{ix}"));
                match &file.content {
                    AttachmentContent::Image(image) => {
                        sent_image(id, &file.name, &attachment_path(&dir, image), cx)
                    }
                    AttachmentContent::Text(_) => file_chip(id.into(), &file.name, None, cx)
                        .bg(BUBBLE.bg(cx))
                        .pr(px(14.))
                        .into_any_element(),
                }
            })
            .collect();
        (!files.is_empty()).then(|| {
            h_flex()
                .max_w(relative(0.8))
                .flex_wrap()
                .items_end()
                .justify_end()
                .gap(px(8.))
                .children(files)
        })
    }
}

fn sent_image(id: SharedString, name: &str, path: &Path, cx: &App) -> AnyElement {
    let (muted, muted_foreground) = (cx.theme().muted, cx.theme().muted_foreground);
    let name = SharedString::from(name.to_string());
    let (label, open) = (name.clone(), path.to_path_buf());
    img(path.to_path_buf())
        .object_fit(ObjectFit::Cover)
        .with_fallback(move || {
            h_flex()
                .size_full()
                .p(px(10.))
                .items_center()
                .justify_center()
                .text_center()
                .rounded(px(18.))
                .bg(muted)
                .text_size(LABEL_SIZE)
                .text_color(muted_foreground)
                .child("No longer on disk")
                .into_any_element()
        })
        .id(id)
        .test_support()
        .role(gpui_kit::Role::Button)
        .aria_label(label)
        .flex_shrink_0()
        .size(SENT_IMAGE_SIZE)
        .rounded(px(18.))
        .cursor_pointer()
        .tooltip(move |window, cx| Tooltip::new(name.clone()).build(window, cx))
        .on_click(move |_, _, cx| cx.open_with_system(&open))
        .into_any_element()
}

/// A file's name, after a small copy of it or an icon.
fn file_chip(
    id: ElementId,
    name: &str,
    preview: Option<Img>,
    cx: &App,
) -> impl ParentElement + Styled + IntoElement + use<> {
    h_flex()
        .id(id)
        .test_support()
        .flex_shrink_0()
        .h(FILE_HEIGHT)
        .max_w(px(240.))
        .pl(px(6.))
        .gap(px(8.))
        .items_center()
        .rounded(px(14.))
        .text_size(px(13.))
        .text_color(cx.theme().foreground)
        .child(match preview {
            Some(image) => image
                .flex_shrink_0()
                .size(px(28.))
                .object_fit(ObjectFit::Cover)
                .rounded(px(8.))
                .into_any_element(),
            None => h_flex()
                .flex_shrink_0()
                .size(px(24.))
                .items_center()
                .justify_center()
                .child(
                    Icon::new(LucideIcon::FileText)
                        .size(px(17.))
                        .text_color(cx.theme().muted_foreground),
                )
                .into_any_element(),
        })
        .child(div().min_w_0().truncate().child(name.to_string()))
}
