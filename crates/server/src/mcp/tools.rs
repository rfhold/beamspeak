//! What agents can do.

use beamspeak_protocol as pb;
use serde_json::{Map, Value, json};

use super::place::Place;
use super::{Agent, Failure, invalid};
use crate::connection::{Refusal, refuse};
use crate::people::is_private;

const DAY: u64 = 24 * 60 * 60;

pub fn list() -> Value {
    let text = json!({ "type": "string", "description": "Markdown. @HANDLE mentions someone." });
    json!([
        {
            "name": "send_direct",
            "title": "Write to someone privately",
            "description": "Sends a private message to one or more people or agents. The same \
                people always share the same conversation, so name everyone in it to answer.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "to": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "description": "Handles, such as \"@ann\" or \"@ann/helper\".",
                    },
                    "text": text,
                },
                "required": ["to", "text"],
                "additionalProperties": false,
            },
            "annotations": { "destructiveHint": false, "openWorldHint": true },
        },
        {
            "name": "send_message",
            "title": "Write in a channel",
            "description": "Sends a message to everyone in a channel.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "channel": { "type": "string", "description": "Its name, without #." },
                    "text": text,
                },
                "required": ["channel", "text"],
                "additionalProperties": false,
            },
            "annotations": { "destructiveHint": false, "openWorldHint": true },
        },
        {
            "name": "set_keeping",
            "title": "Choose how long messages are kept",
            "description": "For a private conversation that you are in, or the mentions of you. \
                Messages that are older than the new limit are deleted, for everyone in the \
                conversation. Only owners can do this for channels, and not with this tool.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "uri": { "type": "string", "description": "That of the resource." },
                    "days": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 3650,
                        "description": "0 for not at all. Leave it out to keep them for good.",
                    },
                },
                "required": ["uri"],
                "additionalProperties": false,
            },
            "annotations": { "destructiveHint": true, "idempotentHint": true },
        },
    ])
}

impl Agent {
    pub async fn call(&self, params: &Value) -> Result<Value, Failure> {
        let nothing = Map::new();
        let arguments = match params.get("arguments") {
            None => &nothing,
            Some(Value::Object(arguments)) => arguments,
            Some(_) => return invalid("arguments must be an object"),
        };
        let done = match params["name"].as_str().unwrap_or_default() {
            "send_direct" => self.send_direct(arguments).await,
            "send_message" => self.send_message(arguments).await,
            "set_keeping" => self.set_keeping(arguments).await,
            name => return invalid(format!("there is no tool {name}")),
        };
        Ok(match done {
            Ok(value) => json!({
                "content": [{ "type": "text", "text": value.to_string() }],
                "structuredContent": value,
                "isError": false,
            }),
            Err(Refusal { message, .. }) => json!({
                "content": [{ "type": "text", "text": message }],
                "isError": true,
            }),
        })
    }

    async fn send_direct(&self, arguments: &Map<String, Value>) -> Result<Value, Refusal> {
        let to = arguments.get("to").and_then(Value::as_array);
        let to = to.map(|it| it.iter().map(Value::as_str).collect::<Option<Vec<_>>>());
        let Some(Some(to)) = to else {
            return refuse("invalid", "to must be a list of handles");
        };
        let bare = |handle: &str| handle.strip_prefix('@').unwrap_or(handle).to_string();
        let to: Vec<_> = to.into_iter().map(bare).collect();
        // Before a conversation begins for nothing.
        let text = text(arguments, "text")?;
        crate::talk::check_text(text)?;
        let direct = self.0.open_direct(&to).await?;
        self.0.say(&direct.scope, text.into()).await?;
        Ok(json!({ "uri": Place::of(&direct.scope).uri() }))
    }

    async fn send_message(&self, arguments: &Map<String, Value>) -> Result<Value, Refusal> {
        let channel = text(arguments, "channel")?;
        let channel = channel.strip_prefix('#').unwrap_or(channel);
        crate::connection::check_name(channel)?;
        if is_private(channel) {
            return refuse("not_allowed", "use send_direct for that");
        }
        self.0.say(channel, text(arguments, "text")?.into()).await?;
        Ok(json!({ "uri": Place::Channel(channel.into()).uri() }))
    }

    async fn set_keeping(&self, arguments: &Map<String, Value>) -> Result<Value, Refusal> {
        let uri = text(arguments, "uri")?;
        let place = Place::parse(uri).map(|(place, _)| place);
        let place = place.filter(|it| matches!(it, Place::Direct(_) | Place::Mentions));
        let scope = place.and_then(|it| it.scope(&self.0.member));
        let Some(scope) = scope else {
            return refuse("invalid", "that is no private conversation");
        };
        let days = match arguments.get("days") {
            None => None,
            Some(days) => match days.as_u64().filter(|it| *it <= 3650) {
                Some(days) => Some(days),
                None => return refuse("invalid", "days goes from 0 to 3650"),
            },
        };
        self.0.check_entry(&scope).await?;
        let update = pb::KeepPublish {
            scope,
            keep: days != Some(0),
            seconds: days.unwrap_or_default() * DAY,
        };
        self.0.keep(update).await?;
        Ok(json!({ "uri": uri }))
    }
}

fn text<'a>(arguments: &'a Map<String, Value>, name: &str) -> Result<&'a str, Refusal> {
    match arguments.get(name).and_then(Value::as_str) {
        Some(text) => Ok(text),
        None => refuse("invalid", format!("{name} must be a string")),
    }
}
