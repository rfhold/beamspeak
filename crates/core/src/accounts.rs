//! Signing in at the service where a server's users have their accounts.

use beamspeak_protocol as pb;
use beamspeak_protocol::Message;

/// What the service gives to a device that is signed in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grant {
    pub pass: Vec<u8>,
    /// What the account is called. Empty if it has no name.
    pub name: String,
}

/// Why there is no pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PassProblem {
    /// The service does not know this device. The user has to sign in.
    SignedOut,
    Failed(String),
}

/// Whether to talk to the service at `url`, as named by the server at
/// `server`. Only servers on this machine may send clients to this machine.
pub(crate) fn is_usable(url: &str, server: &str) -> bool {
    let plain = |host: &str| !host.is_empty() && !host.contains(['/', '?', '#', '@', '\\', ' ']);
    let is_local = |host: &str| {
        let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
        name == "localhost" || name == "127.0.0.1"
    };
    match url.split_once("://") {
        Some(("https", host)) => plain(host) && (!is_local(host) || is_local(server)),
        Some(("http", host)) => plain(host) && is_local(host) && is_local(server),
        _ => false,
    }
}

/// Whether this pass is of any use at the server at `address`. It is nobody
/// else's business.
pub(crate) fn is_for(pass: &[u8], address: &str) -> bool {
    let signed = pb::SignedPass::decode(pass);
    let pass = signed.and_then(|signed| pb::Pass::decode(signed.pass));
    pass.is_ok_and(|pass| pass.servers.iter().any(|server| server == address))
}

/// The page where the user links the device with this key to their account.
/// Then it goes to `back`, with a code added at the end. Whoever was `invited`
/// probably has no account yet.
pub fn sign_in_link(
    accounts: &str,
    key: &str,
    back: &str,
    device: &str,
    alias: &str,
    invited: bool,
) -> String {
    let escape = |text: &str| -> String {
        let escape = |byte: u8| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => char::from(byte).into(),
            _ => format!("%{byte:02X}"),
        };
        text.bytes().map(escape).collect()
    };
    let (back, device, alias) = (escape(back), escape(device), escape(alias));
    let invited = if invited { "&invited" } else { "" };
    format!("{accounts}/#key={key}&return={back}&device={device}&name={alias}{invited}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_cannot_send_clients_just_anywhere() {
        let far = "voice.example:443";
        assert!(is_usable("https://id.example", far));
        assert!(is_usable("https://id.example:8443", far));
        assert!(is_usable("http://localhost:80", "127.0.0.1:8080"));
        for bad in [
            "",
            "http://id.example",
            "http://localhost:80",
            "https://127.0.0.1:8080",
            "https://id.example/path",
            "https://me@id.example",
            "file:///etc/passwd",
        ] {
            assert!(!is_usable(bad, far), "{bad}");
        }
    }

    #[test]
    fn links_escape_what_they_carry() {
        assert_eq!(
            sign_in_link(
                "https://id.example",
                "ab",
                "http://127.0.0.1:1/?code=",
                "a&b",
                "\u{f6}",
                true
            ),
            "https://id.example/#key=ab&return=http%3A%2F%2F127.0.0.1%3A1%2F%3Fcode%3D\
             &device=a%26b&name=%C3%B6&invited"
        );
    }
}
