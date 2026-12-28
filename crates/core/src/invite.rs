//! What users enter to say where to connect.

use beamspeak_protocol::{CONTACT_MARK, INVITE_MARK};

/// Reads what users enter as a server: its address, with or without a scheme,
/// or an invite link. Returns its URL and the invite's code.
pub fn parse_server(text: &str) -> (String, Option<String>) {
    let (server, code) = match text.trim().split_once(INVITE_MARK) {
        Some((server, code)) => (server, Some(code.to_string())),
        None => (text.trim(), None),
    };
    let server = server.trim_end_matches('/');
    let url = match server.split_once("://") {
        Some(("https", host)) => format!("wss://{host}"),
        Some(("http", host)) if beamspeak_protocol::account_address(server).is_some() => {
            format!("ws://{host}")
        }
        None if !server.is_empty() => format!("wss://{server}"),
        _ => server.into(),
    };
    (url, code)
}

/// The code in a link that asks someone to be a contact, if this is one.
pub fn parse_contact(text: &str) -> Option<&str> {
    let (_, code) = text.trim().split_once(CONTACT_MARK)?;
    (!code.is_empty()).then_some(code)
}

/// How many servers clients remember.
const REMEMBERED: usize = 6;

/// Puts a server before those where the user was earlier.
pub fn put_first(servers: &mut Vec<String>, server: &str) {
    servers.retain(|it| it != server);
    servers.insert(0, server.into());
    servers.truncate(REMEMBERED);
}

#[cfg(test)]
mod tests {
    use beamspeak_protocol::invite_link as link;

    use super::*;

    #[test]
    fn the_latest_servers_are_remembered_once() {
        let mut servers = Vec::new();
        for server in ["a", "b", "a", "c"] {
            put_first(&mut servers, server);
        }
        assert_eq!(servers, ["c", "a", "b"]);
        for number in 0..9 {
            put_first(&mut servers, &number.to_string());
        }
        assert_eq!(servers.len(), REMEMBERED);
    }

    #[test]
    fn contact_links_are_told_apart() {
        let link = beamspeak_protocol::contact_link("https://id.example/", "c0de");
        assert_eq!(link, "https://id.example/#contact=c0de");
        assert_eq!(parse_contact(&link), Some("c0de"));
        assert_eq!(parse_contact("https://a.example/#invite=1"), None);
    }

    #[test]
    fn links_lead_back_to_the_server() {
        for url in ["wss://a.example", "ws://127.0.0.1:8080"] {
            let parsed = parse_server(&link(url, "c0de"));
            assert_eq!(parsed, (url.into(), Some("c0de".into())));
        }
        assert_eq!(link("wss://a.example", "1"), "https://a.example/#invite=1");
        assert_eq!(parse_server(" a.example/ ").0, "wss://a.example");
        assert_eq!(parse_server("ws://b:1").0, "ws://b:1");
        assert_eq!(parse_server("http://[::1]:8080/").0, "ws://[::1]:8080");
        assert_eq!(parse_server("http://remote").0, "http://remote");
        assert_eq!(parse_server("").0, "");
    }
}
