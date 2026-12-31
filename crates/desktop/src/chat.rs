//! The conversation in the current channel.

use beamspeak_core::{Entry, Keep, Limit, MAX_TEXT_BYTES, Member, State, Status, is_web};
use chrono::{DateTime, Local};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::message_scroller::MessageScroller;
use gpui_kit::component::text::{MarkdownExtensions, TextView, TextViewStyle};
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconNamed, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, ExternalPaths, FontWeight, ImageSource, Resource, StyleRefinement,
    TestSupportExt, div, px, rems,
};

use crate::app::{BeamSpeak, Removal, View};
use crate::assets::Glyph;
use crate::log::{Log, Row};
use crate::matter::{Matter, dots, options};
use crate::mention::Mentions;
use crate::people::avatar;
use crate::theme::{bright, name_color, system, you};

/// As high as the field beside it while that has one line.
const SEND_SIZE: f32 = 36.75;
/// The group of everything about one message.
const ROW: &str = "message";

impl BeamSpeak {
    pub(crate) fn chat(
        &self,
        main: &State,
        voice: &State,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let state = self.phone.as_ref().unwrap_or(main);
        let (glyph, count) = match self.phone {
            Some(_) => (Glyph::Message, state.privacy().into()),
            None => (Glyph::Hash, state.voice_count()),
        };
        let heading = h_flex()
            .h(px(60.))
            .flex_none()
            .px_5()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(Icon::new(glyph).text_color(theme.muted_foreground))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_lg()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(bright())
                    .child(state.title()),
            )
            .child(
                div()
                    .flex_none()
                    .pl_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(count),
            )
            .child(div().flex_1())
            .children(state.keep.and_then(|keep| self.keep(keep, cx)))
            .children(self.call_button(main, voice, cx))
            .children(self.silence_button(main, cx))
            .children(self.access_button(main, cx))
            .child(
                Button::new("close-channel")
                    .ghost()
                    .small()
                    .icon(Glyph::Close)
                    .tooltip("Close")
                    .accessibility_label("Close this conversation and stay on the server")
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            );
        v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            // Wherever files are dropped, they go into the message.
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(system().opacity(0.07)))
            .on_drop(cx.listener(|this, dropped: &ExternalPaths, _, cx| {
                this.attach(dropped.paths(), cx);
            }))
            .child(heading)
            .child(div().flex_1().min_h_0().children(self.messages(state, cx)))
            .children(captions(state, cx))
            .children(self.question(cx))
            .child(self.composer(state, cx))
    }

    /// Leads to who may enter the channel in view, if the user can do anything
    /// about that.
    fn access_button(&self, main: &State, cx: &mut Context<Self>) -> Option<Button> {
        let listed = main.listed_channel();
        let concerns = listed
            .is_some_and(|it| !it.remembered && (main.is_owner || it.can_invite || it.granted));
        (concerns && main.is_admitted() && self.phone.is_none()).then(|| {
            Button::new("access")
                .ghost()
                .small()
                .icon(Glyph::Users)
                .tooltip("Access and invites")
                .accessibility_label("Access and invites")
                .on_click(cx.listener(|this, _, _, cx| this.turn_to(View::Channel, cx)))
        })
    }

    /// Lets the user talk in the private conversation in view.
    fn call_button(&self, main: &State, voice: &State, cx: &mut Context<Self>) -> Option<Button> {
        let phone = self.phone.as_ref()?;
        if !phone.can_call() && !phone.in_voice {
            return None;
        }
        let direct = main.directs.get(&phone.channel);
        let ringing = direct.is_some_and(|it| !it.talking.is_empty());
        let button = Button::new("call").small();
        let button = match (phone.in_voice, ringing) {
            (true, _) => button.danger().icon(Glyph::HangUp).label("Hang up"),
            (false, true) => button.primary().icon(Glyph::Call).label("Join call"),
            (false, false) => button.icon(Glyph::Call).label("Call"),
        };
        let moves = voice.in_voice && !phone.in_voice;
        Some(
            button
                .disabled(!phone.in_voice && !phone.is_online())
                .tooltip(if moves { "Moves your voice here" } else { "F2" })
                .on_click(cx.listener(|this, _, _, _| this.toggle_call())),
        )
    }

    /// Everyone sees when messages are kept, and owners can change it.
    fn keep(&self, keep: Keep, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !keep.writable {
            let label = div()
                .flex_none()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(keep.limit.label());
            return (keep.limit != Limit::Nothing).then(|| label.into_any_element());
        }
        if let Some(Removal::Messages(limit)) = &self.removing {
            let limit = *limit;
            let what = match limit {
                Limit::Nothing => "Delete all kept messages",
                _ => "Delete older messages",
            };
            let choice = h_flex()
                .flex_none()
                .gap_2()
                .child(
                    Button::new("delete-messages")
                        .danger()
                        .small()
                        .label(what)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.remove(Removal::Messages(limit), cx);
                        })),
                )
                .child(
                    Button::new("keep-messages")
                        .small()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.removing = None;
                            cx.notify();
                        })),
                );
            return Some(choice.into_any_element());
        }
        let this = cx.entity();
        let button = Button::new("keep")
            .small()
            .label(keep.limit.label())
            .tooltip("How long messages are kept")
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                Limit::CHOICES.into_iter().fold(menu, |menu, limit| {
                    let this = this.clone();
                    let item = PopupMenuItem::new(limit.label())
                        .checked(limit == keep.limit)
                        .on_click(move |_, _, cx| {
                            this.update(cx, |this, cx| this.set_keep(limit, cx));
                        });
                    menu.item(item)
                })
            });
        Some(button.into_any_element())
    }

    fn messages(&self, state: &State, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let place = (state.server.clone(), state.channel.clone());
        let log = self.logs.get(&place).filter(|log| !log.is_empty())?;
        let row = cx.processor(move |this: &mut Self, index: usize, _, cx| {
            let log = this.logs.get(&place);
            // The user has scrolled to the start.
            if index == 0 && log.is_some_and(|log| !log.is_full()) {
                this.load_earlier();
            }
            let entry = this.logs.get(&place).and_then(|log| Log::get(log, index));
            if let Some(Entry::Message { files, .. }) = entry.map(|it| &it.entry)
                && !files.is_empty()
            {
                let files = files.clone();
                this.glimpse(&files);
            }
            let row = this.logs.get(&place).and_then(|log| Log::get(log, index));
            let files = row.and_then(|row| match &row.entry {
                Entry::Message { files, .. } => this.message_files(files, cx),
                Entry::Notice(_) => None,
            });
            let matter = this.in_view().zip(row);
            let matter = matter.and_then(|(state, row)| Matter::message(state, &row.entry));
            let this = cx.entity();
            row.map_or_else(
                || div().into_any_element(),
                |row| {
                    let options = matter.map(|matter| {
                        // Opacity, as the menu has to stay without the pointer.
                        let icon = div().opacity(0.).child(dots());
                        let icon = icon.group_hover(ROW, |icon| icon.opacity(1.));
                        let label = format!("Options for what {} wrote", matter.0.name);
                        let id = format!("options-{}", row.id).into();
                        options(id, label, icon, matter, this).into_any_element()
                    });
                    draw(row, files, options, cx)
                },
            )
        });
        let list = MessageScroller::new("messages", log.scroller.clone(), row)
            .with_row_style(StyleRefinement::default().pb_0());
        Some(list)
    }

    fn composer(&self, state: &State, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let text = self.inputs.message.read(cx).value();
        let length = text.trim().len();
        let too_long = length > MAX_TEXT_BYTES;
        let hint = if let Some(why) = &state.closed {
            why.clone()
        } else if too_long {
            format!("Too long by {} bytes", length - MAX_TEXT_BYTES)
        } else {
            "Markdown works. Shift+Enter starts a new line.".into()
        };
        let can_send = state.is_online() && state.closed.is_none();
        let is_empty = length == 0 && !self.files.has_attached();
        let fits = !too_long && self.files.is_ready();
        let this = cx.entity().downgrade();
        let message = Textarea::new(&self.inputs.message)
            .aria_label("Message")
            .on_paste(move |clipboard, _, cx| {
                let pasted = this.update(cx, |this, cx| this.paste(clipboard, cx));
                pasted.unwrap_or_default()
            });
        let color = if too_long {
            theme.danger
        } else {
            theme.muted_foreground
        };
        v_flex()
            .flex_none()
            .px_5()
            .pb_3()
            .gap_1p5()
            .children(self.outgoing(state, cx))
            .child(
                h_flex()
                    .items_end()
                    .gap_2()
                    .children(
                        self.attach_button(state, cx)
                            .map(|it| it.size(px(SEND_SIZE))),
                    )
                    .child(
                        self.with_suggestions(div(), cx)
                            .flex_1()
                            .min_w_0()
                            .child(message),
                    )
                    .child(
                        Button::new("send")
                            .icon(Glyph::Send)
                            .size(px(SEND_SIZE))
                            .accessibility_label("Send")
                            .tooltip("Send")
                            .disabled(is_empty || !fits || !can_send)
                            .on_click(cx.listener(|this, _, window, cx| this.say(window, cx))),
                    ),
            )
            .child(div().text_xs().text_color(color).child(hint))
    }
}

