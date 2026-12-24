//! Окно: капсула под строкой меню и панель, которая из неё раскрывается.
//!
//! Webview всегда размером с панель и прикреплён к верхней середине окна, а окно
//! открывает от него столько, сколько нужно. Поэтому при раскрытии страница не
//! перевёрстывается и кадр не растягивается.
//!
//! Третий размер: капсула и карточка с вопросом. Карточка выливается вниз, а у нижнего
//! края экрана вверх, для этого у страницы над капсулой есть запас `HEAD`.

use std::{
    cell::{Cell, RefCell},
    ptr::NonNull,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

use block2::RcBlock;
use objc2::{
    class, define_class, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject, MessageReceiver, NSObject},
    sel, AllocAnyThread, DefinedClass,
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSNumber, NSPoint, NSRect, NSSize, NSString,
};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

use crate::error::Result;

const LABEL: &str = "main";
/// Событие для страницы: `true` — раскрыть панель, `false` — свернуть.
const PANEL_EVENT: &str = "panel";
/// Событие для страницы: где курсор над капсулой или карточкой, в точках от верхней
/// середины капсулы, `null` — ушёл.
const HOVER_EVENT: &str = "hover";
/// Событие для страницы: капсула теперь в другом месте, карточке нужно место заново.
const MOVED_EVENT: &str = "moved";

const CAPSULE: NSSize = NSSize::new(438., 52.);
const PANEL: NSSize = NSSize::new(1040., 700.);
const CAPSULE_RADIUS: f64 = 26.;
const PANEL_RADIUS: f64 = 34.;
const EDGE_WIDTH: f64 = 0.5;
/// Отступ от строки меню и краёв экрана.
const GAP: f64 = 8.;
/// Просвет между капсулой и карточкой, `--gap` в styles.css.
const SPILL_GAP: f64 = 12.;
/// Запас страницы над капсулой, `--head` в styles.css.
const HEAD: f64 = 340.;
/// NSViewWidthSizable | NSViewHeightSizable.
const SIZABLE: usize = 2 | 16;
/// NSGlassEffectViewStyleClear.
const GLASS_CLEAR: isize = 1;
/// NSWindowBelow.
const BELOW: isize = -1;
const MORPH_SECONDS: f64 = 0.5;
/// Стекло проступает к концу течения и гаснет в начале обратного, см. src/pour.ts.
const GLASS_IN_SECONDS: f64 = 0.6;
const GLASS_OUT_SECONDS: f64 = 0.15;
/// Окно сжимается, когда страница уже втянула карточку.
const SPILL_CLOSE: Duration = Duration::from_millis(480);
/// Как часто проверять, ушёл ли курсор с прозрачного места: событий мыши там нет.
const PASS_POLL: Duration = Duration::from_millis(16);
/// Как часто проверять, отпустили ли капсулу: её перетаскивание приложению не сообщают.
const DROP_POLL: Duration = Duration::from_millis(50);
/// Активным приложение иногда становится уже после отпускания, поэтому проверяем не раз.
const DROP_CHECKS: u8 = 14;

// Значения из заголовков AppKit.
const FLEXIBLE_LEFT_RIGHT_BOTTOM: usize = 1 | 4 | 8;
const CAN_JOIN_ALL_SPACES: usize = 1 << 0;
const STATIONARY: usize = 1 << 4;
const FULL_SCREEN_AUXILIARY: usize = 1 << 8;

/// NSTrackingMouseEnteredAndExited | MouseMoved | ActiveAlways | InVisibleRect.
const TRACK_ALWAYS: usize = 0x01 | 0x02 | 0x80 | 0x200;

define_class!(
    /// Следит за курсором над капсулой. WebKit сам делает это только в активном окне,
    /// а капсула почти всегда висит над чужим.
    #[unsafe(super(NSObject))]
    #[name = "MadeHover"]
    #[ivars = AppHandle]
    struct Hover;

    impl Hover {
        #[unsafe(method(mouseEntered:))]
        fn entered(&self, _event: &AnyObject) {
            point(self.ivars());
        }
        #[unsafe(method(mouseMoved:))]
        fn moved(&self, _event: &AnyObject) {
            point(self.ivars());
        }
        #[unsafe(method(mouseExited:))]
        fn exited(&self, _event: &AnyObject) {
            report(self.ivars(), None);
        }
    }
);

/// Курсор над прозрачным местом, окно его не замечает.
static PASSING: AtomicBool = AtomicBool::new(false);

/// Сообщает странице, где курсор. Прозрачное место отдаёт мышь окнам под ним.
fn point(app: &AppHandle) {
    let window = app.get_webview_window(LABEL);
    let Some(Ok(ns)) = window.as_ref().map(ns_window) else {
        return;
    };
    if !on_capsule(app) {
        return pass_mouse(app, ns, false);
    }
    // SAFETY: главный поток, `mouseLocation` — метод класса без аргументов.
    let (at, frame): (NSPoint, NSRect) = unsafe {
        (
            msg_send![class!(NSEvent), mouseLocation],
            msg_send![ns, frame],
        )
    };
    let spill = SPILL.get();
    let capsule = capsule_part(frame, spill);
    let card = spill
        .filter(|s| !s.closing)
        .map(|s| card_part(capsule, s.height, s.up));
    let touches = is_inside(capsule, at) || card.is_some_and(|card| is_inside(card, at));
    let inside = at.x >= frame.origin.x
        && at.x <= frame.origin.x + frame.size.width
        && at.y >= frame.origin.y
        && at.y <= top(frame);
    pass_mouse(app, ns, inside && !touches);
    let middle = top_center(capsule);
    let place = touches.then_some((at.x - middle.x, middle.y - at.y));
    report(app, place);
}

