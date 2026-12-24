//! What was said in one channel.

use std::collections::VecDeque;

use beamspeak_core::{Entry, markdown};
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
    /// Whether to show the text as it was written, not as Markdown.
    pub plain: bool,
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

    pub fn get(&self, index: usize) -> Option<&Row> {
        self.rows.get(index)
    }

    pub fn add(&mut self, entry: Entry, cx: &mut App) {
        let full = self.rows.len() == MAX_ROWS;
        if full {
            self.rows.pop_front();
        }
        self.rows.push_back(Row {
            id: self.added,
            heading: !self
                .rows
                .back()
                .is_some_and(|last| entry.continues(&last.entry)),
            plain: matches!(&entry, Entry::Message { text, .. } if markdown(text).is_none()),
            entry,
        });
        self.added += 1;
        self.scroller.update(cx, |scroller, cx| {
            if full {
                scroller.splice(0..1, 0, cx);
            }
            scroller.append(1, cx);
        });
    }
}
