import { FitAddon } from "@xterm/addon-fit";
import { Terminal as Xterm } from "@xterm/xterm";
import type { ITheme } from "@xterm/xterm";
import { openTerminal } from "./api.ts";
import type { Terminal, TerminalTarget } from "./api.ts";
import { el, errorText, isEnter, isOnlyFiles } from "./dom.ts";
import { createGuard, SETTLE_MS, untilSettled } from "./guard.ts";
import { strings } from "./strings.ts";

// Фон прозрачный: под терминалом тёмная подложка из styles.css.
const THEME: ITheme = {
  background: "#00000000", foreground: "#f0f0f2", cursor: "#f0f0f2", cursorAccent: "#17181b",
  selectionBackground: "#4a4c53",
  black: "#3a3b40", red: "#ff8f82", green: "#93cf9b", yellow: "#e6c566", blue: "#93b7f5",
  magenta: "#dba3e0", cyan: "#86ccd6", white: "#c9cad0",
  brightBlack: "#9a9ba3", brightRed: "#ffa99f", brightGreen: "#aadfb1", brightYellow: "#f2d57f",
  brightBlue: "#adc9fa", brightMagenta: "#e8bbec", brightCyan: "#a2dde5", brightWhite: "#ffffff",
};

const calmMotion = matchMedia("(prefers-reduced-motion: reduce)");

/** Сколько видно, что терминал снова принимает клавиши. */
const READY_MS = 1500;
const MODIFIERS = ["Shift", "Control", "Alt", "Meta", "CapsLock", "Fn", "Dead"];
const USER_INPUT = ["keydown", "keypress", "beforeinput", "input", "paste", "drop", "mousedown", "mouseup"];

export interface TerminalPane {
  root: HTMLElement;
  /** Вызвать, когда `root` уже в документе: до этого размер неизвестен. */
  open(): void;
  /** Вместо терминала показывает, почему он не открыт, и кнопку. */
  offer(reason: string): void;
  /** Терминал открывали, пусть он с тех пор и закрылся. */
  readonly opened: boolean;
  readonly running: boolean;
  /** Ждёт, пока терминал начнёт принимать нажатия или закроется. */
  settled(): Promise<void>;
  /** Кладёт текст в строку ввода программы и не отправляет его. `false`: терминал не принимает нажатий или закрылся раньше, чем текст дошёл. */
  insert(text: string): Promise<boolean>;
  /** Терминал снова на виду: нажатия, начатые раньше, до него не доходят. */
  reveal(): void;
  /** Если терминал не открыт, фокус получает кнопка, которая его откроет. */
  focus(): void;
  dispose(): void;
}

