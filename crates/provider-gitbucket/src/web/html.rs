//! The few GitBucket pages the provider reads (a pull request's conversation, its merge guide, a
//! comment's editor), parsed into a tree the way a browser nests them, so a part is found by where
//! it sits and never by a text search: a comment's body may carry the very markup the parser looks
//! for (GitBucket's sanitizer keeps `class` and `id` of a `<div>`).
//!
//! Lenient as browsers are, for the HTML GitBucket's templates and its Markdown renderer write:
//! void elements never open, `<script>`, `<style>` and `<textarea>` hold raw text, an end tag
//! closes the nearest open element of its name (and the ones inside it) and is dropped when none is
//! open, a `<p>` or `<li>` closes an open one of its kind. Comments and doctypes are skipped.

// RS-DONT-04: parses the host's pages, so indexing is checked here.
#![warn(clippy::string_slice, clippy::indexing_slicing)]

/// Elements that never have content.
const VOID: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// Elements whose content is text up to their end tag.
const RAW_TEXT: [&str; 3] = ["script", "style", "textarea"];

/// A node of the tree: index into [`Document::nodes`].
pub(crate) type NodeId = usize;

enum Node {
    Element {
        name: String,
        attributes: Vec<(String, String)>,
        children: Vec<NodeId>,
    },
    /// Text as written, entities still encoded.
    Text(String),
}

/// A parsed page; node 0 is the root that holds the top-level nodes.
pub(crate) struct Document {
    nodes: Vec<Node>,
}

impl Document {
    pub(crate) fn parse(page: &str) -> Self {
        let mut document = Document {
            nodes: vec![Node::Element {
                name: String::new(),
                attributes: Vec::new(),
                children: Vec::new(),
            }],
        };
        let mut open: Vec<NodeId> = vec![0];
        let mut rest = page;
        while !rest.is_empty() {
            let Some(start) = rest.find('<') else {
                document.push_text(&open, rest);
                break;
            };
            let (text, tag) = rest.split_at(start);
            document.push_text(&open, text);
            rest = document.read_markup(tag, &mut open);
        }
        document
    }

