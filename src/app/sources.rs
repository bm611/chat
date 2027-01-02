//! The web searches behind a reply: one line above it that opens to show what
//! was searched for, and cards below it for the pages that were found.

use super::*;
use crate::{
    store::{Message, Page},
    theme::composer_shadow,
    widgets::tint,
};

/// How many cards show before asking for the rest.
const CARDS: usize = 3;
/// How many sites the line above a reply shows the badges of.
const BADGES: usize = 4;
const BADGE_SIZE: f32 = 18.;

impl ChatApp {
    pub(super) fn toggle_expanded(&mut self, key: &str, ix: usize, cx: &mut Context<Self>) {
        if !self.expanded.remove(key) {
            self.expanded.insert(key.to_string());
        }
        self.scroller.update(cx, |scroller, cx| {
            // Stay at what was clicked, and not at the end of the chat.
            let top = scroller.logical_scroll_top();
            scroller.remeasure_items(ix..ix + 1, cx);
            scroller.scroll_to_offset(top, cx);
        });
        cx.notify();
    }

    /// The line above a reply: how much of the web it is based on.
    pub(super) fn render_searches(
        &self,
        id: &SharedString,
        ix: usize,
        searches: &[Search],
        cx: &App,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let key = SharedString::from(format!("searches-{id}"));
        let is_open = self.expanded.contains(&*key);
        let sites = sites(searches);
        let label = match sites.len() {
            0 if searches.iter().all(|search| search.error.is_some()) => {
                "Couldn’t search the web".to_string()
            }
            0 => "Found nothing on the web".into(),
            1 => "Searched 1 site".into(),
            n => format!("Searched {n} sites"),
        };
        let app = self.this.clone();
        let hovered = HOVERED_ROW.bg(cx);
        let line = h_flex()
            .id(key.clone())
            .test_support()
            .role(gpui_kit::Role::Button)
            .aria_label(label.clone())
            .tab_index(0)
            .h(px(32.))
            .px(px(8.))
            // Lines the badges up with the text below.
            .ml(px(-8.))
            .gap(px(8.))
            .rounded(px(8.))
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(theme.muted_foreground)
            .hover(move |this| this.bg(hovered))
            .child(match sites.is_empty() {
                true => label_icon(LucideIcon::Globe)
                    .size(px(15.))
                    .into_any_element(),
                false => h_flex()
                    .children(sites.iter().take(BADGES).enumerate().map(|(n, site)| {
                        // A ring in the color of the page sets them apart.
                        div()
                            .rounded_full()
                            .border_2()
                            .border_color(theme.background)
                            .when(n > 0, |this| this.ml(px(-8.)))
                            .child(badge(site))
                    }))
                    .into_any_element(),
            })
            .child(label)
            .child(
                label_icon(match is_open {
                    true => LucideIcon::ChevronUp,
                    false => LucideIcon::ChevronDown,
                })
                .size(px(14.)),
            )
            .on_click(move |_, _, cx| {
                app.update(cx, |this, cx| this.toggle_expanded(&key, ix, cx))
                    .ok();
            });
        v_flex()
            .gap(px(6.))
            .child(h_flex().child(line))
            .when(is_open, |this| {
                this.child(
                    v_flex()
                        .id(SharedString::from(format!("queries-{id}")))
                        .test_support()
                        .mb(px(4.))
                        .ml(px(8.))
                        .pl(px(16.))
                        .gap(px(8.))
                        .border_l_1()
                        .border_color(theme.border)
                        .text_size(px(13.))
                        .children(searches.iter().map(|search| render_query(search, cx))),
                )
            })
    }

