import { onHover, onMoved, setKeyboard, setSpill, type Snapshot } from "./api.ts";
import { createAskSlot, isAnswered, isReplied, watchAsks } from "./ask.ts";
import { el, setText, svg } from "./dom.ts";
import { disturb, releasePointer } from "./guard.ts";
import { createPour } from "./pour.ts";
import { askerName, placeOf } from "./projects.ts";
import { choose, pending, type Pending } from "./spill-queue.ts";
import { strings } from "./strings.ts";
import { hideTip, setHint } from "./tip.ts";

const IN_MS = 580;
const OUT_MS = 400;
/** Выше карточка не бывает: столько места у страницы над капсулой, см. HEAD в src-tauri/src/window.rs. */
const MAX_HEIGHT = 320;
const DWELL_MS = 160;
const LEAVE_MS = 400;
/** Сдвиг меньше этого ещё не движение мыши. */
const MOVE_FROM = 3;
/** Столько окно после `setSpill(0)` ещё не сжато, с запасом. См. SPILL_CLOSE там же. */
const SHRINK_MS = 600;
/** После смены размера окно может опоздать, и места для карточки ещё не быть. */
const LATE_MS = 3000;
/** Столько без нажатий, прежде чем вернуть клавиатуру тому, у кого поле закрылось под руками. */
const QUIET_MS = 700;

type Point = readonly [number, number];
type Phase = "none" | "in" | "rest" | "out";
const nextFrame = () => new Promise((done) => requestAnimationFrame(done));

