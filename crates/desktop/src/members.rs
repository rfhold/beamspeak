//! Who may use the server or enter a channel, and who can let others in.

use std::time::{SystemTime, UNIX_EPOCH};

use beamspeak_core::{Allowed, Inviting, Member, OpenInvite, Person, Rules, State, file_size};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::NumberInput;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Disableable, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{App, ClipboardItem, Context, Div, FontWeight, Hsla, TestSupportExt, div, px};

use crate::Command;
use crate::app::{BeamSpeak, Removal, View};
use crate::assets::Glyph;
use crate::contacts::{content, page, section};
use crate::dots::activity;
use crate::people::avatar;
use crate::theme::{bright, line};

const SERVER: &str = "An invite makes someone a member of this server. It does not put them into \
                      a channel, open private channels, or make them your contact.";
const PRIVATE: &str = "Only owners and people who were let in can enter this channel. An invite \
                       leads here and nowhere else.";
const OPEN: &str = "Every member of this server can enter this channel. An invite lets in people \
                    who are no members, as guests of this channel only.";

impl BeamSpeak {
    /// Of the server, or of the channel whose access is in view.
    pub(crate) fn members(
        &self,
        state: &State,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let muted = cx.theme().muted_foreground;
        let channel = &self.managed;
        let listed = state.channels.iter().find(|it| it.name == *channel);
        let private = match &state.access {
            Some(access) => access.private,
            None => listed.is_some_and(|it| it.private),
        };
        let is_server = channel.is_empty();
        let (glyph, title, about) = match is_server {
            true if state.can_manage => (Glyph::Users, "Members".into(), SERVER),
            true => (Glyph::Users, "Invite people".into(), SERVER),
            false if private => (Glyph::Lock, channel.clone(), PRIVATE),
            false => (Glyph::Hash, channel.clone(), OPEN),
        };
        let can_invite = match is_server {
            true => state.can_invite,
            false => state.is_owner || listed.is_some_and(|it| it.can_invite),
        };
        let status = if !state.is_online() {
            Some(div().child("Not connected"))
        } else {
            let waits = self.is_loading(state);
            waits.then(|| div().child(activity(12, self.seconds())))
        };
        let granted = listed.is_some_and(|it| it.granted);
        let endings = h_flex()
            .pt_4()
            .gap_2()
            .children(
                granted
                    .then(|| self.sure_button("give-up", "Give up my access", Removal::Access, cx)),
            )
            .children((!is_server && state.is_owner).then(|| {
                self.sure_button("delete-channel", "Delete channel", Removal::Channel, cx)
            }));
        let content = content()
            .child(div().text_color(muted).child(about))
            .children(can_invite.then(|| self.invitation(state, cx)))
            .children(status.map(|status| status.pt_3().text_color(muted)))
            .when(state.is_online(), |page| {
                page.children(self.rule_list(state, cx))
                    .children(self.roster(state, private, cx))
                    .child(endings)
            });
        let close = Button::new("close-members")
            .label("Close")
            .on_click(cx.listener(|this, _, _, cx| this.turn_to(View::Chat, cx)));
        page(glyph, title, Some(close), content, cx)
    }

    /// Does it on the second click.
    pub(crate) fn sure_button(
        &self,
        id: &'static str,
        label: &'static str,
        what: Removal,
        cx: &Context<Self>,
    ) -> Button {
        let sure = self.removing.as_ref() == Some(&what);
        Button::new(id)
            .danger()
            .label(if sure { "Sure?" } else { label })
            .accessibility_label(label)
            .on_click(cx.listener(move |this, _, _, cx| this.remove(what.clone(), cx)))
    }

