//! Where the user begins: their contacts, and who may find or ask them. Also
//! what an invite leads to.

use beamspeak_core::{Contact, ContactAction, Member, Preview, Relation, State, hex};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, Context, Div, FontWeight, SharedString, TestSupportExt, div, px};

use crate::Command;
use crate::app::{BeamSpeak, Removal};
use crate::assets::Glyph;
use crate::matter::{Act, Matter, dots, options};
use crate::members::{copy, plate, row, words};
use crate::people::avatar;
use crate::theme::{bright, system};

const ABOUT: &str = "Choose a channel to read and talk. Nobody sees that you are here until you \
                     write or join voice.";
const ADDING: &str = "You can write to and call each other once both of you accept. In a channel, \
                      the options of a message also let you ask its author.";
const LINK: &str = "Whoever has your link can ask to be your contact. You decide who is.";

const RUNNING: &str = "You stay connected, including in voice. Start BeamSpeak \
                       again to show the window.";

/// Whether the user has an account, and so can have contacts.
pub fn has_account(state: &State) -> bool {
    !state.accounts.is_empty() && !state.handle.is_empty()
}

/// What the first page is called.
pub fn home(state: &State) -> &'static str {
    match has_account(state) {
        true => "Contacts",
        false => "Home",
    }
}

impl BeamSpeak {
    pub(crate) fn contacts(
        &self,
        state: &State,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let content = content()
            .child(div().text_color(muted).child(ABOUT))
            .children(self.question(cx))
            .when(has_account(state), |page| {
                page.children(self.book(state, cx))
                    .child(section("Add a contact", None, cx))
                    .child(self.adding(state, cx))
                    .child(section("What others can see", None, cx))
                    .child(self.visible(state, cx))
            })
            .child(section("On this computer", None, cx))
            .child(self.running(cx));
        page(Glyph::User, home(state).into(), None, content, cx)
    }

    /// Everyone whom the user has to do with.
    fn book(&self, state: &State, cx: &mut Context<Self>) -> Vec<Div> {
        let contacts = &state.contacts;
        let mut parts = Vec::new();
        let mut list = |name: &str, rows: Vec<Div>, cx: &App| {
            if !rows.is_empty() {
                parts.push(section(name, Some(rows.len()), cx));
                parts.push(plate(cx).children(rows));
            }
        };
        let asking = contacts.asking.iter().enumerate();
        let asking = asking.map(|(index, it)| {
            contact(index, it, "Wants to be your contact", cx)
                .child(
                    self.contact_button("accept", index, "Accept", it, ContactAction::Ask, cx)
                        .primary(),
                )
                .child(self.contact_button(
                    "decline",
                    index,
                    "Decline",
                    it,
                    ContactAction::Decline,
                    cx,
                ))
        });
        let rows = asking.collect();
        list("Requests", rows, cx);

        let people = contacts.people.iter().enumerate();
        let people = people.map(|(index, it)| {
            let handle = it.handle.clone();
            let write = Button::new(("write", index))
                .small()
                .icon(Glyph::Message)
                .tooltip("Write in private")
                .accessibility_label(format!("Write to {handle} in private"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.write_to(vec![handle.clone()], window, cx);
                }));
            let matter = Matter::person(state, &it.handle, it.account);
            let acts = vec![Act::Remove, Act::Block];
            let id = SharedString::from(format!("contact-{index}"));
            let label = format!("Options for {}", it.handle);
            let more = options(id, label, dots(), (matter, acts), cx.entity());
            contact(index, it, if it.online { "Online" } else { "" }, cx)
                .when(state.has_directs, |row| row.child(write))
                .child(more)
        });
        let rows = people.collect();
        list("Contacts", rows, cx);

        let asked = contacts.asked.iter().enumerate();
        let asked = asked.map(|(index, it)| {
            contact(index, it, "Has not answered yet", cx).child(self.contact_button(
                "withdraw",
                index,
                "Take back",
                it,
                ContactAction::Remove,
                cx,
            ))
        });
        let rows = asked.collect();
        list("Asked", rows, cx);

        let blocked = blocked(state);
        let blocked = blocked.iter().enumerate().map(|(index, it)| {
            let (user, name) = (it.account, it.handle.clone());
            contact(index, it, "", cx).child(
                Button::new(("unblock", index))
                    .small()
                    .label("Unblock")
                    .accessibility_label(format!("Unblock {name}"))
                    .on_click(cx.listener(move |this, _, _, _| {
                        this.send(Command::Block {
                            user,
                            name: name.clone(),
                            blocked: false,
                        });
                    })),
            )
        });
        let rows = blocked.collect();
        list("Blocked", rows, cx);