/// Над просветом курсор проверяют и когда он стоит, странице об этом знать незачем.
fn report(app: &AppHandle, place: Option<(f64, f64)>) {
    if HOVERED.replace(place) != place {
        let _ = app.emit_to(LABEL, HOVER_EVENT, place);
    }
}

fn pass_mouse(app: &AppHandle, ns: &AnyObject, pass: bool) {
    if PASSING.swap(pass, Ordering::Relaxed) == pass {
        return;
    }
    // SAFETY: главный поток.
    unsafe {
        let _: () = msg_send![ns, setIgnoresMouseEvents: pass];
    }
    if !pass {
        return;
    }
    let app = app.clone();
    thread::spawn(move || {
        while PASSING.load(Ordering::Relaxed) {
            thread::sleep(PASS_POLL);
            let next = app.clone();
            let _ = app.run_on_main_thread(move || {
                if PASSING.load(Ordering::Relaxed) {
                    point(&next);
                }
            });
        }
    });
}

/// Область держит владельца слабо, поэтому он живёт в `HOVER`.
unsafe fn track_hover(ns: &AnyObject, app: &AppHandle) {
    let hover = Hover::alloc().set_ivars(app.clone());
    let hover: Retained<Hover> = msg_send![super(hover), init];
    let content: &AnyObject = msg_send![ns, contentView];
    let area: *mut AnyObject = msg_send![class!(NSTrackingArea), alloc];
    let area: Retained<AnyObject> = Retained::from_raw(msg_send![
        area,
        initWithRect: NSRect::ZERO,
        options: TRACK_ALWAYS,
        owner: &*hover,
        userInfo: None::<&AnyObject>,
    ])
    .expect("NSTrackingArea создаётся всегда");
    let _: () = msg_send![content, addTrackingArea: &*area];
    HOVER.set(Some(hover));
}

thread_local! {
    static HOVER: RefCell<Option<Retained<Hover>>> = const { RefCell::new(None) };
    /// Плотный материал. Пусто, если под ним нет стекла и прятать его нельзя.
    static MATERIAL: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    /// Стекло капсулы и стекло карточки. Пусто до macOS 26, там всё окно из одного материала.
    static GLASS: RefCell<Option<[Retained<AnyObject>; 2]>> = const { RefCell::new(None) };
    /// Карточка под капсулой. Пусто, если её нет.
    static SPILL: Cell<Option<Spill>> = const { Cell::new(None) };
    /// Что странице уже сказали о курсоре.
    static HOVERED: Cell<Option<(f64, f64)>> = const { Cell::new(None) };
    /// Номер последнего закрытия карточки: прежнее могло быть отменено новой.
    static CLOSING: Cell<u32> = const { Cell::new(0) };
    /// Приложение, из которого человек пришёл: туда вернётся фокус, когда панель свернут.
    static PREVIOUS_APP: RefCell<Option<Retained<AnyObject>>> = const { RefCell::new(None) };
    /// Верхняя середина капсулы. Панель у края экрана сдвигается, а капсула возвращается сюда.
    static CAPSULE_AT: Cell<Option<NSPoint>> = const { Cell::new(None) };
    /// Куда поставили раскрытую панель. Стоит в другом месте — значит, её унесли.
    static PANEL_AT: Cell<Option<NSRect>> = const { Cell::new(None) };
    /// Номер последнего перетаскивания капсулы и что с ним сейчас.
    static DRAG: Cell<(u32, Drag)> = const { Cell::new((0, Drag::Over)) };
}

#[derive(Clone, Copy, Debug)]
struct Spill {
    /// Высота карточки вместе с просветом.
    height: f64,
    up: bool,
    closing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    Held,
    /// Отпустили, macOS ещё может сделать MADE активным.
    Dropped,
    Over,
}

impl Drag {
    fn next(self, pressed: bool, on_capsule: bool) -> Self {
        match self {
            Self::Held if pressed => Self::Held,
            // Новое нажатие уже не про перетаскивание: дальше фокус решает оно.
            Self::Held | Self::Dropped if on_capsule && !pressed => Self::Dropped,
            _ => Self::Over,
        }
    }
}

pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    let Some(window) = app.get_webview_window(LABEL) else {
        return Ok(());
    };
    window.set_title(&app.package_info().name)?;
    let ns = ns_window(&window)?;
    // SAFETY: `setup` работает в главном потоке, объекты живы, типы аргументов
    // совпадают с объявлениями AppKit.
    unsafe {
        let behavior = CAN_JOIN_ALL_SPACES | STATIONARY | FULL_SCREEN_AUXILIARY;
        let _: () = msg_send![ns, setCollectionBehavior: behavior];
        let content: &AnyObject = msg_send![ns, contentView];
        let _: () = msg_send![content, setWantsLayer: true];
        // Страница выше окна на `HEAD`. Без этого WebKit считает лишнее местом под заголовком
        // и сдвигает содержимое вниз, за край капсулы.
        let _: () = msg_send![ns, setTitlebarAppearsTransparent: true];
        let layer: &AnyObject = msg_send![content, layer];
        let _: () = msg_send![layer, setMasksToBounds: true];
        let _: () = msg_send![layer, setBorderWidth: EDGE_WIDTH];
        let edge: &AnyObject = msg_send![class!(NSColor), colorWithWhite: 1f64, alpha: 0.2f64];
        let edge: *const AnyObject = msg_send![edge, CGColor];
        let _: () = msg_send![layer, setValue: edge, forKey: &*NSString::from_str("borderColor")];
    }
    // SAFETY: главный поток.
    unsafe {
        add_glass(ns);
        track_hover(ns, app);
    }
    resize(ns, false, false);
    observe(app);
    // SAFETY: то же. Показываем без захвата фокуса.
    unsafe {
        let _: () = msg_send![ns, orderFrontRegardless];
    }
    Ok(())
}

/// Не `(async)`: AppKit работает только в главном потоке.
#[tauri::command]
pub fn set_panel(window: WebviewWindow, open: bool) -> Result<()> {
    resize(ns_window(&window)?, open, true);
    if open {
        DRAG.set((DRAG.get().0, Drag::Over));
        // После ⌘H окна нет на экране, и `set_focus` молча ничего не делает: ⌃⌥Пробел записывал бы вслепую.
        // SAFETY: главный поток.
        unsafe {
            let ns_app: &AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let nobody: *const AnyObject = std::ptr::null();
            let _: () = msg_send![ns_app, unhide: nobody];
            let _: () = msg_send![ns_window(&window)?, makeKeyAndOrderFront: nobody];
        }
        window.set_focus()?;
    } else {
        return_focus();
    }
    Ok(())
}

/// Открывает под карточку место высотой `height`, ноль его убирает. Возвращает, выливается ли
/// она вверх, и `None`, если целиком она не видна: тогда окно остаётся капсулой.
#[tauri::command]
pub fn set_spill(window: WebviewWindow, height: f64) -> Result<Option<bool>> {
    let ns = ns_window(&window)?;
    // SAFETY: главный поток.
    let now: NSRect = unsafe { msg_send![ns, frame] };
    if PANEL_AT.get().is_some() || !on_capsule(window.app_handle()) {
        return Ok(None);
    }
    if height <= 0. {
        close_spill(window.app_handle());
        return Ok(None);
    }
    let height = height.ceil() + SPILL_GAP;
    let capsule = capsule_part(now, SPILL.get());
    let Some(up) = visible_frame(ns).and_then(|visible| spill_side(capsule, height, visible))
    else {
        unspill(ns);
        return Ok(None);
    };
    let spill = Spill {
        height,
        up,
        closing: false,
    };
    let shown = SPILL.replace(Some(spill)).is_some_and(|was| !was.closing);
    let card = card_part(capsule, height, up);
    let bottom = capsule.origin.y.min(card.origin.y);
    let frame = NSRect::new(
        NSPoint::new(capsule.origin.x, bottom),
        NSSize::new(CAPSULE.width, CAPSULE.height + height),
    );
    // SAFETY: главный поток.
    unsafe {
        let _: () = msg_send![ns, setFrame: frame, display: true];
        split_glass(ns, frame, capsule, card);
        if !shown {
            fade_card_glass(ns, 1., GLASS_IN_SECONDS);
        }
    }
    point(window.app_handle());
    Ok(Some(up))
}

/// `true` — забрать клавиатуру для своего ответа, `false` — вернуть приложению, где человек работал.
#[tauri::command]
pub fn set_keyboard(window: WebviewWindow, on: bool) -> Result<()> {
    let id = DRAG.get().0.wrapping_add(1);
    if on {
        DRAG.set((id, Drag::Over));
        window.set_focus()?;
    } else {
        DRAG.set((id, Drag::Dropped));
        return_focus();
        after_drop(window.app_handle().clone(), id, DROP_CHECKS);
    }
    Ok(())
}

/// Сворачивает окно без участия страницы. Только из главного потока.
pub fn shrink(app: &AppHandle) {
    let window = app.get_webview_window(LABEL);
    if let Some(Ok(ns)) = window.as_ref().map(ns_window) {
        resize(ns, false, true);
    }
}

/// Просит страницу раскрыть или свернуть панель: только она знает, что сейчас открыто.
pub fn request(app: &AppHandle, open: bool) {
    let _ = app.emit_to(LABEL, PANEL_EVENT, open);
}

fn ns_window(window: &WebviewWindow) -> tauri::Result<&AnyObject> {
    // SAFETY: Tauri отдаёт указатель на NSWindow, который живёт, пока живо окно.
    Ok(unsafe { &*window.ns_window()?.cast::<AnyObject>() })
}

