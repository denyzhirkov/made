import { cancelRecording, onVoiceEnded, onVoiceLevel, openMicrophoneSettings, startRecording, stopRecording } from "./api.ts";
import type { ApiError } from "./api.ts";
import { el, errorText, setText, svg } from "./dom.ts";
import { createDrop, setDrop } from "./drops.ts";
import type { Action, Entry } from "./entry.ts";
import { disturb, SETTLE_MS } from "./guard.ts";
import { strings } from "./strings.ts";
import { setHint } from "./tip.ts";
import type { createVoiceModels } from "./voice-models.ts";
import { elapsed, IDLE, isActive, step } from "./voice.ts";
import type { Dictation, DictationEvent } from "./voice.ts";

/** Экран, который открыт сейчас. */
interface Here {
  key: string;
  name: string;
  /** Чей вопрос на этом экране. */
  asker: string;
  entry: Entry | null;
  root: HTMLElement;
}
/** Куда пойдёт текст. Решается в начале записи. */
interface Target {
  key: string;
  name: string;
  /** Поле запроса. `null`: строка ввода экрана. */
  ask: HTMLInputElement | null;
}

const BEADS = 7;

interface Notice {
  text: string;
  tone?: "error";
  action?: Action;
  /** Не убирается набором и сменой экрана. */
  sticky?: true;
}

