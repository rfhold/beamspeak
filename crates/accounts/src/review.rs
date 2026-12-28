//! Local store review exercise. Production `app` never installs these routes.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use axum::extract::{DefaultBodyLimit, Extension, State};
use axum::http::{StatusCode, header};
use axum::middleware::{from_fn, map_response};
use axum::routing::{get, post};
use axum::{Json, Router};
use beamspeak_pass::Issuer;
use ed25519_dalek::VerifyingKey;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::{Mutex, watch};

use crate::{Answer, Config, Failure, Shared, Store, hex, random};

pub struct Review {
    pub app: Router,
    pub issuer: VerifyingKey,
    pub moderator: [u8; 32],
    pub code: String,
    pub reviewer: watch::Receiver<Option<[u8; 32]>>,
}

struct Login {
    digest: [u8; 32],
    reviewer: Mutex<watch::Sender<Option<[u8; 32]>>>,
    reserved: [[u8; 32]; 2],
}

/// Always start with an independent issuer and an empty account database.
pub async fn start(
    accounts_port: u16,
    chat_port: u16,
    robin_key: [u8; 32],
    moderator_key: [u8; 32],
    lifetime: Duration,
) -> Result<Review> {
    ensure!(
        lifetime <= Duration::from_secs(24 * 3600),
        "one day maximum"
    );
    ensure!(robin_key != moderator_key, "separate device keys required");
    ensure!(
        std::env::var_os("BEAMSPEAK_STORE_KEY").is_none(),
        "unset BEAMSPEAK_STORE_KEY for a local review"
    );
    let store = Store::start(beamspeak_store::Store::memory()?, Path::new("")).await?;
    let robin = store.sample("Robin").await?;
    let moderator = store.sample("Moderator").await?;
    store.link_device(&robin, &robin_key, "Sample").await?;
    store
        .link_device(&moderator, &moderator_key, "Sample")
        .await?;
    let config = Config {
        url: format!("http://localhost:{accounts_port}"),
        domain: "localhost".into(),
        servers: vec![format!("ws://127.0.0.1:{chat_port}")],
        issuer: Issuer::from_seed(random()?),
        fetch: Arc::new(crate::fetch),
    };
    let issuer = config.issuer.public_key();
    let service = Arc::new(crate::service(config, store)?);
    let code = hex(&random()?[..16]);
    let (current, reviewer) = watch::channel(None);
    let login = Arc::new(Login {
        digest: Sha256::digest(code.as_bytes()).into(),
        reviewer: Mutex::new(current),
        reserved: [robin_key, moderator_key],
    });
    let deadline = Instant::now() + lifetime;
    let file = |kind: &'static str, content: &'static str| {
        get(move || async move { ([(header::CONTENT_TYPE, kind)], content) })
    };
    let app = Router::new()
        .route(
            "/",
            file(
                "text/html; charset=utf-8",
                include_str!("../page/review.html"),
            ),
        )
        .route(
            "/review.js",
            file("text/javascript", include_str!("../page/review.js")),
        )
        .route(
            "/page.css",
            file("text/css", include_str!("../page/page.css")),
        )
        .route(
            "/wordmark.svg",
            file("image/svg+xml", include_str!("../page/wordmark.svg")),
        )
        .route("/api/review", post(enter))
        .route("/api/approve", post(approve))
        .route("/api/account", post(crate::account))
        .route("/api/delete", post(delete))
        .route("/api/deleted", get(crate::deleted))
        .route("/api/keys", post(crate::keys::request))
        .route("/api/contacts", post(crate::contacts::request))
        .route("/api/pass", post(crate::pass))
        .layer(Extension(login))
        .layer(DefaultBodyLimit::max(crate::MAX_BODY))
        .layer(from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| async move {
                if Instant::now() >= deadline {
                    return Err(Failure(StatusCode::GONE, "This review has ended.".into()));
                }
                Ok(next.run(request).await)
            },
        ))
        .layer(map_response(crate::protect))
        .with_state(service);
    Ok(Review {
        app,
        issuer,
        moderator,
        code,
        reviewer,
    })
}

#[derive(Deserialize)]
struct Enter {
    code: String,
}

async fn enter(
    State(service): Shared,
    Extension(login): Extension<Arc<Login>>,
    Json(input): Json<Enter>,
) -> Answer {
    let digest = Sha256::digest(input.code.as_bytes());
    if !bool::from(login.digest.ct_eq(digest.as_slice())) {
        return Err(Failure(
            StatusCode::UNAUTHORIZED,
            "Check the review code.".into(),
        ));
    }
    let reviewer = login.reviewer.lock().await;
    let current = *reviewer.borrow();
    let id = match current {
        Some(id) => id,
        None => {
            let id = service.store.sample("Reviewer").await?;
            reviewer.send_replace(Some(id));
            id
        }
    };
    service.open_session(id).await
}

async fn approve(
    service: Shared,
    Extension(login): Extension<Arc<Login>>,
    request: Json<crate::Approve>,
) -> Answer {
    if login.reserved.contains(&crate::parse_key(&request.key)?) {
        return Err(crate::bad("choose a different device"));
    }
    crate::approve(service, request).await
}

