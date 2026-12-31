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

/// Whether this link or code offers a channel preview without a new login.
pub fn is_channel_invite(text: &str) -> bool {
    parse_server(text)
        .1
        .as_deref()
        .unwrap_or_else(|| text.trim())
        .starts_with(beamspeak_protocol::CHANNEL_CODE)
}

/// The code in a link that asks someone to be a contact, if this is one.
pub fn parse_contact(text: &str) -> Option<&str> {
    let (_, code) = text.trim().split_once(CONTACT_MARK)?;
    (!code.is_empty()).then_some(code)
}

/// How many servers clients remember.
const REMEMBERED: usize = 6;

/// A return address never includes a login link, a query or a private conversation.
fn checked_room<'a>(url: &'a str, channel: &'a str) -> Option<(&'a str, &'a str)> {
    beamspeak_protocol::connection_address(url)?;
    if url.contains('?') || channel.contains(char::is_control) || channel.len() > 128 {
        return None;
    }
    let channel = if crate::is_direct(channel)
        || channel.starts_with("inbox/")
        || channel.contains('#')
        || channel.contains("://")
    {
        ""
    } else {
        channel
    };
    Some((url, channel))
}

pub fn saved_room(record: &str) -> Option<(String, String)> {
    let (url, channel) = record.split_once('\n')?;
    let (url, channel) = checked_room(url, channel)?;
    Some((url.into(), channel.into()))
}

pub fn room_record((url, channel): (&str, &str)) -> Option<String> {
    let (server, room) = checked_room(url, channel)?;
    Some(format!("{server}\n{room}"))
}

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
    fn return_addresses_exclude_invites_and_direct_messages() {
        let home = "wss://example.test";
        let record = room_record((home, "Music room")).unwrap();
        assert_eq!(
            saved_room(&record),
            Some((home.into(), "Music room".into()))
        );
        assert_eq!(room_record((home, "direct/bob")), Some(format!("{home}\n")));
        for name in [
            "inbox/123",
            "#contact=secret",
            "https://example.test/#sign=code",
        ] {
            assert_eq!(room_record((home, name)), Some(format!("{home}\n")));
            assert_eq!(
                saved_room(&format!("{home}\n{name}")),
                Some((home.into(), String::new()))
            );
        }
        assert!(room_record((&link(home, "secret"), "music")).is_none());
        assert!(room_record(("wss://example.test/?token=secret", "")).is_none());
        assert!(saved_room("ws://remote\nmusic").is_none());
        assert!(saved_room("wss://example.test\nmusic\nother").is_none());
    }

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
