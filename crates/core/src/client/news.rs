//! What to tell the user while they look elsewhere, and calls that ring.

use super::Client;
use crate::session::Output;

/// Something to tell the user outside of the window. Never says what someone
/// wrote.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Alert {
    /// Takes the place of an earlier one with the same.
    pub tag: String,
    /// Where it leads: the URL of the server, and the channel or conversation.
    /// That is empty for home, with the user's contacts.
    pub server: String,
    pub scope: String,
    pub title: String,
    /// May be empty.
    pub body: String,
}

impl Client {
    /// Whether the user looks at the window. What they see while they do counts
    /// as read, and they need no alerts.
    pub fn set_attentive(&mut self, attentive: bool) {
        if self.attentive == attentive {
            return;
        }
        self.attentive = attentive;
        if attentive {
            let alerted = std::mem::take(&mut self.alerted).into_iter();
            self.outputs.extend(alerted.map(Output::Calm));
        }
        self.settle();
    }

    /// Whether to leave the user alone about a channel or conversation on the
    /// server that they look at. See [`crate::State::silenced`].
    pub fn silence(&mut self, scope: &str, silent: bool) {
        self.main_mut().silence(scope, silent);
        self.settle();
    }

    /// Answers one of [`crate::State::ringing`], which ends any other call.
    pub fn answer(&mut self, server: &str, scope: &str) {
        let mut ringing = self.state().ringing.iter();
        let rings = ringing.any(|it| (&*it.server, &*it.scope) == (server, scope));
        if self.shown != server {
            self.show(server, "");
        }
        self.show_direct(scope);
        // If it is over, this would call them.
        if rings {
            self.set_call(true);
        }
    }

    pub fn decline(&mut self, server: &str, scope: &str) {
        let place = self.place(server);
        if place.is_some() || server == self.host_url {
            self.at_mut(place).decline(scope);
        }
        self.settle();
    }

    /// Shows every call, whichever server it is from.
    pub(super) fn follow_rings(&mut self) {
        let mut ringing = Vec::new();
        for session in self.open() {
            ringing.extend(session.rings());
        }
        for session in self.sessions() {
            session.set_ringing(&ringing);
        }
    }

    pub(super) fn follow_alerts(&mut self) {
        let mut alerts = Vec::new();
        for session in self.open() {
            alerts.append(&mut session.take_alerts());
        }
        // The others hear of the same things.
        for session in self.sessions() {
            session.take_alerts();
        }
        for alert in alerts {
            self.alert(alert);
        }
    }

    pub(crate) fn alert(&mut self, alert: Output) {
        let is_wanted = match &alert {
            Output::Alert(it) if !self.attentive => {
                self.alerted.insert(it.tag.clone());
                true
            }
            Output::Calm(tag) => self.alerted.remove(tag),
            _ => false,
        };
        if is_wanted {
            self.outputs.push_back(alert);
        }
    }
}