        if contacts.known && contacts.people.is_empty() {
            let note = "No contacts yet. Nobody can write to you in private until you accept them.";
            let note = div().text_color(cx.theme().muted_foreground).child(note);
            parts.insert(0, note);
        }
        parts
    }

    fn contact_button(
        &self,
        id: &'static str,
        index: usize,
        label: &'static str,
        contact: &Contact,
        action: fn([u8; 32]) -> ContactAction,
        cx: &mut Context<Self>,
    ) -> Button {
        let account = contact.account;
        Button::new((id, index))
            .small()
            .label(label)
            .accessibility_label(format!("{label} {}", contact.handle))
            .on_click(cx.listener(move |this, _, _, _| {
                this.send(Command::Contact(action(account)));
            }))
    }

    fn adding(&self, state: &State, cx: &mut Context<Self>) -> Div {
        let contacts = &state.contacts;
        let button = |id: &'static str, label: &'static str, action: ContactAction| {
            let button = Button::new(id).label(label);
            button.on_click(cx.listener(move |this, _, _, _| {
                this.send(Command::Contact(action.clone()));
            }))
        };
        let look = h_flex()
            .gap_2()
            .child(
                div()
                    .id("their-link")
                    .flex_1()
                    .child(Input::new(&self.inputs.contact_link).aria_label("Contact link"))
                    .test_support(),
            )
            .child(
                Button::new("open-link")
                    .label("Open link")
                    .on_click(cx.listener(|this, _, window, cx| this.look_up(window, cx))),
            );
        let invited = contacts.invited.as_ref().map(|(owner, _)| {
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(bright())
                        .child(format!("@{}", owner.handle)),
                )
                .child(
                    button(
                        "ask-owner",
                        "Ask to be a contact",
                        ContactAction::AskInvited,
                    )
                    .primary(),
                )
                .child(button("dismiss-owner", "Not now", ContactAction::Dismiss))
        });
        let own = match contacts.link.is_empty() {
            true => h_flex().child(button(
                "show-link",
                "Create my contact link",
                ContactAction::Link(true),
            )),
            false => h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(bright())
                        .child(contacts.link.clone()),
                )
                .child(copy("copy-mine", &contacts.link).primary())
                .child(
                    self.sure_button("new-link", "New link", Removal::Link(true), cx)
                        .tooltip("The old one stops working"),
                )
                .child(self.sure_button("end-link", "Turn off", Removal::Link(false), cx)),
        };
        let theme = cx.theme();
        let problem = contacts.problem.clone();
        plate(cx)
            .p_4()
            .gap_3()
            .child(div().text_color(theme.muted_foreground).child(ADDING))
            .child(look)
            .children(invited)
            .child(own)
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(LINK),
            )
            .children(problem.map(|it| div().text_color(theme.danger).child(it)))
    }

    fn running(&self, cx: &mut Context<Self>) -> Div {
        let notifications = Checkbox::new("notifications")
            .label("Show desktop notifications for messages and calls")
            .checked(self.notifications)
            .on_click(cx.listener(|this, checked, _, cx| {
                this.notifications = *checked;
                if !*checked {
                    this.calm_all(cx);
                }
                this.send(Command::Notifications(*checked));
                cx.notify();
            }));
        let keep = Checkbox::new("keep-running")
            .label("Keep running when the window is closed")
            .checked(self.keeps_running)
            .on_click(cx.listener(|this, checked, _, cx| this.keep_running(*checked, cx)));
        let note = div()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(RUNNING);
        let quit = Button::new("quit")
            .label("Quit BeamSpeak")
            .on_click(|_, _, cx| cx.quit());
        plate(cx)
            .p_4()
            .gap_3()
            .child(notifications)
            .child(self.microphone_picker(cx))
            .child(keep)
            .child(note)
            .when(self.keeps_running, |it| it.child(h_flex().child(quit)))
    }

    fn microphone_picker(&self, cx: &mut Context<Self>) -> Div {
        let name = self
            .microphone
            .as_ref()
            .map_or("System default", |it| it.1.as_str());
        let choose = Button::new("microphones")
            .small()
            .label(if self.microphones.is_some() {
                "Refresh"
            } else {
                "Choose"
            })
            .loading(self.finding_microphones)
            .disabled(self.finding_microphones)
            .on_click(cx.listener(|this, _, _, cx| {
                this.finding_microphones = true;
                this.send(Command::ListMicrophones);
                cx.notify();
            }));
        let panel = v_flex().gap_2().child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(format!("Microphone: {name}")),
                )
                .child(choose),
        );
        let Some(devices) = &self.microphones else {
            return panel;
        };
        let choices = std::iter::once(None).chain(devices.iter().cloned().map(Some));
        let choices = choices.enumerate().map(|(index, choice)| {
            let label = choice
                .as_ref()
                .map_or_else(|| "System default".into(), |it| it.1.clone());
            Button::new(("microphone", index))
                .small()
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send(Command::Microphone(choice.as_ref().map(|it| it.0.clone())));
                    this.microphone = choice.clone();
                    this.microphones = None;
                    cx.notify();
                }))
        });
        panel
            .children(choices)
            .when(devices.is_empty(), |it| {
                it.child("No microphones found. Check system permissions.")
            })
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("Changes apply immediately in voice and last until you quit."),
            )
    }

    fn visible(&self, state: &State, cx: &mut Context<Self>) -> Div {
        let status = Checkbox::new("share-status")
            .label("Show my contacts when I am online, but not where")
            .checked(state.contacts.shares_status)
            .on_click(cx.listener(|this, checked, _, _| {
                this.send(Command::Contact(ContactAction::ShareStatus(*checked)));
            }));
        let panel = plate(cx).p_4().gap_3().child(status);
        if state.is_guest || !state.is_online() {
            return panel;
        }
        let found = Checkbox::new("discoverable")
            .label("Let members of this server find me by name")
            .checked(state.discoverable)
            .on_click(cx.listener(|this, checked, _, _| {
                this.send(Command::SetDiscoverable(*checked));
            }));
        let search = h_flex()
            .gap_2()
            .child(
                div()
                    .id("wanted")
                    .flex_1()
                    .child(Input::new(&self.inputs.wanted).aria_label("Find a member by name"))
                    .test_support(),
            )
            .child(
                Button::new("find")
                    .label("Find")
                    .on_click(cx.listener(|this, _, _, cx| this.search(cx))),
            );
        let panel = panel.child(found).child(search);
        let Some(people) = &state.found else {
            return panel;
        };
        if people.is_empty() {
            let note = "Nobody by that name lets others find them here.";
            return panel.child(div().text_color(cx.theme().muted_foreground).child(note));
        }
        let rows = people.iter().enumerate().map(|(index, it)| {
            let (note, label) = match state.contacts.relation(&it.account) {
                Relation::Contact => ("Contact", None),
                Relation::Asked => ("Asked", None),
                Relation::Blocked => ("Blocked", None),
                Relation::Asking => ("Wants to be your contact", Some("Accept")),
                Relation::Stranger => ("", Some("Ask to be a contact")),
            };
            let button =
                label.map(|it2| self.contact_button("ask", index, it2, it, ContactAction::Ask, cx));
            contact(index, it, note, cx).children(button)
        });
        let rows: Vec<_> = rows.collect();
        panel.children(rows)
    }

    /// What an invite to a channel leads to, before the user accepts it.
    pub(crate) fn preview(
        &self,
        state: &State,
        preview: &Preview,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let buttons = h_flex()
            .gap_2()
            .child(
                Button::new("accept-invite")
                    .primary()
                    .label("Accept invite")
                    .disabled(state.is_waiting())
                    .on_click(cx.listener(|this, _, _, _| this.send(Command::AcceptInvite))),
            )
            .child(
                Button::new("decline-invite")
                    .label("Not now")
                    .on_click(cx.listener(|this, _, window, cx| this.decline_invite(window, cx))),
            );
        let content = content()
            .child(div().text_color(muted).child(preview.explain()))
            .child(buttons);
        page(Glyph::Hash, preview.title(), None, content, cx)
    }
}

