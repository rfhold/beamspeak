//! Lets agents act for people on servers, by OAuth 2.1 as MCP asks for it.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::rejection::{FormRejection, JsonRejection, QueryRejection};
use axum::extract::{Form, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::prelude::BASE64_URL_SAFE_NO_PAD as BASE64;
use beamspeak_pass::AgentToken;
use beamspeak_protocol::is_name;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use webauthn_rs::prelude::Url;

use crate::clients::{self, Client, is_local};
use crate::store::{Account, Agent};
use crate::{Answer, Failure, PASS_LIFETIME, Remove, Service, Shared, bad, late};

/// All that there is to ask for.
const SCOPE: &str = "chat";
const MAX_STATE: usize = 4096;

/// What an app asks for, until the user decides.
#[derive(Clone)]
pub struct Request {
    client: Client,
    client_id: String,
    redirect_uri: String,
    state: Option<String>,
    challenge: String,
    resource: String,
}

/// What the user allowed, until the app picks it up.
pub struct Grant {
    request: Request,
    account: [u8; 32],
    agent: String,
}

pub fn routes() -> Router<Arc<Service>> {
    // Apps may be web pages.
    let open = Router::new()
        .route("/.well-known/oauth-authorization-server", get(metadata))
        .route("/oauth/register", post(register).options(preflight))
        .route("/oauth/token", post(token).options(preflight))
        .layer(axum::middleware::map_response(for_everyone));
    Router::new()
        .route("/oauth/authorize", get(authorize))
        .route("/api/agents/ask", post(describe))
        .route("/api/agents/allow", post(allow))
        .route("/api/agents/deny", post(deny))
        .route("/api/agents/remove", post(remove))
        .merge(open)
}

async fn for_everyone(mut response: Response) -> Response {
    let headers = response.headers_mut();
    let all = || "*".parse().expect("a valid header");
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, all());
    headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, all());
    response
}

async fn preflight() -> StatusCode {
    StatusCode::NO_CONTENT
}

async fn metadata(State(service): Shared) -> Json<Value> {
    let url = &service.url;
    Json(json!({
        "issuer": url,
        "authorization_endpoint": format!("{url}/oauth/authorize"),
        "token_endpoint": format!("{url}/oauth/token"),
        "registration_endpoint": format!("{url}/oauth/register"),
        "scopes_supported": [SCOPE],
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "token_endpoint_auth_methods_supported": ["none"],
        "code_challenge_methods_supported": ["S256"],
        "client_id_metadata_document_supported": true,
        "authorization_response_iss_parameter_supported": true,
    }))
}

/// An error as OAuth has it.
struct Refusal(&'static str, String);

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let body = json!({ "error": self.0, "error_description": self.1 });
        (StatusCode::BAD_REQUEST, Json(body)).into_response()
    }
}

impl From<anyhow::Error> for Refusal {
    fn from(err: anyhow::Error) -> Self {
        eprintln!("{err:#}");
        Self("server_error", "something went wrong here".into())
    }
}

fn refuse<T>(code: &'static str, why: &str) -> Result<T, Refusal> {
    Err(Refusal(code, why.into()))
}

