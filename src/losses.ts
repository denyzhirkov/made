import { el } from "./dom.ts";
import { SETTLE_MS } from "./guard.ts";
import { strings } from "./strings.ts";

/** Сообщения, которые нельзя пропустить: их убирает только человек, и сворачивание панели их не стирает. */
export function createLosses(onChange: (latest: string) => void) {
  const root = el("div", { className: "losses" });
  const shown = new Set<string>();
  let changedAt = -Infinity;
  return {
    root,
    get any() {
      return shown.size > 0;
    },
    add(title: string, text: string, tone: "plain" | "error" = "error") {
      const key = JSON.stringify([title, text]);
      if (shown.has(key)) return;
      const button = el("button", { type: "button", className: "b", textContent: strings.gotIt });
      const item = el("section", { className: "loss", role: "alert" },
        el("div", {}, el("p", { className: tone === "error" ? "error" : "", textContent: title }), ...(text ? [el("p", { textContent: text })] : [])),
        button);
      button.addEventListener("click", () => {
        // Список сдвинулся: второй щелчок пришёлся бы на соседнее, ещё не прочитанное.
        if (performance.now() - changedAt < SETTLE_MS) return;
        changedAt = performance.now();
        shown.delete(key);
        item.remove();
        onChange(root.lastElementChild?.querySelector("p")?.textContent ?? "");
      });
      shown.add(key);
      root.append(item);
      onChange(title);
      changedAt = performance.now();
    },
  };
}
