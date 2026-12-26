// Только для просмотра окна без бэкенда: `pnpm dev`, затем ?state=busy|quiet|calm|empty|one|many|nohooks|error|unreachable|loading|untrusted.
// `&open=home` или `&open=<проект>` сразу раскрывает панель, `&bg=bright` кладёт под неё светлый фон.
// `&voice=new|missing|loading|failed|nomic|silent|slow` меняет голос: `new` — ещё не спрашивали, без него TinyASR скачана и речь слышна.
// `&agents=1` оставляет одного Claude: выбора агента нет.
// `&update=available|loading|failed` показывает новую версию. Что ответит проверка: `mock.update`.
// `&edge=bottom` ставит капсулу у нижнего края: карточка с вопросом выливается вверх.
// `&bypass=1` отмечает billing как сессию без запросов разрешений.
// Сочетание ⌃⌥Пробел: `mock.voice.key()`, в самом окне браузера работают и клавиши.
// Файлы: перетащи их на окно или вставь ⌘V, пути будут выдуманные. Из сценариев: `mock.drag("enter", ["/a.png"])`, `mock.clipboard`.
// В сборку не попадает, см. условие в main.ts.
import { emit } from "@tauri-apps/api/event";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { translate } from "./mock.en.ts";
import { language } from "./strings.ts";
import type { Activity, Agent, ApiError, Card, Project, Provider, Settings, Snapshot, Step, StepKind, Update, Voice, VoiceFile, VoiceModelId } from "./api.ts";

const local: <T>(value: T) => T = language === "en" ? translate : (value) => value;
const MIN = 60_000;
const root = "/Users/you/Projects/";

type Seed = Omit<Card, "id" | "provider" | "projectPath" | "startedAt" | "since"> & { id?: string; provider?: Provider; ago: number | null; started: number };

const seeds: Seed[] = [
  { id: "harbor", shortId: "a1f03c", project: "harbor", name: "Перенести расчёт комиссий на numeric", kind: "background", alive: true, phase: { kind: "waiting", reason: "permission" }, group: "waiting", ago: 4, started: 20 },
  { id: "mail", shortId: "f3380d", project: "harbor", name: "Вынести отправку писем в отдельный модуль, не меняя внешнего поведения", kind: "background", alive: true, phase: { kind: "working" }, group: "working", ago: 3, started: 12 },
  { id: "landing", shortId: "c77e10", project: "landing", name: "Обновить тексты на странице тарифов", kind: "background", alive: true, phase: { kind: "waiting", reason: "answer" }, group: "waiting", ago: 0.7, started: 9 },
  { id: "billing", shortId: "e915f2", project: "billing", name: "Вынести НДС в отдельный модуль", kind: "background", alive: true, phase: { kind: "working" }, group: "working", ago: 18, started: 18 },
  { id: "atlas", provider: "codex", shortId: "0b52c4", project: "atlas", name: "Разобраться, почему падает миграция 0042", kind: "background", alive: true, phase: { kind: "working" }, group: "working", ago: 6, started: 6 },
  { id: "made", shortId: "d20b9a", project: "made", name: "Тесты на определение состояния", kind: "background", alive: true, phase: { kind: "done" }, group: "review", ago: 7, started: 31 },
  { id: "wiki", shortId: "19ac77", project: "wiki", name: "Поиск по заметкам", kind: "background", alive: false, phase: { kind: "done" }, group: "calm", ago: 1500, started: 1600 },
  { id: "search", shortId: "2c08e1", project: "search-bot", name: "Проверить часовые пояса", kind: "background", alive: false, phase: { kind: "failed" }, group: "calm", ago: 125, started: 200 },
  { id: "notes", shortId: null, project: "notes", name: "", kind: "interactive", alive: true, phase: { kind: "idle" }, group: "calm", ago: null, started: 200 },
  { id: "gateway", shortId: "3d4471", project: "gateway", name: "Ответы шлюза с кодом 3-D Secure", kind: "background", alive: false, phase: { kind: "waiting", reason: "answer" }, group: "waiting", ago: null, started: 170000 },
];