fn close_spill(app: &AppHandle) {
    let Some(spill) = SPILL.get().filter(|spill| !spill.closing) else {
        return;
    };
    SPILL.set(Some(Spill {
        closing: true,
        ..spill
    }));
    point(app);
    if let Some(Ok(ns)) = app.get_webview_window(LABEL).as_ref().map(ns_window) {
        // SAFETY: главный поток.
        unsafe { fade_card_glass(ns, 0., GLASS_OUT_SECONDS) };
    }
    let id = CLOSING.get().wrapping_add(1);
    CLOSING.set(id);
    let app = app.clone();
    thread::spawn(move || {
        thread::sleep(SPILL_CLOSE);
        let next = app.clone();
        let _ = app.run_on_main_thread(move || {
            let same = CLOSING.get() == id && SPILL.get().is_some_and(|spill| spill.closing);
            if let (true, Some(Ok(ns))) =
                (same, next.get_webview_window(LABEL).as_ref().map(ns_window))
            {
                unspill(ns);
            }
        });
    });
}

/// Окно снова только капсула, на том же месте и сразу.
fn unspill(ns: &AnyObject) {
    let Some(spill) = SPILL.take() else { return };
    // SAFETY: главный поток, типы аргументов совпадают с AppKit.
    unsafe {
        let now: NSRect = msg_send![ns, frame];
        let _: () = msg_send![ns, setFrame: capsule_part(now, Some(spill)), display: true];
        join_glass(ns);
        let _: () = msg_send![ns, invalidateShadow];
    }
}

fn resize(ns: &AnyObject, open: bool, animate: bool) {
    unspill(ns);
    let radius = if open { PANEL_RADIUS } else { CAPSULE_RADIUS };
    // SAFETY: только из главного потока, типы аргументов совпадают с AppKit.
    unsafe {
        let Some(visible) = visible_frame(ns) else {
            return;
        };
        let now: NSRect = msg_send![ns, frame];
        let panel = panel_size(visible);
        let size = if open { panel } else { CAPSULE };
        let here = top_center(now);
        let anchor = if !animate {
            None
        } else {
            let capsule = capsule_at(now, PANEL_AT.get(), CAPSULE_AT.get());
            CAPSULE_AT.set(Some(capsule));
            Some(if open { here } else { capsule })
        };
        let frame = place(anchor, size, visible);
        PANEL_AT.set(open.then_some(frame));
        pin_webview(ns, panel);

        let content: &AnyObject = msg_send![ns, contentView];
        let layer: &AnyObject = msg_send![content, layer];
        let workspace: &AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        let reduce: bool = msg_send![workspace, accessibilityDisplayShouldReduceMotion];
        if !animate || reduce {
            let _: () = msg_send![layer, setCornerRadius: radius];
            set_material(open, false);
            let _: () = msg_send![ns, setFrame: frame, display: true];
            let _: () = msg_send![ns, invalidateShadow];
            return;
        }

        let context = class!(NSAnimationContext);
        let _: () = msg_send![context, beginGrouping];
        let group: &AnyObject = msg_send![context, currentContext];
        let _: () = msg_send![group, setDuration: MORPH_SECONDS];
        // У этого селектора безымянные аргументы, `msg_send!` такие не принимает.
        let curve: *const AnyObject = class!(CAMediaTimingFunction).send_message(
            sel!(functionWithControlPoints::::),
            (0.22f32, 1f32, 0.32f32, 1f32),
        );
        let _: () = msg_send![group, setTimingFunction: curve];
        let shaped: Retained<AnyObject> = msg_send![ns, self];
        // Тень считается по форме окна, поэтому после смены размера её обновляем.
        let done = RcBlock::new(move || {
            let _: () = msg_send![&*shaped, invalidateShadow];
        });
        let _: () = msg_send![group, setCompletionHandler: &*done];
        // Скругление отдельной анимацией: неявная двигала бы и содержимое, отдельно от окна.
        let was: f64 = msg_send![layer, cornerRadius];
        let path = NSString::from_str("cornerRadius");
        let round: &AnyObject = msg_send![class!(CABasicAnimation), animationWithKeyPath: &*path];
        let _: () = msg_send![round, setFromValue: &*NSNumber::new_f64(was)];
        let _: () = msg_send![round, setDuration: MORPH_SECONDS];
        let _: () = msg_send![round, setTimingFunction: curve];
        let _: () = msg_send![layer, setCornerRadius: radius];
        let _: () = msg_send![layer, addAnimation: round, forKey: &*path];
        set_material(open, true);
        let animator: &AnyObject = msg_send![ns, animator];
        let _: () = msg_send![animator, setFrame: frame, display: true];
        let _: () = msg_send![context, endGrouping];
    }
}

