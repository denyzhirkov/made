//! Уведомления macOS через UserNotifications. Плагин Tauri 2.8 работает на
//! устаревшем NSUserNotification: уведомления теряются без ошибки.

use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_foundation::{NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
    UNNotificationSound, UNUserNotificationCenter,
};

/// Запрос из другой папки macOS отклоняет без вопроса и запоминает отказ за
/// идентификатором приложения навсегда, поэтому оттуда центр трогать нельзя.
fn installed() -> bool {
    let path = NSBundle::mainBundle().bundlePath().to_string();
    path.contains("/Applications/") && path.ends_with(".app")
}

pub fn request_permission() {
    if !installed() {
        return;
    }
    let done = RcBlock::new(|granted: Bool, error: *mut NSError| {
        if !granted.as_bool() {
            report("уведомления не разрешены", error);
        }
    });
    UNUserNotificationCenter::currentNotificationCenter()
        .requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &done,
        );
}

/// `id` сессии: новое уведомление заменяет прежнее от той же сессии.
pub fn show(id: &str, title: &str, body: &str) {
    if !installed() {
        eprintln!("уведомление: {title} | {body}");
        return;
    }
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));
    content.setSound(Some(&UNNotificationSound::defaultSound()));
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(id),
        &content,
        None,
    );
    let done = RcBlock::new(|error: *mut NSError| {
        if !error.is_null() {
            report("уведомление не показано", error);
        }
    });
    UNUserNotificationCenter::currentNotificationCenter()
        .addNotificationRequest_withCompletionHandler(&request, Some(&done));
}

fn report(what: &str, error: *mut NSError) {
    // SAFETY: система передаёт в обработчик либо null, либо живой NSError.
    let reason = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
    eprintln!("{what}: {}", reason.unwrap_or_default());
}
