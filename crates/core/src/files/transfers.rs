//! Brings files to a server and back, in pieces that leave room for everything
//! else on the connection.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use beamspeak_protocol as pb;
use beamspeak_protocol::{Body, FILE_PIECE_BYTES, sealed_file_bytes};

use super::pieces;
use super::{Attachment, FileId, FileState, Loaded, Prepared, Sending, StoredFile};

const PIECE: u64 = FILE_PIECE_BYTES as u64;
/// Per tick. Servers allow a little more.
const MAX_PER_TICK: u32 = 15;
/// How many times to try something again before giving up.
const MAX_TRIES: u32 = 5;
/// In ticks, times the number of tries.
const RETRY: u64 = 20;

/// How many pieces may be on their way at once. Too many would hold up what
/// people write meanwhile.
struct Pace(u64);

impl Pace {
    /// Learns from how many ticks a piece took.
    fn took(&mut self, ticks: u64) {
        match ticks {
            0..=10 => self.0 = (self.0 + 1).min(16),
            21.. => self.0 = (self.0 / 2).max(1),
            _ => {}
        }
    }
}

/// A message that waits for its files to arrive.
pub(crate) struct Parcel {
    id: u64,
    pub scope: String,
    pub text: String,
    pub files: Vec<pb::Attachment>,
    parts: Vec<(StoredFile, Arc<Vec<u8>>)>,
    /// How many of the parts are there.
    done: usize,
    phase: Phase,
    tries: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    /// Has to ask how much is there, but not before this tick.
    Start(u64),
    Asked,
    /// These many encrypted bytes are sent, and these have arrived.
    Going {
        sent: u64,
        there: u64,
    },
}

impl Parcel {
    pub fn name(&self) -> String {
        match &self.files[..] {
            [file] => file.name.clone(),
            files => format!("{} files", files.len()),
        }
    }

    fn percent(&self) -> u8 {
        let size = |it: &(StoredFile, _)| sealed_file_bytes(it.0.size);
        let total: u64 = self.parts.iter().map(size).sum();
        let done: u64 = self.parts[..self.done].iter().map(size).sum();
        let there = match self.phase {
            Phase::Going { there, .. } => there,
            _ => 0,
        };
        ((done + there) * 100 / total.max(1)) as u8
    }

    fn restart(&mut self, tick: u64) {
        self.done = 0;
        self.phase = Phase::Start(tick);
    }
}

struct Download {
    scope: String,
    file: StoredFile,
    data: Vec<u8>,
    /// How many pieces were asked for, and how many are there.
    asked: u64,
    there: u64,
    tries: u32,
    /// The tick from which to ask.
    from: u64,
}

impl Download {
    fn percent(&self) -> u8 {
        (self.there * 100 / pieces::count(self.file.size)) as u8
    }
}

/// What the server has yet to answer.
enum Request {
    Start,
    /// With the size of the piece and the tick.
    Piece(u64, u64),
    Load(FileId),
    /// Whatever the answer is, it does not matter any more.
    Stale,
}

pub(crate) enum Event {
    /// All files are there, so the message can go.
    Ready(Parcel),
    /// Tell the user why a message was not sent.
    Failed(String),
    Loaded(Loaded),
}

/// Everything on its way between the user and one server.
pub(crate) struct Transfers {
    last_id: u64,
    /// One after the other, so that messages stay in order.
    parcels: VecDeque<Parcel>,
    dropped: Vec<FileId>,
    downloads: Vec<Download>,
    requests: BTreeMap<u64, Request>,
    /// By file and piece, the ticks at which downloads were asked for.
    asked: BTreeMap<(FileId, u64), u64>,
    up: Pace,
    down: Pace,
    budget: u32,
    ticks: u64,
    events: VecDeque<Event>,
}

