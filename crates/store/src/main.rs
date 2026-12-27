//! Copies stores, for backups and for moving to other machines.

use anyhow::{Context, Result, ensure};
use beamspeak_store::{Store, copy, import_plaintext};
use clap::Parser;

/// Copies everything that a BeamSpeak server or account service keeps
///
/// Each place is a SQLite file, or a bucket on NATS, as
/// `nats://HOST:PORT,HOST:PORT/BUCKET`, with the user in `NATS_USER` and
/// `NATS_PASSWORD` if it needs one.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Import an offline plaintext SQLite file into a new file using BEAMSPEAK_STORE_KEY.
    #[arg(long, requires = "to", conflicts_with_all = ["backup_from", "backup_to"])]
    import_plaintext: bool,
    /// Read a SQLite backup with BEAMSPEAK_BACKUP_KEY.
    #[arg(long, conflicts_with = "backup_to")]
    backup_from: bool,
    /// Write a SQLite backup with BEAMSPEAK_BACKUP_KEY.
    #[arg(long, requires = "to")]
    backup_to: bool,
    /// Where to copy from. Whoever uses it can go on.
    from: String,
    /// Where to copy to. Must be empty or missing, unless this very copy was
    /// interrupted. Without it, this fails if there is nothing to copy.
    to: Option<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let from = args.from;
    if args.import_plaintext {
        let to = args.to.context("missing destination")?;
        let count = import_plaintext(from.as_ref(), to.as_ref())?;
        eprintln!("imported {count} values");
        return Ok(());
    }
    let remote = |place: &str| place.starts_with("nats://") || place.starts_with("tls://");
    if std::env::var_os("BEAMSPEAK_BACKUP_KEY").is_some()
        && std::env::var_os("BEAMSPEAK_STORE_KEY").is_none()
    {
        ensure!(
            (args.backup_from || remote(&from))
                && (args.backup_to || args.to.as_deref().is_none_or(remote)),
            "BEAMSPEAK_STORE_KEY required for local stores with a backup key"
        );
    }
    // Opening a file would create it.
    let is_there = (!args.backup_from && remote(&from)) || std::path::Path::new(&from).is_file();
    ensure!(is_there, "{from} does not exist");
    let source = if args.backup_from {
        Store::backup(from.as_ref())?
    } else {
        Store::open(&from).await.context(from)?
    };
    let Some(to) = args.to else {
        ensure!(!source.keys("").await?.is_empty(), "there is nothing");
        return Ok(());
    };
    let target = if args.backup_to {
        Store::backup(to.as_ref())?
    } else {
        Store::open(&to).await.with_context(|| to.clone())?
    };
    let count = copy(&source, &target).await.context(to)?;
    eprintln!("copied {count} values");
    Ok(())
}