async fn register(
    State(service): Shared,
    client: Result<Json<Client>, JsonRejection>,
) -> Result<Response, Refusal> {
    let invalid = |why: String| Refusal("invalid_client_metadata", why);
    let Json(client) = client.map_err(|err| invalid(err.to_string()))?;
    let registered = clients::register(&service.issuer, client);
    let (id, client) = registered.map_err(|err| invalid(format!("{err:#}")))?;
    let body = json!({
        "client_id": id,
        "client_name": client.name,
        "redirect_uris": client.redirect_uris,
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    Ok((StatusCode::CREATED, Json(body)).into_response())
}

#[derive(Deserialize)]
struct Authorize {
    client_id: String,
    redirect_uri: String,
    response_type: String,
    code_challenge: String,
    #[serde(default)]
    code_challenge_method: String,
    resource: String,
    state: Option<String>,
}

/// Sends the user to the page with what the app asks for. Whatever is wrong is
/// told there and not to the app, or else anyone could use this to send people
/// to a site of theirs.
async fn authorize(
    State(service): Shared,
    query: Result<Query<Authorize>, QueryRejection>,
) -> Response {
    match accept(&service, query).await {
        Ok(id) => Redirect::to(&format!("/#agent={id}")).into_response(),
        Err(Failure(status, why)) => (status, format!("BeamSpeak: {why}")).into_response(),
    }
}

async fn accept(
    service: &Service,
    query: Result<Query<Authorize>, QueryRejection>,
) -> Result<String, Failure> {
    let Query(query) = query.map_err(|err| bad(&err.to_string()))?;
    if query.response_type != "code" {
        return Err(bad("the app wants something else than a code"));
    }
    let digest = BASE64.decode(&query.code_challenge);
    if query.code_challenge_method != "S256" || !digest.is_ok_and(|it| it.len() == 32) {
        return Err(bad("the app does not use PKCE with S256"));
    }
    if query.state.as_ref().is_some_and(|it| it.len() > MAX_STATE) {
        return Err(bad("the app's state is too long"));
    }
    if !service.resources.contains(&query.resource) {
        return Err(bad(
            "the app asks for a server that this service does not know",
        ));
    }
    let client = service.clients.find(&service.issuer, &query.client_id);
    let client = client.await.map_err(|err| bad(&format!("{err:#}")))?;
    if !client.may_return_to(&query.redirect_uri) {
        return Err(bad("the app wants an answer where it did not say it would"));
    }
    let request = Request {
        client,
        client_id: query.client_id,
        redirect_uri: query.redirect_uri,
        state: query.state,
        challenge: query.code_challenge,
        resource: query.resource,
    };
    Ok(service.requests.lock().unwrap().insert(request)?)
}

impl Request {
    fn server(&self) -> String {
        host(&self.resource)
    }

    /// Where to send the user with the answer.
    fn answer(&self, service: &Service, key: &str, value: &str) -> Result<String, Failure> {
        let url = Url::parse(&self.redirect_uri).map_err(|err| bad(&err.to_string()))?;
        let mut url = url;
        let mut query = url.query_pairs_mut();
        query.append_pair(key, value);
        if let Some(state) = &self.state {
            query.append_pair("state", state);
        }
        query.append_pair("iss", &service.url);
        drop(query);
        Ok(url.into())
    }
}

pub fn host(url: &str) -> String {
    let url = Url::parse(url).ok();
    let host = url.and_then(|it| Some(it.host_str()?.to_string()));
    host.unwrap_or_default()
}

/// What to call an agent unless the user knows better.
fn suggest(name: &str) -> String {
    let good = |c: char| c.is_ascii_alphanumeric();
    let name = name.to_ascii_lowercase();
    // Such as in "Claude Code (bool)".
    let name = name.split('(').next().unwrap_or_default();
    let words: Vec<_> = name
        .split(|c| !good(c))
        .filter(|it| !it.is_empty())
        .collect();
    let mut name = words.join("-");
    name.truncate(32);
    let name = name.trim_end_matches('-');
    if is_name(name) { name } else { "agent" }.into()
}

#[derive(Deserialize)]
struct Ask {
    request: String,
}

async fn describe(State(service): Shared, Json(ask): Json<Ask>) -> Answer {
    let request = service.requests.lock().unwrap().get(&ask.request);
    let request = request.ok_or_else(late)?;
    let local = Url::parse(&request.redirect_uri).is_ok_and(|url| is_local(&url));
    // Who vouches for its name, if anyone does.
    let from = request.client_id.starts_with("https://");
    Ok(Json(json!({
        "app": request.client.name,
        "from": from.then(|| host(&request.client_id)),
        "returns": host(&request.redirect_uri),
        "local": local,
        "server": request.server(),
        "agent": suggest(&request.client.name),
    })))
}

#[derive(Deserialize)]
struct Allow {
    session: String,
    request: String,
    agent: String,
}

async fn allow(State(service): Shared, Json(allow): Json<Allow>) -> Answer {
    let account = service.account(&allow.session).await?;
    usable(&account).map_err(|why| Failure(StatusCode::FORBIDDEN, why.into()))?;
    let agent = allow.agent.to_ascii_lowercase();
    if !is_name(&agent) {
        return Err(bad(
            "an agent's name has 2 to 32 letters, digits, - and _, and starts and ends with a letter or digit",
        ));
    }
    let request = service.requests.lock().unwrap().take(&allow.request);
    let request = request.ok_or_else(late)?;
    let grant = Grant {
        request: request.clone(),
        account: account.id,
        agent,
    };
    let code = service.grants.lock().unwrap().insert(grant)?;
    let go = request.answer(&service, "code", &code)?;
    Ok(Json(json!({ "go": go })))
}

async fn deny(State(service): Shared, Json(ask): Json<Ask>) -> Answer {
    let request = service.requests.lock().unwrap().take(&ask.request);
    let request = request.ok_or_else(late)?;
    let go = request.answer(&service, "error", "access_denied")?;
    Ok(Json(json!({ "go": go })))
}

async fn remove(State(service): Shared, Json(request): Json<Remove>) -> Answer {
    let account = service.account(&request.session).await?;
    service.store.remove_agent(&account.id, &request.id).await?;
    Ok(Json(json!({})))
}

fn usable(account: &Account) -> Result<(), &'static str> {
    match account {
        Account { blocked: true, .. } => Err("this account is blocked"),
        Account { named: false, .. } => Err("this account has to choose a name first"),
        _ => Ok(()),
    }
}

#[derive(Deserialize)]
struct TokenRequest {
    grant_type: String,
    client_id: Option<String>,
    resource: Option<String>,
    code: Option<String>,
    redirect_uri: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
}

async fn token(
    State(service): Shared,
    request: Result<Form<TokenRequest>, FormRejection>,
) -> Result<Json<Value>, Refusal> {
    let request = request.map_err(|err| Refusal("invalid_request", err.to_string()))?;
    let (id, agent, refresh) = match &*request.grant_type {
        "authorization_code" => redeem(&service, &request).await?,
        "refresh_token" => refresh(&service, &request).await?,
        _ => return refuse("unsupported_grant_type", "use a code or a refresh token"),
    };
    let account = service.store.account(&id).await?;
    let Some(account) = account else {
        return refuse("invalid_grant", "there is no such account any more");
    };
    if let Err(why) = usable(&account) {
        return refuse("invalid_grant", why);
    }
    let expires = SystemTime::now() + PASS_LIFETIME;
    let since = expires.duration_since(UNIX_EPOCH).unwrap_or_default();
    let token = AgentToken {
        account: id.to_vec().into(),
        name: account.name,
        agent: agent.name,
        resource: agent.resource,
        expires_ms: since.as_millis() as u64,
    };
    Ok(Json(json!({
        "access_token": BASE64.encode(service.issuer.issue_token(&token)),
        "token_type": "Bearer",
        "expires_in": PASS_LIFETIME.as_secs(),
        "refresh_token": refresh,
        "scope": SCOPE,
    })))
}

type Granted = ([u8; 32], Agent, String);

async fn redeem(service: &Service, request: &TokenRequest) -> Result<Granted, Refusal> {
    let code = request.code.as_deref().unwrap_or_default();
    // Whatever comes with it, a code is good for one attempt.
    let Some(grant) = service.grants.lock().unwrap().take(code) else {
        return refuse("invalid_grant", "this code has expired or was already used");
    };
    let asked = &grant.request;
    let verifier = request.code_verifier.as_deref().unwrap_or_default();
    let digest = BASE64.encode(Sha256::digest(verifier));
    if request.client_id.as_ref() != Some(&asked.client_id)
        || request.redirect_uri.as_ref() != Some(&asked.redirect_uri)
        || digest != asked.challenge
    {
        return refuse("invalid_grant", "this code is for someone else");
    }
    check_resource(request, &asked.resource)?;
    let added = service.store.add_agent(
        &grant.account,
        &grant.agent,
        &asked.client.name,
        &asked.client_id,
        &asked.resource,
    );
    let (agent, refresh) = added.await?;
    Ok((grant.account, agent, refresh))
}

async fn refresh(service: &Service, request: &TokenRequest) -> Result<Granted, Refusal> {
    let token = request.refresh_token.as_deref().unwrap_or_default();
    let client = request.client_id.as_deref().unwrap_or_default();
    let renewed = service.store.renew_agent(token, client, SystemTime::now());
    let Some((id, agent, token)) = renewed.await? else {
        return refuse("invalid_grant", "this agent has to be allowed again");
    };
    check_resource(request, &agent.resource)?;
    Ok((id, agent, token))
}

fn check_resource(request: &TokenRequest, resource: &str) -> Result<(), Refusal> {
    if request.resource.as_ref().is_some_and(|it| it != resource) {
        return refuse("invalid_target", "this was allowed for another server");
    }
    Ok(())
}

pub const REQUEST_LIFETIME: Duration = Duration::from_secs(10 * 60);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_get_names_that_can_be_mentioned() {
        assert_eq!(suggest("Claude Code (bool)"), "claude-code");
        assert_eq!(suggest("OpenCode"), "opencode");
        assert_eq!(suggest("é"), "agent");
        assert_eq!(suggest(&"a b ".repeat(20)).len(), 31);
    }
}