impl Default for Transfers {
    fn default() -> Self {
        Self {
            last_id: 0,
            parcels: VecDeque::new(),
            dropped: Vec::new(),
            downloads: Vec::new(),
            requests: BTreeMap::new(),
            asked: BTreeMap::new(),
            up: Pace(4),
            down: Pace(4),
            budget: MAX_PER_TICK,
            ticks: 0,
            events: VecDeque::new(),
        }
    }
}

impl Transfers {
    pub fn is_sending(&self) -> bool {
        !self.parcels.is_empty()
    }

    pub fn sending(&self) -> Vec<Sending> {
        let parcels = self.parcels.iter().map(|it| Sending {
            id: it.id,
            name: it.name(),
            percent: it.percent(),
        });
        parcels.collect()
    }

    pub fn send(&mut self, scope: &str, text: &str, (files, parts): Prepared) {
        self.last_id += 1;
        self.parcels.push_back(Parcel {
            id: self.last_id,
            scope: scope.into(),
            text: text.into(),
            files,
            parts,
            done: 0,
            phase: Phase::Start(0),
            tries: 0,
        });
    }

    pub fn cancel(&mut self, id: u64) {
        if let Some(index) = self.parcels.iter().position(|it| it.id == id) {
            self.remove(index);
        }
    }

    /// Gives up every message, for this reason.
    pub fn fail(&mut self, why: &str) {
        while !self.parcels.is_empty() {
            self.fail_first(why);
        }
    }

    fn fail_first(&mut self, why: &str) {
        if let Some(parcel) = self.remove(0) {
            let why = format!("{} not sent: {why}", parcel.name());
            self.events.push_back(Event::Failed(why));
        }
    }

    fn remove(&mut self, index: usize) -> Option<Parcel> {
        let parcel = self.parcels.remove(index)?;
        self.dropped.extend(parcel.parts.iter().map(|it| it.0.id));
        if index == 0 {
            self.forget_uploads();
        }
        Some(parcel)
    }

    fn forget_uploads(&mut self) {
        for request in self.requests.values_mut() {
            if let Request::Start | Request::Piece(..) = request {
                *request = Request::Stale;
            }
        }
    }

    /// Asks for a file, unless it is on its way.
    pub fn load(&mut self, from: &Attachment, file: &StoredFile) {
        if self.downloads.iter().any(|it| it.file.id == file.id) {
            return;
        }
        let download = Download {
            scope: from.scope.clone(),
            file: file.clone(),
            data: Vec::new(),
            asked: 0,
            there: 0,
            tries: 0,
            from: 0,
        };
        // Previews first, but nothing that has begun has to wait.
        let mut downloads = self.downloads.iter();
        let index = downloads.position(|it| it.asked == 0 && it.file.size > file.size);
        let index = index.unwrap_or(self.downloads.len());
        self.downloads.insert(index, download);
        self.loaded(file.id, FileState::Loading(0));
    }

    pub fn cancel_load(&mut self, id: &FileId) {
        self.downloads.retain(|it| it.file.id != *id);
        self.asked.retain(|(file, _), _| file != id);
    }

    fn loaded(&mut self, id: FileId, state: FileState) {
        self.events.push_back(Event::Loaded(Loaded { id, state }));
    }

    /// The connection is gone. Everything goes on with the next.
    pub fn interrupt(&mut self) {
        self.requests.clear();
        self.asked.clear();
        // The server does that by itself.
        self.dropped.clear();
        for parcel in &mut self.parcels {
            parcel.restart(0);
        }
        for download in &mut self.downloads {
            (download.asked, download.from) = (download.there, 0);
        }
    }

    pub fn tick(&mut self, ticks: u64) {
        self.ticks = ticks;
        self.budget = MAX_PER_TICK;
    }

