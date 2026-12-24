//! Записи MADE в файле настроек Claude Code. Правит только нужные места текста,
//! поэтому порядок ключей, отступы и чужие хуки остаются как были.

use crate::strings::{say, t};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    ops::Range,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use serde_json::Value;

use crate::{
    activity::Source,
    error::Result,
    hooks::{self, EVENTS},
    settings::Settings,
    shell_env,
};

const CONTEXT: usize = 3;
/// Права файла с ключом MADE.
const PRIVATE: u32 = 0o600;
fn install_warnings() -> [&'static str; 3] {
    [
        t(
            "В файле будет ключ MADE. Он позволяет присылать в MADE события, но не принимать решения. В списке изменений ключ скрыт.",
            "The file will contain the MADE key. It lets others send events to MADE, not make decisions. The key is hidden in the list of changes.",
        ),
        t(
            "Пока MADE закрыт, другая программа на этом Mac может занять его порт и отвечать на запросы разрешений вместо тебя.",
            "While MADE is closed, another program on this Mac could take its port and answer permission requests instead of you.",
        ),
        t(
            "Запуски claude -p тоже могут ждать твоего ответа в MADE.",
            "claude -p runs may also wait for your answer in MADE.",
        ),
    ]
}
fn changed() -> &'static str {
    t(
        "Файл настроек изменился. Посмотри изменения ещё раз",
        "The settings file has changed. Review the changes again",
    )
}

#[derive(Debug, Clone, Copy)]
pub struct Endpoint<'a> {
    pub port: u16,
    pub token: &'a str,
    pub source: Source,
}

/// `HooksPlan` в `src/api.ts`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Plan {
    pub installed: bool,
    pub path: String,
    pub diff: String,
    pub warnings: Vec<String>,
    /// Файл, по которому построен план. Окну не нужен.
    #[serde(skip)]
    source: Option<String>,
}

/// Настройки пользователя, общие для всех сессий.
pub fn user_file() -> Result<PathBuf> {
    config_dir(&shell_env::vars())
        .map(|dir| dir.join("settings.json"))
        .ok_or_else(|| t("Не знаю домашнюю папку", "Can't find the home folder").into())
}

/// Папка, которую прочитает сам Claude Code, если запустить его с этим окружением.
fn config_dir(vars: &[(String, String)]) -> Option<PathBuf> {
    let var = |name: &str| {
        let found = vars.iter().find(|(k, v)| k == name && !v.is_empty());
        found.map(|(_, v)| PathBuf::from(v))
    };
    var("CLAUDE_CONFIG_DIR").or_else(|| Some(var("HOME")?.join(".claude")))
}

/// Файл с хуками для `claude --settings`, доступен только владельцу.
pub fn write_session_file(path: &Path, to: Endpoint) -> Result<()> {
    write_atomic(path, installed_text("{}\n", to)?.as_bytes(), PRIVATE)
}

pub fn plan(path: &Path, to: Endpoint, settings: &Settings, install: bool) -> Result<Plan> {
    let real = follow_link(path)?;
    let source = read(&real)?;
    let old = source.as_deref().unwrap_or_default();
    let new = change(old, to, install)?;
    let mut warnings = vec![];
    if old != new {
        let mode = source.as_ref().map(|_| mode_of(&real)).transpose()?;
        if let Some(mode) = mode.filter(|m| m & PRIVATE != *m) {
            warnings.push(say!(
                "Права файла станут строже: сейчас {mode:o}, будет {:o}, и читать его сможешь только ты.", "File permissions will be stricter: {mode:o} now, {:o} after, and only you will be able to read it.",
                mode & PRIVATE
            ));
        }
        if install {
            warnings.extend(install_warnings().map(String::from));
            warnings.push(say!(
                "Вопрос субагента может появиться в терминале с задержкой {}: сначала на него можно ответить в MADE.", "A subagent's question may reach the terminal with a delay of {}: you can answer it in MADE first.",
                settings.handover_text()
            ));
        } else {
            warnings.push(
                t(
                    "В копии прежнего файла останется ключ MADE.",
                    "The copy of the previous file will still contain the MADE key.",
                )
                .into(),
            );
        }
        if fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()) {
            let what = if install {
                t("ключ", "the key")
            } else {
                t("копия с ключом", "a copy with the key")
            };
            warnings.push(say!(
                "Это ссылка на {}. Если та папка хранится в репозитории, {what} может попасть туда.", "This is a link to {}. If that folder is kept in a repository, {what} may end up there.",
                real.display()
            ));
        }
    }
    Ok(Plan {
        installed: is_installed(&parse(old)?, to),
        path: path.display().to_string(),
        diff: shown_diff(old, &new)?,
        warnings,
        source,
    })
}

