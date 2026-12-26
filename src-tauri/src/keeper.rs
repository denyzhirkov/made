//! Удерживает фоновые сессии: Claude Code гасит процесс примерно через час после того, как
//! от сессии все отключились. Пока MADE открыта, она остаётся подключённой сама.
//!
//! Размер экрана сессии задаёт тот, кто подключился последним. Поэтому скрытого подключения
//! нет, пока терминал сессии открыт в окне, и появляется оно не сразу.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, Weak},
    time::{Duration, Instant},
};

use crate::{
    error::Result,
    terminal::{Program, Terminals},
};

/// Сколько сессия остаётся без подключения, прежде чем MADE подключится сама. Намного меньше
/// часа, но достаточно, чтобы остановленная успела пропасть из живых: `attach` её оживил бы.
const PAUSE: Duration = Duration::from_secs(60);

struct Spot {
    /// С какого времени к сессии никто не подключён.
    free: Instant,
    /// Номер скрытого терминала.
    hold: Option<u32>,
    /// Жив, пока терминал сессии открыт в окне.
    viewer: Weak<()>,
}

impl Spot {
    fn new(now: Instant) -> Self {
        Self {
            free: now,
            hold: None,
            viewer: Weak::new(),
        }
    }
}

#[derive(Default)]
pub struct Keeper {
    terminals: Terminals,
    spots: Arc<Mutex<HashMap<String, Spot>>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Keeper {
    /// Человек открывает терминал сессии. Пока жив ответ, скрытого подключения нет.
    pub fn view(&self, id: &str) -> Arc<()> {
        let mut spots = lock(&self.spots);
        let spot = spots
            .entry(id.into())
            .or_insert_with(|| Spot::new(Instant::now()));
        self.let_go(spot);
        let viewer = spot.viewer.upgrade().unwrap_or_default();
        spot.viewer = Arc::downgrade(&viewer);
        viewer
    }

    /// Отпускает сразу: перед остановкой сессии не должно остаться и подключения на полпути.
    pub fn release(&self, id: &str) {
        if let Some(spot) = lock(&self.spots).get_mut(id) {
            self.let_go(spot);
        }
    }

    fn let_go(&self, spot: &mut Spot) {
        if let Some(hold) = spot.hold.take() {
            self.terminals.close(hold);
        }
        spot.free = Instant::now();
    }

    /// `wanted` — живые сессии, которые просили не гасить. Остальные отпускает. Спрашивает их
    /// под замком: иначе подключилась бы к той, которую за это время остановили.
    /// `fresh`: список сессий свежий. По старому новых подключений не делает.
    pub fn sync(
        &self,
        wanted: impl FnOnce() -> HashSet<String>,
        fresh: bool,
        now: Instant,
        attach: impl Fn(&str) -> Result<Program>,
    ) {
        let mut spots = lock(&self.spots);
        let wanted = wanted();
        spots.retain(|id, spot| {
            if wanted.contains(id) {
                return true;
            }
            self.let_go(spot);
            spot.viewer.strong_count() > 0
        });
        for id in &wanted {
            let spot = spots.entry(id.clone()).or_insert_with(|| Spot::new(now));
            if !fresh || spot.viewer.strong_count() > 0 {
                spot.free = now;
            } else if spot.hold.is_none() && now.duration_since(spot.free) >= PAUSE {
                // Не вышло или оборвалось: повторим через ту же паузу.
                spot.free = now;
                match attach(id).and_then(|program| self.hold(id, &program)) {
                    Ok(hold) => spot.hold = Some(hold),
                    Err(e) => eprintln!("не удалось удержать сессию {id}: {}", e.message),
                }
            }
        }
    }

    fn hold(&self, id: &str, program: &Program) -> Result<u32> {
        let (spots, id) = (Arc::downgrade(&self.spots), id.to_string());
        // Номер терминала станет известен после запуска, а `sync` держит замок до его записи.
        let mine = Arc::new(Mutex::new(None));
        let own = mine.clone();
        let hold = self.terminals.open(program, 120, 40, move |data| {
            if !data.is_empty() {
                return;
            }
            let Some(spots) = spots.upgrade() else { return };
            let mut spots = lock(&spots);
            let own = *lock(&own);
            if let Some(spot) = spots
                .get_mut(&id)
                .filter(|s| own.is_some() && s.hold == own)
            {
                spot.hold = None;
                spot.free = Instant::now();
            }
        })?;
        *lock(&mine) = Some(hold);
        Ok(hold)
    }

    #[cfg(test)]
    fn holds(&self, id: &str) -> bool {
        lock(&self.spots).get(id).is_some_and(|s| s.hold.is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, thread};

    fn sh(script: &str) -> Result<Program> {
        Ok(Program {
            bin: "/bin/sh".into(),
            args: vec!["-c".into(), script.into()],
            cwd: "/".into(),
        })
    }

    fn until(what: &str, ready: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(Instant::now() < end, "не дождались: {what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn holds_after_a_pause_and_lets_go_when_not_wanted() {
        let keeper = Keeper::default();
        let wanted = HashSet::from(["a".to_string()]);
        let starts = Cell::new(0);
        let sync = |wanted: &HashSet<String>, now| {
            keeper.sync(
                || wanted.clone(),
                true,
                now,
                |_| {
                    starts.set(starts.get() + 1);
                    sh("sleep 60")
                },
            )
        };
        let start = Instant::now();
        sync(&wanted, start);
        assert!(!keeper.holds("a"));
        sync(&wanted, start + PAUSE);
        sync(&wanted, start + PAUSE * 3);
        assert!(keeper.holds("a"));
        assert_eq!(starts.get(), 1);
        sync(&HashSet::new(), start + PAUSE * 3);
        assert!(!keeper.holds("a"));
        assert!(lock(&keeper.spots).is_empty());
    }

    #[test]
    fn an_open_terminal_replaces_the_hidden_one() {
        let keeper = Keeper::default();
        let wanted = HashSet::from(["a".to_string()]);
        let sync = |now| keeper.sync(|| wanted.clone(), true, now, |_| sh("sleep 60"));
        let start = Instant::now();
        sync(start);
        sync(start + PAUSE);
        let (first, second) = (keeper.view("a"), keeper.view("a"));
        assert!(!keeper.holds("a"));
        drop(first);
        sync(start + PAUSE * 5);
        assert!(!keeper.holds("a"));
        drop(second);
        sync(start + PAUSE * 5 + PAUSE / 2);
        assert!(!keeper.holds("a"));
        sync(start + PAUSE * 6);
        assert!(keeper.holds("a"));
    }

    #[test]
    fn a_released_or_doubtful_session_waits_for_a_full_pause() {
        let keeper = Keeper::default();
        let wanted = HashSet::from(["a".to_string()]);
        let sync = |fresh, now| keeper.sync(|| wanted.clone(), fresh, now, |_| sh("sleep 60"));
        let start = Instant::now();
        sync(true, start);
        sync(false, start + PAUSE);
        assert!(!keeper.holds("a"));
        sync(true, start + PAUSE * 2);
        sync(false, start + PAUSE * 2);
        assert!(keeper.holds("a"));
        keeper.release("a");
        sync(true, Instant::now());
        assert!(!keeper.holds("a"));
        // Терминал открыли и закрыли между двумя проверками.
        sync(true, Instant::now() + PAUSE);
        assert!(keeper.holds("a"));
        drop(keeper.view("a"));
        sync(true, Instant::now());
        assert!(!keeper.holds("a"));
    }

    #[test]
    fn a_lost_connection_is_not_repeated_at_once() {
        let keeper = Keeper::default();
        let wanted = HashSet::from(["a".to_string()]);
        let start = Instant::now();
        keeper.sync(|| wanted.clone(), true, start, |_| sh("exit 0"));
        keeper.sync(|| wanted.clone(), true, start + PAUSE, |_| sh("exit 0"));
        until("скрытый терминал закрылся", || {
            !keeper.holds("a")
        });
        keeper.sync(|| wanted.clone(), true, Instant::now(), |_| panic!("рано"));
        keeper.sync(
            || wanted.clone(),
            true,
            Instant::now() + PAUSE,
            |_| Err("нет".into()),
        );
        assert!(!keeper.holds("a"));
    }
}
