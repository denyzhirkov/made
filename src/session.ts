import { reply, startTask, stopSession } from "./api.ts";
import type { Activity, ApiError, Card, Snapshot } from "./api.ts";
import { createAskSlot } from "./ask.ts";
import { createDrop, setDrop } from "./drops.ts";
import { el, errorText, setText } from "./dom.ts";
import { createEntry, joinText } from "./entry.ts";
import type { Entry } from "./entry.ts";
import { createFlow } from "./flow.ts";
import { tilde } from "./format.ts";
import { phrase } from "./phrase.ts";
import { askerName, placeOf, arrangeHome, groupProjects, liveAgents, toneOf } from "./projects.ts";
import type { ProjectGroup } from "./projects.ts";
import { canReply, canStop, identity, isAsking, nextAsking } from "./state.ts";
import { strings } from "./strings.ts";
import { createTerminal } from "./terminal.ts";
import { isClipped, setHint } from "./tip.ts";

/** Экран поверх главной: сессия проекта или подтверждение доверия. */
export interface View {
  root: HTMLElement;
  /** Строка ввода, если писать отсюда можно. */
  entry: Entry | null;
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
  focusReply(): void;
  askStop(): void;
  /** `true`, если Esc уже отработал внутри и закрывать вид не нужно. */
  cancel(): boolean;
  dispose(): void;
}