/// What people say without it going into the chat.
fn captions(state: &State, cx: &App) -> Option<impl IntoElement + use<>> {
    let captions = state.captions();
    let captions: Vec<_> = captions
        .into_iter()
        .map(|(name, remark)| {
            h_flex()
                .items_baseline()
                .gap_2()
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(name_color(name))
                        .child(name.to_string()),
                )
                .child(div().flex_1().min_w_0().child(remark.text.clone()))
        })
        .collect();
    let any = !captions.is_empty();
    any.then(|| {
        v_flex()
            .flex_none()
            .mx_5()
            .mb_2()
            .px_3()
            .py_1p5()
            .gap_1()
            .rounded(cx.theme().radius)
            .bg(cx.theme().muted)
            .text_sm()
            .children(captions)
    })
}

impl BeamSpeak {
    /// Something to tell the user for a moment.
    pub(crate) fn tip(&self, state: &State, cx: &App) -> Option<impl IntoElement + use<>> {
        let tip = state.tip.clone()?;
        let line = h_flex().flex_none().px_5().py_2().gap_2().text_sm();
        let line = line.border_b_1().border_color(cx.theme().border);
        let dot = div().flex_none().size(px(5.)).rounded_full().bg(system());
        let words = div().flex_1().min_w_0().text_color(bright()).child(tip);
        Some(line.child(dot).child(words))
    }