/// At the account service, and those whom only a server or this client knows.
fn blocked(state: &State) -> Vec<Contact> {
    let mut blocked = state.contacts.blocked.clone();
    for (account, handle) in &state.blocked {
        if !blocked.iter().any(|it| it.account == *account) {
            blocked.push(Contact {
                account: *account,
                handle: match handle.is_empty() {
                    true => hex(&account[..4]),
                    false => handle.clone(),
                },
                online: false,
            });
        }
    }
    blocked
}

fn contact(index: usize, contact: &Contact, note: &str, cx: &App) -> Div {
    let member = Member {
        name: contact.handle.clone(),
        ..Default::default()
    };
    let color = match contact.online {
        true => system(),
        false => cx.theme().muted_foreground,
    };
    row(index, cx)
        .child(avatar(&member, px(26.), cx))
        .child(words(contact.handle.clone(), note.into(), color))
}

pub fn section(name: &str, count: Option<usize>, cx: &App) -> Div {
    let count = count.map(|it| format!(" \u{b7} {it}")).unwrap_or_default();
    div()
        .pt_4()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(format!("{name}{count}"))
}

/// What a page is about, as wide as is good to read.
pub fn content() -> Div {
    v_flex().w_full().max_w(px(600.)).gap_3()
}

/// A page other than a conversation.
pub fn page(glyph: Glyph, title: String, close: Option<Button>, content: Div, cx: &App) -> Div {
    let theme = cx.theme();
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
                .flex_1()
                .min_w_0()
                .truncate()
                .text_lg()
                .font_weight(FontWeight::MEDIUM)
                .text_color(bright())
                .child(title),
        )
        .children(close);
    let scroller = v_flex()
        .size_full()
        .overflow_y_scrollbar()
        .p_5()
        .items_center()
        .child(content);
    v_flex()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(heading)
        .child(div().flex_1().min_h_0().child(scroller))
}
