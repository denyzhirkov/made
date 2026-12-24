//! Речь в текст. Движки, transcribe.cpp и TinyASR, и их модели известны только здесь.
//!
//! Распознаёт отдельный процесс, это та же программа с ключом `--recognize`. Сбой внутри
//! ggml вызывает `abort()`, и приложение упало бы вместе с ним. Заодно отмена мгновенная,
//! а память модели освобождается с выходом процесса.

use crate::strings::{english, set_english, t};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use transcribe_cpp::{Error, Model, RunExtension, RunOptions, WhisperRunOptions};

use crate::{
    error::Result,
    job::Job,
    models::{Borrowed, Id, Source},
    sound::{speech_parts, VAD_CHUNK},
};

/// Порядок показа закреплён: tiny, whisper, gigaam.
pub const MODELS: &[Source] = &[
    Source {
        id: Id::Tiny,
        file: "en-ru-uk.tzf",
        url: "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/en-ru-uk.tzf.gz",
        sha256: "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53",
        download: 33_400_935,
        size: 38_257_705,
    },
    Source {
        id: Id::Whisper,
        file: "ggml-large-v3-turbo-q5_0.bin",
        url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
        sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
        download: 574_041_195,
        size: 574_041_195,
    },
    Source {
        id: Id::Gigaam,
        file: "gigaam-v4-e2e-rnnt-Q8_0.gguf",
        url: "https://huggingface.co/handy-computer/gigaam-v4-e2e-rnnt-gguf/resolve/main/gigaam-v4-e2e-rnnt-Q8_0.gguf",
        sha256: "debd6179b9948beba5c60c0944285e577f732610dd50dee1233884e4b46e3e29",
        download: 255_076_352,
        size: 255_076_352,
    },
];
const HELPER_FLAG: &str = "--recognize";
/// Язык окна для процесса распознавания.
const LANGUAGE: &str = "MADE_LANGUAGE";
/// С этими словами перед глазами Whisper пишет термины латиницей.
const PROMPT: &str = "Задача для разработчика: задеплой в staging, сделай pull request, \
    посмотри diff, почини build и pipeline в GitHub Actions, добавь endpoint, JWT, \
    PostgreSQL, React, sidebar, commit, merge.";

/// Образцы 16 кГц моно в текст. `job.stop()` прерывает.
pub fn recognize(job: &Job, model: &Borrowed, samples: &[f32]) -> Result<String> {
    run_helper(job, model, samples).map_err(|e| {
        if !job.stopped() {
            eprintln!("распознавание не удалось: {e}");
        }
        t(
            "Распознать не вышло, попробуй ещё раз",
            "Couldn't transcribe, try again",
        )
        .into()
    })
}

fn run_helper(job: &Job, model: &Borrowed, samples: &[f32]) -> io::Result<String> {
    let mut command = Command::new(env::current_exe()?);
    command
        .arg(HELPER_FLAG)
        .arg(serde_json::to_string(&model.id)?)
        .arg(&model.path)
        .env(LANGUAGE, if english() { "en" } else { "ru" });
    let (stdin, mut stdout) = job.spawn(&mut command, Stdio::piped())?;
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    // Ошибка записи значит, что процесс уже умер: причину скажет код выхода.
    let _ = stdin.map(|mut stdin| stdin.write_all(&bytes));
    let mut text = Vec::new();
    let read = stdout.read_to_end(&mut text);
    let status = job.wait(read.is_ok())?;
    read?;
    if !status.success() {
        return Err(io::Error::other(status.to_string()));
    }
    String::from_utf8(text).map_err(io::Error::other)
}

/// Код выхода, если программу запустили ради распознавания: звук на входе, текст на выходе.
/// С нашим ключом программа окна не открывает никогда, даже если остальное непонятно.
pub fn run_as_helper() -> Option<i32> {
    set_english(env::var(LANGUAGE).is_ok_and(|l| l == "en"));
    let (code, message) = match helper_args(env::args_os().skip(1))? {
        Err(message) => (2, message),
        Ok((id, model)) => match help(id, &model) {
            Ok(()) => return Some(0),
            Err(message) => (1, message),
        },
    };
    eprintln!("распознавание: {message}");
    Some(code)
}

