use std::sync::Arc;

use axum::{
    Extension, Json, Router,
    extract::{Query, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use maggotdrop_protocol::{DEVICES_PATH, EVENTS_PATH};
use serde::{Deserialize, Serialize};

use crate::{
    ApiError, App,
    devices::{Actor, Device},
    iam::CALLBACK_PATH,
    internal,
};

#[derive(Clone)]
pub struct Identity {
    pub actor: Actor,
    pub session: Option<String>,
}

pub fn public_routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/auth/login", get(login))
        .route(CALLBACK_PATH, get(callback))
        .route("/api/session", get(session).delete(logout))
}

pub fn device_routes() -> Router<Arc<App>> {
    Router::new().route(DEVICES_PATH, get(list_devices).post(create_device))
}

pub async fn authorize(State(app): State<Arc<App>>, mut request: Request, next: Next) -> Response {
    let headers = request.headers();
    let identity = if let Some(authorization) = headers.get(header::AUTHORIZATION) {
        authorization
            .to_str()
            .ok()
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .and_then(|(_, token)| app.devices.authenticate(token))
            .map(|actor| Identity {
                actor,
                session: None,
            })
    } else {
        let session = app
            .iam
            .session_value(headers)
            .and_then(|token| app.iam.session(token).map(|actor| (token, actor)));
        if let Some((token, actor)) = session {
            let safe_read = matches!(*request.method(), Method::GET | Method::HEAD);
            if ((!safe_read || request.uri().path() == EVENTS_PATH)
                && !app.iam.same_origin(headers))
                || (!safe_read && !web_request(headers))
            {
                return StatusCode::FORBIDDEN.into_response();
            }
            Some(Identity {
                actor,
                session: Some(token.to_owned()),
            })
        } else {
            None
        }
    };
    let Some(identity) = identity else {
        return (
            StatusCode::UNAUTHORIZED,
            "IAM sign-in or device Access Token required",
        )
            .into_response();
    };
    request.extensions_mut().insert(identity);
    next.run(request).await
}

fn web_request(headers: &HeaderMap) -> bool {
    headers
        .get("x-maggotdrop-request")
        .is_some_and(|value| value == "1")
}

async fn login(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    match app.iam.begin(app.iam.login_value(&headers)).await {
        Ok((url, browser)) => (
            [(header::SET_COOKIE, app.iam.login_cookie(&browser))],
            Redirect::to(url.as_str()),
        )
            .into_response(),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Maggot IAM login unavailable",
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct Callback {
    code: Option<String>,
    state: Option<String>,
}

async fn callback(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(query): Query<Callback>,
) -> Response {
    let invalid = || {
        (
            [(header::SET_COOKIE, app.iam.login_cookie(""))],
            Redirect::to("/?login=failed"),
        )
            .into_response()
    };
    let (Some(browser), Some(state), Some(code)) = (
        app.iam.login_value(&headers),
        query.state.as_deref(),
        query.code,
    ) else {
        return invalid();
    };
    let Ok(owner) = app.iam.account(browser, state, code).await else {
        return invalid();
    };
    let storage = app.clone();
    let Ok(Ok(actor)) = tokio::task::spawn_blocking(move || storage.devices.web(owner)).await
    else {
        return invalid();
    };
    match app.iam.sign_in(actor, app.iam.session_value(&headers)) {
        Ok(token) => (
            [
                (header::SET_COOKIE, app.iam.login_cookie("")),
                (header::SET_COOKIE, app.iam.session_cookie(&token)),
            ],
            Redirect::to("/"),
        )
            .into_response(),
        Err(_) => invalid(),
    }
}

async fn session(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    match app
        .iam
        .session_value(&headers)
        .and_then(|token| app.iam.session(token))
    {
        Some(actor) => Json(actor.device).into_response(),
        None => StatusCode::UNAUTHORIZED.into_response(),
    }
}

async fn logout(State(app): State<Arc<App>>, headers: HeaderMap) -> Response {
    if !web_request(&headers) || !app.iam.same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(token) = app.iam.session_value(&headers) {
        app.iam.sign_out(token);
    }
    (
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, app.iam.session_cookie(""))],
    )
        .into_response()
}

#[derive(Serialize)]
struct DeviceList {
    devices: Vec<Device>,
}

async fn list_devices(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<Identity>,
) -> Json<DeviceList> {
    Json(DeviceList {
        devices: app.devices.list(identity.actor.owner),
    })
}

#[derive(Deserialize)]
struct CreateRequest {
    name: String,
}

async fn create_device(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<Identity>,
    Json(input): Json<CreateRequest>,
) -> Result<impl IntoResponse, ApiError> {
    if identity.session.is_none() {
        return Err((
            StatusCode::FORBIDDEN,
            "Sign in on the website to add a device".into(),
        ));
    }
    let name = input.name.trim();
    if name.is_empty()
        || name.len() > 160
        || name.chars().any(char::is_control)
        || name.eq_ignore_ascii_case("web")
    {
        return Err((StatusCode::BAD_REQUEST, "Invalid device name".into()));
    }
    let name = name.to_owned();
    let created =
        tokio::task::spawn_blocking(move || app.devices.create(identity.actor.owner, name))
            .await
            .map_err(internal)?
            .map_err(internal)?;
    Ok((StatusCode::CREATED, Json(created)))
}
