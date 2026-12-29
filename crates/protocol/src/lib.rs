//! BeamSpeak wire format.
//!
//! Everything under `src/gen` is generated from `proto/` by `buf generate`.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::ops::Range;

mod generated {
    include!("gen/mod.rs");
}

pub use generated::beamspeak::v1::*;
pub use prost::Message;
pub use prost::bytes::Bytes;

pub use envelope::Body;
pub use rtc_signal::Signal;

pub const VERSION: u32 = 7;
pub const MAX_PREKEYS: usize = 100;
pub const SHARE_BATCH: usize = 16;
/// Private history and unused public prekeys each last thirty days.
pub const PRIVATE_SECONDS: u64 = 30 * 24 * 60 * 60;

pub fn key_request_payload(request: &KeyRequest) -> Vec<u8> {
    let mut unsigned = request.clone();
    unsigned.signature = Default::default();
    [b"beamspeak-keys-v1\0".as_slice(), &unsigned.encode_to_vec()].concat()
}

pub fn contact_request_payload(request: &ContactRequest) -> Vec<u8> {
    let mut unsigned = request.clone();
    unsigned.signature = Default::default();
    [
        b"beamspeak-contacts-v1\0".as_slice(),
        &unsigned.encode_to_vec(),
    ]
    .concat()
}

/// The purpose for which the account service seals a [`Consent`].
pub const CONSENT: &str = "consent";

/// Comes before the code in the link that asks someone to be a contact.
pub const CONTACT_MARK: &str = "#contact=";

/// What to send someone who may ask to be a contact. The page behind it belongs
/// to the account service.
pub fn contact_link(accounts: &str, code: &str) -> String {
    format!("{}/{CONTACT_MARK}{code}", accounts.trim_end_matches('/'))
}

/// How the codes of invites to a single channel begin.
pub const CHANNEL_CODE: &str = "ch-";

/// The longest message a server accepts.
pub const MAX_TEXT_BYTES: usize = 4096;
pub const MAX_ALIAS_CHARS: usize = 32;
/// How many files a message can have, each with a preview.
pub const MAX_FILES: usize = 10;
/// The most bytes that a [`File`] can have before it is encrypted.
pub const MAX_FILE_BYTES: u64 = 25 * 1024 * 1024;
/// Files are encrypted and sent in pieces of this size, other than the last.
pub const FILE_PIECE_BYTES: usize = 64 * 1024;
/// What encryption adds to each piece.
pub const FILE_TAG_BYTES: usize = 16;

/// The size of an encrypted [`File`].
pub fn sealed_file_bytes(size: u64) -> u64 {
    let room = (FILE_PIECE_BYTES - FILE_TAG_BYTES) as u64;
    size + size.div_ceil(room).max(1) * FILE_TAG_BYTES as u64
}

/// The most people whom one invite can let in.
pub const MAX_INVITED: u32 = 100;

impl Envelope {
    pub fn new(request_id: u64, body: Body) -> Self {
        Self {
            request_id,
            body: Some(body),
        }
    }
}

/// The bytes a client signs to answer a login challenge. `gateway` is empty
/// unless the login goes through one.
pub fn login_payload(address: &str, gateway: &str, challenge: &[u8], public_key: &[u8]) -> Vec<u8> {
    let mut payload = b"beamspeak-auth-v3\0".to_vec();
    for field in [address.as_bytes(), gateway.as_bytes(), challenge] {
        payload.extend((field.len() as u32).to_be_bytes());
        payload.extend(field);
    }
    payload.extend(public_key);
    payload
}

/// The bytes a service signs to issue a pass.
pub fn pass_payload(pass: &[u8]) -> Vec<u8> {
    [b"beamspeak-pass-v1\0", pass].concat()
}

/// Comes before the code in the links that [`invite_link`] makes.
pub const INVITE_MARK: &str = "#invite=";

/// What to send someone, to let them into the server at `url`. For servers
/// with TLS, the page behind it is the browser client.
pub fn invite_link(url: &str, code: &str) -> String {
    let url = url.trim_end_matches('/');
    let page = match url.strip_prefix("wss://") {
        Some(host) => format!("https://{host}"),
        None => url.into(),
    };
    format!("{page}/{INVITE_MARK}{code}")
}

/// What is allowed of an alias. Servers accept only what this leaves alone.
pub fn clean_alias(text: &str) -> String {
    // `#` sets apart what clients add. The rest is invisible or changes the
    // direction of text, which could make one name look like another.
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '#' | '\u{ad}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{3164}'
                | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
                | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
    };
    let shown: String = text.chars().filter(|c| !hidden(*c)).collect();
    let words: Vec<&str> = shown.split_whitespace().collect();
    let short: String = words.join(" ").chars().take(MAX_ALIAS_CHARS).collect();
    short.trim_end().into()
}

