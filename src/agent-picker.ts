import type { Project, Provider } from "./api.ts";
import { el, setText } from "./dom.ts";
import { createMenu } from "./menu.ts";
import { settleProvider } from "./state.ts";
import { strings } from "./strings.ts";
import { setHint } from "./tip.ts";

/** Каким агентом запускать задачу. Выбор свой у каждого проекта и держится до отправки. */
export function createAgentPicker(onChosen: () => void, onChange: () => void) {
  const picked = new Map<string, Provider>();
  let project: Project | null = null;
  let providers: Provider[] = [];

  const of = ({ path, provider }: Project) => settleProvider(picked.get(path) ?? provider, providers);

  const menu = createMenu({
    label: strings.agent,
    render: () => providers.map((provider) => {
      const row = el("div", { className: "picker-item" },
        el("button", {
          type: "button",
          role: "menuitemradio",
          ariaChecked: String(!!project && of(project) === provider),
          onclick() {
            if (project) picked.set(project.path, provider);
            render();
            onChange();
            menu.close();
            onChosen();
          },
        }, el("span", { className: "name", textContent: strings.providers[provider] })));
      row.dataset.key = provider;
      return row;
    }),
  });
  menu.root.classList.add("agent");
  setHint(menu.button, () => (menu.shown ? null : { dim: strings.agentHint }));

  function render() {
    // Без проекта выбор не к чему отнести.
    menu.root.hidden = providers.length < 2 || !project;
    if (menu.root.hidden) {
      const focused = menu.root.contains(document.activeElement);
      menu.close();
      if (focused) onChosen();
    }
    if (!project) return;
    const name = strings.providers[of(project)];
    setText(menu.button, name);
    menu.button.ariaLabel = `${strings.agent}: ${name}`;
  }
  render();

  return {
    root: menu.root,
    of,
    show(next: Project | null) {
      const before = project && of(project);
      project = next;
      render();
      // Галочка в открытом меню не должна расходиться с кнопкой.
      if (next && of(next) !== before) menu.refresh();
    },
    update(next: Provider[]) {
      const changed = next.join() !== providers.join();
      providers = next;
      render();
      if (changed) menu.refresh();
    },
    pick: ({ path, provider }: Project) => void picked.set(path, provider),
    /** Отправлено: дальше агента помнит бэкенд. Выбранное за время отправки остаётся. */
    release({ path, provider }: Project) {
      if (picked.get(path) === provider) picked.delete(path);
    },
  };
}
