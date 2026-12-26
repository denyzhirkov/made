import { setSettings } from "./api.ts";
import type { ApiError, Provider, Settings } from "./api.ts";
import { el, errorText, setText } from "./dom.ts";
import { createGuard } from "./guard.ts";
import { strings } from "./strings.ts";

const KEYS = { claude: "claudeArgs", codex: "codexArgs" } as const satisfies Record<Provider, keyof Settings>;
const EXAMPLES: Record<Provider, string> = { claude: "--model opus --effort high", codex: "-m gpt-5.5 -c model_reasoning_effort=high" };

/** Параметры запуска одного агента. Живёт дольше окна настроек: несохранённое остаётся в поле. */
export function createLaunchArgs(provider: Provider, options: {
  /** Окно закрыто, а в поле осталось несохранённое. */
  onUnsaved: (title: string, text: string) => void;
}) {
  let saved = "";
  let busy = false;
  const agent = strings.providers[provider];
  const id = `${provider}-args`;
  const input = el("input", { id, type: "text", placeholder: EXAMPLES[provider], spellcheck: false, autocomplete: "off" });
  input.setAttribute("autocapitalize", "off");
  input.setAttribute("aria-describedby", `${id}-said`);
  const save = el("button", { type: "submit", className: "b", textContent: strings.save });
  const said = el("p", { id: `${id}-said`, role: "status" });
  const no = el("button", { type: "button", className: "b", textContent: strings.dontSave, onclick: () => void refuse() });
  const yes = el("button", { type: "button", className: "b", textContent: strings.saveAnyway, onclick: () => void submit(true) });
  const buttons = el("div", { className: "bt" }, no, yes);
  const warning = el("section", { className: "bypass-warning", hidden: true, ariaLabel: strings.bypassTitle },
    el("p", { role: "alert", textContent: strings.bypassWarning(agent) }), buttons);
  const root = el("form", { className: "launch-args" },
    el("label", { htmlFor: id, textContent: agent }),
    el("div", { className: "args-line" }, input, save), said, warning);
  let guard: ReturnType<typeof createGuard> | null = null;

  const text = () => input.value.trim();
  const isDirty = () => text() !== saved;

  function say(message: string, tone: "hint" | "error" = "hint") {
    said.className = tone;
    setText(said, message);
  }

  function render() {
    input.readOnly = busy || !warning.hidden;
    save.hidden = !isDirty() || !warning.hidden;
    save.ariaDisabled = String(busy);
    setText(save, busy ? strings.checking : strings.save);
    yes.disabled = no.disabled = busy;
  }

  function warn(on: boolean) {
    warning.hidden = !on;
    guard?.dispose();
    // Enter, которым сохраняли, или его повтор не должны согласиться за человека.
    guard = on ? createGuard(buttons) : null;
    render();
    if (!on) return;
    warning.scrollIntoView({ block: "nearest" });
    no.focus();
  }

  function refuse() {
    warn(false);
    say(strings.argsNotSaved);
    input.focus();
  }

  async function submit(consent = false) {
    if (busy || (!consent && !warning.hidden)) return;
    const value = text();
    if (!isDirty()) return;
    busy = true;
    say(strings.argsChecking(agent));
    render();
    let problem = "";
    let bypass = false;
    try {
      await setSettings({ [KEYS[provider]]: value }, consent);
      saved = value;
    } catch (error) {
      bypass = !consent && (error as ApiError)?.code === "bypass";
      problem = bypass ? strings.argsBypass : errorText(error);
    }
    busy = false;
    const open = root.closest("dialog")?.open;
    const focused = root.contains(document.activeElement) || document.activeElement === document.body;
    say(!problem ? (value ? strings.argsSaved : strings.argsCleared) : bypass ? "" : problem, problem ? "error" : "hint");
    if (!open) {
      warn(false);
      if (problem) options.onUnsaved(strings.argsUnsaved(agent, problem), value);
      return;
    }
    warn(bypass);
    if (!bypass && focused) input.focus();
  }

  input.addEventListener("input", () => {
    say("");
    render();
  });
  root.addEventListener("submit", (e) => {
    e.preventDefault();
    void submit();
  });

  return {
    root,
    /** Несохранённое живёт только в поле и перезапуска не переживёт. */
    get unsaved() {
      return busy || isDirty();
    },
    /** Настройки открыли: в поле сохранённое или то, что в нём осталось с прошлого раза. */
    open(value: string) {
      if (!busy) {
        const kept = isDirty();
        saved = value;
        if (!kept) input.value = value;
        say(isDirty() ? strings.argsNotSaved : "");
      }
      render();
    },
    /** Окно закрывают. Проверка, которая ещё идёт, о себе скажет сама. */
    close() {
      if (!busy && isDirty()) options.onUnsaved(strings.argsUnsaved(agent), text());
      if (!warning.hidden && !busy) warn(false);
    },
    /** `true`, если сейчас уходить нельзя: причина показана у поля. */
    holds() {
      if (!this.unsaved) return false;
      if (!busy) say(strings.argsFirst, "error");
      if (warning.hidden) input.focus();
      return true;
    },
  };
}