const agent = (id: string, name: string, now: number, from: number, to: number | null, verbs: [StepKind, string][], every = 1): Agent => {
  // Шаги неровные, но одинаковые при каждом открытии.
  let seed = (from * 97 + name.length * 31) % 233280;
  const random = () => (seed = (seed * 9301 + 49297) % 233280) / 233280;
  const steps: Step[] = [];
  const end = to === null ? now : now - to * MIN;
  for (let at = now - from * MIN, i = 0; at < end; i++) {
    const burst = Math.sin(i / 2.3) > 0 ? 0.35 : 1.5;
    const until = Math.min(end, at + (5 + random() * 40) * 1000 * every);
    const [kind, text] = verbs[i % verbs.length]!;
    steps.push({ kind, text, at, until });
    at = until + random() * 45_000 * every * burst;
  }
  return { id, name, startedAt: now - from * MIN, endedAt: to === null ? null : end, steps: steps.slice(-200) };
};
/** Последний шаг: то, что видно как «сейчас». */
const last = (a: Agent, kind: StepKind, text: string, at: number, live = true): Agent => ({
  ...a, steps: [...a.steps.filter((s) => s.at < at).map((s) => ({ ...s, until: Math.min(s.until!, at) })), { kind, text, at, until: live ? null : at + 20_000 }],
});
const tasks = (done: number, ...list: string[]): Activity["tasks"] =>
  list.map((text, i) => ({ id: String(i), text, state: i < done ? "done" : i === done ? "active" : "pending" }));

function activities(now: number): Record<string, Activity> {
  const ago = (min: number) => now - min * MIN;
  const work: [StepKind, string][] = [["read", "Прочитал src/fees/total.rs"], ["edit", "Изменил src/fees/money.rs"], ["run", "Запустил cargo test fees"], ["think", "Обдумал округление"], ["edit", "Изменил migrations/0043_fees.sql"]];
  const scout: [StepKind, string][] = [["read", "Искал f64 в src/"], ["read", "Прочитал src/fees/total.rs"]];
  return {
    harbor: {
      agents: [
        last(agent("main", "Главный", now, 20, null, work), "wait", "Ждёт разрешения", ago(4)),
        last(agent("a1", "Разведка", now, 18, 13.6, scout), "read", "нашла 14 мест с float", ago(14), false),
        last(agent("a2", "Ревью схемы", now, 11.6, 7.6, scout), "think", "замечаний нет", ago(8), false),
        last(agent("a3", "Тесты", now, 6, null, [["run", "Запустил cargo test fees"], ["read", "Прочитал tests/fees.rs"]]), "run", "cargo test fees", ago(0.5)),
      ],
      tasks: tasks(4, "Найти, где комиссия в float", "Добавить тип Money", "Перевести расчёт на numeric", "Написать миграцию", "Применить миграцию локально", "Проверить отчёты за квартал"),
      files: ["src/fees/total.rs", "src/fees/money.rs", "migrations/0043_fees.sql", "tests/fees.rs"],
      summary: null,
      asks: [{ id: "ask-harbor", kind: "permission", agentId: "main", tool: "Bash", title: "Применить миграцию к локальной базе?", detail: "psql -d harbor_dev -f migrations/0043_fees.sql", at: ago(4) }],
      bypass: false,
    },
    landing: {
      agents: [last(agent("main", "Главный", now, 9, null, [["read", "Прочитал pages/pricing.tsx"], ["edit", "Изменил pages/pricing.tsx"]]), "wait", "Ждёт ответа", ago(0.7))],
      tasks: tasks(1, "Собрать тексты тарифов", "Выбрать вид скидки", "Обновить страницу"),
      files: ["pages/pricing.tsx"],
      summary: null,
      asks: [{ id: "ask-landing", kind: "question", agentId: "main", at: ago(0.7), questions: [{ text: "Как показывать годовую скидку?", options: ["Процентом", "Суммой"], multiple: false }] }],
      bypass: false,
    },
    billing: {
      agents: [
        last(agent("main", "Главный", now, 18, null, work), "edit", "Правит vat/round.ts", ago(0.4)),
        last(agent("b1", "Разведка", now, 11, null, scout), "read", "ищет вызовы roundHalf", ago(0.6)),
        last(agent("b2", "Тесты", now, 7, null, [["run", "Запустил pnpm test vat"]]), "run", "pnpm test vat", ago(0.3)),
      ],
      tasks: tasks(5, "Найти расчёты НДС", "Описать интерфейс модуля", "Перенести округление", "Перенести ставки", "Обновить вызовы", "Покрыть тестами", "Убрать старый код", "Проверить счета"),
      files: ["src/vat/round.ts", "src/vat/rates.ts", "src/invoice.ts"],
      summary: null, asks: [], bypass: false,
    },
    atlas: {
      agents: [
        last(agent("main", "Главный", now, 6, null, work), "think", "Сравнивает две схемы базы", ago(0.4)),
        last(agent("c1", "Разведка", now, 3, null, scout), "read", "читает migrations/", ago(0.2)),
      ],
      tasks: tasks(1, "Повторить падение", "Сравнить схемы", "Исправить", "Проверить откат"), files: [], summary: null, asks: [], bypass: false,
    },
    made: {
      agents: [
        { ...agent("main", "Главный", now, 31, 7, work, 1.3), endedAt: null },
        last(agent("d1", "Ревью", now, 14, 9, scout), "think", "одобрило", ago(9.5), false),
      ],
      tasks: tasks(3, "Собрать примеры ответов", "Написать тесты", "Прогнать всё"),
      files: ["src-tauri/src/domain.rs", "src-tauri/src/claude.rs"],
      summary: "Девять тестов добавлены, все проходят", asks: [], bypass: false,
    },
  };
}

