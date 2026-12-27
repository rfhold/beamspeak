use std::collections::HashSet;

use anyhow::{Context, Result, ensure};
use beamspeak_core::{Destination, parse_server};
use beamspeak_protocol::{address, connection_address};
use serde::{Deserialize, Serialize};

use crate::plan::Side;

const MAX_FLOORS: usize = 100;
const MAX_ROOMS: usize = 12;
const MAX_NAME: usize = 64;

/// Which servers are in the tower, and where.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    /// From the ground up.
    pub floors: Vec<Floor>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Floor {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<Site>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<Site>,
}

/// One server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Site {
    pub name: String,
    pub url: String,
    /// The channel for its lobby and corridor.
    #[serde(default = "lobby")]
    pub lobby: String,
    /// The channels for its rooms, nearest to the lift first.
    #[serde(default)]
    pub rooms: Vec<String>,
}

fn lobby() -> String {
    "lobby".into()
}

/// A place for one server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Slot {
    pub floor: usize,
    pub side: Side,
}

impl Layout {
    pub fn parse(json: &[u8]) -> Result<Self> {
        let layout: Self = serde_json::from_slice(json)?;
        ensure!(!layout.floors.is_empty(), "a tower needs a floor");
        ensure!(layout.floors.len() <= MAX_FLOORS, "that is too high");
        let mut seen = HashSet::new();
        for (_, site) in layout.sites() {
            let name = &site.name;
            connection_address(&site.url)
                .with_context(|| format!("{name} needs wss:// or a local development server"))?;
            ensure!(site.rooms.len() <= MAX_ROOMS, "{name} has too many rooms");
            let names = [name].into_iter().chain(site.channels());
            for name in names {
                let fits = !name.trim().is_empty() && name.len() <= MAX_NAME;
                ensure!(fits, "{name:?} is not a usable name");
            }
            for channel in site.channels() {
                let place = (&site.url, channel);
                ensure!(seen.insert(place), "{name}: {channel} is there twice");
            }
        }
        Ok(layout)
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(self).unwrap_or_default()
    }

    pub fn urls(&self) -> Vec<String> {
        self.sites().map(|(_, site)| site.url.clone()).collect()
    }

    /// The servers for a list, the one at `home` first. That one is there even
    /// if it has no place in the tower.
    pub fn list(&self, home: &str) -> Vec<Site> {
        let is_home = |site: &Site| address(&site.url) == address(home);
        let (at_home, others): (Vec<_>, Vec<_>) = self
            .sites()
            .map(|(_, site)| site.clone())
            .partition(is_home);
        let first = at_home.into_iter().next().map(|site| Site {
            url: home.into(),
            ..site
        });
        let first = first.unwrap_or_else(|| Site::new("", home));
        [first].into_iter().chain(others).collect()
    }

    /// Puts a server into the first free place. `server` is what a user enters
    /// as one. Without a name it goes by its address.
    pub fn add(&mut self, name: &str, server: &str) -> Result<()> {
        let site = Site::new(name.trim(), &parse_server(server).0);
        let is_new = self
            .urls()
            .iter()
            .all(|url| address(url) != address(&site.url));
        ensure!(is_new, "that server is already there");
        self.change(|layout| {
            if layout.slots().all(|slot| layout.site(slot).is_some()) {
                layout.floors.push(Floor::default());
            }
            let free = layout.slots().find(|slot| layout.site(*slot).is_none());
            if let Some(slot) = free.and_then(|slot| layout.site_mut(slot)) {
                *slot = Some(site);
            }
        })
    }

    pub fn rename(&mut self, url: &str, name: &str) -> Result<()> {
        self.change(|layout| {
            if let Some(Some(site)) = layout.find(url).and_then(|slot| layout.site_mut(slot)) {
                site.name = name.trim().into();
            }
        })
    }

