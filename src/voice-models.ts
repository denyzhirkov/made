import { cancelVoiceDownload, chooseVoice, getVoice, onVoice, removeVoiceModel } from "./api.ts";
import type { Voice, VoiceModel, VoiceModelId } from "./api.ts";
import { el, errorText, setText } from "./dom.ts";
import { createGuard, SETTLE_MS } from "./guard.ts";
import { language, strings } from "./strings.ts";
import { canDictate, downloadResult, modelActions } from "./voice.ts";
import type { ModelAction } from "./voice.ts";

// На английском TinyASR иногда молча теряет фразу целиком.
const RECOMMENDED: VoiceModelId = language === "en" ? "whisper" : "tiny";

/** Одна модель: что она умеет, сколько весит, как скачивается. */
function createRow(id: VoiceModelId, act: (action: ModelAction, id: VoiceModelId) => void) {
  const { name, about } = strings.voiceModels[id];
  const tag = el("span", { className: "tag" });
  const size = el("span", { className: "size num" });
  const problem = el("p", { className: "error", role: "alert" });
  const bar = el("progress", { max: 1, ariaLabel: `${name}: ${strings.voiceProgress}` });
  const percent = el("span", { className: "num", ariaHidden: "true" });
  const loading = el("div", { className: "loading" }, bar, percent);
  const buttons = el("div", { className: "bt" });
  const root = el("div", { className: "option" },
    el("div", {}, el("p", { className: "option-name" }, name, " ", size, " ", tag), el("p", { className: "hint", textContent: about }), problem, loading), buttons);
  let shown = "";
  let changedAt = -Infinity;

  return {
    root,
    show(model: VoiceModel, chosen: Voice["chosen"]) {
      const { file } = model;
      setText(size, strings.megabytes(model.megabytes));
      setText(tag, id === chosen ? strings.chosen : id === RECOMMENDED ? strings.recommended : "");
      setText(problem, file.kind === "failed" ? strings.voiceNotLoaded(file.message) : "");
      loading.hidden = file.kind !== "loading";
      if (file.kind === "loading") {
        bar.value = file.done;
        setText(percent, `${Math.floor(file.done * 100)}%`);
      }

      const actions = modelActions(model, chosen);
      const labels: Record<ModelAction, string> = {
        choose: file.kind === "failed" ? strings.tryAgain : file.kind === "missing" && id === chosen ? strings.download : strings.choose,
        cancel: strings.cancel,
        remove: strings.remove,
      };
      const primary = !chosen && id === RECOMMENDED;
      const key = JSON.stringify([actions.map((a) => labels[a]), primary]);
      if (key === shown) return;
      if (shown) changedAt = performance.now();
      shown = key;
      const focused = buttons.contains(document.activeElement);
      buttons.replaceChildren(...actions.map((action) => el("button", {
        type: "button", className: primary && action === "choose" ? "b p" : "b", textContent: labels[action], ariaLabel: `${labels[action]}: ${name}`,
        onclick() {
          // На месте прежней кнопки другая: второй щелчок по «Выбрать» не должен отменять или удалять.
          if (performance.now() - changedAt >= SETTLE_MS) act(action, id);
        },
      })));
      if (focused) buttons.querySelector("button")?.focus();
    },
  };
}

/** Все модели. Один и тот же список в вопросе и в настройках. */
function createList(act: (action: ModelAction, id: VoiceModelId) => void) {
  const rows = new Map<VoiceModelId, ReturnType<typeof createRow>>();
  const list = el("div", { className: "models" });
  const note = el("p", { role: "status" });
  const root = el("div", {}, list, note);
  return {
    root,
    show(voice: Voice | null, problem: string) {
      for (const model of voice?.models ?? []) {
        let row = rows.get(model.id);
        if (!row) {
          rows.set(model.id, (row = createRow(model.id, act)));
          list.append(row.root);
        }
        row.show(model, voice!.chosen);
      }
      note.className = problem ? "error" : "hint";
      setText(note, problem || (voice ? "" : strings.voiceChecking));
    },
  };
}

/** Модели распознавания: что скачано, вопрос о выборе и список для настроек. */
export function createVoiceModels(options: { onResult: (text: string, failed: boolean) => void }) {
  let voice: Voice | null = null;
  let problem = "";
  let events = 0;

  const inSettings = createList(act);
  const inQuestion = createList(act);
  const about = el("p", { className: "about", role: "status" });
  const later = el("button", { type: "button", className: "b", onclick: () => void leave() });
  const root = el("dialog", { className: "voice-choice", ariaLabel: strings.voiceQuestion, tabIndex: -1 },
    el("h2", { textContent: strings.voiceQuestion }), about, inQuestion.root, el("div", { className: "actions" }, later));
  root.addEventListener("click", (e) => {
    const box = root.getBoundingClientRect();
    const inside = e.clientX >= box.left && e.clientX <= box.right && e.clientY >= box.top && e.clientY <= box.bottom;
    if (e.target === root && e.detail && !inside) root.close();
  });
  // Одна на все открытия: пока окно закрыто, защита сама взводится заново.
  createGuard(root);

  function render() {
    inSettings.show(voice, problem);
    inQuestion.show(voice, problem);
    const busy = voice?.models.some((m) => m.file.kind === "loading");
    setText(about, busy ? strings.voiceLoading : voice && canDictate(voice) ? strings.voiceReady : strings.voicePrivate);
    setText(later, voice?.asked ? strings.close : strings.notNow);
  }

  function set(next: Voice) {
    const result = voice && downloadResult(voice, next);
    voice = next;
    render();
    if (result) {
      const { file, id } = result;
      if (file.kind === "failed") options.onResult(strings.voiceFailed(strings.voiceModels[id].name, file.message), true);
      else options.onResult(strings.voiceReady, false);
    }
  }

  async function refresh() {
    const before = events;
    try {
      const next = await getVoice();
      // Пока ждали ответа, могло прийти событие новее.
      if (before === events) set(next);
    } catch (error) {
      problem = errorText(error);
      render();
    }
  }

  /** `false`, если не вышло: причина уже показана. */
  async function run(command: Promise<void>): Promise<boolean> {
    problem = "";
    try {
      await command;
    } catch (error) {
      problem = errorText(error);
    }
    render();
    void refresh();
    return !problem;
  }

  function act(action: ModelAction, id: VoiceModelId) {
    void run(action === "choose" ? chooseVoice(id) : action === "cancel" ? cancelVoiceDownload() : removeVoiceModel(id));
  }

  /** «Не сейчас» — ответ, а просто закрытое окно нет: о нём спросим при следующем запуске. */
  async function leave() {
    if (voice?.asked || (await run(chooseVoice(null)))) root.close();
  }

  void onVoice((next) => {
    events++;
    set(next);
  });
  render();
  void refresh();

  return {
    root,
    list: inSettings.root,
    refresh,
    /** Ответ о моделях пришёл, и человека о них ещё не спрашивали. */
    get unasked() {
      return voice?.asked === false;
    },
    /** `null`, пока неизвестно. */
    get known() {
      return voice && { ready: canDictate(voice) };
    },
    /** `false`, если открыт другой диалог: окно поверх него не получало бы нажатий. */
    open(): boolean {
      if (document.querySelector("dialog[open]")) return root.open;
      root.showModal();
      // Фокус на самом окне: Enter или пробел, начатые в другом месте, ничего не выберут.
      root.focus();
      return true;
    },
  };
}