/// Под страницей два слоя: жидкое стекло и поверх него плотный материал Tauri.
/// Капсуле нужно только стекло, а панели с мелким текстом нужен плотный материал.
/// До macOS 26 такого стекла нет, там у капсулы остаётся материал.
unsafe fn add_glass(ns: &AnyObject) {
    let Some(glass) = AnyClass::get(c"NSGlassEffectView") else {
        return;
    };
    let content: &AnyObject = msg_send![ns, contentView];
    let views: &AnyObject = msg_send![content, subviews];
    let count: usize = msg_send![views, count];
    let material = (0..count).find_map(|at| {
        let view: Retained<AnyObject> = msg_send![views, objectAtIndex: at];
        let found: bool = msg_send![&*view, isKindOfClass: class!(NSVisualEffectView)];
        found.then_some(view)
    });
    let Some(material) = material else { return };
    let bounds: NSRect = msg_send![content, bounds];
    let glass: Retained<AnyObject> = msg_send![glass, new];
    let _: () = msg_send![&*glass, setFrame: bounds];
    let _: () = msg_send![&*glass, setAutoresizingMask: SIZABLE];
    let _: () = msg_send![&*glass, setStyle: GLASS_CLEAR];
    let _: () = msg_send![&*glass, setCornerRadius: CAPSULE_RADIUS];
    let _: () = msg_send![
        content, addSubview: &*glass, positioned: BELOW, relativeTo: &*material
    ];
    let card: Retained<AnyObject> = msg_send![class!(NSGlassEffectView), new];
    let _: () = msg_send![&*card, setStyle: GLASS_CLEAR];
    let _: () = msg_send![&*card, setCornerRadius: CAPSULE_RADIUS];
    let _: () = msg_send![&*card, setAlphaValue: 0f64];
    let _: () = msg_send![&*card, setHidden: true];
    let _: () = msg_send![
        content, addSubview: &*card, positioned: BELOW, relativeTo: &*material
    ];
    GLASS.set(Some([glass, card]));
    MATERIAL.set(Some(material));
}

/// Стекло только под капсулой и под карточкой. Край обеим рисует страница: у слоя он один на всё окно.
unsafe fn split_glass(ns: &AnyObject, window: NSRect, capsule: NSRect, card: NSRect) {
    GLASS.with_borrow(|glass| {
        let Some(glass) = glass else { return };
        let content: &AnyObject = msg_send![ns, contentView];
        let flipped: bool = msg_send![content, isFlipped];
        for (view, part) in glass.iter().zip([capsule, card]) {
            let y = if flipped {
                top(window) - top(part)
            } else {
                part.origin.y - window.origin.y
            };
            let origin = NSPoint::new(part.origin.x - window.origin.x, y);
            let _: () = msg_send![&**view, setAutoresizingMask: 0usize];
            let _: () = msg_send![&**view, setFrame: NSRect::new(origin, part.size)];
        }
        let _: () = msg_send![&*glass[1], setHidden: false];
        let layer: &AnyObject = msg_send![content, layer];
        let _: () = msg_send![layer, setCornerRadius: 0f64];
        let _: () = msg_send![layer, setBorderWidth: 0f64];
    });
}

unsafe fn join_glass(ns: &AnyObject) {
    GLASS.with_borrow(|glass| {
        let Some([capsule, card]) = glass else { return };
        let content: &AnyObject = msg_send![ns, contentView];
        let bounds: NSRect = msg_send![content, bounds];
        let _: () = msg_send![&**capsule, setFrame: bounds];
        let _: () = msg_send![&**capsule, setAutoresizingMask: SIZABLE];
        let _: () = msg_send![&**card, setAlphaValue: 0f64];
        let _: () = msg_send![&**card, setHidden: true];
        let layer: &AnyObject = msg_send![content, layer];
        let _: () = msg_send![layer, setCornerRadius: CAPSULE_RADIUS];
        let _: () = msg_send![layer, setBorderWidth: EDGE_WIDTH];
    });
}

unsafe fn fade_card_glass(ns: &AnyObject, alpha: f64, seconds: f64) {
    let context = class!(NSAnimationContext);
    let _: () = msg_send![context, beginGrouping];
    let group: &AnyObject = msg_send![context, currentContext];
    let _: () = msg_send![group, setDuration: seconds];
    // Сначала почти незаметно: пока карточка течёт, стекло её обогнало бы.
    let curve: *const AnyObject = class!(CAMediaTimingFunction).send_message(
        sel!(functionWithControlPoints::::),
        (0.8f32, 0f32, 0.9f32, 0.6f32),
    );
    let _: () = msg_send![group, setTimingFunction: curve];
    let shaped: Retained<AnyObject> = msg_send![ns, self];
    let done = RcBlock::new(move || {
        let _: () = msg_send![&*shaped, invalidateShadow];
    });
    let _: () = msg_send![group, setCompletionHandler: &*done];
    GLASS.with_borrow(|glass| {
        if let Some([_, card]) = glass {
            let animator: &AnyObject = msg_send![&**card, animator];
            let _: () = msg_send![animator, setAlphaValue: alpha];
        }
    });
    let _: () = msg_send![context, endGrouping];
}

unsafe fn set_material(shown: bool, animate: bool) {
    MATERIAL.with_borrow(|material| {
        let Some(material) = material else { return };
        let alpha = if shown { 1f64 } else { 0. };
        if animate {
            let animator: &AnyObject = msg_send![&**material, animator];
            let _: () = msg_send![animator, setAlphaValue: alpha];
        } else {
            let _: () = msg_send![&**material, setAlphaValue: alpha];
        }
    });
}

