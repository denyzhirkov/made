import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import type { DragDropEvent } from "@tauri-apps/api/webview";

export type WaitReason = "permission" | "answer" | "dialog" | "unspecified";
export type Phase =
  | { kind: "waiting"; reason: WaitReason }
  | { kind: "working" | "done" | "failed" | "stopped" | "idle" | "unknown" };
export type Group = "waiting" | "review" | "working" | "calm";

/** Агент, который ведёт сессию. */
export type Provider = "claude" | "codex";

export interface Card {
  id: string;
  provider: Provider;
  /** Короткий идентификатор фоновой сессии. Без него нет ни терминала, ни остановки. */
  shortId: string | null;
  project: string;
  projectPath: string;
  name: string;
  kind: "interactive" | "background";
  alive: boolean;
  startedAt: number | null;
  phase: Phase;
  group: Group;
  since: number | null;
}

export interface Project {
  path: string;
  name: string;
  /** Добавлен вручную. Остальные взяты из текущих сессий, и убрать их нельзя. */
  saved: boolean;
  /** Чем запускали здесь задачу в последний раз, до первой `claude`. */
  provider: Provider;
  /** Просили ли здесь в последний раз не гасить сессию после завершения. */
  keep: boolean;
}

export type StepKind = "read" | "edit" | "run" | "think" | "wait" | "other";

/** Один шаг агента. `until: null` — идёт сейчас. */
export interface Step {
  kind: StepKind;
  text: string;
  at: number;
  until: number | null;
}

export interface Agent {
  /** `main` у главного агента, он всегда первый. */
  id: string;
  name: string;
  startedAt: number;
  endedAt: number | null;
  /** Последние шаги по времени, не больше 200. */
  steps: Step[];
}

export interface Task {
  id: string;
  text: string;
  state: "pending" | "active" | "done";
}

export interface Question {
  text: string;
  options: string[];
  multiple: boolean;
}

/** Открытый запрос, на который MADE ещё может ответить. */
export type Ask =
  | { id: string; kind: "permission"; agentId: string; tool: string; title: string; detail: string; at: number }
  | { id: string; kind: "question"; agentId: string; questions: Question[]; at: number };

export interface Activity {
  agents: Agent[];
  tasks: Task[];
  /** Изменённые файлы относительно проекта, последние сверху. */
  files: string[];
  /** Последние слова главного агента, когда ход закончен. Фоновые задачи при этом могут ещё идти. */
  summary: string | null;
  asks: Ask[];
  /** Сессия работает без запросов разрешений: последний хук сообщил режим `bypassPermissions`. */
  bypass: boolean;
}

/** Настройки поведения. Хранит бэкенд, действуют сразу, без перезапуска. */
export interface Settings {
  /** Сколько минут ответ на запрос субагента из терминальной сессии ждём здесь, потом его покажет терминал. Целое, 1–60, по умолчанию 3. */
  handoverMinutes: number;
  /** Спрашивать GitHub о новой версии при запуске и раз в день. По умолчанию да. */
  checkUpdates: boolean;
  /** Параметры запуска новых задач, как в командной строке: `--model opus --effort high`. По умолчанию пусто. */
  claudeArgs: string;
  /** То же для Codex. Принимаются только `-m`/`--model` и `-c`/`--config`. */
  codexArgs: string;
}

export interface Snapshot {
  /** Растёт с каждым снимком. Снимок с меньшим числом устарел, его надо отбросить. */
  revision: number;
  loaded: boolean;
  cards: Card[];
  settings: Settings;
  /** Подробности из хуков по `Card.id`. Нет ключа — хуков от сессии ещё не было. */
  activity: Record<string, Activity>;
  projects: Project[];
  /** Кто установлен на этом Mac, в порядке показа. Выбирать есть из чего, только если их больше одного. */
  providers: Provider[];
  error: string | null;
  claudePath: string | null;
}

export const getSnapshot = () => invoke<Snapshot>("snapshot");
/** На каком языке писать шаги, ошибки и уведомления. */
export const setLanguage = (language: string) => invoke<void>("set_language", { language });
export const markReviewed = (id: string) => invoke<Snapshot>("mark_reviewed", { id });
export const setClaudePath = (path: string) => invoke<void>("set_claude_path", { path });
export const onSnapshot = (handler: (s: Snapshot) => void) =>
  listen<Snapshot>("snapshot", (e) => handler(e.payload));

/** Все команды при ошибке отклоняют промис этим объектом. */
export interface ApiError {
  /** `untrusted`: папке ещё не доверяют, нужен терминал `{ kind: "trust" }`. */
  /** `no_microphone`: macOS не даёт MADE микрофон, поможет `openMicrophoneSettings`. */
  /** `no_model`: ни одной модели распознавания ещё нет. */
  /** `bypass`: параметры отключают запросы разрешений, сохранить их можно только с `consent`. */
  code: "untrusted" | "no_microphone" | "no_model" | "bypass" | "other";
  message: string;
}

