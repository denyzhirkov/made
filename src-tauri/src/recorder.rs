//! Микрофон через AVFoundation. Рекордер сам отдаёт 16 кГц моно, пересчёт не нужен.

use crate::strings::t;
use std::{
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    panic::AssertUnwindSafe,
    path::Path,
    sync::mpsc,
    time::{Duration, Instant},
};

use block2::RcBlock;
use objc2::{
    exception,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Bool},
    AllocAnyThread,
};
use objc2_avf_audio::{
    AVAudioApplication, AVAudioApplicationRecordPermission as Permission, AVAudioRecorder,
    AVFormatIDKey, AVLinearPCMBitDepthKey, AVLinearPCMIsBigEndianKey, AVLinearPCMIsFloatKey,
    AVNumberOfChannelsKey, AVSampleRateKey,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};

use crate::{error::Result, sound::SAMPLE_RATE, voice::Tape};

/// kAudioFormatLinearPCM.
const LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
/// Bluetooth-микрофон включается до пары секунд, это ещё не пропажа.
const STALLED: Duration = Duration::from_secs(4);
/// Тише этого, в децибелах, индикатор стоит на нуле.
const FLOOR: f32 = -50.;

/// Доступ к микрофону. В первый раз ждёт ответа человека, пока `waiting` возвращает `true`.
pub fn allowed(waiting: &dyn Fn() -> bool) -> Result<bool> {
    if AnyClass::get(c"AVAudioApplication").is_none() {
        return Err(t(
            "Для голосового ввода нужна macOS 14 или новее",
            "Voice input needs macOS 14 or later",
        )
        .into());
    }
    // SAFETY: класс есть, методы без условий на поток.
    match unsafe { AVAudioApplication::sharedInstance().recordPermission() } {
        Permission::Granted => return Ok(true),
        Permission::Denied => return Ok(false),
        _ => {}
    }
    let (tx, rx) = mpsc::channel();
    let answered = RcBlock::new(move |granted: Bool| {
        let _ = tx.send(granted.as_bool());
    });
    // SAFETY: система копирует блок, а канал можно использовать из любого потока.
    unsafe { AVAudioApplication::requestRecordPermissionWithCompletionHandler(&answered) };
    while waiting() {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(granted) => return Ok(granted),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    Ok(false)
}

pub struct Recorder {
    recorder: Retained<AVAudioRecorder>,
    /// Докуда дошла запись и когда это заметили.
    progress: (f64, Instant),
}

impl Recorder {
    pub fn start(path: &Path) -> Result<Self> {
        // Исключение Objective-C, не пойманное здесь, завершило бы приложение.
        let recorder = exception::catch(AssertUnwindSafe(|| start(path)))
            .unwrap_or_else(|e| Err(format!("{e:?}").into()))
            .map_err(|e| {
                eprintln!("запись не началась: {}", e.message);
                t(
                    "Микрофон не включился. Проверь, что он подключён",
                    "The microphone didn't turn on. Check that it's connected",
                )
            })?;
        Ok(Self {
            recorder,
            progress: (0., Instant::now()),
        })
    }
}

impl Tape for Recorder {
    fn alive(&mut self) -> bool {
        // SAFETY: рекордер запущен, обращения к нему идут по одному.
        let (recording, time) =
            unsafe { (self.recorder.isRecording(), self.recorder.currentTime()) };
        if time != self.progress.0 {
            self.progress = (time, Instant::now());
        }
        recording && self.progress.1.elapsed() < STALLED
    }

    fn level(&self) -> f32 {
        // SAFETY: замер громкости включён при запуске, канал один.
        level(unsafe {
            self.recorder.updateMeters();
            self.recorder.averagePowerForChannel(0)
        })
    }

    fn stop(&self) {
        // SAFETY: повторная остановка безвредна.
        unsafe { self.recorder.stop() }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop();
    }
}

fn start(path: &Path) -> Result<Retained<AVAudioRecorder>> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let number = |n: u32| NSNumber::new_u32(n);
    // SAFETY: константы и методы AVFAudio, значения того типа, который описан для ключей.
    unsafe {
        let settings = [
            (AVFormatIDKey, number(LINEAR_PCM)),
            (AVSampleRateKey, number(SAMPLE_RATE)),
            (AVNumberOfChannelsKey, number(1)),
            (AVLinearPCMBitDepthKey, number(16)),
            (AVLinearPCMIsFloatKey, NSNumber::new_bool(false)),
            (AVLinearPCMIsBigEndianKey, NSNumber::new_bool(false)),
        ];
        let keys: Vec<&NSString> = settings.iter().filter_map(|(key, _)| *key).collect();
        let values: Vec<&AnyObject> = settings.iter().map(|(_, v)| v.as_ref()).collect();
        let settings = NSDictionary::from_slices(&keys, &values);
        let recorder =
            AVAudioRecorder::initWithURL_settings_error(AVAudioRecorder::alloc(), &url, &settings)
                .map_err(|e| e.localizedDescription())?;
        recorder.setMeteringEnabled(true);
        if !recorder.prepareToRecord() {
            return Err("prepareToRecord".into());
        }
        // Файл создаёт система с обычными правами.
        fs::set_permissions(path, Permissions::from_mode(0o600))?;
        if !recorder.record() {
            return Err("record".into());
        }
        Ok(recorder)
    }
}

fn level(decibels: f32) -> f32 {
    (1. - decibels / FLOOR).clamp(0., 1.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_maps_decibels_to_unit_range() {
        assert_eq!(level(-160.), 0.);
        assert_eq!(level(f32::NEG_INFINITY), 0.);
        assert_eq!(level(-25.), 0.5);
        assert_eq!(level(3.), 1.);
    }
}