fn visible_frame(ns: &AnyObject) -> Option<NSRect> {
    // SAFETY: только из главного потока.
    unsafe {
        let screen: Option<&AnyObject> = msg_send![ns, screen];
        let main: Option<&AnyObject> = msg_send![class!(NSScreen), mainScreen];
        let screen = screen.or(main)?;
        Some(msg_send![screen, visibleFrame])
    }
}

/// Webview не меняет размер вместе с окном: он висит на верхней середине капсулы или панели.
unsafe fn pin_webview(ns: &AnyObject, panel: NSSize) {
    let size = NSSize::new(panel.width, panel.height + HEAD);
    let above = HEAD - SPILL.get().map_or(0., |s| if s.up { s.height } else { 0. });
    let content: &AnyObject = msg_send![ns, contentView];
    let bounds: NSRect = msg_send![content, bounds];
    let views: &AnyObject = msg_send![content, subviews];
    let count: usize = msg_send![views, count];
    for at in 0..count {
        let view: &AnyObject = msg_send![views, objectAtIndex: at];
        let web: bool = msg_send![view, isKindOfClass: class!(WKWebView)];
        if !web {
            continue;
        }
        let _: () = msg_send![view, setAutoresizingMask: FLEXIBLE_LEFT_RIGHT_BOTTOM];
        let flipped: bool = msg_send![content, isFlipped];
        let y = if flipped {
            -above
        } else {
            bounds.size.height - size.height + above
        };
        let origin = NSPoint::new((bounds.size.width - size.width) / 2., y);
        let _: () = msg_send![view, setFrame: NSRect::new(origin, size)];
    }
}

fn return_focus() {
    PREVIOUS_APP.with_borrow(|previous| {
        // SAFETY: главный поток, `previous` — NSRunningApplication.
        unsafe {
            let app: &AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let active: bool = msg_send![app, isActive];
            if let (true, Some(previous)) = (active, previous) {
                let _: bool = msg_send![&**previous, activateWithOptions: 0usize];
            }
        }
    });
}

fn observe(app: &AppHandle) {
    let own = std::process::id() as i32;
    let remember = RcBlock::new(move |note: NonNull<NSNotification>| {
        // SAFETY: система передаёт живое уведомление, в нём NSRunningApplication.
        unsafe {
            let info: Option<&AnyObject> = msg_send![note.as_ref(), userInfo];
            let key = NSString::from_str("NSWorkspaceApplicationKey");
            let front: Option<Retained<AnyObject>> =
                info.and_then(|info| msg_send![info, objectForKey: &*key]);
            let Some(front) = front else { return };
            let pid: i32 = msg_send![&*front, processIdentifier];
            if pid != own {
                PREVIOUS_APP.set(Some(front));
            }
        }
    });
    let handle = app.clone();
    let rearrange = RcBlock::new(move |_: NonNull<NSNotification>| {
        if let Some(Ok(ns)) = handle.get_webview_window(LABEL).as_ref().map(ns_window) {
            resize(ns, !on_capsule(&handle), true);
            let handle = handle.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_secs_f64(MORPH_SECONDS));
                let _ = handle.emit_to(LABEL, MOVED_EVENT, ());
            });
        }
    });
    // Маска не возвращает webview на середину, если в раскрытом окне полей по бокам не было.
    let handle = app.clone();
    let recenter = RcBlock::new(move |_: NonNull<NSNotification>| {
        if let Some(Ok(ns)) = handle.get_webview_window(LABEL).as_ref().map(ns_window) {
            if let Some(visible) = visible_frame(ns) {
                // SAFETY: главный поток.
                unsafe { pin_webview(ns, panel_size(visible)) };
            }
        }
    });
    let handle = app.clone();
    let moved = RcBlock::new(move |_: NonNull<NSNotification>| {
        let (last, drag) = DRAG.get();
        if drag != Drag::Held && is_pressed() && on_capsule(&handle) {
            let id = last.wrapping_add(1);
            DRAG.set((id, Drag::Held));
            after_drop(handle.clone(), id, DROP_CHECKS);
        }
    });
    // ⌘H прячет окно вместе с признаком записи. Свёрнутая панель её отменяет.
    let handle = app.clone();
    let hidden = RcBlock::new(move |_: NonNull<NSNotification>| request(&handle, false));
    // SAFETY: наблюдатели живут до конца работы приложения, блоки вызываются в главном потоке.
    unsafe {
        let workspace: &AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        let front: Option<Retained<AnyObject>> = msg_send![workspace, frontmostApplication];
        PREVIOUS_APP.set(front.filter(|front| {
            let pid: i32 = msg_send![&**front, processIdentifier];
            pid != own
        }));
        let center: &NSNotificationCenter = msg_send![workspace, notificationCenter];
        center.addObserverForName_object_queue_usingBlock(
            Some(&NSString::from_str(
                "NSWorkspaceDidActivateApplicationNotification",
            )),
            None,
            None,
            &remember,
        );
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(&NSString::from_str(
                "NSApplicationDidChangeScreenParametersNotification",
            )),
            None,
            None,
            &rearrange,
        );
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(&NSString::from_str("NSApplicationDidHideNotification")),
            None,
            None,
            &hidden,
        );
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(&NSString::from_str("NSWindowDidResizeNotification")),
            None,
            None,
            &recenter,
        );
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(&NSString::from_str("NSWindowDidMoveNotification")),
            None,
            None,
            &moved,
        );
    }
}

