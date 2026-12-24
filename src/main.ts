import { getSnapshot, markReviewed, onSnapshot, onVoiceKey, setLanguage } from "./api.ts";
import type { Project, Snapshot } from "./api.ts";
import { forgetAsks } from "./ask.ts";
import { createCapsule } from "./capsule.ts";
import { createCompose } from "./compose.ts";
import { createDictation } from "./dictation.ts";
import { cycleFocus, el, errorText } from "./dom.ts";
import { createDrops } from "./drops.ts";
import { disturb } from "./guard.ts";
import { createHome } from "./home.ts";
import { createHooks } from "./hooks.ts";
import { createLosses } from "./losses.ts";
import { createPanel, MORPH_MS } from "./panel.ts";
import { createSession } from "./session.ts";
import type { View } from "./session.ts";
import { createSpill } from "./spill.ts";
import { createSettings, DEFAULT_SETTINGS } from "./settings.ts";
import { identity, isAsking, isOutdated, nextAsking } from "./state.ts";
import type { Direction } from "./state.ts";
import { language, reopening, strings } from "./strings.ts";
import { createTips, hideTip } from "./tip.ts";
import { createTrust } from "./trust.ts";
import { createVoiceModels } from "./voice-models.ts";

if ((import.meta.env.DEV || import.meta.env.MODE === "demo") && !("__TAURI_INTERNALS__" in window)) {
  (await import("./mock.ts")).install();
}

let current: Snapshot = { revision: 0, loaded: false, cards: [], settings: DEFAULT_SETTINGS, activity: {}, projects: [], providers: [], error: null, claudePath: null };
let view: View | null = null;
let listScroll = 0;
let marking = false;

const losses = createLosses((latest) => capsule.notify(latest));
const hooks = createHooks({ onLateResult: (text, tone) => losses.add(text, "", tone) });
const voiceModels = createVoiceModels({
  onResult: (text, failed) => dictation.say(failed
    ? { text, tone: "error", action: { label: strings.chooseModel, run: voiceModels.open } }
    : { text }),
});
const dictation = createDictation({
  models: voiceModels,
  here() {
    const project = view?.root.querySelector("h1")?.textContent ?? "";
    return view
      ? { key: view.cardId ?? "", name: project, asker: project, entry: view.entry, root: view.root }
      : { key: "home", name: strings.newTask, asker: home.asker, entry: compose.entry, root: compose.root };
  },
  onLost: (title, text) => losses.add(title, text, "plain"),
});
const settings = createSettings({ onHooks: hooks.open, voice: voiceModels.list });
const openSettings = () => settings.open(current);
const inDialog = () => settings.root.open || hooks.root.open || voiceModels.root.open;
const home = createHome({ onOpen: openSession, onReview: (id) => void review(id), onSettings: openSettings, onAdd: () => compose.addProject(), onBegin: (project) => compose.begin(project), onDetails: (text) => losses.add(text, "") });
const compose = createCompose({
  onTrust: openTrust,
  onBegun: openSession,
  mayInterrupt: () =>
    panel.mode() === "home" && !inDialog() && !dictation.active && [compose.input, document.body].includes(document.activeElement as HTMLElement),
});
const panel = createPanel({
  inner: () => (view ? "project" : "home"),
  // Диктовать можно, глядя в другое окно. Запрос macOS про микрофон тоже забирает фокус.
  mayCollapse: () => !compose.choosing && !dictation.active,
  onChange(mode, previous) {
    capsule.leave();
    spill.pause(mode === "cap" ? MORPH_MS + 100 : 0);
    if (mode === "cap") {
      dictation.collapse();
      settings.root.close();
      hooks.root.close();
      voiceModels.root.close();
      (document.activeElement as HTMLElement | null)?.blur();
      return;
    }
    if (previous !== "cap") return;
    if (view) {
      view.reveal();
      view.focusReply();
    } else focusHome();
    reviewOpened();
  },
});
const capsule = createCapsule({
  onOpen: panel.open,
  onProject: openProject,
});
function openProject(id: string) {
  if (view?.cardId !== id) openSession(id);
  panel.open();
}
const spill = createSpill({ mayShow: () => panel.mode() === "cap" && !dictation.active && !inDialog(), capsule, onOpen: openProject });

