//! Keeping the prompt just sent at the top of the chat, with room under it for
//! the reply.
//!
//! The room is a minimum height on the last row. It is worked out from what
//! was measured, and from more than enough while something hasn't been: a list
//! with too little under its top row moves up to fill itself, and stays there.

use std::{cell::RefCell, time::Instant};

use gpui_kit::component::message_scroller::MessageScroller;

use super::*;

/// The space above the list's first row and under its last one.
const LIST_TOP: Pixels = px(28.);
const LIST_BOTTOM: Pixels = px(16.);
/// The space the scroller puts under every row but the last. It goes by the
/// size of the theme's text.
const ROW_GAP: Rems = rems(2.);
/// The space above a prompt that follows a reply. It sets the turns apart, and
/// is what shows above a prompt at the top of the view.
const TURN_GAP: Pixels = px(16.);
/// How far short of the list's end the prompt is left. Within a pixel of the
/// end, the list takes up following again and would carry the prompt away.
const SLACK: Pixels = px(4.);
/// How long a new prompt takes to glide up.
const GLIDE: Duration = Duration::from_millis(300);

/// The prompt that is kept at the top.
pub(super) struct Pin {
    /// The row of the prompt.
    row: usize,
    /// How far into that row the view starts: nothing, unless the prompt is so
    /// tall that it would leave no room to see the reply.
    offset: Pixels,
    glide: Option<Glide>,
    /// Whether the button to the latest reply was last drawn.
    jump: bool,
}

struct Glide {
    distance: Pixels,
    /// Set by the first frame, so that a slow one doesn't skip the glide.
    started: Option<Instant>,
    /// Where the glide last put the list. Anywhere else, the user has scrolled.
    at: ListOffset,
}

/// What was last drawn of the list.
#[derive(Default)]
pub(super) struct Measured {
    viewport: Size<Pixels>,
    /// [`ROW_GAP`] as drawn.
    gap: Pixels,
    /// The height of what each row holds, without the room reserved in it.
    rows: HashMap<usize, Pixels>,
}

pub(super) type Measurements = Rc<RefCell<Measured>>;

impl Measured {
    /// The height of a row that has another one under it.
    fn row(&self, ix: usize) -> Option<Pixels> {
        let inset = if ix == 0 { LIST_TOP } else { px(0.) };
        Some(inset + *self.rows.get(&ix)? + self.gap)
    }
}

fn same_place(a: ListOffset, b: ListOffset) -> bool {
    a.item_ix == b.item_ix && (a.offset_in_item - b.offset_in_item).abs() < px(0.5)
}

impl ChatApp {
    /// Bring the prompt just sent in the chat `id` to the top of the view.
    pub(super) fn pin_prompt(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.current.as_deref() != Some(id) {
            return;
        }
        let Some(row) = self.current_chat().and_then(|chat| {
            let messages = &chat.data.messages;
            messages.iter().rposition(|m| m.role == Role::User)
        }) else {
            return;
        };
        // What was measured at these rows belongs to messages now gone.
        self.measured.borrow_mut().rows.retain(|ix, _| *ix < row);
        let scroller = self.scroller.read(cx);
        let distance = if cx.reduce_motion() {
            px(0.)
        } else {
            self.distance_to(row, scroller.is_following_tail(), scroller)
        };
        let at = self.before(row, px(0.), distance);
        self.pin = Some(Pin {
            row,
            offset: px(0.),
            glide: (distance > px(0.)).then_some(Glide {
                distance,
                started: None,
                at,
            }),
            jump: false,
        });
        self.scroller.update(cx, |s, cx| s.scroll_to_offset(at, cx));
    }

    /// Give up the reserved room, as when another chat is opened.
    pub(super) fn unpin(&mut self) {
        self.pin = None;
        self.measured.borrow_mut().rows.clear();
    }

    /// How far the list has to move for `row` to reach the top. No more than
    /// one view, and nothing if that isn't known, which is then a jump.
    fn distance_to(&self, row: usize, at_end: bool, scroller: &MessageScrollerState) -> Pixels {
        let measured = self.measured.borrow();
        let view = measured.viewport.height;
        if at_end {
            // The end of the chat is about a view above where the new row
            // starts. Only rows near it have been drawn, and no more is needed.
            let mut distance = px(0.);
            for height in (0..row).rev().map_while(|ix| measured.row(ix)) {
                distance += height;
                if distance >= view {
                    break;
                }
            }
            return distance.min(view);
        }
        let top = scroller.logical_scroll_top();
        let between = (top.item_ix..row).map(|ix| measured.row(ix));
        between.sum::<Option<Pixels>>().map_or(px(0.), |between| {
            (between - top.offset_in_item).min(view).max(px(0.))
        })
    }