/// Whether an account or an agent can have this name. Unlike an alias it is
/// typed by others, to mention someone.
pub fn is_name(text: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    let ends = |byte: Option<&u8>| byte.is_some_and(u8::is_ascii_alphanumeric);
    (2..=MAX_ALIAS_CHARS).contains(&text.len())
        && text.bytes().all(plain)
        && ends(text.as_bytes().first())
        && ends(text.as_bytes().last())
}

/// The handles that a text mentions, without the `@` in front: `NAME` for a
/// person, `NAME/AGENT` for an agent of theirs.
pub fn mentions(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    for range in find_mentions(text) {
        let handle = &text[range][1..];
        if !found.contains(&handle) {
            found.push(handle);
        }
    }
    found
}

/// Where a text mentions someone, each with the `@` in front.
pub fn find_mentions(text: &str) -> Vec<Range<usize>> {
    // Up to the end of the name that starts at `from`.
    let name = |from: usize| {
        let rest = &text[from..];
        let word = &rest[..rest.find(|c| !in_name(c)).unwrap_or(rest.len())];
        let word = word.trim_end_matches(['-', '_']);
        is_name(word).then_some(from + word.len())
    };
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find('@') {
        let start = from + at;
        from = start + 1;
        if !can_mention_after(&text[..start]) {
            continue;
        }
        let Some(mut end) = name(from) else {
            continue;
        };
        if text[end..].starts_with('/')
            && let Some(agent) = name(end + 1)
        {
            end = agent;
        }
        from = end;
        found.push(start..end);
    }
    found
}

/// What is there so far of a mention that ends with this text, without the `@`.
pub fn open_mention(text: &str) -> Option<&str> {
    let (before, typed) = text.rsplit_once('@')?;
    let fits = typed.chars().all(|c| in_name(c) || c == '/');
    (fits && can_mention_after(before)).then_some(typed)
}

fn in_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_')
}

/// Whether an `@` after this is neither in an email address nor in a link.
fn can_mention_after(before: &str) -> bool {
    let word = before.rsplit(char::is_whitespace).next();
    !before.ends_with(|c: char| c.is_alphanumeric() || c == '@')
        && !word.is_some_and(|word| word.contains("://"))
}

/// The part of a server's URL that logins are bound to: `host:port`.
///
/// Turns down anything unusual, so that this cannot see another host in a URL
/// than whatever connects to it.
pub fn address(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let default_port = match scheme.to_ascii_lowercase().as_str() {
        "ws" => 80,
        "wss" => 443,
        _ => return None,
    };
    let authority = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    // The last colon of an IPv6 address is inside its brackets.
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, port.parse::<u16>().ok()?),
        _ => (authority.as_str(), default_port),
    };
    let bare = host.strip_prefix('[').and_then(|it| it.strip_suffix(']'));
    let valid = match bare {
        Some(ip) => ip.parse::<Ipv6Addr>().is_ok(),
        None => {
            let allowed = |c: char| c.is_ascii_alphanumeric() || "-._".contains(c);
            !host.is_empty() && host.chars().all(allowed)
        }
    };
    valid.then(|| format!("{host}:{port}"))
}

/// The login address of a server we can connect to. Plain WebSockets are
/// reserved for local development. Check before looking up any hostname.
pub fn connection_address(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme, "ws" | "wss")
        || url.contains(['#', '\\'])
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let authority = rest.split(['/', '?']).next()?;
    if authority.contains('+') {
        return None;
    }
    let server = address(url)?;
    let (host, port) = server.rsplit_once(':')?;
    if port == "0" {
        return None;
    }
    // Browsers also interpret shortened, octal and hexadecimal IPv4 hosts.
    let last = host.trim_end_matches('.').rsplit('.').next()?;
    if (last.bytes().all(|b| b.is_ascii_digit()) || last.starts_with("0x"))
        && host.parse::<Ipv4Addr>().is_err()
    {
        return None;
    }
    (scheme == "wss" || local_address(&server)).then_some(server)
}

/// Whether a normalized `host:port` is an explicit loopback address.
pub fn local_address(server: &str) -> bool {
    let Some((host, _)) = server.rsplit_once(':') else {
        return false;
    };
    host == "localhost"
        || host == "[::1]"
        || host.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
}