/// `None`: программу запустили не ради распознавания.
fn helper_args(
    mut args: impl Iterator<Item = OsString>,
) -> Option<std::result::Result<(Id, PathBuf), String>> {
    if args.next()? != HELPER_FLAG {
        return None;
    }
    let id = args
        .next()
        .and_then(|id| serde_json::from_str(id.to_str()?).ok());
    let model = args.next().map(PathBuf::from);
    Some(match (id, model, args.next()) {
        (Some(id), Some(model), None) => Ok((id, model)),
        _ => Err(format!(
            "нужны два аргумента: {HELPER_FLAG} \"<id>\" <файл>"
        )),
    })
}

fn help(id: Id, model: &Path) -> std::result::Result<(), String> {
    let mut bytes = Vec::new();
    io::stdin()
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let samples: Vec<f32> = bytes
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect();
    let text = transcribe(id, model, &samples)?;
    io::stdout()
        .write_all(text.as_bytes())
        .map_err(|e| e.to_string())
}

fn transcribe(id: Id, model: &Path, samples: &[f32]) -> std::result::Result<String, String> {
    if id == Id::Tiny {
        return tiny(model, samples);
    }
    // На шуме, стуке клавиш и в долгих паузах Whisper выдумывает текст.
    let parts = speech_parts(&speech_chunks(samples)?, samples.len());
    if parts.is_empty() {
        return Ok(String::new());
    }
    let text = match id {
        Id::Whisper => {
            let spoken: Vec<f32> = parts
                .into_iter()
                .flat_map(|part| &samples[part])
                .copied()
                .collect();
            ggml(id, model, &spoken)
        }
        _ => ggml(id, model, samples),
    };
    text.map_err(|e| e.to_string())
}

const SILERO: &[u8] = include_bytes!("../assets/silero-vad/silero_vad.onnx");

/// Вероятность речи в каждом куске по `VAD_CHUNK`.
///
/// Silero считает `tinyasr`, а он под GPL-3.0: без него понадобится другая реализация.
/// У `transcribe-cpp` есть своя, для неё нужен файл silero-vad в формате GGUF.
fn speech_chunks(samples: &[f32]) -> std::result::Result<Vec<f32>, String> {
    let vad = tinyasr::Vad::from_onnx(SILERO)?;
    let mut state = tinyasr::VadState::new();
    let mut last = [0.; VAD_CHUNK];
    let chunks = samples.chunks(VAD_CHUNK).map(|chunk| {
        last.fill(0.);
        last[..chunk.len()].copy_from_slice(chunk);
        vad.chunk(&mut state, &last)
    });
    Ok(chunks.collect())
}

/// Полсекунды тишины по краям.
const EDGE: usize = crate::sound::SAMPLE_RATE as usize / 2;

