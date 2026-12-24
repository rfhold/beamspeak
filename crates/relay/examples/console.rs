//! A relay controlled by lines of text, for testing with browsers:
//!
//! - `join ID SDP` prints the answer. Line breaks in SDP are written as `\n`.
//! - `place ID X` puts a player somewhere along a line.

use std::io::stdin;
use std::net::IpAddr;

use anyhow::{Context, Result};
use beamspeak_relay::{Config, Place, Relay, Rules};

fn main() -> Result<()> {
    let address: IpAddr = std::env::args().nth(1).context("which address?")?.parse()?;
    let relay = Relay::start(Config {
        address,
        port: 0,
        workers: 2,
        rules: Rules {
            range: 10.0,
            slots: 2,
        },
    })?;
    for line in stdin().lines() {
        let line = line?;
        let mut words = line.splitn(3, ' ');
        let mut word = || words.next().context("missing word");
        let (command, id, rest) = (word()?, word()?.parse()?, word()?);
        if command == "join" {
            let answer = relay.join(id, &rest.replace("\\n", "\r\n"))?;
            println!("{}", answer.replace("\r\n", "\\n"));
        } else {
            let position = [rest.parse()?, 0.0, 0.0];
            relay.update(|crowd| crowd.place(id, Place { room: 0, position }));
        }
    }
    Ok(())
}
