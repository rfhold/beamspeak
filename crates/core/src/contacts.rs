//! Contacts, as the account services keep them. Only those can write to the user
//! in private, and only if they accept each other.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use beamspeak_protocol::contact_request::Action;
use beamspeak_protocol::{self as pb, Message, contact_link};

use crate::client::{Alert, Client, Destination, ticks};
use crate::invite::parse_contact;
use crate::session::Output;
use crate::state::{Contact, Contacts};

/// How often to ask who is online and who has asked.
const RENEWAL: Duration = Duration::from_secs(30);
/// How long an answer can take, or it may never come.
const PATIENCE: Duration = Duration::from_secs(20);

/// What the user can do about their contacts. Others are named by account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContactAction {
    /// Asks them, or accepts what they asked.
    Ask([u8; 32]),
    /// Looks whose link this is, for [`Contacts::invited`].
    Look(String),
    /// Asks whoever is there.
    AskInvited,
    Dismiss,
    Decline([u8; 32]),
    /// Also takes back a request.
    Remove([u8; 32]),
    /// Makes a new link, or ends the last one.
    Link(bool),
    ShareStatus(bool),
}

/// What one service knows.
#[derive(Default)]
pub(crate) struct Book {
    pub contacts: Contacts,
    /// The tick at which to ask again.
    due: u64,
    /// The number of the latest question that was answered.
    answered: u64,
}

pub(crate) struct Question {
    accounts: String,
    number: u64,
    why: Why,
}

enum Why {
    Lists,
    /// The user wants it.
    Action,
    Look(String),
    /// For a conversation that is open.
    Consent(Destination),
    /// To open one with these people.
    Open(String, Vec<String>),
}

fn read(people: Vec<pb::Contact>) -> Vec<Contact> {
    let people = people.into_iter().filter_map(|it| {
        Some(Contact {
            account: it.account.as_ref().try_into().ok()?,
            handle: Some(it.handle).filter(|it| pb::is_name(it))?,
            online: it.online,
        })
    });
    let mut people: Vec<_> = people.collect();
    people.sort_by_key(|it| (!it.online, it.handle.to_lowercase()));
    people
}

fn bytes<T: From<Vec<u8>>>(account: &[u8; 32]) -> T {
    account.to_vec().into()
}

impl Client {
    /// Does this at the service with the user's account for the server that they
    /// look at. The outcome is in [`crate::State::contacts`].
    pub fn contact(&mut self, action: ContactAction) {
        let accounts = self.state().accounts.clone();
        let Some(book) = self.books.get_mut(&accounts) else {
            let why = "contacts need an account, so sign in first";
            return self.main_mut().notice(why);
        };
        book.contacts.problem = None;
        let mut why = Why::Action;
        let action = match action {
            ContactAction::Ask(it) => Action::Ask(bytes(&it)),
            ContactAction::Look(link) => {
                let code = parse_contact(&link).unwrap_or(link.trim()).to_string();
                why = Why::Look(code.clone());
                Action::Look(code)
            }
            ContactAction::AskInvited => {
                let Some((_, code)) = book.contacts.invited.take() else {
                    return;
                };
                Action::AskLink(code)
            }
            ContactAction::Dismiss => {
                book.contacts.invited = None;
                return self.settle();
            }
            ContactAction::Decline(it) => Action::Decline(bytes(&it)),
            ContactAction::Remove(it) => Action::Remove(bytes(&it)),
            ContactAction::Link(on) => Action::Link(on),
            ContactAction::ShareStatus(on) => Action::ShareStatus(on),
        };
        self.ask(&accounts, Some(action), why);
        self.settle();
    }

    /// Returns whether a service remembers this.
    pub(crate) fn block_contact(&mut self, user: [u8; 32], blocked: bool) -> bool {
        let accounts = self.state().accounts.clone();
        let action = match blocked {
            true => Action::Block(bytes(&user)),
            false => Action::Unblock(bytes(&user)),
        };
        self.books.contains_key(&accounts) && self.ask(&accounts, Some(action), Why::Action)
    }

