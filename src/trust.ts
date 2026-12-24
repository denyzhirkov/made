import type { Project } from "./api.ts";
import { el } from "./dom.ts";
import { createDrop } from "./drops.ts";
import { backButton } from "./session.ts";
import type { View } from "./session.ts";
import { strings } from "./strings.ts";
import { createTerminal } from "./terminal.ts";
import { setHint } from "./tip.ts";

/** Обычный `claude` в папке: доверие подтверждает человек, MADE только показывает терминал. */
export function createTrust(project: Project, options: { onBack: () => void; onSendAgain: () => void }): View {
  const terminal = createTerminal({ kind: "trust", projectPath: project.path }, () => sendAgain.focus());
  const sendAgain = el("button", {
    type: "button",
    className: "b p",
    textContent: strings.sendAgain,
    onclick: options.onSendAgain,
  });
  setHint(sendAgain, () => ({ dim: "⌘R" }));
  const root = el(
    "main",
    { className: "session trust wide on-terminal" },
    el("header", { className: "ph" },
      createDrop(project.path, "idle"),
      el("div", { className: "names" },
        el("div", {}, el("h1", { className: "el", textContent: strings.trustTitle })),
        el("p", { textContent: strings.untrusted(project.name, strings.providers[project.provider]) })),
      el("div", { className: "tools" }, backButton(options.onBack))),
    el("div", { className: "body" }, terminal.root),
    el("div", { className: "entry" }, sendAgain),
  );
  return {
    root,
    entry: null,
    cardId: null,
    identity: null,
    mount() {
      terminal.open();
      terminal.focus();
    },
    update() {},
    tick() {},
    reveal: terminal.reveal,
    focusTerminal: terminal.focus,
    focusReply: () => sendAgain.focus(),
    askStop() {},
    cancel: () => false,
    dispose: terminal.dispose,
  };
}