/// Крейт и модель под GPL-3.0. Чтобы убрать их, нужно удалить эту функцию, ветку выше,
/// строку в `MODELS` и `Id::Tiny` и заменить `speech_chunks`.
fn tiny(model: &Path, samples: &[f32]) -> std::result::Result<String, String> {
    let asr = fs::read(model).map_err(|e| e.to_string())?;
    let mut models = tinyasr::Models::load(tinyasr::Files {
        asr: &asr,
        vad: SILERO,
    })?;
    models.set_threads(4);
    // Короткое слово без тишины вокруг модель теряет: «ок», «стоп». Длинной фразе запас только вредит.
    let edge = vec![0.0; if samples.len() < 4 * EDGE { EDGE } else { 0 }];
    let samples = [&edge, samples, &edge].concat();
    // С английским вторым языком русские фразы превращаются в бессмыслицу.
    let words = tinyasr::Transcription::new(&models, &samples, &["ru"], 4).flatten();
    let mut text = String::new();
    for word in words {
        if !word.join && !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
    Ok(text)
}

fn ggml(id: Id, model: &Path, samples: &[f32]) -> transcribe_cpp::Result<String> {
    transcribe_cpp::disable_logging();
    let mut options = RunOptions::default();
    if id == Id::Whisper {
        // При английском окне язык речи Whisper определяет сам, русская подсказка бы мешала.
        if !english() {
            options.language = Some("ru".into());
            options.family = Some(RunExtension::Whisper(WhisperRunOptions {
                initial_prompt: Some(PROMPT.into()),
                ..Default::default()
            }));
        }
    }
    let result = Model::load(model)?.session()?.run(samples, &options);
    let transcript = match result {
        Ok(transcript) => transcript,
        // Модель зациклилась или упёрлась в предел: сказанное до этого не теряем.
        Err(
            Error::OutputTruncated {
                partial: Some(partial),
                ..
            }
            | Error::OutputRepetition {
                partial: Some(partial),
                ..
            },
        ) => *partial,
        Err(e) => return Err(e),
    };
    Ok(transcript.text.trim().to_string())
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::sound::{is_silent, read_wav, SAMPLE_RATE};

    #[test]
    fn helper_flag_never_leads_to_the_window() {
        let parse = |args: &[&str]| helper_args(args.iter().map(OsString::from));
        assert!(parse(&[]).is_none());
        assert!(parse(&["-psn_0_1"]).is_none());
        let good = parse(&["--recognize", "\"tiny\"", "/m"]).unwrap();
        assert_eq!(good, Ok((Id::Tiny, "/m".into())));
        for bad in [
            &["--recognize"][..],
            &["--recognize", "\"tiny\""],
            &["--recognize", "tiny", "/m"],
            &["--recognize", "\"other\"", "/m"],
            &["--recognize", "\"tiny\"", "/m", "/n"],
        ] {
            assert!(parse(bad).unwrap().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn noise_and_knocks_are_not_speech() {
        let mut seed = 1u32;
        let mut random = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as f32 / 32768. - 1.
        };
        let mut samples: Vec<f32> = (0..64_000).map(|_| random() * 0.004).collect();
        assert!(!is_silent(&samples));
        let none = |samples: &[f32]| {
            speech_parts(&speech_chunks(samples).unwrap(), samples.len()).is_empty()
        };
        assert!(none(&samples));
        for at in [8_000, 20_000, 33_000, 50_000] {
            for i in 0..2_000 {
                samples[at + i] += random() * 0.4 * (-(i as f32) / 400.).exp();
            }
        }
        assert!(none(&samples) && none(&samples[..100]));
    }

    /// `MADE_TEST_WHISPER=<модель> MADE_TEST_TINY=<модель> MADE_TEST_GIGAAM=<модель>
    /// MADE_TEST_WAV=<файл или несколько через двоеточие>
    /// cargo test --lib recognizes -- --ignored --nocapture`
    #[test]
    #[ignore = "нужны модели и записи"]
    fn recognizes_files() {
        let files = env::var("MADE_TEST_WAV").expect("MADE_TEST_WAV");
        for (id, name) in [
            (Id::Tiny, "MADE_TEST_TINY"),
            (Id::Whisper, "MADE_TEST_WHISPER"),
            (Id::Gigaam, "MADE_TEST_GIGAAM"),
        ] {
            let Ok(model) = env::var(name) else {
                continue;
            };
            for file in files.split(':') {
                let samples = read_wav(&fs::read(file).unwrap()).unwrap();
                let started = Instant::now();
                let text = if is_silent(&samples) {
                    String::new()
                } else {
                    transcribe(id, Path::new(&model), &samples).unwrap()
                };
                let name = Path::new(file).file_name().unwrap().to_string_lossy();
                let seconds = samples.len() as f32 / SAMPLE_RATE as f32;
                let took = started.elapsed();
                println!("{id:?} {name} ({seconds:.1} с) за {took:.1?}: «{text}»");
            }
        }
    }
}
