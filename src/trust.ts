import type { Card, Project } from "./api.ts";
import { el } from "./dom.ts";
import { createDrop } from "./drops.ts";
import { backButton } from "./session.ts";
import type { View } from "./session.ts";
import { gainedTrust } from "./state.ts";
import { strings } from "./strings.ts";
import { createTerminal } from "./terminal.ts";

/** Обычный `claude` в папке: доверие подтверждает человек, MADE показывает терминал и потом сама отправляет задачу. */
export function createTrust(project: Project, options: { onBack: () => void; onSendAgain: () => void }): View {
  const terminal = createTerminal({ kind: "trust", projectPath: project.path });
  /** Сессии, которые были до этого экрана. */
  let before: Card[] | null = null;
  let left = false;
  const sendAgain = el("button", {
    type: "button",
    className: "b",
    textContent: strings.sendAgain,
    onclick: options.onSendAgain,
  });
  const tools = el("div", { className: "tools" }, backButton(options.onBack));
  const root = el(
    "main",
    { className: "session trust wide on-terminal" },
    el("header", { className: "ph" },
      createDrop(project.path, "idle"),
      el("div", { className: "names" },
        el("div", {}, el("h1", { className: "el", textContent: strings.trustTitle })),
        el("p", { textContent: strings.trustHow(project.name) })),
      tools),
    el("div", { className: "body" }, terminal.root),
    el("div", { className: "entry" }, sendAgain),
  );
  return {
    root,
    tools,
    inlet: null,
    cardId: null,
    identity: null,
    mount() {
      terminal.open();
      terminal.focus();
    },
    update({ cards }) {
      before ??= cards;
      if (left || !gainedTrust(cards, before, project.path)) return;
      // Не из середины перерисовки: экран сменится под ней.
      queueMicrotask(() => {
        if (!left) options.onSendAgain();
      });
    },
    tick() {},
    reveal: terminal.reveal,
    focusTerminal: terminal.focus,
    focus: () => sendAgain.focus(),
    askStop() {},
    cancel: () => false,
    dispose() {
      left = true;
      terminal.dispose();
    },
  };
}
