//! What the user can do about someone, or about a message of theirs.

use beamspeak_core::{Attachment, ContactAction, Entry, Relation, State};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Icon, Sizable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{ClipboardItem, Context, Entity, SharedString, Window, div};

use crate::Command;
use crate::app::{BeamSpeak, View};
use crate::assets::Glyph;
use crate::theme::bright;

/// Someone, or a message of theirs.
#[derive(Debug, Clone, PartialEq)]
pub struct Matter {
    pub channel: String,
    pub name: String,
    pub user: [u8; 32],
    /// Zero if this is not about a message, or it is not kept.
    pub number: u64,
    pub text: String,
    pub files: Vec<Attachment>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    Copy,
    Save,
    Write,
    Ask,
    Accept,
    Withdraw,
    Remove,
    Report,
    Block,
    Unblock,
    Delete,
}

impl Act {
    fn label(self) -> &'static str {
        match self {
            Self::Copy => "Copy text",
            Self::Save => "Save files",
            Self::Write => "Write in private",
            Self::Ask => "Ask to be a contact",
            Self::Accept => "Accept as a contact",
            Self::Withdraw => "Take back contact request",
            Self::Remove => "Remove contact",
            Self::Report => "Report",
            Self::Block => "Block",
            Self::Unblock => "Unblock",
            Self::Delete => "Delete",
        }
    }
}

impl Matter {
    pub fn message(state: &State, entry: &Entry) -> Option<(Self, Vec<Act>)> {
        let Entry::Message {
            name,
            text,
            number,
            user,
            files,
            ..
        } = entry
        else {
            return None;
        };
        let mut acts = Vec::new();
        if !text.is_empty() {
            acts.push(Act::Copy);
        }
        if !files.is_empty() {
            acts.push(Act::Save);
        }
        if state.may_erase(entry) {
            acts.push(Act::Delete);
        }
        let matter = Self {
            number: *number,
            text: text.clone(),
            files: files.clone(),
            ..Self::person(state, name, *user)
        };
        acts.extend(about(state, user));
        Some((matter, acts))
    }

    pub fn person(state: &State, name: &str, user: [u8; 32]) -> Self {
        Self {
            channel: state.channel.clone(),
            name: name.into(),
            user,
            number: 0,
            text: String::new(),
            files: Vec::new(),
        }
    }
}

/// What the user can do about someone.
pub fn about(state: &State, user: &[u8; 32]) -> Vec<Act> {
    let block = match state.blocked.contains_key(user) {
        true => Act::Unblock,
        false => Act::Block,
    };
    if !state.is_other(user) {
        return Vec::new();
    }
    let relation = state.contacts.relation(user);
    let mut acts = match relation {
        _ if !state.contacts.known => vec![],
        Relation::Stranger => vec![Act::Ask],
        Relation::Asking => vec![Act::Accept],
        Relation::Asked => vec![Act::Withdraw],
        Relation::Contact => vec![Act::Write, Act::Remove],
        Relation::Blocked => vec![],
    };
    acts.extend([Act::Report, block]);
    acts
}

/// A button that offers these.
pub fn options(
    id: SharedString,
    label: String,
    icon: impl IntoElement,
    (matter, acts): (Matter, Vec<Act>),
    this: Entity<BeamSpeak>,
) -> impl IntoElement {
    Button::new(id)
        .ghost()
        .xsmall()
        .child(icon)
        .accessibility_label(label)
        .dropdown_menu(move |menu, _, _| {
            acts.iter().fold(menu, |menu, act| {
                let (this, matter, act) = (this.clone(), matter.clone(), *act);
                let item = PopupMenuItem::new(act.label()).on_click(move |_, window, cx| {
                    let matter = matter.clone();
                    this.update(cx, |this, cx| this.act(act, matter, window, cx));
                });
                menu.item(item)
            })
        })
}