    /// Makes a link to send to others.
    fn invitation(&self, state: &State, cx: &mut Context<Self>) -> Div {
        let shown = state.invite.as_ref();
        let Some(invite) = shown.filter(|it| it.channel == self.managed) else {
            let people = NumberInput::new(&self.inputs.invited).accessibility_label("People");
            let label = div().text_color(cx.theme().muted_foreground);
            let past = (!self.managed.is_empty() && state.is_owner).then(|| {
                Checkbox::new("past")
                    .label("Show what was kept before")
                    .checked(self.past)
                    .on_click(cx.listener(|this, checked, _, cx| {
                        this.past = *checked;
                        cx.notify();
                    }))
            });
            return h_flex()
                .flex_wrap()
                .gap_2()
                .child(label.child("People"))
                .child(div().id("invited").w(px(110.)).child(people).test_support())
                .children(past)
                .child(
                    Button::new("invite")
                        .primary()
                        .icon(Glyph::Plus)
                        .label("Create invite link")
                        .disabled(!state.is_online())
                        .on_click(cx.listener(|this, _, window, cx| this.invite(window, cx))),
                );
        };
        let code = invite.code.clone();
        let buttons = h_flex()
            .gap_2()
            .child(copy("copy-invite", &invite.link).primary())
            .child(
                Button::new("dismiss-invite")
                    .label("Done")
                    .on_click(cx.listener(|this, _, _, _| this.dismiss_invite())),
            )
            .child(
                Button::new("cancel-invite")
                    .danger()
                    .label("Cancel invite")
                    .on_click(cx.listener(move |this, _, _, _| {
                        this.cancel_invite(&code);
                        this.dismiss_invite();
                    })),
            );
        plate(cx)
            .p_4()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(invite.instructions()),
            )
            .child(
                div()
                    .truncate()
                    .text_color(bright())
                    .child(invite.link.clone()),
            )
            .child(buttons)
    }

    /// Who can enter and invite others, for owners to decide.
    fn rule_list(&self, state: &State, cx: &mut Context<Self>) -> Vec<Div> {
        let is_server = self.managed.is_empty();
        let allowed = match is_server {
            true => state.can_manage,
            false => state.is_owner,
        };
        let Some((private, inviting)) = self.rules(state).filter(|_| allowed) else {
            return Vec::new();
        };
        let muted = cx.theme().muted_foreground;
        let mut rules = plate(cx);
        if !is_server {
            let label = |private: bool| match private {
                true => "Only people let in",
                false => "Every member",
            };
            let this = cx.entity();
            let menu = Button::new("entry")
                .small()
                .label(label(private))
                .accessibility_label("Who can enter")
                .dropdown_caret(true)
                .dropdown_menu(move |menu, _, _| {
                    [false, true].into_iter().fold(menu, |menu, choice| {
                        let this = this.clone();
                        let item = PopupMenuItem::new(label(choice))
                            .checked(choice == private)
                            .on_click(move |_, _, cx| {
                                this.update(cx, |this, cx| {
                                    this.removing = None;
                                    if private && !choice {
                                        this.remove(Removal::Privacy, cx);
                                    } else {
                                        this.change_rules(|rules| rules.0 = choice);
                                    }
                                });
                            });
                        menu.item(item)
                    })
                });
            let line = row(0, cx);
            rules = rules.child(match self.removing == Some(Removal::Privacy) {
                true => line
                    .child(words(
                        "Open it to every member?".into(),
                        "They can then read everything that it has kept.".into(),
                        muted,
                    ))
                    .child(
                        Button::new("open-up")
                            .danger()
                            .small()
                            .label("Open channel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.remove(Removal::Privacy, cx);
                            })),
                    )
                    .child(
                        Button::new("stay-private")
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.removing = None;
                                cx.notify();
                            })),
                    ),
                false => line
                    .child(words("Who can enter".into(), "".into(), muted))
                    .child(menu),
            });
        }
        let this = cx.entity();
        let current = inviting.label();
        let menu = Button::new("inviting")
            .small()
            .label(current)
            .accessibility_label("Who can invite others")
            .dropdown_caret(true)
            .dropdown_menu(move |menu, _, _| {
                inviting.choices().into_iter().fold(menu, |menu, choice| {
                    let this = this.clone();
                    let item = PopupMenuItem::new(choice.label())
                        .checked(choice.label() == current)
                        .on_click(move |_, _, cx| {
                            let choice = choice.clone();
                            this.read(cx).change_rules(|rules| rules.1 = choice);
                        });
                    menu.item(item)
                })
            });
        let note = match is_server {
            true => "Owners always can, and guests never.",
            false => "Owners always can. Guests can only if you select them.",
        };
        let line = row(usize::from(!is_server), cx);
        let line = line.child(words("Who can invite others".into(), note.into(), muted));
        let mut rules = rules.child(line.child(menu));
        if let Some(current) = state.rules.filter(|_| is_server) {
            for line in self.server_rules(current, cx) {
                rules = rules.child(line);
            }
        }
        vec![section("Rules", None, cx), rules]
    }

    /// What people may do on the whole server.
    fn server_rules(&self, current: Rules, cx: &mut Context<Self>) -> [Div; 3] {
        let muted = cx.theme().muted_foreground;
        let allowed = |change: fn(&mut Rules, Allowed)| {
            Allowed::CHOICES.map(|it| {
                let mut rules = current;
                change(&mut rules, it);
                (it.label().to_string(), rules)
            })
        };
        let spaces = current.spaces().into_iter().map(|(file_space, label)| {
            let rules = Rules {
                file_space,
                ..current
            };
            (label, rules)
        });
        let used = file_size(current.file_space_used);
        let lines = [
            (
                "files",
                "Who can send files",
                "Up to 25 MB each. They go when their message does.".to_string(),
                allowed(|rules, it| rules.files = it).to_vec(),
            ),
            (
                "space",
                "Space for files",
                format!("{used} used. Once it is full, nobody can send more."),
                spaces.collect(),
            ),
            (
                "sharing",
                "Who can share screens and cameras",
                "In channels and in calls.".to_string(),
                allowed(|rules, it| rules.sharing = it).to_vec(),
            ),
        ];
        let mut index = 0;
        lines.map(|(id, name, note, choices)| {
            index += 1;
            let shown = choices.iter().find(|it| it.1 == current);
            let shown = shown.map(|it| it.0.clone()).unwrap_or_default();
            let this = cx.entity();
            let menu = Button::new(id)
                .small()
                .label(shown)
                .accessibility_label(name)
                .dropdown_caret(true)
                .dropdown_menu(move |menu, _, _| {
                    choices.iter().fold(menu, |menu, (label, rules)| {
                        let (this, rules) = (this.clone(), *rules);
                        let item = PopupMenuItem::new(label.clone())
                            .checked(rules == current)
                            .on_click(move |_, _, cx| this.read(cx).send(Command::SetRules(rules)));
                        menu.item(item)
                    })
                });
            let line = row(index, cx);
            line.child(words(name.into(), note, muted)).child(menu)
        })
    }

    fn roster(&self, state: &State, private: bool, cx: &mut Context<Self>) -> Vec<Div> {
        let members = state.roster.as_ref().map_or(&[][..], |it| &it.people);
        let let_in = state.access.as_ref().map_or(&[][..], |it| &it.people);
        let rules = self.rules(state).map(|it| it.1);
        let selected = match &rules {
            Some(Inviting::Selected(users)) => Some(users),
            _ => None,
        };
        let is_server = self.managed.is_empty();
        let (name, people) = match is_server {
            true => ("People with access", members),
            false => ("People who were let in", let_in),
        };
        let mut parts = Vec::new();
        if !people.is_empty() {
            let mut list = plate(cx);
            for (index, person) in people.iter().enumerate() {
                // Members can enter an open channel anyway.
                let removable = is_server || private || person.is_guest;
                list = list.child(self.person(index, person, removable, cx));
            }
            parts.extend([section(name, Some(people.len()), cx), list]);
        }
        if let Some(selected) = selected {
            let here = let_in.iter().filter(|_| !is_server);
            let everyone = members.iter().filter(|it| !it.is_guest);
            let everyone = everyone.filter(|_| is_server || !private);
            let mut candidates: Vec<&Person> = Vec::new();
            for person in everyone.chain(here).filter(|it| !it.is_owner) {
                if !candidates.iter().any(|it| it.user == person.user) {
                    candidates.push(person);
                }
            }
            let mut list = plate(cx);
            for (index, person) in candidates.iter().enumerate() {
                let user = person.user;
                let checkbox = Checkbox::new(("inviter", index))
                    .checked(selected.contains(&user))
                    .accessibility_label(format!("{} can invite others", person.name))
                    .on_click(cx.listener(move |this, _, _, _| {
                        this.change_rules(|rules| rules.1.toggle(user));
                    }));
                list = list.child(describe(index, person, cx).child(checkbox));
            }
            if !candidates.is_empty() {
                let heading = section("Who can invite", Some(selected.len()), cx);
                parts.extend([heading, list]);
            }
        }
        let invites = state.open_invites(&self.managed);
        if !invites.is_empty() {
            let mut list = plate(cx);
            for (index, invite) in invites.iter().enumerate() {
                list = list.child(open_invite(index, invite, cx));
            }
            parts.extend([section("Open invites", Some(invites.len()), cx), list]);
        }
        parts
    }

    fn person(
        &self,
        index: usize,
        person: &Person,
        removable: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let what = match self.managed.is_empty() {
            true => Removal::Member(person.user),
            false => Removal::Guest(person.user),
        };
        let sure = self.removing.as_ref() == Some(&what);
        let button = (!person.is_owner && removable).then(|| {
            Button::new(("remove", index))
                .small()
                .danger()
                .label(if sure { "Sure?" } else { "Remove" })
                .accessibility_label(format!("Remove {}", person.name))
                .on_click(cx.listener(move |this, _, _, cx| this.remove(what.clone(), cx)))
        });
        describe(index, person, cx).children(button)
    }
}