    /// The pages a reply is based on, below it.
    pub(super) fn render_sources(
        &self,
        id: &SharedString,
        ix: usize,
        message: &Message,
        cx: &App,
    ) -> Option<impl IntoElement + use<>> {
        let sources = sources(message);
        if sources.is_empty() {
            return None;
        }
        let key = SharedString::from(format!("sources-{id}"));
        let is_open = self.expanded.contains(&*key);
        let count = sources.len();
        let toggle = (count > CARDS).then(|| {
            let (app, key) = (self.this.clone(), key.clone());
            Button::new(SharedString::from(format!("all-{key}")))
                .ghost()
                .small()
                // Lines its label up with the cards.
                .mr(px(-8.))
                .text_color(cx.theme().link)
                .label(match is_open {
                    true => "Show less".to_string(),
                    false => format!("Show all {count}"),
                })
                .on_click(move |_, _, cx| {
                    app.update(cx, |this, cx| this.toggle_expanded(&key, ix, cx))
                        .ok();
                })
        });
        let source = |n: usize| SharedString::from(format!("source-{id}-{n}"));
        let pages = sources.into_iter().enumerate();
        let list = match is_open {
            true => v_flex()
                .p(px(6.))
                .rounded(px(12.))
                .border_1()
                .border_color(COMPOSER.border(cx))
                .bg(COMPOSER.bg(cx))
                .shadow(composer_shadow(cx))
                .children(pages.map(|(n, page)| render_row(source(n), page, cx))),
            false => h_flex().flex_wrap().gap(px(8.)).children(
                pages
                    .take(CARDS)
                    .map(|(n, page)| render_card(source(n), page, cx)),
            ),
        };
        Some(
            v_flex()
                .id(key)
                .test_support()
                .pt(px(6.))
                .gap(px(6.))
                .child(
                    h_flex()
                        .h(px(28.))
                        .justify_between()
                        .text_size(px(13.))
                        .font_medium()
                        .text_color(cx.theme().muted_foreground)
                        .child("Sources")
                        .children(toggle),
                )
                .child(list),
        )
    }
}