    /// The place in the list `distance` above `offset` into `row`.
    fn before(&self, row: usize, offset: Pixels, distance: Pixels) -> ListOffset {
        let measured = self.measured.borrow();
        let mut place = ListOffset {
            item_ix: row,
            offset_in_item: offset - distance,
        };
        while place.offset_in_item < px(0.) {
            let above = place.item_ix.checked_sub(1);
            let Some((ix, height)) = above.and_then(|ix| Some((ix, measured.row(ix)?))) else {
                place.offset_in_item = px(0.);
                break;
            };
            place.item_ix = ix;
            place.offset_in_item += height;
        }
        place
    }

    /// Move a glide along with every frame, until it ends or the user scrolls.
    ///
    /// Frames and not a timer, for the reason `watch_replies` gives.
    pub(super) fn run_glide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let gliding = self.pin.as_ref().is_some_and(|pin| pin.glide.is_some());
        if self.watching_glide || !gliding {
            return;
        }
        self.watching_glide = true;
        cx.on_next_frame(window, |this, window, cx| {
            this.watching_glide = false;
            this.step_glide(cx);
            this.run_glide(window, cx);
        });
    }

    fn step_glide(&mut self, cx: &mut Context<Self>) {
        let Some(pin) = &mut self.pin else { return };
        let (row, offset) = (pin.row, pin.offset);
        let Some(mut glide) = pin.glide.take() else {
            return;
        };
        cx.notify();
        let top = self.scroller.read(cx).logical_scroll_top();
        if !same_place(top, glide.at) {
            return;
        }
        let started = *glide.started.get_or_insert_with(Instant::now);
        let time = (started.elapsed().as_secs_f32() / GLIDE.as_secs_f32()).min(1.);
        // Ease out: quick to leave, slow to arrive.
        let left = (1. - time).powi(3);
        glide.at = self.before(row, offset, glide.distance * left);
        self.scroller
            .update(cx, |s, cx| s.scroll_to_offset(glide.at, cx));
        if let Some(pin) = &mut self.pin {
            pin.glide = (time < 1.).then_some(glide);
        }
    }

    /// Take in new heights of the view or of the prompt's row.
    fn settle_pin(&mut self, cx: &mut Context<Self>) {
        let Some(pin) = &mut self.pin else { return };
        let count = self.scroller.read(cx).item_count();
        let measured = self.measured.borrow();
        if let Some(height) = measured.row(pin.row) {
            // Leave at least half of the view for the reply.
            let offset = (height - measured.viewport.height * 0.5).max(px(0.));
            let top = self.scroller.read(cx).logical_scroll_top();
            let held = pin.glide.is_none()
                && same_place(
                    top,
                    ListOffset {
                        item_ix: pin.row,
                        offset_in_item: pin.offset,
                    },
                );
            if held && offset != pin.offset {
                let place = ListOffset {
                    item_ix: pin.row,
                    offset_in_item: offset,
                };
                self.scroller
                    .update(cx, |s, cx| s.scroll_to_offset(place, cx));
            }
            pin.offset = offset;
        }
        self.scroller.update(cx, |s, cx| {
            s.remeasure_items(count.saturating_sub(1)..count, cx)
        });
        cx.notify();
    }

    /// The least height of the last row, for the prompt to be able to stay at
    /// the top.
    fn reserved(&self, ix: usize, count: usize) -> Option<Pixels> {
        let pin = self.pin.as_ref().filter(|_| ix + 1 == count)?;
        if pin.row > ix {
            return None;
        }
        let measured = self.measured.borrow();
        // What shows of the rows from the prompt to this one.
        let above: Pixels = (pin.row..ix).filter_map(|ix| measured.row(ix)).sum();
        let inset = if ix == 0 { LIST_TOP } else { px(0.) };
        let room = measured.viewport.height + pin.offset - above - inset - LIST_BOTTOM + SLACK;
        Some(room.max(px(0.)))
    }

    /// Keep the list from following a reply that still fits in its room. A nudge
    /// down is enough to reach the end then, which isn't a wish to follow, and
    /// the prompt would be carried away once the reply outgrows the room.
    pub(super) fn hold_pin(&mut self, cx: &mut Context<Self>) {
        let Some(pin) = self.pin.as_ref().filter(|pin| pin.glide.is_none()) else {
            return;
        };
        let scroller = self.scroller.read(cx);
        let count = scroller.item_count();
        let Some(last) = count.checked_sub(1) else {
            return;
        };
        let content = self.measured.borrow().rows.get(&last).copied();
        let room = self.reserved(last, count);
        let fits = content
            .zip(room)
            .is_some_and(|(content, room)| content < room);
        if fits && scroller.is_following_tail() {
            let place = ListOffset {
                item_ix: pin.row,
                offset_in_item: pin.offset,
            };
            self.scroller
                .update(cx, |s, cx| s.scroll_to_offset(place, cx));
        }
    }

    /// Whether some of the reply is below the view. The room reserved under it
    /// is not worth jumping to.
    fn unseen_reply(&self, cx: &App) -> bool {
        let Some(pin) = &self.pin else { return true };
        let scroller = self.scroller.read(cx);
        let top = scroller.logical_scroll_top();
        if pin.glide.is_some() {
            return false;
        }
        let Some(last) = scroller.item_count().checked_sub(1) else {
            return false;
        };
        let measured = self.measured.borrow();
        let Some(&content) = measured.rows.get(&last) else {
            return false;
        };
        // The height of the rows from `from` up to `to`, if all are known.
        let between = |from: usize, to: usize| {
            let heights = (from..to).map(|ix| measured.row(ix));
            heights.sum::<Option<Pixels>>()
        };
        // Both of these are counted from the top of the prompt's row.
        let view_top = if top.item_ix < pin.row {
            between(top.item_ix, pin.row).map(|height| -height)
        } else {
            between(pin.row, top.item_ix)
        };
        let (Some(view_top), Some(above)) = (view_top, between(pin.row, last)) else {
            return true;
        };
        let inset = if last == 0 { LIST_TOP } else { px(0.) };
        let seen = view_top + top.offset_in_item + measured.viewport.height;
        above + inset + content > seen + px(1.)
    }

    /// A row of the list, measured, and with the room for a reply if it is due.
    fn transcript_row(&self, ix: usize, message: AnyElement) -> AnyElement {
        let chat = self.current_chat();
        let count = chat.map_or(0, |chat| chat.data.messages.len());
        let follows = ix > 0
            && chat
                .and_then(|chat| chat.data.messages.get(ix))
                .is_some_and(|message| message.role == Role::User);
        let measured = self.measured.clone();
        let app = self.this.clone();
        div()
            .w_full()
            .flex()
            .flex_col()
            .on_children_prepainted(move |bounds, window, cx| {
                let Some(height) = bounds.first().map(|bounds| bounds.size.height) else {
                    return;
                };
                if measured.borrow_mut().rows.insert(ix, height) == Some(height) {
                    return;
                }
                let app = app.clone();
                // Changing the list has to wait until it has been drawn.
                window.defer(cx, move |_, cx| {
                    app.update(cx, |this, cx| match &this.pin {
                        Some(pin) if pin.row == ix => this.settle_pin(cx),
                        Some(pin) if pin.jump != this.unseen_reply(cx) => cx.notify(),
                        _ => {}
                    })
                    .ok();
                });
            })
            .when_some(self.reserved(ix, count), |this, room| this.min_h(room))
            .child(
                div()
                    .w_full()
                    .when(follows, |this| this.pt(TURN_GAP))
                    .child(message),
            )
            .into_any_element()
    }

    pub(super) fn render_messages(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let jump = self.unseen_reply(cx);
        if let Some(pin) = &mut self.pin {
            pin.jump = jump;
        }
        let app = cx.entity();
        let scroller = MessageScroller::new("messages", self.scroller.clone(), {
            let app = app.clone();
            move |ix, window, cx| {
                let actions = window
                    .use_keyed_state(("message-actions", ix), cx, |_, cx| {
                        cx.focus_handle().tab_stop(false)
                    })
                    .read(cx)
                    .clone();
                let app = app.read(cx);
                app.transcript_row(ix, app.render_message(ix, &actions, window, cx))
            }
        })
        .with_list_style(StyleRefinement::default().pt(LIST_TOP).pb(LIST_BOTTOM))
        .jump_button(jump)
        .flex_1()
        .min_h_0();

        let measured = self.measured.clone();
        // Drawn before the list, so that its rows know the size of the view
        // they are in already in this frame.
        let size = canvas(
            move |bounds, window, cx| {
                let mut last = measured.borrow_mut();
                last.gap = ROW_GAP.to_pixels(window.rem_size());
                if last.viewport == bounds.size {
                    return;
                }
                if last.viewport.width != bounds.size.width {
                    last.rows.clear();
                }
                last.viewport = bounds.size;
                drop(last);
                window.defer(cx, move |_, cx| {
                    app.update(cx, |this, cx| this.settle_pin(cx));
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        div()
            .id("transcript")
            .test_support()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(size)
            .child(scroller)
    }
}
