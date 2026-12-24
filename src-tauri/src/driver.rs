//! Порт агента: всё, что ядру нужно от Claude Code или другого агента.

use std::path::{Path, PathBuf};

use crate::{
    domain::{Provider, Session},
    error::Result,
    terminal::Program,
};

pub trait Driver: Send + Sync {
    fn provider(&self) -> Provider;

    /// `None`, если агент не установлен.
    fn binary(&self) -> Option<PathBuf>;

    /// Проверяет и запоминает путь. `None` возвращает автоматический поиск.
    fn set_binary(&self, path: Option<&Path>) -> Result<()>;

    fn list(&self) -> Result<Vec<Session>>;

    /// Свежее состояние одной сессии, с которой человек хочет что-то сделать.
    fn session(&self, short_id: &str) -> Result<Option<Session>> {
        let mut all = self.list()?.into_iter();
        Ok(all.find(|s| s.short_id.as_deref() == Some(short_id)))
    }

    /// Запускает фоновую сессию и возвращает её короткий идентификатор.
    fn start(&self, project: &Path, prompt: &str) -> Result<String>;

    /// `session` должна быть из свежего списка: по её состоянию выбирается способ доставки.
    fn reply(&self, session: &Session, text: &str) -> Result<()>;

    fn stop(&self, short_id: &str) -> Result<()>;

    /// Терминал фоновой сессии.
    fn attach(&self, short_id: &str) -> Result<Program>;

    /// Терминал, в котором человек сам подтвердит доверие к папке.
    fn trust(&self, project: &Path) -> Result<Program>;
}