/// Нажатие делает MADE активным. Капсулу только подвинули, поэтому фокус возвращаем.
fn after_drop(app: AppHandle, id: u32, checks: u8) {
    thread::spawn(move || {
        thread::sleep(DROP_POLL);
        let next = app.clone();
        let _ = app.run_on_main_thread(move || {
            let (last, drag) = DRAG.get();
            if last != id {
                return;
            }
            let held = drag == Drag::Held;
            let drag = drag.next(is_pressed(), on_capsule(&next));
            if held && drag == Drag::Dropped {
                let _ = next.emit_to(LABEL, MOVED_EVENT, ());
            }
            let checks = match drag {
                Drag::Held => checks,
                Drag::Dropped if checks > 0 => {
                    return_focus();
                    checks - 1
                }
                _ => return DRAG.set((id, Drag::Over)),
            };
            DRAG.set((id, drag));
            after_drop(next, id, checks);
        });
    });
}

fn is_pressed() -> bool {
    // SAFETY: метод класса без аргументов.
    let buttons: usize = unsafe { msg_send![class!(NSEvent), pressedMouseButtons] };
    buttons & 1 != 0
}

fn on_capsule(app: &AppHandle) -> bool {
    let window = app.get_webview_window(LABEL);
    let Some(Ok(ns)) = window.as_ref().map(ns_window) else {
        return false;
    };
    // SAFETY: главный поток.
    SPILL.get().is_some() || is_capsule(unsafe { msg_send![ns, frame] })
}

/// Где в окне капсула: карточка бывает под ней и над ней.
fn capsule_part(window: NSRect, spill: Option<Spill>) -> NSRect {
    match spill {
        Some(spill) => {
            let y = if spill.up {
                window.origin.y
            } else {
                top(window) - CAPSULE.height
            };
            NSRect::new(NSPoint::new(window.origin.x, y), CAPSULE)
        }
        None => window,
    }
}

fn card_part(capsule: NSRect, height: f64, up: bool) -> NSRect {
    let y = if up {
        top(capsule) + SPILL_GAP
    } else {
        capsule.origin.y - height
    };
    NSRect::new(
        NSPoint::new(capsule.origin.x, y),
        NSSize::new(CAPSULE.width, height - SPILL_GAP),
    )
}

/// Вверх, если снизу не хватает места. `None`: целиком карточку не показать ни там, ни там.
fn spill_side(capsule: NSRect, height: f64, visible: NSRect) -> Option<bool> {
    let left = capsule.origin.x >= visible.origin.x;
    let right = capsule.origin.x + capsule.size.width <= visible.origin.x + visible.size.width;
    let below = capsule.origin.y - height >= visible.origin.y;
    let above = top(capsule) + height <= top(visible);
    (left && right && (below || above)).then_some(!below)
}

fn is_inside(part: NSRect, at: NSPoint) -> bool {
    let off = |from: f64, size: f64, at: f64| {
        (from + CAPSULE_RADIUS - at)
            .max(at - (from + size - CAPSULE_RADIUS))
            .max(0.)
    };
    let x = off(part.origin.x, part.size.width, at.x);
    let y = off(part.origin.y, part.size.height, at.y);
    x.hypot(y) <= CAPSULE_RADIUS
}

/// На кадрах раскрытия окно уже выше капсулы.
fn is_capsule(frame: NSRect) -> bool {
    frame.size.height <= CAPSULE.height
}

/// Где капсуле быть: на своём месте или под серединой панели, если панель унесли.
/// Кадр другого размера — это раскрытие на полпути, его за перенос не считаем.
fn capsule_at(now: NSRect, placed: Option<NSRect>, saved: Option<NSPoint>) -> NSPoint {
    let carried = placed.is_some_and(|placed| {
        let same = (now.size.width - placed.size.width).abs() < 1.
            && (now.size.height - placed.size.height).abs() < 1.;
        let shift = (now.origin.x - placed.origin.x)
            .abs()
            .max((now.origin.y - placed.origin.y).abs());
        same && shift > 1.
    });
    match saved {
        Some(saved) if !carried && !is_capsule(now) => saved,
        _ => top_center(now),
    }
}

fn top_center(rect: NSRect) -> NSPoint {
    NSPoint::new(rect.origin.x + rect.size.width / 2., top(rect))
}

fn top(rect: NSRect) -> f64 {
    rect.origin.y + rect.size.height
}

fn panel_size(visible: NSRect) -> NSSize {
    NSSize::new(
        PANEL.width.min(visible.size.width - 2. * GAP),
        PANEL.height.min(visible.size.height - 2. * GAP),
    )
}

