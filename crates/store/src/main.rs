//! Copies stores, for backups and for moving to other machines.

use anyhow::{Context, Result, ensure};
use beamspeak_store::{Store, copy};
use clap::Parser;

/// Copies everything that a BeamSpeak server or account service keeps
///
/// Each place is a SQLite file, or a bucket on NATS, as
/// `nats://HOST:PORT,HOST:PORT/BUCKET`.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Where to copy from. Whoever uses it can go on.
    from: String,
    /// Where to copy to. Must be empty or missing.
    to: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    let Args { from, to } = Args::parse();
    // Opening a file would create it.
    let is_there = from.contains("://") || std::path::Path::new(&from).is_file();
    ensure!(is_there, "{from} does not exist");
    let source = Store::open(&from).await.context(from)?;
    let target = Store::open(&to).await.with_context(|| to.clone())?;
    let count = copy(&source, &target).await.context(to)?;
    eprintln!("copied {count} values");
    Ok(())
}
