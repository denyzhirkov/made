//! Звук записи: разбор файла и отсев тишины. Чистая логика.

use crate::strings::t;
use std::ops::Range;

use crate::error::Result;

pub const SAMPLE_RATE: u32 = 16_000;
/// 30 мс.
const FRAME: usize = SAMPLE_RATE as usize * 30 / 1000;
/// Примерно -66 дБ, тише даже слабого шума комнаты. Шум отличает от речи `speech_parts`.
const SILENCE: f32 = 0.0005;
/// Столько громких кусков набирает самое короткое слово.
const MIN_FRAMES: usize = 5;

/// Столько отсчётов в куске, для которого Silero VAD оценивает вероятность речи: 32 мс.
pub const VAD_CHUNK: usize = 512;
/// Пороги начала и конца речи, как у авторов Silero.
const SPEECH_STARTS: f32 = 0.5;
const SPEECH_ENDS: f32 = 0.35;
/// Короче 0,1 с слов не бывает.
const MIN_CHUNKS: usize = 3;
/// Запас вокруг речи, чтобы не обрезать тихие начала и концы слов.
const SPARE: usize = SAMPLE_RATE as usize / 2;
/// Паузы короче, вместе с запасом до 2 с, остаются как есть.
const PAUSE: usize = SAMPLE_RATE as usize;

/// Почти полная тишина: отвечаем сразу, не запуская распознавание.
pub fn is_silent(samples: &[f32]) -> bool {
    let loud = |frame: &&[f32]| loudness(frame) > SILENCE;
    samples.chunks_exact(FRAME).filter(loud).count() < MIN_FRAMES
}

/// Отрезки с речью вместе с запасом по вероятности речи в каждом куске.
/// `len` — длина записи в отсчётах.
pub fn speech_parts(chunks: &[f32], len: usize) -> Vec<Range<usize>> {
    let mut parts: Vec<Range<usize>> = Vec::new();
    let mut started = None;
    // Ноль в конце закрывает речь, на которой запись оборвалась.
    for (i, p) in chunks.iter().chain(&[0.]).enumerate() {
        match started {
            None if *p >= SPEECH_STARTS => started = Some(i),
            Some(first) if *p < SPEECH_ENDS => {
                started = None;
                if i - first < MIN_CHUNKS {
                    continue;
                }
                let start = (first * VAD_CHUNK).saturating_sub(SPARE);
                let end = (i * VAD_CHUNK + SPARE).min(len);
                match parts.last_mut() {
                    Some(last) if start <= last.end + PAUSE => last.end = end,
                    _ => parts.push(start..end),
                }
            }
            _ => {}
        }
    }
    parts
}

/// Среднеквадратичная громкость без постоянного смещения, от 0 до 1.
fn loudness(frame: &[f32]) -> f32 {
    let n = frame.len() as f32;
    let mean = frame.iter().sum::<f32>() / n;
    let power = frame.iter().map(|s| (s - mean).powi(2)).sum::<f32>();
    (power / n).sqrt()
}

/// Отсчёты из WAV 16 кГц, моно, 16 бит: другого рекордер не пишет.
pub fn read_wav(bytes: &[u8]) -> Result<Vec<f32>> {
    let damaged = t(
        "Запись повреждена, попробуй ещё раз",
        "The recording is damaged, try again",
    );
    let mut rest = match bytes {
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', rest @ ..] => rest,
        _ => return Err(damaged.into()),
    };
    // Перед звуком macOS кладёт служебный блок FLLR, поэтому заголовок не постоянный.
    while let [a, b, c, d, s0, s1, s2, s3, body @ ..] = rest {
        let size = u32::from_le_bytes([*s0, *s1, *s2, *s3]) as usize;
        if [*a, *b, *c, *d] == *b"data" {
            // Размер бывает не дописан, если запись оборвалась.
            let size = if size == 0 { body.len() } else { size };
            let data = &body[..size.min(body.len())];
            let sample = |b: &[u8]| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.;
            return Ok(data.chunks_exact(2).map(sample).collect());
        }
        rest = body.get(size + size % 2..).unwrap_or_default();
    }
    Err(damaged.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_near_silence_is_rejected_by_level() {
        let tone = |amplitude: f32| -> Vec<f32> {
            let wave = |i| (i as f32 * 0.1).sin() * amplitude;
            (0..16_000).map(wave).collect()
        };
        assert!(is_silent(&[]) && is_silent(&[0.; 48_000]));
        assert!(is_silent(&[0.01; 48_000]), "постоянное смещение");
        assert!(is_silent(&tone(0.0005)));
        assert!(!is_silent(&tone(0.002)));
    }

    #[test]
    fn long_pauses_are_cut_and_words_keep_a_margin() {
        let second = SAMPLE_RATE as usize;
        let chunks = |parts: &[(usize, f32)]| -> Vec<f32> {
            let repeat = |(n, p): &(usize, f32)| vec![*p; *n];
            parts.iter().flat_map(repeat).collect()
        };
        let parts = |list: &[(usize, f32)]| {
            let all = chunks(list);
            speech_parts(&all, all.len() * VAD_CHUNK)
        };
        assert!(parts(&[]).is_empty());
        assert!(
            parts(&[(50, 0.1), (2, 0.9), (50, 0.1)]).is_empty(),
            "щелчок"
        );
        // Минута тишины между фразами вырезается.
        let long = parts(&[(40, 0.1), (30, 0.9), (1875, 0.1), (30, 0.9)]);
        assert_eq!(long.len(), 2);
        assert_eq!(long[0], 40 * 512 - second / 2..70 * 512 + second / 2);
        assert_eq!(long[1], 1945 * 512 - second / 2..1975 * 512);
        // Секунда между словами остаётся, а неуверенный кусок речь не прерывает.
        let short = parts(&[(10, 0.9), (5, 0.4), (10, 0.9), (31, 0.1), (10, 0.9)]);
        assert_eq!(short.len(), 1);
        assert_eq!(short[0], 0..66 * 512);
    }

    #[test]
    fn wav_is_read_past_service_chunks_and_cut_headers() {
        let wav = |size: u32| {
            let mut out = b"RIFF\0\0\0\0WAVEfmt \x02\0\0\0\0\0FLLR\x03\0\0\0\0\0\0\0data".to_vec();
            out.extend(size.to_le_bytes());
            out.extend([1, 0, 0xff, 0xff, 7]);
            out
        };
        assert_eq!(read_wav(&wav(4)).unwrap(), [1. / 32768., -1. / 32768.]);
        assert_eq!(read_wav(&wav(0)).unwrap(), [1. / 32768., -1. / 32768.]);
        assert_eq!(
            read_wav(&wav(u32::MAX)).unwrap(),
            [1. / 32768., -1. / 32768.]
        );
        assert!(read_wav(b"RIFF\0\0\0\0WAVEfmt \xff\0\0\0").is_err());
        assert!(read_wav("не звук".as_bytes()).is_err());
    }
}
