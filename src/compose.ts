import { startTask } from "./api.ts";
import type { ApiError, Project, Snapshot } from "./api.ts";
import { createEntry } from "./entry.ts";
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

  const picker = createPicker({
    onChosen() {
      if (beginning) entry.status("");
      beginning = null;
      entry.input.focus();
    },
    onAdded: begin,
    onError: (message) => entry.status(message, "error"),
  });
  const entry = createEntry({
    lead: picker.root,
    label: strings.newTask,
    placeholder: strings.newTask,
    submitLabel: strings.start,
    busyLabel: strings.starting,
    hint: "⌘N",
    async onSubmit(text) {
      awaited = null;
      const project = picker.chosen;
      if (!project) {
        entry.status(strings.noProject, "error");
        picker.open();
        return false;
      }
      try {
        awaited = await startTask(project.path, text);
        entry.status(strings.started(project.name));
        return true;
      } catch (error) {
        if ((error as ApiError)?.code !== "untrusted") throw error;
        entry.status(strings.untrusted(project.name), "plain", {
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
    /** Проект тот же, для которого спрашивали доверие, даже если выбор с тех пор сменили. */
    sendAgain(project: Project) {
      picker.choose(project);
      return entry.submit();
    },
    status: entry.status,
    /** Открыт системный выбор папки: окно теряет фокус, но человек никуда не ушёл. */
    get choosing() {
      return picker.choosing;
    },
    update(snapshot: Snapshot) {
      picker.update(snapshot);
      const started = awaited && snapshot.cards.find((c) => c.shortId === awaited);
      if (started) {
        awaited = null;
        entry.status("");
        const first = started.projectPath === beginning;
        beginning = null;
        // Не из середины перерисовки: экран сменится под ней.
        if (first && !entry.input.value && options.mayInterrupt()) queueMicrotask(() => options.onBegun(started.id));
      }
    },
  };
}
