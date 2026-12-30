//! Runs the account service, and helps those who run it.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use beamspeak_accounts::{Account, Config, Store, app, fetch, hex, load_issuer};
use beamspeak_store::Turn;
use clap::{Args, Parser, Subcommand};

/// Accounts with passkeys, for the users of BeamSpeak servers
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Directory for the accounts.
    #[arg(long, default_value = ".", global = true)]
    data: PathBuf,

    /// Keep them here instead: in another SQLite file, or on NATS, as
    /// `nats://HOST:PORT,HOST:PORT/BUCKET`. Those in the directory are taken
    /// over once.
    #[arg(long, value_name = "PLACE", global = true)]
    store: Option<String>,

    /// The key that signs passes, which is created if missing. Whoever has it
    /// can be anyone. [default: issuer.key beside the accounts]
    #[arg(long, value_name = "FILE", global = true)]
    issuer_key: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Subcommand)]
enum Command {
    Serve(Serve),
    /// Print the key that servers need as their `--trust-issuer`.
    PublicKey,
    /// List everyone.
    List,
    /// Print a link with which someone can add a passkey to their account. Make
    /// sure that it is theirs.
    Recover {
        /// Name, or the start of the id.
        account: String,
        /// Where browsers find this service.
        #[arg(long, value_parser = parse_origin)]
        url: String,
    },
    /// Keep an account out of all servers, within 15 minutes.
    Block {
        account: String,
    },
    Unblock {
        account: String,
    },
}

/// Run the service. It needs a TLS proxy in front, except on localhost.
#[derive(Args)]
struct Serve {
    #[arg(default_value = "127.0.0.1:8082", value_parser = parse_listener)]
    addr: SocketAddr,

    /// Where browsers find this service, such as `https://id.example.com`.
    #[arg(long, value_parser = parse_origin)]
    url: String,

    /// The domain that passkeys belong to, such as `example.com`. Changing it
    /// makes all of them useless.
    #[arg(long)]
    domain: String,

    /// A server to make passes for, such as `wss://voice.example.com`. May be
    /// repeated.
    #[arg(long = "server", value_name = "URL", required = true, value_parser = parse_server)]
    servers: Vec<String>,
}

fn parse_origin(url: &str) -> Result<String, &'static str> {
    let url = url.trim_end_matches('/');
    beamspeak_protocol::account_address(url)
        .ok_or("expected an HTTPS origin or local HTTP origin")?;
    Ok(url.into())
}

fn parse_server(url: &str) -> Result<String, &'static str> {
    let url = url.trim_end_matches('/');
    beamspeak_protocol::connection_address(url)
        .ok_or("expected wss://HOST or ws:// on loopback")?;
    Ok(url.into())
}

fn parse_listener(input: &str) -> Result<SocketAddr, &'static str> {
    input
        .parse::<SocketAddr>()
        .ok()
        .filter(|addr| {
            addr.ip().is_loopback()
                || matches!(addr.ip(), std::net::IpAddr::V4(ip) if ip.is_private()
                    && std::env::var("BEAMSPEAK_TLS_GATEWAY_POD_IP").ok() == Some(ip.to_string()))
        })
        .ok_or("bind to loopback and use a local TLS reverse proxy for remote clients")
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let issuer = || {
        let path = cli.issuer_key.clone();
        let path = path.unwrap_or_else(|| cli.data.join("issuer.key"));
        load_issuer(&path).with_context(|| path.display().to_string())
    };
    let place = match &cli.store {
        Some(place) => place.clone(),
        None => {
            let path = cli.data.join("accounts.sqlite");
            path.to_str().context("the directory's name")?.into()
        }
    };
    let old = cli.data.join("accounts.db");
    let store = || Store::open(&place, &old);
    match cli.command {
        Command::PublicKey => println!("{}", hex(issuer()?.public_key().as_bytes())),
        Command::Serve(args) => {
            if !args.addr.ip().is_loopback()
                && (!args.url.starts_with("https://")
                    || args.servers.iter().any(|url| !url.starts_with("wss://")))
            {
                anyhow::bail!("gateway listeners require HTTPS and WSS");
            }
            if args.url.starts_with("https://")
                || args.servers.iter().any(|url| url.starts_with("wss://"))
            {
                beamspeak_store::Store::require_encryption(&place)?;
            }
            let config = Config {
                url: args.url,
                domain: args.domain,
                servers: args.servers,
                issuer: issuer()?,
                fetch: Arc::new(fetch),
            };
            let store = store().await?;
            // Sign-ins that are under way are only in memory.
            let mut turn = Turn::wait(Some(store.values())).await;
            let serve = async {
                let app = app(config, store.clone())?;
                let listener = tokio::net::TcpListener::bind(args.addr).await?;
                println!("accounts: http://{}", listener.local_addr()?);
                Ok(axum::serve(listener, app).await?)
            };
            let result = tokio::select! {
                result = serve => result,
                result = turn.over() => result,
            };
            turn.end().await;
            result?;
        }
        Command::List => {
            for account in store().await?.accounts().await? {
                let Account { id, name, .. } = &account;
                let blocked = if account.blocked { " (blocked)" } else { "" };
                let named = if account.named {
                    ""
                } else {
                    " (has to choose a name)"
                };
                println!("{} {name}{named}{blocked}", hex(id));
            }
        }
        Command::Recover { account, url } => {
            let store = store().await?;
            let account = find(&store, &account).await?;
            let code = store
                .add_recovery(&account.id, SystemTime::now() + DAY)
                .await?;
            println!("For {}, once, within a day:", account.name);
            println!("{url}/#recover={code}");
        }
        Command::Block { account } => block(&store().await?, &account, true).await?,
        Command::Unblock { account } => block(&store().await?, &account, false).await?,
    }
    Ok(())
}

async fn block(store: &Store, account: &str, blocked: bool) -> Result<()> {
    let account = find(store, account).await?;
    store.block(&account.id, blocked).await
}

async fn find(store: &Store, text: &str) -> Result<Account> {
    let mut found = store.accounts().await?;
    found.retain(|it| it.name == text || text.len() >= 8 && hex(&it.id).starts_with(text));
    match <[Account; 1]>::try_from(found) {
        Ok([account]) => Ok(account),
        Err(found) if found.is_empty() => bail!("nobody goes by {text}; see `list`"),
        Err(_) => bail!("several people go by {text}, so use the id; see `list`"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_service_accepts_only_secure_public_urls() {
        assert!(parse_listener("127.0.0.1:8082").is_ok());
        assert!(parse_listener("[::]:8082").is_err());
        assert!(parse_server("ws://remote").is_err());
        assert!(parse_server("wss://remote").is_ok());
        assert!(parse_origin("http://remote").is_err());
        assert!(parse_origin("http://[::1]:8082").is_ok());
        assert_eq!(
            parse_origin("https://id.example/").unwrap(),
            "https://id.example"
        );
        assert!(
            Cli::try_parse_from(["accounts", "recover", "someone", "--url", "http://remote"])
                .is_err()
        );
    }
}