/// An account service must be an origin, with no path or credentials.
pub fn account_address(url: &str) -> Option<String> {
    let rest = url.strip_prefix("http")?;
    let (_, host) = rest.split_once("://")?;
    if host.contains(['/', '?']) {
        return None;
    }
    connection_address(&format!("ws{rest}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connections_require_tls_off_loopback() {
        for url in [
            "wss://voice.example:8443/path?key=value",
            "wss://[2001:db8::1]",
            "ws://LOCALHOST:8080/",
            "ws://127.0.0.2",
            "ws://[::1]:8080",
        ] {
            assert_eq!(connection_address(url).unwrap(), address(url).unwrap());
        }
        for url in [
            "ws://voice.example",
            "ws://10.0.0.2",
            "ws://0.0.0.0",
            "ws://[::]",
            "ws://localhost.example",
            "ws://localhost.",
            "ws://localhost@remote",
            "ws://127.1",
            "ws://0177.0.0.1",
            "ws://2130706433",
            "ws://0x7f000001",
            "ws://[0:0:0:0:0:0:0:1]",
            "ws://[::ffff:127.0.0.1]",
            "ws://localhost:+80",
            "ws://localhost:0",
            "ws://localhost\\@remote",
            "wss://user@remote",
            "wss://remote/#invite=x",
            "https://remote",
            "file://localhost",
        ] {
            assert_eq!(connection_address(url), None, "{url}");
        }
        assert_eq!(account_address("http://[::1]").as_deref(), Some("[::1]:80"));
        assert_eq!(
            account_address("https://id.example").as_deref(),
            Some("id.example:443")
        );
        for url in [
            "http://remote",
            "https://user@remote",
            "https://remote/path",
            "https://remote?x",
            "wss://remote",
        ] {
            assert_eq!(account_address(url), None, "{url}");
        }
    }

    #[test]
    fn addresses_are_what_urls_connect_to() {
        for (url, expected) in [
            ("ws://localhost:8080", "localhost:8080"),
            ("wss://Voice.Example.com/path?x#y", "voice.example.com:443"),
            ("ws://10.0.0.1", "10.0.0.1:80"),
            ("ws://[::1]:8080/", "[::1]:8080"),
            ("wss://[::1]", "[::1]:443"),
        ] {
            assert_eq!(address(url).as_deref(), Some(expected), "{url}");
        }
        for url in [
            "",
            "example.com",
            "https://example.com",
            "ws://",
            "ws://:80",
            "ws://good.example@evil.example",
            "ws://evil.example\\@good.example",
            "ws://good.example:80:81",
            "ws://good.example:99999",
            "ws://b\u{fc}cher.example",
            "ws://a b",
            "ws://[good.example]",
        ] {
            assert_eq!(address(url), None, "{url}");
        }
    }

    #[test]
    fn aliases_are_cleaned_once_and_for_all() {
        for (text, expected) in [
            ("  Ann  Lee ", "Ann Lee"),
            ("J\u{f6}rg \u{1f980}", "J\u{f6}rg \u{1f980}"),
            ("a\u{202e}b\u{200b}\n#1", "ab1"),
            (" \t", ""),
        ] {
            assert_eq!(clean_alias(text), expected);
        }
        let long = clean_alias(&format!("{} {}", "a".repeat(31), "b".repeat(9)));
        assert_eq!(long, "a".repeat(31));
        assert_eq!(clean_alias(&long), long);
    }

    #[test]
    fn login_payload_fields_cannot_be_shifted_into_each_other() {
        assert_ne!(
            login_payload("ab", "", b"c", b"key"),
            login_payload("a", "b", b"c", b"key")
        );
    }

    #[test]
    fn names_are_easy_to_type() {
        for good in ["rfhold", "Ann", "a1", "claude-code", "x_9"] {
            assert!(is_name(good), "{good}");
        }
        let long = "a".repeat(33);
        for bad in ["", "a", "a b", "a.b", "a@b", "-ab", "ab-", "Zoë", &long] {
            assert!(!is_name(bad), "{bad}");
        }
    }

    #[test]
    fn mentions_are_found_in_text() {
        for (text, expected) in [
            ("@rfhold: look", vec!["rfhold"]),
            ("ask @rfhold/claude, or @Ann.", vec!["rfhold/claude", "Ann"]),
            ("@ann/ and @bob/c/d", vec!["ann", "bob"]),
            ("(@ann) @ann", vec!["ann"]),
            ("mail me@example.com", vec![]),
            ("@ @a @@ann é@ann", vec![]),
            ("https://a.example/@ann (@bob)", vec!["bob"]),
            ("@ann-- and @ann@", vec!["ann"]),
        ] {
            assert_eq!(mentions(text), expected, "{text}");
        }
    }

    #[test]
    fn mentions_can_be_completed() {
        for (text, typed) in [
            ("@", Some("")),
            ("hi @an", Some("an")),
            ("(@ann/cl", Some("ann/cl")),
            ("hi @ann ", None),
            ("me@exa", None),
            ("https://a.example/@an", None),
            ("hi", None),
        ] {
            assert_eq!(open_mention(text), typed, "{text}");
        }
    }
}
