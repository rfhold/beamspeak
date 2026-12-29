//! A relay controlled by lines of text, for testing with browsers:
//!
//! - `join ID SDP` prints the answer. Line breaks in SDP are written as `\n`.
//! - `place ID X` puts a player somewhere along a line.
//! - `join-video ID SDP` is the same for what people share.
//! - `share ID PLACE VIDEO` numbers what someone shares.
//! - `watch ID VIDEO SIZE` with the size `full`, `small` or `none`.

use std::io::stdin;
use std::net::IpAddr;

use anyhow::{Context, Result, bail};
use beamspeak_relay::{Config, Place, Relay, Rules, Size, Video};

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
    let video = Video::start((address, 0).into())?;
    for line in stdin().lines() {
        let line = line?;
        let mut words = line.splitn(3, ' ');
        let mut word = || words.next().context("missing word");
        let (command, id, rest) = (word()?, word()?.parse()?, word()?);
        let offer = || rest.replace("\\n", "\r\n");
        let tell = |answer: String| println!("{}", answer.replace("\r\n", "\\n"));
        let pair = || rest.split_once(' ').context("missing word");
        match command {
            "join" => tell(relay.join(id, &offer())?),
            "join-video" => tell(video.join(id, &offer())?),
            "place" => {
                let position = [rest.parse()?, 0.0, 0.0];
                relay.update(|crowd| crowd.place(id, Place { room: 0, position }));
            }
            "share" => {
                let (place, number) = pair()?;
                video.share(id, place.parse()?, number.parse()?);
            }
            "watch" => {
                let (number, size) = pair()?;
                let size = match size {
                    "full" => Some(Size::Full),
                    "small" => Some(Size::Small),
                    _ => None,
                };
                video.watch(id, number.parse()?, size);
            }
            _ => bail!("unknown command {command}"),
        }
    }
    Ok(())
}
