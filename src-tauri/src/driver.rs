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

    /// Годятся ли параметры запуска, может занять секунды. `true`, если сессия с ними не
    /// спрашивает разрешений.
    fn check_args(&self, args: &str) -> Result<bool>;

    /// Запускает фоновую сессию и возвращает её короткий идентификатор.
    /// `args` — параметры из настроек, одной строкой.
    fn start(&self, project: &Path, prompt: &str, args: &str) -> Result<String>;

    fn stop(&self, short_id: &str) -> Result<()>;

    /// Терминал фоновой сессии.
    fn attach(&self, short_id: &str) -> Result<Program>;

    /// Терминал, в котором человек сам подтвердит доверие к папке.
    fn trust(&self, project: &Path) -> Result<Program>;
}
