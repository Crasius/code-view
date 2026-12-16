//! A line comment's body back to Markdown. GitBucket's pages show a line comment only rendered
//! (its Markdown text is in the editor alone, for the comment's author and the repository's
//! owners), and Code View renders Markdown, so the rendered HTML is written back as the Markdown
//! GitBucket's renderer reads it from (recorded on 4.48.0): paragraphs, line breaks
//! (`enableLineBreaks`, written as `\` line ends), emphasis, strong, strike-through, code spans
//! and blocks (`<pre class="prettyprint lang-x">`), links, images, lists with task boxes, quotes,
//! headings (without their anchor links), rules and tables. Any other element keeps its text. A
//! link without an address (GitBucket's `#1` and `@user`, whose addresses its sanitizer drops) is
//! its text, which Code View links itself; a relative address is resolved on the server's origin.

// RS-DONT-04: reads the host's pages, so indexing is checked here.
#![warn(clippy::string_slice, clippy::indexing_slicing)]

use super::html::{Document, NodeId};

/// How a hard line break is written: a backslash before the line end (`CommonMark`), which no
/// trimming of trailing spaces can lose.
const BREAK: &str = "\\\n";

/// The Markdown of the content below `id`; `origin` (`scheme://host[:port]`) resolves addresses
/// that start with `/`.
pub(crate) fn of(document: &Document, id: NodeId, origin: &str) -> String {
    Writer { document, origin }.blocks(id).trim().to_owned()
}

struct Writer<'a> {
    document: &'a Document,
    origin: &'a str,
}

/// One block of Markdown, and what it is: a list follows its list item's own text directly.
struct Part {
    text: String,
    is_list: bool,
    is_text: bool,
}

