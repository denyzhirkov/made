import { onHover, type Snapshot } from "./api.ts";
import { createDrop, setDrop } from "./drops.ts";
import { el, setChildren, setText } from "./dom.ts";
import { plural } from "./format.ts";
import { phrase } from "./phrase.ts";
import { arrangeHome, groupProjects, type ProjectGroup } from "./projects.ts";
import { headline } from "./state.ts";
import { strings } from "./strings.ts";

const MAX_DROPS = 5;

export function createCapsule({ onOpen, onProject }: { onOpen: () => void; onProject: (id: string) => void }) {
  const row = el("span", { className: "ds" });
  const more = el("span", { className: "more num" });
  const name = el("b");
  const what = el("span");
  const root = el("button", { type: "button", id: "cap", className: "view", onclick: click },
    row, more, el("span", { className: "tx el" }, name, " ", what));
  root.dataset.view = "cap";
  const drops = new Map<string, HTMLElement>();
  let shown: ProjectGroup[] = [];
  let usual: [string, string] = ["", ""];
  let cursor: number | null = null;
  let notice = "";

  /** Подсказке нет места: окно не больше капсулы. Поэтому подпись на время рассказывает о капле под курсором. */
  function label() {
    // Ищем заново: капли могли поменяться местами под неподвижным курсором.
    const project = cursor === null ? undefined : under(cursor);
    const [first, second] = project ? [project.name, phrase(project.lead, Date.now())] : notice ? ["", notice] : usual;
    setText(name, first);
    setText(what, second);
  }
  function under(x: number) {
    const half = parseFloat(getComputedStyle(row).columnGap) / 2 || 0;
    return shown.find((p) => {
      const box = drops.get(p.path)!.getBoundingClientRect();
      return x >= box.left - half && x < box.right + half;
    });
  }
  function point(x: number | null) {
    cursor = x;
    label();
  }
  function click(e: MouseEvent) {
    // У нажатия с клавиатуры координат нет, оно раскрывает панель целиком.
    const project = e.detail ? under(e.clientX) : undefined;
    if (project) onProject(project.lead.id);
    else onOpen();
  }
  /** Курсор над карточкой с вопросом сюда не относится. */
  const isOver = (y: number) => y >= 0 && y < root.offsetHeight;
  void onHover((at) => point(at && isOver(at[1]) ? innerWidth / 2 + at[0] : null));
  root.addEventListener("pointermove", (e) => point(e.clientX));
  root.addEventListener("pointerleave", () => point(null));

  return {
    root,
    dropAt: (x: number, y: number) => (isOver(y - root.getBoundingClientRect().top) && under(x)?.path) || null,
    /** Капли может не быть, если проектов слишком много. */
    dropOf: (path: string): Element => drops.get(path) ?? more,
    /** Непринятый ответ виден и в свёрнутой панели, целиком он в самой панели. */
    notify(text: string) {
      notice = text;
      label();
    },
    /** Окно сменило размер, и об ушедшем курсоре система может не сообщить. */
    leave: () => point(null),
    update(snapshot: Snapshot) {
      const { hero, field, rest } = arrangeHome(groupProjects(snapshot));
      const active = hero ? [hero, ...field] : field;
      // Без живых проектов капсула всё равно показывает, что они есть.
      shown = (active.length ? active : rest).slice(0, MAX_DROPS);
      const nodes = shown.map((p) => {
        const node = drops.get(p.path) ?? createDrop(p.path, p.tone);
        setDrop(node, p.path, p.tone, p.live);
        drops.set(p.path, node);
        return node;
      });
      setChildren(row, nodes);
      for (const key of drops.keys()) if (!shown.some((p) => p.path === key)) drops.delete(key);
      setText(more, active.length > MAX_DROPS ? `+${active.length - MAX_DROPS}` : "");

      const kind = headline(snapshot);
      const working = active.filter((p) => p.tone === "work").length;
      const asking = active.filter((p) => p.tone === "hot").length;
      let text: [string, string] = ["", strings.headlines[kind]];
      if (hero?.lead.phase.kind === "waiting") {
        text = [hero.name, `${strings.waits} ${strings.needs[hero.lead.phase.reason]}${asking > 1 ? `, ${strings.andMore(asking - 1)}` : ""}`];
      } else if (kind === "nobody" && working) text = [strings.headlines.nobody, plural(working, strings.workingCount)];
      usual = text;
      label();
    },
  };
}
