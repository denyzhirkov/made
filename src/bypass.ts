import { el } from "./dom.ts";
import { strings } from "./strings.ts";
import { setHint } from "./tip.ts";

/** Отметка у сессии, которая работает без запросов разрешений. Скрыта, пока это не так. */
export function createBypass() {
  const node = el("span", { className: "bypass", textContent: strings.noApprovals, hidden: true });
  setHint(node, () => ({ text: strings.noApprovalsHint }));
  return node;
}
