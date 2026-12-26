//! Строка параметров запуска из настроек. Что они значат, знает адаптер агента.

use crate::{error::Result, strings::t};

/// Делит строку на слова, как оболочка: кавычки и `\`, но без подстановок и комментариев.
/// Перенос строки — обычный пробел: текст могли вставить из нескольких строк.
pub fn split(text: &str) -> Result<Vec<String>> {
    let unclosed = || t("Не закрыта кавычка", "A quote isn't closed");
    let mut words = vec![];
    // `None` между словами: пустые кавычки тоже слово.
    let mut word: Option<String> = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => words.extend(word.take()),
            '\'' => {
                let word = word.get_or_insert_with(String::new);
                loop {
                    match chars.next().ok_or_else(unclosed)? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                let word = word.get_or_insert_with(String::new);
                loop {
                    match chars.next().ok_or_else(unclosed)? {
                        '"' => break,
                        '\\' => match chars.next().ok_or_else(unclosed)? {
                            '\n' => {}
                            c @ ('"' | '\\' | '$' | '`') => word.push(c),
                            c => word.extend(['\\', c]),
                        },
                        c => word.push(c),
                    }
                }
            }
            '\\' => match chars.next() {
                Some('\n') => {}
                Some(c) => word.get_or_insert_with(String::new).push(c),
                None => {
                    return Err(t(
                        "После \\ в конце ничего нет",
                        "There is nothing after the final \\",
                    )
                    .into())
                }
            },
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    words.extend(word);
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_like_a_shell_without_expanding() {
        let ok = |text: &str, want: &[&str]| assert_eq!(split(text).unwrap(), want, "{text}");
        ok("", &[]);
        ok(" \n\t ", &[]);
        ok(
            "--model opus\n--effort  high",
            &["--model", "opus", "--effort", "high"],
        );
        ok("--model \\\n opus", &["--model", "opus"]);
        ok(r#"a"b c"'d e'f"#, &["ab cd ef"]);
        ok(r#"-n '' """#, &["-n", "", ""]);
        ok(r#""\"\\\n$HOME" '\' a\ b"#, &[r#""\\n$HOME"#, r"\", "a b"]);
        ok("~/x *.rs $A `b` #5", &["~/x", "*.rs", "$A", "`b`", "#5"]);
        for bad in ["'a", "\"a", "a\"\\", "a\\"] {
            assert!(split(bad).is_err(), "{bad}");
        }
    }
}
