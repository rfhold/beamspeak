//! What every client allows in messages.

use beamspeak_protocol::find_mentions;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd, TextMergeWithOffset};

/// How far Markdown may be nested. Drawing it is recursive, so without a limit
/// one message could exhaust the stack.
const MAX_DEPTH: usize = 20;

/// Reads a message, unless it is nested absurdly deep. Show those as they are.
pub fn markdown(text: &str) -> Option<Parser<'_>> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS;
    let mut depth = 0;
    // This parser is not recursive itself.
    let deep = Parser::new_ext(text, options).any(|event| {
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth -= 1,
            _ => {}
        }
        depth > MAX_DEPTH
    });
    (!deep).then(|| Parser::new_ext(text, options))
}

/// What links begin with that [`link_mentions`] makes.
pub const MENTION: &str = "mention:";

/// Makes links of the mentions in a message, for software that reads the
/// Markdown by itself. Those in code and in other links stay as they are.
pub fn link_mentions(text: &str) -> String {
    let Some(events) = markdown(text) else {
        return text.into();
    };
    let mut linked = String::new();
    let mut done = 0;
    let mut verbatim = 0;
    for (event, range) in TextMergeWithOffset::new(events.into_offset_iter()) {
        match event {
            Event::Start(Tag::CodeBlock(_) | Tag::Link { .. } | Tag::Image { .. }) => verbatim += 1,
            Event::End(TagEnd::CodeBlock | TagEnd::Link | TagEnd::Image) => verbatim -= 1,
            // It differs where something is escaped.
            Event::Text(words) if verbatim == 0 && text[range.clone()] == *words => {
                for mention in find_mentions(&words) {
                    let (start, end) = (range.start + mention.start, range.start + mention.end);
                    let name = &text[start..end];
                    linked += &text[done..start];
                    linked += &format!("[{name}]({MENTION}{})", &name[1..]);
                    done = end;
                }
            }
            _ => {}
        }
    }
    linked + &text[done..]
}

/// Whether a link leads to the web. Others may run code or open local files.
pub fn is_web(url: &str) -> bool {
    let scheme = url.split_once("://").map(|(scheme, _)| scheme);
    scheme.is_some_and(|scheme| {
        ["http", "https"]
            .iter()
            .any(|web| scheme.eq_ignore_ascii_case(web))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_absurd_nesting_is_refused() {
        assert!(markdown("> 1. a\n>    - b\n>      - *c **d***\n").is_some());
        for (open, close) in [(">", ""), ("1. ", ""), ("*a ", " a*"), ("![", "](a)")] {
            let text = [&open.repeat(50), "x", &close.repeat(50)].concat();
            assert!(markdown(&text).is_none(), "{text}");
        }
    }

    #[test]
    fn mentions_become_links_but_not_in_code() {
        let text = "**@ann**, `@ann`\n\n- [@ann](https://a.example) @a_b/c-d!\n\n```\n@ann\n```";
        let linked = "**[@ann](mention:ann)**, `@ann`\n\n\
                      - [@ann](https://a.example) [@a_b/c-d](mention:a_b/c-d)!\n\n```\n@ann\n```";
        assert_eq!(link_mentions(text), linked);
    }

    #[test]
    fn links_lead_only_to_the_web() {
        assert!(is_web("https://example.com"));
        assert!(is_web("HTTP://example.com"));
        for url in [
            "javascript:alert(1)//://",
            "file:///etc/passwd",
            "data:text/html,x",
            "/x",
        ] {
            assert!(!is_web(url), "{url}");
        }
    }
}
