import { el } from "./dom.ts";

/** Кнопка и меню над ней: стрелки, Esc, закрытие, когда фокус или мышь ушли в другое место. */
export function createMenu(options: {
  label: string;
  render: () => Node[];
  /** Клавиши сверх общих. `true`, если нажатие отработано. */
  onKey?: (e: KeyboardEvent) => boolean;
}) {
  const button = el("button", { type: "button", className: "picker-button", ariaHasPopup: "menu", ariaExpanded: "false" });
  const menu = el("div", { className: "picker-menu", role: "menu", ariaLabel: options.label, hidden: true });
  const root = el("div", { className: "picker" }, button, menu);
  const items = () => [...menu.querySelectorAll<HTMLElement>("[role^=menuitem]")];

  function toggle(shown: boolean) {
    menu.hidden = !shown;
    button.ariaExpanded = String(shown);
  }

  function open() {
    toggle(true);
    menu.replaceChildren(...options.render());
    (menu.querySelector<HTMLElement>("[aria-checked=true]") ?? items()[0])?.focus();
  }

  const close = () => toggle(false);

  /** Состав изменился: фокус остаётся на той же строке. */
  function refresh() {
    if (menu.hidden) return;
    const focused = menu.contains(document.activeElement);
    const key = document.activeElement?.closest<HTMLElement>(".picker-item")?.dataset.key;
    menu.replaceChildren(...options.render());
    if (!focused) return;
    // Без ключа только последний пункт, «Добавить».
    const row = key ? menu.querySelector<HTMLElement>(`[data-key="${CSS.escape(key)}"] [role]`) : items().at(-1);
    (row ?? items()[0])?.focus();
  }

  button.addEventListener("click", () => (menu.hidden ? open() : close()));
  button.addEventListener("keydown", (e) => {
    if (e.key !== "ArrowUp" && e.key !== "ArrowDown") return;
    e.preventDefault();
    e.stopPropagation();
    open();
  });
  menu.addEventListener("keydown", (e) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
    if (step) {
      const all = items();
      const row = document.activeElement?.closest(".picker-item")?.querySelector<HTMLElement>("[role]");
      const at = all.indexOf(row ?? (document.activeElement as HTMLElement));
      all[(at + step + all.length) % all.length]?.focus();
    } else if (e.key === "Escape") {
      close();
      button.focus();
    } else if (!options.onKey?.(e)) return;
    e.preventDefault();
    e.stopPropagation();
  });
  root.addEventListener("focusout", (e) => {
    // Без relatedTarget фокус ушёл из окна, например в системный выбор папки.
    if (e.relatedTarget && !root.contains(e.relatedTarget as Node)) close();
  });
  document.addEventListener("pointerdown", (e) => {
    if (!menu.hidden && !root.contains(e.target as Node)) close();
  });

  return { root, button, open, close, refresh, get shown() { return !menu.hidden; } };
}
