//! Mentions: how they look, and completing those that are being typed.

use beamspeak_core::{MENTION, Member, Suggestion, open_mention};
use gpui_kit::base::text::{MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast};
use gpui_kit::component::input::{Enter, Escape, IndentInline, MoveDown, MoveUp};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Div, FontWeight, TestSupportExt, Window, black, div, px};

use crate::app::BeamSpeak;
use crate::people::avatar;
use crate::theme::{bright, line, you};

/// Draws the links that [`beamspeak_core::link_mentions`] makes.
pub struct Mentions {
    /// The user's handle if the message mentions them.
    pub own: Option<String>,
}

impl MarkdownPlugin for Mentions {
    fn name(&self) -> &str {
        "mention"
    }

    fn parse(&self, node: &markdown_ast::Node, _: &MarkdownParseContext) -> Option<MarkdownNode> {
        let markdown_ast::Node::Link(link) = node else {
            return None;
        };
        let handle = link.url.strip_prefix(MENTION)?.to_string();
        let name = format!("@{handle}");
        Some(MarkdownNode::new("mention", handle).text(name))
    }

    fn render(&self, node: &MarkdownNode, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let handle = node.data::<String>().map_or("", |it| it);
        let own = self.own.as_ref();
        let is_own = own.is_some_and(|own| own.eq_ignore_ascii_case(handle));
        let (words, plate) = match is_own {
            true => (black(), you()),
            false => (bright(), cx.theme().border),
        };
        div()
            .px_1()
            .rounded(px(6.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(words)
            .bg(plate)
            .child(node.as_text().to_string())
    }
}

/// Which of the suggestions the user has chosen.
#[derive(Default)]
pub struct Completion {
    chosen: usize,
    /// Whether they want none of them.
    dismissed: bool,
}

impl BeamSpeak {
    /// What is there of a mention before the caret, and who may be meant.
    fn suggestions(&self, cx: &App) -> Option<(String, Vec<Suggestion>)> {
        let message = self.inputs.message.read(cx);
        let (value, caret) = (message.value(), message.cursor());
        let typed = open_mention(value.get(..caret)?)?;
        let found = self.in_view()?.suggest(typed);
        let is_open = !self.completion.dismissed && !found.is_empty();
        is_open.then(|| (typed.to_string(), found))
    }

    fn turn(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some((_, found)) = self.suggestions(cx) {
            let step = if forward { 1 } else { found.len() - 1 };
            self.completion.chosen = (self.completion.chosen + step) % found.len();
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn complete(&mut self, chosen: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((typed, found)) = self.suggestions(cx) else {
            return;
        };
        if let Some(suggestion) = found.get(chosen) {
            let text = format!("{} ", suggestion.handle);
            self.inputs.message.update(cx, |message, cx| {
                let caret = message.cursor();
                message.set_selected_range(caret - typed.len()..caret, cx);
                message.replace(text, window, cx);
                message.focus(window, cx);
            });
        }
        self.completion = Completion::default();
        cx.stop_propagation();
        cx.notify();
    }

    /// Lets keys choose among the suggestions above `field`, while there are
    /// any.
    pub(crate) fn with_suggestions(&self, field: Div, cx: &mut Context<Self>) -> Div {
        let Some((_, found)) = self.suggestions(cx) else {
            return field;
        };
        let theme = cx.theme();
        let (hover, muted) = (theme.accent, theme.muted_foreground);
        let chosen = self.completion.chosen.min(found.len() - 1);
        let rows = found.into_iter().enumerate().map(|(index, it)| {
            let person = Member {
                name: it.name.clone(),
                ..Default::default()
            };
            let name = (it.name != it.handle).then(|| {
                let name = div().flex_none().max_w(px(140.)).truncate();
                name.text_xs().text_color(muted).child(it.name)
            });
            h_flex()
                .id(("suggestion", index))
                .px_2()
                .py_1()
                .gap_2p5()
                .rounded(px(8.))
                .cursor_pointer()
                .when(index == chosen, |row| row.bg(cx.theme().border))
                .hover(move |row| row.bg(hover))
                .child(avatar(&person, px(20.), cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(bright())
                        .child(format!("@{}", it.handle)),
                )
                .children(name)
                .on_click(cx.listener(move |this, _, window, cx| this.complete(index, window, cx)))
                .test_support()
        });
        let list = v_flex()
            .absolute()
            .bottom_full()
            .left_0()
            .mb_1()
            .w(px(330.))
            .p_1()
            .text_sm()
            .rounded(px(12.))
            .border_1()
            .border_color(line())
            .bg(cx.theme().popover)
            .shadow_lg()
            .occlude()
            .children(rows);
        field
            .relative()
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.turn(false, cx)))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.turn(true, cx)))
            .capture_action(cx.listener(move |this, enter: &Enter, window, cx| {
                if !enter.shift {
                    this.complete(chosen, window, cx);
                }
            }))
            .capture_action(cx.listener(move |this, _: &IndentInline, window, cx| {
                this.complete(chosen, window, cx);
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| {
                this.completion.dismissed = true;
                cx.stop_propagation();
                cx.notify();
            }))
            .child(list)
    }
}

/// Marks where someone mentioned the user.
pub fn mark() -> Div {
    div()
        .flex_none()
        .px_1p5()
        .rounded(px(6.))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(black())
        .bg(you())
        .child("@")
}