impl Writer<'_> {
    /// The children of `id` as blocks, a blank line between two.
    fn blocks(&self, id: NodeId) -> String {
        join(&self.parts(id), false)
    }

    fn parts(&self, id: NodeId) -> Vec<Part> {
        let mut parts = Vec::new();
        let mut inline = String::new();
        for child in self.document.children(id) {
            match self.document.name(*child) {
                Some(name) if is_block(name) => {
                    push_inline(&mut parts, &mut inline);
                    let text = self.block(*child, name);
                    if !text.trim().is_empty() {
                        let is_list = matches!(name, "ul" | "ol");
                        parts.push(Part { text, is_list, is_text: false });
                    }
                }
                _ => self.inline(*child, &mut inline),
            }
        }
        push_inline(&mut parts, &mut inline);
        parts
    }

    fn block(&self, id: NodeId, name: &str) -> String {
        match name {
            "pre" => {
                let language = self
                    .document
                    .attribute(id, "class")
                    .and_then(|classes| {
                        classes
                            .split_whitespace()
                            .find_map(|class| class.strip_prefix("lang-"))
                            .map(str::to_owned)
                    })
                    .unwrap_or_default();
                let code = self.document.raw_text(id);
                let fence = "`".repeat(longest_run(&code, '`').max(2) + 1);
                format!("{fence}{language}\n{}\n{fence}", code.trim_end_matches('\n'))
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = name.get(1..).and_then(|digit| digit.parse().ok()).unwrap_or(1);
                let mut text = String::new();
                self.inline_children(id, &mut text);
                format!("{} {}", "#".repeat(level), tidy(&text))
            }
            "hr" => "---".to_owned(),
            "blockquote" => self
                .blocks(id)
                .lines()
                .map(|line| if line.is_empty() { ">".to_owned() } else { format!("> {line}") })
                .collect::<Vec<_>>()
                .join("\n"),
            "ul" | "ol" => self.list(id, name == "ol"),
            "table" => self.table(id),
            _ => self.blocks(id),
        }
    }

    fn list(&self, id: NodeId, is_ordered: bool) -> String {
        let items =
            self.document.elements(id).filter(|item| self.document.name(*item) == Some("li"));
        let mut lines = Vec::new();
        for (index, item) in items.enumerate() {
            let marker = if is_ordered { format!("{}. ", index + 1) } else { "- ".to_owned() };
            let indent = " ".repeat(marker.len());
            let body = join(&self.parts(item), true);
            let body = body
                .lines()
                .enumerate()
                .map(|(at, line)| match (at, line.is_empty()) {
                    (0, _) => line.to_owned(),
                    (_, true) => String::new(),
                    _ => format!("{indent}{line}"),
                })
                .collect::<Vec<_>>()
                .join("\n");
            lines.push(format!("{marker}{body}"));
        }
        lines.join("\n")
    }

    fn table(&self, id: NodeId) -> String {
        let rows: Vec<Vec<String>> = self
            .descendants(id, "tr")
            .into_iter()
            .map(|row| {
                self.document
                    .elements(row)
                    .filter(|cell| matches!(self.document.name(*cell), Some("th" | "td")))
                    .map(|cell| {
                        let mut text = String::new();
                        self.inline_children(cell, &mut text);
                        tidy(&text).replace(BREAK, " ").replace('|', "\\|")
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|cells| !cells.is_empty())
            .collect();
        let Some(head) = rows.first() else { return String::new() };
        let line = |cells: &[String]| format!("| {} |", cells.join(" | "));
        let mut text = vec![line(head), format!("|{}", "---|".repeat(head.len()))];
        text.extend(rows.iter().skip(1).map(|row| line(row)));
        text.join("\n")
    }

    fn descendants(&self, id: NodeId, name: &str) -> Vec<NodeId> {
        let mut found = Vec::new();
        for child in self.document.elements(id) {
            if self.document.name(child) == Some(name) {
                found.push(child);
            } else {
                found.extend(self.descendants(child, name));
            }
        }
        found
    }

    fn inline_children(&self, id: NodeId, out: &mut String) {
        for child in self.document.children(id) {
            self.inline(*child, out);
        }
    }

    fn inline(&self, id: NodeId, out: &mut String) {
        let Some(name) = self.document.name(id) else {
            if let Some(text) = self.document.text_of(id) {
                out.push_str(&escape(&collapse(&text)));
            }
            return;
        };
        let wrapped = |out: &mut String, mark: &str| {
            let mut inner = String::new();
            self.inline_children(id, &mut inner);
            let inner = inner.trim();
            if !inner.is_empty() {
                push_all(out, &[mark, inner, mark]);
            }
        };
        match name {
            "br" => out.push_str(BREAK),
            "strong" | "b" => wrapped(out, "**"),
            "em" | "i" => wrapped(out, "*"),
            "del" | "s" | "strike" => wrapped(out, "~~"),
            "code" => {
                let code = self.document.raw_text(id);
                let ticks = "`".repeat(longest_run(&code, '`') + 1);
                let pad = if code.starts_with('`') || code.ends_with('`') { " " } else { "" };
                push_all(out, &[&ticks, pad, &code, pad, &ticks]);
            }
            "a" => {
                let mut text = String::new();
                self.inline_children(id, &mut text);
                let text = text.trim();
                let href =
                    self.document.attribute(id, "href").filter(|href| !href.starts_with('#'));
                match href.map(|href| self.absolute(&href)) {
                    // A heading's anchor link.
                    Some(_) if text.is_empty() => {}
                    Some(href) if href == self.document.text(id) => {
                        push_all(out, &["<", &href, ">"]);
                    }
                    Some(href) => push_all(out, &["[", text, "](", &href, ")"]),
                    None => out.push_str(text),
                }
            }
            "img" => {
                let source = self.document.attribute(id, "src").unwrap_or_default();
                let alt = self.document.attribute(id, "alt").unwrap_or_default();
                push_all(out, &["![", &escape(&alt), "](", &self.absolute(&source), ")"]);
            }
            "input" => {
                if self.document.attribute(id, "type").as_deref() == Some("checkbox") {
                    let is_checked = self.document.attribute(id, "checked").is_some();
                    out.push_str(if is_checked { "[x]" } else { "[ ]" });
                }
            }
            _ => self.inline_children(id, out),
        }
    }

    /// `/path` on the server's origin; anything else as written.
    fn absolute(&self, address: &str) -> String {
        if address.starts_with('/') && !address.starts_with("//") {
            format!("{}{address}", self.origin)
        } else {
            address.to_owned()
        }
    }
}

fn push_all(out: &mut String, pieces: &[&str]) {
    for piece in pieces {
        out.push_str(piece);
    }
}

/// Collected inline text as a part of its own, when it holds any.
fn push_inline(parts: &mut Vec<Part>, inline: &mut String) {
    let text = tidy(inline);
    inline.clear();
    if !text.is_empty() {
        parts.push(Part { text, is_list: false, is_text: true });
    }
}

/// Parts with a blank line between two; in a list item (`is_item`) a list right below the item's
/// text.
fn join(parts: &[Part], is_item: bool) -> String {
    let mut out = String::new();
    let mut follows_text = false;
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            let is_tight = is_item && part.is_list && follows_text;
            out.push_str(if is_tight { "\n" } else { "\n\n" });
        }
        out.push_str(&part.text);
        follows_text = part.is_text;
    }
    out
}