    pub(crate) fn cancel_direct_requests(&mut self) {
        self.main_mut().cancel_open_direct();
        for question in self.questions.values_mut() {
            if matches!(&question.why, Why::Open(url, _) if url == &self.shown) {
                // A late answer may still have a newer contact list.
                question.why = Why::Lists;
            }
        }
    }

    /// Looks at the private conversation with these people, by handle, on the
    /// server that the user looks at. It appears once the server knows it.
    pub fn open_direct(&mut self, people: &[String]) {
        let people = people.iter().map(|it| it.trim().trim_start_matches('@'));
        let people: Vec<_> = people
            .filter(|it| !it.is_empty())
            .map(String::from)
            .collect();
        let names: BTreeSet<_> = people.iter().map(|it| it.to_lowercase()).collect();
        if names.is_empty() {
            return;
        }
        self.cancel_direct_requests();
        let state = self.state();
        let known = state.directs.iter().find(|(_, it)| {
            let others: BTreeSet<_> = it.people.iter().map(|it| it.to_lowercase()).collect();
            // Someone else may have had this name before.
            let is_theirs = |(account, handle): &([u8; 32], String)| {
                let contact = state.contacts.find(handle);
                contact.is_none_or(|it| it.account == *account)
            };
            others == names && it.participants.iter().all(is_theirs)
        });
        if let Some((scope, _)) = known {
            let scope = scope.clone();
            return self.show_direct(&scope);
        }
        let mut together = BTreeSet::from([state.user]);
        let mut stranger = None;
        for name in &people {
            let person = name.split('/').next().unwrap_or_default();
            if person.eq_ignore_ascii_case(&state.handle) {
                continue;
            }
            match state.contacts.find(person) {
                Some(contact) => drop(together.insert(contact.account)),
                None => stranger = Some(person.to_string()),
            }
        }
        let (accounts, url) = (state.accounts.clone(), self.shown.clone());
        if !self.books.contains_key(&accounts) {
            self.main_mut().open_direct(&people, Vec::new());
        } else if let Some(name) = stranger {
            let why = format!("@{name} is not one of your contacts. Ask them to be one first.");
            self.main_mut().notice(&why);
        } else if together.len() == 1 {
            self.main_mut().open_direct(&people, Vec::new());
        } else if let Some(server) = pb::address(&url) {
            let action = consent(together, server);
            self.ask(&accounts, Some(action), Why::Open(url, people));
        }
        self.settle();
    }

    /// Sees to it that every session knows the user's contacts, and has the
    /// consent that it needs.
    pub(crate) fn follow_contacts(&mut self) {
        let sessions = self.sessions();
        let signed_in: BTreeSet<_> = sessions
            .filter(|it| !it.state().handle.is_empty())
            .filter_map(|it| it.uses_accounts().map(String::from))
            .collect();
        for accounts in signed_in {
            let has_grant = self
                .passes
                .get(&accounts)
                .is_some_and(|it| it.grant.is_some());
            let book = self.books.entry(accounts.clone()).or_default();
            if has_grant && book.due <= self.ticks {
                book.due = self.ticks + ticks(PATIENCE);
                self.ask(&accounts, None, Why::Lists);
            }
        }
        let blocked = self.state().blocked.clone();
        let mut answered = BTreeMap::new();
        for (accounts, book) in std::mem::take(&mut self.books) {
            // The service may not know of a block that only a server keeps.
            let mut contacts = book.contacts.clone();
            contacts
                .asking
                .retain(|it| !blocked.contains_key(&it.account));
            for session in self.sessions() {
                if session.state().accounts == accounts {
                    session.set_contacts(&contacts);
                }
            }
            answered.insert(accounts.clone(), book.answered);
            self.books.insert(accounts, book);
        }
        let (asked, mut unsure) = (self.asked, BTreeSet::new());
        for session in self.open() {
            let accounts = session.state().accounts.clone();
            if let Some(answered) = answered.get(&accounts)
                && session.end_strangers(asked, *answered)
            {
                unsure.insert(accounts);
            }
        }
        for accounts in unsure {
            self.books.entry(accounts).or_default().due = self.ticks;
        }
        let mut wanted = Vec::new();
        for phone in &mut self.phones {
            if let Some((together, server)) = phone.session.ask_consent() {
                let accounts = phone.session.state().accounts.clone();
                wanted.push((accounts, phone.destination.clone(), together, server));
            }
        }
        for (accounts, destination, together, server) in wanted {
            let action = consent(together, server);
            if !self.ask(&accounts, Some(action), Why::Consent(destination.clone())) {
                self.consented(&destination, Err("sign in again".into()));
            }
        }
    }