const drafts = new Map<string, string>();
/** Ответы, доставку которых ещё не подтвердили. Живут дольше экрана: его могут закрыть и открыть снова. */
const inFlight = new Map<string, { text: string; result: Promise<boolean> }>();
let shownId: string | null = null;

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
    /** Ошибка, пришедшая после ухода с экрана. */
    onLateError: (message: string) => void;
  },
): View {
  let card = initial;
  let activity: Activity | undefined;
  let project: ProjectGroup | undefined;
  let gone = false;
  let opened = false;
  /** Следующая отправка начнёт новую сессию: эту продолжить нельзя. */
  let startFresh = false;
  /** Новая сессия, которую откроем, как только она появится в снимке. */
  let awaited: string | null = null;
  const { id, shortId, projectPath } = card;

  const drop = createDrop(projectPath, "idle");
  const name = el("h1", { className: "el" });
  const state = el("span", { className: "state num" });
  const by = el("span", { className: "by", hidden: true });
  const task = el("p", { className: "el" });
  const next = el("button", { type: "button", className: "lk next", onclick: options.onNext, hidden: true });
  const stopArea = el("div", { className: "stop" });
  const others = el("span", { className: "oth" });
  const toggle = el("button", { type: "button", className: "lk", onclick: () => showTerminal(!onTerminal) });
  setHint(next, () => ({ dim: "⌘J" }));
  setHint(toggle, () => ({ dim: "⌘T" }));
  setHint(task, () => ({ text: isClipped(task) ? card.name : "", dim: tilde(projectPath) }));
  setHint(name, () => (isClipped(name) ? { text: name.textContent } : null));
  const header = el("header", { className: "ph" },
    drop, el("div", { className: "names" }, el("div", {}, name, state, by), task),
    el("div", { className: "tools" }, others, stopArea, toggle, backButton(options.onBack)));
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

  const terminal = card.kind === "background" && shortId ? createTerminal({ kind: "session", shortId }) : null;
  const entry = terminal && shortId ? createReply(shortId) : null;
  if (terminal && entry) {
    body.append(terminal.root);
    root.append(entry.root);
  }
  let onTerminal = false;

  function createReply(target: string) {
    const created = createEntry({
      lead: el("span", { className: "lead" }, el("span", { className: "to", textContent: strings.to }), " ", el("b", { className: "el", textContent: card.project })),
      label: strings.reply,
      placeholder: strings.replyPlaceholder,
      submitLabel: strings.send,
      busyLabel: strings.sending,
      hint: "⏎",
      async onSubmit(text) {
        if (!startFresh && !canReply(card)) {
          // Фокус остаётся здесь: следующий Enter не должен одобрить запрос в терминале.
          const need = card.phase.kind === "waiting" ? card.phase.reason : "unspecified";
          created.status(strings.replyBlocked(strings.needs[need]), "error");
          return false;
        }
        const fresh = startFresh;
        startFresh = false;
        const working = card.phase.kind === "working";
        const result = deliver(text, async () => {
          if (fresh) awaited = await startTask(projectPath, text, card.provider);
          else await reply(target, text);
        });
        inFlight.set(id, { text, result });
        const sent = await follow(text, result);
        if (sent && fresh) created.status(strings.started(card.project));
        else if (sent && working) created.sent(text, strings.sentBusy);
        return sent;
      },
    });
    // Обычный ответ и подхваченный с прошлого экрана заканчиваются одинаково.
    const follow = async (text: string, result: Promise<boolean>) => {
      try {
        const sent = await result;
        created.sent(text, strings.sent);
        return sent;
      } catch (error) {
        if ((error as ApiError)?.code !== "no_transcript") throw error;
        created.status(strings.noTranscript, "error", {
          label: strings.sendToNew,
          run() {
            startFresh = true;
            void created.submit().finally(() => (startFresh = false));
          },
        });
        return false;
      }
    };
    const pending = inFlight.get(id);
    if (pending) void created.follow(pending.text, follow(pending.text, pending.result));
    created.input.addEventListener("input", () => created.status(""));
    return created;
  }

  async function deliver(text: string, send: () => Promise<void>) {
    try {
      await send();
      return true;
    } catch (error) {
      if (shownId !== id) {
        drafts.set(id, joinText(text, drafts.get(id) ?? ""));
        options.onLateError(strings.replyFailed(card.project, errorText(error)));
      }
      throw error;
    } finally {
      inFlight.delete(id);
    }
  }

  /** То, что нельзя увидеть или сделать отсюда, и что с этим можно сделать. */
  function renderNotice(asked: boolean) {
    // Ни хуки Claude Code, ни `/bg` сессии Codex не помогут.
    const codex = card.provider === "codex";
    const key = JSON.stringify([gone, card.phase, card.group, card.alive, activity?.summary, !!activity, asked]);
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
    } else if (activity?.summary && !asked) parts.push(text(activity.summary, "summary"));
    if (!gone && !activity) {
      if (card.kind === "interactive") {
        if (!codex) parts.push(text(strings.noHooks, "hint"), el("div", { className: "bt" },
          el("button", { type: "button", className: "b", textContent: strings.connectHooks, onclick: options.onHooks })));
      } else if (!terminal) parts.push(text(strings.noShortId(strings.providers[card.provider]), "hint"));
      else parts.push(text(strings.noSteps, "hint steps"));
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
    root.classList.toggle("wide", !list.length && !changed.length);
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

  function showTerminal(value: boolean) {
    if (!terminal || onTerminal === value) return;
    onTerminal = value;
    renderPane();
    if (!value) return void toggle.focus();
    // `claude attach` запустил бы завершённый процесс заново, это решает человек.
    if (!opened && card.alive) openTerminal();
    else if (!opened) terminal.offer(strings.terminalAsleep);
    else terminal.reveal();
    terminal.focus();
  }

  function renderPane() {
    if (terminal) terminal.root.hidden = !onTerminal;
    root.classList.toggle("on-terminal", onTerminal);
    toggle.hidden = !terminal;
    setText(toggle, onTerminal ? strings.agents : strings.terminalTab);
    flow.root.hidden = onTerminal || !activity?.agents.length;
  }

  let stopMode: "idle" | "ask" | "busy" = "idle";
  let returnFocus: HTMLElement | null = null;

  const stoppable = () => !gone && canStop(card);

  function renderStop(problem = "") {
    root.classList.toggle("stopping", stopMode !== "idle" || !!problem);
    stopArea.hidden = stopMode === "idle" && !stoppable() && !problem;
    if (stopMode === "idle") {
      const ask = el("button", { type: "button", className: "lk", textContent: strings.stop, onclick: askStop });
      setHint(ask, () => ({ dim: "⌘." }));
      stopArea.replaceChildren(
        ...(problem ? [el("span", { className: "error", role: "alert", textContent: problem })] : []),
        ask,
      );
      return;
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

  async function stop() {
    if (!shortId) return;
    stopMode = "busy";
    renderStop();
    let problem = "";
    try {
      await stopSession(shortId);
    } catch (error) {
      problem = errorText(error);
      if (shownId !== id) options.onLateError(strings.stopFailed(card.project, problem));
    }
    stopMode = "idle";
    const idle = document.activeElement === document.body || stopArea.contains(document.activeElement);
    renderStop(problem);
    if (shownId === id && idle) entry?.input.focus();
  }

  function openTerminal() {
    opened = true;
    terminal?.open();
  }

  function renderReply() {
    if (!entry) return;
    const blocked = !canReply(card);
    entry.root.classList.toggle("blocked", blocked);
    entry.input.placeholder = !blocked
      ? strings.replyPlaceholder
      : activity?.asks.length ? strings.answerAbove : strings.answerInTerminal;
  }

  const view: View = {
    root,
    entry,
    cardId: id,
    identity: identity(initial),
    mount() {
      shownId = id;
      // Не раньше: прежний экран этой же сессии сохраняет черновик, когда его убирают.
      if (entry && drafts.has(id)) {
        entry.addText(drafts.get(id)!);
        drafts.delete(id);
      }
      // Подробностей нет или вопрос виден только в терминале — сразу показываем терминал.
      if (terminal && (!activity || (isAsking(card) && !activity.asks.length))) {
        onTerminal = true;
        if (card.alive) openTerminal();
        else terminal.offer(strings.terminalAsleep);
      }
      renderPane();
      renderReply();
      // Ни одна кнопка решения фокус сама не получает. Терминал свои нажатия придерживает сам.
      if (!entry) root.querySelector<HTMLElement>(".back")?.focus();
      else if (canReply(card)) entry.input.focus();
      else if (onTerminal) terminal?.focus();
      else toggle.focus();
    },
    update(snapshot) {
      const started = awaited && snapshot.cards.find((c) => c.shortId === awaited);
      if (started) {
        awaited = null;
        // Уводим, только если человек остался здесь и не начал писать новое.
        if (shownId === id && !entry?.unsent()) queueMicrotask(() => options.onOpen(started.id));
      }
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
      const asked = slot.show(project ? placeOf(project, card) : card.project, asks, (agent) => askerName(activity, agent), () => {});
      renderNotice(asked);
      renderSide();
      renderSwitches(groups, snapshot);
      renderPane();
      if (terminal && onTerminal && root.isConnected && !opened && card.alive) openTerminal();
      if (stopMode === "idle" && stopArea.hidden === stoppable()) renderStop();
      view.tick(Date.now());
    },
    tick(now) {
      setText(state, gone ? strings.goneShort : phrase(card, now));
      if (activity?.agents.length && !onTerminal) flow.update(card, activity, now);
      renderReply();
    },
    reveal() {
      if (onTerminal) terminal?.reveal();
    },
    focusTerminal() {
      if (onTerminal && terminal?.root.contains(document.activeElement)) showTerminal(false);
      else if (onTerminal) terminal?.focus();
      else showTerminal(true);
    },
    focusReply: () => entry?.input.focus(),
    askStop,
    cancel() {
      if (stopMode === "ask") cancelStop();
      else return false;
      return true;
    },
    dispose() {
      shownId = null;
      const rest = entry?.unsent() ?? "";
      if (rest) drafts.set(id, joinText(drafts.get(id) ?? "", rest));
      slot.dispose();
      terminal?.dispose();
    },
  };
  renderStop();
  return view;
}
