//! Signing in at the service where a server's users have their accounts.

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, Envelope, Message};

/// What the service gives to a device that is signed in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grant {
    pub pass: Vec<u8>,
    /// One address each. Only these go to other people.
    pub proofs: Vec<Vec<u8>>,
    /// What the account is called. Empty if it has no name.
    pub name: String,
    /// The account service's public signing key, obtained over HTTPS.
    pub issuer: [u8; 32],
    pub prekeys: usize,
}

impl Grant {
    pub(crate) fn proof(&self, address: &str) -> Option<&[u8]> {
        self.proofs.iter().find_map(|proof| {
            let signed = pb::SignedPass::decode(&proof[..]).ok()?;
            let pass = pb::Pass::decode(signed.pass).ok()?;
            (pass.servers == [address]).then_some(proof.as_slice())
        })
    }
}

/// Why there is no pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PassProblem {
    /// The service does not know this device. The user has to sign in.
    SignedOut,
    Blocked,
    Failed(String),
}

/// Whether to talk to the service at `url`, as named by the server at
/// `server`. Only servers on this machine may send clients to this machine.
pub(crate) fn is_usable(url: &str, server: &str) -> bool {
    let Some(service) = pb::account_address(url) else {
        return false;
    };
    let host = service.rsplit_once(':').unwrap().0.trim_end_matches('.');
    let local = host == "localhost"
        || host.ends_with(".localhost")
        || service
            .parse::<std::net::SocketAddr>()
            .is_ok_and(|addr| addr.ip().to_canonical().is_loopback());
    !local || pb::local_address(server)
}

/// Whether this pass is of any use at the server at `address`. It is nobody
/// else's business.
pub(crate) fn is_for(pass: &[u8], address: &str) -> bool {
    let signed = pb::SignedPass::decode(pass);
    let pass = signed.and_then(|signed| pb::Pass::decode(signed.pass));
    pass.is_ok_and(|pass| pass.servers.iter().any(|server| server == address))
}

/// What to send to a server to learn with [`accounts_in`] who admits its users,
/// without logging in.
pub fn greeting(key: &[u8; 32]) -> Vec<u8> {
    let hello = pb::ClientHello {
        supported_versions: vec![pb::VERSION],
        capabilities: Vec::new(),
        public_key: key.to_vec().into(),
    };
    Envelope::new(1, Body::ClientHello(hello)).encode_to_vec()
}

/// The account service in the answer of the server at `url`. Empty if it has
/// none, `None` if this is no answer or the service must not be used.
pub fn accounts_in(answer: &[u8], url: &str) -> Option<String> {
    let server = pb::connection_address(url)?;
    match Envelope::decode(answer).ok()?.body? {
        Body::ServerHello(hello) => {
            let usable = hello.accounts.is_empty() || is_usable(&hello.accounts, &server);
            usable.then_some(hello.accounts)
        }
        _ => None,
    }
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
        assert!(is_usable("http://[::1]:80", "[::1]:8080"));
        for bad in [
            "",
            "http://id.example",
            "http://localhost:80",
            "https://127.0.0.1:8080",
            "https://[::1]",
            "https://[::ffff:127.0.0.1]",
            "https://localhost.",
            "https://test.localhost",
            "https://127.1",
            "https://2130706433",
            "https://id.example/path",
            "https://me@id.example",
            "file:///etc/passwd",
        ] {
            assert!(!is_usable(bad, far), "{bad}");
        }
    }

    #[test]
    fn answers_name_the_service() {
        let answer = |accounts: &str| {
            let hello = pb::ServerHello {
                accounts: accounts.into(),
                ..Default::default()
            };
            Envelope::new(1, Body::ServerHello(hello)).encode_to_vec()
        };
        let ask = |accounts| accounts_in(&answer(accounts), "wss://voice.example");
        assert_eq!(ask("https://id.example").unwrap(), "https://id.example");
        assert_eq!(ask("").unwrap(), "");
        assert_eq!(ask("http://localhost:80"), None);
        assert_eq!(
            accounts_in(&answer("https://id.example"), "ws://voice.example"),
            None
        );
        assert_eq!(
            accounts_in(&greeting(&[1; 32]), "wss://voice.example"),
            None
        );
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
