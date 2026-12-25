//! Turns messages into elements, one by one. No markup from anyone else is
//! ever parsed as HTML.

use beamspeak_core::{find_mentions, is_web, markdown};
use pulldown_cmark::{CodeBlockKind, Event, Tag, TagEnd, TextMergeStream};
use web_sys::Element;

use crate::dom::{create, set};

/// `own` is the user's handle if this mentions them.
pub fn draw(text: &str, own: Option<&str>) -> Element {
    let body = create("div", "body");
    let Some(events) = markdown(text) else {
        body.set_class_name("body plain");
        body.set_text_content(Some(text));
        return body;
    };
    let mut writer = Writer {
        own,
        open: vec![body.clone()],
        cell: "td",
        verbatim: false,
    };
    for event in TextMergeStream::new(events) {
        writer.write(event);
    }
    body
}

struct Writer<'a> {
    own: Option<&'a str>,
    /// The elements around the next one, the innermost last.
    open: Vec<Element>,
    /// What cells of the current table row are.
    cell: &'static str,
    /// Whether addresses are left alone, as in code and links.
    verbatim: bool,
}

impl Writer<'_> {
    fn write(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => {
                if let TagEnd::CodeBlock | TagEnd::Link | TagEnd::Image = tag {
                    self.verbatim = false;
                }
                self.open.pop();
            }
            Event::Text(text) if self.verbatim => self.text(&text),
            Event::Text(text) => self.linked_text(&text),
            Event::Code(text) => self.leaf("code", &text),
            Event::Html(text) | Event::InlineHtml(text) => self.text(&text),
            Event::FootnoteReference(name) => self.leaf("sup", &name),
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => self.leaf("br", ""),
            Event::Rule => self.leaf("hr", ""),
            Event::TaskListMarker(done) => self.text(if done { "\u{2611} " } else { "\u{2610} " }),
            Event::InlineMath(text) | Event::DisplayMath(text) => self.text(&text),
        }
    }

    fn start(&mut self, tag: Tag) {
        let element = match tag {
            Tag::Paragraph => create("p", ""),
            Tag::Heading { level, .. } => {
                let heading = create("p", "heading");
                set(&heading, "role", "heading");
                // Below the headings of the page itself.
                set(&heading, "aria-level", &(level as u8 + 2).to_string());
                set(&heading, "data-level", &(level as u8).to_string());
                heading
            }
            Tag::BlockQuote(_) => create("blockquote", ""),
            Tag::CodeBlock(kind) => {
                self.verbatim = true;
                let block = create("pre", "");
                if let CodeBlockKind::Fenced(language) = kind
                    && !language.is_empty()
                {
                    set(&block, "data-language", &language);
                }
                block
            }
            Tag::List(Some(start)) => {
                let list = create("ol", "");
                set(&list, "start", &start.to_string());
                list
            }
            Tag::List(None) => create("ul", ""),
            Tag::Item => create("li", ""),
            Tag::Table(_) => create("table", ""),
            Tag::TableHead => {
                self.cell = "th";
                create("tr", "")
            }
            Tag::TableRow => {
                self.cell = "td";
                create("tr", "")
            }
            Tag::TableCell => create(self.cell, ""),
            Tag::Emphasis => create("em", ""),
            Tag::Strong => create("strong", ""),
            Tag::Strikethrough => create("s", ""),
            Tag::Link { dest_url, .. } => {
                self.verbatim = true;
                link(&dest_url)
            }
            // Loading it would tell its author who is reading.
            Tag::Image { .. } => {
                self.verbatim = true;
                create("span", "image")
            }
            _ => create("div", ""),
        };
        self.add(&element);
        self.open.push(element);
    }

    fn add(&self, element: &Element) {
        let parent = self.open.last().expect("the body stays open");
        parent.append_child(element).expect("a new element");
    }

    fn text(&self, text: &str) {
        let parent = self.open.last().expect("the body stays open");
        parent.append_with_str_1(text).expect("text fits anywhere");
    }

    fn leaf(&self, tag: &str, text: &str) {
        let element = create(tag, "");
        element.set_text_content(Some(text));
        self.add(&element);
    }

    /// Makes links of bare web addresses.
    fn linked_text(&self, mut text: &str) {
        while let Some((before, address, after)) = find_address(text) {
            self.words(before);
            let link = link(address);
            link.set_text_content(Some(address));
            self.add(&link);
            text = after;
        }
        self.words(text);
    }

    /// Makes mentions stand out, above all those of the user.
    fn words(&self, text: &str) {
        let mut done = 0;
        for range in find_mentions(text) {
            self.text(&text[done..range.start]);
            let name = &text[range.clone()];
            let is_own = self
                .own
                .is_some_and(|own| name[1..].eq_ignore_ascii_case(own));
            let mention = create("span", if is_own { "mention you" } else { "mention" });
            mention.set_text_content(Some(name));
            self.add(&mention);
            done = range.end;
        }
        self.text(&text[done..]);
    }
}

fn link(url: &str) -> Element {
    if !is_web(url) {
        return create("span", "");
    }
    let link = create("a", "");
    set(&link, "href", url);
    // People should see where a link leads, whatever its text claims.
    set(&link, "title", url);
    set(&link, "target", "_blank");
    set(&link, "rel", "noopener noreferrer");
    link
}

/// Splits around the first web address.
fn find_address(text: &str) -> Option<(&str, &str, &str)> {
    let start = ["https://", "http://"].iter().filter_map(|s| text.find(s));
    let start = start.min()?;
    let rest = &text[start..];
    let end = rest.find(|c: char| c.is_whitespace() || "<>\"".contains(c));
    let address = &rest[..end.unwrap_or(rest.len())];
    // Punctuation after an address belongs to the sentence.
    let address = address.trim_end_matches(|c| ".,;:!?'".contains(c));
    let address = match address.strip_suffix(')') {
        Some(inside) if !inside.contains('(') => inside,
        _ => address,
    };
    Some((&text[..start], address, &rest[address.len()..]))
}
