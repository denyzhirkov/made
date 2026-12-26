/** Столько тишины нужно, чтобы нажатие считалось ответом на увиденное, а не хвостом прошлого действия. */
export const SETTLE_MS = 400;

let lastInput = -Infinity;
let heldKey = "";
let heldPointer = false;
interface Guard {
  /** Подождать заново: `after` — сколько ещё идёт перемена, которая это вызвала. */
  reset(after: number): void;
  look(): void;
  /** Вопрос над чужим окном: нажатие на него всегда приходит вместе с фокусом. */
  aside: boolean;
}
const guards = new Set<Guard>();

if (typeof window !== "undefined") {
  // На window с захватом: удержанная клавиша открывает экран раньше, чем он появляется.
  window.addEventListener("keydown", (e) => {
    lastInput = performance.now();
    // Пока зажата ⌘, macOS не присылает keyup остальных клавиш.
    if (!e.metaKey) heldKey = e.code;
  }, true);
  window.addEventListener("keyup", (e) => {
    lastInput = performance.now();
    if (e.code === heldKey || e.key === "Meta") heldKey = "";
  }, true);
  window.addEventListener("pointerdown", () => {
    lastInput = performance.now();
    heldPointer = true;
  }, true);
  for (const type of ["pointerup", "pointercancel"]) {
    window.addEventListener(type, () => {
      lastInput = performance.now();
      heldPointer = false;
    }, true);
  }
  window.addEventListener("blur", () => {
    heldKey = "";
    releasePointer();
  });
  // Нажатие, которое вернуло фокус окну, ещё не ответ.
  window.addEventListener("focus", () => guards.forEach((g) => g.aside || g.reset(0)));
  // Перетаскивание окна забирает pointerup себе.
  window.addEventListener("pointermove", (e) => {
    if (heldPointer && !e.buttons) heldPointer = false;
  }, true);

  // Всё, что может сдвинуть или закрыть вопрос. Слою не нужно ни о чём сообщать, его видно по странице.
  const look = () => guards.forEach((g) => g.look());
  new MutationObserver(look).observe(document, { subtree: true, childList: true, characterData: true, attributes: true });
  for (const type of ["scroll", "resize", "transitionend", "animationend"]) window.addEventListener(type, look, { capture: true, passive: true });
}

/** Кнопку мыши отпустили, а страница этого не видела: так заканчивается перетаскивание окна. */
export function releasePointer() {
  if (heldPointer) lastInput = performance.now();
  heldPointer = false;
}

/** Сколько ещё ждать, прежде чем верить нажатиям на то, что показано в `since`. */
export function untilSettled(since: number): number {
  const rest = Math.max(since, lastInput) + SETTLE_MS - performance.now();
  return heldKey || heldPointer ? Math.max(rest, 50) : Math.max(rest, 0);
}

/** Экран сменился: всё, что ждало нажатия, должно подождать заново. */
export function disturb(after = 0) {
  for (const guard of guards) guard.reset(after);
}

/** Открытое меню или диалог перехватывает разговор целиком, даже если вопрос виден сбоку от него. */
const MODAL = "dialog[open], [role=menu]:not([hidden])";
/** Слои, сквозь которые проходит указатель: проверка попаданием их не видит. */
const SEE_THROUGH = "[role=tooltip].on";
const STEP = { x: 40, y: 22 };
/** У кнопок скруглены края: в самом углу попадание приходится мимо. */
const INSET = 12;
/** Дольше обычной паузы между нажатиями «Читать дальше». */
const PAGED_MS = 900;

/** Видимая часть элемента: без того, что уехало за край прокрутки. */
function shownPart(root: HTMLElement) {
  const box = root.getBoundingClientRect();
  const clip = root.closest("[data-clip], dialog")?.getBoundingClientRect();
  return {
    left: Math.max(box.left, clip?.left ?? 0, 0), right: Math.min(box.right, clip?.right ?? innerWidth, innerWidth),
    top: Math.max(box.top, clip?.top ?? 0, 0), bottom: Math.min(box.bottom, clip?.bottom ?? innerHeight, innerHeight),
  };
}

function isCovered(root: HTMLElement): boolean {
  if ([...document.querySelectorAll(MODAL)].some((layer) => !layer.contains(root))) return true;
  const { left, right, top, bottom } = shownPart(root);
  for (const layer of document.querySelectorAll(SEE_THROUGH)) {
    const box = layer.getBoundingClientRect();
    if (box.left < right && box.right > left && box.top < bottom && box.bottom > top) return true;
  }
  for (let y = top + INSET; y <= bottom - INSET; y += STEP.y) {
    for (let x = left + INSET; x <= right - INSET; x += STEP.x) {
      if (!root.contains(document.elementFromPoint(x, y))) return true;
    }
  }
  return false;
}

/** Где вопрос и каждая его кнопка. Без `transform`: нажатая кнопка чуть сжимается, но не двигается. */
function placesOf(root: HTMLElement): Map<Element, string> {
  const box = root.getBoundingClientRect();
  const places = new Map<Element, string>([[root, `${Math.round(box.left)} ${Math.round(box.top)} ${root.offsetWidth}`]]);
  for (const c of root.querySelectorAll<HTMLElement>("button, input")) {
    if (c.offsetWidth) places.set(c, `${c.offsetLeft} ${c.offsetTop} ${c.offsetWidth} ${c.offsetHeight}`);
  }
  return places;
}