/// What to show while the web is searched, for one or more things at once.
pub(super) fn searching_label(queries: &[SharedString]) -> Option<SharedString> {
    let (first, rest) = queries.split_first()?;
    let more = match rest.len() {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    Some(format!("Searching for “{first}”{more}…").into())
}

fn render_query(search: &Search, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let (outcome, color) = match (&search.error, search.pages.len()) {
        (Some(error), _) => (error.clone(), theme.danger),
        (None, 0) => ("Nothing found".into(), theme.muted_foreground),
        (None, 1) => ("1 result".into(), theme.muted_foreground),
        (None, n) => (format!("{n} results"), theme.muted_foreground),
    };
    h_flex()
        .gap(px(12.))
        .items_start()
        .child(div().flex_1().min_w_0().child(search.query.clone()))
        .child(div().max_w(relative(0.5)).text_color(color).child(outcome))
}

/// A page as a card. Opens the page.
fn render_card(id: SharedString, page: &Page, cx: &App) -> impl IntoElement + use<> {
    source_link(id, page, cx)
        .flex_1()
        // Three side by side, or fewer in a narrow window.
        .min_w(px(170.))
        .h(px(92.))
        .p(px(12.))
        .rounded(px(12.))
        .border_1()
        .border_color(COMPOSER.border(cx))
        .bg(COMPOSER.bg(cx))
        .shadow(composer_shadow(cx))
        .justify_between()
        .child(
            div()
                .text_size(px(13.))
                .line_height(px(18.))
                .font_medium()
                .line_clamp(2)
                .text_ellipsis()
                .child(page.title.clone()),
        )
        .child(site_line(page, None, cx))
}

/// A page in the list of all of them, with what it says.
fn render_row(id: SharedString, page: &Page, cx: &App) -> impl IntoElement + use<> {
    let text = excerpt(&page.text);
    let date = page.published.as_deref().and_then(date_label);
    source_link(id, page, cx)
        .w_full()
        .px(px(10.))
        .py(px(9.))
        .gap(px(3.))
        .rounded(px(8.))
        .child(site_line(page, date, cx))
        .child(
            div()
                .text_size(px(13.5))
                .font_medium()
                .truncate()
                .child(page.title.clone()),
        )
        .when(!text.is_empty(), |this| {
            this.child(
                div()
                    .text_size(px(12.5))
                    .line_height(px(18.))
                    .text_color(cx.theme().muted_foreground)
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(text),
            )
        })
}

fn source_link(
    id: SharedString,
    page: &Page,
    cx: &App,
) -> impl StatefulInteractiveElement + ParentElement + Styled + IntoElement + use<> {
    let url = page.url.clone();
    let hovered = ACTIVE_ROW.bg(cx);
    v_flex()
        .id(id)
        .test_support()
        .role(gpui_kit::Role::Link)
        .aria_label(page.title.clone())
        .tab_index(0)
        .cursor_pointer()
        .hover(move |this| this.bg(hovered))
        .on_click(move |_, _, cx| cx.open_url(&url))
}

fn site_line(page: &Page, date: Option<String>, cx: &App) -> impl IntoElement + use<> {
    h_flex()
        .gap(px(6.))
        .text_size(px(12.))
        .text_color(cx.theme().muted_foreground)
        .child(badge(page.site()))
        .child(div().min_w_0().truncate().child(match date {
            Some(date) => format!("{} · {date}", page.site()),
            None => page.site().to_string(),
        }))
}

/// Stands for a site. Its own icon would have to be loaded from it, which
/// would tell every site found that someone looked.
fn badge(site: &str) -> impl IntoElement + use<> {
    let letter = site.chars().next().unwrap_or('?').to_uppercase();
    h_flex()
        .flex_shrink_0()
        .size(px(BADGE_SIZE))
        .justify_center()
        .rounded_full()
        .bg(rgb(tint(site)))
        .text_size(px(10.5))
        .line_height(px(BADGE_SIZE))
        .font_bold()
        .text_color(white())
        .child(letter.to_string())
}

/// Every site that was found, once.
fn sites(searches: &[Search]) -> Vec<&str> {
    let mut seen = HashSet::new();
    let pages = searches.iter().flat_map(|search| &search.pages);
    pages
        .map(Page::site)
        .filter(|site| seen.insert(*site))
        .collect()
}

/// Every page that was found, once. The ones the reply links to go first, in
/// the order it does.
fn sources(message: &Message) -> Vec<&Page> {
    let mut seen = HashSet::new();
    let pages = message.searches.iter().flat_map(|search| &search.pages);
    let mut pages: Vec<&Page> = pages
        .filter(|page| seen.insert(page.url.trim_end_matches('/')))
        .collect();
    pages.sort_by_cached_key(|page| linked_at(&message.content, &page.url).unwrap_or(usize::MAX));
    pages
}

/// Where a text first links to a page, and not just to one below it.
fn linked_at(text: &str, url: &str) -> Option<usize> {
    let url = url.trim_end_matches('/');
    let goes_on = |c: char| c.is_alphanumeric() || "/-_?&=%.~+".contains(c);
    text.match_indices(url).map(|(at, _)| at).find(|at| {
        let rest = &text[at + url.len()..];
        !rest.strip_prefix('/').unwrap_or(rest).starts_with(goes_on)
    })
}

/// How a page starts, as plain running text. More than two lines never show.
fn excerpt(text: &str) -> String {
    let words = text
        .split_whitespace()
        .map(|word| word.trim_matches(['#', '*', '|']));
    let words: Vec<&str> = words.filter(|word| !word.is_empty()).take(80).collect();
    words.join(" ")
}

/// For example `24 Dec 2026`.
fn date_label(date: &str) -> Option<String> {
    let date: Date = date.parse().ok()?;
    Some(date.strftime("%-d %b %Y").to_string())
}

#[cfg(test)]
mod tests {
    // Not `*`: that would bring in GPUI's own `test` macro.
    use super::{date_label, excerpt, linked_at, searching_label, sites, sources};
    use crate::store::{Message, Page, Role, Search};

    fn search(urls: &[&str]) -> Search {
        let page = |url: &&str| Page {
            title: "Title".into(),
            url: url.to_string(),
            published: None,
            text: String::new(),
        };
        Search {
            query: "q".into(),
            pages: urls.iter().map(page).collect(),
            error: None,
        }
    }

    #[test]
    fn lists_each_page_once_and_linked_ones_first() {
        let message = Message {
            role: Role::Assistant,
            content: "See [c](https://c.nl/x) and [b](https://b.nl/).".into(),
            attachments: Vec::new(),
            searches: vec![
                search(&["https://a.nl/1", "https://b.nl"]),
                search(&["https://a.nl/1/", "https://a.nl/2", "https://c.nl/x"]),
            ],
            picture: None,
            stats: None,
            model: None,
        };
        let urls: Vec<_> = sources(&message).iter().map(|p| p.url.clone()).collect();
        let expected = [
            "https://c.nl/x",
            "https://b.nl",
            "https://a.nl/1",
            "https://a.nl/2",
        ];
        assert_eq!(urls, expected);
        assert_eq!(sites(&message.searches), ["a.nl", "b.nl", "c.nl"]);
    }

    #[test]
    fn a_link_to_a_page_below_is_not_one_to_the_page() {
        assert_eq!(linked_at("(https://a.nl/news)", "https://a.nl/"), None);
        assert_eq!(
            linked_at("(https://a.nl/news) https://a.nl/", "https://a.nl"),
            Some(20)
        );
    }

    #[test]
    fn labels() {
        assert_eq!(searching_label(&[]), None);
        let one = searching_label(&["a".into()]).unwrap();
        assert_eq!(one, "Searching for “a”…");
        let three = searching_label(&["a".into(), "b".into(), "c".into()]).unwrap();
        assert_eq!(three, "Searching for “a” and 2 more…");
        assert_eq!(date_label("2026-12-04").as_deref(), Some("4 Dec 2026"));
        assert_eq!(date_label("soon"), None);
        assert_eq!(excerpt("## Big\n\n **news**  today"), "Big news today");
    }
}
