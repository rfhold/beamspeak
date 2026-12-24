//! What users enter to say where to connect.

use beamspeak_protocol::INVITE_MARK;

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
        None if !server.is_empty() => format!("wss://{server}"),
        _ => server.into(),
    };
    (url, code)
}

#[cfg(test)]
mod tests {
    use beamspeak_protocol::invite_link as link;

    use super::*;

    #[test]
    fn links_lead_back_to_the_server() {
        for url in ["wss://a.example", "ws://127.0.0.1:8080"] {
            let parsed = parse_server(&link(url, "c0de"));
            assert_eq!(parsed, (url.into(), Some("c0de".into())));
        }
        assert_eq!(link("wss://a.example", "1"), "https://a.example/#invite=1");
        assert_eq!(parse_server(" a.example/ ").0, "wss://a.example");
        assert_eq!(parse_server("ws://b:1").0, "ws://b:1");
        assert_eq!(parse_server("").0, "");
    }
}
