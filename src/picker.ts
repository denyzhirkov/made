import { pickProject, removeProject } from "./api.ts";
import type { Project, Snapshot } from "./api.ts";
import { el, errorText } from "./dom.ts";
import { tilde } from "./format.ts";
import { createMenu } from "./menu.ts";
import { settleProject } from "./state.ts";
import { strings } from "./strings.ts";
import { isClipped, setHint } from "./tip.ts";

const STORED = "project";

export function createPicker(options: {
  onChosen: () => void;
  onAdded: (project: Project) => void;
  onError: (message: string) => void;
  /** Проект в кнопке: после каждого выбора и снимка. */
  onProject: (project: Project | null) => void;
}) {
  let projects: Project[] = [];
  let chosen: Project | null = null;
  let choosing = false;

  const menu = createMenu({
    label: strings.project,
    render: renderItems,
    onKey(e) {
      if (e.key !== "Backspace" && e.key !== "Delete") return false;
      const path = document.activeElement?.closest<HTMLElement>(".picker-item")?.dataset.key;
      const project = projects.find((p) => p.path === path);
      if (project?.saved) void remove(project);
      return true;
    },
  });
  const { button } = menu;
  /** Выбранный, каким его знает последний снимок. */
  const known = () => projects.find((p) => p.path === chosen?.path) ?? chosen;

  function choose(project: Project | null) {
    chosen = project;
    if (project) localStorage.setItem(STORED, project.path);
    renderButton();
    options.onProject(known());
  }

  function renderButton() {
    button.textContent = chosen?.name ?? strings.chooseProject;
    button.ariaLabel = `${strings.project}: ${button.textContent}`;
  }

  function renderItems() {
    return [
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
                menu.close();
                options.onChosen();
              },
            },
            el("span", { className: "name", textContent: project.name }),
            el("span", { className: "path", textContent: tilde(project.path) }),
          ),
        );
        row.dataset.key = project.path;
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
    ];
  }

  function setProjects(next: Project[]) {
    if (JSON.stringify(next) === JSON.stringify(projects)) return;
    projects = next;
    menu.refresh();
  }

  function update(snapshot: Snapshot) {
    const settled = settleProject(chosen, localStorage.getItem(STORED), snapshot);
    if (settled !== chosen) {
      chosen = settled;
      renderButton();
    }
    setProjects(snapshot.projects);
    options.onProject(known());
  }

  async function add() {
    if (choosing) return;
    choosing = true;
    try {
      const project = await pickProject();
      if (!project) return;
      if (!projects.some((p) => p.path === project.path)) setProjects([...projects, project]);
      choose(project);
      menu.close();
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

  setHint(button, () => (!menu.shown && chosen ? { text: isClipped(button) ? chosen.name : "", dim: `${tilde(chosen.path)}, ⌘P` } : null));
  renderButton();
  return {
    root: menu.root, update, open: menu.open, add, choose,
    /** С чем запустили задачу: снимок подтвердит это чуть позже. */
    remember({ path, provider, keep }: Project) {
      setProjects(projects.map((p) => (p.path === path ? { ...p, provider, keep } : p)));
      options.onProject(known());
    },
    get chosen() { return known(); },
    get choosing() { return choosing; },
  };
}
