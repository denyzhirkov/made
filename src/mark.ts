import { el } from "./dom.ts";
// Встроенную в стили картинку (`data:`) запретила бы политика CSP.
import source from "./mark.png?no-inline";

/** Раскадровка перехода: первый кадр капли, последний буквы. */
const FRAMES = 64;
const COLUMNS = 8;
const FRAME_MS = 40;
const DROPS_MS = 14_000;
const LETTERS_MS = 7_000;

/** Знак: капли на местах букв время от времени вытягиваются в буквы и стекаются обратно. */
export function createMark() {
  const root = el("span", { className: "mark", role: "img", ariaLabel: "MADE" });
  root.style.backgroundImage = `url("${source}")`;
  const calm = matchMedia("(prefers-reduced-motion: reduce)");
  let at = 0;
  let step = 1;

  function show() {
    root.style.backgroundPosition = `${((at % COLUMNS) / (COLUMNS - 1)) * 100}% ${(Math.floor(at / COLUMNS) / (FRAMES / COLUMNS - 1)) * 100}%`;
  }

  function tick() {
    // Пока панели не видно, переход не идёт: рисовать не для кого.
    if (calm.matches || document.hidden || document.body.dataset.m !== "home") {
      at = 0;
      step = 1;
      show();
      setTimeout(tick, DROPS_MS / 4);
      return;
    }
    at += step;
    show();
    const end = at === 0 || at === FRAMES - 1;
    if (end) step = -step;
    setTimeout(tick, !end ? FRAME_MS : at ? LETTERS_MS : DROPS_MS);
  }

  show();
  setTimeout(tick, DROPS_MS / 4);
  return root;
}