    /// Reads the markup at the start of `rest` (which starts with `<`) and returns what follows.
    fn read_markup<'a>(&mut self, rest: &'a str, open: &mut Vec<NodeId>) -> &'a str {
        if let Some(after) = rest.strip_prefix("<!--") {
            return after.find("-->").and_then(|end| after.get(end + 3..)).unwrap_or_default();
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            return rest.find('>').and_then(|end| rest.get(end + 1..)).unwrap_or_default();
        }
        if let Some(after) = rest.strip_prefix("</") {
            let end = after.find('>').unwrap_or(after.len());
            let name = after.get(..end).unwrap_or_default().trim().to_ascii_lowercase();
            self.close(open, &name);
            return after.get(end + 1..).unwrap_or_default();
        }
        let Some((tag, after)) = split_tag(rest) else {
            // A `<` that starts no tag is text.
            self.push_text(open, "<");
            return rest.get(1..).unwrap_or_default();
        };
        let (name, attributes, is_self_closing) = tag;
        if matches!(name.as_str(), "p" | "li") && self.top_is(open, &name) {
            open.pop();
        }
        let id =
            self.push(open, Node::Element { name: name.clone(), attributes, children: vec![] });
        if VOID.contains(&name.as_str()) || is_self_closing {
            return after;
        }
        if RAW_TEXT.contains(&name.as_str()) {
            let closing = format!("</{name}");
            let end = find_ignoring_case(after, &closing).unwrap_or(after.len());
            if let Some(text) = after.get(..end).filter(|text| !text.is_empty()) {
                self.push(&[id], Node::Text(text.to_owned()));
            }
            let rest = after.get(end..).unwrap_or_default();
            return rest.find('>').and_then(|close| rest.get(close + 1..)).unwrap_or_default();
        }
        open.push(id);
        after
    }

    fn push_text(&mut self, open: &[NodeId], text: &str) {
        if !text.is_empty() {
            self.push(open, Node::Text(text.to_owned()));
        }
    }

    fn push(&mut self, open: &[NodeId], node: Node) -> NodeId {
        let id = self.nodes.len();
        self.nodes.push(node);
        let parent = open.last().copied().unwrap_or(0);
        if let Some(Node::Element { children, .. }) = self.nodes.get_mut(parent) {
            children.push(id);
        }
        id
    }

    fn top_is(&self, open: &[NodeId], name: &str) -> bool {
        open.last().is_some_and(|top| self.name(*top) == Some(name))
    }

    fn close(&self, open: &mut Vec<NodeId>, name: &str) {
        if let Some(at) = open.iter().rposition(|id| *id != 0 && self.name(*id) == Some(name)) {
            open.truncate(at);
        }
    }

    /// The element's tag name, lower case; `None` for text.
    pub(crate) fn name(&self, id: NodeId) -> Option<&str> {
        match self.nodes.get(id) {
            Some(Node::Element { name, .. }) => Some(name),
            _ => None,
        }
    }

    /// The text of a text node, entities decoded; `None` for an element.
    pub(crate) fn text_of(&self, id: NodeId) -> Option<String> {
        match self.nodes.get(id) {
            Some(Node::Text(text)) => Some(decode_entities(text)),
            _ => None,
        }
    }

    /// The attribute `name` of an element, entities decoded.
    pub(crate) fn attribute(&self, id: NodeId, name: &str) -> Option<String> {
        match self.nodes.get(id) {
            Some(Node::Element { attributes, .. }) => attributes
                .iter()
                .find(|(known, _)| known == name)
                .map(|(_, value)| decode_entities(value)),
            _ => None,
        }
    }

    pub(crate) fn has_class(&self, id: NodeId, class: &str) -> bool {
        self.attribute(id, "class")
            .is_some_and(|classes| classes.split_ascii_whitespace().any(|known| known == class))
    }

    /// Element and text children in order.
    pub(crate) fn children(&self, id: NodeId) -> &[NodeId] {
        match self.nodes.get(id) {
            Some(Node::Element { children, .. }) => children,
            _ => &[],
        }
    }

    /// Element children in order.
    pub(crate) fn elements(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.children(id).iter().copied().filter(|child| self.name(*child).is_some())
    }

    /// The first element below `id` (depth first, `id` itself excluded) that `matches`.
    pub(crate) fn find(&self, id: NodeId, matches: impl Fn(NodeId) -> bool) -> Option<NodeId> {
        let mut stack: Vec<NodeId> = self.children(id).iter().rev().copied().collect();
        while let Some(next) = stack.pop() {
            if self.name(next).is_some() && matches(next) {
                return Some(next);
            }
            stack.extend(self.children(next).iter().rev().copied());
        }
        None
    }

    /// The first element of the page with `id="{value}"`.
    pub(crate) fn by_id(&self, value: &str) -> Option<NodeId> {
        self.find(0, |node| self.attribute(node, "id").as_deref() == Some(value))
    }

    /// All text below `id`, entities decoded, whitespace runs as one space, trimmed.
    pub(crate) fn text(&self, id: NodeId) -> String {
        let mut text = String::new();
        self.collect_text(id, &mut text);
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// All text below `id` as written in the page, entities decoded (a `<textarea>`'s content).
    pub(crate) fn raw_text(&self, id: NodeId) -> String {
        let mut text = String::new();
        self.collect_text(id, &mut text);
        text
    }

    fn collect_text(&self, id: NodeId, out: &mut String) {
        if let Some(text) = self.text_of(id) {
            out.push_str(&text);
        }
        for child in self.children(id) {
            self.collect_text(*child, out);
        }
    }
}