/** Появившаяся кнопка не в счёт: «Ответить» открывает сам человек, когда начинает печатать. */
const hasMoved = (from: Map<Element, string>, to: Map<Element, string>) =>
  [...to].some(([node, place]) => (from.get(node) ?? place) !== place);

/** Метка на экране, а не за краем своей области прокрутки. */
function isOnScreen(mark: Element, part: { top: number; bottom: number }): boolean {
  const { top, bottom } = mark.getBoundingClientRect();
  const area = mark.parentElement!.getBoundingClientRect();
  // Метка высотой в пиксель, на дробных размерах она выступает за край.
  return top >= Math.max(area.top, part.top) - 1 && bottom <= Math.min(area.bottom, part.bottom) + 2;
}

/**
 * Не пускает к кнопкам в `root` нажатия, начатые раньше, чем человек увидел вопрос.
 * Вопрос увиден, когда на экране побывали все `marks` и ничто его не закрывало.
 * Если потом его закрыли или сдвинули, нужно снова подождать.
 */
export function createGuard(root: HTMLElement, marks: Element[] = [], onChange: () => void = () => {}, aside = false) {
  const seen = new Set<Element>();
  let armed = false;
  let looked = false;
  let covered = false;
  let places = new Map<Element, string>();
  let since = performance.now();
  let timer = 0;
  /** Человек печатал в поле этого вопроса, значит, видит именно его. */
  let typed = false;
  /** Идёт нажатие в поле: сдвиг от него не чужой. */
  let typing = false;
  /** Листали кнопкой: под курсором после прокрутки может оказаться решение. */
  let paged = false;
  /** Кнопка мыши нажата, когда отвечать уже было можно: отпускание само ничего не решает. */
  let begun = false;

  const isSeen = () => !covered && seen.size >= marks.length;
  const unread = () => looked && !covered && seen.size < marks.length;

  /** Показывает следующую непрочитанную часть. Ничего не решает. */
  function readOn() {
    const mark = marks.find((m) => !seen.has(m));
    if (!mark || !unread()) return;
    paged = true;
    if (mark === marks[0]) return mark.scrollIntoView({ block: "nearest" });
    const area = mark.parentElement!;
    area.scrollIntoView({ block: "nearest" });
    area.scrollTop += area.clientHeight * 0.85;
  }
  const stop = (e: Event) => {
    look();
    if ((e.target as Element).closest(".read-on")) return;
    // Тишины после клавиш здесь не ждём: Enter сразу за текстом и есть ответ.
    const pressed = begun || e.type !== "click" || !(e as MouseEvent).detail;
    begun = false;
    if ((armed && pressed) || (e.type === "submit" && typed && isSeen() && performance.now() - since >= SETTLE_MS)) return;
    e.preventDefault();
    e.stopPropagation();
  };
  root.addEventListener("pointerdown", () => {
    look();
    begun = armed;
  }, true);
  root.addEventListener("click", stop, true);
  root.addEventListener("submit", stop, true);
  root.addEventListener("input", () => {
    look();
    typed = typing = true;
  }, true);
  // Поле уже обработало букву: всё, что сдвинется дальше, сдвинула не она.
  root.addEventListener("input", () => {
    look();
    typing = false;
  });

  function look() {
    // Свёрнутая панель или другой экран: вопрос не закрыт, его просто не показывают.
    if (!root.isConnected || !root.checkVisibility({ visibilityProperty: true })) return set(false);
    const before = seen.size;
    const wasCovered = covered;
    covered = isCovered(root);
    const now = placesOf(root);
    if (covered || wasCovered || (hasMoved(places, now) && !typing)) {
      since = Math.max(since, performance.now());
      set(false);
    }
    places = now;
    if (!covered) {
      const part = shownPart(root);
      for (const mark of marks) if (!seen.has(mark) && isOnScreen(mark, part)) seen.add(mark);
    }
    const first = !looked;
    looked = true;
    // Дочитали только что: ещё не всё прочитанное успели осмыслить.
    if (seen.size !== before) since = Math.max(since, performance.now() + (paged ? PAGED_MS : 0));
    if (first || seen.size !== before) onChange();
    plan();
  }

  function plan() {
    clearTimeout(timer);
    if (armed || !isSeen()) return;
    const rest = untilSettled(since);
    if (rest > 0) timer = window.setTimeout(look, rest);
    else set(true);
  }

  function set(value: boolean) {
    if (!value) {
      clearTimeout(timer);
      begun = false;
    }
    if (armed === value) return;
    armed = value;
    root.classList.toggle("armed", value);
  }

  const guard: Guard = {
    look,
    aside,
    reset(after) {
      set(false);
      since = Math.max(since, performance.now() + after);
      timer = window.setTimeout(look, after + SETTLE_MS);
    },
  };
  guards.add(guard);
  guard.reset(0);
  return {
    /** Осталось дочитать: начало или конец ещё не показывались. */
    unread,
    readOn,
    dispose() {
      clearTimeout(timer);
      guards.delete(guard);
    },
  };
}