    pub fn remove(&mut self, url: &str) -> Result<()> {
        self.change(|layout| {
            if let Some(slot) = layout.find(url).and_then(|slot| layout.site_mut(slot)) {
                *slot = None;
            }
            while layout.floors.len() > 1 && layout.floors.last() == Some(&Floor::default()) {
                layout.floors.pop();
            }
        })
    }

    /// Has a server trade places with the one before or after it in
    /// [`Self::list`], where the one at `home` always stays first.
    pub fn shift(&mut self, url: &str, home: &str, later: bool) {
        let sites = self.sites();
        let others = sites.filter(|(_, site)| address(&site.url) != address(home));
        let slots: Vec<Slot> = others.map(|(slot, _)| slot).collect();
        let from = slots.iter().position(|slot| Some(*slot) == self.find(url));
        let to = from.and_then(|from| match later {
            true => Some(from + 1),
            false => from.checked_sub(1),
        });
        if let (Some(from), Some(to)) = (from, to)
            && let Some(other) = slots.get(to)
        {
            self.swap(slots[from], *other);
        }
    }

    fn find(&self, url: &str) -> Option<Slot> {
        let mut sites = self.sites();
        sites.find_map(|(slot, site)| (site.url == url).then_some(slot))
    }

    /// Does nothing if the result would not be valid.
    fn change(&mut self, change: impl FnOnce(&mut Self)) -> Result<()> {
        let mut changed = self.clone();
        change(&mut changed);
        *self = Self::parse(&changed.to_json())?;
        Ok(())
    }

    pub fn site(&self, slot: Slot) -> Option<&Site> {
        let floor = self.floors.get(slot.floor)?;
        match slot.side {
            Side::Left => floor.left.as_ref(),
            Side::Right => floor.right.as_ref(),
        }
    }

    pub fn site_mut(&mut self, slot: Slot) -> Option<&mut Option<Site>> {
        let floor = self.floors.get_mut(slot.floor)?;
        Some(match slot.side {
            Side::Left => &mut floor.left,
            Side::Right => &mut floor.right,
        })
    }

    pub fn slots(&self) -> impl Iterator<Item = Slot> + use<> {
        let floors = 0..self.floors.len();
        floors.flat_map(|floor| Side::BOTH.map(|side| Slot { floor, side }))
    }

    pub fn sites(&self) -> impl Iterator<Item = (Slot, &Site)> {
        self.slots()
            .filter_map(|slot| Some((slot, self.site(slot)?)))
    }

    /// Has two servers trade places. Either may be missing.
    pub fn swap(&mut self, a: Slot, b: Slot) {
        if a == b || self.site_mut(b).is_none() {
            return;
        }
        let Some(first) = self.site_mut(a).map(Option::take) else {
            return;
        };
        let second = self
            .site_mut(b)
            .and_then(|slot| std::mem::replace(slot, first));
        if let Some(slot) = self.site_mut(a) {
            *slot = second;
        }
    }

    /// Moves one of a server's rooms to the place of another.
    pub fn move_room(&mut self, slot: Slot, from: usize, to: usize) {
        if let Some(Some(site)) = self.site_mut(slot)
            && from < site.rooms.len()
            && to < site.rooms.len()
        {
            let room = site.rooms.remove(from);
            site.rooms.insert(to, room);
        }
    }
}

impl Site {
    fn new(name: &str, url: &str) -> Self {
        let host = url.split("://").last().unwrap_or_default();
        let name = if name.is_empty() { host } else { name };
        Self {
            name: name.into(),
            url: url.into(),
            lobby: lobby(),
            rooms: ["general", "music"].map(Into::into).into(),
        }
    }

    /// The lobby first.
    pub fn channels(&self) -> impl Iterator<Item = &String> {
        [&self.lobby].into_iter().chain(&self.rooms)
    }

