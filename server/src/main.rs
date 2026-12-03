mod auth;
mod devices;
mod iam;
mod store;

use std::{
    env,
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use auth::Identity;
use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{
        DefaultBodyLimit, Multipart, Path, Query, Request, State, WebSocketUpgrade,
        multipart::{Field, MultipartError},
        ws::{Message, WebSocket},
    },
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use devices::Devices;
use iam::Iam;
use maggotdrop_protocol::{BUFFER_BYTES, EVENTS_PATH, Event, FILES_PATH, UploadedFile};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use store::{PAYLOAD, Store};
use tempfile::TempDir;
use tokio::{
    fs::File,
    io::{AsyncWriteExt, BufWriter},
    net::TcpListener,
    time::{interval, timeout},
};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

const DEFAULT_MAX_BYTES: u64 = 16 * 1024 * 1024 * 1024;
const PAGE_SIZE: usize = 100;

struct App {
    store: Store,
    devices: Devices,
    iam: Iam,
    max_upload_bytes: u64,
}

#[tokio::main]
async fn main() -> Result<()> {
    let iam = Iam::from_env()?;
    let bind: SocketAddr = env::var("MAGGOTDROP_BIND")
        .unwrap_or_else(|_| "127.0.0.1:3000".into())
        .parse()
        .context("invalid MAGGOTDROP_BIND")?;
    let root =
        env::var_os("MAGGOTDROP_DATA_DIR").map_or_else(|| PathBuf::from("data"), PathBuf::from);
    let max_upload_bytes = env::var("MAGGOTDROP_MAX_UPLOAD_BYTES")
        .ok()
        .map(|value| value.parse())
        .transpose()
        .context("invalid MAGGOTDROP_MAX_UPLOAD_BYTES")?
        .unwrap_or(DEFAULT_MAX_BYTES);
    let request_limit = usize::try_from(
        max_upload_bytes
            .checked_add(BUFFER_BYTES as u64)
            .context("upload limit out of range")?,
    )
    .context("upload limit out of range")?;
    let app = Arc::new(App {
        store: Store::open(&root).with_context(|| format!("opening {}", root.display()))?,
        devices: Devices::open(&root)?,
        iam,
        max_upload_bytes,
    });
    let expiring_app = app.clone();
    tokio::spawn(async move { expiring_app.store.expire_files().await });

    let protected = Router::new()
        .route(
            FILES_PATH,
            get(list_files)
                .post(upload)
                .layer(DefaultBodyLimit::max(request_limit)),
        )
        .route("/api/files/{id}", get(download))
        .route(EVENTS_PATH, get(events))
        .merge(auth::device_routes())
        .route_layer(middleware::from_fn_with_state(app.clone(), auth::authorize));
    let router = Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route(
            "/app.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/app.css"),
                )
            }),
        )
        .route(
            "/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/app.js"),
                )
            }),
        )
        .merge(auth::public_routes())
        .merge(protected)
        .layer(middleware::from_fn_with_state(
            app.clone(),
            response_headers,
        ))
        .with_state(app);

    let listener = TcpListener::bind(bind)
        .await
        .context("binding HTTP listener")?;
    eprintln!("MaggotDrop listening at http://{}", listener.local_addr()?);
    axum::serve(listener, router).await?;
    Ok(())
}

async fn response_headers(State(app): State<Arc<App>>, request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if let Ok(policy) = HeaderValue::from_str(&app.iam.content_security_policy()) {
        headers.insert(header::CONTENT_SECURITY_POLICY, policy);
    }
    response
}

#[derive(Deserialize)]
struct PageQuery {
    before: Option<u64>,
}

#[derive(Serialize)]
struct FilePage {
    files: Vec<UploadedFile>,
    next_before: Option<u64>,
}

async fn list_files(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<Identity>,
    Query(query): Query<PageQuery>,
) -> Json<FilePage> {
    let mut files = app
        .store
        .list(identity.actor.device.id, query.before, PAGE_SIZE + 1);
    let next_before = if files.len() > PAGE_SIZE {
        files.pop();
        files.last().map(|file| file.sequence)
    } else {
        None
    };
    Json(FilePage { files, next_before })
}

type ApiError = (StatusCode, String);

fn internal(error: impl std::fmt::Display) -> ApiError {
    eprintln!("Storage error: {error}");
    (StatusCode::INTERNAL_SERVER_ERROR, "Storage error".into())
}

fn multipart_error(error: MultipartError) -> ApiError {
    (error.status(), error.body_text())
}

fn normalize_name(raw: &str) -> String {
    let basename = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let name: String = basename.chars().filter(|ch| !ch.is_control()).collect();
    match name.trim() {
        "" | "." | ".." => "file".into(),
        usable => usable.into(),
    }
}

async fn upload(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<Identity>,
    mut form: Multipart,
) -> Result<impl IntoResponse, ApiError> {
    let mut staged = None;
    let mut target = None;
    while let Some(mut field) = form.next_field().await.map_err(multipart_error)? {
        match field.name() {
            Some("file") if staged.is_none() => staged = Some(stage_file(&app, field).await?),
            Some("target_device_id") if target.is_none() && field.file_name().is_none() => {
                let mut value = Vec::with_capacity(36);
                while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
                    if chunk.len() > 36 - value.len() {
                        return Err(bad_form());
                    }
                    value.extend_from_slice(&chunk);
                }
                let id = Uuid::try_parse_ascii(&value).map_err(|_| bad_form())?;
                if !app.devices.belongs_to(id, identity.actor.owner) {
                    return Err((StatusCode::NOT_FOUND, "Target device not found".into()));
                }
                target = Some(id);
            }
            _ => return Err(bad_form()),
        }
    }
    let (stage, name, size) = staged.ok_or_else(bad_form)?;
    let target = target.ok_or_else(bad_form)?;
    let sender = identity.actor.device.id;
    let file =
        tokio::task::spawn_blocking(move || app.store.commit(stage, name, size, sender, target))
            .await
            .map_err(internal)?
            .map_err(internal)?;
    Ok((StatusCode::CREATED, Json(file)))
}

