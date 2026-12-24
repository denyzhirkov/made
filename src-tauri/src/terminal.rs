//! Псевдотерминалы: открытые в окне и одноразовые.

use std::{
    collections::HashMap,
    io::{Read, Write},
    path::Path,
    sync::{
        atomic::{AtomicU32, Ordering},
        mpsc, Arc, Mutex, MutexGuard,
    },
    thread,
    time::{Duration, Instant},
};

use portable_pty::{native_pty_system, Child, ChildKiller, CommandBuilder, MasterPty, PtySize};

use crate::{error::Result, shell_env};

pub struct Program<'a> {
    pub bin: &'a Path,
    pub args: Vec<String>,
    pub cwd: &'a Path,
}

struct Open {
    master: Box<dyn MasterPty + Send>,
    /// Очередь ввода: сохраняет порядок клавиш и не ждёт забитый PTY.
    input: mpsc::Sender<Vec<u8>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

#[derive(Default)]
pub struct Terminals {
    next: AtomicU32,
    open: Arc<Mutex<HashMap<u32, Open>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        cols: cols.max(2),
        rows: rows.max(2),
        pixel_width: 0,
        pixel_height: 0,
    }
}

type Spawned = (Box<dyn MasterPty + Send>, Box<dyn Child + Send + Sync>);

fn spawn(program: &Program, cols: u16, rows: u16) -> Result<Spawned> {
    let pair = native_pty_system().openpty(size(cols, rows))?;
    let mut cmd = CommandBuilder::new(program.bin);
    cmd.args(&program.args);
    cmd.cwd(program.cwd);
    cmd.env_clear();
    for (k, v) in shell_env::vars() {
        cmd.env(k, v);
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    let child = pair.slave.spawn_command(cmd)?;
    Ok((pair.master, child))
}

impl Terminals {
    /// `on_data` получает вывод, а в конце один пустой кусок.
    pub fn open(
        &self,
        program: &Program,
        cols: u16,
        rows: u16,
        on_data: impl Fn(Vec<u8>) + Send + 'static,
    ) -> Result<u32> {
        let (master, mut child) = spawn(program, cols, rows)?;
        let mut reader = master.try_clone_reader()?;
        let mut writer = master.take_writer()?;
        let (input, typed) = mpsc::channel::<Vec<u8>>();
        thread::spawn(move || {
            for data in typed {
                if writer.write_all(&data).is_err() {
                    break;
                }
            }
        });
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.open).insert(
            id,
            Open {
                master,
                input,
                killer: child.clone_killer(),
            },
        );

        let open = self.open.clone();
        thread::spawn(move || {
            let mut buf = [0; 16 * 1024];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                on_data(buf[..n].to_vec());
            }
            lock(&open).remove(&id);
            let _ = child.wait();
            on_data(Vec::new());
        });
        Ok(id)
    }

    /// Ввод в уже закрытый терминал не ошибка: он мог завершиться только что.
    pub fn write(&self, id: u32, data: &str) {
        if let Some(t) = lock(&self.open).get(&id) {
            let _ = t.input.send(data.as_bytes().to_vec());
        }
    }

    pub fn resize(&self, id: u32, cols: u16, rows: u16) -> Result<()> {
        if let Some(t) = lock(&self.open).get(&id) {
            t.master.resize(size(cols, rows))?;
        }
        Ok(())
    }

    /// Завершает только процесс в терминале. Для `attach` это лишь просмотр.
    pub fn close(&self, id: u32) {
        let terminal = lock(&self.open).remove(&id);
        if let Some(mut t) = terminal {
            let _ = t.killer.kill();
        }
    }
}

pub enum Outcome {
    /// Программа сама завершилась: успех и её вывод без управляющих последовательностей.
    Exited(bool, String),
    /// Условие выполнено, программа закрыта.
    Done,
    /// Условие не выполнилось за отведённое время, программа закрыта.
    TimedOut,
}

/// Запускает программу, которой нужен терминал, но не нужен человек, и держит её,
/// пока `done` не вернёт `true`. `done` получает время с первого вывода.
pub fn run_until(
    program: &Program,
    limit: Duration,
    mut done: impl FnMut(Duration) -> bool,
) -> Result<Outcome> {
    let (master, mut child) = spawn(program, 120, 40)?;
    let mut reader = master.try_clone_reader()?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = [0; 4096];
        while let Ok(n @ 1..) = reader.read(&mut buf) {
            if tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });

    let started = Instant::now();
    let mut first_output = None;
    let mut out = Vec::new();
    let outcome = loop {
        thread::sleep(Duration::from_millis(100));
        loop {
            match rx.try_recv() {
                Ok(chunk) => {
                    first_output.get_or_insert_with(Instant::now);
                    out.extend(chunk);
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    let ok = child.wait()?.success();
                    return Ok(Outcome::Exited(ok, plain(&String::from_utf8_lossy(&out))));
                }
            }
        }
        if first_output.is_some_and(|t: Instant| done(t.elapsed())) {
            break Outcome::Done;
        }
        if started.elapsed() > limit {
            break Outcome::TimedOut;
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    Ok(outcome)
}

/// Убирает последовательности ANSI и лишние пробелы.
pub fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(if c.is_control() { ' ' } else { c });
            continue;
        }
        match chars.next() {
            Some('[') => {
                chars.by_ref().find(|c| ('@'..='~').contains(c));
            }
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Program<'static> {
        Program {
            bin: Path::new("/bin/sh"),
            args: vec!["-c".into(), script.into()],
            cwd: Path::new("/"),
        }
    }

    #[test]
    fn plain_removes_escapes() {
        assert_eq!(
            plain("\u{1b}[1;31mне\u{1b}[0m\r\n \u{1b}]0;t\u{7}вышло"),
            "не вышло"
        );
    }

    #[test]
    fn terminal_echoes_resizes_and_reports_exit() {
        let terminals = Terminals::default();
        let (tx, rx) = mpsc::channel();
        let program = sh("read x; echo got:$x; stty size");
        let id = terminals
            .open(&program, 80, 24, move |d| tx.send(d).unwrap())
            .unwrap();
        terminals.resize(id, 100, 30).unwrap();
        terminals.write(id, "hi\n");
        let mut out = Vec::new();
        loop {
            let chunk = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            if chunk.is_empty() {
                break;
            }
            out.extend(chunk);
        }
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("got:hi") && out.contains("30 100"), "{out}");
        terminals.write(id, "поздно");
    }

    #[test]
    fn run_until_tells_exit_condition_and_timeout() {
        let ms = Duration::from_millis;
        let run = |s, done: fn(Duration) -> bool| run_until(&sh(s), ms(700), done).unwrap();
        let later = |t| t > Duration::from_millis(200);
        assert!(matches!(run("echo нет; exit 1", later), Outcome::Exited(false, m) if m == "нет"));
        assert!(matches!(run("echo да; sleep 5", later), Outcome::Done));
        assert!(matches!(
            run("echo да; sleep 5", |_| false),
            Outcome::TimedOut
        ));
        assert!(matches!(run("sleep 5", |_| true), Outcome::TimedOut));
    }
}