/// Настройки часто лежат в dotfiles, а здесь только ссылка. Менять надо сам файл.
fn follow_link(path: &Path) -> Result<PathBuf> {
    match fs::canonicalize(path) {
        Ok(real) => Ok(real),
        Err(e) if fs::symlink_metadata(path).is_ok() => Err(say!(
            "{} — ссылка, которая никуда не ведёт: {e}",
            "{} is a broken link: {e}",
            path.display()
        )
        .into()),
        Err(_) => Ok(path.into()),
    }
}

fn mode_of(path: &Path) -> Result<u32> {
    Ok(fs::metadata(path)?.permissions().mode() & 0o777)
}

/// Меняет файл, только если он не изменился с тех пор, как человек видел план.
/// Возвращает путь к копии. Пусто, если файла раньше не было.
pub fn apply(path: &Path, to: Endpoint, install: bool, seen: &Plan) -> Result<String> {
    let path = &follow_link(path)?;
    let old = read(path)?;
    let text = old.clone().unwrap_or_default();
    let new = change(&text, to, install)?;
    let diff = shown_diff(&text, &new)?;
    if old != seen.source || diff != seen.diff {
        return Err(changed().into());
    }
    if diff.is_empty() {
        return Err(t("Менять нечего", "Nothing to change").into());
    }
    let (backup, mode) = match &old {
        Some(text) => {
            // Ключ есть в старом тексте или в новом, а копия лежит рядом.
            let mode = mode_of(path)? & PRIVATE;
            (Some(back_up(path, text, mode)?), mode)
        }
        None => (None, PRIVATE),
    };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    if read(path)? != old {
        return Err(changed().into());
    }
    write_atomic(path, new.as_bytes(), mode)?;
    Ok(backup.map_or(String::new(), |p| p.display().to_string()))
}

fn read(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(say!(
            "Не удалось прочитать {}: {e}",
            "Couldn't read {}: {e}",
            path.display()
        )
        .into()),
    }
}

fn back_up(path: &Path, text: &str, mode: u32) -> Result<PathBuf> {
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let backup = sibling(path, &format!("made-backup-{at}"));
    create(&backup, text.as_bytes(), mode).map_err(|e| {
        say!(
            "Не удалось сделать копию настроек: {e}",
            "Couldn't back up the settings: {e}"
        )
    })?;
    Ok(backup)
}

fn write_atomic(path: &Path, data: &[u8], mode: u32) -> Result<()> {
    let temp = sibling(path, "made-tmp");
    let _ = fs::remove_file(&temp);
    create(&temp, data, mode)
        .and_then(|()| fs::rename(&temp, path))
        .map_err(|e| {
            let _ = fs::remove_file(&temp);
            say!(
                "Не удалось записать {}: {e}",
                "Couldn't write {}: {e}",
                path.display()
            )
            .into()
        })
}

fn create(path: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)?;
    // `mode` выше урезает umask.
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    file.write_all(data)?;
    file.sync_all()
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".");
    name.push(suffix);
    path.with_file_name(name)
}

fn parse(text: &str) -> Result<Value> {
    if text.trim().is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    let bad = |why: String| {
        say!(
            "Не понимаю файл настроек Claude Code: {why}",
            "Can't parse the Claude Code settings file: {why}"
        )
    };
    let value: Value = serde_json::from_str(text).map_err(|e| bad(e.to_string()))?;
    let empty = Value::Object(Default::default());
    let hooks = value.get("hooks").unwrap_or(&empty);
    let lists = hooks.as_object().into_iter().flatten();
    if !value.is_object()
        || !hooks.is_object()
        || lists.into_iter().any(|(_, groups)| !groups.is_array())
    {
        return Err(bad(t("неожиданная структура", "unexpected structure").into()).into());
    }
    Ok(value)
}

fn change(text: &str, to: Endpoint, install: bool) -> Result<String> {
    let value = parse(text)?;
    match install {
        true if is_installed(&value, to) => Ok(text.into()),
        true => installed_text(text, to),
        false => Ok(removed_text(text)),
    }
}

