import { pasteFiles } from "./api.ts";
import type { Found } from "./api.ts";
import { el, errorText, isEnter, isOnlyFiles, svg } from "./dom.ts";
import { fileName, isEmpty, joinDrafts, NOTHING } from "./draft.ts";
import type { Draft } from "./draft.ts";
import { tilde } from "./format.ts";
import { strings } from "./strings.ts";
import { setHint } from "./tip.ts";

export interface Action {
  label: string;
  run: () => void;
}

export interface Entry {
  root: HTMLFormElement;
  input: HTMLTextAreaElement;
  /** Само поле: набор, отправка и микрофон. Адресат и отметки снаружи. */
  well: HTMLElement;
  submit(): Promise<void>;
  /** Дописывает после уже набранного. Во время отправки ждёт её конца. */
  add(draft: Draft): void;
  addText(text: string): void;
  /** Прикладывает файлы, когда станут известны их пути. Отправка, начатая раньше, их дождётся. */
  attach(search: Promise<Found>): void;
  /** Ни набранного, ни приложенного, ни того, что сейчас отправляется. */
  readonly empty: boolean;
  status(text: string, tone?: "plain" | "error", action?: Action): void;
}

/** Файлы, путей которых ещё нет. `into`: отправка, частью которой они уже стали. */
interface Arrival {
  into: Draft | null;
  done: Promise<void>;
}

