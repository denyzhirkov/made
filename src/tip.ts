import { el, setText } from "./dom.ts";

/** Подсказка в две ступени: имя обычным текстом, путь или клавиша приглушённым. */
export interface Hint {
  text?: string;
  dim?: string;
}

const DELAY = 500;
const GAP = 10;
const EDGE = 12;

const sources = new WeakMap<Element, () => Hint | null>();
const main = el("span", { className: "tip-text" });
const dim = el("span", { className: "tip-dim" });
const root = el("div", { id: "tip", className: "tip", role: "tooltip" }, main, dim);

let stage: HTMLElement | null = null;
let anchor: Element | null = null;
let timer = 0;
let navigated = -Infinity;

/** Подсказка нужна, только если добавляет то, чего на экране нет: `null` её отменяет. */
export function setHint(node: Element, source: () => Hint | null) {
  sources.set(node, source);
}

/** Текст не поместился и обрезан многоточием. */
export const isClipped = (node: Element) => node.scrollWidth > node.clientWidth + 1 || node.scrollHeight > node.clientHeight + 2;

export function hideTip() {
  clearTimeout(timer);
  anchor?.removeAttribute("aria-describedby");
  anchor = null;
  root.classList.remove("on");
}

function fill({ text = "", dim: quiet = "" }: Hint, pill: boolean) {
  setText(main, text);
  setText(dim, quiet);
  main.hidden = !text;
  dim.hidden = !quiet;
  root.classList.toggle("pill", pill);
}

function put(left: number, top: number) {
  Object.assign(root.style, { left: `${Math.round(left)}px`, top: `${Math.round(top)}px` });
  root.classList.add("on");
}

/** Отсчёт шага на нити: та же подсказка, но сразу и над точкой под курсором. */
export function pointTip(x: number, y: number, text: string) {
  if (!stage) return;
  clearTimeout(timer);
  fill({ text }, true);
  const area = stage.getBoundingClientRect();
  const [width, height] = [root.offsetWidth, root.offsetHeight];
  const left = Math.min(Math.max(x - area.left - width / 2, EDGE), area.width - width - EDGE);
  const above = Math.max(EDGE, y - area.top - height - 14);
  put(left, coversAsk(left, above, width, height) ? y - area.top + 14 : above);
}

/** Вопрос и команду не закрывает ни одна подсказка: закрытый вопрос перестаёт принимать нажатия. */
function coversAsk(left: number, top: number, width: number, height: number): boolean {
  const area = stage!.getBoundingClientRect();
  const [l, t] = [left + area.left, top + area.top];
  return [...stage!.querySelectorAll(`.view[data-view="${document.body.dataset.m}"] .ask`)].some((ask) => {
    const box = ask.getBoundingClientRect();
    return l < box.right && l + width > box.left && t < box.bottom && t + height > box.top;
  });
}

function show(node: Element) {
  const hint = sources.get(node)?.();
  if (!stage || !hint || !(hint.text || hint.dim) || !node.isConnected || node.closest("[hidden]")) return;
  fill(hint, false);
  const area = stage.getBoundingClientRect();
  const box = node.getBoundingClientRect();
  const [width, height] = [root.offsetWidth, root.offsetHeight];
  // Окно с карточкой меньше страницы: за её краем подсказку не видно.
  const card = node.closest("[data-tips]");
  const room = (card ?? stage).getBoundingClientRect();
  const edge = card ? 6 : EDGE;
  const [west, north] = [room.left - area.left + edge, room.top - area.top + edge];
  const [east, south] = [room.right - area.left - edge, room.bottom - area.top - edge];
  const x = Math.min(Math.max(box.left - area.left, west), east - width);
  const y = Math.min(Math.max(box.top - area.top, north), south - height);
  const places = [
    [x, box.bottom - area.top + GAP],
    [x, box.top - area.top - height - GAP],
    [box.right - area.left + GAP, y],
    [box.left - area.left - width - GAP, y],
  ] as const;
  const free = places.find(([left, top]) => {
    if (left < west || top < north || left + width > east || top + height > south) return false;
    return !coversAsk(left, top, width, height);
  });
  if (!free) return;
  anchor = node;
  node.setAttribute("aria-describedby", root.id);
  put(...free);
}

function plan(target: EventTarget | null) {
  let node = target instanceof Element ? target : null;
  while (node && !sources.has(node)) node = node.parentElement;
  if (node === anchor && node) return;
  hideTip();
  if (node) timer = window.setTimeout(show, DELAY, node);
}

export function createTips(host: HTMLElement) {
  stage = host;
  host.append(root);
  host.addEventListener("pointerover", (e) => plan(e.target));
  host.addEventListener("pointerleave", hideTip);
  document.addEventListener("keydown", (e) => {
    if (e.key === "Tab" || e.key.startsWith("Arrow")) navigated = performance.now();
    else hideTip();
  }, true);
  // Только когда фокус перевёл человек с клавиатуры, а не сам экран при открытии.
  host.addEventListener("focusin", (e) => performance.now() - navigated < 100 && plan(e.target));
  host.addEventListener("focusout", hideTip);
  for (const type of ["pointerdown", "wheel", "scroll"]) document.addEventListener(type, hideTip, { capture: true, passive: true });
  window.addEventListener("blur", hideTip);
  // Экран сменился или то, к чему относится подсказка, исчезло.
  new MutationObserver(hideTip).observe(document.body, { attributes: true, attributeFilter: ["data-m"] });
  new MutationObserver(() => anchor && (!anchor.isConnected || anchor.closest("[hidden]")) && hideTip())
    .observe(host, { childList: true, subtree: true });
}
