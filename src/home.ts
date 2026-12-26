import type { Project, Snapshot } from "./api.ts";
import { createAskSlot } from "./ask.ts";
import { createBypass } from "./bypass.ts";
import { createDrop, setDrop } from "./drops.ts";
import { el, setText } from "./dom.ts";
import { plural, reveal, tilde } from "./format.ts";
import { createMark } from "./mark.ts";
import { phrase } from "./phrase.ts";
import { askerName, placeOf, arrangeHome, groupProjects, subject } from "./projects.ts";
import type { ProjectGroup } from "./projects.ts";
import { headline, neighbor, survivor } from "./state.ts";
import type { Direction } from "./state.ts";
import { strings } from "./strings.ts";
import { isClipped, setHint } from "./tip.ts";

interface Item {
  root: HTMLElement;
  open: HTMLButtonElement;
  update(project: ProjectGroup, snapshot: Snapshot): void;
  tick(now: number): void;
}
interface Actions {
  onOpen: (id: string) => void;
  onReview: (id: string) => void;
  onSettings: () => void;
  onAdd: () => void;
  /** Дать первую задачу добавленному проекту. */
  onBegin: (project: Project) => void;
  /** Показать целиком то, что не поместилось. */
  onDetails: (text: string) => void;
}

/** «и ещё 2 сессии»: капля одна на проект, а сессий в ней может быть несколько. */
const others = ({ cards }: ProjectGroup) => (cards.length > 1 ? `, ${strings.andMore(plural(cards.length - 1, strings.sessionCount))}` : "");

/** Claude не подписываем: это обычный случай. */
const byline = ({ lead }: ProjectGroup) => (lead.provider === "claude" ? "" : strings.providers[lead.provider]);

/** Отмечаем проект, даже если без разрешений работает не самая срочная его сессия. */
const isBypassed = ({ cards }: ProjectGroup, { activity }: Snapshot) => cards.some((c) => activity[c.id]?.bypass);

function createField(path: string, { onOpen, onReview }: Actions): Item {
  let project: ProjectGroup;
  const drop = createDrop(path, "idle");
  const name = el("span", { className: "n el" });
  const about = el("span", { className: "s" });
  const state = el("span");
  const by = el("span", { className: "by" });
  const mark = createBypass();
  const meta = el("span", { className: "m num" }, state, el("span", { className: "visually-hidden", textContent: ", " }), by);
  const open = el("button", { type: "button", className: "open", onclick: () => onOpen(project.lead.id) }, drop, el("span", { className: "named" }, name, mark), about, meta);
  const review = el("button", { type: "button", className: "lk review", textContent: strings.reviewed, onclick: () => onReview(project.lead.id) });
  const root = el("li", { className: "pj" }, open, review);
  setHint(review, () => ({ dim: strings.space }));
  // Имя задачи нужно, только если в карточке вместо него что-то другое или оно не поместилось.
  setHint(open, () => ({
    text: name.textContent !== "" && isClipped(name) ? project.name : about.textContent !== project.lead.name || isClipped(about) ? project.lead.name : "",
    dim: tilde(path),
  }));
  open.dataset.path = path;
  return {
    root,
    open,
    update(next, snapshot) {
      project = next;
      setDrop(drop, path, next.tone, next.live);
      setText(name, next.name);
      setText(about, reveal(subject(next.lead, snapshot.activity[next.lead.id])) || strings.untitled);
      setText(by, byline(next));
      mark.hidden = !isBypassed(next, snapshot);
      open.dataset.id = next.lead.id;
      root.classList.toggle("hot", next.tone === "hot");
      root.classList.toggle("bad", next.tone === "bad");
      review.hidden = next.lead.group !== "review";
    },
    tick: (now) => setText(state, phrase(project.lead, now) + others(project)),
  };
}

function createQuiet(path: string, { onOpen }: Actions): Item {
  let project: ProjectGroup;
  const drop = createDrop(path, "idle");
  const text = el("span", { className: "el" });
  const mark = createBypass();
  const open = el("button", { type: "button", className: "open", onclick: () => onOpen(project.lead.id) }, drop, text, mark);
  const root = el("li", {}, open);
  setHint(open, () => ({ text: project.lead.name, dim: tilde(path) }));
  open.dataset.path = path;
  return {
    root,
    open,
    update(next, snapshot) {
      project = next;
      setDrop(drop, path, next.tone, next.live);
      mark.hidden = !isBypassed(next, snapshot);
      open.dataset.id = next.lead.id;
    },
    tick: (now) => setText(text, [project.name, phrase(project.lead, now), byline(project)].filter(Boolean).join(", ")),
  };
}