/** Строка ввода внизу окна: новая задача. Текст и файлы стираются только после успеха. */
export function createEntry(options: {
  lead: HTMLElement;
  label: string;
  placeholder: string;
  submitLabel: string;
  busyLabel: string;
  /** Клавиша, которую видно, пока строка пуста. */
  hint: string;
  /**
   * Получателя решает сразу, а файлы в `draft` все на месте только после `ready`.
   * Возвращает `false`, если написанное нужно оставить. Ошибку показывает сама строка.
   */
  onSubmit: (draft: Draft, ready: Promise<void>) => Promise<boolean>;
}): Entry {
  const statusText = el("span");
  const status = el("p", { className: "entry-status", role: "status" }, statusText);
  const chips = el("ul", { className: "chips", ariaLabel: strings.files, hidden: true });
  const input = el("textarea", { rows: 1, spellcheck: false, placeholder: options.placeholder, ariaLabel: options.label });
  const button = el("button", { type: "submit", className: "submit", textContent: options.submitLabel });
  const hint = el("kbd", { textContent: options.hint, ariaHidden: "true" });
  const well = el("div", { className: "well" }, input, hint, button);
  const root = el("form", { className: "entry" }, status, chips, options.lead, well);
  /** То, что сейчас отправляется. */
  let sending: Draft | null = null;
  let files: string[] = [];
  let queued = NOTHING;
  const arriving = new Set<Arrival>();

  const fit = () => {
    input.style.height = "auto";
    if (input.scrollHeight) input.style.height = `${input.scrollHeight}px`;
    root.classList.toggle("filled", input.value.trim() !== "" || files.length > 0 || arriving.size > 0 || sending !== null);
  };

  /** Отправляемое убрать уже нельзя, приложенное во время отправки ждёт следующего сообщения. */
  function renderFiles() {
    const waiting = sending ? queued.files : files;
    const nodes = [...(sending?.files ?? []).map((path) => chip(path)), ...waiting.map((path, at) => chip(path, () => remove(waiting, at)))];
    chips.replaceChildren(...nodes);
    chips.hidden = !nodes.length;
    fit();
  }

  function chip(path: string, onRemove?: () => void) {
    const node = el("li", { className: "chip" }, el("span", { className: "el", textContent: fileName(path) }));
    setHint(node, () => ({ dim: tilde(path) }));
    if (!onRemove) return node;
    const cross = svg("svg", { viewBox: "0 0 12 12", "aria-hidden": "true" });
    cross.append(svg("path", { d: "M2.5 2.5l7 7M9.5 2.5l-7 7" }));
    node.append(el("button", { type: "button", ariaLabel: strings.detach(fileName(path)), onclick: onRemove }, cross));
    return node;
  }

  function remove(from: string[], at: number) {
    const rest = from.filter((_, i) => i !== at);
    if (sending) queued = { ...queued, files: rest };
    else files = rest;
    renderFiles();
    // Фокус переходит на соседа, иначе Tab начал бы с начала окна.
    const buttons = chips.querySelectorAll("button");
    (buttons[Math.min(at, buttons.length - 1)] ?? input).focus();
  }

  const setSending = (draft: Draft | null) => {
    sending = draft;
    const value = draft !== null;
    input.readOnly = button.disabled = value;
    button.textContent = value ? options.busyLabel : options.submitLabel;
    root.classList.toggle("busy", value);
    root.ariaBusy = String(value);
  };

  const settle = async (ready: Promise<void>, result: Promise<boolean>) => {
    let sent = false;
    try {
      sent = await result;
      await ready;
    } catch (error) {
      sent = false;
      entry.status(errorText(error), "error");
    } finally {
      await ready.catch(() => {});
      if (sent) input.value = "";
      files = sent ? [] : sending!.files;
      setSending(null);
      const draft = queued;
      queued = NOTHING;
      entry.add(draft);
    }
  };

  /** Пути нашлись или нет. Отказ достаётся отправке, если файл уже её часть, иначе показываем его сразу. */
  async function receive(arrival: Arrival, search: Promise<Found>) {
    const found = await search.catch((error): Found => ({ paths: [], problem: errorText(error) }));
    const problem = found.problem ?? (found.paths.length ? null : strings.nothingToAttach);
    const draft = { text: "", files: found.paths };
    if (arrival.into) {
      arrival.into.files = joinDrafts(arrival.into, draft).files;
      if (problem) throw new Error(problem);
      return;
    }
    arriving.delete(arrival);
    entry.add(draft);
    if (problem) entry.status(problem, "error");
  }

  const entry: Entry = {
    root,
    input,
    well,
    async submit() {
      const draft: Draft = { text: input.value.trim(), files };
      if (sending || (isEmpty(draft) && !arriving.size)) return;
      entry.status("");
      const parts = [...arriving];
      arriving.clear();
      for (const part of parts) part.into = draft;
      const ready = Promise.allSettled(parts.map((part) => part.done)).then((all) => {
        const failed = all.find((one) => one.status === "rejected");
        if (failed) throw failed.reason;
      });
      const result = options.onSubmit(draft, ready);
      setSending(draft);
      renderFiles();
      void ready.catch(() => {}).then(renderFiles);
      await settle(ready, result);
    },
    add(draft) {
      if (sending) queued = joinDrafts(queued, draft);
      else ({ text: input.value, files } = joinDrafts({ text: input.value, files }, draft));
      renderFiles();
    },
    addText: (text) => entry.add({ text, files: [] }),
    attach(search) {
      const arrival: Arrival = { into: null, done: Promise.resolve() };
      arriving.add(arrival);
      arrival.done = receive(arrival, search);
      fit();
    },
    get empty() {
      return !input.value && !files.length && !arriving.size && !sending && isEmpty(queued);
    },
    status(text, tone = "plain", action) {
      statusText.textContent = text;
      status.classList.toggle("error", tone === "error");
      status.replaceChildren(statusText);
      if (action) status.append(" ", el("button", { type: "button", className: "lk", textContent: action.label, onclick: action.run }));
    },
  };

  input.addEventListener("input", fit);
  input.addEventListener("paste", (e) => {
    if (!isOnlyFiles(e)) return;
    e.preventDefault();
    entry.attach(pasteFiles());
  });
  new ResizeObserver(fit).observe(root);
  input.addEventListener("keydown", (e) => {
    if (!isEnter(e) || e.shiftKey) return;
    e.preventDefault();
    if (!e.repeat && !sending) root.requestSubmit();
  });
  root.addEventListener("submit", (e) => {
    e.preventDefault();
    void entry.submit();
  });
  return entry;
}
