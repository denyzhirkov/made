import { getVersion } from "@tauri-apps/api/app";
import { checkUpdates, downloadUpdate, getUpdate, installUpdate, onUpdate, openReleases } from "./api.ts";
import type { Update } from "./api.ts";
import { el, errorText, setText } from "./dom.ts";
import { ownNotes, reveal } from "./format.ts";
import { disturb } from "./guard.ts";
import { language, strings } from "./strings.ts";
import { setHint } from "./tip.ts";

/** Новая версия MADE: строка на главной и проверка в настройках. */
export function createUpdates({ blocker }: {
  /** Что нужно закончить до перезапуска. */
  blocker: () => string | null;
}) {
  let state: Update = { kind: "nothing" };
  let events = 0;
  /** Нажали «Обновить», и ещё не ясно, чем это кончилось. */
  let busy = false;
  let installing = false;
  /** Почему перезапускаться нельзя. */
  let refusal = "";

  const said = el("span", { role: "status" });
  const news = el("button", { type: "button", className: "lk", textContent: strings.whatsNew, onclick() {
    notes.hidden = !notes.hidden;
    news.ariaExpanded = String(!notes.hidden);
    disturb();
  } });
  const bar = el("progress", { max: 1, ariaLabel: strings.downloading });
  const percent = el("span", { className: "num", ariaHidden: "true" });
  const releases = el("button", { type: "button", className: "lk", textContent: strings.releasePage, onclick: () => void visit() });
  const go = el("button", { type: "button", className: "b", onclick: () => void run() });
  setHint(go, () => ({ text: strings.updateHint }));
  const notes = el("p", { className: "notes", tabIndex: 0, hidden: true });
  const root = el("section", { className: "update", ariaLabel: strings.updatesTitle, hidden: true },
    el("div", { className: "update-line" }, said, news, bar, percent, el("div", { className: "bt" }, releases, go)), notes);

  function render() {
    const failed = state.kind === "failed";
    const loading = state.kind === "loading";
    if (root.hidden !== (state.kind === "nothing")) {
      root.hidden = state.kind === "nothing";
      disturb();
    }
    setText(said, installing ? strings.installing : refusal
      || (state.kind === "failed" ? strings.updateFailed(state.message)
        : state.kind === "loading" ? strings.downloading
        // Скачивание ждёт, если MADE как раз проверяет обновления сама.
        : busy ? strings.downloading
        : state.kind === "available" ? strings.newVersion(state.version) : ""));
    said.classList.toggle("error", failed && !refusal && !installing);
    if (state.kind === "available") setText(notes, reveal(ownNotes(state.notes, language)));
    news.hidden = state.kind !== "available" || !state.notes || busy;
    if (news.hidden) notes.hidden = true;
    news.ariaExpanded = String(!notes.hidden);
    bar.hidden = percent.hidden = !loading;
    if (state.kind === "loading") {
      bar.value = state.done;
      setText(percent, `${Math.floor(state.done * 100)}%`);
    }
    releases.hidden = !failed || busy;
    go.hidden = loading || busy;
    setText(go, failed ? strings.tryAgain : strings.update);
  }

  function set(next: Update) {
    if (next.kind !== state.kind) refusal = "";
    state = next;
    render();
    if (check.ariaBusy === "true") return;
    // Ответ прошлой проверки уже мог устареть.
    page.hidden = true;
    result.className = "hint";
    setText(result, next.kind === "available" ? strings.updateFound(next.version) : "");
  }

  async function visit() {
    try {
      await openReleases();
    } catch (error) {
      refusal = errorText(error);
      render();
    }
  }

  async function run() {
    if (busy) return;
    refusal = blocker() ?? "";
    if (refusal) return render();
    const focused = document.activeElement === go;
    busy = true;
    render();
    try {
      if (await downloadUpdate()) {
        // Пока скачивалось, человек мог начать что-то новое.
        refusal = blocker() ?? "";
        if (!refusal) {
          // До самого перезапуска ничего нового начать нельзя: оно бы пропало.
          installing = document.body.inert = true;
          render();
          await installUpdate();
        }
      }
    } catch (error) {
      refusal = `${errorText(error)}.`;
    }
    busy = installing = document.body.inert = false;
    render();
    if (focused && document.activeElement === document.body) go.focus();
  }

  const name = el("p", { className: "option-name", textContent: "MADE" });
  const result = el("p", { className: "hint", role: "status" });
  const page = el("button", { type: "button", className: "lk", textContent: strings.releasePage, hidden: true, onclick: () => void visit() });
  const check = el("button", { type: "button", className: "b", textContent: strings.checkNow, onclick: () => void ask() });
  const version = el("div", { className: "option version" }, el("div", {}, name, result, page), check);
  void getVersion().then((v) => setText(name, `MADE ${v}`));

  async function ask() {
    if (check.ariaBusy === "true") return;
    check.ariaBusy = "true";
    result.className = "hint";
    page.hidden = true;
    setText(result, strings.checking);
    try {
      const found = await checkUpdates();
      setText(result, found.kind === "available" ? strings.updateFound(found.version)
        : found.kind === "loading" ? strings.updateLoading : strings.upToDate);
    } catch (error) {
      result.className = "error";
      setText(result, strings.checkFailed(errorText(error)));
      page.hidden = false;
    }
    check.ariaBusy = "false";
  }

  void onUpdate((next) => {
    events++;
    set(next);
  });
  // Пока ждали ответа, могло прийти событие новее.
  void getUpdate().then((next) => events || set(next)).catch(console.error);
  render();

  return {
    root,
    version,
    get installing() {
      return installing;
    },
  };
}