async fn delete(
    service: Shared,
    Extension(login): Extension<Arc<Login>>,
    request: Json<crate::Delete>,
) -> Answer {
    let reviewer = login.reviewer.lock().await;
    let result = crate::delete(service, request).await?;
    reviewer.send_replace(None);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use serde_json::{Value, json};
    use std::time::SystemTime;
    use tower::ServiceExt;

    async fn exercise() -> Review {
        start(18912, 18910, [1; 32], [2; 32], Duration::from_secs(60))
            .await
            .unwrap()
    }

    async fn post(app: &Router, path: &str, body: Value, status: StatusCode) -> Value {
        let request = Request::post(format!("/api/{path}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), status);
        if status == StatusCode::NOT_FOUND {
            return Value::Null;
        }
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body = to_bytes(response.into_body(), 65536).await.unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    async fn login(review: &Review) -> Value {
        post(
            &review.app,
            "review",
            json!({"code":review.code}),
            StatusCode::OK,
        )
        .await
    }

    #[tokio::test]
    async fn the_code_only_opens_the_disposable_reviewer() {
        let review = exercise().await;
        let app = &review.app;
        post(
            app,
            "review",
            json!({"code":"wrong"}),
            StatusCode::UNAUTHORIZED,
        )
        .await;
        let (a, b) = tokio::join!(login(&review), login(&review));
        assert_ne!(a["session"], b["session"]);
        let account = post(app, "account", a.clone(), StatusCode::OK).await;
        assert_eq!(account["id"], hex(&review.reviewer.borrow().unwrap()));
        assert_eq!(account["name"], "Reviewer");
        assert_ne!(account["id"], hex(&review.moderator));
        assert_eq!(
            post(app, "account", b.clone(), StatusCode::OK).await,
            account
        );
        for hidden in ["register", "login", "name", "devices/add", "agents/allow"] {
            post(app, hidden, a.clone(), StatusCode::NOT_FOUND).await;
        }
        let back = "io.beamspeak:/signed-in?code=";
        let link = |device: u8, target: &str| {
            json!({
                "session": a["session"], "key": hex(&[device; 32]), "device": "Test", "return":target
            })
        };
        for reserved in [1, 2] {
            post(
                app,
                "approve",
                link(reserved, back),
                StatusCode::BAD_REQUEST,
            )
            .await;
        }
        post(
            app,
            "approve",
            link(3, "https://example.org/"),
            StatusCode::BAD_REQUEST,
        )
        .await;
        let result = post(app, "approve", link(3, back), StatusCode::OK).await;
        let once = result["go"].as_str().unwrap().strip_prefix(back).unwrap();
        let device = json!({"key": hex(&[3;32]), "code":once});
        let issued = post(app, "pass", device.clone(), StatusCode::OK).await;
        post(app, "pass", device, StatusCode::BAD_REQUEST).await;
        let pass = crate::parse_hex(issued["pass"].as_str().unwrap()).unwrap();
        let check = |issuer, server: &str| {
            beamspeak_pass::check(&pass, &[issuer], &[3; 32], server, SystemTime::now())
        };
        let chat = "127.0.0.1:18910";
        assert!(check(review.issuer, chat).is_ok());
        assert!(check(review.issuer, "127.0.0.1:18911").is_err());
        assert!(check(exercise().await.issuer, chat).is_err());
        let delete = |name: &str| json!({"session":a["session"], "name":name});
        post(app, "delete", delete("Moderator"), StatusCode::BAD_REQUEST).await;
        post(app, "delete", delete("Reviewer"), StatusCode::OK).await;
        assert!(review.reviewer.borrow().is_none());
        post(app, "account", b, StatusCode::UNAUTHORIZED).await;
        post(
            app,
            "pass",
            json!({"key":hex(&[3;32])}),
            StatusCode::NOT_FOUND,
        )
        .await;
        let fresh = post(app, "account", login(&review).await, StatusCode::OK).await;
        assert_eq!(fresh["name"], "Reviewer");
        assert_ne!(fresh["id"], account["id"]);
        assert_eq!(fresh["id"], hex(&review.reviewer.borrow().unwrap()));
        assert_eq!(fresh["devices"], json!([]));
    }

    #[tokio::test]
    async fn expiry_stops_linked_devices_and_new_sign_ins() {
        let ended = start(18912, 18910, [1; 32], [2; 32], Duration::ZERO)
            .await
            .unwrap();
        post(
            &ended.app,
            "review",
            json!({"code":ended.code}),
            StatusCode::GONE,
        )
        .await;
        post(
            &ended.app,
            "pass",
            json!({"key":hex(&[1;32])}),
            StatusCode::GONE,
        )
        .await;
        assert!(
            start(18912, 18910, [1; 32], [2; 32], Duration::from_secs(86401))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn normal_accounts_do_not_accept_a_review_code() {
        let review = exercise().await;
        let config = Config {
            url: "http://localhost:18912".into(),
            domain: "localhost".into(),
            servers: vec!["ws://127.0.0.1:18910".into()],
            issuer: Issuer::from_seed(random().unwrap()),
            fetch: Arc::new(crate::fetch),
        };
        let store = Store::open(":memory:", Path::new("")).await.unwrap();
        let normal = crate::app(config, store).unwrap();
        post(
            &normal,
            "review",
            json!({"code":review.code}),
            StatusCode::NOT_FOUND,
        )
        .await;
    }
}
