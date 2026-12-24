import { el, errorText, isEnter } from "./dom.ts";
import { strings } from "./strings.ts";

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
  /** Показывает отправку, начатую раньше на другом экране. */
  follow(text: string, result: Promise<boolean>): Promise<void>;
  /** Дописывает после уже набранного. Во время отправки ждёт её конца. */
  addText(text: string): void;
  /** Набранное, но не отправленное. То, что сейчас отправляется, сюда не входит. */
  unsent(): string;
  status(text: string, tone?: "plain" | "error", action?: Action): void;
  /** Что человек отправил и что с этим стало. */
  sent(said: string, note: string): void;
}

export const joinText = (first: string, second: string) => [first, second].filter(Boolean).join("\n");

/** Строка ввода внизу окна: новая задача или ответ. Текст стирается только после успеха. */
export function createEntry(options: {
  lead: HTMLElement;
  label: string;
  placeholder: string;
  submitLabel: string;
  busyLabel: string;
  /** Клавиша, которую видно, пока строка пуста. */
  hint: string;
  /** Возвращает `false`, если текст нужно оставить. Ошибку показывает сама строка. */
  onSubmit: (text: string) => Promise<boolean>;
}): Entry {
  const statusText = el("span");
  const status = el("p", { className: "entry-status", role: "status" }, statusText);
  const input = el("textarea", { rows: 1, spellcheck: false, placeholder: options.placeholder, ariaLabel: options.label });
  const button = el("button", { type: "submit", className: "submit", textContent: options.submitLabel });
  const hint = el("kbd", { textContent: options.hint, ariaHidden: "true" });
  const well = el("div", { className: "well" }, input, hint, button);
  const root = el("form", { className: "entry" }, status, options.lead, well);
  let busy = false;
  let queued = "";

  const fit = () => {
    input.style.height = "auto";
    if (input.scrollHeight) input.style.height = `${input.scrollHeight}px`;
    root.classList.toggle("filled", input.value.trim() !== "");
  };

  const setBusy = (value: boolean) => {
    busy = input.readOnly = button.disabled = value;
    button.textContent = value ? options.busyLabel : options.submitLabel;
    root.classList.toggle("busy", value);
    root.ariaBusy = String(value);
  };

  const settle = async (result: Promise<boolean>) => {
    try {
      if (await result) input.value = "";
    } catch (error) {
      entry.status(errorText(error), "error");
    } finally {
      setBusy(false);
      const text = queued;
      queued = "";
      entry.addText(text);
    }
  };

  const entry: Entry = {
    root,
    input,
    well,
    async submit() {
      const text = input.value.trim();
      if (busy || !text) return;
      entry.status("");
      setBusy(true);
      await settle(options.onSubmit(text));
    },
    async follow(text, result) {
      input.value = text;
      fit();
      setBusy(true);
      await settle(result);
    },
    addText(text) {
      if (busy) queued = joinText(queued, text);
      else input.value = joinText(input.value, text);
      fit();
    },
    unsent: () => (busy ? queued : input.value),
    status(text, tone = "plain", action) {
      statusText.textContent = text;
      status.classList.toggle("error", tone === "error");
      status.replaceChildren(statusText);
      if (action) status.append(" ", el("button", { type: "button", className: "lk", textContent: action.label, onclick: action.run }));
    },
    sent(said, note) {
      entry.status(note);
      status.prepend(el("b", { textContent: strings.you }), " ", el("span", { className: "said el", textContent: said }), " ");
    },
  };

  input.addEventListener("input", fit);
  new ResizeObserver(fit).observe(root);
  input.addEventListener("keydown", (e) => {
    if (!isEnter(e) || e.shiftKey) return;
    e.preventDefault();
    if (!e.repeat && !busy) root.requestSubmit();
  });
  root.addEventListener("submit", (e) => {
    e.preventDefault();
    void entry.submit();
  });
  return entry;
}