/** Системный выбор папки. `null`, если человек передумал. */
export const pickProject = () => invoke<Project | null>("pick_project");
export const removeProject = (path: string) => invoke<void>("remove_project", { path });

/**
 * Запускает фоновую сессию и возвращает её `shortId`. Карточка придёт со следующим снимком.
 * `keep`: Claude Code не погасит процесс после часа простоя, пока открыта MADE. На Codex не действует.
 */
export const startTask = (projectPath: string, prompt: string, provider: Provider, keep: boolean) =>
  invoke<string>("start_task", { projectPath, prompt, provider, keep });

/** Файлы над окном. Пути известны, только когда они входят и когда их отпускают. */
export const onFiles = (handler: (e: DragDropEvent) => void) => getCurrentWebview().onDragDropEvent((e) => handler(e.payload));
export interface Found {
  paths: string[];
  /** Что не удалось приложить и почему. Остальное при этом в `paths`. */
  problem: string | null;
}
/** Пути брошенных файлов. Те, что лежат во временной папке и скоро исчезнут, MADE копирует к себе. */
export const takeFiles = (paths: string[]) => invoke<Found>("take_files", { paths });
/** Читает буфер обмена, только по ⌘V: файлы из Finder или картинка, которую MADE сохраняет к себе. Есть текст или нет ни того ни другого: пусто. */
export const pasteFiles = () => invoke<Found>("paste_files");
/**
 * Перестаёт показывать законченные сессии, живые из списка пропускает. У агента ничего не удаляется,
 * а если сессию продолжат, она появится снова.
 */
export const hideSessions = (ids: string[]) => invoke<void>("hide_sessions", { ids });
export const stopSession = (shortId: string) => invoke<void>("stop_session", { shortId });

export type TerminalTarget =
  /** Полный терминал фоновой сессии. Закрытие терминала сессию не останавливает. */
  | { kind: "session"; shortId: string }
  /** Обычный `claude` в папке, чтобы человек сам подтвердил доверие. */
  | { kind: "trust"; projectPath: string };

export interface Terminal {
  write(data: string): Promise<void>;
  resize(cols: number, rows: number): Promise<void>;
  close(): Promise<void>;
}

export async function openTerminal(
  target: TerminalTarget,
  size: { cols: number; rows: number },
  onData: (data: Uint8Array) => void,
  onExit: () => void,
): Promise<Terminal> {
  const channel = new Channel<ArrayBuffer>();
  // Пустой кусок означает, что процесс в терминале завершился.
  channel.onmessage = (chunk) => (chunk.byteLength ? onData(new Uint8Array(chunk)) : onExit());
  const id = await invoke<number>("open_terminal", { target, ...size, channel });
  return {
    write: (data) => invoke("write_terminal", { id, data }),
    resize: (cols, rows) => invoke("resize_terminal", { id, cols, rows }),
    close: () => invoke("close_terminal", { id }),
  };
}

/** Решение человека по запросу. Если на него уже ответили в терминале, промис отклоняется. */
export const decide = (askId: string, allow: boolean, message?: string) =>
  invoke<void>("decide", { askId, allow, message });
/** Ответы в порядке вопросов. При `multiple` варианты перечислены через запятую. */
export const answer = (askId: string, answers: string[]) => invoke<void>("answer", { askId, answers });

/** Хуки в `~/.claude/settings.json` нужны только сессиям, которые запущены не из MADE. */
export interface HooksPlan {
  installed: boolean;
  path: string;
  /** Что изменится в файле, построчный diff. Пусто, если менять нечего. */
  diff: string;
  /** Что ещё важно знать до согласия: права файла, ключ, порт. Окно показывает всё, рядом с diff. */
  warnings: string[];
}
export const planHooks = (install: boolean) => invoke<HooksPlan>("plan_hooks", { install });
/** Меняет файл ровно так, как показал `planHooks`, и сначала делает копию. Возвращает путь к копии. */
export const applyHooks = (install: boolean, diff: string) => invoke<string>("apply_hooks", { install, diff });

/** Бэкенд просит раскрыть (`true`) или свернуть панель: щелчок по значку в Dock, закрытие окна. */
export const onPanel = (handler: (open: boolean) => void) => listen<boolean>("panel", (e) => handler(e.payload));
/** Курсор над капсулой или карточкой: `[x, y]` от верхней середины капсулы, `null` — ушёл. Приходит и когда MADE не активен. */
export const onHover = (handler: (at: [number, number] | null) => void) => listen<[number, number] | null>("hover", (e) => handler(e.payload));
/** Капсулу перенесли или сменился экран: место под карточку нужно просить заново. */
export const onMoved = (handler: () => void) => listen<null>("moved", () => handler());
/** Свёрнутая капсула или раскрытая панель. */
export const setPanel = (open: boolean) => invoke<void>("set_panel", { open });
/**
 * Место под карточку такой высоты рядом со свёрнутой капсулой, ноль его убирает. Возвращает, выливается ли она вверх.
 * `null`: целиком карточка здесь не видна, окно осталось капсулой.
 */