fn bad_form() -> ApiError {
    (
        StatusCode::BAD_REQUEST,
        "Send one 'file' and one 'target_device_id' field".into(),
    )
}

async fn stage_file(app: &App, mut field: Field<'_>) -> Result<(TempDir, String, u64), ApiError> {
    let name = normalize_name(
        field
            .file_name()
            .filter(|name| !name.is_empty())
            .ok_or_else(bad_form)?,
    );
    if name.len() > 1024 {
        return Err((StatusCode::BAD_REQUEST, "Filename is too long".into()));
    }
    let stage = app.store.stage().map_err(internal)?;
    let file = File::create(stage.path().join(PAYLOAD))
        .await
        .map_err(internal)?;
    let mut output = BufWriter::with_capacity(BUFFER_BYTES, file);
    let mut size = 0u64;
    while let Some(chunk) = field.chunk().await.map_err(multipart_error)? {
        size = size.saturating_add(chunk.len() as u64);
        if size > app.max_upload_bytes {
            return Err((
                StatusCode::PAYLOAD_TOO_LARGE,
                "File exceeds the upload limit".into(),
            ));
        }
        output.write_all(&chunk).await.map_err(internal)?;
    }
    output.flush().await.map_err(internal)?;
    output.into_inner().sync_all().await.map_err(internal)?;
    Ok((stage, name, size))
}

async fn download(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<Identity>,
    Path(id): Path<Uuid>,
) -> Result<Response, ApiError> {
    let (entry, path) = app
        .store
        .get(identity.actor.device.id, id)
        .ok_or_else(|| (StatusCode::NOT_FOUND, "File not found".into()))?;
    let file = File::open(path).await.map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            (StatusCode::NOT_FOUND, "File not found".into())
        } else {
            internal(error)
        }
    })?;
    let disposition = format!(
        "attachment; filename*=UTF-8''{}",
        utf8_percent_encode(&entry.name, NON_ALPHANUMERIC)
    );
    let headers = [
        (header::CONTENT_TYPE, "application/octet-stream".into()),
        (header::CONTENT_LENGTH, entry.size.to_string()),
        (header::CONTENT_DISPOSITION, disposition),
    ];
    Ok((
        headers,
        Body::from_stream(ReaderStream::with_capacity(file, BUFFER_BYTES)),
    )
        .into_response())
}

#[derive(Deserialize)]
struct EventsQuery {
    after: Option<u64>,
}

async fn events(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<Identity>,
    Query(query): Query<EventsQuery>,
    upgrade: WebSocketUpgrade,
) -> Response {
    // Capture the baseline at handshake time, including uploads made before the socket task runs.
    let updates = app.store.subscribe();
    let after = query
        .after
        .unwrap_or_else(|| app.store.latest_inbox(identity.actor.device.id));
    upgrade
        .max_message_size(4096)
        .max_frame_size(4096)
        .write_buffer_size(0)
        .max_write_buffer_size(128 * 1024)
        .on_upgrade(move |socket| event_stream(socket, app, identity, updates, after))
}

async fn event_stream(
    mut socket: WebSocket,
    app: Arc<App>,
    identity: Identity,
    mut updates: tokio::sync::watch::Receiver<u64>,
    mut cursor: u64,
) {
    const BATCH_SIZE: usize = 32;
    if !send_event(&mut socket, &Event::Ready { after: cursor }).await {
        return;
    }
    let mut heartbeat = interval(Duration::from_secs(20));
    let mut last_proof = Instant::now();
    loop {
        if identity
            .session
            .as_deref()
            .is_some_and(|token| app.iam.session(token).is_none())
        {
            return;
        }
        let latest = *updates.borrow_and_update();
        if latest > cursor {
            let batch = app
                .store
                .after(identity.actor.device.id, cursor, BATCH_SIZE);
            let exhausted = batch.len() < BATCH_SIZE;
            for file in batch {
                cursor = file.sequence;
                if !send_event(&mut socket, &Event::FileUploaded { file }).await {
                    return;
                }
            }
            if exhausted {
                cursor = cursor.max(latest);
            }
        }
        tokio::select! {
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Pong(_) | Message::Ping(_))) => last_proof = Instant::now(),
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return,
                _ => {}
            },
            _ = heartbeat.tick() => {
                if last_proof.elapsed() >= Duration::from_secs(60)
                    || !send_message(&mut socket, Message::Ping(Default::default())).await
                {
                    return;
                }
            }
            _ = updates.changed(), if latest <= cursor => {}
            _ = tokio::task::yield_now(), if latest > cursor => {}
        }
    }
}

async fn send_event(socket: &mut WebSocket, event: &Event) -> bool {
    match serde_json::to_string(event) {
        Ok(json) => send_message(socket, Message::Text(json.into())).await,
        Err(error) => {
            eprintln!("Could not serialize upload event: {error}");
            false
        }
    }
}

async fn send_message(socket: &mut WebSocket, message: Message) -> bool {
    matches!(
        timeout(Duration::from_secs(10), socket.send(message)).await,
        Ok(Ok(()))
    )
}
