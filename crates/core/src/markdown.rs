//! What every client allows in messages.

use pulldown_cmark::{Event, Options, Parser};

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
