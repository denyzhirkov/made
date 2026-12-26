//! SQLite: память о сессиях и настройки.

use std::{
    collections::{HashMap, HashSet},
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
};

use rusqlite::{params, Connection, OptionalExtension, Result};

use crate::{
    activity::Activity,
    domain::{Launch, Memory},
    hub::Config,
    models::Choice,
    settings::Settings,
};

const CLAUDE_PATH: &str = "claude_path";
const HOOKS: &str = "hooks";
const SETTINGS: &str = "settings";
const VOICE: &str = "voice";
const INITIALIZED: &str = "initialized";

pub struct Store(Connection);

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        // Внутри токен сервера хуков.
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
        Self::init(db)
    }

    fn init(db: Connection) -> Result<Self> {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS sessions (id TEXT PRIMARY KEY, memory TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS projects (path TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS launches (path TEXT PRIMARY KEY, provider TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS kept (id TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS hidden (id TEXT PRIMARY KEY);
             CREATE TABLE IF NOT EXISTS activity (id TEXT PRIMARY KEY, activity TEXT NOT NULL);",
        )?;
        // В прежних базах этого столбца нет.
        let has_keep: bool = db.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('launches') WHERE name = 'keep'",
            [],
            |r| r.get(0),
        )?;
        if !has_keep {
            db.execute_batch("ALTER TABLE launches ADD COLUMN keep INTEGER NOT NULL DEFAULT 0")?;
        }
        Ok(Self(db))
    }

    /// `None`, если приложение ещё ни разу не сохраняло список.
    pub fn load_memory(&self) -> Result<Option<HashMap<String, Memory>>> {
        if self.get(INITIALIZED)?.is_none() {
            return Ok(None);
        }
        let mut stmt = self.0.prepare("SELECT id, memory FROM sessions")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut memory = HashMap::new();
        for row in rows {
            let (id, json) = row?;
            if let Ok(m) = serde_json::from_str(&json) {
                memory.insert(id, m);
            }
        }
        Ok(Some(memory))
    }

    pub fn save_memory(&mut self, memory: &HashMap<String, Memory>) -> Result<()> {
        let tx = self.0.transaction()?;
        tx.execute("DELETE FROM sessions", [])?;
        for (id, m) in memory {
            let json = serde_json::to_string(m).expect("Memory сериализуется всегда");
            tx.execute("INSERT INTO sessions VALUES (?1, ?2)", params![id, json])?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO settings VALUES (?1, '1')",
            [INITIALIZED],
        )?;
        tx.commit()
    }

    pub fn load_activity(&self) -> Result<HashMap<String, Activity>> {
        let mut stmt = self.0.prepare("SELECT id, activity FROM activity")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?;
        let mut all = HashMap::new();
        for row in rows {
            let (id, json) = row?;
            if let Ok(a) = serde_json::from_str(&json) {
                all.insert(id, a);
            }
        }
        Ok(all)
    }

    /// `None` удаляет запись.
    pub fn save_activity(&mut self, changes: &[(String, Option<Activity>)]) -> Result<()> {
        let tx = self.0.transaction()?;
        for (id, activity) in changes {
            match activity {
                Some(a) => {
                    let json = serde_json::to_string(a).expect("Activity сериализуется всегда");
                    tx.execute(
                        "INSERT OR REPLACE INTO activity VALUES (?1, ?2)",
                        params![id, json],
                    )?
                }
                None => tx.execute("DELETE FROM activity WHERE id = ?1", [id])?,
            };
        }
        tx.commit()
    }

    /// Порт и токен выбираются один раз: сессии хранят адрес хуков всю жизнь.
    pub fn hooks_config(&self, create: impl FnOnce() -> std::io::Result<Config>) -> Result<Config> {
        let saved = self.get(HOOKS)?;
        if let Some(config) = saved.and_then(|json| serde_json::from_str(&json).ok()) {
            return Ok(config);
        }
        let config = create().map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
        let json = serde_json::to_string(&config).expect("Config сериализуется всегда");
        self.0.execute(
            "INSERT OR REPLACE INTO settings VALUES (?1, ?2)",
            [HOOKS, &json],
        )?;
        Ok(config)
    }

    /// Испорченное значение не мешает запуску: действуют настройки по умолчанию.
    pub fn settings(&self) -> Result<Settings> {
        let saved = self.get(SETTINGS)?;
        let parsed = saved.and_then(|json| serde_json::from_str(&json).ok());
        Ok(parsed
            .and_then(|value| Settings::parse(value).ok())
            .unwrap_or_default())
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        let json = serde_json::to_string(settings).expect("Settings сериализуется всегда");
        self.0
            .execute(
                "INSERT OR REPLACE INTO settings VALUES (?1, ?2)",
                [SETTINGS, &json],
            )
            .map(drop)
    }

    pub fn voice_choice(&self) -> Result<Choice> {
        let saved = self.get(VOICE)?;
        Ok(saved
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default())
    }

    pub fn save_voice_choice(&self, choice: &Choice) -> Result<()> {
        let json = serde_json::to_string(choice).expect("Choice сериализуется всегда");
        self.0
            .execute(
                "INSERT OR REPLACE INTO settings VALUES (?1, ?2)",
                [VOICE, &json],
            )
            .map(drop)
    }

    pub fn claude_path(&self) -> Result<Option<String>> {
        self.get(CLAUDE_PATH)
    }

    pub fn set_claude_path(&self, path: Option<&str>) -> Result<()> {
        match path {
            Some(p) => self.0.execute(
                "INSERT OR REPLACE INTO settings VALUES (?1, ?2)",
                [CLAUDE_PATH, p],
            )?,
            None => self
                .0
                .execute("DELETE FROM settings WHERE key = ?1", [CLAUDE_PATH])?,
        };
        Ok(())
    }

    pub fn projects(&self) -> Result<Vec<String>> {
        let mut stmt = self.0.prepare("SELECT path FROM projects")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect()
    }

    pub fn add_project(&self, path: &str) -> Result<()> {
        self.0
            .execute("INSERT OR IGNORE INTO projects VALUES (?1)", [path])
            .map(drop)
    }

    pub fn remove_project(&self, path: &str) -> Result<()> {
        self.0
            .execute("DELETE FROM projects WHERE path = ?1", [path])
            .map(drop)
    }

    /// С чем в последний раз запускали задачу, по папкам.
    pub fn launches(&self) -> Result<HashMap<String, Launch>> {
        let mut stmt = self
            .0
            .prepare("SELECT path, provider, keep FROM launches")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?, r.get(2)?)))?;
        let mut all = HashMap::new();
        for row in rows {
            let (path, json, keep) = row?;
            if let Ok(provider) = serde_json::from_str(&json) {
                all.insert(path, Launch { provider, keep });
            }
        }
        Ok(all)
    }

    pub fn save_launch(&self, path: &str, launch: Launch) -> Result<()> {
        let json = serde_json::to_string(&launch.provider).expect("Provider сериализуется всегда");
        self.0
            .execute(
                "INSERT OR REPLACE INTO launches (path, provider, keep) VALUES (?1, ?2, ?3)",
                params![path, json, launch.keep],
            )
            .map(drop)
    }

    /// Короткие идентификаторы сессий, которые просили не гасить.
    pub fn kept(&self) -> Result<HashSet<String>> {
        let mut stmt = self.0.prepare("SELECT id FROM kept")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect()
    }

    pub fn save_kept(&self, id: &str, keep: bool) -> Result<()> {
        let sql = match keep {
            true => "INSERT OR IGNORE INTO kept VALUES (?1)",
            false => "DELETE FROM kept WHERE id = ?1",
        };
        self.0.execute(sql, [id]).map(drop)
    }

    /// Законченные сессии, которые человек убрал с экрана.
    pub fn hidden(&self) -> Result<HashSet<String>> {
        let mut stmt = self.0.prepare("SELECT id FROM hidden")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        rows.collect()
    }

    pub fn save_hidden(&mut self, ids: &HashSet<String>) -> Result<()> {
        let tx = self.0.transaction()?;
        tx.execute("DELETE FROM hidden", [])?;
        for id in ids {
            tx.execute("INSERT INTO hidden VALUES (?1)", [id])?;
        }
        tx.commit()
    }

    fn get(&self, key: &str) -> Result<Option<String>> {
        self.0
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Phase, Provider, WaitReason};

    #[test]
    fn memory_survives_a_round_trip() {
        let mut store = Store::init(Connection::open_in_memory().unwrap()).unwrap();
        assert!(store.load_memory().unwrap().is_none());
        let m = Memory {
            phase: Phase::Waiting(WaitReason::Answer),
            since: Some(5),
            needs_review: true,
        };
        let memory = HashMap::from([("a".to_string(), m)]);
        store.save_memory(&memory).unwrap();
        assert_eq!(store.load_memory().unwrap(), Some(memory));
        store.save_memory(&HashMap::new()).unwrap();
        assert_eq!(store.load_memory().unwrap(), Some(HashMap::new()));
    }

    #[test]
    fn projects_are_added_once_and_removed() {
        let store = Store::init(Connection::open_in_memory().unwrap()).unwrap();
        store.add_project("/a").unwrap();
        store.add_project("/a").unwrap();
        assert_eq!(store.projects().unwrap(), ["/a"]);
        store.remove_project("/a").unwrap();
        assert!(store.projects().unwrap().is_empty());
    }

    #[test]
    fn an_old_base_learns_to_keep_sessions() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            r#"CREATE TABLE launches (path TEXT PRIMARY KEY, provider TEXT NOT NULL);
               INSERT INTO launches VALUES ('/old', '"codex"');"#,
        )
        .unwrap();
        let store = Store::init(Store::init(db).unwrap().0).unwrap();
        let launch = |provider, keep| Launch { provider, keep };
        store
            .save_launch("/new", launch(Provider::Claude, true))
            .unwrap();
        assert_eq!(
            store.launches().unwrap(),
            HashMap::from([
                ("/old".into(), launch(Provider::Codex, false)),
                ("/new".into(), launch(Provider::Claude, true)),
            ])
        );
        store.save_kept("a", true).unwrap();
        store.save_kept("b", true).unwrap();
        store.save_kept("a", false).unwrap();
        assert_eq!(store.kept().unwrap(), HashSet::from(["b".to_string()]));
    }

    #[test]
    fn hooks_config_is_chosen_once_and_the_file_is_private() {
        let path = std::env::temp_dir().join(format!("made-store-{}.db", std::process::id()));
        let _ = fs::remove_file(&path);
        let config = |port| Config {
            port,
            token: "t".into(),
        };
        let store = Store::open(&path).unwrap();
        assert_eq!(store.hooks_config(|| Ok(config(1))).unwrap(), config(1));
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(store.hooks_config(|| Ok(config(2))).unwrap(), config(1));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn activity_is_saved_and_deleted_by_session() {
        let mut store = Store::init(Connection::open_in_memory().unwrap()).unwrap();
        let a = Activity {
            summary: Some("готово".into()),
            ..Default::default()
        };
        store
            .save_activity(&[("a".into(), Some(a.clone())), ("b".into(), Some(a.clone()))])
            .unwrap();
        store.save_activity(&[("b".into(), None)]).unwrap();
        assert_eq!(
            store.load_activity().unwrap(),
            HashMap::from([("a".into(), a)])
        );
    }

    #[test]
    fn voice_choice_survives_a_round_trip() {
        let store = Store::init(Connection::open_in_memory().unwrap()).unwrap();
        assert_eq!(store.voice_choice().unwrap(), Choice::default());
        let choice = Choice {
            chosen: Some(crate::models::Id::Gigaam),
            asked: true,
        };
        store.save_voice_choice(&choice).unwrap();
        assert_eq!(store.voice_choice().unwrap(), choice);
    }

    #[test]
    fn missing_or_damaged_settings_fall_back_to_default() {
        let store = Store::init(Connection::open_in_memory().unwrap()).unwrap();
        assert_eq!(store.settings().unwrap(), Settings::default());
        let own = Settings {
            handover_minutes: 10,
            check_updates: false,
            claude_args: "--model opus".into(),
            ..Settings::default()
        };
        store.save_settings(&own).unwrap();
        assert_eq!(store.settings().unwrap(), own);
        for damaged in [
            "{",
            "7",
            r#"{"handoverMinutes":0}"#,
            r#"{"handoverMinutes":"x"}"#,
        ] {
            store
                .0
                .execute(
                    "UPDATE settings SET value = ?1 WHERE key = 'settings'",
                    [damaged],
                )
                .unwrap();
            assert_eq!(store.settings().unwrap(), Settings::default(), "{damaged}");
        }
    }
}
