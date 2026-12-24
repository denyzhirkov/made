import { getCurrentWindow } from "@tauri-apps/api/window";
import { onPanel, setPanel } from "./api.ts";
import { disturb } from "./guard.ts";

export type Mode = "cap" | "home" | "project";
const DRAG_FROM = 4;
/** Столько окно меняет размер, см. MORPH_SECONDS в src-tauri/src/window.rs. */
export const MORPH_MS = 500;
const STAYS = "button, input, textarea, a, dialog, pre, .term, .flow, .ask, .notice, .side, .picker-menu, .entry";

/** Капсула, главная или проект. Размер окна меняет бэкенд, страница только проявляет нужный экран. */
export function createPanel(options: {
  /** Что открыть из капсулы. */
  inner: () => Exclude<Mode, "cap">;
  /** Окно потеряло фокус, но человек занят делом этой же панели. */
  mayCollapse: () => boolean;
  onChange: (mode: Mode, previous: Mode) => void;
}) {
  const { dataset } = document.body;
  const mode = () => dataset.m as Mode;

  function show(next: Mode) {
    const previous = mode();
    if (previous === next) return;
    dataset.m = next;
    const morph = (previous === "cap") !== (next === "cap");
    disturb(morph ? MORPH_MS : 0);
    if (morph) setPanel(next !== "cap").catch(console.error);
    options.onChange(next, previous);
  }
  const open = () => mode() === "cap" && show(options.inner());
  const collapse = () => show("cap");

  // Щелчок в другом месте забирает фокус у окна. Сама вёрстка внешних нажатий не видит.
  window.addEventListener("blur", () => {
    if (options.mayCollapse()) collapse();
  });
  void onPanel((next) => (next ? open() : collapse()));

  // Перетаскивание начинается со сдвига, а не с нажатия: капсулу и нажимают, и двигают.
  let from: { x: number; y: number } | null = null;
  let dragged = false;
  window.addEventListener("pointerdown", (e) => {
    dragged = false;
    const target = e.target as Element;
    const free = target.closest("#cap") ?? (target.closest("#stage") && !target.closest(STAYS));
    from = e.button === 0 && free ? { x: e.screenX, y: e.screenY } : null;
  });
  window.addEventListener("pointermove", (e) => {
    if (!from || Math.hypot(e.screenX - from.x, e.screenY - from.y) < DRAG_FROM) return;
    from = null;
    dragged = true;
    disturb();
    getCurrentWindow().startDragging().catch(console.error);
  });
  window.addEventListener("pointerup", () => (from = null));
  // Отпущенная капсула не раскрывается: WebKit присылает щелчок и после перетаскивания.
  window.addEventListener("click", (e) => {
    if (!dragged || !e.detail) return;
    dragged = false;
    e.preventDefault();
    e.stopPropagation();
  }, true);

  return { mode, show, open, collapse };
}