/// Все записи MADE на месте, актуальны, и лишних нет.
fn is_installed(settings: &Value, to: Endpoint) -> bool {
    let ours = |event: &str| -> Vec<&Value> {
        let groups = settings["hooks"][event].as_array().into_iter().flatten();
        groups
            .flat_map(|g| g["hooks"].as_array().into_iter().flatten())
            .filter(|h| hooks::is_ours(h))
            .collect()
    };
    let total: usize = settings["hooks"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(event, _)| ours(event).len())
        .sum();
    total == EVENTS.len()
        && EVENTS.iter().all(|event| {
            let expected: Value =
                serde_json::from_str(&hooks::entry(event, to)).expect("запись хука — верный JSON");
            ours(event) == [&expected]
        })
}

fn installed_text(text: &str, to: Endpoint) -> Result<String> {
    parse(text)?;
    let mut text = removed_text(text);
    if text.trim().is_empty() {
        text = "{}\n".into();
    }
    let style = Style::of(&text);
    let (eol, pad) = (style.eol, |depth| style.pad(depth));
    for event in EVENTS {
        let entry = hooks::entry(event, to);
        let group = format!(r#"{{ "hooks": [{entry}] }}"#);
        let list = format!(r#""{event}": [{eol}{}{group}{eol}{}]"#, pad(3), pad(2));
        let root = root(&text);
        text = match member(&text, &root, "hooks") {
            None => {
                let hooks = format!(r#""hooks": {{{eol}{}{list}{eol}{}}}"#, pad(2), pad(1));
                insert(&text, &root, 1, &hooks, &style)
            }
            Some(hooks) => match member(&text, &hooks, event) {
                None => insert(&text, &hooks, 2, &list, &style),
                Some(groups) => insert(&text, &groups, 3, &group, &style),
            },
        };
    }
    // Правим текст руками, поэтому проверяем итог настоящим разбором.
    match parse(&text) {
        Ok(value) if is_installed(&value, to) => Ok(text),
        _ => Err(t(
            "Не получилось аккуратно изменить настройки",
            "Couldn't change the settings cleanly",
        )
        .into()),
    }
}

fn removed_text(text: &str) -> String {
    let mut text = text.to_string();
    while let Some(range) = find_ours(&text) {
        text.replace_range(range, "");
    }
    text
}

/// Место одной записи MADE вместе с запятой и опустевшими из-за неё скобками.
fn find_ours(text: &str) -> Option<Range<usize>> {
    if text.trim().is_empty() {
        return None;
    }
    let root = root(text);
    let hooks = member(text, &root, "hooks")?;
    for (e, event) in children(text, &hooks).iter().enumerate() {
        for (g, group) in children(text, &event.value).iter().enumerate() {
            let Some(list) = member(text, &group.value, "hooks") else {
                continue;
            };
            let ours = children(text, &list).iter().position(|h| {
                serde_json::from_str(&text[h.value.clone()]).is_ok_and(|v| hooks::is_ours(&v))
            });
            let Some(h) = ours else { continue };
            // Поднимаемся, пока запись — единственное содержимое.
            let path = [(&list, h), (&event.value, g), (&hooks, e)];
            for (container, index) in path {
                if children(text, container).len() > 1 {
                    return Some(cut(text, container, index));
                }
            }
            let index = children(text, &root)
                .iter()
                .rposition(|c| c.key.as_deref() == Some("hooks"))?;
            return Some(cut(text, &root, index));
        }
    }
    None
}

fn cut(text: &str, container: &Range<usize>, index: usize) -> Range<usize> {
    let all = children(text, container);
    match (index.checked_sub(1).map(|i| &all[i]), all.get(index + 1)) {
        (Some(previous), _) => previous.value.end..all[index].value.end,
        (None, Some(next)) => all[index].start..next.start,
        (None, None) => container.start + 1..container.end - 1,
    }
}

struct Style {
    eol: &'static str,
    unit: String,
}

impl Style {
    fn of(text: &str) -> Self {
        let first = children(text, &root(text)).first().map_or(0, |c| c.start);
        let line = text[..first].rfind('\n').map(|i| &text[i + 1..first]);
        let unit = line.filter(|pad| !pad.is_empty() && pad.trim().is_empty());
        Self {
            eol: if text.contains("\r\n") { "\r\n" } else { "\n" },
            unit: unit.unwrap_or("  ").into(),
        }
    }

    fn pad(&self, depth: usize) -> String {
        self.unit.repeat(depth)
    }
}

/// Добавляет элемент последним. `depth` — вложенность элементов контейнера.
fn insert(text: &str, into: &Range<usize>, depth: usize, item: &str, style: &Style) -> String {
    let line = format!("{}{}", style.eol, style.pad(depth));
    let (range, new) = match children(text, into).last() {
        Some(last) => {
            let one_line = !text[into.clone()].contains('\n');
            let gap = if one_line { " " } else { &line };
            (last.value.end..last.value.end, format!(",{gap}{item}"))
        }
        None => (
            into.start + 1..into.end - 1,
            format!("{line}{item}{}{}", style.eol, style.pad(depth - 1)),
        ),
    };
    let mut text = text.to_string();
    text.replace_range(range, &new);
    text
}

/// Элемент объекта или массива. `start` у элемента объекта — начало ключа.
struct Child {
    key: Option<String>,
    start: usize,
    value: Range<usize>,
}

fn root(text: &str) -> Range<usize> {
    let start = text.len() - text.trim_start().len();
    start..text.trim_end().len()
}

/// При повторе ключа действует последний, как в `JSON.parse`.
fn member(text: &str, object: &Range<usize>, key: &str) -> Option<Range<usize>> {
    let all = children(text, object);
    let found = all
        .into_iter()
        .rev()
        .find(|c| c.key.as_deref() == Some(key));
    found.map(|c| c.value)
}

/// Границы элементов. Текст уже проверен `parse`, поэтому ошибок здесь не ждём.
/// У строк и чисел элементов нет.
fn children(text: &str, of: &Range<usize>) -> Vec<Child> {
    let bytes = text.as_bytes();
    let object = bytes[of.start] == b'{';
    let mut all = Vec::new();
    if !object && bytes[of.start] != b'[' {
        return all;
    }
    let skip = |mut i: usize, also: u8| {
        while bytes[i].is_ascii_whitespace() || bytes[i] == also {
            i += 1;
        }
        i
    };
    let mut i = skip(of.start + 1, b',');
    while i < of.end - 1 {
        let start = i;
        let mut key = None;
        if object {
            let end = value_end(bytes, i);
            key = serde_json::from_str(&text[i..end]).ok();
            i = skip(end, b':');
        }
        let end = value_end(bytes, i);
        all.push(Child {
            key,
            start,
            value: i..end,
        });
        i = skip(end, b',');
    }
    all
}

fn value_end(bytes: &[u8], start: usize) -> usize {
    let (mut depth, mut i) = (0, start);
    loop {
        match bytes[i] {
            b'"' => {
                i += 1;
                while bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'{' | b'[' => depth += 1,
            b'}' | b']' => depth -= 1,
            _ if depth == 0 => {
                // Число, true, false или null.
                while !matches!(bytes[i], b',' | b'}' | b']') && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                return i;
            }
            _ => {}
        }
        i += 1;
        if depth == 0 {
            return i;
        }
    }
}

/// Diff для окна: ключи MADE, в том числе прежние, скрыты, остальное как в файле.
/// Подмену скрытого куска `apply` замечает по исходному тексту из плана.
fn shown_diff(old: &str, new: &str) -> Result<String> {
    let mut shown = diff(old, new);
    for text in [old, new] {
        for key in keys(&parse(text)?) {
            shown = shown.replace(&format!("{key}\""), "Bearer ••••••\"");
        }
    }
    Ok(shown)
}

/// Заголовки `Bearer …` из записей MADE.
fn keys(settings: &Value) -> Vec<String> {
    let events = settings["hooks"].as_object().into_iter().flatten();
    let groups = events.flat_map(|(_, groups)| groups.as_array().into_iter().flatten());
    let mut keys: Vec<_> = groups
        .flat_map(|g| g["hooks"].as_array().into_iter().flatten())
        .filter(|h| hooks::is_ours(h))
        .filter_map(|h| h["headers"]["Authorization"].as_str())
        .filter(|key| key.starts_with("Bearer "))
        .map(String::from)
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

/// Построчный diff с тремя строками вокруг, как у `diff -u`, но без имён файлов.
fn diff(old: &str, new: &str) -> String {
    let (old, new): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let lines = compare(&old, &new);
    let near = |i: usize| {
        let around = i.saturating_sub(CONTEXT)..(i + CONTEXT + 1).min(lines.len());
        lines[around].iter().any(|(sign, _)| *sign != ' ')
    };
    let count = |signs: [char; 2], part: &[(char, &str)]| {
        part.iter().filter(|(s, _)| signs.contains(s)).count()
    };
    let mut out = String::new();
    let mut i = 0;
    while i < lines.len() {
        if !near(i) {
            i += 1;
            continue;
        }
        let end = (i..lines.len()).find(|&j| !near(j)).unwrap_or(lines.len());
        let hunk = &lines[i..end];
        let (a, b) = (count([' ', '-'], hunk), count([' ', '+'], hunk));
        // У пустой стороны номер на единицу меньше: так принято в diff.
        let from = |signs, len: usize| count(signs, &lines[..i]) + usize::from(len > 0);
        out += &format!(
            "@@ -{},{a} +{},{b} @@\n",
            from([' ', '-'], a),
            from([' ', '+'], b)
        );
        for (sign, line) in hunk {
            out += &format!("{sign}{line}\n");
        }
        i = end;
    }
    out
}

fn compare<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<(char, &'a str)> {
    let same = |(a, b): &(&&str, &&str)| a == b;
    let head = old.iter().zip(new).take_while(same).count();
    let (a, b) = (&old[head..], &new[head..]);
    let tail = a.iter().rev().zip(b.iter().rev()).take_while(same).count();
    let (a, b) = (&a[..a.len() - tail], &b[..b.len() - tail]);

    // Длина общей подпоследовательности для каждой пары хвостов.
    let mut common = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            common[i][j] = if a[i] == b[j] {
                common[i + 1][j + 1] + 1
            } else {
                common[i + 1][j].max(common[i][j + 1])
            };
        }
    }
    let mut lines: Vec<_> = old[..head].iter().map(|l| (' ', *l)).collect();
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            lines.push((' ', a[i]));
            (i, j) = (i + 1, j + 1);
        } else if i < a.len() && (j == b.len() || common[i + 1][j] >= common[i][j + 1]) {
            lines.push(('-', a[i]));
            i += 1;
        } else {
            lines.push(('+', b[j]));
            j += 1;
        }
    }
    lines.extend(old[old.len() - tail..].iter().map(|l| (' ', *l)));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    const TO: Endpoint = Endpoint {
        port: 4242,
        token: "abc",
        source: Source::User,
    };
    /// Порядок ключей не алфавитный, есть свои хуки, экранирование и однострочные массивы.
    const USER: &str = r#"{
  "permissions": { "allow": ["Bash(echo \"}]\\\":*)", "mcp__x"] },
  "model": "opus",
  "hooks": {
    "Stop": [
      {
        "hooks": [
          { "type": "command", "command": "say 'done, ok'" }
        ]
      }
    ],
    "PreToolUse": [{ "matcher": "Bash", "hooks": [{ "type": "http", "url": "http://127.0.0.1:9/mine" }] }],
    "Notification": []
  },
  "a": -1.5e3
}
"#;

    fn install(text: &str) -> String {
        change(text, TO, true).unwrap()
    }

    #[test]
    fn install_adds_and_remove_restores_byte_for_byte() {
        let cases = [
            USER.to_string(),
            USER.replace('\n', "\r\n"),
            USER.replace("  ", "\t"),
            "{}\n".into(),
            "{\n  \"model\": \"opus\"\n}".into(),
            r#"{"model":"opus","hooks":{"Stop":[{"hooks":[]}]}}"#.into(),
        ];
        for text in cases {
            let with = install(&text);
            assert!(is_installed(&parse(&with).unwrap(), TO));
            assert_eq!(install(&with), with, "повторная установка ничего не меняет");
            assert_eq!(change(&with, TO, false).unwrap(), text);
        }
        assert!(is_installed(&parse(&install("")).unwrap(), TO));
    }

    #[test]
    fn install_keeps_every_user_value_and_line() {
        let with = install(USER);
        let mut value = parse(&with).unwrap();
        let user = parse(USER).unwrap();
        assert_eq!(value["hooks"]["Stop"][0], user["hooks"]["Stop"][0]);
        assert_eq!(
            value["hooks"]["PreToolUse"][0],
            user["hooks"]["PreToolUse"][0]
        );
        value["hooks"] = user["hooks"].clone();
        assert_eq!(value, user);
        assert!(with.find("permissions").unwrap() < with.find("model").unwrap());
    }

    #[test]
    fn stale_entries_are_replaced_and_mixed_groups_survive() {
        let old = Endpoint {
            port: 1,
            token: "old",
            source: Source::User,
        };
        let with_old = change(USER, old, true).unwrap();
        assert!(!is_installed(&parse(&with_old).unwrap(), TO));
        assert_eq!(install(&with_old), install(USER));

        // Человек сам перенёс запись MADE в свою группу.
        let entry = hooks::entry("Stop", old);
        let mixed = format!(
            r#"{{"hooks": {{"Stop": [{{"matcher": "x", "hooks": [{entry}, {{"type": "command", "command": "a"}}]}}]}}}}"#
        );
        assert_eq!(
            change(&mixed, TO, false).unwrap(),
            r#"{"hooks": {"Stop": [{"matcher": "x", "hooks": [{"type": "command", "command": "a"}]}]}}"#
        );
    }

    #[test]
    fn strange_files_are_refused() {
        for text in [
            "{",
            "[]",
            r#"{"hooks": []}"#,
            r#"{"hooks": {"Stop": {}}}"#,
            "// x\n{}",
        ] {
            assert!(change(text, TO, true).is_err(), "{text}");
            assert!(change(text, TO, false).is_err(), "{text}");
        }
    }

    #[test]
    fn diff_shows_changed_lines_with_context() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";
        assert_eq!(
            diff(old, "1\n2\n3\n4\nпять\n6\n7\n8\n9\n"),
            "@@ -2,7 +2,7 @@\n 2\n 3\n 4\n-5\n+пять\n 6\n 7\n 8\n"
        );
        assert_eq!(diff("", "a\n"), "@@ -0,0 +1,1 @@\n+a\n");
        assert_eq!(diff(old, old), "");
        let shown = diff(USER, &install(USER));
        // Запятая после последнего своего элемента — единственная правка чужих строк.
        let removed = shown.lines().filter(|l| l.starts_with('-')).count();
        assert!(removed <= 4, "{shown}");
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("made-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn apply_changes_exactly_what_was_shown() {
        let dir = temp("apply");
        let file = dir.join("real.json");
        let link = dir.join("settings.json");
        fs::write(&file, USER).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();

        let shown = plan(&link, TO, &Settings::default(), true).unwrap();
        assert!(!shown.installed);
        let said = |p: &Plan, what: &str| p.warnings.iter().any(|w| w.contains(what));
        assert!(said(&shown, "сейчас 640, будет 600"));
        assert!(
            said(&shown, "порт")
                && said(&shown, "claude -p")
                && said(&shown, "до 3 минут:")
                && said(&shown, "ссылка")
        );
        // Правка вдали от показанных строк — тоже чужое изменение.
        let edited = USER.replace("opus", "haiku");
        fs::write(&file, &edited).unwrap();
        assert!(apply(&link, TO, true, &shown).is_err());
        assert_eq!(read(&file).unwrap().unwrap(), edited);
        fs::write(&file, USER).unwrap();
        assert!(apply(&link, TO, false, &shown).is_err());
        assert_eq!(read(&file).unwrap().unwrap(), USER);

        let backup = PathBuf::from(apply(&link, TO, true, &shown).unwrap());
        assert_eq!(fs::read_to_string(&backup).unwrap(), USER);
        assert_eq!((mode(&file), mode(&backup)), (0o600, 0o600));
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        let installed = plan(&link, TO, &Settings::default(), true).unwrap();
        assert!(installed.installed && installed.diff.is_empty() && installed.warnings.is_empty());

        let removal = plan(&link, TO, &Settings::default(), false).unwrap();
        assert!(removal.installed);
        assert!(said(&removal, "копии") && said(&removal, "ссылка"));
        assert!(!said(&removal, "порт") && !said(&removal, "Права"));
        apply(&link, TO, false, &removal).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), USER);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_file_is_created_and_session_file_is_private() {
        let dir = temp("new");
        let file = dir.join("claude/settings.json");
        let shown = plan(&file, TO, &Settings::default(), true).unwrap();
        assert_eq!(apply(&file, TO, true, &shown).unwrap(), "");
        assert!(
            plan(&file, TO, &Settings::default(), true)
                .unwrap()
                .installed
        );

        let session = dir.join("hooks.json");
        fs::write(&session, "старое").unwrap();
        write_session_file(&session, TO).unwrap();
        assert_eq!(mode(&session), 0o600);
        assert!(is_installed(
            &parse(&read(&session).unwrap().unwrap()).unwrap(),
            TO
        ));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn odd_shapes_never_panic() {
        for text in [
            r#"{"hooks": null}"#,
            r#"{"hooks": 1}"#,
            r#"{"hooks": {"Stop": null}}"#,
            r#"{"hooks": {"Stop": [null, 1, "x", [], {}]}}"#,
            r#"{"hooks": {"Stop": [{"hooks": null}, {"hooks": "x"}, {"hooks": [null, 1]}]}}"#,
            r#"{"hooks": {"Stop": []}, "hooks": {"\u0053top": []}}"#,
            "\u{feff}{}",
            "null",
            "1",
        ] {
            for install in [true, false] {
                let done = std::panic::catch_unwind(|| change(text, TO, install).map(drop));
                assert!(done.is_ok(), "{text} {install}");
            }
        }
        assert!(change(r#"{"hooks": null}"#, TO, true).is_err());
    }

    #[test]
    fn dangling_link_is_refused() {
        let dir = temp("dangling");
        let link = dir.join("settings.json");
        std::os::unix::fs::symlink(dir.join("нет"), &link).unwrap();
        assert!(plan(&link, TO, &Settings::default(), true).is_err());
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn file_with_a_key_is_private() {
        let dir = temp("private");
        let file = dir.join("settings.json");
        fs::write(&file, USER).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        apply(
            &file,
            TO,
            true,
            &plan(&file, TO, &Settings::default(), true).unwrap(),
        )
        .unwrap();
        assert_eq!(mode(&file), 0o600);
        // Claude Code или человек могли вернуть прежние права.
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let backup = apply(
            &file,
            TO,
            false,
            &plan(&file, TO, &Settings::default(), false).unwrap(),
        )
        .unwrap();
        assert_eq!(mode(Path::new(&backup)), 0o600);
        assert_eq!(mode(&file), 0o600);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn diff_hides_only_the_key_and_still_guards_it() {
        let dir = temp("mask");
        let file = dir.join("settings.json");
        let old = Endpoint {
            token: "0ld0ld",
            ..TO
        };
        // Чужой ключ остаётся виден: скрываем только своё.
        let user = USER.replace("say 'done, ok'", "curl -H 'Bearer mine' abc");
        let stale = change(&user, old, true).unwrap();
        // Claude Code мог переписать файл, и ключ оказался на отдельной строке.
        let pretty = serde_json::to_string_pretty(&parse(&stale).unwrap()).unwrap();
        for text in [&user, &stale, &pretty] {
            for install in [true, false] {
                fs::write(&file, text).unwrap();
                let shown = plan(&file, TO, &Settings::default(), install).unwrap();
                if text == &user && !install {
                    assert!(shown.diff.is_empty());
                    continue;
                }
                assert!(shown.diff.contains("Bearer ••••••\""), "{}", shown.diff);
                assert!(!shown.diff.contains("Bearer abc") && !shown.diff.contains("0ld0ld"));
                let real = diff(text, &change(text, TO, install).unwrap());
                let masked = real
                    .replace("Bearer abc\"", "Bearer ••••••\"")
                    .replace("Bearer 0ld0ld\"", "Bearer ••••••\"");
                assert_eq!(shown.diff, masked);
                if text != &user {
                    // Изменился только скрытый кусок.
                    let other = text.replacen("0ld0ld", "0ther0", 1);
                    fs::write(&file, &other).unwrap();
                    assert!(apply(&file, TO, install, &shown).is_err());
                    assert_eq!(read(&file).unwrap().unwrap(), other);
                    fs::write(&file, text).unwrap();
                }
                apply(&file, TO, install, &shown).unwrap();
                let written = read(&file).unwrap().unwrap();
                assert_eq!(written, change(text, TO, install).unwrap());
                assert_eq!(written.contains("Bearer abc\""), install);
                assert!(!written.contains('•'));
            }
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn settings_live_where_claude_reads_them() {
        let vars = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let home = ("HOME", "/h");
        assert_eq!(config_dir(&vars(&[home])), Some("/h/.claude".into()));
        let own = vars(&[home, ("CLAUDE_CONFIG_DIR", "/c")]);
        assert_eq!(config_dir(&own), Some("/c".into()));
        assert_eq!(config_dir(&[]), None);
    }
}