    fn ask(&mut self, accounts: &str, action: Option<Action>, why: Why) -> bool {
        let mut sessions = self.sessions();
        let user = sessions.find(|it| it.uses_accounts() == Some(accounts));
        let user = user.map(|it| it.user());
        drop(sessions);
        let grant = self.passes.get(accounts).and_then(|it| it.grant.as_ref());
        let request = user
            .zip(grant)
            .and_then(|(user, grant)| self.identity.contact_request(grant, &user, action));
        let Some((id, request)) = request else {
            return false;
        };
        self.asked += 1;
        let question = Question {
            accounts: accounts.into(),
            number: self.asked,
            why,
        };
        self.questions.insert(id, question);
        self.outputs.push_back(Output::Contacts {
            accounts: accounts.into(),
            id,
            request,
        });
        true
    }

    fn consented(&mut self, destination: &Destination, consent: Result<Vec<u8>, String>) {
        let mut phones = self.phones.iter_mut();
        if let Some(phone) = phones.find(|it| it.destination == *destination) {
            phone.session.got_consent(consent);
        }
    }

    /// Answers [`Output::Contacts`].
    pub fn got_contacts(&mut self, id: [u8; 32], answer: Result<Vec<u8>, String>) {
        let Some(question) = self.questions.remove(&id) else {
            return;
        };
        let answer = answer.and_then(|answer| {
            let answer = pb::ContactAnswer::decode(answer.as_slice());
            answer.map_err(|_| "the account service said something unreadable".into())
        });
        let accounts = question.accounts;
        let book = self.books.entry(accounts.clone()).or_default();
        let consent = answer.as_ref().map(|it| it.consent.to_vec());
        let consent = consent.map_err(String::clone);
        match answer {
            Ok(answer) => {
                if let (Why::Look(code), Some(owner)) = (&question.why, answer.owner) {
                    let owner = read(vec![owner]).pop();
                    book.contacts.invited = owner.map(|it| (it, code.clone()));
                }
                // An earlier answer may be late.
                if question.number > book.answered {
                    book.answered = question.number;
                    book.due = self.ticks + ticks(RENEWAL);
                    let known = &mut book.contacts;
                    let before = known.known.then(|| known.asking.clone());
                    known.known = true;
                    known.people = read(answer.contacts);
                    known.asking = read(answer.asking);
                    known.asked = read(answer.asked);
                    known.blocked = read(answer.blocked);
                    known.shares_status = answer.shares_status;
                    known.link = match &*answer.link {
                        "" => String::new(),
                        code => contact_link(&accounts, code),
                    };
                    // The first answer tells of what the user may have seen.
                    let mut asking = known.asking.clone();
                    asking.retain(|it| {
                        let is_new = |known: &Contact| known.account != it.account;
                        before.as_ref().is_some_and(|all| all.iter().all(is_new))
                    });
                    for contact in asking {
                        if !self.state().blocked.contains_key(&contact.account) {
                            self.alert(Output::Alert(Alert {
                                tag: format!("contact {}", contact.handle),
                                server: self.shown.clone(),
                                title: format!("{} asks to be a contact", contact.handle),
                                ..Default::default()
                            }));
                        }
                    }
                }
            }
            Err(why) if matches!(question.why, Why::Action | Why::Look(_)) => {
                book.contacts.problem = Some(why);
            }
            Err(_) => {}
        }
        match question.why {
            Why::Consent(destination) => self.consented(&destination, consent),
            Why::Open(url, people) => {
                let place = self.place(&url);
                match consent {
                    Ok(consent) => self.at_mut(place).open_direct(&people, consent),
                    Err(why) => self.at_mut(place).notice(&why),
                }
            }
            _ => {}
        }
        self.settle();
    }
}