/** Диктовка: кнопка в строке ввода, ход записи и текст в поле. Отправляет всегда человек. */
export function createDictation(options: {
  here: () => Here;
  models: Pick<ReturnType<typeof createVoiceModels>, "known" | "open" | "refresh">;
  onLost: (title: string, text: string) => void;
}) {
  let voice: Dictation = IDLE;
  let target: Target | null = null;
  let notice: Notice | null = null;
  let since = 0;
  let insertedAt = -Infinity;
  /** Номер распознавания: текст брошенного никуда не попадёт. */
  let turn = 0;
  /** Последняя отмена, `false`: не удалась. Первая нужна после перезагрузки страницы: прежняя запись могла остаться. */
  let dropped = cancel();
  let marked: HTMLElement | null = null;
  let escaping = false;
  let ticker = 0;

  const icon = svg("svg", { viewBox: "0 0 20 20", "aria-hidden": "true" });
  icon.append(svg("rect", { x: 7, y: 2, width: 6, height: 10, rx: 3 }), svg("path", { d: "M4 9.5a6 6 0 0 0 12 0M10 15.5V18" }));
  const drop = createDrop("voice", "work");
  const mic = el("button", { type: "button", className: "mic", onclick: press }, icon);
  // Нажатие мышью не забирает фокус у поля запроса: текст пойдёт туда, где он стоит.
  mic.addEventListener("mousedown", (e) => e.preventDefault());
  setHint(mic, () => (isActive(voice) ? { text: strings.dictateEnd, dim: strings.dictateKeys } : { text: strings.dictate, dim: strings.dictateKey }));

  const said = el("span", { role: "status" });
  const beads = Array.from({ length: BEADS }, () => el("i"));
  const level = el("span", { className: "beads", ariaHidden: "true" }, ...beads);
  const time = el("span", { className: "num", ariaHidden: "true" });
  const bar = el("div", { className: "voice" }, said, level, time);
  const noted = el("span", { role: "status" });
  const act = el("button", { type: "button", className: "b", onclick() {
    const run = notice?.action?.run;
    notice = null;
    render();
    run?.();
  } });
  const note = el("div", { className: "voice-note" }, noted, act);
  /** Для экрана без строки ввода. */
  const foot = el("div", { className: "entry spare" });
  const calm = matchMedia("(prefers-reduced-motion: reduce)");
  let heard: number[] = [];

  function press() {
    if (!isActive(voice) && !prepare()) return render();
    send("press");
  }

  /** Выбирает поле. `false`: начинать нельзя, причина уже показана. */
  function prepare(): boolean {
    const here = options.here();
    const focused = document.activeElement;
    const ask = focused instanceof HTMLInputElement && focused.closest(".ask") ? focused : null;
    if (!notice?.sticky) notice = null;
    if (options.models.known?.ready === false) {
      options.models.open();
      return false;
    }
    if (!ask && !here.entry) {
      notice = { text: strings.voiceNowhere };
      return false;
    }
    target = { key: here.key, name: ask ? here.asker : here.name, ask };
    field()?.focus();
    return true;
  }

  /** Поле, выбранное в начале. `null`, если человек ушёл с экрана или запрос закрылся. */
  function field(): HTMLInputElement | HTMLTextAreaElement | null {
    const here = options.here();
    if (!target || target.key !== here.key) return null;
    if (target.ask) return target.ask.isConnected && !target.ask.disabled ? target.ask : null;
    return here.entry?.input ?? null;
  }

  function send(event: DictationEvent) {
    const [next, effect] = step(voice, event);
    if (next.kind === "recording" && voice.kind !== "recording") {
      since = Date.now();
      heard = [];
      hear(0);
      ticker = window.setInterval(tick, 250);
    }
    if (next.kind !== "recording") clearInterval(ticker);
    voice = next;
    if (effect === "start") void start();
    else if (effect === "stop") void stop();
    else if (effect === "drop") {
      turn++;
      dropped = cancel();
    }
    render();
  }

  async function cancel(): Promise<boolean> {
    try {
      await cancelRecording();
      return true;
    } catch (error) {
      say({ text: strings.voiceStuck(errorText(error)), tone: "error", sticky: true, action: { label: strings.stop, run: () => void (dropped = cancel()) } });
      return false;
    }
  }

  async function start() {
    // Пока прежняя запись не остановлена, новую начинать нельзя.
    if (!(await dropped)) {
      dropped = cancel();
      if (!(await dropped)) return send("settled");
      notice = null;
    }
    try {
      await startRecording();
    } catch (error) {
      if (isActive(voice)) explain(error);
      // Отказ бывает и из-за записи, о которой окно не знает: иначе она мешала бы каждой следующей.
      dropped = cancel();
      return send("settled");
    }
    send("started");
  }

  async function stop() {
    const own = ++turn;
    let text = "";
    try {
      text = (await stopRecording()).trim();
      if (own === turn && !text) notice = { text: strings.voiceQuiet };
    } catch (error) {
      if (own === turn) explain(error);
    }
    if (own !== turn) return;
    send("settled");
    if (text) insert(text);
  }

  function explain(error: unknown) {
    const code = (error as ApiError)?.code;
    if (code === "no_model") {
      void options.models.refresh();
      if (!options.models.open()) notice = { text: strings.voiceNoModel, action: { label: strings.chooseModel, run: () => void options.models.open() } };
    } else if (code === "no_microphone") {
      notice = { text: strings.noMicrophone, action: { label: strings.openMacSettings, run: () => void openMicrophoneSettings().catch(fail) } };
    } else notice = { text: errorText(error), tone: "error" };
  }

  function insert(text: string) {
    const place = field();
    if (!place) return options.onLost((target!.ask ? strings.textLost : strings.voiceLost)(target!.name), text);
    if (target!.ask) {
      place.value = [place.value.trimEnd(), text.replace(/\s+/g, " ")].filter(Boolean).join(" ");
      place.dispatchEvent(new Event("input", { bubbles: true }));
      // «Отклонить» и «Ответить» отправили бы текст, который ещё не прочитан.
      disturb();
    } else options.here().entry!.addText(text);
    insertedAt = performance.now();
    // Человек уже занят другим: его следующий Enter не должен отправить надиктованное.
    const focused = document.activeElement;
    if (document.querySelector("dialog[open]") || (focused && ![place, mic, document.body].includes(focused as HTMLElement))) return;
    place.focus();
    place.setSelectionRange(place.value.length, place.value.length);
    place.scrollTop = place.scrollHeight;
  }

  function hear(value: number) {
    // Тихая речь по громкости ближе к нулю, чем кажется на слух.
    const now = Math.sqrt(Math.min(1, Math.max(0, value)));
    heard = calm.matches ? Array(BEADS).fill(Math.max(now, (heard[0] ?? 0) * 0.9)) : [now, ...heard].slice(0, BEADS);
    // Громкость расходится от середины к краям.
    beads.forEach((bead, i) => {
      const away = Math.abs(i - (BEADS - 1) / 2);
      bead.style.setProperty("--l", ((heard[away] ?? 0) * (1 - away * 0.17)).toFixed(2));
    });
  }

  function say(next: Notice) {
    notice = next;
    render();
  }
  const fail = (error: unknown) => say({ text: errorText(error), tone: "error" });

  const tick = () => setText(time, elapsed(Date.now() - since));

  function render() {
    const here = options.here();
    const active = isActive(voice);
    const place = active ? field() : null;
    const own = here.entry !== null && place === here.entry.input;
    here.entry?.root.classList.toggle("voiced", own);
    if (marked !== place) {
      marked?.classList.remove("dictating");
      place?.classList.add("dictating");
      marked = place;
    }
    mic.ariaLabel = active ? strings.dictateEnd : strings.dictate;
    mic.ariaPressed = String(voice.kind === "recording");
    mic.ariaDisabled = String(voice.kind === "thinking");
    // Пока идёт распознавание, вокруг капли ходят две поменьше.
    setDrop(drop, "voice", "work", voice.kind === "thinking" ? 2 : 0);
    if (active && !drop.isConnected) mic.prepend(drop);
    else if (!active) drop.remove();
    mic.classList.toggle("on", active);

    const recording = voice.kind === "recording";
    bar.hidden = !active;
    level.hidden = time.hidden = !recording;
    setText(said, !active ? "" : recording ? strings.voiceRecording : voice.kind === "thinking" ? strings.voiceThinking : strings.voiceStarting);
    if (recording) tick();

    note.hidden = !notice;
    note.classList.toggle("error", notice?.tone === "error");
    setText(noted, notice?.text ?? "");
    act.hidden = !notice?.action;
    setText(act, notice?.action?.label ?? "");
    foot.hidden = !active && !notice;
  }

  window.addEventListener("keydown", (e) => {
    // Если сочетание занято другой программой, оно дойдёт сюда и нажало бы кнопку под фокусом.
    if (e.code === "Space" && e.ctrlKey && e.altKey) e.preventDefault();
    if (e.key !== "Escape" || e.isComposing) return;
    // Удержанный Esc после отмены не должен закрывать экран.
    const mine = isActive(voice) || (e.repeat && escaping);
    escaping = mine;
    if (!mine) return;
    e.preventDefault();
    e.stopPropagation();
    if (isActive(voice)) send("cancel");
  }, true);
  // Недописанное не отправляется, и Enter, нажатый до появления текста, тоже ничего не отправит.
  window.addEventListener("submit", (e) => {
    if (!isActive(voice) && performance.now() - insertedAt >= SETTLE_MS) return;
    if (field()?.form !== e.target) return;
    e.preventDefault();
    e.stopPropagation();
  }, true);
  document.addEventListener("input", () => {
    if (!notice || notice.sticky) return;
    notice = null;
    render();
  });

  void onVoiceLevel((value) => voice.kind === "recording" && hear(value));
  void onVoiceEnded(() => send("ended"));

  return {
    get active() {
      return isActive(voice);
    },
    press,
    say,
    /** Экран сменился: кнопка и ход записи переходят на новый. */
    place() {
      const { entry, root } = options.here();
      // Сообщение, пришедшее в свёрнутую панель, ещё никто не видел.
      if (document.body.dataset.m !== "cap" && !notice?.sticky) notice = null;
      if (entry) {
        entry.root.prepend(note);
        entry.input.after(bar);
        entry.root.append(mic);
      } else {
        foot.replaceChildren(note, bar);
        root.append(foot);
        mic.remove();
      }
      render();
    },
    /** Панель свернули сами: микрофон не должен слушать, когда этого не видно. Распознавание доводим до конца. */
    collapse() {
      if (!isActive(voice) || voice.kind === "thinking") return;
      send("cancel");
      say({ text: strings.voiceDropped });
    },
  };
}