const homeView = el("div", { id: "home", className: "view" }, home.root, compose.root);
const projectView = el("div", { id: "project", className: "view" });
homeView.dataset.view = "home";
projectView.dataset.view = "project";
const canvas = el("canvas", { ariaHidden: "true" });
const stage = el("div", { id: "stage" }, canvas, spill.canvas, capsule.root, spill.root, homeView, projectView, losses.root);
document.body.append(el("div", { id: "panel" }, stage), settings.root, hooks.root, voiceModels.root);
createDrops(stage, canvas);
createTips(stage);
dictation.place();

function render(snapshot: Snapshot) {
  if (isOutdated(snapshot, current)) return;
  const first = !current.loaded && snapshot.loaded;
  current = snapshot;
  forgetAsks(snapshot, (place, title, problem, text) => {
    if (problem) losses.add(strings.decisionLost(place), [title, problem, text && strings.yourText(text)].filter(Boolean).join("\n"));
    else losses.add(strings.textLost(place), text, "plain");
  });
  capsule.update(snapshot);
  spill.update(snapshot);
  home.update(snapshot);
  compose.update(snapshot);
  const opened = snapshot.cards.find((c) => c.id === view?.cardId);
  if (view && opened && view.identity !== identity(opened)) openSession(opened.id);
  else view?.update(snapshot);
  if (first && panel.mode() === "home" && document.activeElement === document.body) focusHome();
  reviewOpened();
}

/** На кнопки решения фокус сам не попадает: у героя его получает имя проекта. */
function focusHome() {
  if (!current.cards.some(isAsking) || !home.focus()) compose.input.focus();
}

async function review(id: string) {
  if (marking) return;
  marking = true;
  try {
    render(await markReviewed(id));
  } catch (error) {
    compose.status(errorText(error), "error");
  } finally {
    marking = false;
  }
}

/** Открытая сессия на глазах у человека, поэтому просмотрена, даже если закончила только что. */
function reviewOpened() {
  if (panel.mode() !== "project" || !document.hasFocus()) return;
  const card = current.cards.find((c) => c.id === view?.cardId);
  if (card?.group === "review") void review(card.id);
}

function show(next: View) {
  if (view) {
    view.dispose();
    view.root.remove();
  } else {
    listScroll = home.scroller.scrollTop;
  }
  hideTip();
  view = next;
  projectView.replaceChildren(next.root);
  dictation.place();
  next.update(current);
  // Свёрнутую панель чужое событие раскрывать не должно.
  if (panel.mode() !== "cap") panel.show("project");
  disturb();
  next.mount();
}

function back() {
  if (!view) return;
  const path = current.cards.find((c) => c.id === view?.cardId)?.projectPath;
  view.dispose();
  view.root.remove();
  view = null;
  dictation.place();
  if (panel.mode() === "cap") return;
  panel.show("home");
  home.scroller.scrollTop = listScroll;
  if (!path || !home.focus(path)) compose.input.focus();
}

function openSession(id: string) {
  const card = current.cards.find((c) => c.id === id);
  if (!card) return;
  show(createSession(card, {
    onBack: back,
    onNext: openNext,
    onOpen: openSession,
    onHooks: () => hooks.open(true),
    onLateError: (message) => compose.status(message, "error"),
  }));
  reviewOpened();
}

function openNext() {
  const next = nextAsking(current.cards, view?.cardId ?? null);
  if (next) openSession(next.id);
}

function openTrust(project: Project) {
  show(createTrust(project, {
    onBack: back,
    onSendAgain() {
      back();
      void compose.sendAgain(project);
    },
  }));
}

// По физической клавише: в русской раскладке `key` у этих сочетаний другой.
const shortcuts: Record<string, () => void> = {
  Comma: openSettings,
  BracketLeft: back,
  KeyJ: openNext,
  KeyN() {
    back();
    compose.input.focus();
  },
  KeyO() {
    back();
    compose.addProject();
  },
  KeyP() {
    back();
    compose.openPicker();
  },
  KeyT: () => view?.focusTerminal(),
  KeyR: () => view?.focusReply(),
  Period: () => view?.askStop(),
};