    pub fn destination(&self, channel: &str) -> Destination {
        Destination {
            url: self.url.clone(),
            channel: channel.into(),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A server on every side, called `l0`, `r0`, `l1` and so on.
    pub fn tower(floors: usize, rooms: usize) -> Layout {
        let site = |name: String| {
            Some(Site {
                url: format!("ws://{name}.example"),
                name,
                lobby: lobby(),
                rooms: (0..rooms).map(|room| format!("room{room}")).collect(),
            })
        };
        let floors = (0..floors).map(|floor| Floor {
            left: site(format!("l{floor}")),
            right: site(format!("r{floor}")),
        });
        Layout {
            floors: floors.collect(),
        }
    }

    #[test]
    fn layouts_survive_being_written_and_mistakes_are_errors() {
        let mut layout = tower(3, 2);
        for floor in &mut layout.floors {
            for site in [&mut floor.left, &mut floor.right].into_iter().flatten() {
                site.url = format!("wss://{}.example", site.name);
            }
        }
        assert_eq!(Layout::parse(&layout.to_json()).unwrap(), layout);
        let site = |url: &str, rooms: &str| {
            format!(
                r#"{{"floors": [{{"left": {{"name": "a", "url": "{url}", "rooms": {rooms}}}}}]}}"#
            )
        };
        assert!(Layout::parse(site("ws://[::1]", r#"["b"]"#).as_bytes()).is_ok());
        for bad in [
            r#"{"floors": []}"#.into(),
            site("http://a", "[]"),
            site("ws://a", "[]"),
            site("wss://a", r#"["b", "b"]"#),
            site("wss://a", r#"["lobby"]"#),
            site("wss://a", r#"[" "]"#),
        ] {
            assert!(Layout::parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn servers_can_be_listed_and_managed() {
        const HOME: &str = "wss://home.example";
        let names = |layout: &Layout| -> Vec<String> {
            let list = layout.list(HOME).into_iter();
            list.map(|site| site.name).collect()
        };
        let mut layout = Layout::default();
        assert_eq!(names(&layout), ["home.example"]);
        layout.add("A", "a.example").unwrap();
        layout.add("Home", "wss://home.example:443/").unwrap();
        layout.add("", "wss://b.example:81").unwrap();
        assert_eq!(names(&layout), ["Home", "A", "b.example:81"]);
        assert_eq!(layout.list(HOME)[0].url, HOME);
        assert_eq!(layout.floors.len(), 2);

        let before = layout.clone();
        for (name, server) in [("A2", "https://a.example"), ("C", "c d"), ("", "")] {
            assert!(layout.add(name, server).is_err());
        }
        assert!(layout.rename("wss://a.example", " ").is_err());
        assert_eq!(layout, before);

        layout.rename("wss://a.example", "Ann's").unwrap();
        layout.shift("wss://a.example", HOME, false);
        assert_eq!(names(&layout), ["Home", "Ann's", "b.example:81"]);
        layout.shift("wss://a.example", HOME, true);
        assert_eq!(names(&layout), ["Home", "b.example:81", "Ann's"]);
        layout.remove("wss://a.example").unwrap();
        assert_eq!(names(&layout), ["Home", "b.example:81"]);
        assert_eq!(layout.floors.len(), 1);
    }

    #[test]
    fn servers_and_rooms_can_be_moved() {
        let mut layout = tower(2, 3);
        layout.floors[1].right = None;
        let slot = |floor, side| Slot { floor, side };
        layout.swap(slot(0, Side::Left), slot(1, Side::Right));
        assert_eq!(layout.floors[0].left, None);
        assert_eq!(layout.floors[1].right.as_ref().unwrap().name, "l0");
        let before = layout.clone();
        layout.swap(slot(0, Side::Right), slot(9, Side::Left));
        assert_eq!(layout, before);

        layout.move_room(slot(0, Side::Right), 2, 0);
        let rooms = &layout.floors[0].right.as_ref().unwrap().rooms;
        assert_eq!(rooms[..], ["room2", "room0", "room1"]);
    }
}
