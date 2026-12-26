import type { ApiError } from "./api.ts";

export function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<HTMLElementTagNameMap[K]> = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = Object.assign(document.createElement(tag), props);
  // Без явного tabindex WebKit на macOS пропускает кнопки при переходе по Tab.
  if (tag === "button") node.tabIndex = 0;
  node.append(...children);
  return node;
}

export const svg = (tag: string, attributes: Record<string, string | number>) => {
  const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, String(value));
  return node;
};

/** Не трогает DOM без нужды: снимок приходит каждые 1,5 с и чаще всего ничего не меняет. */
export function setText(node: HTMLElement, text: string) {
  if (node.textContent !== text) node.textContent = text;
}

export function errorText(error: unknown): string {
  return typeof error === "object" && error !== null && "message" in error
    ? String((error as ApiError).message)
    : String(error);
}

/** keyCode 229: в WebKit Enter, завершающий ввод IME, приходит уже без isComposing. */
export const isEnter = (e: KeyboardEvent) => e.key === "Enter" && !e.isComposing && e.keyCode !== 229;

/** Путей файла из Finder WebKit странице не даёт, а рядом с текстом картинка обычно лишь его снимок. */
export const isOnlyFiles = ({ clipboardData }: ClipboardEvent) =>
  !!clipboardData?.types.includes("Files") && !clipboardData.getData("text/plain");

/** Заменяет детей, только если они другие: фокус и начатое нажатие остаются на месте. */
export function setChildren(node: HTMLElement, children: Node[]) {
  if (children.length === node.childNodes.length && children.every((c, i) => c === node.childNodes[i])) return;
  node.replaceChildren(...children);
}

const FOCUSABLE = "button, input, textarea, select, a[href], [tabindex]";

/**
 * Tab по кругу внутри `scope`. С последнего элемента WKWebView отдаёт фокус
 * за пределы страницы, а потеря фокуса сворачивает панель.
 */
export function cycleFocus(scope: ParentNode, back: boolean) {
  const nodes = [...scope.querySelectorAll<HTMLElement>(FOCUSABLE)].filter((node) =>
    node.tabIndex >= 0 && !node.matches(":disabled") && node.checkVisibility({ visibilityProperty: true }));
  const at = nodes.indexOf(document.activeElement as HTMLElement);
  const next = at < 0 ? (back ? nodes.length - 1 : 0) : (at + (back ? -1 : 1) + nodes.length) % nodes.length;
  nodes[next]?.focus();
}
