//! What was said in one channel.

use std::collections::VecDeque;

use beamspeak_core::{Entry, Erase, State, StoredFile, hex, name_hue};

use crate::files::Attachment;
use crate::screen::Relation;

/// Older ones can be loaded again.
const MAX_ROWS: usize = 1000;

/// One message, or a notice from the app itself.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct Line {
    /// Unlike its place, this never changes.
    pub id: i64,
    /// Who wrote it. Empty for notices.
    pub name: String,
    pub hue: f32,
    pub text: String,
    /// In Unix time.
    pub time_ms: i64,
    /// Whether to name the author, rather than leave that to the line above.
    pub heading: bool,
    /// Whether it mentions the user.
    pub mentions_me: bool,
    /// For [`crate::Phone::erase`] and [`crate::Phone::report`].
    pub number: u64,
    /// Who wrote it, if the user can block and report them. Or else empty.
    pub author: String,
    /// What they are to the user.
    pub relation: Relation,
    /// Whether the user may delete it for everyone.
    pub may_erase: bool,
    /// Whether this is about a call that nobody answered.
    pub missed_call: bool,
    /// What came with it. The text may be empty then.
    pub files: Vec<Attachment>,
}

#[derive(Default)]
pub struct Log {
    rows: VecDeque<(i64, Entry)>,
    /// Of the first and after the last, so that lines can be added on both ends.
    first: i64,
    next: i64,
}

impl Log {
    pub fn add(&mut self, entry: Entry, earlier: bool) {
        if earlier {
            self.first -= 1;
            self.rows.push_front((self.first, entry));
            return;
        }
        self.rows.push_back((self.next, entry));
        self.next += 1;
        if self.rows.len() > MAX_ROWS {
            self.rows.pop_front();
        }
    }

    /// Returns whether anything was there to remove.
    pub fn erase(&mut self, erase: &Erase, server: &str, channel: &str) -> bool {
        let before = self.rows.len();
        let covers = |entry: &Entry| erase.covers(server, channel, entry);
        self.rows.retain(|(_, entry)| !covers(entry));
        self.rows.len() < before
    }

    /// The file, or the preview, with this id, and what it belongs to.
    pub fn file(&self, id: &str) -> Option<(&beamspeak_core::Attachment, &StoredFile)> {
        let files = self.rows.iter().flat_map(|(_, entry)| files(entry));
        let mut parts = files.flat_map(|file| {
            let parts = [Some(&file.content), file.preview.as_ref()];
            parts.into_iter().flatten().map(move |it| (file, it))
        });
        parts.find(|(_, it)| hex(&it.id) == id)
    }

    /// What came with the message with this number.
    pub fn files_of(&self, message: u64) -> &[beamspeak_core::Attachment] {
        let is_it =
            |entry: &&Entry| matches!(entry, Entry::Message { number, .. } if *number == message);
        let mut entries = self.rows.iter().map(|(_, entry)| entry);
        entries.find(is_it).map(files).unwrap_or_default()
    }

    pub fn is_full(&self) -> bool {
        self.rows.len() >= MAX_ROWS
    }

    /// As the user of `state` sees them.
    pub fn lines(&self, state: &State) -> Vec<Line> {
        let mut above: Option<&Entry> = None;
        let line = |(id, entry): &'_ (i64, Entry), heading| match entry.clone() {
            Entry::Message {
                name,
                text,
                timestamp_ms,
                mentions,
                number,
                user,
                missed_call,
                files,
            } => Line {
                id: *id,
                hue: name_hue(&name),
                name,
                text,
                time_ms: timestamp_ms,
                heading,
                mentions_me: mentions.is_some(),
                number,
                author: known(state, &user),
                relation: Relation::of(state, &user),
                may_erase: state.may_erase(entry),
                missed_call,
                files: files.iter().map(Attachment::from).collect(),
            },
            Entry::Notice(text) => Line {
                id: *id,
                name: String::new(),
                hue: 0.0,
                text,
                time_ms: 0,
                heading: false,
                mentions_me: false,
                number: 0,
                author: String::new(),
                relation: Relation::Unknown,
                may_erase: false,
                missed_call: false,
                files: Vec::new(),
            },
        };
        let mut lines = Vec::with_capacity(self.rows.len());
        for row in &self.rows {
            let heading = !above.is_some_and(|above| row.1.continues(above));
            lines.push(line(row, heading));
            above = Some(&row.1);
        }
        lines
    }
}

fn files(entry: &Entry) -> &[beamspeak_core::Attachment] {
    match entry {
        Entry::Message { files, .. } => files,
        Entry::Notice(_) => &[],
    }
}

/// What to call this user in [`crate::Phone::block`], or nothing if that is the
/// user of the app, or unknown.
pub fn known(state: &State, user: &[u8; 32]) -> String {
    match state.is_other(user) {
        true => hex(user),
        false => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use beamspeak_core::{Identity, Session};

    use super::*;

    #[test]
    fn lines_keep_their_ids_when_earlier_ones_arrive() {
        let said = |text: &str, timestamp_ms| Entry::Message {
            name: "Ann".into(),
            text: text.into(),
            timestamp_ms,
            mentions: None,
            number: timestamp_ms as u64 / 1000,
            user: [1; 32],
            missed_call: false,
            files: Vec::new(),
        };
        let session = Session::new(Identity::from_seed([7; 32]), None);
        let state = session.state();
        let mut log = Log::default();
        log.add(said("two", 2_000), false);
        log.add(said("three", 3_000), false);
        let id = |log: &Log, text: &str| {
            let lines = log.lines(state);
            lines.iter().find(|it| it.text == text).unwrap().id
        };
        let two = id(&log, "two");
        log.add(said("one", 1_000), true);
        assert_eq!(id(&log, "two"), two);
        let lines = log.lines(state);
        let texts: Vec<_> = lines.iter().map(|it| (&*it.text, it.heading)).collect();
        assert_eq!(texts, [("one", true), ("two", false), ("three", false)]);
        assert_eq!(
            (&*lines[0].author, lines[0].may_erase),
            (&*hex(&[1; 32]), false)
        );

        let erase = Erase::Message {
            server: "a".into(),
            channel: "lobby".into(),
            number: 1,
        };
        assert!(!log.erase(&erase, "a", "music"));
        assert!(log.erase(&erase, "a", "lobby"));
        let lines = log.lines(state);
        assert_eq!((&*lines[0].text, lines[0].heading), ("two", true));
        assert!(log.erase(&Erase::Author([1; 32]), "a", "lobby"));
        assert!(log.lines(state).is_empty());
        for number in 0..2 * MAX_ROWS {
            log.add(Entry::Notice(number.to_string()), false);
        }
        assert_eq!(log.lines(state).len(), MAX_ROWS);
    }
}