export function createTerminal(target: TerminalTarget, options: {
  /** Вставляют файлы или картинку без текста: программе их не передать, только их пути. */
  onFiles?: () => void;
} = {}): TerminalPane {
  const screen = el("div", { className: "screen", role: "group", ariaLabel: strings.terminalLabel });
  const note = el("p", { className: "terminal-note", role: "status" });
  /** Поверх экрана: иначе терминал сменил бы размер. */
  const paused = el("p", { className: "terminal-paused", role: "status" });
  const root = el("div", { className: "term" }, screen, note, paused);
  let calm = 0;

  const fit = new FitAddon();
  let xterm: Xterm | null = null;
  let remote: Terminal | null = null;
  // Растёт при каждом открытии и закрытии: ответы от прежнего процесса больше не нужны.
  let generation = 0;
  let running = false;
  // Пока человек не увидел экран, его нажатия выбрасываются: Enter мог бы одобрить непрочитанный запрос.
  // Ответы самого xterm на запросы программы идут мимо этих событий и проходят.
  let armed = false;
  let arm = () => {};
  let disarm = () => {};
  let waiting: (() => void)[] = [];
  const wake = () => waiting.splice(0).forEach((run) => run());
  /** Ждут, пока записанное дойдёт до программы. */
  let receipts: ((sent: boolean) => void)[] = [];
  const sign = (list: typeof receipts, sent: boolean) => list.forEach((run) => run(sent));
  let guard: ReturnType<typeof createGuard> | null = null;
  /** `Infinity`, пока вставка идёт. */
  let insertedAt = -Infinity;
  let enterAt = -Infinity;
  for (const type of USER_INPUT) {
    screen.addEventListener(type, (e) => {
      if (armed) return;
      e.preventDefault();
      e.stopPropagation();
      // Пока терминал открывается, об этом уже сказано.
      if (!running || note.textContent || !(e instanceof KeyboardEvent) || e.type !== "keydown") return;
      if (e.metaKey || MODIFIERS.includes(e.key)) return;
      clearTimeout(calm);
      paused.textContent = strings.terminalPaused;
    }, true);
  }
  // Enter, нажатый до появления вставленного текста, не должен его отправить, в том числе если его удерживают.
  screen.addEventListener("keydown", (e) => {
    if (!isEnter(e)) return;
    if (!e.repeat) enterAt = performance.now();
    if (enterAt >= insertedAt + SETTLE_MS) return;
    e.preventDefault();
    e.stopPropagation();
  }, true);
  screen.addEventListener("paste", (e) => {
    if (!armed || !options.onFiles || !isOnlyFiles(e)) return;
    e.preventDefault();
    e.stopPropagation();
    options.onFiles();
  }, true);

  function hush() {
    clearTimeout(calm);
    paused.textContent = "";
  }

  function say(text: string, tone: "plain" | "error" = "plain") {
    note.textContent = text;
    note.classList.toggle("error", tone === "error");
  }

  function sayWithButton(text: string, label: string, tone?: "error") {
    say(text, tone);
    const button = el("button", { type: "button", className: "b", textContent: label, onclick: () => open(true) });
    note.append(" ", button);
    // Кнопка получает фокус сама: Enter, который ещё относился к прошлому экрану, её не нажмёт.
    guard?.dispose();
    guard = createGuard(button);
    return button;
  }

  function ended(text: string, tone?: "error") {
    generation++;
    remote = null;
    running = false;
    hush();
    wake();
    sign(receipts.splice(0), false);
    const again = sayWithButton(text, strings.terminalReopen, tone);
    // Мёртвый терминал не должен дальше забирать клавиши, в том числе Esc.
    if (screen.contains(document.activeElement)) again.focus();
  }

  const lost = (error: unknown) => ended(errorText(error), "error");

  const resize = new ResizeObserver(() => {
    if (xterm && screen.clientWidth && screen.clientHeight) fit.fit();
  });

  resize.observe(screen);

  function open(focus = false) {
    const mine = ++generation;
    running = true;
    armed = false;
    focus ||= note.contains(document.activeElement);
    root.classList.remove("offer");
    guard?.dispose();
    guard = null;
    xterm?.dispose();
    const term = (xterm = new Xterm({
      fontFamily: "ui-monospace, Menlo, monospace",
      fontSize: 12,
      lineHeight: 1.2,
      cursorBlink: !calmMotion.matches,
      theme: THEME,
      allowTransparency: true,
    }));
    term.loadAddon(fit);
    term.open(screen);
    fit.fit();
    if (focus) term.focus();
    say(strings.terminalOpening);

    const size = { cols: term.cols, rows: term.rows };
    const current = () => mine === generation;
    // Копится, пока терминал открывается или занят прошлой записью: порядок важен.
    let pending = "";
    let writing = false;
    const flush = async () => {
      if (writing) return;
      writing = true;
      let waiters: typeof receipts = [];
      try {
        while (current() && remote && pending) {
          const data = pending;
          pending = "";
          waiters = receipts.splice(0);
          await remote.write(data);
          sign(waiters.splice(0), current());
        }
      } catch (error) {
        if (current()) lost(error);
        sign(waiters, false);
      } finally {
        writing = false;
      }
    };
    const send = (data: string) => {
      pending += data;
      void flush();
    };
    term.onData(send);
    term.onResize(({ cols, rows }) => {
      if (current()) remote?.resize(cols, rows).catch(() => {});
    });
    term.attachCustomKeyEventHandler((e) => {
      // Claude Code понимает Esc+Enter как новую строку, а обычный терминал не отличает Shift+Enter от Enter.
      if (e.key !== "Enter" || !e.shiftKey) return true;
      if (e.type === "keydown") send("\x1b\r");
      e.preventDefault();
      return false;
    });

    let drawnAt = 0;
    arm = () => {
      if (!current() || armed || !drawnAt) return;
      const rest = untilSettled(drawnAt);
      if (rest > 0) return void setTimeout(arm, rest);
      armed = true;
      say("");
      if (paused.textContent) {
        paused.textContent = strings.terminalReady;
        calm = window.setTimeout(hush, READY_MS);
      }
      wake();
    };
    disarm = () => {
      armed = false;
      if (!drawnAt) return;
      drawnAt = performance.now();
      setTimeout(arm, SETTLE_MS);
    };
    // Управляющие коды ещё ничего не показывают, ждём первый видимый символ.
    const parsed = () => {
      if (!current() || drawnAt) return;
      const { active } = term.buffer;
      for (let y = 0; y < term.rows; y++) {
        if (!active.getLine(active.viewportY + y)?.translateToString(true).trim()) continue;
        drawnAt = performance.now();
        return void requestAnimationFrame(arm);
      }
    };

    openTerminal(
      target,
      size,
      (data) => current() && term.write(data, parsed),
      () => {
        if (!current()) return;
        ended(strings.terminalClosed);
      },
    ).then(
      (opened) => {
        if (!current()) return void opened.close().catch(() => {});
        remote = opened;
        if (term.cols !== size.cols || term.rows !== size.rows) opened.resize(term.cols, term.rows).catch(() => {});
        void flush();
      },
      (error) => current() && lost(error),
    );
  }

  return {
    root,
    get opened() {
      return generation > 0;
    },
    get running() {
      return running;
    },
    settled: () => (armed || !running ? Promise.resolve() : new Promise((done) => waiting.push(done))),
    async insert(text) {
      if (!armed || !running) return false;
      insertedAt = Infinity;
      const sent = new Promise<boolean>((done) => receipts.push(done));
      // Программа видит, что это вставка, а не нажатия. Управляющий символ мог бы закончить её раньше.
      xterm!.paste(text.replace(/\p{Cc}/gu, " "));
      const done = await sent;
      insertedAt = performance.now();
      return done;
    },
    open: () => open(),
    offer(reason) {
      root.classList.add("offer");
      sayWithButton(reason, strings.resume);
    },
    reveal() {
      if (running) disarm();
    },
    focus: () => (running ? xterm?.focus() : note.querySelector("button")?.focus()),
    dispose() {
      generation++;
      running = false;
      hush();
      wake();
      sign(receipts.splice(0), false);
      guard?.dispose();
      resize.disconnect();
      remote?.close().catch(() => {});
      xterm?.dispose();
    },
  };
}
