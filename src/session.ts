import { hideSessions, stopSession } from "./api.ts";
import type { Activity, Ask, Card, Snapshot } from "./api.ts";
import { createAskSlot } from "./ask.ts";
import { createBypass } from "./bypass.ts";
import { createDrop, setDrop } from "./drops.ts";
import { el, errorText, setText } from "./dom.ts";
import { createFlow } from "./flow.ts";
import { tilde } from "./format.ts";
import { phrase } from "./phrase.ts";
import { askerName, placeOf, arrangeHome, groupProjects, liveAgents, toneOf } from "./projects.ts";
import type { ProjectGroup } from "./projects.ts";
import { canHide, canStop, identity, isAsking, nextAsking } from "./state.ts";
import { strings } from "./strings.ts";
import { createTerminal } from "./terminal.ts";
import { isClipped, setHint } from "./tip.ts";
import { pieces } from "./typed.ts";

/** Строка ввода самого агента, в его терминале. */
export interface Inlet {
  /** Место, куда попадёт вставленное: его подсвечивают. */
  root: HTMLElement;
  /** Почему вставить нельзя, если это уже известно. */
  refusal(): string | null;
  /** Показывает терминал и ставит в него фокус. */
  focus(): void;
  /** Вставляет, как только терминал готов, но не отправляет. Возвращает то, что не вставилось, и причину. */
  insert(text: string): Promise<{ why: string; rest: string } | null>;
}

/** Экран поверх главной: сессия проекта или подтверждение доверия. */
export interface View {
  root: HTMLElement;
  /** Правый край шапки: здесь микрофон и ход записи. */
  tools: HTMLElement;
  /** `null`: терминала этой сессии здесь нет. */
  inlet: Inlet | null;
  cardId: string | null;
  /** Если у карточки она стала другой, экран строят заново. */
  identity: string | null;
  /** Вызвать, когда `root` уже в документе. */
  mount(): void;
  update(snapshot: Snapshot): void;
  tick(now: number): void;
  /** Панель снова раскрыли. */
  reveal(): void;
  focusTerminal(): void;
  /** Фокус, с которым экран встречает человека. */
  focus(): void;
  askStop(): void;
  /** `true`, если Esc уже отработал внутри и закрывать вид не нужно. */
  cancel(): boolean;
  dispose(): void;
}

export function backButton(onBack: () => void) {
  const node = el("button", { type: "button", className: "lk back", textContent: strings.allProjects, onclick: onBack });
  setHint(node, () => ({ dim: "⌘[" }));
  return node;
}

/** Больше капель в шапку не помещается, остальные видны на главной. */
const MAX_OTHERS = 6;