fn is_block(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "pre"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "hr"
            | "blockquote"
            | "ul"
            | "ol"
            | "table"
    )
}

/// Whitespace runs as one space, as a browser shows text outside `<pre>`.
fn collapse(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut was_space = false;
    for letter in text.chars() {
        let is_space = letter.is_whitespace() && letter != '\u{a0}';
        if !(is_space && was_space) {
            out.push(if is_space { ' ' } else { letter });
        }
        was_space = is_space;
    }
    out
}

/// One paragraph's inline text: no spaces around its line breaks or at its ends.
fn tidy(text: &str) -> String {
    text.split(BREAK)
        .map(|line| line.trim_matches(' '))
        .collect::<Vec<_>>()
        .join(BREAK)
        .trim()
        .to_owned()
}

/// Escapes what Markdown would read as markup in plain text.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for letter in text.chars() {
        if matches!(letter, '\\' | '*' | '_' | '`' | '[' | ']' | '<' | '>') {
            out.push('\\');
        }
        out.push(letter);
    }
    out
}

fn longest_run(text: &str, letter: char) -> usize {
    let (mut longest, mut run) = (0, 0);
    for each in text.chars() {
        run = if each == letter { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    longest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn markdown(html: &str) -> String {
        let document = Document::parse(&format!("<div id=body>{html}</div>"));
        of(&document, document.by_id("body").unwrap(), "http://localhost:18081")
    }

    /// Recorded from GitBucket 4.48.0: a comment that uses every construct its renderer knows.
    #[test]
    fn writes_gitbucket_rendering_back_as_markdown() {
        let page = include_str!("../../tests/fixtures/web/comment_rich_4.48.0.html");
        let document = Document::parse(page);
        let body =
            document.find(0, |node| document.has_class(node, "commit-commentContent-9")).unwrap();
        let expected = "# Head\n\n\
            See #1 and @carol, a [link](https://example.com) and <https://example.org>.\\\n\
            Second line *em* ~~gone~~ `a\\`b\\` and 2\\*3.\n\n\
            ```rust\nfn main() { let x = 1 < 2; }\n```\n\n\
            - [x] done\n\
            - [ ] open\n  1. nested\n\n\
            > quoted\n\n\
            | a | b |\n|---|---|\n| 1 | 2 |\n\n\
            ![shot](https://example.com/a.png)\n\n\
            ---\n\n\
            end";
        assert_eq!(of(&document, body, "http://localhost:18081"), expected);
    }

    #[test]
    fn relative_addresses_resolve_on_the_origin() {
        assert_eq!(
            markdown(
                r#"<p><img src="/gitbucket/root/pub/_attached/17" alt="a"> <a href="/root">me</a></p>"#
            ),
            "![a](http://localhost:18081/gitbucket/root/pub/_attached/17) [me](http://localhost:18081/root)"
        );
    }

    #[test]
    fn markup_in_text_is_escaped_and_html_in_a_body_is_text() {
        assert_eq!(
            markdown(
                r#"<p>Look:</p><div class="commit-comment-box inline-comment" id="discussion_r99"></div>and <code>&lt;/div&gt;</code> end<p></p>"#
            ),
            "Look:\n\nand `</div>` end"
        );
        assert_eq!(markdown("<p>a_b [c] &lt;d&gt;</p>"), "a\\_b \\[c\\] \\<d\\>");
    }
}