/// Верхняя середина окна остаётся на месте, но окно не выходит за экран.
/// Без `anchor` окно встаёт под серединой строки меню.
fn place(anchor: Option<NSPoint>, size: NSSize, visible: NSRect) -> NSRect {
    let left = visible.origin.x + GAP;
    let right = visible.origin.x + visible.size.width - GAP - size.width;
    let highest = top(visible) - GAP;
    let lowest = visible.origin.y + GAP + size.height;
    let anchor = anchor.unwrap_or(NSPoint::new(
        visible.origin.x + visible.size.width / 2.,
        highest,
    ));
    let x = (anchor.x - size.width / 2.).min(right).max(left);
    let y = anchor.y.max(lowest).min(highest) - size.height;
    NSRect::new(NSPoint::new(x.round(), y.round()), size)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: NSRect = NSRect::new(NSPoint::new(0., 80.), NSSize::new(1512., 870.));

    #[test]
    fn capsule_starts_under_the_menu_bar() {
        let frame = place(None, CAPSULE, SCREEN);
        assert_eq!(frame.origin, NSPoint::new(537., 890.));
    }

    #[test]
    fn panel_grows_from_the_capsule_and_back() {
        let capsule = place(None, CAPSULE, SCREEN);
        let anchor = NSPoint::new(capsule.origin.x + CAPSULE.width / 2., top(capsule));
        let panel = place(Some(anchor), PANEL, SCREEN);
        assert_eq!(top(panel), top(capsule));
        let anchor = NSPoint::new(panel.origin.x + PANEL.width / 2., top(panel));
        assert_eq!(place(Some(anchor), CAPSULE, SCREEN), capsule);
    }

    #[test]
    fn capsule_follows_only_a_carried_panel() {
        let edge = NSPoint::new(1280., 942.);
        let panel = place(Some(edge), PANEL, SCREEN);
        assert_ne!(top_center(panel), edge);
        assert_eq!(capsule_at(panel, Some(panel), Some(edge)), edge);

        let mut carried = panel;
        carried.origin.x -= 2000.;
        assert_eq!(
            capsule_at(carried, Some(panel), Some(edge)),
            top_center(carried)
        );

        let mut opening = panel;
        opening.origin.x += 100.;
        opening.size = NSSize::new(700., 400.);
        assert_eq!(capsule_at(opening, Some(panel), Some(edge)), edge);

        let capsule = place(None, CAPSULE, SCREEN);
        assert_eq!(capsule_at(capsule, None, Some(edge)), top_center(capsule));
    }

    #[test]
    fn dropped_capsule_stops_returning_focus_on_a_new_press() {
        assert_eq!(Drag::Held.next(true, true), Drag::Held);
        assert_eq!(Drag::Held.next(false, true), Drag::Dropped);
        assert_eq!(Drag::Dropped.next(false, true), Drag::Dropped);
        assert_eq!(Drag::Dropped.next(true, true), Drag::Over);
        assert_eq!(Drag::Dropped.next(false, false), Drag::Over);
        assert_eq!(Drag::Over.next(false, true), Drag::Over);
    }

    #[test]
    fn card_pours_down_and_near_the_bottom_up() {
        let capsule = place(None, CAPSULE, SCREEN);
        assert_eq!(spill_side(capsule, 300., SCREEN), Some(false));
        let low = NSRect::new(NSPoint::new(537., 300.), CAPSULE);
        assert_eq!(spill_side(low, 300., SCREEN), Some(true));
        let aside = NSRect::new(NSPoint::new(-40., 890.), CAPSULE);
        assert_eq!(spill_side(aside, 300., SCREEN), None);
        assert_eq!(spill_side(capsule, 900., SCREEN), None);
    }

    #[test]
    fn capsule_stays_put_in_a_spilled_window() {
        let capsule = NSRect::new(NSPoint::new(537., 500.), CAPSULE);
        for up in [false, true] {
            let spill = Spill {
                height: 200.,
                up,
                closing: false,
            };
            let card = card_part(capsule, spill.height, up);
            let window = NSRect::new(
                NSPoint::new(537., capsule.origin.y.min(card.origin.y)),
                NSSize::new(CAPSULE.width, CAPSULE.height + spill.height),
            );
            assert_eq!(capsule_part(window, Some(spill)), capsule);
            assert_eq!(top(card).max(top(capsule)), top(window));
        }
    }

    #[test]
    fn mouse_passes_between_the_capsule_and_the_card() {
        let capsule = NSRect::new(NSPoint::new(0., 500.), CAPSULE);
        let card = card_part(capsule, 200., false);
        let hits = |y: f64| [capsule, card].map(|p| is_inside(p, NSPoint::new(200., y)));
        assert_eq!(hits(520.), [true, false]);
        assert_eq!(hits(494.), [false, false]);
        assert_eq!(hits(480.), [false, true]);
        assert!(!is_inside(capsule, NSPoint::new(2., 502.)));
    }

    #[test]
    fn panel_stays_on_the_screen() {
        let corner = place(Some(NSPoint::new(1500., 100.)), PANEL, SCREEN);
        assert_eq!(corner.origin, NSPoint::new(464., 88.));
        let small = NSRect::new(NSPoint::new(0., 0.), NSSize::new(900., 600.));
        assert_eq!(panel_size(small), NSSize::new(884., 584.));
    }
}
