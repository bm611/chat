//! Writes the math in a reply the one way Markdown reads it reliably.
//!
//! Models write `\(x\)` and `\[x\]`, which Markdown takes for escaped
//! brackets, and prices and shell variables have dollar signs that it takes
//! for math. So every formula found here is written as `$…$`, or as a `$$`
//! block on its own lines, and every other dollar sign is escaped. Code is
//! left as it is.
//!
//! A reply is rewritten again at every chunk, so what has been written for the
//! start of a text must stay the same while more arrives.

use std::borrow::Cow;

/// Starts the inside of an inline formula written here.
pub const MARK: char = '\u{E002}';
/// Follows [`MARK`] when a display formula has to stay inside its line.
pub const DISPLAY: char = '\u{E003}';
/// Stands for a `$` inside an inline formula, which would end it.
const DOLLAR: char = '\u{E000}';
/// Stands for a `|` inside an inline formula, which would split a table cell.
const BAR: char = '\u{E001}';
/// Shown for a formula that is still arriving.
const PENDING: &str = "…";

/// Environments that models write without any delimiter around them.
const ENVIRONMENTS: [&str; 16] = [
    "align",
    "align*",
    "aligned",
    "alignat",
    "equation",
    "equation*",
    "gather",
    "gather*",
    "gathered",
    "cases",
    "matrix",
    "pmatrix",
    "bmatrix",
    "vmatrix",
    "Bmatrix",
    "split",
];

/// The LaTeX inside an inline formula written by [`rewrite`].
pub fn restore(inner: &str) -> String {
    inner.replace(DOLLAR, "$").replace(BAR, "|")
}

/// `text` with its math written for the Markdown parser. While `streaming`, a
/// formula that isn't closed yet is held back.
pub fn rewrite(text: &str, streaming: bool) -> Cow<'_, str> {
    if !text.contains(['$', '\\']) {
        return Cow::Borrowed(text);
    }
    let mut rewriter = Rewriter {
        text,
        streaming,
        out: String::with_capacity(text.len() + 64),
        list_column: 0,
        after_blank: true,
        paragraph: (0, 0),
    };
    let mut at = 0;
    while at < text.len() {
        at = rewriter.line(at);
    }
    Cow::Owned(rewriter.out)
}

/// How a line opens: its quote markers, indentation and list marker.
#[derive(Clone, Copy)]
struct Prefix {
    /// How many `>` there are.
    quotes: usize,
    /// Where the quote markers end.
    quoted: usize,
    /// Spaces between the quote markers and what follows.
    indent: usize,
    /// Where the line's own content starts, after any list marker.
    content: usize,
    marker: bool,
}

fn prefix(line: &str) -> Prefix {
    let bytes = line.as_bytes();
    let spaces = |mut at: usize| {
        while matches!(bytes.get(at), Some(b' ' | b'\t')) {
            at += 1;
        }
        at
    };
    let mut quotes = 0;
    let mut quoted = 0;
    while bytes.get(spaces(quoted)) == Some(&b'>') {
        quoted = spaces(quoted) + 1;
        if bytes.get(quoted) == Some(&b' ') {
            quoted += 1;
        }
        quotes += 1;
    }
    let start = spaces(quoted);
    let digits = bytes[start..]
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    let after_marker = match bytes.get(start + digits) {
        Some(b'-' | b'*' | b'+') if digits == 0 => Some(start + 1),
        Some(b'.' | b')') if digits > 0 => Some(start + digits + 1),
        _ => None,
    }
    .filter(|&at| bytes.get(at) == Some(&b' '));
    Prefix {
        quotes,
        quoted,
        indent: start - quoted,
        content: after_marker.map_or(start, spaces),
        marker: after_marker.is_some(),
    }
}

/// The run of backticks or tildes that opens or closes a fenced block.
fn fence(content: &str) -> Option<(u8, usize)> {
    let mark = *content.as_bytes().first()?;
    if mark != b'`' && mark != b'~' {
        return None;
    }
    let len = content.bytes().take_while(|&byte| byte == mark).count();
    (len >= 3 && (mark == b'~' || !content[len..].contains('`'))).then_some((mark, len))
}

