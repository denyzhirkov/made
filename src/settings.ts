import { getVersion } from "@tauri-apps/api/app";
import { planHooks, setClaudePath, setSettings } from "./api.ts";
import type { Settings, Snapshot } from "./api.ts";
import { el, errorText, isEnter, setText } from "./dom.ts";
import { chooseLanguage, language, strings } from "./strings.ts";

export const DEFAULT_SETTINGS: Settings = { handoverMinutes: 3 };
const HANDOVER = { min: 1, max: 60 };

/** Целое число с шагом. Сохраняется сразу, при отказе возвращается прежнее. */
function numberRow(options: { label: string; hint: string; unit: string; min: number; max: number; value: number; save: (value: number) => Promise<void> }) {
  const { min, max } = options;
  let saved = options.value;
  let wanted = saved;
  let saving = false;
  const input = el("input", { type: "text", inputMode: "numeric", autocomplete: "off", role: "spinbutton", ariaLabel: `${options.label}, ${options.unit}`, ariaValueMin: String(min), ariaValueMax: String(max) });
  const problem = el("p", { className: "error", role: "alert" });
  const step = (by: number) => set(Math.min(max, Math.max(min, wanted + by)));
  const button = (text: string, label: string, by: number) =>
    el("button", { type: "button", className: "b", textContent: text, ariaLabel: label, onclick: () => step(by) });
  const less = button("−", strings.less, -1);
  const greater = button("+", strings.greater, 1);

  function show() {
    input.value = input.ariaValueNow = String(wanted);
    less.ariaDisabled = String(wanted <= min);
    greater.ariaDisabled = String(wanted >= max);
  }

  async function set(value: number) {
    wanted = value;
    problem.textContent = "";
    show();
    if (saving) return;
    saving = true;
    // Частые нажатия уходят по одному, последним сохраняется то, что на экране.
    while (wanted !== saved) {
      const value = wanted;
      try {
        await options.save(value);
        saved = value;
      } catch (error) {
        wanted = saved;
        problem.textContent = errorText(error);
        show();
      }
    }
    saving = false;
  }

  function commit() {
    const text = input.value.trim();
    const value = Number(text);
    if (/^\d+$/.test(text) && value >= min && value <= max) return void set(value);
    show();
    problem.textContent = strings.handoverRange(min, max);
  }
  input.addEventListener("change", commit);
  input.addEventListener("keydown", (e) => {
    if (isEnter(e)) commit();
    const by = { ArrowUp: 1, ArrowDown: -1 }[e.key];
    if (!by) return;
    e.preventDefault();
    step(by);
  });
  show();
  return el("div", { className: "option" },
    el("div", {}, el("p", { className: "option-name", textContent: options.label }), el("p", { className: "hint", textContent: options.hint }), problem),
    el("div", { className: "stepper" }, less, input, el("span", { textContent: options.unit }), greater),
  );
}

export function createSettings(options: { onHooks: (install: boolean) => void; voice: HTMLElement }) {
  const root = el("dialog", { className: "settings", ariaLabel: strings.settings });

  /** Подключены ли сессии, запущенные в обычном терминале. */
  function hooksRow() {
    const state = el("span", { className: "hint", textContent: strings.hooksChecking });
    const row = el("div", { className: "hooks-row" }, state);
    planHooks(true).then(
      ({ installed }) => {
        setText(state, installed ? strings.hooksOn : strings.hooksOff);
        row.append(el("button", {
          type: "button", className: "b", textContent: installed ? strings.disconnect : strings.connect,
          onclick() {
            root.close();
            options.onHooks(!installed);
          },
        }));
      },
      (error) => {
        state.className = "error";
        setText(state, errorText(error));
      },
    );
    return row;
  }

  function open({ claudePath, settings }: Snapshot) {
    if (root.open) return;
    const input = el("input", { id: "claude-path", value: claudePath ?? "", spellcheck: false, autocomplete: "off" });
    const problem = el("p", { className: "error", role: "alert" });
    const save = el("button", { type: "submit", className: "b p", textContent: strings.save });
    const form = el(
      "form",
      {},
      el("label", { htmlFor: "claude-path", textContent: strings.claudePath }),
      input,
      el("p", { className: "hint", textContent: strings.claudePathHint }),
      problem,
      el(
        "div",
        { className: "actions" },
        el("button", { type: "button", className: "b", textContent: strings.cancel, onclick: () => root.close() }),
        save,
      ),
    );
    form.addEventListener("submit", async (e) => {
      e.preventDefault();
      if (save.disabled) return;
      save.disabled = true;
      save.textContent = strings.saving;
      problem.textContent = "";
      try {
        await setClaudePath(input.value.trim());
        root.close();
      } catch (error) {
        problem.textContent = errorText(error);
      } finally {
        save.disabled = false;
        save.textContent = strings.save;
      }
    });
    const version = el("p", { className: "hint version" });
    void getVersion().then((v) => setText(version, `MADE ${v}`));
    root.replaceChildren(
      el("h2", { textContent: strings.settings }),
      el("div", { className: "option" },
        el("p", { className: "option-name", textContent: strings.language }),
        el("div", { className: "stepper languages", role: "radiogroup", ariaLabel: strings.language },
          ...([["ru", "Русский"], ["en", "English"]] as const).map(([id, name]) =>
            el("button", { type: "button", className: `b${id === language ? " p" : ""}`, role: "radio", ariaChecked: String(id === language), lang: id, textContent: name,
              onclick: () => id !== language && chooseLanguage(id) })))),
      numberRow({
        label: strings.handover, hint: strings.handoverHint, unit: strings.minutes, ...HANDOVER, value: settings.handoverMinutes,
        save: (handoverMinutes) => setSettings({ ...settings, handoverMinutes }),
      }),
      el("h3", { textContent: strings.hooksTitle }),
      hooksRow(),
      el("h3", { textContent: strings.voiceTitle }),
      el("p", { className: "hint about", textContent: strings.voicePrivate }),
      options.voice,
      form,
      el("h3", { textContent: strings.keys }),
      el("dl", {}, ...strings.keyMap.flatMap(([key, action]) => [el("dt", { textContent: key }), el("dd", { textContent: action })])),
      version,
    );
    root.showModal();
    input.select();
  }

  return { root, open };
}