// На фазе захвата: иначе сочетания из терминала забрал бы xterm.
document.addEventListener(
  "keydown",
  (e) => {
    // Удержанный Enter не должен нажимать всё, на что по пути попадает фокус.
    if (e.repeat && e.key === "Enter" && (e.target as HTMLElement).matches("button")) e.preventDefault();
    if (inDialog() || !e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
    if (e.code === "KeyW") {
      // У окна нет кнопки закрытия, поэтому меню эту клавишу не обрабатывает.
      e.preventDefault();
      return void panel.collapse();
    }
    const run = shortcuts[e.code];
    if (!run) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.repeat) return;
    panel.open();
    run();
  },
  true,
);

document.addEventListener("keydown", (e) => {
  if (e.key !== "Tab" || e.metaKey || e.ctrlKey || e.altKey || e.defaultPrevented || (e.target as HTMLElement).closest(".screen")) return;
  e.preventDefault();
  cycleFocus(document.querySelector("dialog[open]") ?? document, e.shiftKey);
});

const arrows: Record<string, Direction> = { ArrowLeft: "left", ArrowRight: "right", ArrowUp: "up", ArrowDown: "down" };

document.addEventListener("keydown", (e) => {
  if (panel.mode() === "cap" || inDialog() || e.metaKey || e.ctrlKey || e.altKey || e.defaultPrevented) return;
  const target = e.target as HTMLElement;
  if (target.closest(".screen")) return;
  if (view) {
    if (e.key === "Escape" && !view.cancel()) back();
    return;
  }
  if (e.key === "Escape") return void panel.collapse();
  if (target === compose.input) {
    if (e.key === "ArrowUp" && !compose.input.value) {
      e.preventDefault();
      home.focusLast();
    }
    return;
  }
  const direction = arrows[e.key];
  if (direction && !target.matches("input, textarea")) {
    e.preventDefault();
    if (!home.move(direction) && direction === "down") compose.input.focus();
  } else if (e.key === " " && target.closest(".pj .open")) {
    const card = current.cards.find((c) => c.id === target.dataset.id);
    if (card?.group !== "review") return;
    e.preventDefault();
    void review(card.id);
  }
});

// Системное меню страницы («Перезагрузить» и подобное) чужое. В полях и для выделенного текста оно нужно.
document.addEventListener("contextmenu", (e) => {
  const target = e.target as HTMLElement;
  if (!target.closest("input, textarea, .screen") && getSelection()?.isCollapsed !== false) e.preventDefault();
});

window.addEventListener("focus", reviewOpened);
// Окно спрятали: признака записи не видно, поэтому и слушать нельзя.
document.addEventListener("visibilitychange", () => document.hidden && panel.collapse());

void onVoiceKey(() => {
  // Под открытым диалогом поля не видно, поэтому новую запись там не начинаем. Идущую закончить можно.
  if (inDialog() && !dictation.active) return;
  panel.open();
  dictation.press();
});

/** Столько без нажатий, чтобы не прервать того, кто печатает. */
const QUIET_MS = 3000;
let typedAt = -Infinity;
document.addEventListener("keydown", () => (typedAt = performance.now()), true);

let launching = true;
let offered = false;
/** Один раз за запуск спрашивает, чем распознавать голос. Чужих запросов и набранного не перебивает. */
function offerVoice() {
  if (offered || !current.loaded || !voiceModels.unasked) return;
  const atLaunch = launching;
  launching = false;
  // Сама панель раскрывается только при запуске. Потом ждём, когда человек откроет её сам.
  if (panel.mode() === "cap" ? !atLaunch : panel.mode() !== "home") return;
  const focused = document.activeElement;
  const busy = current.cards.some(isAsking) || inDialog() || dictation.active || compose.choosing || compose.input.value !== ""
    || performance.now() - typedAt < QUIET_MS || (focused instanceof HTMLInputElement && focused.value !== "")
    || document.querySelector("[role=menu]:not([hidden])");
  if (busy) return;
  offered = true;
  panel.open();
  voiceModels.open();
}

setInterval(() => {
  offerVoice();
  if (document.hidden) return;
  const now = Date.now();
  if (panel.mode() === "project") view?.tick(now);
  else if (panel.mode() === "home") home.tick(now);
  else spill.tick();
}, 1000);

document.documentElement.lang = language;
void setLanguage(language).catch(console.error);
render(current);
await onSnapshot(render);
const reopened = reopening();
if (reopened) panel.open();
try {
  render(await getSnapshot());
  if (reopened) openSettings();
} catch (error) {
  render({ ...current, error: errorText(error) });
}
