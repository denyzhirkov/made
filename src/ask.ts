import { answer, decide } from "./api.ts";
import type { Ask, Question, Snapshot } from "./api.ts";
import { el, errorText, isEnter, setText } from "./dom.ts";
import { reveal } from "./format.ts";
import { askTitle } from "./projects.ts";
import { createGuard } from "./guard.ts";
import { strings } from "./strings.ts";

/** Живёт дольше экрана: начатый ответ не пропадёт, если уйти и вернуться. */
interface State {
  /** Проект и, если сессий несколько, её имя. К концу запроса карточки уже может не быть. */
  place: string;
  title: string;
  busy: boolean;
  sent: boolean;
  problem: string;
  /** Запрос пережил ошибку: она видна в карточке, отдельно о ней говорить не нужно. */
  outlived: boolean;
  failedAt: number;
  reason: string;
  /** Отказали там, где причины не видно: ушёл отказ без неё. */
  unsent: string;
  chosen: string[][];
  own: string[];
}

const states = new Map<string, State>();
/** Один запрос бывает и на главной, и на экране проекта: оба показывают, что ответ ушёл. */
const listeners = new Set<() => void>();
const changed = () => listeners.forEach((run) => run());
export const watchAsks = (run: () => void) => void listeners.add(run);
/** Человек своё сделал: ответ отправляется или уже отправлен. */
export const isReplied = (id: string) => states.get(id)?.busy || isAnswered(id);
/** Ответ принят, хотя в снимке запрос ещё может быть открыт. */
export const isAnswered = (id: string) => states.get(id)?.sent === true;

/** Где остался ответ, который ещё не ушёл: начатый текст или сама отправка. */
export const unsentAsk = () => [...states.values()]
  .find((s) => s.busy || s.unsent || (!s.sent && [...s.chosen.flat(), ...s.own, s.reason].some((text) => text.trim())))?.place ?? null;

/** Настолько снимок может отстать от ответа на команду: в нём запрос ещё открыт. */
const LAG_MS = 1000;

/** Ещё раз пройти по запросам последнего снимка: ответ мог прийти позже, чем запрос исчез. */
let sweep = () => {};

/** Запрос исчез, а с ним и карточка: непринятый ответ (`problem`) и неотправленный текст показываем отдельно. */
export function forgetAsks(snapshot: Snapshot, onLost: (place: string, title: string, problem: string, text: string) => void) {
  const open = new Set(Object.values(snapshot.activity).flatMap((a) => a.asks.map((ask) => ask.id)));
  for (const [id, state] of states) {
    if (open.has(id) && state.problem && performance.now() - state.failedAt > LAG_MS) state.outlived = true;
  }
  sweep = () => {
    for (const [id, state] of states) {
      if (open.has(id) || state.busy) continue;
      states.delete(id);
      const problem = state.outlived ? "" : state.problem;
      const text = state.sent ? state.unsent : [...state.own, state.reason].map((t) => t.trim()).filter(Boolean).join("\n");
      if (problem || text) onLost(state.place, state.title, problem, text);
    }
  };
  sweep();
}

/** Столько помещается на главной целиком. Длиннее читают на экране проекта. */
const isShort = (text: string, chars: number, lines: number) => text.length <= chars && text.split("\n").length <= lines;

export function fitsHome(ask: Ask): boolean {
  if (ask.kind === "permission") return isShort(ask.title, 160, 2) && isShort(ask.detail, 360, 5);
  const [first, ...rest] = ask.questions;
  return !!first && !rest.length && !first.multiple && isShort(first.text, 200, 3) && first.options.length <= 5
    && first.options.every((o) => isShort(o, 60, 1));
}

const title = (text: string) => el("p", { className: `q ${text.length > 90 ? "long" : ""}`, textContent: reveal(text) });
const button = (text: string, primary: boolean, onclick: () => void) =>
  el("button", { type: "button", className: primary ? "b p" : "b", textContent: text, onclick });