fn consent(together: impl IntoIterator<Item = [u8; 32]>, server: String) -> Action {
    Action::Consent(pb::ConsentRequest {
        accounts: together.into_iter().map(|it| bytes(&it)).collect(),
        server,
    })
}

#[cfg(test)]
mod tests {
    use beamspeak_protocol::{Body, Envelope};

    use super::*;
    use crate::accounts::Grant;
    use crate::identity::Identity;

    const HOST: &str = "ws://host.example:1";
    const ACCOUNTS: &str = "https://accounts.example";
    const ME: [u8; 32] = [1; 32];
    const BOB: [u8; 32] = [2; 32];

    type Asked = Vec<([u8; 32], Option<Action>)>;

    fn hears(client: &mut Client, body: Body) {
        client.received(&Envelope::new(0, body).encode_to_vec());
    }

    /// What was sent to the server, and asked of the account service.
    fn drain(client: &mut Client) -> (Vec<Body>, Asked) {
        let (mut sent, mut asked) = (Vec::new(), Vec::new());
        while let Some(output) = client.poll() {
            match output {
                Output::Send(bytes) => sent.extend(Envelope::decode(&bytes[..]).unwrap().body),
                Output::Contacts {
                    accounts,
                    id,
                    request,
                } => {
                    assert_eq!(accounts, ACCOUNTS);
                    let request = pb::ContactRequest::decode(&request[..]).unwrap();
                    asked.push((id, request.action));
                }
                _ => {}
            }
        }
        (sent, asked)
    }

    fn arrives(client: &mut Client) {
        client.opened();
        let hello = pb::ServerHello {
            challenge: vec![1; 32].into(),
            accounts: ACCOUNTS.into(),
            ..Default::default()
        };
        hears(client, Body::ServerHello(hello));
        let pass = pb::Pass {
            servers: vec!["host.example:1".into()],
            ..Default::default()
        };
        let signed = pb::SignedPass {
            pass: pass.encode_to_vec().into(),
            ..Default::default()
        };
        let grant = Grant {
            pass: signed.encode_to_vec(),
            name: "Ann".into(),
            ..Default::default()
        };
        client.got_pass(ACCOUNTS, Ok(grant));
        let ready = pb::SessionReady {
            participant_id: "m".into(),
            user: ME.to_vec().into(),
            handle: "Ann".into(),
            inbox: "inbox/1".into(),
            ..Default::default()
        };
        hears(client, Body::SessionReady(ready));
    }

    fn online() -> Client {
        let mut client = Client::new(Identity::from_seed([7; 32]), HOST, None);
        arrives(&mut client);
        client
    }

    fn bob(online: bool) -> pb::Contact {
        pb::Contact {
            account: BOB.to_vec().into(),
            handle: "Bob".into(),
            online,
        }
    }

    fn with_bob() -> Vec<u8> {
        let contacts = vec![bob(true)];
        pb::ContactAnswer {
            contacts,
            ..Default::default()
        }
        .encode_to_vec()
    }

