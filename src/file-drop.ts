import { onFiles, setKeyboard } from "./api.ts";
import type { createPanel } from "./panel.ts";

/** Окно меняет размер под курсором, и файлы могут на миг «уйти». Столько ждём, прежде чем поверить. */
const AWAY_MS = 400;

/** Файлы, которые тащат на окно: капсула раскрывается, а бросить их можно в любое место панели. */
export function createFileDrop(options: {
  panel: ReturnType<typeof createPanel>;
  /** Куда попадут файлы на экране, который открыт или откроется из капсулы. `null`: некуда. */
  target: () => { root: HTMLElement; take: (paths: string[]) => void } | null;
  /** Панели можно свернуться, если файлы унесли. */
  mayClose: () => boolean;
  onNowhere: () => void;
}) {
  const { panel } = options;
  let active = false;
  /** Файлы над окном. Снимают это только их уход, бросок или нажатие: движение курсора могло быть случайным. */
  let entered = false;
  /** Панель раскрыли сами файлы, а не человек. */
  let opened = false;
  let timer = 0;
  let marked: HTMLElement | null = null;

  function mark(node: HTMLElement | null) {
    if (marked === node) return;
    marked?.classList.remove("dropping");
    node?.classList.add("dropping");
    marked = node;
  }

  function stay() {
    clearTimeout(timer);
    timer = 0;
  }

  function enter() {
    stay();
    opened = panel.mode() === "cap" || (entered && opened);
    active = entered = true;
    panel.open();
    mark(options.target()?.root ?? null);
  }

  function leave() {
    timer = 0;
    active = entered = false;
    mark(null);
    if ((opened || !document.hasFocus()) && options.mayClose()) panel.collapse();
  }

  function drop(paths: string[]) {
    stay();
    active = entered = false;
    mark(null);
    panel.open();
    // Перетаскивали из другого приложения, а писать дальше будут здесь.
    setKeyboard(true).catch(console.error);
    const target = options.target();
    if (target) target.take(paths);
    else options.onNowhere();
  }

  void onFiles((e) => {
    if (e.type === "enter" && e.paths.length) enter();
    else if (e.type === "drop" && e.paths.length) drop(e.paths);
    else if (e.type === "over" && entered && !active) enter();
    else if (e.type === "leave" && entered) {
      stay();
      timer = window.setTimeout(leave, AWAY_MS);
    }
  });

  // Пока что-то тащат, страница движений курсора не видит. Увидела, значит, всё, скорее всего, кончилось,
  // а событие об этом потерялось. Если нет, следующее «over» всё вернёт.
  window.addEventListener("pointermove", () => {
    if (!active || timer) return;
    active = false;
    mark(null);
  });

  window.addEventListener("pointerdown", () => (entered = false));

  return {
    get active() {
      return active;
    },
  };
}