export const setSpill = (height: number) => invoke<boolean | null>("set_spill", { height });
/** `true` — взять клавиатуру для своего ответа, `false` — вернуть приложению, в котором работал человек. */
export const setKeyboard = (on: boolean) => invoke<void>("set_keyboard", { on });

/**
 * Меняет только переданные поля. Недопустимое значение отклоняется, прежние остаются.
 * Параметры запуска перед сохранением проверяет сам агент, это занимает до нескольких секунд.
 * `consent`: человек прочитал предупреждение и согласен на параметры без запросов разрешений.
 */
export const setSettings = (change: Partial<Settings>, consent = false) => invoke<void>("set_settings", { change, consent });

/** Новая версия MADE. Без нажатия она не скачивается и не ставится. */
export type Update =
  | { kind: "nothing" }
  /** `notes` пришли из сети: показывать только как текст. Скачанная раньше версия ставится сразу. */
  | { kind: "available"; version: string; notes: string }
  /** `done` от 0 до 1. */
  | { kind: "loading"; done: number }
  /** Обновиться не вышло, прежняя версия работает. Можно попробовать ещё раз. */
  | { kind: "failed"; message: string };

export const getUpdate = () => invoke<Update>("update_state");
export const onUpdate = (handler: (update: Update) => void) => listen<Update>("update", (e) => handler(e.payload));
/** Спрашивает GitHub сейчас. Отклоняется, если узнать не вышло. */
export const checkUpdates = () => invoke<Update>("check_updates");
/** Скачивает и проверяет подпись. `false`: не вышло, причина в состоянии. */
export const downloadUpdate = () => invoke<boolean>("download_update");
/**
 * Ставит скачанное и перезапускает MADE. Отклоняется, если сейчас что-то отправляется: скачанное остаётся.
 * Если вернулась без ошибки, установить не вышло, причина в состоянии.
 */
export const installUpdate = () => invoke<void>("install_update");
/** Страница последней версии в браузере. */
export const openReleases = () => invoke<void>("open_releases");

/** `whisper` точнее всех с английскими терминами, `tiny` самая маленькая, `gigaam` самая быстрая. */
export type VoiceModelId = "whisper" | "tiny" | "gigaam";

export type VoiceFile =
  | { kind: "missing" }
  /** `done` от 0 до 1. */
  | { kind: "loading"; done: number }
  | { kind: "ready" }
  /** Скачать не вышло. Повторный `chooseVoice` продолжит с того же места. */
  | { kind: "failed"; message: string };

export interface VoiceModel {
  id: VoiceModelId;
  megabytes: number;
  file: VoiceFile;
}

export interface Voice {
  /** Всегда все, в порядке показа. */
  models: VoiceModel[];
  /** Пока выбранная качается, распознаёт другая, если она уже скачана. */
  chosen: VoiceModelId | null;
  /** Человек уже отвечал на вопрос при запуске, в том числе «Не сейчас». Хранится между запусками. */
  asked: boolean;
}

export const getVoice = () => invoke<Voice>("voice");
export const onVoice = (handler: (voice: Voice) => void) =>
  listen<Voice>("voice", (e) => handler(e.payload));
/** Запоминает выбор и, если файла нет, начинает скачивание. Возвращается сразу. `null`: «Не сейчас». */
export const chooseVoice = (id: VoiceModelId | null) => invoke<void>("choose_voice", { id });
export const cancelVoiceDownload = () => invoke<void>("cancel_voice_download");
/** Удаляет скачанный файл. Если модель была выбрана, выбранной станет другая скачанная или никакая. */
export const removeVoiceModel = (id: VoiceModelId) => invoke<void>("remove_voice_model", { id });

/** Начинает запись. В первый раз ждёт, пока человек ответит macOS про микрофон. */
export const startRecording = () => invoke<void>("start_recording");
/** Останавливает запись и отдаёт текст. Пустая строка: речи не было. Запись сразу удаляется. */
export const stopRecording = () => invoke<string>("stop_recording");
/** Бросает запись или её распознавание. Без записи ничего не делает. */
export const cancelRecording = () => invoke<void>("cancel_recording");
/** Громкость от 0 до 1 около 20 раз в секунду, пока идёт запись. */
export const onVoiceLevel = (handler: (level: number) => void) =>
  listen<number>("voice-level", (e) => handler(e.payload));
/** Запись остановилась сама: 5 минут вышли или пропал микрофон. Записанное ждёт `stopRecording`. */
export const onVoiceEnded = (handler: () => void) => listen<null>("voice-ended", () => handler());
/** Нажали ⌃⌥Пробел, в любом приложении. Окно само решает, начать запись или закончить. */
export const onVoiceKey = (handler: () => void) => listen<null>("voice-key", () => handler());
export const openMicrophoneSettings = () => invoke<void>("open_microphone_settings");
