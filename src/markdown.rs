//! Model replies: Markdown, with a header bar on each code block and math
//! typeset.

use std::{borrow::Cow, sync::LazyLock};

use gpui_kit::{
    component::{
        ActiveTheme as _, Sizable as _,
        clipboard::Clipboard,
        h_flex,
        text::{MarkdownExtensions, MarkdownNode, TextView, TextViewStyle, markdown_ast::Node},
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::math;

const CODE_BLOCK: &str = "chat-code-block";

struct Code {
    lang: SharedString,
    text: SharedString,
}

/// Shared, so a view recognizes the same extensions on every frame.
static EXTENSIONS: LazyLock<MarkdownExtensions> = LazyLock::new(|| {
    math::extend(MarkdownExtensions::default())
        .block_parser(|node, cx| {
            let Node::Code(code) = node else { return None };
            Some(
                MarkdownNode::new(
                    CODE_BLOCK,
                    Code {
                        lang: code.lang.clone().unwrap_or_default().into(),
                        text: code.value.clone().into(),
                    },
                )
                .text(code.value.clone())
                .markdown(cx.node_source(node).unwrap_or_default().to_string()),
            )
        })
        .block_renderer(CODE_BLOCK, render_code_block)
});

/// Render a reply. `id` must be unique in the window. While `streaming`, a
/// formula that isn't closed yet is held back.
pub fn reply(id: SharedString, text: String, streaming: bool, cx: &App) -> TextView {
    let text = match math::rewrite(&text, streaming) {
        Cow::Borrowed(_) => text,
        Cow::Owned(rewritten) => rewritten,
    };
    let inline_code = StyleRefinement::default()
        .text_color(cx.theme().foreground)
        .bg(cx.theme().muted)
        .rounded(px(4.));
    TextView::markdown(id, text)
        .markdown_extensions(EXTENSIONS.clone())
        .inline_code_style(inline_code)
        .list_style(StyleRefinement::default().text_color(cx.theme().foreground))
        .selectable(true)
}

fn render_code_block(node: &MarkdownNode, _: &mut Window, cx: &mut App) -> AnyElement {
    let Some(code) = node.data::<Code>() else {
        return Empty.into_any_element();
    };
    // Blocks in one reply are told apart by where they start.
    let start = node.source_range().map_or(0, |range| range.start);
    let border = cx.theme().border;
    v_flex()
        .id(("code", start))
        .w_full()
        .mt(px(4.))
        .rounded(px(12.))
        .border_1()
        .border_color(border)
        .bg(cx.theme().muted)
        .child(
            h_flex()
                .h(px(28.))
                .pl(px(9.))
                .pr(px(4.))
                .justify_between()
                .border_b_1()
                .border_color(border)
                .text_color(cx.theme().muted_foreground)
                .child(code.lang.clone())
                .child(Clipboard::new("copy").xsmall().value(code.text.clone())),
        )
        .child(
            // A plain fenced block inside draws the highlighted, selectable code.
            TextView::markdown("text", fenced(code))
                .style(
                    TextViewStyle::default().code_block(
                        StyleRefinement::default()
                            .border_0()
                            .bg(transparent_black())
                            .px(px(12.))
                            .py(px(10.)),
                    ),
                )
                // Replaces the built-in language label, which the header shows.
                .code_block_actions(|_, _, _| Empty)
                .selectable(true),
        )
        .when(code.text.is_empty(), |this| this.min_h(px(56.)))
        .into_any_element()
}

/// Write `code` as a fenced block again. The fence is left open: Markdown
/// closes it at the end of the text, and code that is still streaming then
/// extends the previous text rather than replacing it.
fn fenced(code: &Code) -> String {
    let longest_run = code
        .text
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence = "`".repeat(longest_run.max(2) + 1);
    format!("{fence}{}\n{}", code.lang, code.text)
}

#[cfg(test)]
mod tests {
    // Not `*`: that would bring in GPUI's own `test` macro.
    use super::{Code, fenced, reply};
    use gpui_kit::{
        AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _,
        TestAppContext, Window,
        base::Root,
        div, px, size,
        test::{TestQueryExt as _, TestWindowExt as _},
    };

    struct Reply(&'static str);

    impl Render for Reply {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(reply("reply".into(), self.0.into(), false, cx))
        }
    }

    /// The whole way from a reply's text to the formulas in the window.
    #[gpui_kit::test]
    fn replies_typeset_their_math(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::init(cx);
        });
        let window = cx.open_window(size(px(800.), px(600.)), |window, cx| {
            let view = cx
                .new(|_| Reply("It costs $5, so \\(x^2\\) and:\n\n- \\[\\frac{1}{2}\\]\n\n`$a$`"));
            Root::new(view, window, cx)
        });
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find_by_label("Math: x^2").is_some());
            assert!(window.try_find_by_label("Math: \\frac{1}{2}").is_some());
            assert!(window.try_find_by_label("Math: a").is_none());
        })
        .unwrap();
    }

    #[test]
    fn fences_are_longer_than_any_in_the_code() {
        let fenced = |text: &str| {
            fenced(&Code {
                lang: "md".into(),
                text: text.to_string().into(),
            })
        };
        assert_eq!(fenced("a `b`"), "```md\na `b`");
        assert_eq!(fenced("```\nx\n```"), "````md\n```\nx\n```");
    }
}