/// A start tag at the start of `rest`: its lower-case name, attributes and whether it closes
/// itself (`<br/>`), and what follows it; `None` when `<` starts no tag.
#[expect(clippy::type_complexity, reason = "one tag's three parts, read once by the caller")]
fn split_tag(rest: &str) -> Option<((String, Vec<(String, String)>, bool), &str)> {
    let inner = rest.get(1..)?;
    if !inner.starts_with(|letter: char| letter.is_ascii_alphabetic()) {
        return None;
    }
    let name_end = inner
        .find(|letter: char| !(letter.is_ascii_alphanumeric() || letter == '-'))
        .unwrap_or(inner.len());
    let name = inner.get(..name_end)?.to_ascii_lowercase();
    let mut attributes = Vec::new();
    let mut at = inner.get(name_end..)?;
    loop {
        at = at.trim_start();
        if let Some(after) = at.strip_prefix("/>") {
            return Some(((name, attributes, true), after));
        }
        if let Some(after) = at.strip_prefix('>') {
            return Some(((name, attributes, false), after));
        }
        if at.is_empty() {
            return Some(((name, attributes, false), at));
        }
        if let Some(after) = at.strip_prefix('/') {
            at = after;
            continue;
        }
        let key_end = at
            .find(|letter: char| letter.is_ascii_whitespace() || matches!(letter, '=' | '>' | '/'))
            .unwrap_or(at.len());
        let key = at.get(..key_end)?.to_ascii_lowercase();
        at = at.get(key_end..)?.trim_start();
        let value = if let Some(after) = at.strip_prefix('=') {
            let after = after.trim_start();
            let (value, next) = if let Some(quote @ ('"' | '\'')) = after.chars().next() {
                let body = after.get(1..)?;
                let end = body.find(quote).unwrap_or(body.len());
                (body.get(..end)?, body.get(end + 1..).unwrap_or_default())
            } else {
                let end = after
                    .find(|letter: char| letter.is_ascii_whitespace() || letter == '>')
                    .unwrap_or(after.len());
                (after.get(..end)?, after.get(end..)?)
            };
            at = next;
            value.to_owned()
        } else {
            String::new()
        };
        if key.is_empty() {
            // A stray character in the tag: skip it.
            at = at.get(1..).unwrap_or_default();
        } else {
            attributes.push((key, value));
        }
    }
}

fn find_ignoring_case(text: &str, needle: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    lower.find(&needle.to_ascii_lowercase())
}

/// `&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&#39;`, `&nbsp;` and numeric references; any other
/// `&` stays as written.
pub(crate) fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(rest.get(..at).unwrap_or_default());
        let after = rest.get(at + 1..).unwrap_or_default();
        let decoded = after.find(';').filter(|end| *end <= 10).and_then(|end| {
            let name = after.get(..end)?;
            let letter = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => '\u{a0}',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((letter, end))
        });
        if let Some((letter, end)) = decoded {
            out.push(letter);
            rest = after.get(end + 1..).unwrap_or_default();
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nests_like_a_browser() {
        let page = "<div id=a class='x y'><p>one<p>two<br/>three</div><img src=a.png alt=\"&lt;b&gt;\">\
                    <script>if (a < b) { '</div>' }</script><!-- <div id=hidden> --><span>&#39;&amp;&#x41;</span>";
        let document = Document::parse(page);
        let div = document.by_id("a").expect("the div");
        assert!(document.has_class(div, "y") && !document.has_class(div, "x y"));
        let paragraphs: Vec<_> = document.elements(div).collect();
        assert_eq!(paragraphs.len(), 2, "a <p> closes the open one");
        assert_eq!(document.text(paragraphs[1]), "twothree");
        assert!(document.by_id("hidden").is_none(), "comments are skipped");
        let image = document.find(0, |node| document.name(node) == Some("img")).unwrap();
        assert_eq!(document.attribute(image, "alt").as_deref(), Some("<b>"));
        let span = document.find(0, |node| document.name(node) == Some("span")).unwrap();
        assert_eq!(document.text(span), "'&A", "the script's text did not end the page");
    }

    #[test]
    fn stray_end_tags_and_text_brackets_are_harmless() {
        let document = Document::parse("<div id=a>1 < 2</span></div><div id=b>x</div>");
        let a = document.by_id("a").unwrap();
        assert_eq!(document.text(a), "1 < 2");
        assert_eq!(document.elements(0).count(), 2, "the stray </span> closed nothing");
        assert_eq!(decode_entities("a & b &bogus; &#65"), "a & b &bogus; &#65");
    }

    #[test]
    fn a_textarea_keeps_its_text_as_written() {
        let document =
            Document::parse("<textarea name=content>**a** <b>\n&lt;x&gt;</textarea><p>after</p>");
        let area = document.find(0, |node| document.name(node) == Some("textarea")).unwrap();
        assert_eq!(document.raw_text(area), "**a** <b>\n<x>");
        assert_eq!(document.elements(0).count(), 2);
    }
}