    /// Explains why nothing is happening, if that is so.
    pub(crate) fn trouble(
        &self,
        state: &State,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let status = &state.status;
        // The page about the invite says it.
        let text = status.trouble().filter(|_| state.preview.is_none())?;
        let theme = cx.theme();
        // Waiting is no problem yet.
        let color = match status {
            Status::Refused(_) => theme.danger,
            _ => theme.success,
        };
        let banner = h_flex()
            .flex_none()
            .px_5()
            .py_2()
            .gap_2()
            .text_sm()
            .text_color(bright())
            .bg(color.opacity(0.1))
            .child(Icon::new(Glyph::Warning).small().text_color(color))
            .child(div().flex_1().min_w_0().child(text));
        let sign_in = matches!(status, Status::SignIn(_)).then(|| {
            Button::new("sign-in")
                .primary()
                .small()
                .label("Sign in with your browser")
                .on_click(cx.listener(|this, _, _, _| this.sign_in()))
        });
        let redeem = state.needs_invite.then(|| {
            let link = Input::new(&self.inputs.invite_link).small();
            h_flex()
                .gap_2()
                .child(
                    div()
                        .id("invite-link")
                        .w(px(220.))
                        .child(link.aria_label("Invite link"))
                        .test_support(),
                )
                .child(
                    Button::new("use-invite")
                        .primary()
                        .small()
                        .label("Use invite")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.use_invite(window, cx);
                        })),
                )
        });
        Some(banner.children(sign_in).children(redeem))
    }
}