    fn direct() -> Body {
        let person = |user: [u8; 32], handle: &str| pb::Person {
            user: user.to_vec().into(),
            handle: handle.into(),
        };
        Body::Direct(pb::Direct {
            scope: "direct/1".into(),
            people: vec![person(ME, "Ann"), person(BOB, "Bob/helper")],
            ..Default::default()
        })
    }

    fn consent_for(asked: &Asked) -> Option<[u8; 32]> {
        asked.iter().find_map(|(id, action)| match action {
            Some(Action::Consent(it)) => {
                assert_eq!(it.server, "host.example:1");
                assert_eq!(it.accounts, [ME.to_vec(), BOB.to_vec()]);
                Some(*id)
            }
            _ => None,
        })
    }

    fn consent() -> Vec<u8> {
        pb::ContactAnswer {
            consent: vec![9].into(),
            contacts: vec![bob(false)],
            ..Default::default()
        }
        .encode_to_vec()
    }

    #[test]
    fn whom_only_a_server_knows_as_blocked_cannot_ask_either() {
        let mut client = online();
        let (_, asked) = drain(&mut client);
        let answer = pb::ContactAnswer {
            asking: vec![bob(false)],
            ..Default::default()
        };
        client.got_contacts(asked[0].0, Ok(answer.encode_to_vec()));
        assert_eq!(client.state().contacts.asking.len(), 1);
        let person = pb::Person {
            user: BOB.to_vec().into(),
            handle: "Bob".into(),
        };
        let people = vec![person];
        hears(&mut client, Body::BlockList(pb::BlockList { people }));
        assert!(client.state().contacts.asking.is_empty());
        hears(&mut client, Body::BlockList(pb::BlockList::default()));
        assert_eq!(client.state().contacts.asking.len(), 1);
    }

    #[test]
    fn contacts_are_asked_for_again_and_a_late_answer_changes_nothing() {
        let mut client = online();
        let (_, asked) = drain(&mut client);
        let [(first, None)] = asked[..] else {
            panic!("{asked:?}");
        };
        assert!(!client.state().contacts.known);
        client.contact(ContactAction::Ask(BOB));
        let (_, asked) = drain(&mut client);
        let [(second, Some(Action::Ask(who)))] = &asked[..] else {
            panic!("{asked:?}");
        };
        assert_eq!(who[..], BOB);
        client.got_contacts(*second, Ok(with_bob()));
        client.got_contacts(first, Ok(Vec::new()));
        assert_eq!(client.state().contacts.people[0].handle, "Bob");
        assert!(client.state().contacts.people[0].online);
        (0..ticks(RENEWAL) + 1).for_each(|_| client.tick());
        assert_eq!(drain(&mut client).1.len(), 1);

        client.contact(ContactAction::Look(
            "https://accounts.example/#contact=c0de".into(),
        ));
        let (_, asked) = drain(&mut client);
        let [(id, Some(Action::Look(code)))] = &asked[..] else {
            panic!("{asked:?}");
        };
        assert_eq!(code, "c0de");
        client.got_contacts(*id, Err("that link no longer works".into()));
        let problem = client.state().contacts.problem.as_deref();
        assert_eq!(problem, Some("that link no longer works"));
        assert_eq!(client.state().contacts.people.len(), 1, "still known");
    }

    #[test]
    fn dismissing_a_pending_conversation_ignores_late_consent_and_open() {
        for before_consent in [true, false] {
            let mut client = online();
            let (_, asked) = drain(&mut client);
            client.got_contacts(asked[0].0, Ok(with_bob()));
            drain(&mut client);
            client.open_direct(&["Bob/helper".into()]);
            let (_, asked) = drain(&mut client);
            if before_consent {
                client.close_direct();
            }
            client.got_contacts(consent_for(&asked).unwrap(), Ok(consent()));
            let (sent, _) = drain(&mut client);
            assert_eq!(
                sent.iter().any(|it| matches!(it, Body::DirectOpen(_))),
                !before_consent
            );
            if !before_consent {
                client.close_direct();
            }
            hears(&mut client, direct());
            assert!(client.phone().is_none());
        }
    }