/// Whether text reads like LaTeX rather than prose in brackets.
fn looks_like_math(text: &str) -> bool {
    text.contains(['\\', '^', '_', '=', '+', '<', '>', '{'])
}

/// What one line says about the formulas written on it.
#[derive(Clone, Copy)]
struct Line {
    prefix: Prefix,
    start: usize,
    /// A table row or a heading, which a block of its own would break.
    single: bool,
}

struct Rewriter<'a> {
    text: &'a str,
    streaming: bool,
    out: String,
    /// The column a list item's content starts at, or zero outside lists.
    list_column: usize,
    after_blank: bool,
    /// The stretch whose paragraph end was last looked up.
    paragraph: (usize, usize),
}

impl Rewriter<'_> {
    /// Where the line holding `at` ends, its line break included.
    fn line_end(&self, at: usize) -> usize {
        self.text[at..]
            .find('\n')
            .map_or(self.text.len(), |end| at + end + 1)
    }

    fn copy(&mut self, from: usize, to: usize) -> usize {
        self.out.push_str(&self.text[from..to]);
        to
    }

    /// Rewrite from the start of a line, and return where to go on.
    fn line(&mut self, start: usize) -> usize {
        let end = self.line_end(start);
        let line = &self.text[start..end];
        let prefix = prefix(line);
        let content = line[prefix.content..].trim_end();
        if content.is_empty() && !prefix.marker {
            self.after_blank = true;
            return self.copy(start, end);
        }
        let column = prefix.content - prefix.quoted;
        if prefix.marker && prefix.indent < self.list_column + 4 {
            self.list_column = column;
        } else if self.after_blank {
            if prefix.indent >= self.list_column + 4 {
                // Indented code.
                return self.copy(start, end);
            }
            if prefix.indent < self.list_column {
                self.list_column = 0;
            }
        }
        self.after_blank = false;

        if let Some((mark, len)) = fence(content) {
            return self.fenced(start, end, prefix.quotes, mark, len);
        }
        let line = Line {
            prefix,
            start,
            single: content.starts_with(['|', '#']),
        };
        self.out.push_str(&self.text[start..start + prefix.content]);
        self.inline(start + prefix.content, line)
    }

    /// Copy a fenced block, up to its closing fence or the end of its quote.
    fn fenced(
        &mut self,
        start: usize,
        mut at: usize,
        quotes: usize,
        mark: u8,
        len: usize,
    ) -> usize {
        while at < self.text.len() {
            let end = self.line_end(at);
            let line = &self.text[at..end];
            let prefix = prefix(line);
            if prefix.quotes < quotes {
                break;
            }
            at = end;
            let content = line[prefix.content..].trim_end();
            if fence(content).is_some_and(|(m, l)| m == mark && l >= len && l == content.len()) {
                break;
            }
        }
        self.copy(start, at)
    }

    /// Rewrite the rest of a line from `at`. A construct that runs on to
    /// later lines is taken whole.
    fn inline(&mut self, mut at: usize, mut line: Line) -> usize {
        let text = self.text;
        let content = line.start + line.prefix.content;
        while at < text.len() {
            let rest = &text[at..];
            if at == content
                && rest.starts_with("\\begin{")
                && let Some(next) = self.environment(at, line)
            {
                at = next;
                continue;
            }
            at = match rest.as_bytes()[0] {
                b'\n' => return self.copy(at, at + 1),
                b'\\' => self.backslash(at, line),
                b'`' => self.code_span(at),
                b'$' => self.dollar(at, line),
                _ => {
                    let stop = rest.find(['\n', '\\', '`', '$']).unwrap_or(rest.len());
                    self.copy(at, at + stop)
                }
            };
            // A formula over several lines leaves us on a later one.
            if let Some(start) = text[line.start..at.min(text.len())]
                .rfind('\n')
                .map(|found| line.start + found + 1)
            {
                line.start = start;
                line.prefix = prefix(&text[start..self.line_end(start)]);
            }
        }
        at
    }

    /// Where the paragraph holding `at` ends: at a blank line, a fence or the
    /// next list item, none of which inline syntax reaches across.
    fn paragraph_end(&mut self, at: usize) -> usize {
        let (from, to) = self.paragraph;
        if (from..to).contains(&at) {
            return to;
        }
        let mut end = self.line_end(at);
        while end < self.text.len() {
            let next = self.line_end(end);
            let line = &self.text[end..next];
            let prefix = prefix(line);
            let content = line[prefix.content..].trim();
            if content.is_empty() || prefix.marker || fence(content).is_some() {
                break;
            }
            end = next;
        }
        self.paragraph = (at, end);
        end
    }

    /// Whether a paragraph ending at `end` may still be growing.
    fn still_arriving(&self, end: usize) -> bool {
        self.streaming && end == self.text.len()
    }

    /// Where `closer` is next written between `from` and `to`, not escaped.
    fn find_closer(&self, from: usize, to: usize, closer: &str) -> Option<usize> {
        let bytes = self.text.as_bytes();
        let mut at = from;
        while at + closer.len() <= to {
            if bytes[at..].starts_with(closer.as_bytes()) {
                return Some(at);
            }
            at += if bytes[at] == b'\\' { 2 } else { 1 };
        }
        None
    }

    /// How far a display formula may reach. It can hold blank lines, and
    /// lines that look like list items, but never a fence.
    fn display_limit(&self, at: usize) -> usize {
        // Far longer than any formula, so stray openers stay cheap.
        const LONGEST: usize = 6000;
        let mut end = self.line_end(at);
        while end < self.text.len() && end - at < LONGEST {
            let next = self.line_end(end);
            let line = &self.text[end..next];
            if fence(&line[prefix(line).content..]).is_some() {
                break;
            }
            end = next;
        }
        end
    }

    /// Hold back everything from here on.
    fn hold(&mut self) -> usize {
        self.out.push_str(PENDING);
        self.text.len()
    }

    fn backslash(&mut self, at: usize, line: Line) -> usize {
        let text = self.text;
        match text[at + 1..].chars().next() {
            Some('(') => {
                let end = self.paragraph_end(at);
                if let Some(close) = self.find_closer(at + 2, end, "\\)") {
                    let inner = self.joined(at + 2, close, line.prefix.quotes, " ");
                    if !inner.is_empty() {
                        self.write_inline(&inner, false);
                        return close + 2;
                    }
                } else if self.still_arriving(end) {
                    return self.hold();
                }
                self.copy(at, at + 2)
            }
            Some('[') => {
                let limit = self.display_limit(at);
                let opens_line = at == line.start + line.prefix.content;
                if let Some(close) = self.find_closer(at + 2, limit, "\\]") {
                    let inner = self.joined(at + 2, close, line.prefix.quotes, "\n");
                    // In the middle of a sentence, `\[1\]` is a bracket.
                    if !inner.is_empty() && (opens_line || looks_like_math(&inner)) {
                        return self.write_display(&inner, close + 2, line);
                    }
                } else if self.streaming
                    && limit == text.len()
                    && (opens_line || self.paragraph_end(at) == text.len())
                {
                    return self.hold();
                }
                self.copy(at, at + 2)
            }
            // The start of `\(` or `\[`, perhaps.
            None if self.streaming => text.len(),
            None => self.copy(at, at + 1),
            Some(next) => self.copy(at, at + 1 + next.len_utf8()),
        }
    }

    fn code_span(&mut self, at: usize) -> usize {
        let bytes = self.text.as_bytes();
        let run = |from: usize| bytes[from..].iter().take_while(|&&b| b == b'`').count();
        let len = run(at);
        let end = self.paragraph_end(at);
        let mut next = at + len;
        while next < end {
            if bytes[next] != b'`' {
                next += 1;
                continue;
            }
            let closing = run(next);
            next += closing;
            if closing == len {
                return self.copy(at, next);
            }
        }
        // While it arrives, what follows is probably code.
        let to = if self.still_arriving(end) {
            end
        } else {
            at + len
        };
        self.copy(at, to)
    }

    fn dollar(&mut self, at: usize, line: Line) -> usize {
        let text = self.text;
        let bytes = text.as_bytes();
        if bytes.get(at + 1) == Some(&b'$') {
            let limit = self.display_limit(at);
            let opens_line = at == line.start + line.prefix.content;
            if let Some(close) = self.find_closer(at + 2, limit, "$$") {
                let inner = self.joined(at + 2, close, line.prefix.quotes, "\n");
                if !inner.is_empty() {
                    return self.write_display(&inner, close + 2, line);
                }
            } else if self.streaming
                && limit == text.len()
                && (opens_line || self.paragraph_end(at) == text.len())
            {
                return self.hold();
            }
            self.out.push_str("\\$\\$");
            return at + 2;
        }

        // A dollar sign in a bare address is part of it, backslash and all.
        let word = text[..at].rsplit(char::is_whitespace).next().unwrap_or("");
        if word.contains("://") {
            return self.copy(at, at + 1);
        }

        // As pandoc reads it: nothing blank inside either dollar sign, and
        // no digit after the closing one, so that "$5 to $10" is prose.
        let opens = bytes
            .get(at + 1)
            .is_some_and(|byte| !byte.is_ascii_whitespace());
        if opens {
            let end = self.paragraph_end(at);
            match self.find_closer(at + 1, end, "$") {
                Some(close)
                    if !bytes[close - 1].is_ascii_whitespace()
                        && !bytes.get(close + 1).is_some_and(u8::is_ascii_digit)
                        && !text[at + 1..close].contains('`') =>
                {
                    let inner = self.joined(at + 1, close, line.prefix.quotes, " ");
                    self.write_inline(&inner, false);
                    return close + 1;
                }
                None if self.still_arriving(end) => {
                    let rest = &text[at + 1..];
                    if !rest.starts_with(|c: char| c.is_ascii_digit()) && looks_like_math(rest) {
                        return self.hold();
                    }
                }
                _ => {}
            }
        } else if self.streaming && at + 1 == text.len() {
            return text.len();
        }
        self.out.push_str("\\$");
        at + 1
    }

    /// A formula written as its own environment, with no delimiters.
    fn environment(&mut self, at: usize, line: Line) -> Option<usize> {
        let text = self.text;
        let limit = self.display_limit(at);
        let named = &text[at + "\\begin{".len()..];
        let Some(name_end) = named.find(['}', '\n']) else {
            return self.streaming.then(|| self.hold());
        };
        let name = &named[..name_end];
        if !ENVIRONMENTS.contains(&name) {
            return None;
        }
        let (begin, end) = (format!("\\begin{{{name}}}"), format!("\\end{{{name}}}"));
        let mut depth = 0;
        let mut from = at;
        loop {
            let Some(found) = text[from..limit].find(&end) else {
                return (self.streaming && limit == text.len()).then(|| self.hold());
            };
            let close = from + found;
            depth += text[from..close].matches(&begin).count();
            from = close + end.len();
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                break;
            }
        }
        let inner = self.joined(at, from, line.prefix.quotes, "\n");
        Some(self.write_display(&inner, from, line))
    }

    /// The text of a formula, without the quote markers and indentation of the
    /// lines it runs on to.
    fn joined(&self, from: usize, to: usize, quotes: usize, separator: &str) -> String {
        let mut lines = self.text[from..to].split('\n');
        let mut joined = lines.next().unwrap_or_default().trim().to_string();
        for line in lines {
            let mut rest = line.trim_start();
            for _ in 0..quotes {
                rest = rest.strip_prefix('>').unwrap_or(rest).trim_start();
            }
            joined.push_str(separator);
            joined.push_str(rest.trim_end());
        }
        joined.trim().to_string()
    }

    fn write_inline(&mut self, inner: &str, display: bool) {
        self.out.push('$');
        self.out.push(MARK);
        if display {
            self.out.push(DISPLAY);
        }
        for c in inner.chars() {
            self.out.push(match c {
                '$' => DOLLAR,
                '|' => BAR,
                c => c,
            });
        }
        self.out.push('$');
    }

    /// Write a display formula that ends at `after` as a block of its own,
    /// inside whatever list and quote its line is in.
    fn write_display(&mut self, inner: &str, after: usize, line: Line) -> usize {
        if line.single {
            let inner = inner.replace('\n', " ");
            self.write_inline(&inner, true);
            return after;
        }
        let text = self.text;
        // What each further line of the block opens with.
        let column = (line.prefix.content - line.prefix.quoted).min(self.list_column + 3);
        let mut margin = text[line.start..line.start + line.prefix.quoted].to_string();
        margin.extend(std::iter::repeat_n(' ', column));

        let opening = self.out.rfind('\n').map_or(0, |found| found + 1);
        let alone = {
            let written = &self.out[opening..];
            prefix(written).content >= written.len()
        };
        if !alone {
            let trimmed = self.out.trim_end_matches([' ', '\t']).len();
            self.out.truncate(trimmed);
            self.out.push('\n');
            self.out.push_str(&margin);
        }

        // A full stop or comma after the formula belongs to it.
        let end = self.line_end(after);
        let tail = text[after..end].trim();
        let punctuation = matches!(tail, "." | "," | ";" | ":");

        self.out.push_str("$$\n");
        for row in inner.split('\n') {
            self.out.push_str(&margin);
            self.out.push_str(row);
            self.out.push('\n');
        }
        if punctuation {
            self.out.pop();
            self.out.push_str(tail);
            self.out.push('\n');
        }
        self.out.push_str(&margin);
        self.out.push_str("$$");

        if tail.is_empty() || punctuation {
            // Leave the line break for the line to copy.
            return end - usize::from(text[..end].ends_with('\n'));
        }
        self.out.push('\n');
        self.out.push_str(&margin);
        after + (text[after..].len() - text[after..].trim_start_matches([' ', '\t']).len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rewritten text, with the marks shown as `~` and `^^`.
    fn shown(text: &str, streaming: bool) -> String {
        rewrite(text, streaming)
            .replace(MARK, "~")
            .replace(DISPLAY, "^^")
    }

    fn done(text: &str) -> String {
        shown(text, false)
    }

    #[test]
    fn brackets_become_dollars() {
        assert_eq!(done(r"Let \(x^2\) be."), "Let $~x^2$ be.");
        assert_eq!(done("\\[\na = b\n\\]"), "$$\na = b\n$$");
        assert_eq!(done(r"so \[ x = 1 \] and"), "so\n$$\nx = 1\n$$\nand");
        assert_eq!(done("\\[x=1\\].\n\nNext"), "$$\nx=1.\n$$\n\nNext");
        assert_eq!(done("$$x$$"), "$$\nx\n$$");
        assert_eq!(done(r"### At \(y = x\)"), "### At $~y = x$");
    }

    #[test]
    fn prices_and_variables_stay_prose() {
        assert_eq!(done("It costs $5 to $10."), r"It costs \$5 to \$10.");
        assert_eq!(done("$HOME and $PATH"), r"\$HOME and \$PATH");
        assert_eq!(done("from $5-$10"), r"from \$5-\$10");
        assert_eq!(done(r"\$x$"), r"\$x\$");
        assert_eq!(done(r"$5, then \(x\)"), r"\$5, then $~x$");
        assert_eq!(done("$x$, $y_1$."), "$~x$, $~y_1$.");
        assert_eq!(done(r"see \[1\] there"), r"see \[1\] there");
        assert_eq!(done("http://a.b/$x"), "http://a.b/$x");
    }

    #[test]
    fn code_is_left_alone() {
        for text in [
            r"`\(a\)` and `$x$`",
            "```\n\\[ a \\]\n$x$\n```",
            "~~~tex\n\\(a\\)\n~~~",
            "text\n\n    \\(a\\) $b$\n",
            "> ```\n> $x$\n> ```",
            "- item\n\n  ```\n  \\(a\\)\n  ```",
            r"``a ` \(b\)``",
        ] {
            assert_eq!(done(text), text);
        }
        assert_eq!(done("```\n$a$\n```\n$b$"), "```\n$a$\n```\n$~b$");
    }

    #[test]
    fn display_math_stays_in_its_list_and_quote() {
        assert_eq!(
            done("- area:\n  \\[\n  a^2\n  \\]\n- next"),
            "- area:\n  $$\n  a^2\n  $$\n- next"
        );
        assert_eq!(done("1. \\[x=1\\]"), "1. $$\n   x=1\n   $$");
        assert_eq!(done("> \\[\n> a\n> + b\n> \\]"), "> $$\n> a\n> + b\n> $$");
        assert_eq!(done(r"- so \(a\) \[b=1\]"), "- so $~a$\n  $$\n  b=1\n  $$");
        assert_eq!(done(r"| \[x=1\] |"), "| $~^^x=1$ |");
        assert_eq!(done(r"| \[1\] |"), r"| \[1\] |");
        assert_eq!(done(r"| \(|x|\) |"), "| $~\u{E001}x\u{E001}$ |");
    }

    #[test]
    fn environments_need_no_delimiters() {
        assert_eq!(
            done("\\begin{align}\na &= b\n\\end{align}"),
            "$$\n\\begin{align}\na &= b\n\\end{align}\n$$"
        );
        let other = "\\begin{document}\nx\n\\end{document}";
        assert_eq!(done(other), other);
    }

    #[test]
    fn dollars_and_backticks_inside_math() {
        let out = rewrite(r"\(\text{$a$} `b'\)", false);
        assert_eq!(out.matches('$').count(), 2);
        assert_eq!(restore(&out[1..out.len() - 1])[3..], *r"\text{$a$} `b'");
    }

    #[test]
    fn unclosed_formulas_are_held_while_streaming() {
        assert_eq!(shown(r"So \(x^", true), "So …");
        assert_eq!(shown("So\n\\[\n\\frac{1}{", true), "So\n…");
        assert_eq!(shown("So $$x", true), "So …");
        assert_eq!(shown(r"So $\frac{a", true), "So …");
        assert_eq!(shown("\\begin{align}\na", true), "…");
        assert_eq!(shown("So \\", true), "So ");
        assert_eq!(shown("It is $5", true), r"It is \$5");
        // Over, they show as they were written.
        assert_eq!(done(r"So \(x^"), r"So \(x^");
        // A paragraph that has ended can't close any more.
        assert_eq!(shown("a \\(x\n\nb", true), "a \\(x\n\nb");
    }

    /// What has been written for the start of a reply doesn't change as the
    /// rest arrives, apart from what was being held back.
    #[test]
    fn streaming_only_appends() {
        let reply = "### At \\(y = x^2\\)\n\nIt costs $5 to $10, `\\(a\\)`.\n\n\
                     \\[\n\\begin{aligned}\na &= b \\\\\n&= c .\n\\end{aligned}\n\\]\n\n\
                     - At \\(x=3\\): $E = mc^2$ and $$\\int_0^\\infty e^{-x}\\,dx$$\n\
                     > \\[ q \\]\n```\n$z$\n```\n";
        let whole = rewrite(reply, false).into_owned();
        for (end, _) in reply.char_indices() {
            let part = rewrite(&reply[..end], true);
            let settled = part.split(PENDING).next().unwrap();
            // The last line may still turn into something else.
            let settled = &settled[..settled.rfind('\n').map_or(0, |at| at + 1)];
            assert!(whole.starts_with(settled), "at {end}: {part:?}");
        }
        assert_eq!(rewrite(reply, true), whole);
    }
}