const ANSI = local([
  // Программа понимает вставку в скобках.
  "\x1b[?2004h",
  "\x1b[1mClaude Code\x1b[0m \x1b[2m~/Projects/harbor\x1b[0m\r\n\r\n",
  "\x1b[2m>\x1b[0m Перенести расчёт комиссий на numeric\r\n\r\n",
  "\x1b[32m●\x1b[0m Прочитал \x1b[1msrc/fees.ts\x1b[0m \x1b[2m(148 строк)\x1b[0m\r\n",
  "\x1b[32m●\x1b[0m Изменил \x1b[1mmigrations/0043_fees.sql\x1b[0m\r\n",
  "    \x1b[31m- amount double precision\x1b[0m\r\n",
  "    \x1b[32m+ amount numeric(14, 2)\x1b[0m\r\n\r\n",
  "\x1b[33mBash\x1b[0m  psql -f migrations/0043_fees.sql\r\n",
  "Выполнить эту команду?\r\n",
  "\x1b[36m❯ 1. Да\x1b[0m\r\n  2. Нет, сделай иначе\r\n\r\n",
]);

const updates: Record<string, Update> = {
  available: { kind: "available", version: "0.3.0", notes: "- MADE learns about a new version and installs it on one press.\n- Drops move more smoothly.\n\n* * *\n\n- MADE сама узнаёт о новой версии и ставит её по нажатию.\n- Капли двигаются плавнее." },
  loading: { kind: "loading", done: 0.42 },
  failed: { kind: "failed", message: "GitHub не отвечает. Проверь интернет" },
};

