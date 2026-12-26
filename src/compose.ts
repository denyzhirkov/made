import { startTask } from "./api.ts";
import type { ApiError, Project, Snapshot } from "./api.ts";
import { createAgentPicker } from "./agent-picker.ts";
import { el } from "./dom.ts";
import { promptOf } from "./draft.ts";
import { createEntry } from "./entry.ts";
import { createKeep } from "./keep.ts";
import { createPicker } from "./picker.ts";
import { strings } from "./strings.ts";

/** Новая задача: ещё одна строка списка, в которой проект уже стоит, а текст пишет человек. */
export function createCompose(options: {
  onTrust: (project: Project) => void;
  /** Можно ли сменить экран самим: ответ приходит с задержкой, человек мог уйти к другому делу. */
  mayInterrupt: () => boolean;
  /** Первая сессия нового проекта появилась в списке. */
  onBegun: (id: string) => void;
}) {
  let awaited: string | null = null;
  /** Проект, которому дают первую задачу: после запуска откроем его сами. */
  let beginning: string | null = null;

  function begin(project: Project) {
    picker.choose(project);
    beginning = project.path;
    entry.status(strings.beginProject(project.name));
    entry.input.focus();
  }

  const keep = createKeep(() => entry.input.focus());
  /** Гасит простаивающие сессии только Claude Code, для Codex выбирать нечего. */
  const showKeep = (project = picker.chosen) => keep.show(project && agent.of(project) === "claude" ? project : null);
  const agent = createAgentPicker(() => entry.input.focus(), () => showKeep());
  const picker = createPicker({
    onProject(project) {
      agent.show(project);
      showKeep(project);
    },
    onChosen() {
      if (beginning) entry.status("");
      beginning = null;
      entry.input.focus();
    },
    onAdded: begin,
    onError: (message) => entry.status(message, "error"),
  });
  const entry = createEntry({
    lead: el("div", { className: "leads" }, picker.root, agent.root, keep.root),
    label: strings.newTask,
    placeholder: strings.newTask,
    submitLabel: strings.start,
    busyLabel: strings.starting,
    hint: "⌘N",
    async onSubmit(draft, ready) {
      awaited = null;
      const { chosen } = picker;
      if (!chosen) {
        entry.status(strings.noProject, "error");
        picker.open();
        return false;
      }
      const project = { ...chosen, provider: agent.of(chosen), keep: keep.of(chosen) };
      try {
        await ready;
        awaited = await startTask(project.path, promptOf(draft), project.provider, project.keep);
        agent.release(project);
        keep.release(project);
        picker.remember(project);
        entry.status(strings.started(project.name));
        return true;
      } catch (error) {
        if ((error as ApiError)?.code !== "untrusted") throw error;
        entry.status(strings.untrusted(project.name, strings.providers[project.provider]), "plain", {
          label: strings.openTerminal,
          run: () => options.onTrust(project),
        });
        if (options.mayInterrupt()) options.onTrust(project);
        return false;
      }
    },
  });

  return {
    root: entry.root,
    entry,
    input: entry.input,
    openPicker: picker.open,
    addProject: () => void picker.add(),
    begin,
    /** Проект, агент и «не гасить» те же, для которых спрашивали доверие, даже если выбор с тех пор сменили. */
    sendAgain(project: Project) {
      agent.pick(project);
      keep.pick(project);
      picker.choose(project);
      return entry.submit();
    },
    status: entry.status,
    /** Открыт системный выбор папки: окно теряет фокус, но человек никуда не ушёл. */
    get choosing() {
      return picker.choosing;
    },
    update(snapshot: Snapshot) {
      agent.update(snapshot.providers);
      picker.update(snapshot);
      const started = awaited && snapshot.cards.find((c) => c.shortId === awaited);
      if (started) {
        awaited = null;
        entry.status("");
        const first = started.projectPath === beginning;
        beginning = null;
        // Не из середины перерисовки: экран сменится под ней.
        if (first && entry.empty && options.mayInterrupt()) queueMicrotask(() => options.onBegun(started.id));
      }
    },
  };
}
