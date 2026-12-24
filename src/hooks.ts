import { applyHooks, planHooks } from "./api.ts";
import type { HooksPlan } from "./api.ts";
import { el, errorText } from "./dom.ts";
import { reveal } from "./format.ts";
import { createGuard } from "./guard.ts";
import { strings } from "./strings.ts";

/** Подключение сессий из терминала: показывает точный diff и меняет файл только по кнопке. */
export function createHooks(options: {
  /** Окно закрыли раньше, чем файл изменился: итог нужно показать в другом месте. */
  onLateResult: (text: string, tone: "plain" | "error") => void;
}) {
  const root = el("dialog", { className: "hooks", ariaLabel: strings.hooksTitle });
  // Растёт при каждом открытии: ответ для закрытого окна не должен менять новое.
  let generation = 0;
  let guard: ReturnType<typeof createGuard> | null = null;

  const close = (label: string) => el("button", { type: "button", className: "b", textContent: label, onclick: () => root.close() });
  const button = (label: string, onclick: () => void) => el("button", { type: "button", className: "b p", textContent: label, onclick });

  function show(text: string, buttons: Node[], extra: Node[] = [], tone = "") {
    root.replaceChildren(
      el("h2", { textContent: strings.hooksTitle }),
      el("p", { className: tone, role: "status", textContent: text }),
      ...extra,
      el("div", { className: "actions" }, ...buttons),
    );
    root.querySelector<HTMLElement>(".actions button")?.focus();
  }

  /** `problem` — почему прошлый вариант не применился: тогда показываем новый и спрашиваем снова. */
  async function load(install: boolean, problem = "") {
    const mine = ++generation;
    show(strings.hooksChecking, [close(strings.cancel)]);
    try {
      const plan = await planHooks(install);
      if (mine === generation) propose(install, plan, problem);
    } catch (error) {
      if (mine === generation) show(errorText(error), [close(strings.close), button(strings.tryAgain, () => void load(install))], [], "error");
    }
  }

  function propose(install: boolean, plan: HooksPlan, problem: string) {
    const failed = problem ? [el("p", { className: "error", role: "alert", textContent: `${problem} ${strings.hooksReplanned}` })] : [];
    const warnings = plan.warnings.length ? [el("section", { className: "warnings", ariaLabel: strings.hooksWarnings },
      el("h3", { textContent: strings.hooksWarnings }),
      el("ul", {}, ...plan.warnings.map((w) => el("li", { textContent: reveal(w) }))))] : [];
    if (!plan.diff) return show(install ? strings.hooksOn : strings.hooksOff, [close(strings.close)], [...failed, ...warnings]);
    const lines = reveal(plan.diff).split("\n").map((line) =>
      el("span", { className: line.startsWith("+") ? "add" : line.startsWith("-") ? "del" : "", textContent: `${line}\n` }));
    show(install ? strings.hooksExplain : strings.hooksRemove, [close(strings.cancel), button(strings.changeFile, () => void apply(install, plan))], [
      ...failed,
      el("p", { className: "hint mono", textContent: plan.path }),
      el("pre", { className: "mono", tabIndex: 0 }, ...lines),
      ...warnings,
    ]);
    // Второй щелчок по прежней кнопке не должен согласиться на новый вариант.
    guard?.dispose();
    guard = createGuard(root.querySelector<HTMLElement>(".actions .p")!);
  }

  async function apply(install: boolean, plan: HooksPlan) {
    const mine = ++generation;
    root.querySelectorAll("button").forEach((b) => (b.disabled = true));
    try {
      const copy = await applyHooks(install, plan.diff);
      if (mine !== generation) options.onLateResult(`${install ? strings.hooksDone : strings.hooksRemoved} ${strings.hooksCopy(copy)}`, "plain");
      else show(install ? strings.hooksDone : strings.hooksRemoved, [close(strings.close)], [el("p", { className: "hint", textContent: strings.hooksCopy(copy) })]);
    } catch (error) {
      if (mine !== generation) options.onLateResult(strings.hooksFailed(errorText(error)), "error");
      else void load(install, errorText(error));
    }
  }

  root.addEventListener("close", () => {
    generation++;
    guard?.dispose();
    guard = null;
  });
  return {
    root,
    open(install: boolean) {
      if (root.open) return;
      root.showModal();
      void load(install);
    },
  };
}