/** Запрос, вылившийся из капли свёрнутой капсулы. MADE при этом не становится активным. */
export function createSpill({ mayShow, capsule, onOpen }: {
  /** Капсула свёрнута, и ничто другое не занимает человека. */
  mayShow: () => boolean;
  capsule: { root: HTMLElement; dropAt(x: number, y: number): string | null; dropOf(path: string): Element };
  onOpen: (cardId: string) => void;
}) {
  const name = el("b", { className: "el" });
  const more = el("span", { className: "more num" });
  const cross = svg("svg", { viewBox: "0 0 12 12", "aria-hidden": "true" });
  cross.append(svg("path", { d: "M2.5 2.5l7 7m0-7l-7 7" }));
  const away = el("button", { type: "button", className: "away", ariaLabel: strings.putAway, onclick: dismiss }, cross);
  setHint(away, () => ({ text: strings.putAway }));
  const slot = createAskSlot(true, write);
  const card = el("section", { className: "spill", tabIndex: -1, hidden: true },
    el("div", { className: "spill-head" }, name, more, away), slot.root);
  card.dataset.clip = card.dataset.tips = "";
  const canvas = el("canvas", { className: "pour", ariaHidden: "true" });
  const root = el("div", { id: "spill", className: "view" }, card);
  root.dataset.view = "cap";
  const pour = createPour(canvas);
  const calm = matchMedia("(prefers-reduced-motion: reduce)");

  let snapshot: Snapshot | null = null;
  let shown: Pending | null = null;
  let content = "";
  let phase: Phase = "none";
  /** Меняется с каждым показом и скрытием: по нему опоздавший ответ окна узнаёт, что он лишний. */
  let turn = 0;
  let progress = 0;
  let frame = 0;
  let height = 0;
  let up = false;
  let pausedUntil = 0;
  /** Кому целиком места не нашлось: они не заслоняют тех, кто поместится. */
  const noRoom = new Set<string>();
  let closedAt = 0;
  let keyedAt = 0;
  const dismissed = new Set<string>();
  let peek: string | null = null;
  let pointed: string | null = null;
  let dwell = 0;
  let leaving = 0;
  let writing = false;
  let from: Point | null = null;
  /** Кнопку мыши нажали, пока решать было нельзя: отпускание тоже ничего не решает. */
  let tooEarly = false;

  /** Карточка возникла под стоящим курсором: решать можно, когда мышь сдвинется. */
  function still() {
    from = null;
    card.classList.add("still");
  }

  function appearAgain() {
    still();
    disturb();
  }

  function sync() {
    const list = snapshot ? pending(snapshot).filter((p) => !isAnswered(p.ask.id)) : [];
    // По всем открытым запросам: сессия на один снимок может оказаться не ждущей.
    const open = new Set(Object.values(snapshot?.activity ?? {}).flatMap((a) => a.asks.map((ask) => ask.id)));
    for (const id of dismissed) if (!open.has(id)) dismissed.delete(id);
    if (!mayShow()) return hide();
    const now = performance.now();
    const fitting = now > pausedUntil + LATE_MS ? list.filter((p) => !noRoom.has(JSON.stringify(p.ask))) : list;
    const next = now < pausedUntil ? null : choose(fitting, { shown: shown?.ask.id ?? null, dismissed, peek, writing });
    const same = shown !== null && next?.ask.id === shown.ask.id;
    if (phase === "out") {
      if (!same) return;
      phase = "in";
      void place(++turn);
      flowIn();
    } else if (same) fill(next!, list.length - 1);
    else if (shown) flowOut();
    else if (next) void show(next, list.length - 1);
  }

  function fill(next: Pending, others: number) {
    shown = next;
    setText(name, next.project.name);
    setText(more, others > 0 ? strings.andMore(others) : "");
    const was = content;
    content = JSON.stringify(next.ask);
    if (content === was) return put(next, !card.classList.contains("long"));
    if (writing) closeField(true);
    still();
    card.classList.remove("long");
    put(next, true);
    // Мерим настоящую вёрстку: сколько строк займёт команда, по числу букв не узнать.
    card.classList.toggle("long", card.offsetHeight > MAX_HEIGHT);
    if (card.classList.contains("long")) put(next, false);
  }
  function put({ project, card: { id }, ask, card: session }: Pending, fits: boolean) {
    const activity = snapshot?.activity[id];
    slot.show(placeOf(project, session), [ask], (agent) => askerName(activity, agent), () => onOpen(id), fits);
  }

  async function show(next: Pending, others: number) {
    const own = ++turn;
    phase = "in";
    progress = 0;
    card.classList.remove("poured");
    card.hidden = false;
    card.style.setProperty("--in", "0");
    fill(next, others);
    height = card.offsetHeight;
    // Сначала страница прячет фон за капсулой, потом растёт окно: иначе он мелькнул бы под ней.
    document.body.dataset.spill = "";
    await nextFrame();
    await nextFrame();
    if (own === turn) await place(own);
    if (own === turn && phase === "in") flowIn();
  }

  /** Просит у окна место под карточку. */
  async function place(own: number) {
    const side = await setSpill(height).catch((error) => void console.error(error));
    if (own !== turn || phase === "out") return;
    if (typeof side !== "boolean") {
      noRoom.add(content);
      return hide();
    }
    noRoom.delete(content);
    if (side === up) return;
    up = side;
    card.classList.toggle("up", up);
    if (phase === "rest") {
      progress = 0;
      flowIn();
    }
  }

  function flowIn() {
    phase = "in";
    still();
    card.classList.remove("poured");
    play(1, () => {
      phase = "rest";
      pour.hide();
      card.classList.add("poured");
    });
  }

  function flowOut() {
    const { id } = shown!.ask;
    phase = "out";
    turn++;
    hideTip();
    closeField(writing && !isReplied(id) && !dismissed.has(id));
    card.classList.remove("poured");
    close();
    play(0, () => {
      clear();
      sync();
    });
  }

  function close() {
    closedAt = performance.now();
    void setSpill(0);
  }

  /** Сразу и без течения: место занимает панель, или его нет. */
  function hide() {
    if (phase === "none") return;
    cancelAnimationFrame(frame);
    turn++;
    // Раскрытой панели клавиатура нужна самой.
    if (mayShow()) closeField(writing);
    else card.classList.toggle("writing", (writing = false));
    close();
    clear();
    if (document.body.dataset.m !== "cap") delete document.body.dataset.spill;
  }

  function clear() {
    phase = "none";
    shown = null;
    content = "";
    progress = 0;
    slot.show("", [], () => null, () => {});
    card.hidden = true;
    pour.hide();
    // Раньше нельзя: в ещё не сжатом окне проступил бы фон всей страницы.
    setTimeout(() => {
      if (phase === "none" && performance.now() - closedAt >= SHRINK_MS) delete document.body.dataset.spill;
    }, closedAt + SHRINK_MS + 10 - performance.now());
  }

  function play(to: 0 | 1, done: () => void) {
    cancelAnimationFrame(frame);
    const drop = capsule.dropOf(shown!.project.path).getBoundingClientRect();
    // Проект мог исчезнуть вместе с каплей, тогда втекаем у края.
    const x = Math.max(30, drop.left + drop.width / 2 - capsule.root.getBoundingClientRect().left);
    card.style.setProperty("--x", `${x}px`);
    const quick = calm.matches || !pour.ready;
    let last = 0;
    const step = (now: number) => {
      const passed = Math.min(34, last ? now - last : 16) / (to ? IN_MS : -OUT_MS);
      last = now;
      progress = quick ? to : Math.min(1, Math.max(0, progress + passed));
      const seen = Math.min(1, Math.max(0, (progress - 0.6) / 0.32));
      card.style.setProperty("--in", seen.toFixed(3));
      if (progress === to) return done();
      pour.draw(progress, x, height, up);
      frame = requestAnimationFrame(step);
    };
    step(performance.now());
  }

  function dismiss() {
    if (!shown) return;
    dismissed.add(shown.ask.id);
    peek = null;
    if (writing) closeField(false);
    sync();
  }

  function write() {
    writing = true;
    card.classList.add("writing");
    void setKeyboard(true);
    card.querySelector<HTMLInputElement>(".own input")?.focus();
  }
  const giveBack = () => void setKeyboard(false);
  /** `torn`: поле закрылось само, и остаток набранного не должен попасть в чужое окно. */
  function closeField(torn: boolean) {
    writing = false;
    card.classList.remove("writing");
    if (torn) whenQuiet();
    else giveBack();
  }
  function whenQuiet() {
    const rest = keyedAt + QUIET_MS - performance.now();
    if (rest > 0) setTimeout(whenQuiet, rest);
    else if (mayShow() && !writing) giveBack();
  }

  function point(at: Point | null, pressed = false) {
    if (!mayShow()) return;
    if (at && (phase !== "rest" || pressed)) from = at;
    else if (at && !from) from = at;
    else if (at && Math.hypot(at[0] - from![0], at[1] - from![1]) >= MOVE_FROM) card.classList.remove("still");

    const path = at && capsule.dropAt(...at);
    if (path !== pointed) {
      pointed = path;
      clearTimeout(dwell);
      if (path) dwell = window.setTimeout(() => {
        peek = path;
        sync();
      }, DWELL_MS);
    }
    const box = card.getBoundingClientRect();
    const inside = at && at[0] >= box.left && at[0] < box.right && at[1] >= box.top && at[1] < box.bottom;
    if (inside || (path && path === peek)) {
      clearTimeout(leaving);
      leaving = 0;
    } else if (peek && !leaving) leaving = window.setTimeout(() => {
      leaving = 0;
      peek = null;
      sync();
    }, LEAVE_MS);
  }

  /** Над неактивным окном WebKit курсора не видит: ни `:hover`, ни подсказок. Помогаем ему сами. */
  let lit: Element | null = null;
  void onHover((at) => {
    releasePointer();
    const place: Point | null = at && [innerWidth / 2 + at[0], capsule.root.getBoundingClientRect().top + at[1]];
    point(place);
    const under = place && document.elementFromPoint(...place);
    const target = under && card.contains(under) ? (under.closest("button") ?? under) : null;
    if (target === lit) return;
    lit?.classList.remove("hover");
    lit = target;
    lit?.classList.add("hover");
    if (lit) lit.dispatchEvent(new PointerEvent("pointerover", { bubbles: true }));
    else hideTip();
  });
  window.addEventListener("pointermove", (e) => point([e.clientX, e.clientY], e.buttons !== 0));
  window.addEventListener("pointerdown", () => (tooEarly = card.classList.contains("still")), true);
  // Вставка и диктовка клавиш не нажимают.
  for (const type of ["keydown", "input"]) window.addEventListener(type, () => (keyedAt = performance.now()), true);
  document.documentElement.addEventListener("pointerleave", () => point(null));

  // Капсулу перенесли или сменился экран: карточке может не хватить места на прежней стороне.
  void onMoved(() => {
    noRoom.clear();
    if (phase === "none") return sync();
    if (phase === "out") return;
    appearAgain();
    void place(turn);
  });
  // После ⌘H карточка возникает на экране заново, может быть, уже под курсором.
  document.addEventListener("visibilitychange", () => document.hidden || appearAgain());

  card.addEventListener("click", (e) => {
    if (!e.detail || (!tooEarly && !card.classList.contains("still"))) return;
    e.preventDefault();
    e.stopPropagation();
  }, true);
  card.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || e.isComposing) return;
    e.stopPropagation();
    if (!writing) return dismiss();
    closeField(false);
    card.focus({ preventScroll: true });
  });
  // Нажатие делает MADE активным. После щелчка: он мог открыть панель или поле ответа.
  window.addEventListener("pointerup", () => setTimeout(() => mayShow() && !writing && giveBack()));

  new ResizeObserver(() => {
    if ((phase !== "in" && phase !== "rest") || !card.offsetHeight || card.offsetHeight === height) return;
    if (card.offsetHeight > MAX_HEIGHT && !card.classList.contains("long")) {
      // Выросла из-за отказа или имени спросившего: целиком больше не видна, решать здесь нельзя.
      card.classList.add("long");
      put(shown!, false);
    }
    height = card.offsetHeight;
    void place(turn);
  }).observe(card);
  watchAsks(sync);

  return {
    root,
    canvas,
    update(next: Snapshot) {
      snapshot = next;
      sync();
    },
    /** Окно меняет размер: до конца перемены места под карточку нет. */
    pause(ms: number) {
      pausedUntil = performance.now() + ms;
      noRoom.clear();
      // Прежнее наведение было до перемены.
      clearTimeout(dwell);
      clearTimeout(leaving);
      leaving = 0;
      peek = pointed = null;
      sync();
      setTimeout(sync, ms + 20);
    },
    /** Снимок приходит только при переменах, а место или право показаться бывает и без них. */
    tick: sync,
  };
}
