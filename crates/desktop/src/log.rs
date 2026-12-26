//! What was said in one channel.

use std::collections::VecDeque;

use beamspeak_core::{Entry, link_mentions, markdown};
use gpui_kit::component::message_scroller::MessageScrollerState;
use gpui_kit::prelude::*;
use gpui_kit::{App, Entity, ListAlignment};

const MAX_ROWS: usize = 10_000;

pub struct Log {
    rows: VecDeque<Row>,
    added: u64,
    pub scroller: Entity<MessageScrollerState>,
}

pub struct Row {
    /// Unlike its index, this never changes.
    pub id: u64,
    pub entry: Entry,
    /// Whether to name the author, rather than leave that to the row above.
    pub heading: bool,
    /// What to draw, unless the text is to be shown as it was written.
    pub markdown: Option<String>,
}

impl Log {
    pub fn new(cx: &mut App) -> Self {
        let scroller =
            cx.new(|cx| MessageScrollerState::new(0, cx).with_alignment(ListAlignment::Bottom));
        Self {
            rows: VecDeque::new(),
            added: 0,
            scroller,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn is_full(&self) -> bool {
        self.rows.len() >= MAX_ROWS
    }

    pub fn get(&self, index: usize) -> Option<&Row> {
        self.rows.get(index)
    }

    pub fn add(&mut self, entry: Entry, cx: &mut App) {
        let full = self.is_full();
        if full {
            self.rows.pop_front();
        }
        let last = self.rows.back();
        let heading = !last.is_some_and(|last| entry.continues(&last.entry));
        let row = self.row(entry, heading);
        self.rows.push_back(row);
        self.scroller.update(cx, |scroller, cx| {
            if full {
                scroller.splice(0..1, 0, cx);
            }
            scroller.append(1, cx);
        });
    }

    /// Puts this before everything else.
    pub fn add_earlier(&mut self, entry: Entry, cx: &mut App) {
        if let Some(first) = self.rows.front_mut() {
            first.heading = !first.entry.continues(&entry);
        }
        let row = self.row(entry, true);
        self.rows.push_front(row);
        self.scroller
            .update(cx, |scroller, cx| scroller.prepend(1, cx));
    }

    pub fn erase(&mut self, is_erased: impl Fn(&Entry) -> bool, cx: &mut App) {
        for index in (0..self.rows.len()).rev() {
            if !is_erased(&self.rows[index].entry) {
                continue;
            }
            self.rows.remove(index);
            // Whoever wrote the next one may have been named above.
            let above = index.checked_sub(1).map(|it| &self.rows[it].entry);
            let next = self.rows.get(index).map(|it| &it.entry);
            let heading = next.is_some_and(|it| !above.is_some_and(|above| it.continues(above)));
            let next = self.rows.get_mut(index);
            let changed = next.is_some_and(|it| {
                let changed = it.heading != heading;
                it.heading = heading;
                changed
            });
            self.scroller.update(cx, |scroller, cx| {
                let count = usize::from(changed);
                scroller.splice(index..index + 1 + count, count, cx);
            });
        }
    }

    fn row(&mut self, entry: Entry, heading: bool) -> Row {
        self.added += 1;
        Row {
            id: self.added,
            heading,
            markdown: match &entry {
                Entry::Message { text, .. } if markdown(text).is_some() => {
                    Some(link_mentions(text))
                }
                _ => None,
            },
            entry,
        }
    }
}