/** Место для нового проекта: пустая капля в конце поля. */
function createAdder(onAdd: () => void) {
  const open = el("button", { type: "button", className: "open", onclick: onAdd },
    el("span", { className: "drop-place", ariaHidden: "true" }), el("span", { className: "n el", textContent: strings.newProject }), el("span", { className: "s", textContent: strings.newProjectHint }));
  setHint(open, () => ({ dim: "⌘O" }));
  return el("li", { className: "pj add" }, open);
}

/** Добавленный проект, в котором ещё не было ни одной сессии. */
function createFresh(project: Project, onBegin: Actions["onBegin"]) {
  const open = el("button", { type: "button", className: "open", onclick: () => onBegin(project) },
    createDrop(project.path, "idle"), el("span", { className: "el", textContent: `${project.name}, ${strings.notStarted}` }));
  open.dataset.path = project.path;
  setHint(open, () => ({ dim: tilde(project.path) }));
  return el("li", {}, open);
}

export function createHome(actions: Actions) {
  // Герой: самый срочный вопрос или одна спокойная капля, вокруг которой ходят все субагенты.
  const heroDrop = createDrop("all", "idle");
  const heroName = el("button", { type: "button", className: "open name" });
  const heroState = el("span", { className: "num" });
  const heroBy = el("span", { className: "by" });
  const heroMark = createBypass();
  const heroWho = el("p", { className: "who" }, heroName, heroState, heroMark, heroBy);
  const slot = createAskSlot(true);
  const title = el("h1", { className: "q" });
  const about = el("p", { className: "cmd" });
  const act = el("button", { type: "button", className: "b p" });
  const actRow = el("div", { className: "bt open" }, act);
  const hero = el("section", { className: "hero" }, heroDrop, el("div", {}, heroWho, slot.root, title, about, actRow));

  const problemText = el("span", { className: "el", role: "alert" });
  const details = el("button", { type: "button", className: "lk", textContent: strings.details, onclick: () => actions.onDetails(problemText.textContent) });
  const problem = el("p", { className: "problem", hidden: true }, problemText, details);
  const field = el("ul", { className: "field" }, createAdder(actions.onAdd));
  const quiet = el("ul", { className: "rest" });
  const fresh = el("ul", { className: "rest" });
  const settings = el("button", { type: "button", className: "lk", textContent: strings.settings, onclick: actions.onSettings });
  setHint(settings, () => ({ dim: "⌘," }));
  const foot = el("div", { className: "foot" }, el("div", { className: "rests" }, fresh, quiet), settings);
  const scroller = el("div", { className: "scroll" }, problem, hero, field, foot);
  scroller.dataset.clip = "";
  const root = el("div", { className: "home" }, createMark(), scroller);

  const fields = new Map<string, Item>();
  const quiets = new Map<string, Item>();
  let lead: ProjectGroup | null = null;
  let shown = "";
  const openHero = () => lead && actions.onOpen(lead.lead.id);
  setHint(heroName, () => lead && { text: lead.lead.name, dim: tilde(lead.path) });
  heroName.addEventListener("click", openHero);
  heroDrop.addEventListener("click", openHero);

  const stops = () => [...scroller.querySelectorAll<HTMLElement>(".open:is(button)")].filter((n) => !n.closest("[hidden]"));
  const paths = () => stops().flatMap((n) => n.dataset.path ?? []);
  const find = (path: string | null | undefined) => (path ? stops().find((n) => n.dataset.path === path) : undefined);

  /** Переставляет только сдвинувшееся: остальное сохраняет фокус и нажатие мыши. */
  function arrange(list: HTMLElement, items: Map<string, Item>, projects: ProjectGroup[], snapshot: Snapshot, create: typeof createField) {
    const present = new Set(projects.map((p) => p.path));
    for (const [path, item] of items) {
      if (present.has(path)) continue;
      item.root.remove();
      items.delete(path);
    }
    projects.forEach((project, at) => {
      let item = items.get(project.path);
      if (!item) items.set(project.path, (item = create(project.path, actions)));
      item.update(project, snapshot);
      if (list.children[at] !== item.root) list.insertBefore(item.root, list.children[at] ?? null);
    });
  }

  function showHero(snapshot: Snapshot, active: ProjectGroup[]) {
    const kind = headline(snapshot);
    hero.classList.toggle("asking", !!lead);
    heroWho.hidden = !lead;
    if (lead) {
      const card = lead.lead;
      const activity = snapshot.activity[card.id];
      setDrop(heroDrop, lead.path, "hot", lead.live);
      setText(heroName, lead.name);
      setText(heroBy, byline(lead));
      heroMark.hidden = !isBypassed(lead, snapshot);
      heroName.dataset.path = lead.path;
      heroName.dataset.id = card.id;
      const known = slot.show(placeOf(lead, card), activity?.asks ?? [], (id) => askerName(activity, id), openHero);
      title.hidden = about.hidden = actRow.hidden = known;
      setText(title, card.name || strings.untitled);
      setText(about, card.kind === "interactive" ? strings.answerInYourTerminal : strings.answerInTerminal);
      setText(act, strings.open);
      act.onclick = openHero;
      return;
    }
    slot.show("", [], () => null, openHero);
    const working = active.filter((p) => p.tone === "work");
    setDrop(heroDrop, "all", kind === "unreachable" ? "bad" : working.length ? "work" : active.length ? "ok" : "idle", working.reduce((sum, p) => sum + p.live, 0));
    delete heroName.dataset.path;
    title.hidden = about.hidden = false;
    setText(title, strings.headlines[kind]);
    const finished = active.length - working.length;
    const summary = [
      working.length && plural(working.length, strings.workingCount),
      finished && plural(finished, strings.finishedCount),
    ].filter(Boolean).join(", ");
    setText(about, {
      loading: strings.loadingHint, unreachable: snapshot.error ?? "", empty: strings.emptyHint, waiting: "",
      nobodyStale: summary || strings.allQuiet, nobody: summary || strings.allQuiet,
    }[kind]);
    actRow.hidden = kind !== "unreachable";
    setText(act, strings.settings);
    act.onclick = actions.onSettings;
  }

  function tick(now: number) {
    if (lead) setText(heroState, phrase(lead.lead, now) + others(lead));
    for (const item of [...fields.values(), ...quiets.values()]) item.tick(now);
  }

  return {
    root,
    scroller,
    /** Чей вопрос сейчас показан. */
    get asker() {
      return lead?.name ?? "";
    },
    tick,
    focus(path?: string | null) {
      // Кнопка нового проекта не в счёт: сюда приходят к тому, кто ждёт.
      const target = find(path) ?? stops().find((n) => n.dataset.path);
      target?.focus();
      return target !== undefined;
    },
    update(snapshot: Snapshot) {
      const stale = snapshot.error && snapshot.loaded ? `${strings.stale} ${snapshot.error}` : "";
      problem.hidden = !stale;
      setText(problemText, stale);
      details.hidden = !stale || !isClipped(problemText);

      const next = JSON.stringify([snapshot.cards, snapshot.projects, snapshot.activity, snapshot.loaded, snapshot.error]);
      if (next === shown) return;
      shown = next;

      const focused = document.activeElement as HTMLElement | null;
      const focusedPath = scroller.contains(focused) ? focused?.closest("li")?.querySelector<HTMLElement>(".open")?.dataset.path ?? focused?.dataset.path : undefined;
      const before = paths();
      const scroll = scroller.scrollTop;

      const home = arrangeHome(groupProjects(snapshot));
      lead = home.hero;
      showHero(snapshot, home.field);
      arrange(field, fields, home.field, snapshot, createField);
      arrange(quiet, quiets, home.rest, snapshot, createQuiet as typeof createField);
      quiet.hidden = !home.rest.length;
      const begun = new Set(snapshot.cards.map((c) => c.projectPath));
      const unbegun = snapshot.projects.filter((p) => p.saved && !begun.has(p.path));
      fresh.hidden = !unbegun.length;
      if (fresh.dataset.key !== JSON.stringify(unbegun)) {
        fresh.dataset.key = JSON.stringify(unbegun);
        fresh.replaceChildren(...unbegun.map((p) => createFresh(p, actions.onBegin)));
      }
      field.classList.toggle("many", home.field.length > 8);
      scroller.scrollTop = scroll;
      tick(Date.now());

      if (focusedPath && root.closest<HTMLElement>(".view")?.dataset.view === document.body.dataset.m && document.activeElement !== focused) {
        const after = paths();
        const target = after.includes(focusedPath) ? focusedPath : survivor(before, after, focusedPath);
        (find(target) ?? stops()[0])?.focus({ preventScroll: true });
      }
    },
    /** `false`, если двигаться некуда: снизу начинается строка ввода. */
    move(direction: Direction): boolean {
      const all = stops();
      const current = document.activeElement as HTMLElement;
      const at = scroller.contains(current) && current !== scroller ? (current.closest("li")?.querySelector<HTMLElement>(".open") ?? current) : null;
      const rects = all.map((n) => n.getBoundingClientRect());
      const next = at ? all[neighbor(at.getBoundingClientRect(), rects, direction)] : all[0];
      next?.focus();
      return next !== undefined;
    },
    focusLast: () => stops().at(-1)?.focus(),
  };
}