export function createSession(
  initial: Card,
  options: {
    onBack: () => void;
    onNext: () => void;
    onOpen: (id: string) => void;
    onHooks: () => void;
    /** В терминал вставляют файлы или картинку. */
    onFiles: () => void;
    /** Ошибка, пришедшая после ухода с экрана. */
    onLateError: (message: string) => void;
  },
): View {
  let card = initial;
  let activity: Activity | undefined;
  let project: ProjectGroup | undefined;
  let gone = false;
  let disposed = false;
  const { id, shortId, projectPath } = card;

  const drop = createDrop(projectPath, "idle");
  const name = el("h1", { className: "el" });
  const state = el("span", { className: "state num" });
  const by = el("span", { className: "by", hidden: true });
  const bypass = createBypass();
  const task = el("p", { className: "el" });
  const next = el("button", { type: "button", className: "lk next", onclick: options.onNext, hidden: true });
  const stopArea = el("div", { className: "stop" });
  const others = el("span", { className: "oth" });
  const toggle = el("button", { type: "button", className: "lk", onclick: () => showTerminal(!onTerminal) });
  setHint(next, () => ({ dim: "⌘J" }));
  setHint(toggle, () => ({ dim: "⌘T" }));
  setHint(task, () => ({ text: isClipped(task) ? card.name : "", dim: tilde(projectPath) }));
  setHint(name, () => (isClipped(name) ? { text: name.textContent } : null));
  const back = backButton(options.onBack);
  const tools = el("div", { className: "tools" }, others, stopArea, toggle, back);
  const header = el("header", { className: "ph" },
    drop, el("div", { className: "names" }, el("div", {}, name, state, bypass, by), task), tools);
  const sessions = el("nav", { className: "sessions", ariaLabel: strings.sessionsLabel });
  const row = el("div", { className: "row" }, sessions, next);

  const slot = createAskSlot(false);
  const notice = el("section", { className: "notice" });
  const flow = createFlow();
  const tasks = el("div");
  const files = el("div");
  const side = el("aside", { className: "side" }, tasks, files);
  const body = el("div", { className: "body" }, slot.root, notice, flow.root);
  body.dataset.clip = "";
  const root = el("main", { className: "session" }, header, row, body, side);

  const terminal = card.kind === "background" && shortId ? createTerminal({ kind: "session", shortId }, { onFiles: options.onFiles }) : null;
  if (terminal) body.append(terminal.root);
  let onTerminal = terminal !== null;
  let asked = false;
  /** Всё, чего сессия сейчас ждёт от человека. */
  let calls: string[] = [];

  /** Почему в терминал сейчас ничего не вставить. */
  function refusal(): string | null {
    if (disposed) return strings.screenClosed;
    // В окне разрешения текст мог бы выбрать ответ.
    if (isAsking(card) || activity?.asks.length) {
      return strings.typeWaiting(strings.needs[card.phase.kind === "waiting" ? card.phase.reason : "unspecified"]);
    }
    return terminal?.running ? null : strings.terminalNotOpen;
  }

  /** Вставки идут по одной, чтобы их куски не перемешались. */
  let queue: Promise<unknown> = Promise.resolve();
  function insert(text: string) {
    const result = queue.then(() => insertNow(pieces(text)));
    queue = result;
    return result;
  }

  async function insertNow(left: string[]) {
    while (left.length) {
      const why = refusal();
      if (why) return { why, rest: left.join("").trimEnd() };
      showTerminal(true, false);
      if (await terminal!.insert(left[0]!)) left.shift();
      else await terminal!.settled();
    }
    // Человек уже занят другим: его следующий Enter не должен отправить вставленное.
    if (document.activeElement === document.body) terminal!.focus();
    return null;
  }

  /** То, что нельзя увидеть или сделать отсюда, и что с этим можно сделать. */
  function renderNotice() {
    // Ни хуки Claude Code, ни `/bg` сессии Codex не помогут.
    const codex = card.provider === "codex";
    const key = JSON.stringify([gone, card.phase, card.group, card.alive, activity?.summary, !!activity, asked, onTerminal]);
    if (notice.dataset.key === key) return;
    notice.dataset.key = key;
    const text = (value: string, className = "") => el("p", { className, textContent: value });
    const parts: Node[] = [];
    if (gone) parts.push(text(card.kind === "interactive" && !codex ? strings.interactiveGone : strings.gone));
    else if (isAsking(card) && !asked) {
      parts.push(
        text(`${strings.asksFor} ${strings.needs[card.phase.kind === "waiting" ? card.phase.reason : "unspecified"]}`, "q"),
        text(terminal ? strings.askInTerminal : strings.answerInYourTerminal, "hint"),
      );
    } else if (activity?.summary && !asked && !onTerminal) parts.push(text(activity.summary, "summary"));
    if (!gone && !activity) {
      if (card.kind === "interactive") {
        if (!codex) parts.push(text(strings.noHooks, "hint"), el("div", { className: "bt" },
          el("button", { type: "button", className: "b", textContent: strings.connectHooks, onclick: options.onHooks })));
      } else if (!terminal) parts.push(text(strings.noShortId(strings.providers[card.provider]), "hint"));
      else if (!onTerminal) parts.push(text(strings.noSteps, "hint"));
    }
    if (!gone && card.kind === "interactive" && codex) parts.push(text(strings.codexInteractive, "hint"));
    else if (!gone && card.kind === "interactive") {
      const [before, command, after] = strings.interactiveHint;
      parts.push(el("p", { className: "hint" }, before, el("code", { textContent: command }), after));
    }
    notice.replaceChildren(...parts);
  }

  function renderSide() {
    const list = activity?.tasks ?? [];
    const changed = activity?.files ?? [];
    const key = JSON.stringify([list, changed]);
    root.classList.toggle("wide", onTerminal || (!list.length && !changed.length));
    if (side.dataset.key === key) return;
    side.dataset.key = key;
    const done = list.filter((t) => t.state === "done").length;
    tasks.replaceChildren(...(list.length ? [
      el("h2", {}, strings.tasks, el("span", { className: "num", textContent: strings.doneOf(done, list.length) })),
      el("ul", {}, ...list.map((t) => el("li", { className: `td ${t.state}` }, t.text,
        el("span", { className: "visually-hidden", textContent: `, ${strings.taskStates[t.state]}` })))),
    ] : []));
    files.replaceChildren(...(changed.length ? [
      el("h2", { textContent: strings.changed }),
      el("ul", {}, ...changed.map((f) => {
        const line = el("li", { className: "fl mono" }, el("bdi", { textContent: f }));
        setHint(line, () => (isClipped(line) ? { text: f } : null));
        return line;
      })),
    ] : []));
  }

  function renderSwitches(groups: ProjectGroup[], snapshot: Snapshot) {
    const key = JSON.stringify(groups.map((g) => [g.path, g.name, g.tone, g.live, g.cards.map((c) => [c.id, c.name, toneOf(c), c.group])]));
    if (sessions.dataset.key === key) return;
    sessions.dataset.key = key;
    const focused = (document.activeElement as HTMLElement | null)?.dataset.go;
    const own = project?.cards ?? [];
    // Порядок по времени запуска: по срочности кнопки прыгали бы под курсором.
    const sorted = own.toSorted((a, b) => (a.startedAt ?? 0) - (b.startedAt ?? 0));
    sessions.replaceChildren(...(own.length > 1 ? sorted.map((c) => {
      const label = el("span", { className: "el", textContent: c.name || strings.untitled });
      const node = el("button", { type: "button", onclick: () => c.id !== id && options.onOpen(c.id) },
        createDrop(`${projectPath}#${c.id}`, toneOf(c), { from: projectPath }),
        label,
        el("span", { className: "visually-hidden", textContent: `, ${phrase(c, Date.now())}` }));
      setHint(node, () => ({ text: isClipped(label) ? c.name : "", dim: phrase(c, Date.now()) }));
      node.ariaCurrent = String(c.id === id);
      node.dataset.go = c.id;
      return node;
    }) : []));
    const { hero, field } = arrangeHome(groups);
    others.replaceChildren(...[...(hero ? [hero] : []), ...field].filter((g) => g.path !== projectPath).slice(0, MAX_OTHERS).map((g) => {
      const label = `${g.name}, ${phrase(g.lead, Date.now())}`;
      const node = el("button", { type: "button", ariaLabel: label, onclick: () => options.onOpen(g.lead.id) },
        createDrop(g.path, g.tone, { live: g.live }));
      setHint(node, () => ({ text: g.name, dim: phrase(g.lead, Date.now()) }));
      node.dataset.go = g.lead.id;
      return node;
    }));
    if (focused) root.querySelector<HTMLElement>(`[data-go="${CSS.escape(focused)}"]`)?.focus();
    const other = nextAsking(snapshot.cards, id);
    next.hidden = !other;
    if (other?.phase.kind === "waiting") {
      const label = groups.find((g) => g.path === other.projectPath)?.name ?? other.project;
      setText(next, `${label} ${strings.waits} ${strings.needs[other.phase.reason]}`);
    }
    // Место остаётся занятым: полоска не должна сдвигать вопрос под курсором.
    row.classList.toggle("empty", own.length < 2 && !other);
    row.classList.toggle("solo", own.length < 2);
  }

  function showTerminal(value: boolean, focused = true) {
    if (!terminal || onTerminal === value) return;
    onTerminal = value;
    renderPane();
    renderNotice();
    renderSide();
    view.tick(Date.now());
    if (!value) return void toggle.focus();
    if (terminal.opened) terminal.reveal();
    else if (card.alive) terminal.open();
    if (focused) terminal.focus();
  }

  function renderPane() {
    if (terminal) terminal.root.hidden = !onTerminal;
    root.classList.toggle("on-terminal", onTerminal);
    toggle.hidden = !terminal;
    setText(toggle, onTerminal ? strings.agents : strings.terminalTab);
    // Рядом с терминалом карточка прокручивается сама, а не вместе с экраном.
    if (onTerminal) slot.root.dataset.clip = "";
    else delete slot.root.dataset.clip;
    flow.root.hidden = onTerminal || !activity?.agents.length;
  }

  let stopMode: "idle" | "ask" | "busy" = "idle";
  let returnFocus: HTMLElement | null = null;

  /** Живую останавливают, законченную убирают с экрана. */
  const hideable = () => !gone && canHide(card);
  const stoppable = () => !gone && (canStop(card) || canHide(card));
  let shownFor = false;

  function renderStop(problem = "") {
    root.classList.toggle("stopping", stopMode !== "idle" || !!problem);
    stopArea.hidden = stopMode === "idle" && !stoppable() && !problem;
    shownFor = hideable();
    if (stopMode === "idle") {
      const ask = el("button", { type: "button", className: "lk", textContent: hideable() ? strings.hide : strings.stop, onclick: askStop });
      setHint(ask, () => ({ dim: hideable() ? strings.hideHint : "⌘." }));
      stopArea.replaceChildren(
        ...(problem ? [el("span", { className: "error", role: "alert", textContent: problem })] : []),
        ask,
      );
      return;
    }
    if (hideable() && stopMode === "ask") {
      const over = (project?.cards ?? []).filter(canHide).map((c) => c.id);
      const button = (textContent: string, onclick: () => void) => el("button", { type: "button", className: "b", textContent, onclick });
      const one = button(over.length > 1 ? strings.hideOne : strings.hide, () => void hide([id]));
      stopArea.replaceChildren(
        el("span", { role: "status", textContent: strings.hideQuestion }),
        one,
        ...(over.length > 1 ? [button(strings.hideAll(over.length), () => void hide(over))] : []),
        button(strings.no, cancelStop),
      );
      return void one.focus();
    }
    const yes = el("button", { type: "button", className: "b", textContent: strings.stop, onclick: () => void stop() });
    const no = el("button", { type: "button", className: "b", textContent: strings.no, onclick: cancelStop });
    yes.disabled = no.disabled = stopMode === "busy";
    stopArea.replaceChildren(
      el("span", { role: "status", textContent: stopMode === "busy" ? strings.stopping : strings.stopQuestion }),
      yes,
      no,
    );
    yes.focus();
  }

  function askStop() {
    if (stopMode !== "idle" || !stoppable()) return;
    returnFocus = document.activeElement as HTMLElement | null;
    stopMode = "ask";
    renderStop();
  }

  function cancelStop() {
    stopMode = "idle";
    renderStop();
    if (returnFocus?.isConnected) returnFocus.focus();
    else stopArea.querySelector("button")?.focus();
  }

  async function hide(ids: string[]) {
    for (const b of stopArea.querySelectorAll("button")) b.disabled = true;
    try {
      await hideSessions(ids);
      if (!disposed) options.onBack();
    } catch (error) {
      const problem = errorText(error);
      if (disposed) return options.onLateError(strings.hideFailed(card.project, problem));
      stopMode = "idle";
      renderStop(problem);
      focus();
    }
  }

  async function stop() {
    if (!shortId) return;
    stopMode = "busy";
    renderStop();
    let problem = "";
    try {
      await stopSession(shortId);
    } catch (error) {
      problem = errorText(error);
      if (disposed) options.onLateError(strings.stopFailed(card.project, problem));
    }
    stopMode = "idle";
    const idle = document.activeElement === document.body || stopArea.contains(document.activeElement);
    renderStop(problem);
    if (!disposed && idle) focus();
  }

  function focus() {
    // Ни одна кнопка решения фокус сама не получает. И Enter в терминале не должен ответить на вопрос, который ещё не прочитан.
    if (terminal && onTerminal && !activity?.asks.length) terminal.focus();
    else (terminal ? toggle : back).focus();
  }

  function watchCalls(asks: Ask[]) {
    const before = calls;
    calls = asks.map((ask) => ask.id);
    if (isAsking(card)) calls.push(JSON.stringify([card.phase, card.since]));
    if (!terminal || !onTerminal) return;
    // Нажатие, начатое до нового вопроса, не должно на него ответить.
    if (calls.some((call) => !before.includes(call))) terminal.reveal();
    // Вопрос решён, а его кнопка исчезла вместе с фокусом.
    else if (before.length && !calls.length && document.activeElement === document.body
      && !document.querySelector("dialog[open]") && root.checkVisibility({ visibilityProperty: true })) {
      terminal.reveal();
      terminal.focus();
    }
  }

  const view: View = {
    root,
    tools,
    inlet: terminal && {
      root: terminal.root,
      refusal,
      insert,
      focus() {
        showTerminal(true, false);
        terminal.focus();
      },
    },
    cardId: id,
    identity: identity(initial),
    mount() {
      // `claude attach` запустил бы завершённый процесс заново, это решает человек.
      if (terminal && !terminal.opened) terminal.offer(strings.terminalAsleep);
      focus();
    },
    update(snapshot) {
      const fresh = snapshot.cards.find((c) => c.id === id);
      gone = snapshot.loaded && !fresh;
      card = fresh ?? (gone ? { ...card, alive: false } : card);
      activity = snapshot.activity[id] ?? (gone ? activity && { ...activity, asks: [] } : undefined);
      const groups = groupProjects(snapshot);
      project = groups.find((g) => g.path === projectPath);
      setText(name, project?.name ?? card.project);
      setText(by, strings.providers[card.provider]);
      by.hidden = snapshot.providers.length < 2 && card.provider === "claude";
      setText(task, card.name || strings.untitled);
      setDrop(drop, projectPath, toneOf(card), liveAgents(card, activity));
      root.dataset.tone = toneOf(card);

      const { asks = [] } = activity ?? {};
      bypass.hidden = !activity?.bypass;
      asked = slot.show(project ? placeOf(project, card) : card.project, asks, (agent) => askerName(activity, agent), () => {});
      renderNotice();
      renderSide();
      renderSwitches(groups, snapshot);
      renderPane();
      watchCalls(asks);
      if (terminal && onTerminal && root.isConnected && !terminal.opened && card.alive) terminal.open();
      // Сессия ожила или закончилась: вопрос был уже не о том.
      if (stopMode === "ask" && shownFor !== hideable()) stopMode = "idle";
      if (stopMode === "idle" && (stopArea.hidden === stoppable() || shownFor !== hideable())) renderStop();
      view.tick(Date.now());
    },
    tick(now) {
      setText(state, gone ? strings.goneShort : phrase(card, now));
      if (activity?.agents.length && !onTerminal) flow.update(card, activity, now);
    },
    reveal() {
      if (onTerminal) terminal?.reveal();
    },
    focusTerminal() {
      if (onTerminal && terminal?.root.contains(document.activeElement)) showTerminal(false);
      else if (onTerminal) terminal?.focus();
      else showTerminal(true);
    },
    focus,
    askStop,
    cancel() {
      if (stopMode === "ask") cancelStop();
      else return false;
      return true;
    },
    dispose() {
      disposed = true;
      slot.dispose();
      terminal?.dispose();
    },
  };
  renderStop();
  return view;
}
