import { pickProject, removeProject } from "./api.ts";
import type { Project, Snapshot } from "./api.ts";
import { el, errorText } from "./dom.ts";
import { tilde } from "./format.ts";
import { settleProject } from "./state.ts";
import { strings } from "./strings.ts";
import { isClipped, setHint } from "./tip.ts";

const STORED = "project";

export function createPicker(options: { onChosen: () => void; onAdded: (project: Project) => void; onError: (message: string) => void }) {
  const button = el("button", { type: "button", className: "picker-button", ariaHasPopup: "menu" });
  const menu = el("div", { className: "picker-menu", role: "menu", ariaLabel: strings.project, hidden: true });
  const root = el("div", { className: "picker" }, button, menu);
  let projects: Project[] = [];
  let chosen: Project | null = null;
  let choosing = false;

  const items = () => [...menu.querySelectorAll<HTMLElement>("[role^=menuitem]")];

  function choose(project: Project | null) {
    chosen = project;
    if (project) localStorage.setItem(STORED, project.path);
    renderButton();
  }

  function renderButton() {
    button.textContent = chosen?.name ?? strings.chooseProject;
    button.ariaLabel = `${strings.project}: ${button.textContent}`;
    button.ariaExpanded = String(!menu.hidden);
  }

  function renderMenu() {
    const focused = document.activeElement?.closest<HTMLElement>(".picker-item")?.dataset.path;
    menu.replaceChildren(
      ...projects.map((project) => {
        const row = el(
          "div",
          { className: "picker-item" },
          el(
            "button",
            {
              type: "button",
              role: "menuitemradio",
              ariaChecked: String(project.path === chosen?.path),
              onclick: () => {
                choose(project);
                close();
                options.onChosen();
              },
            },
            el("span", { className: "name", textContent: project.name }),
            el("span", { className: "path", textContent: tilde(project.path) }),
          ),
        );
        row.dataset.path = project.path;
        if (project.saved) {
          row.append(
            el("button", {
              type: "button",
              className: "lk",
              textContent: strings.removeProject,
              ariaLabel: `${strings.removeProject} ${project.name}`,
              onclick: () => void remove(project),
            }),
          );
        }
        return row;
      }),
      el("button", {
        type: "button",
        className: "picker-add",
        role: "menuitem",
        textContent: strings.addProject,
        onclick: () => void add(),
      }),
    );
    if (focused) {
      const row = menu.querySelector<HTMLElement>(`[data-path="${CSS.escape(focused)}"] [role]`);
      (row ?? items()[0])?.focus();
    }
  }

  function open() {
    menu.hidden = false;
    renderButton();
    renderMenu();
    (menu.querySelector<HTMLElement>("[aria-checked=true]") ?? items()[0])?.focus();
  }

  function close() {
    menu.hidden = true;
    renderButton();
  }

  function setProjects(next: Project[]) {
    if (JSON.stringify(next) === JSON.stringify(projects)) return;
    projects = next;
    if (!menu.hidden) renderMenu();
  }

  function update(snapshot: Snapshot) {
    const settled = settleProject(chosen, localStorage.getItem(STORED), snapshot);
    if (settled !== chosen) {
      chosen = settled;
      renderButton();
    }
    setProjects(snapshot.projects);
  }

  async function add() {
    if (choosing) return;
    choosing = true;
    try {
      const project = await pickProject();
      if (!project) return;
      if (!projects.some((p) => p.path === project.path)) setProjects([...projects, project]);
      choose(project);
      close();
      options.onAdded(project);
    } catch (error) {
      options.onError(errorText(error));
    } finally {
      choosing = false;
    }
  }

  async function remove(project: Project) {
    try {
      await removeProject(project.path);
      const rest = projects.filter((p) => p.path !== project.path);
      if (chosen?.path === project.path) choose(rest[0] ?? null);
      setProjects(rest);
    } catch (error) {
      options.onError(errorText(error));
    }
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
    } else if (e.key === "Backspace" || e.key === "Delete") {
      const path = document.activeElement?.closest<HTMLElement>(".picker-item")?.dataset.path;
      const project = projects.find((p) => p.path === path);
      if (project?.saved) void remove(project);
    } else return;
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

  setHint(button, () => (menu.hidden && chosen ? { text: isClipped(button) ? chosen.name : "", dim: `${tilde(chosen.path)}, ⌘P` } : null));
  renderButton();
  return { root, update, open, add, choose, get chosen() { return chosen; }, get choosing() { return choosing; } };
}
