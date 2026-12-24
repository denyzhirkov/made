//! Соединение с `codex app-server`: JSON-RPC в кадрах WebSocket поверх unix-сокета.

use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc, Mutex, MutexGuard,
    },
    thread,
    time::Duration,
};

use serde_json::{json, Map, Value};
use tungstenite::{
    client::client_with_config,
    protocol::{Role, WebSocketConfig},
    Message, WebSocket,
};

use crate::{
    error::Error,
    strings::{say, t},
};

/// Зависший сервер не должен держать поток, который пишет.
const WRITE_TIMEOUT: Duration = Duration::from_secs(2);
/// Сообщение несёт содержимое файлов целиком, но в разумных пределах.
const MAX_MESSAGE: usize = 64 << 20;

/// Что пришло от сервера, в порядке прихода.
pub enum Incoming {
    Notice {
        method: String,
        params: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    /// Последнее событие соединения.
    Closed,
}

#[derive(Debug)]
pub enum Failure {
    /// Сервер ответил ошибкой: он точно ничего не сделал.
    Refused(String),
    /// Ответа нет, и что произошло, неизвестно.
    Lost,
}

impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Refused(e) if e.contains("active writer") => t(
                "Эта сессия открыта в другом Codex, ответь там",
                "This session is open in another Codex, reply there",
            )
            .into(),
            Failure::Refused(e) => say!(
                "Codex отклонил запрос: {e}",
                "Codex refused the request: {e}"
            )
            .into(),
            Failure::Lost => t(
                "Codex не ответил вовремя. Проверь сессию, прежде чем повторять",
                "Codex didn't respond in time. Check the session before trying again",
            )
            .into(),
        }
    }
}

type Answer = std::result::Result<Value, Failure>;

/// Одна половина сокета. Читающая сторона сама отвечает на ping, поэтому каждый
/// кадр уходит целиком под общей блокировкой.
struct Half {
    stream: UnixStream,
    writing: Arc<Mutex<()>>,
}

impl Read for Half {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf)
    }
}

impl Write for Half {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _whole = lock(&self.writing);
        self.stream.write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub struct Link {
    writer: Mutex<WebSocket<Half>>,
    /// Кто ждёт ответа. `None` после закрытия.
    calls: Mutex<Option<HashMap<u64, mpsc::Sender<Answer>>>>,
    next: AtomicU64,
    stream: UnixStream,
    /// Сколько ждать ответа на один вызов.
    timeout: Duration,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Link {
    /// `receive` вызывается в отдельном потоке и не должен ждать ответов этого же сервера.
    pub fn open(
        stream: UnixStream,
        timeout: Duration,
        mut receive: impl FnMut(Incoming) + Send + 'static,
    ) -> io::Result<Arc<Self>> {
        stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
        stream.set_read_timeout(Some(timeout))?;
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let writing = Arc::new(Mutex::new(()));
        let half = |stream| Half {
            stream,
            writing: writing.clone(),
        };
        let (mut reader, _) =
            client_with_config("ws://localhost/", half(stream.try_clone()?), Some(config))
                .map_err(|e| io::Error::other(e.to_string()))?;
        stream.set_read_timeout(None)?;
        let writer =
            WebSocket::from_raw_socket(half(stream.try_clone()?), Role::Client, Some(config));
        let link = Arc::new(Self {
            writer: Mutex::new(writer),
            calls: Mutex::new(Some(HashMap::new())),
            next: AtomicU64::new(1),
            stream,
            timeout,
        });
        let own = link.clone();
        thread::spawn(move || {
            // Ошибка в разборе рвёт соединение, а не оставляет его немым.
            let _ = catch_unwind(AssertUnwindSafe(|| {
                while let Ok(message) = reader.read() {
                    let Message::Text(text) = message else {
                        continue;
                    };
                    if let Some(incoming) = own.sort(&text) {
                        receive(incoming);
                    }
                }
            }));
            own.close();
            lock(&own.calls).take();
            receive(Incoming::Closed);
        });
        Ok(link)
    }

    /// Ответы раздаёт тем, кто их ждёт, остальное возвращает.
    fn sort(&self, text: &str) -> Option<Incoming> {
        let mut message: Map<String, Value> = serde_json::from_str(text).ok()?;
        let mut take = |key: &str| message.remove(key).unwrap_or_default();
        let (params, id) = (take("params"), take("id"));
        let method = take("method").as_str().map(String::from);
        match (method, id) {
            (Some(method), Value::Null) => Some(Incoming::Notice { method, params }),
            (Some(method), id) => Some(Incoming::Request { id, method, params }),
            (None, id) => {
                let waiting = lock(&self.calls).as_mut()?.remove(&id.as_u64()?)?;
                let answer = match take("error") {
                    Value::Null => Ok(take("result")),
                    e => Err(Failure::Refused(
                        e["message"].as_str().map_or(e.to_string(), String::from),
                    )),
                };
                let _ = waiting.send(answer);
                None
            }
        }
    }

    pub fn call(&self, method: &str, params: Value) -> Answer {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, answer) = mpsc::channel();
        match lock(&self.calls).as_mut() {
            Some(calls) => calls.insert(id, tx),
            None => return Err(Failure::Lost),
        };
        let sent = self.send(json!({ "id": id, "method": method, "params": params }));
        let answer = sent.and_then(|()| {
            answer
                .recv_timeout(self.timeout)
                .unwrap_or(Err(Failure::Lost))
        });
        if let Some(calls) = lock(&self.calls).as_mut() {
            calls.remove(&id);
        }
        answer
    }

    pub fn notify(&self, method: &str) -> std::result::Result<(), Failure> {
        self.send(json!({ "method": method }))
    }

    pub fn respond(&self, id: &Value, result: Value) -> std::result::Result<(), Failure> {
        self.send(json!({ "id": id, "result": result }))
    }

    pub fn refuse(&self, id: &Value) -> std::result::Result<(), Failure> {
        let error = json!({ "code": -32601, "message": "MADE does not support this request" });
        self.send(json!({ "id": id, "error": error }))
    }

    fn send(&self, message: Value) -> std::result::Result<(), Failure> {
        let sent = lock(&self.writer).send(Message::text(message.to_string()));
        sent.map_err(|_| {
            // Кадр мог уйти наполовину: дальше по этому соединению писать нельзя.
            self.close();
            Failure::Lost
        })
    }

    pub fn is_closed(&self) -> bool {
        lock(&self.calls).is_none()
    }

    /// Рвёт соединение. Сессии и запросы остаются на сервере.
    pub fn close(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}
