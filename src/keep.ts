import type { Project } from "./api.ts";
import { el } from "./dom.ts";
import { strings } from "./strings.ts";
import { setHint } from "./tip.ts";

/** Не гасить ли сессию после завершения. Выбор свой у каждого проекта и держится до отправки. */
export function createKeep(onChosen: () => void) {
  const picked = new Map<string, boolean>();
  let project: Project | null = null;

  const of = ({ path, keep }: Project) => picked.get(path) ?? keep;

  const root = el("button", {
    type: "button",
    className: "keep",
    role: "switch",
    textContent: strings.keep,
    onclick() {
      if (project) picked.set(project.path, !of(project));
      render();
      onChosen();
    },
  });
  setHint(root, () => ({ dim: strings.keepHint }));

  function render() {
    root.hidden = !project;
    root.ariaChecked = String(!!project && of(project));
  }
  render();

  return {
    root,
    of,
    show(next: Project | null) {
      project = next;
      render();
    },
    pick: ({ path, keep }: Project) => void picked.set(path, keep),
    /** Отправлено: дальше помнит бэкенд. Выбранное за время отправки остаётся. */
    release({ path, keep }: Project) {
      if (picked.get(path) === keep) picked.delete(path);
    },
  };
}