    #[test]
    fn only_a_consent_opens_a_conversation_and_only_with_contacts() {
        let mut client = online();
        let (_, asked) = drain(&mut client);
        client.got_contacts(asked[0].0, Ok(with_bob()));
        drain(&mut client);
        client.open_direct(&["@Eve".into()]);
        let (sent, asked) = drain(&mut client);
        assert!(sent.is_empty() && asked.is_empty());

        client.open_direct(&["@bob".into()]);
        let (sent, asked) = drain(&mut client);
        assert!(sent.is_empty(), "{sent:?}");
        client.got_contacts(consent_for(&asked).unwrap(), Ok(consent()));
        let (sent, _) = drain(&mut client);
        let opens = |body: &Body| matches!(body, Body::DirectOpen(it) if it.people == ["bob"] && it.consent[..] == [9]);
        assert!(sent.iter().any(opens), "{sent:?}");

        // One's own agents need none.
        client.open_direct(&["Ann/scout".into()]);
        let (sent, asked) = drain(&mut client);
        assert!(consent_for(&asked).is_none());
        let opens = |body: &Body| matches!(body, Body::DirectOpen(it) if it.consent.is_empty());
        assert!(sent.iter().any(opens), "{sent:?}");
    }

    #[test]
    fn a_new_contact_does_not_get_the_conversation_of_who_had_the_name_before() {
        let mut client = online();
        let (_, asked) = drain(&mut client);
        let person = |user: [u8; 32], handle: &str| pb::Person {
            user: user.to_vec().into(),
            handle: handle.into(),
        };
        let before = pb::Direct {
            scope: "direct/1".into(),
            people: vec![person(ME, "Ann"), person([3; 32], "Bob")],
            ..Default::default()
        };
        hears(&mut client, Body::Direct(before));
        client.got_contacts(asked[0].0, Ok(with_bob()));
        drain(&mut client);
        client.open_direct(&["Bob".into()]);
        let (_, asked) = drain(&mut client);
        assert!(consent_for(&asked).is_some(), "asks for a new one");
    }

    #[test]
    fn the_server_learns_who_is_no_contact_any_more() {
        let mut client = online();
        let (_, asked) = drain(&mut client);
        hears(&mut client, direct());
        let ends = |client: &mut Client| {
            let (sent, _) = drain(client);
            let ends = |it: &&Body| matches!(it, Body::ContactEnd(it) if it.user[..] == BOB);
            sent.iter().filter(ends).count()
        };
        assert_eq!(ends(&mut client), 0, "nobody knows yet");
        client.got_contacts(asked[0].0, Ok(Vec::new()));
        assert_eq!(ends(&mut client), 0, "they may have accepted since");
        client.tick();
        let (_, asked) = drain(&mut client);
        client.got_contacts(asked[0].0, Ok(Vec::new()));
        assert_eq!(ends(&mut client), 1);
        client.tick();
        assert_eq!(ends(&mut client), 0, "once is enough");
        client.closed("lost");
        arrives(&mut client);
        hears(&mut client, direct());
        client.tick();
        let (_, asked) = drain(&mut client);
        client.got_contacts(asked[0].0, Ok(Vec::new()));
        assert_eq!(ends(&mut client), 1);
    }

    #[test]
    fn a_new_contact_does_not_end_because_of_an_old_list() {
        let mut client = online();
        let (_, asked) = drain(&mut client);
        client.got_contacts(asked[0].0, Ok(Vec::new()));
        drain(&mut client);
        hears(&mut client, direct());
        client.tick();
        let (mut sent, asked) = drain(&mut client);
        client.got_contacts(asked[0].0, Ok(with_bob()));
        client.tick();
        sent.extend(drain(&mut client).0);
        assert!(!sent.iter().any(|it| matches!(it, Body::ContactEnd(_))));
    }
}