    pub fn poll(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    /// What to send next, as the request with this number.
    pub fn next(&mut self, number: u64) -> Option<Body> {
        if let Some(id) = self.dropped.pop() {
            self.requests.insert(number, Request::Stale);
            let id = id.to_vec().into();
            return Some(Body::FileDrop(pb::FileDrop { id }));
        }
        if self.budget == 0 {
            return None;
        }
        let (request, body) = self.next_load().or_else(|| self.next_piece())?;
        self.requests.insert(number, request);
        self.budget -= 1;
        Some(body)
    }

    fn next_load(&mut self) -> Option<(Request, Body)> {
        if self.asked.len() as u64 >= self.down.0 {
            return None;
        }
        let ticks = self.ticks;
        let mut downloads = self.downloads.iter_mut();
        let download =
            downloads.find(|it| it.from <= ticks && it.asked < pieces::count(it.file.size))?;
        let id = download.file.id;
        let offset = download.asked * PIECE;
        self.asked.insert((id, download.asked), ticks);
        download.asked += 1;
        let request = pb::FileRequest {
            scope: download.scope.clone(),
            id: id.to_vec().into(),
            offset,
        };
        Some((Request::Load(id), Body::FileRequest(request)))
    }

    fn next_piece(&mut self) -> Option<(Request, Body)> {
        let ticks = self.ticks;
        let parcel = self.parcels.front_mut()?;
        let (file, data) = parcel.parts.get(parcel.done)?;
        let size = sealed_file_bytes(file.size);
        let id = file.id.to_vec().into();
        match &mut parcel.phase {
            Phase::Start(from) if *from <= ticks => {
                let scope = parcel.scope.clone();
                parcel.phase = Phase::Asked;
                let start = pb::FileStart { scope, id, size };
                Some((Request::Start, Body::FileStart(start)))
            }
            Phase::Going { sent, there } if *sent < size => {
                if (*sent - *there).div_ceil(PIECE) >= self.up.0 {
                    return None;
                }
                let offset = *sent;
                let mut sealed = pieces::seal(&file.key, data, offset / PIECE)?;
                let data = sealed.split_off((offset % PIECE) as usize);
                *sent += data.len() as u64;
                let request = Request::Piece(data.len() as u64, ticks);
                let data = data.into();
                Some((request, Body::FileData(pb::FileData { id, offset, data })))
            }
            _ => None,
        }
    }

    /// The server says how much of an upload it has.
    pub fn told(&mut self, state: &pb::FileState) {
        let Some(parcel) = self.parcels.front_mut() else {
            return;
        };
        let part = parcel.parts.get(parcel.done);
        if let Some((file, _)) = part.filter(|it| it.0.id == state.id[..])
            && parcel.phase == Phase::Asked
        {
            let there = state.received.min(sealed_file_bytes(file.size));
            parcel.phase = Phase::Going { sent: there, there };
            self.follow_upload();
        }
    }

    /// Goes on with the next file, or the message itself, once one is there.
    fn follow_upload(&mut self) {
        let Some(parcel) = self.parcels.front_mut() else {
            return;
        };
        let size = sealed_file_bytes(parcel.parts[parcel.done].0.size);
        if matches!(parcel.phase, Phase::Going { there, .. } if there >= size) {
            parcel.done += 1;
            parcel.phase = Phase::Start(0);
            if parcel.done == parcel.parts.len()
                && let Some(parcel) = self.parcels.pop_front()
            {
                self.events.push_back(Event::Ready(parcel));
            }
        }
    }

    /// Returns whether that was about a file.
    pub fn answered(&mut self, number: u64, error: Option<&pb::Error>) -> bool {
        let Some(request) = self.requests.remove(&number) else {
            return false;
        };
        match (request, error) {
            (Request::Piece(size, since), None) => {
                self.up.took(self.ticks - since);
                if let Some(parcel) = self.parcels.front_mut()
                    && let Phase::Going { there, .. } = &mut parcel.phase
                {
                    *there += size;
                    parcel.tries = 0;
                    self.follow_upload();
                }
            }
            (Request::Start | Request::Piece(..), Some(error)) => {
                self.forget_uploads();
                let Some(parcel) = self.parcels.front_mut() else {
                    return true;
                };
                parcel.tries += 1;
                if parcel.tries <= MAX_TRIES && is_passing(error) {
                    parcel.restart(self.ticks + RETRY * u64::from(parcel.tries));
                } else {
                    self.fail_first(&error.message);
                }
            }
            (Request::Load(id), Some(error)) => self.load_failed(&id, is_passing(error)),
            // The piece itself comes on its own.
            (Request::Load(_) | Request::Start, None) | (Request::Stale, _) => {}
        }
        true
    }

    fn load_failed(&mut self, id: &FileId, is_passing: bool) {
        let Some(download) = self.downloads.iter_mut().find(|it| it.file.id == *id) else {
            return;
        };
        // Several fail together.
        if is_passing && download.from > self.ticks {
            return;
        }
        download.tries += 1;
        if is_passing && download.tries <= MAX_TRIES {
            download.asked = download.there;
            download.from = self.ticks + RETRY * u64::from(download.tries);
            self.asked.retain(|(file, _), _| file != id);
        } else {
            self.cancel_load(id);
            self.loaded(*id, FileState::Gone);
        }
    }

    pub fn received(&mut self, piece: &pb::FileData) {
        let mut downloads = self.downloads.iter_mut();
        let Some(download) = downloads.find(|it| piece.id == it.file.id[..]) else {
            return;
        };
        let (id, index) = (download.file.id, download.there);
        if piece.offset != index * PIECE {
            return;
        }
        if let Some(since) = self.asked.remove(&(id, index)) {
            self.down.took(self.ticks - since);
        }
        let StoredFile { key, size, .. } = &download.file;
        let Some(data) = pieces::open(key, *size, index, &piece.data) else {
            return self.load_failed(&id, false);
        };
        let before = download.percent();
        download.data.extend(data);
        download.there += 1;
        download.asked = download.asked.max(download.there);
        download.tries = 0;
        let percent = download.percent();
        if download.there == pieces::count(*size) {
            let data = std::mem::take(&mut download.data);
            self.cancel_load(&id);
            self.loaded(id, FileState::Here(Arc::new(data)));
        } else if percent != before {
            self.loaded(id, FileState::Loading(percent));
        }
    }
}

/// Whether trying again may help.
fn is_passing(error: &pb::Error) -> bool {
    matches!(&*error.code, "wrong_offset" | "rate_limited" | "not_saved")
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::files::{NewFile, prepare, read};

    /// Keeps files as a server does.
    #[derive(Default)]
    struct Shelf {
        files: HashMap<Vec<u8>, (u64, Vec<u8>)>,
        number: u64,
        /// How many bytes came, even if in vain.
        traffic: usize,
        most_at_once: usize,
    }

    fn error(code: &str) -> pb::Error {
        pb::Error {
            code: code.into(),
            message: code.into(),
        }
    }

    impl Shelf {
        fn answer(&mut self, transfers: &mut Transfers, number: u64, body: Body) {
            let mut result = None;
            match body {
                Body::FileStart(it) => {
                    let file = self.files.entry(it.id.to_vec()).or_default();
                    file.0 = it.size;
                    let received = file.1.len() as u64;
                    transfers.told(&pb::FileState {
                        id: it.id,
                        received,
                    });
                }
                Body::FileData(it) => {
                    self.traffic += it.data.len();
                    let file = self.files.get_mut(&it.id[..]).unwrap();
                    if file.1.len() as u64 == it.offset {
                        file.1.extend(&it.data);
                        assert!(file.1.len() as u64 <= file.0);
                    } else {
                        result = Some(error("wrong_offset"));
                    }
                }
                Body::FileRequest(it) => match self.files.get(&it.id[..]) {
                    Some((_, data)) => {
                        let rest = &data[it.offset as usize..];
                        let data = rest[..rest.len().min(FILE_PIECE_BYTES)].to_vec();
                        transfers.received(&pb::FileData {
                            id: it.id,
                            offset: it.offset,
                            data: data.into(),
                        });
                    }
                    None => result = Some(error("unknown_file")),
                },
                Body::FileDrop(it) => drop(self.files.remove(&it.id[..])),
                other => panic!("{other:?}"),
            }
            assert!(transfers.answered(number, result.as_ref()));
        }

        fn take(&mut self, transfers: &mut Transfers) -> Vec<(u64, Body)> {
            let mut taken = Vec::new();
            while let Some(body) = transfers.next(self.number + 1) {
                self.number += 1;
                taken.push((self.number, body));
            }
            self.most_at_once = self.most_at_once.max(taken.len());
            taken
        }

        /// Lets everything happen for so many ticks.
        fn run(&mut self, transfers: &mut Transfers, ticks: u64) -> Vec<Event> {
            for _ in 0..ticks {
                transfers.tick(transfers.ticks + 1);
                for (number, body) in self.take(transfers) {
                    self.answer(transfers, number, body);
                }
            }
            std::iter::from_fn(|| transfers.poll()).collect()
        }
    }

    fn file(name: &str, size: usize) -> NewFile {
        NewFile {
            name: name.into(),
            data: (0..size).map(|it| (it % 253) as u8).collect(),
            ..Default::default()
        }
    }

    fn ready(events: Vec<Event>) -> Vec<Parcel> {
        let ready = events.into_iter().filter_map(|it| match it {
            Event::Ready(parcel) => Some(parcel),
            Event::Failed(why) => panic!("{why}"),
            Event::Loaded(_) => None,
        });
        ready.collect()
    }

    fn states(events: Vec<Event>) -> Vec<FileState> {
        let states = events.into_iter().filter_map(|it| match it {
            Event::Loaded(it) => Some(it.state),
            _ => None,
        });
        states.collect()
    }

    fn sends(transfers: &mut Transfers, text: &str, files: Vec<NewFile>) {
        transfers.send("lobby", text, prepare(files, 1 << 24).unwrap());
    }

    #[test]
    fn files_go_there_in_order_and_come_back() {
        let (mut shelf, mut transfers) = (Shelf::default(), Transfers::default());
        let large = file("large.bin", 2_500_000);
        sends(&mut transfers, "one", vec![large.clone(), file("empty", 0)]);
        sends(&mut transfers, "two", vec![file("small", 10)]);
        assert_eq!(transfers.sending()[0].name, "2 files");
        let early = shelf.run(&mut transfers, 3);
        assert!(early.is_empty());
        let percent = transfers.sending()[0].percent;
        assert!((1..99).contains(&percent), "{percent}");
        let sent = ready(shelf.run(&mut transfers, 40));
        let texts: Vec<_> = sent.iter().map(|it| it.text.as_str()).collect();
        assert_eq!(texts, ["one", "two"]);
        assert!(!transfers.is_sending());
        assert!(shelf.most_at_once <= MAX_PER_TICK as usize);

        let files = read(&sent[0].files, "", "lobby");
        transfers.load(&files[0], &files[0].content);
        transfers.load(&files[0], &files[0].content);
        transfers.load(&files[1], &files[1].content);
        let states = states(shelf.run(&mut transfers, 40));
        let here = states.iter().filter_map(|it| match it {
            FileState::Here(data) => Some(data.len()),
            _ => None,
        });
        assert_eq!(here.collect::<Vec<_>>(), [0, 2_500_000], "small ones first");
        assert!(states.contains(&FileState::Here(Arc::new(large.data))));
        assert!(states.len() > 10, "with its progress");
    }

    #[test]
    fn everything_goes_on_after_a_break() {
        let (mut shelf, mut transfers) = (Shelf::default(), Transfers::default());
        sends(
            &mut transfers,
            "",
            vec![file("a", 400_000), file("b", 2_000_000)],
        );
        shelf.run(&mut transfers, 2);
        // Some of these never arrive.
        transfers.tick(3);
        let lost = shelf.take(&mut transfers);
        assert!(lost.len() > 1);
        transfers.interrupt();
        assert!(!transfers.answered(lost[0].0, None));
        let sent = ready(shelf.run(&mut transfers, 40));
        assert_eq!(sent.len(), 1);
        let whole: u64 = shelf.files.values().map(|it| it.0).sum();
        assert_eq!(shelf.traffic as u64, whole, "nothing went twice");

        let files = read(&sent[0].files, "", "lobby");
        transfers.load(&files[1], &files[1].content);
        shelf.run(&mut transfers, 1);
        transfers.tick(transfers.ticks + 1);
        shelf.take(&mut transfers);
        transfers.interrupt();
        let states = states(shelf.run(&mut transfers, 40));
        assert!(matches!(states.last(), Some(FileState::Here(it)) if it.len() == 2_000_000));
    }

    #[test]
    fn passing_trouble_is_overcome_and_other_reported_once() {
        let (mut shelf, mut transfers) = (Shelf::default(), Transfers::default());
        sends(&mut transfers, "", vec![file("a", 2_000_000)]);
        shelf.run(&mut transfers, 1);
        transfers.tick(2);
        let pieces = shelf.take(&mut transfers);
        assert!(pieces.len() > 1);
        for (number, _) in pieces {
            assert!(transfers.answered(number, Some(&error("rate_limited"))));
        }
        let sent = ready(shelf.run(&mut transfers, 60));
        assert_eq!(sent.len(), 1);

        sends(&mut transfers, "", vec![file("b", 2_000_000)]);
        sends(&mut transfers, "", vec![file("c", 10)]);
        shelf.run(&mut transfers, 1);
        transfers.tick(transfers.ticks + 1);
        for (number, _) in shelf.take(&mut transfers) {
            assert!(transfers.answered(number, Some(&error("no_space"))));
        }
        let failed: Vec<_> = std::iter::from_fn(|| transfers.poll()).collect();
        assert!(matches!(&failed[..], [Event::Failed(it)] if it == "b not sent: no_space"));
        assert_eq!(ready(shelf.run(&mut transfers, 5)).len(), 1);
        assert_eq!(shelf.files.len(), 2, "the server need not keep what failed");
    }

    #[test]
    fn whoever_changes_their_mind_leaves_nothing_behind() {
        let (mut shelf, mut transfers) = (Shelf::default(), Transfers::default());
        sends(&mut transfers, "", vec![file("a", 2_000_000)]);
        shelf.run(&mut transfers, 1);
        assert_eq!(shelf.files.len(), 1);
        let id = transfers.sending()[0].id;
        transfers.cancel(id);
        assert!(shelf.run(&mut transfers, 2).is_empty());
        assert!(shelf.files.is_empty() && !transfers.is_sending());
    }

    #[test]
    fn missing_and_damaged_files_are_gone() {
        let (mut shelf, mut transfers) = (Shelf::default(), Transfers::default());
        sends(&mut transfers, "", vec![file("a", 200_000)]);
        let sent = ready(shelf.run(&mut transfers, 5));
        let files = read(&sent[0].files, "", "lobby");
        let load = |shelf: &mut Shelf, transfers: &mut Transfers| {
            transfers.load(&files[0], &files[0].content);
            let states = states(shelf.run(transfers, 20));
            let gone = states.iter().filter(|it| **it == FileState::Gone);
            assert_eq!(gone.count(), 1);
            assert_eq!(states.last(), Some(&FileState::Gone));
        };
        let data = &mut shelf.files.values_mut().next().unwrap().1;
        data[100_000] ^= 1;
        load(&mut shelf, &mut transfers);
        shelf.files.clear();
        load(&mut shelf, &mut transfers);
    }
}
