//! Signing in on the page of an account service, and coming back.

use beamspeak_core::{Grant, PassProblem, sign_in_link};
use gloo_timers::callback::Timeout;
use js_sys::Reflect;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{RequestInit, Response};

use crate::{describe, window};

const MARK: &str = "#signin=";
/// Where the user is signing in.
const PLACE: &str = "beamspeak.sign-in";

#[wasm_bindgen]
extern "C" {
    type AbortController;
    #[wasm_bindgen(constructor, catch)]
    fn new() -> Result<AbortController, JsValue>;
    #[wasm_bindgen(method, getter)]
    fn signal(this: &AbortController) -> JsValue;
    #[wasm_bindgen(method)]
    fn abort(this: &AbortController);
}

fn deadline(options: &RequestInit) -> Result<Timeout, JsValue> {
    let controller = AbortController::new()?;
    Reflect::set(options, &"signal".into(), &controller.signal())?;
    Ok(Timeout::new(8000, move || controller.abort()))
}

/// What the user came back with.
pub struct SignIn {
    pub(crate) accounts: String,
    pub(crate) code: String,
}

/// Leaves for the account service, which leads back here. `key` is the user's
/// public key in hexadecimal.
pub fn leave(accounts: &str, key: &str, alias: &str, invited: bool) {
    let location = window().location();
    let page = location.href().unwrap_or_default();
    let page = page.split('#').next().unwrap_or_default();
    let host = location.host().unwrap_or_default();
    let back = format!("{page}{MARK}");
    let device = format!("Browser at {host}");
    let link = sign_in_link(accounts, key, &back, &device, alias, invited);
    if let Ok(Some(storage)) = window().session_storage() {
        let _ = storage.set_item(PLACE, accounts);
    }
    let _ = location.assign(&link);
}

/// Whether the user just came back from there. True only once.
pub fn returned() -> Option<SignIn> {
    let location = window().location();
    let hash = location.hash().unwrap_or_default();
    let code = hash.strip_prefix(MARK)?.to_string();
    // Keeps the code out of the address bar and the history.
    let _ = location.replace("#");
    let storage = window().session_storage().ok()??;
    let accounts = storage.get_item(PLACE).ok()??;
    let _ = storage.remove_item(PLACE);
    Some(SignIn { accounts, code })
}

/// Whether the user came back without signing in. True only once.
pub fn gave_up() -> bool {
    let Ok(Some(storage)) = window().session_storage() else {
        return false;
    };
    let left = matches!(storage.get_item(PLACE), Ok(Some(_)));
    let _ = storage.remove_item(PLACE);
    left
}

/// Asks for a pass for this key, linking it first if there is a code.
pub(crate) async fn get_pass(
    accounts: &str,
    key: &str,
    code: Option<&str>,
) -> Result<Grant, PassProblem> {
    let request = js_sys::Object::new();
    let _ = Reflect::set(&request, &"key".into(), &key.into());
    if let Some(code) = code {
        let _ = Reflect::set(&request, &"code".into(), &code.into());
    }
    let failed = |err: JsValue| PassProblem::Failed(describe(err));
    let body = js_sys::JSON::stringify(&request).map_err(failed)?;
    let options = RequestInit::new();
    options.set_method("POST");
    options.set_redirect(web_sys::RequestRedirect::Error);
    options.set_body(&body);
    let _deadline = deadline(&options).map_err(failed)?;
    let sent = window().fetch_with_str_and_init(&format!("{accounts}/api/pass"), &options);
    let response: Response = JsFuture::from(sent).await.map_err(failed)?.unchecked_into();
    if response.status() == 403 {
        return Err(PassProblem::Blocked);
    }
    if matches!(response.status(), 400..=499) && !matches!(response.status(), 408 | 425 | 429) {
        return Err(PassProblem::SignedOut);
    }
    if !response.ok() {
        return Err(PassProblem::Failed(response.status_text()));
    }
    let answer = JsFuture::from(response.json().map_err(failed)?).await;
    let answer: JsValue = answer.map_err(failed)?;
    let text = |name: &str| Reflect::get(&answer, &name.into()).ok()?.as_string();
    let pass = text("pass").and_then(|pass| beamspeak_core::parse_hex(&pass));
    let name = text("name").unwrap_or_default();
    let issuer = text("issuer")
        .and_then(|it| beamspeak_core::parse_hex(&it))
        .and_then(|it| it.try_into().ok());
    let prekeys = Reflect::get(&answer, &"prekeys".into())
        .ok()
        .and_then(|it| it.as_f64())
        .unwrap_or_default() as usize;
    let proofs = Reflect::get(&answer, &"proofs".into())
        .ok()
        .and_then(|it| it.dyn_into::<js_sys::Array>().ok())
        .unwrap_or_default();
    let proofs = proofs
        .iter()
        .filter_map(|it| beamspeak_core::parse_hex(&it.as_string()?))
        .collect();
    pass.zip(issuer)
        .map(|(pass, issuer)| Grant {
            pass,
            proofs,
            name,
            issuer,
            prekeys,
        })
        .ok_or_else(|| PassProblem::Failed(text("error").unwrap_or("no pass came back".into())))
}

/// Sends what a device signed to one of the service's addresses for that.
pub(crate) async fn ask(accounts: &str, about: &str, request: &[u8]) -> Result<Vec<u8>, String> {
    let options = RequestInit::new();
    options.set_method("POST");
    options.set_redirect(web_sys::RequestRedirect::Error);
    options.set_body(&beamspeak_core::hex(request).into());
    let _deadline = deadline(&options).map_err(describe)?;
    let sent = window().fetch_with_str_and_init(&format!("{accounts}/api/{about}"), &options);
    let response: Response = JsFuture::from(sent)
        .await
        .map_err(describe)?
        .unchecked_into();
    let answer = JsFuture::from(response.json().map_err(describe)?)
        .await
        .map_err(describe)?;
    let text = |name: &str| Reflect::get(&answer, &name.into()).ok()?.as_string();
    text("answer")
        .filter(|it| it.len() <= 1024 * 1024)
        .and_then(|it| beamspeak_core::parse_hex(&it))
        .ok_or_else(|| text("error").unwrap_or("the account service did not answer".into()))
}
