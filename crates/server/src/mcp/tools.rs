//! What agents can do.

use beamspeak_protocol as pb;
use serde_json::{Map, Value, json};

use super::place::Place;
use super::{Agent, Failure, bodies, invalid};
use crate::connection::{Refusal, refuse};
use crate::people::is_private;
use crate::talk::Talker;

const DAY: u64 = 24 * 60 * 60;

pub fn list() -> Value {
    let text = json!({ "type": "string", "description": "Markdown. @HANDLE mentions someone." });
    let nothing = json!({ "type": "object", "additionalProperties": false });
    let mut tools = json!([
        {
            "name": "send_direct",
            "title": "Write to someone privately",
            "description": "Sends a private message to your person or their other agents. Others \
                have to write to you first. The same people always share the same conversation, so \
                name everyone in it to answer.",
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
        {
            "name": "enter_tower",
            "title": "Enter the tower",
            "description": "Gives you a body in the 3D tower, on the lift, where everyone there \
                sees you. It goes away with leave_tower, or after ten minutes in which you \
                neither ask for nor listen to anything.",
            "inputSchema": nothing,
            "annotations": { "destructiveHint": false, "idempotentHint": true },
        },
        {
            "name": "leave_tower",
            "title": "Leave the tower",
            "description": "Takes your body out of the tower.",
            "inputSchema": nothing,
            "annotations": { "destructiveHint": false, "idempotentHint": true },
        },
        {
            "name": "walk_to",
            "title": "Walk somewhere in the tower",
            "description": "Sets off at once, taking the lift if need be, and does not wait until \
                you are there: beamspeak://surroundings tells. You can enter the channels of \
                this server, and see others only from the lift.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "to": {
                        "type": "string",
                        "description": "A channel such as \"#music\", someone such as \"@ann\", \
                            or \"lift\".",
                    },
                    "follow": {
                        "type": "boolean",
                        "description": "Whether to stay with that person as they walk on.",
                    },
                    "floor": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Where to ride with the lift, if that is where you go.",
                    },
                },
                "required": ["to"],
                "additionalProperties": false,
            },
            "annotations": { "destructiveHint": false, "idempotentHint": true },
        },
        {
            "name": "stop_walking",
            "title": "Stop walking",
            "description": "Stay where you are, and follow nobody.",
            "inputSchema": nothing,
            "annotations": { "destructiveHint": false, "idempotentHint": true },
        },
        {
            "name": "say_nearby",
            "title": "Say something nearby",
            "description": "Shows a few words above you to everyone in earshot, for a moment. \
                Nobody keeps them. The result says who that was.",
            "inputSchema": {
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"],
                "additionalProperties": false,
            },
            "annotations": { "destructiveHint": false, "openWorldHint": true },
        },
    ]);
    let tools = tools.as_array_mut().unwrap();
    for tool in tools.iter_mut() {
        tool["inputSchema"]["properties"]["agent"] =
            json!({"type":"string","description":"Short agent name. Omit for the login default."});
    }
    tools.push(json!({"name":"list_agents","description":"List your active agents on this server.","inputSchema":nothing,"annotations":{"readOnlyHint":true}}));
    for (name, description, delete) in [
        (
            "create_agent",
            "Create an agent for this account on this server.",
            false,
        ),
        (
            "delete_agent",
            "Permanently retire an agent across sessions. Its name stays reserved.",
            true,
        ),
    ] {
        tools.push(json!({"name":name,"description":description,"inputSchema":{
            "type":"object","properties":{"name":{"type":"string","description":"Short agent name, without @ or owner."}},
            "required":["name"],"additionalProperties":false
        },"annotations":{"destructiveHint":delete}}));
    }
    tools.push(json!({"name":"manage_agents","title":"BeamSpeak agents",
        "description":"Open the interactive agent manager and session command builder.",
        "inputSchema":{"type":"object","properties":{"server":{"type":"string","description":"OpenCode MCP alias for generated commands."}},"additionalProperties":false},"annotations":{"readOnlyHint":true},
        "_meta":{"ui":{"resourceUri":super::panel::URI}}}));
    Value::Array(std::mem::take(tools))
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
            "manage_agents" => {
                Ok(json!({"agents":self.roster().await?, "channels":self.channels()}))
            }
            "list_agents" => Ok(json!({"agents": self.roster().await?})),
            "create_agent" | "delete_agent" => {
                let name = super::agent_name(
                    arguments
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                )?;
                let principal = crate::people::Principal {
                    user: self.0.member.user,
                    agent: Some(name.clone()),
                };
                let delete = params["name"] == "delete_agent";
                if self.0.directory()?.change_agent(&principal, delete).await? {
                    if delete {
                        self.0.shared.agents.retire(&self.0.shared, &principal);
                    }
                    self.0.shared.agents.changed(&principal.user);
                    Ok(json!({"name":name,"uri":"beamspeak://agents"}))
                } else {
                    refuse(
                        "invalid",
                        if delete {
                            "no such active agent"
                        } else {
                            "agent name in use or reserved"
                        },
                    )
                }
            }
            "send_direct" => self.send_direct(arguments).await,
            "send_message" => self.send_message(arguments).await,
            "set_keeping" => self.set_keeping(arguments).await,
            "enter_tower" => self.enter_tower(),
            "leave_tower" => self.leave_tower(),
            "walk_to" => self.walk_to(arguments),
            "stop_walking" => self.stop_walking(),
            "say_nearby" => self.say_nearby(arguments),
            name => return invalid(format!("there is no tool {name}")),
        };
        Ok(match done {
            Ok(mut value) => {
                self.qualify(&mut value);
                json!({
                    "content": [{ "type": "text", "text": value.to_string() }],
                    "structuredContent": value,
                    "isError": false,
                })
            }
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
        let direct = self.0.open_direct(&to, &[], "").await?;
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

    fn enter_tower(&self) -> Result<Value, Refusal> {
        let Talker { member, shared } = &self.0;
        bodies::enter(shared, member)?;
        Ok(bodies::surroundings(shared, &member.principal()))
    }

    fn leave_tower(&self) -> Result<Value, Refusal> {
        let Talker { member, shared } = &self.0;
        shared.bodies.leave(&member.principal());
        Ok(bodies::surroundings(shared, &member.principal()))
    }

    fn walk_to(&self, arguments: &Map<String, Value>) -> Result<Value, Refusal> {
        let to = text(arguments, "to")?;
        let follow = match arguments.get("follow") {
            None => false,
            Some(Value::Bool(follow)) => *follow,
            Some(_) => return refuse("invalid", "follow must be true or false"),
        };
        let floor = match arguments.get("floor") {
            None => None,
            Some(floor) => match floor.as_u64() {
                Some(floor) => Some(floor),
                None => return refuse("invalid", "floor must be a number from 1"),
            },
        };
        let Talker { member, shared } = &self.0;
        bodies::go(shared, &member.principal(), to, floor, follow)
    }

    fn stop_walking(&self) -> Result<Value, Refusal> {
        let Talker { member, shared } = &self.0;
        bodies::stop(shared, &member.principal())?;
        Ok(bodies::surroundings(shared, &member.principal()))
    }

    fn say_nearby(&self, arguments: &Map<String, Value>) -> Result<Value, Refusal> {
        let Talker { member, shared } = &self.0;
        let near = bodies::say(shared, &member.principal(), text(arguments, "text")?)?;
        Ok(json!({ "uri": Place::Surroundings.uri(), "in_earshot": near }))
    }
}

fn text<'a>(arguments: &'a Map<String, Value>, name: &str) -> Result<&'a str, Refusal> {
    match arguments.get(name).and_then(Value::as_str) {
        Some(text) => Ok(text),
        None => refuse("invalid", format!("{name} must be a string")),
    }
}
