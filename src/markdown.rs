//! Model replies: Markdown, with a header bar on each code block.

use std::sync::LazyLock;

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

const CODE_BLOCK: &str = "chat-code-block";

struct Code {
    lang: SharedString,
    text: SharedString,
}

/// Shared, so a view recognizes the same extensions on every frame.
static EXTENSIONS: LazyLock<MarkdownExtensions> = LazyLock::new(|| {
    MarkdownExtensions::default()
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

/// Render a reply. `id` must be unique in the window.
pub fn reply(id: SharedString, text: String, cx: &App) -> TextView {
    let inline_code = StyleRefinement::default()
        .text_color(cx.theme().link)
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
    use super::{Code, fenced};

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