fn describe(index: usize, person: &Person, cx: &App) -> Div {
    let member = Member {
        name: person.name.clone(),
        ..Default::default()
    };
    let you = if person.is_me { " (you)" } else { "" };
    row(index, cx)
        .child(avatar(&member, px(26.), cx))
        .child(words(
            format!("{}{you}", person.name),
            person.note().into(),
            cx.theme().muted_foreground,
        ))
}

fn open_invite(index: usize, invite: &OpenInvite, cx: &mut Context<BeamSpeak>) -> Div {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.unwrap_or_default().as_millis() as u64;
    let color = if invite.ends_soon(now) {
        cx.theme().danger
    } else {
        cx.theme().muted_foreground
    };
    // Enough to find it again in a message.
    let name = invite.code.get(..8).unwrap_or(&invite.code);
    let code = invite.code.clone();
    row(index, cx)
        .child(words(format!("Invite {name}"), invite.note(now), color))
        .child(copy(("copy", index), &invite.link).small())
        .child(
            Button::new(("cancel", index))
                .small()
                .danger()
                .label("Cancel")
                .accessibility_label(format!("Cancel invite {name}"))
                .on_click(cx.listener(move |this, _, _, _| this.cancel_invite(&code))),
        )
}

pub fn copy(id: impl Into<gpui_kit::ElementId>, link: &str) -> Button {
    let link = link.to_string();
    Button::new(id)
        .label("Copy link")
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(link.clone())))
}

pub fn plate(cx: &App) -> Div {
    v_flex()
        .w_full()
        .rounded(px(16.))
        .border_1()
        .border_color(line())
        .bg(cx.theme().sidebar)
}

pub fn row(index: usize, cx: &App) -> Div {
    h_flex()
        .pl_4()
        .pr_3()
        .py_2()
        .gap_3()
        .when(index > 0, |row| {
            row.border_t_1().border_color(cx.theme().border)
        })
}

/// A name and what there is to say about it.
pub fn words(name: String, note: String, color: Hsla) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(bright())
                .child(name),
        )
        .when(!note.is_empty(), |words| {
            words.child(div().text_xs().text_color(color).child(note))
        })
}