impl BeamSpeak {
    /// Does this, or asks first if it cannot be undone.
    fn act(&mut self, act: Act, matter: Matter, window: &mut Window, cx: &mut Context<Self>) {
        match act {
            Act::Copy => cx.write_to_clipboard(ClipboardItem::new_string(matter.text)),
            Act::Save => self.save_files(matter.files, cx),
            Act::Unblock => self.send(Command::Block {
                user: matter.user,
                name: matter.name,
                blocked: false,
            }),
            Act::Write => {
                let state = self.state.as_ref();
                let mut people = state.iter().flat_map(|it| &it.contacts.people);
                if let Some(contact) = people.find(|it| it.account == matter.user) {
                    let handle = contact.handle.clone();
                    self.write_to(vec![handle], window, cx);
                }
            }
            Act::Ask | Act::Accept => {
                self.send(Command::Contact(ContactAction::Ask(matter.user)));
            }
            Act::Withdraw => self.send(Command::Contact(ContactAction::Remove(matter.user))),
            Act::Remove | Act::Report | Act::Block | Act::Delete => {
                if self.page() != View::Contacts {
                    self.turn_to(View::Chat, cx);
                }
                if act == Act::Report {
                    self.inputs.reason.update(cx, |reason, cx| {
                        reason.set_value("", window, cx);
                        reason.focus(window, cx);
                    });
                }
                self.asking = Some((act, matter));
            }
        }
        cx.notify();
    }

    /// Does what the user was asked about.
    pub(crate) fn confirm(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some((act, matter)) = self.asking.take() else {
            return;
        };
        let Matter {
            channel,
            name,
            user,
            number,
            text,
            files,
        } = matter;
        self.send(match act {
            Act::Report => Command::Report {
                channel,
                user,
                number,
                text,
                files,
                reason: self.inputs.reason.read(cx).value().trim().to_string(),
            },
            Act::Delete => Command::Erase { channel, number },
            Act::Remove => Command::Contact(ContactAction::Remove(user)),
            _ => Command::Block {
                user,
                name,
                blocked: true,
            },
        });
        cx.notify();
    }

    /// Asks whether to go through with it.
    pub(crate) fn question(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (
            act,
            Matter {
                name, text, files, ..
            },
        ) = self.asking.as_ref()?;
        let (title, note) = match act {
            Act::Report => (
                format!("Report {name}?"),
                if text.is_empty() && files.is_empty() {
                    "The server and its owners will see your report and your name. They can answer only if they are your contacts."
                } else {
                    "The server and its owners will see this message, your report and your name. They can answer only if they are your contacts."
                },
            ),
            Act::Delete => (
                "Delete this message?".into(),
                "It will be gone for everyone.",
            ),
            Act::Remove => (
                format!("Remove {name} from your contacts?"),
                "You can no longer write to or call each other, on any server. Both of you keep \
                 what was written.",
            ),
            _ => (
                format!("Block {name}?"),
                "You will not see or hear them or their agents any more, and they stop being a \
                 contact. They are not told, and can still follow what you say in channels.",
            ),
        };
        let theme = cx.theme();
        let reason = (*act == Act::Report)
            .then(|| Input::new(&self.inputs.reason).aria_label("What is wrong? (optional)"));
        let go = Button::new("confirm").danger().small().label(act.label());
        let go = go.on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx)));
        let stay = Button::new("cancel").small().label("Cancel");
        let stay = stay.on_click(cx.listener(|this, _, _, cx| {
            this.asking = None;
            cx.notify();
        }));
        let panel = v_flex()
            .flex_none()
            .mx_5()
            .mb_2()
            .p_3()
            .gap_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .child(div().text_color(bright()).child(title))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(note),
            );
        let buttons = h_flex().gap_2().child(go).child(stay);
        Some(panel.children(reason).child(buttons))
    }
}

pub fn dots() -> Icon {
    Icon::new(Glyph::Ellipsis).small()
}