export function createAsk(ask: Ask, options: {
  place: string;
  /** На главной только то, на что можно ответить сразу. */
  compact: boolean;
  /** Кто спрашивает, если это не главный агент. */
  agent: string | null;
  more: number;
  onOpen: () => void;
  /** Карточка у капсулы: вместо поля кнопка, `fits: false` — целиком не поместилось. */
  spill?: { fits: boolean; onWrite: () => void } | undefined;
}) {
  const state: State = states.get(ask.id) ?? {
    place: options.place, title: reveal(askTitle(ask)), busy: false, sent: false, problem: "", outlived: false, failedAt: 0, reason: "", unsent: "",
    chosen: ask.kind === "question" ? ask.questions.map(() => []) : [],
    own: ask.kind === "question" ? ask.questions.map(() => "") : [],
  };
  states.set(ask.id, state);

  const note = el("p", { className: "note", role: "status" });
  // Стоит отдельно от решений: следующее нажатие на то же место не должно разрешить.
  // Двойной щелчок пролистнул бы непрочитанное.
  const readOn = el("button", { type: "button", className: "lk read-on", textContent: strings.readOn, onclick: (e: MouseEvent) => void (e.detail > 1 || guard.readOn()) });
  const root = el("section", { className: "ask", ariaLabel: strings.askLabel });
  const hint = el("p", { className: "from" });
  /** Меняется, пока человек печатает: из-за нового запроса поле не должно пересобираться. */
  function setHint(agent: string | null, more: number) {
    setText(hint, [agent && strings.asks(reveal(agent)), more > 0 && strings.moreAsks(more)].filter(Boolean).join(", "));
  }
  setHint(options.agent, options.more);

  // Решение доступно, только когда на экране побывали и начало, и конец вопроса.
  const marks = [el("i", { className: "edge" }), el("i", { className: "edge" })] as const;
  const decidable = (!options.compact || fitsHome(ask)) && options.spill?.fits !== false;
  const guard = createGuard(root, decidable ? [...marks] : [], () => refresh(), !!options.spill);

  async function send(run: () => Promise<void>) {
    if (state.busy || state.sent) return;
    state.busy = true;
    state.problem = "";
    state.outlived = false;
    changed();
    try {
      await run();
      state.sent = true;
    } catch (error) {
      state.problem = errorText(error);
      state.failedAt = performance.now();
    } finally {
      state.busy = false;
      changed();
      sweep();
    }
  }

  /** Тот же вопрос бывает на двух экранах: набранное видно на обоих, иначе ушло бы то, чего человек не видит. */
  const fields: [HTMLInputElement, () => string][] = [];

  function refresh() {
    root.classList.toggle("locked", state.busy || state.sent);
    fields.forEach(([input, value]) => input.value !== value() && (input.value = value()));
    for (const control of root.querySelectorAll<HTMLButtonElement | HTMLInputElement>(".bt button, .own input")) {
      control.disabled = state.busy || state.sent;
    }
    note.classList.toggle("error", !!state.problem);
    note.textContent = state.busy ? strings.sending
      : state.sent ? strings.askSent
      : state.problem || (guard.unread() ? strings.readToEnd : "");
    // Вопросы прокручиваются вместе со страницей, кнопка под ними не нужна.
    const hide = ask.kind === "question" || !guard.unread() || state.busy || state.sent;
    if (hide && document.activeElement === readOn) root.querySelector<HTMLElement>(".cmd-area")?.focus({ preventScroll: true });
    readOn.hidden = hide;
    if (ask.kind === "question") refreshChoices();
  }
  let refreshChoices = () => {};

  if (!decidable) {
    const text = ask.kind === "permission" ? ask.title : (ask.questions[0]?.text ?? "");
    root.append(
      ...(isShort(text, 160, 2) ? [title(text)] : [title(strings.longAsk)]),
      el("p", { className: "cmd", textContent: ask.kind === "permission" ? strings.longCommand : strings.manyQuestions(ask.questions.length) }),
      el("div", { className: "bt open" }, button(options.spill ? strings.open : strings.readAndDecide, true, options.onOpen)),
    );
  } else if (ask.kind === "permission") root.append(...permission(ask));
  else root.append(...questions(ask.questions));
  root.append(el("div", { className: "after" }, readOn, note));

  function permission({ id, tool, title: text, detail }: Extract<Ask, { kind: "permission" }>) {
    const reason = el("input", { type: "text", spellcheck: false, autocomplete: "off", placeholder: strings.reason, ariaLabel: strings.reason, value: state.reason });
    reason.addEventListener("input", () => (state.reason = reason.value));
    fields.push([reason, () => state.reason]);
    const deny = () => void send(async () => {
      const text = state.reason.trim();
      await decide(id, false, (!options.compact && text) || undefined);
      if (options.compact) state.unsent = text;
    });
    const form = el("form", { className: "own" }, reason);
    submitOnEnter(form, reason, deny);
    const buttons = el("div", { className: "bt" },
      button(strings.allow, true, () => void send(() => decide(id, true))),
      button(strings.deny, false, deny),
    );
    if (!options.compact) buttons.append(form);
    const brief = isShort(text, 200, 3);
    return [
      title(brief ? text || strings.permissionFallback(tool) : strings.permissionFallback(tool)),
      hint,
      // Длинное прокручивается внутри своей области, кнопки всегда на виду.
      el("div", { className: "cmd-area", tabIndex: options.compact ? -1 : 0, role: "group", ariaLabel: strings.commandLabel },
        marks[0],
        ...(brief ? [] : [el("p", { className: "cmd", textContent: reveal(text) })]),
        el("p", { className: "cmd mono" }, el("span", { className: "tool", textContent: reveal(tool) }), " ", reveal(detail)),
        marks[1],
      ),
      buttons,
    ];
  }

  function questions(list: Question[]) {
    const single = list.length === 1 && !list[0]!.multiple;
    const values = () => list.map((q, i) => {
      const own = state.own[i]!.trim();
      return q.multiple ? [...state.chosen[i]!, ...(own ? [own] : [])].join(", ") : own || (state.chosen[i]![0] ?? "");
    });
    const submit = () => {
      if (values().every(Boolean)) void send(() => answer(ask.id, values()));
    };
    const send1 = button(strings.answer, true, submit);
    send1.classList.add("send");
    const pills: { node: HTMLButtonElement; at: number; option: string }[] = [];
    const blocks = list.map((q, at) => {
      const own = el("input", { type: "text", spellcheck: false, autocomplete: "off", placeholder: strings.ownAnswer, ariaLabel: `${strings.ownAnswer}: ${q.text}`, value: state.own[at]! });
      own.addEventListener("input", () => {
        state.own[at] = own.value;
        if (!q.multiple && own.value.trim()) state.chosen[at] = [];
        changed();
      });
      fields.push([own, () => state.own[at]!]);
      const form = el("form", { className: "own" }, own);
      submitOnEnter(form, own, submit);
      const row = el("div", { className: "bt" }, ...q.options.map((option) => {
        const node = button(reveal(option), single, () => {
          if (single) {
            state.own[at] = "";
            state.chosen[at] = [option];
            return submit();
          }
          const has = state.chosen[at]!.includes(option);
          state.chosen[at] = q.multiple
            ? has ? state.chosen[at]!.filter((o) => o !== option) : [...state.chosen[at]!, option]
            : has ? [] : [option];
          if (!q.multiple) state.own[at] = "";
          changed();
        });
        if (!single) pills.push({ node, at, option });
        return node;
      }), ...(options.spill ? [button(strings.ownAnswer, false, options.spill.onWrite)] : []), form, ...(single ? [send1] : []));
      return el("div", { className: "question" }, title(q.text), ...(q.multiple ? [el("p", { className: "from", textContent: strings.multiple })] : []), row);
    });
    refreshChoices = () => {
      for (const { node, at, option } of pills) node.ariaPressed = String(state.chosen[at]!.includes(option));
      const ready = values().every(Boolean) && (!single || !!state.own[0]!.trim());
      send1.disabled = !ready || state.busy || state.sent;
    };
    return [marks[0], hint, ...blocks, marks[1], ...(single ? [] : [el("div", { className: "bt" }, send1)])];
  }

  function submitOnEnter(form: HTMLFormElement, input: HTMLInputElement, run: () => void) {
    form.addEventListener("submit", (e) => {
      e.preventDefault();
      run();
    });
    input.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && (!isEnter(e) || e.repeat)) e.preventDefault();
    });
  }

  listeners.add(refresh);
  refresh();
  return {
    root,
    update(place: string, agent: string | null, more: number) {
      state.place = place;
      setHint(agent, more);
    },
    dispose() {
      listeners.delete(refresh);
      guard.dispose();
    },
  };
}

export type AskView = ReturnType<typeof createAsk>;

/** Держит на экране один запрос, пока он открыт, и не пересобирает его, когда приходят другие. */
export function createAskSlot(compact: boolean, onWrite?: () => void) {
  const root = el("div", { className: "ask-slot" });
  let shown = "";
  let key = "";
  let view: AskView | null = null;
  return {
    root,
    show(place: string, asks: Ask[], agentName: (id: string) => string | null, onOpen: () => void, fits = true) {
      const ask = asks.find((a) => a.id === shown) ?? asks[0];
      shown = ask?.id ?? "";
      const next = ask ? JSON.stringify([ask, fits]) : "";
      const agent = ask ? agentName(ask.agentId) : null;
      if (next !== key) {
        key = next;
        view?.dispose();
        view = ask ? createAsk(ask, { place, compact, agent, more: asks.length - 1, onOpen, spill: onWrite && { fits, onWrite } }) : null;
        root.replaceChildren(...(view ? [view.root] : []));
      } else view?.update(place, agent, asks.length - 1);
      return view !== null;
    },
    dispose: () => view?.dispose(),
  };
}
