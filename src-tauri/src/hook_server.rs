//! HTTP-сервер хуков Claude Code: события передаёт в `hub`, а его решения
//! возвращает в формате хуков.
//!
//! Токен даёт право только присылать события. Решения приходят из окна.

use std::{net::Ipv4Addr, sync::Arc, time::Duration};

use axum::{
    body::{to_bytes, HttpBody},
    extract::{Request, State as Shared},
    http::{header::AUTHORIZATION, StatusCode},
    routing::post,
    Router,
};
use serde_json::Value;
use tokio::{net::TcpListener, time::sleep};

use crate::{
    activity::{EventKind, Source},
    hooks,
    hub::Hub,
};

/// Событие несёт содержимое файлов целиком, но в разумных пределах.
pub const MAX_BODY: usize = 16 * 1024 * 1024;
/// Запрос показывается целиком, а огромный удобнее прочитать в терминале.
const MAX_REQUEST: usize = 128 * 1024;
const RETRY: Duration = Duration::from_secs(5);

/// Слушает сохранённый порт. Если он занят, ждёт именно его: на другом порту
/// уже запущенные сессии MADE не найдут.
pub async fn serve(hub: Arc<Hub>) {
    let port = hub.config.port;
    loop {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
            Ok(listener) => {
                hub.set_error(None);
                let _ = axum::serve(listener, router(hub.clone())).await;
            }
            Err(e) => hub.set_error(Some(format!(
                "Порт {port} для событий Claude Code недоступен: {e}"
            ))),
        }
        sleep(RETRY).await;
    }
}

fn router(hub: Arc<Hub>) -> Router {
    let routes = Source::ALL
        .into_iter()
        .fold(Router::new(), |router, source| {
            let handler = move |hub, request| receive(hub, source, request);
            router.route(&source.path(), post(handler))
        });
    routes.with_state(hub)
}

async fn receive(
    Shared(hub): Shared<Arc<Hub>>,
    source: Source,
    request: Request,
) -> (StatusCode, String) {
    if !authorized(&request, &hub.config.token) {
        return (StatusCode::UNAUTHORIZED, String::new());
    }
    // О размере клиент сообщает заранее, лишнее не читаем вовсе.
    if request.body().size_hint().lower() > MAX_BODY as u64 {
        return (StatusCode::PAYLOAD_TOO_LARGE, String::new());
    }
    let Ok(body) = to_bytes(request.into_body(), MAX_BODY).await else {
        return (StatusCode::PAYLOAD_TOO_LARGE, String::new());
    };
    // Незнакомое событие тоже принято: Claude Code не должен видеть ошибку.
    let held = hooks::parse(&body, source)
        .filter(|e| body.len() <= MAX_REQUEST || !matches!(e.kind, EventKind::Permission { .. }))
        .and_then(|event| {
            let input = match &event.kind {
                EventKind::Permission { input, .. } => input.clone(),
                _ => Value::Null,
            };
            Some((hub.receive(event)?, input))
        });
    drop(body);
    let reply = match held {
        Some((held, input)) => hooks::reply(held.wait().await, &input),
        None => String::new(),
    };
    (StatusCode::OK, reply)
}

fn authorized(request: &Request, token: &str) -> bool {
    let header = request.headers().get(AUTHORIZATION);
    header
        .and_then(|h| h.as_bytes().strip_prefix(b"Bearer "))
        .is_some_and(|given| same_secret(given, token.as_bytes()))
}

/// Время сравнения не зависит от того, сколько байтов совпало.
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    let difference = a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y));
    a.len() == b.len() && std::hint::black_box(difference) == 0
}