export function install() {
  const query = new URLSearchParams(location.search);
  const state = query.get("state") ?? "busy";
  const now = Date.now();
  let cards: Card[] = local(seeds).map(({ ago, started, ...seed }) => ({
    provider: "claude",
    ...seed,
    id: seed.id!,
    projectPath: root + seed.project,
    startedAt: now - started * MIN,
    since: ago === null ? null : now - ago * MIN,
  }));
  let activity = local(activities(now));
  if (state === "quiet") cards = cards.filter((c) => c.id !== "harbor" && c.id !== "landing");
  if (state === "calm") cards = cards.filter((c) => c.group === "calm" || !c.alive);
  if (state === "one") cards = cards.filter((c) => c.id === "billing");
  if (state === "empty" || state === "loading" || state === "unreachable") cards = [];
  if (query.get("bypass")) activity.billing!.bypass = true;
  if (state === "nohooks") {
    activity = {};
    cards = cards.map((c) => (c.id === "harbor" || c.id === "atlas" ? { ...c, kind: "interactive", shortId: null } : c));
  }
  if (state === "many") {
    cards = [...cards, ...Array.from({ length: 11 }, (_, i): Card => ({
      ...cards.find((c) => c.id === (i % 3 ? "atlas" : "made"))!, id: `extra-${i}`, shortId: `extra${i}`,
      project: ["very-long-project-name-that-does-not-fit-anywhere", "core", "tide-table"][i % 3]! + i,
      projectPath: `${root}extra-${i}`,
      name: "Очень длинная задача, в которой подробно описано всё, что нужно сделать, и ещё немного про то, чего делать не нужно",
    }))];
  }

  let projects: Project[] = [...new Set(cards.map((c) => c.project))].map((name) => ({
    path: root + name, name, saved: name === "made" || name === "wiki", provider: name === "atlas" ? "codex" : "claude", keep: false,
  }));
  let claudePath: string | null = "/Users/you/.local/bin/claude";
  let trusted = state !== "untrusted";
  /** Папка, для которой открыт вопрос о доверии, и выделенный ответ: сначала отказ, как у Claude Code. */
  let trusting = { path: "", yes: false };
  let failure = state === "error" || state === "unreachable" ? "Команда claude agents не ответила за 5 секунд." : "";
  let revision = 0;
  const voiceState = query.get("voice") ?? "";
  let hooked = false;
  // Ручки для проверки из консоли и сценариев.
  const mock = {
    outputDelay: 50,
    written: "",
    /** Процесс вышел раньше, чем получил записанное. `writes`: столько записей ещё пройдёт. */
    failWrite: "",
    writes: 0,
    writeDelay: 0,
    opened: 0,
    decisions: [] as unknown[],
    panels: [] as boolean[],
    /** Высоты, о которых карточка просила окно, и просьбы о клавиатуре. */
    spills: [] as number[],
    keyboard: [] as boolean[],
    /** `null`: карточке нет места, `true`: выливается вверх. */
    side: (query.get("edge") === "bottom") as boolean | null,
    moved: () => emit("moved"),
    hover: (at: [number, number] | null) => emit("hover", at),
    failDecision: "",
    /** Запрос закрыли в терминале: ответ отклонён, запроса больше нет. */
    goneDecision: "",
    goneDelay: 0,
    failHooks: "",
    hooksDelay: 200,
    noBackup: false,
    failSettings: "",
    settings: { handoverMinutes: 3, checkUpdates: true, claudeArgs: "", codexArgs: "" } as Settings,
    /** Столько агент проверяет параметры запуска. Не понимает он `--nope`, разрешения отключают `--dangerously-skip-permissions` и `bypassPermissions`. */
    argsDelay: 900,
    consents: [] as boolean[],
    update: {
      state: local(updates[query.get("update") ?? ""] ?? { kind: "nothing" }) as Update,
      /** Что найдёт проверка. */
      found: { kind: "nothing" } as Update,
      failCheck: "",
      failDownload: "",
      failInstall: "",
      /** Отказ бэкенда: что-то ещё отправляется. */
      refusal: "",
      /** Прибавка за шаг, 10 шагов в секунду. */
      speed: 0.05,
      calls: [] as string[],
      set(state: Update) {
        mock.update.state = state;
        return emit("update", state);
      },
    },
    /** `?agents=1`: на этом Mac только Claude. */
    providers: (query.get("agents") === "1" ? ["claude"] : ["claude", "codex"]) as Provider[],
    started: [] as { projectPath: string; provider: Provider; prompt: string; keep: boolean }[],
    /** Что вернёт `paste_files`: пути файлов из буфера или сохранённая картинка. */
    clipboard: ["/Users/you/Library/Application Support/dev.made.shell/pasted/image-2026-12-24-215307.png"],
    pasteDelay: 100,
    failFiles: "",
    /** Файл, который исчез раньше, чем его скопировали. */
    lostFile: "",
    drag: (type: "enter" | "over" | "drop" | "leave", paths: string[] = []) =>
      emit(`tauri://drag-${type}`, type === "leave" ? null : { paths, position: { x: 0, y: 0 } }),
    project(name: string, change: Partial<Project>) {
      projects = projects.map((p) => (p.name === name ? { ...p, ...change } : p));
    },
    agents: (id: string) => activity[id]?.agents ?? [],
    push: () => emit("snapshot", snapshot()),
    activity: (id: string, change: Partial<Activity>) => {
      const empty: Activity = { agents: [], tasks: [], files: [], summary: null, asks: [], bypass: false };
      activity = { ...activity, [id]: { ...(activity[id] ?? empty), ...change } };
    },
    patch(id: string, change: Partial<Card>) {
      cards = cards.map((c) => (c.id === id ? { ...c, ...change } : c));
    },
    asks: (id: string) => activity[id]?.asks ?? [],
    add(card: Card) {
      cards = [...cards, card];
    },
    setError(text: string) {
      failure = text;
    },
    drop(id: string) {
      cards = cards.filter((c) => c.id !== id);
    },
    voice: {
      state: {
        models: [
          { id: "tiny", megabytes: 33, file: { kind: ["new", "missing", "loading", "failed"].includes(voiceState) ? "missing" : "ready" } },
          { id: "whisper", megabytes: 574, file: { kind: "missing" } },
          { id: "gigaam", megabytes: 255, file: { kind: "missing" } },
        ],
        chosen: ["new", "missing", "loading", "failed"].includes(voiceState) ? null : "tiny",
        asked: voiceState !== "new",
      } as Voice,
      failChoice: "",
      text: voiceState === "silent" ? "" : "Проверь, что комиссия считается в numeric",
      /** Что ответит `start_recording`, если отказать. */
      refusal: (voiceState === "nomic" ? { code: "no_microphone", message: "Нет доступа к микрофону." } : null) as ApiError | null,
      /** Столько macOS «ждёт ответа» про микрофон. */
      startDelay: 60,
      thinkDelay: voiceState === "slow" ? 6000 : 700,
      failThinking: "",
      failDownload: voiceState === "failed" ? "Нет соединения с интернетом." : "",
      /** Прибавка за шаг, 10 шагов в секунду. */
      speed: 0.02,
      recording: false,
      calls: [] as string[],
      key: () => emit("voice-key"),
      ended: () => emit("voice-ended"),
      set(change: Partial<Voice>) {
        mock.voice.state = { ...mock.voice.state, ...change };
        return emit("voice", mock.voice.state);
      },
      file: (id: VoiceModelId, file: VoiceFile) =>
        mock.voice.set({ models: mock.voice.state.models.map((m) => (m.id === id ? { ...m, file } : m)) }),
    },
  };
  Object.assign(window, { mock });
  const channels = new Map<number, { onmessage: (chunk: ArrayBuffer) => void }>();

  const snapshot = (): Snapshot => ({
    revision: ++revision,
    loaded: state !== "loading" && state !== "unreachable",
    cards,
    activity,
    settings: mock.settings,
    projects,
    providers: mock.providers,
    error: failure || null,
    claudePath,
  });
  let download = 0;
  /** Скачанное раньше: повтор продолжает с того же места. */
  const kept = { tiny: 0, whisper: 0, gigaam: 0 };
  let levels = 0;
  let thinking = 0;
  const print = (id: number, text: string) => channels.get(id)?.onmessage(new TextEncoder().encode(text).buffer);
  const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));
  const fail = (message: string, code: ApiError["code"] = "other") => Promise.reject<never>({ code, message });

  /** Ответ на запрос: сессия продолжает работу. */
  const settle = async (askId: string, decision: unknown) => {
    await wait(300);
    if (mock.failDecision) return fail(mock.failDecision);
    if (mock.goneDecision) {
      for (const key of Object.keys(activity)) mock.activity(key, { asks: activity[key]!.asks.filter((a) => a.id !== askId) });
      await mock.push();
      await wait(mock.goneDelay);
      return fail(mock.goneDecision);
    }
    mock.decisions.push(decision);
    const id = Object.keys(activity).find((key) => activity[key]!.asks.some((a) => a.id === askId));
    if (!id) return fail("На этот запрос уже ответили.");
    const asks = activity[id]!.asks.filter((a) => a.id !== askId);
    mock.activity(id, { asks });
    if (!asks.length) mock.patch(id, { phase: { kind: "working" }, group: "working", since: Date.now() });
    await mock.push();
  };

  const commands: Record<string, (args: any) => unknown> = {
    snapshot,
    mark_reviewed({ id }) {
      cards = cards.map((c) => (c.id === id && c.group === "review" ? { ...c, group: "calm" } : c));
      return snapshot();
    },
    async set_claude_path({ path }) {
      if (path && !path.startsWith("/")) return fail("По этому пути нет исполняемого файла claude.");
      claudePath = path || null;
    },
    async set_language() {},
    async "plugin:app|version"() {
      return "0.1.0";
    },
    async pick_project() {
      const project: Project = { path: root + "new-project", name: "new-project", saved: true, provider: "claude", keep: false };
      projects = [...projects.filter((p) => p.path !== project.path), project];
      return project;
    },
    remove_project({ path }) {
      projects = projects.filter((p) => p.path !== path);
    },
    async start_task({ projectPath, prompt, provider, keep }) {
      await wait(prompt.includes("долго") ? 1500 : 300);
      if (!trusted) return fail("Workspace not trusted", "untrusted");
      if (prompt.includes("ошибка")) return fail("Не удалось запустить claude: процесс завершился с кодом 1.");
      mock.started.push({ projectPath, provider, prompt, keep });
      projects = projects.map((p) => (p.path === projectPath ? { ...p, provider, keep } : p));
      const shortId = Math.random().toString(16).slice(2, 8);
      const at = Date.now();
      const name = projectPath.slice(root.length);
      cards = [...cards, {
        id: shortId, provider, shortId, project: name, projectPath, name: prompt, kind: "background", alive: true,
        startedAt: at, phase: { kind: "working" }, group: "working", since: at,
      }];
      return shortId;
    },
    take_files: ({ paths }: { paths: string[] }) => ({
      paths: paths.filter((p) => p !== mock.lostFile),
      problem: paths.includes(mock.lostFile) ? `Не приложено: ${mock.lostFile.split("/").at(-1)}.` : null,
    }),
    async paste_files() {
      await wait(mock.pasteDelay);
      return mock.failFiles ? fail(mock.failFiles) : { paths: mock.clipboard, problem: null };
    },
    async hide_sessions({ ids }) {
      cards = cards.filter((c) => c.alive || !ids.includes(c.id));
      void mock.push();
    },
    async stop_session({ shortId }) {
      await wait(300);
      cards = cards.map((c) =>
        c.shortId === shortId ? { ...c, alive: false, phase: { kind: "stopped" }, group: "calm", since: Date.now() } : c);
    },
    open_terminal({ channel, target }) {
      const id = ++mock.opened;
      channels.set(id, channel);
      const lines = target.kind === "trust"
        ? [`\x1b[1mTrust this folder?\x1b[0m\r\n${target.projectPath}\r\n\r\n\x1b[36m❯ No, exit\x1b[0m\r\n  Yes, I trust this folder\r\n`]
        : cards.find((c) => c.shortId === target.shortId)?.provider === "codex" ? ANSI.map((line) => line.replace("Claude Code", "Codex")) : ANSI;
      setTimeout(() => lines.forEach((line) => print(id, line)), mock.outputDelay);
      if (target.kind === "trust") trusting = { path: target.projectPath, yes: false };
      return id;
    },
    async write_terminal({ id, data }) {
      if (mock.writeDelay) await wait(mock.writeDelay);
      if (mock.failWrite && mock.writes-- <= 0) return fail(mock.failWrite);
      mock.written += data;
      if (trusting.path && data === "\x1b[B") {
        trusting.yes = true;
        print(id, "\x1b[2A\r  No, exit\r\n\x1b[36m❯ Yes, I trust this folder\x1b[0m\r\n");
      } else if (trusting.path && data === "\r") {
        const { path, yes } = trusting;
        trusting = { path: "", yes: false };
        if (!yes) return channels.get(id)?.onmessage(new ArrayBuffer(0));
        trusted = true;
        print(id, "\r\nClaude Code\r\n");
        mock.add({
          ...cards[0]!, id: "trusting", provider: "claude", shortId: null, project: path.slice(root.length), projectPath: path,
          name: "claude", kind: "interactive", alive: true, phase: { kind: "idle" }, group: "calm",
        });
      } else if (data === "\x04") channels.get(id)?.onmessage(new ArrayBuffer(0));
      else print(id, data === "\x1b" ? "[Esc]" : data.replace(/\x1b\[20[01]~/g, "").replaceAll("\r", "\r\n"));
    },
    decide: ({ askId, allow, message }) => settle(askId, { askId, allow, message }),
    answer: ({ askId, answers }) => settle(askId, { askId, answers }),
    async plan_hooks({ install }) {
      await wait(200);
      const lines = ['  "hooks": {', '    "PermissionRequest": [', '      { "hooks": [{ "type": "http", "url": "http://127.0.0.1:47615/hook", "timeout": 600 }] }', "    ]", "  }"];
      return {
        installed: hooked, path: "/Users/you/.claude/settings.json",
        diff: install === hooked ? "" : [" {", '   "model": "opus",', ...lines.map((l) => (install ? "+" : "-") + l), " }"].join("\n"),
        warnings: install && !hooked ? [
          "Файл настроек могут читать другие пользователи этого Mac. В нём появится ключ доступа к MADE.",
          "Порт 47615 должен быть свободен: если его займёт другая программа, шаги перестанут приходить.",
        ] : [],
      };
    },
    async apply_hooks({ install }) {
      await wait(mock.hooksDelay);
      if (mock.failHooks) {
        const text = mock.failHooks;
        mock.failHooks = "";
        return fail(text);
      }
      hooked = install;
      return mock.noBackup ? "" : "/Users/you/.claude/settings.json.made-backup-20261224";
    },
    async set_settings({ change, consent }: { change: Partial<Settings>; consent: boolean }) {
      const args = change.claudeArgs ?? change.codexArgs;
      await wait(args ? mock.argsDelay : 150);
      if (args?.includes("--nope")) return fail(local("Агент не знает параметра --nope."));
      if (/--dangerously-skip-permissions|bypassPermissions/.test(args ?? "") && !consent) {
        return fail(local("Параметры отключают запросы разрешений."), "bypass");
      }
      mock.consents.push(consent);
      if (mock.failSettings) return fail(mock.failSettings);
      mock.settings = { ...mock.settings, ...change };
      await mock.push();
    },
    update_state: () => mock.update.state,
    async check_updates() {
      mock.update.calls.push("check");
      await wait(400);
      if (mock.update.failCheck) return fail(mock.update.failCheck);
      await mock.update.set(mock.update.found);
      return mock.update.found;
    },
    async download_update() {
      const { update } = mock;
      update.calls.push("download");
      const before = update.state;
      for (let done = 0; done < 1; done += update.speed) {
        await update.set({ kind: "loading", done });
        await wait(100);
        if (update.failDownload && done > 0.3) {
          await update.set({ kind: "failed", message: update.failDownload });
          return false;
        }
      }
      await update.set(before.kind === "available" ? before : local(updates.available!));
      return true;
    },
    async install_update() {
      const { update } = mock;
      update.calls.push("install");
      await wait(500);
      if (update.refusal) return fail(update.refusal);
      // Вместо перезапуска окно остаётся как есть.
      if (!update.failInstall) return new Promise(() => {});
      await update.set({ kind: "failed", message: update.failInstall });
    },
    open_releases: () => void mock.update.calls.push("releases"),
    voice: () => mock.voice.state,
    choose_voice({ id }: { id: VoiceModelId | null }) {
      const { voice } = mock;
      voice.calls.push(`choose:${id}`);
      if (voice.failChoice) return fail(voice.failChoice);
      void voice.set({ asked: true, chosen: id ?? voice.state.chosen });
      if (!id || voice.state.models.find((m) => m.id === id)!.file.kind === "ready") return;
      commands.cancel_voice_download!({});
      let done = kept[id];
      void voice.file(id, { kind: "loading", done });
      download = window.setInterval(() => {
        done = kept[id] = Math.min(1, done + voice.speed);
        const over = voice.failDownload && done > 0.3;
        if (over || done >= 1) clearInterval(download);
        void voice.file(id, over ? { kind: "failed", message: voice.failDownload } : done < 1 ? { kind: "loading", done } : { kind: "ready" });
      }, 100);
    },
    cancel_voice_download() {
      clearInterval(download);
      const { voice } = mock;
      const loading = voice.state.models.find((m) => m.file.kind === "loading");
      if (loading) void voice.file(loading.id, { kind: "missing" });
    },
    remove_voice_model({ id }: { id: VoiceModelId }) {
      const { voice } = mock;
      voice.calls.push(`remove:${id}`);
      kept[id] = 0;
      void voice.file(id, { kind: "missing" });
      const other = voice.state.models.find((m) => m.file.kind === "ready");
      if (voice.state.chosen === id) void voice.set({ chosen: other?.id ?? null });
    },
    async start_recording() {
      const { voice } = mock;
      voice.calls.push("start");
      if (!voice.state.models.some((m) => m.file.kind === "ready")) return fail("Модель ещё не скачана.", "no_model");
      await wait(voice.startDelay);
      if (voice.refusal) return Promise.reject(voice.refusal);
      if (voice.recording) return fail("Запись уже идёт.");
      voice.recording = true;
      const from = Date.now();
      levels = window.setInterval(() => {
        const t = (Date.now() - from) / 1000;
        const loud = voiceState === "silent" ? 0.004 : Math.max(0, Math.sin(t * 2.3)) * (0.25 + 0.3 * Math.abs(Math.sin(t * 13)));
        void emit("voice-level", loud);
      }, 50);
    },
    async stop_recording() {
      const { voice } = mock;
      voice.calls.push("stop");
      if (!voice.recording) return fail("Записи нет.");
      clearInterval(levels);
      voice.recording = false;
      const own = ++thinking;
      await wait(voice.thinkDelay);
      if (own !== thinking) return fail("Распознавание отменено.");
      return voice.failThinking ? fail(voice.failThinking) : voice.text;
    },
    cancel_recording() {
      mock.voice.calls.push("cancel");
      clearInterval(levels);
      mock.voice.recording = false;
      thinking++;
    },
    open_microphone_settings: () => void mock.voice.calls.push("settings"),
    set_panel: ({ open }) => void mock.panels.push(open),
    set_spill({ height }) {
      mock.spills.push(height);
      return height ? mock.side : null;
    },
    set_keyboard: ({ on }) => void mock.keyboard.push(on),
    resize_terminal() {},
    close_terminal({ id }) {
      channels.delete(id);
      mock.drop("trusting");
    },
  };

  mockWindows("main");
  mockIPC((command, args) => commands[command]?.(args), { shouldMockEvents: true });
  setInterval(() => void emit("snapshot", snapshot()), 1500);

  if (voiceState === "loading") void commands.choose_voice!({ id: "tiny" });
  // В приложении это сочетание забирает macOS, и страница его не видит.
  window.addEventListener("keydown", (e) => {
    if (e.code === "Space" && e.ctrlKey && e.altKey && !e.repeat) void mock.voice.key();
  });

  // Вместо Tauri: браузер путей не даёт, только имена.
  window.addEventListener("dragover", (e) => e.preventDefault());
  window.addEventListener("dragenter", (e) => void (!e.relatedTarget && mock.drag("enter", ["/Users/you/Downloads/file"])));
  window.addEventListener("dragleave", (e) => void (!e.relatedTarget && mock.drag("leave")));
  window.addEventListener("drop", (e) => {
    e.preventDefault();
    void mock.drag("drop", [...(e.dataTransfer?.files ?? [])].map((f) => `/Users/you/Downloads/${f.name}`));
  });

  void import("./preview.css");
  if (query.get("edge")) document.documentElement.dataset.edge = query.get("edge")!;
  if (query.get("bg")) document.documentElement.dataset.bg = query.get("bg")!;
  document.documentElement.addEventListener("click", (e) => {
    if (e.target === document.body || e.target === document.documentElement) void emit("panel", false);
  });
  const target = query.get("open");
  if (target) {
    setTimeout(() => {
      document.querySelector<HTMLElement>("#cap")!.click();
      const card = cards.find((c) => c.id === target);
      if (card) document.querySelector<HTMLElement>(`#home [data-path="${card.projectPath}"]`)?.click();
    }, 250);
  }
}