fn draw(row: &Row, files: Option<AnyElement>, options: Option<AnyElement>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let line = h_flex().w_full().items_start().px_2().gap_3();
    let (name, text, timestamp_ms, mentions) = match &row.entry {
        Entry::Message {
            name,
            text,
            timestamp_ms,
            mentions,
            ..
        } => (name, text, *timestamp_ms, mentions),
        Entry::Notice(text) => {
            return line
                .py_1()
                .items_center()
                .pl(px(37.))
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(div().size(px(5.)).rounded_full().bg(system()))
                .child(text.clone())
                .into_any_element();
        }
    };
    let author = Member {
        name: name.clone(),
        ..Default::default()
    };
    let heading = row.heading.then(|| {
        h_flex()
            .items_baseline()
            .gap_2()
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(name_color(name))
                    .child(name.clone()),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(time(timestamp_ms)),
            )
    });
    let side = div()
        .flex_none()
        .w(px(34.))
        .when(row.heading, |side| side.child(avatar(&author, px(26.), cx)));
    line.group(ROW)
        .when(row.heading, |line| line.pt_3())
        .py_0p5()
        .child(side)
        .child(v_flex().flex_1().min_w_0().children(heading).map(|body| {
            match &row.markdown {
                _ if row.entry.is_missed_call() => body.child(
                    h_flex()
                        .gap_2()
                        .child(Icon::new(Glyph::HangUp).text_color(theme.danger))
                        .child(text.clone()),
                ),
                _ if text.is_empty() => body,
                None => body.child(text.clone()),
                Some(text) => body.child(markdown(row.id, text, mentions.clone())),
            }
            .children(files)
        }))
        .children(options)
        .when(mentions.is_some(), |line| {
            let bar = div().absolute().left_0().top_0().bottom_0();
            line.relative()
                .bg(you().opacity(0.07))
                .child(bar.w(px(3.)).bg(you()))
        })
        .into_any_element()
}

/// Leaves the room to the words.
fn slim() -> TextViewStyle {
    let refine = StyleRefinement::default;
    TextViewStyle::default()
        .paragraph_gap(rems(0.35))
        .heading_font_size(|level, _| match level {
            1 => px(18.),
            2 => px(16.5),
            _ => px(15.),
        })
        .code_block(refine().px_3().py_1p5().rounded(px(8.)))
        .table(refine().rounded(px(8.)))
        .table_cell(refine().py_0p5())
}

/// Shows what someone wrote. It can neither load anything, which would tell
/// its author who is reading, nor lead anywhere but the web.
fn markdown(id: u64, text: &str, own: Option<String>) -> TextView {
    let placeholder = |_: &_| ImageSource::Resource(Resource::Embedded(Glyph::ImageOff.path()));
    TextView::markdown(("message", id), text.to_string())
        .style(slim())
        .markdown_extensions(
            MarkdownExtensions::default()
                .raw_html(false)
                .plugin(Mentions { own }),
        )
        .image_source(placeholder)
        .on_link_click(|url, _, _, cx| {
            if is_web(url) {
                cx.open_url(url);
            }
        })
}

/// With the date, unless that is today.
fn time(timestamp_ms: i64) -> String {
    let time = DateTime::from_timestamp_millis(timestamp_ms).unwrap_or_default();
    let time = time.with_timezone(&Local);
    let is_today = time.date_naive() == Local::now().date_naive();
    let format = if is_today { "%H:%M" } else { "%Y-%m-%d %H:%M" };
    time.format(format).to_string()
}
