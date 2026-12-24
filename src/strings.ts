import type { Provider, Task, VoiceModelId, WaitReason } from "./api.ts";
import type { Headline } from "./state.ts";
import { en } from "./strings.en.ts";

/** Один, несколько, много. */
type Forms = [string, string, string];

const ru = {
  headlines: {
    loading: "Читаю список сессий",
    unreachable: "Не могу прочитать сессии",
    waiting: "Ждут тебя",
    empty: "Сессий пока нет",
    nobody: "Никто не ждёт",
    nobodyStale: "Не знаю, ждёт ли кто-то",
  } satisfies Record<Headline, string>,
  loadingHint: "Спрашиваю у Claude Code, что сейчас открыто.",
  emptyHint: "Добавь проект и дай ему первую задачу. Сессии из терминала появятся здесь сами.",
  allQuiet: "Все проекты спокойны.",
  details: "Подробнее",
  stale: "Данные могли устареть.",
  workingCount: ["проект работает", "проекта работают", "проектов работают"] as Forms,
  finishedCount: ["закончил, посмотри", "закончили, посмотри", "закончили, посмотри"] as Forms,
  sessionCount: ["сессия", "сессии", "сессий"] as Forms,
  andMore: (what: string | number) => `ещё ${what}`,

  waits: "ждёт",
  waited: "ждала",
  asksFor: "Ждёт",
  /** Продолжают фразу «проект ждёт…». */
  needs: {
    permission: "разрешения",
    answer: "ответа",
    dialog: "выбора в диалоге",
    unspecified: "тебя",
  } satisfies Record<WaitReason, string>,
  phases: {
    working: "работает",
    done: "готово",
    failed: "упала",
    stopped: "остановлена",
    idle: "ничего не делает",
    unknown: "состояние неизвестно",
  },
  turnFinished: "закончила ход",
  noProcess: "процесса уже нет",
  terminal: "в терминале",
  ago: "назад",
  untitled: "Без названия",
  reviewed: "Просмотрено",
  space: "Пробел",
  open: "Открыть",

  askLabel: "Вопрос к тебе",
  allow: "Разрешить",
  deny: "Отклонить",
  reason: "Причина отказа, если нужна",
  answer: "Ответить",
  ownAnswer: "Свой ответ",
  multiple: "Можно выбрать несколько.",
  asks: (agent: string) => `Спрашивает ${agent}`,
  someAgent: "субагент",
  moreAsks: (n: number) => `после этого ещё ${n}`,
  permissionFallback: (tool: string) => `Разрешить ${tool}?`,
  longAsk: "Длинный вопрос",
  longCommand: "Команда длинная. Прочитай её целиком, прежде чем решать.",
  manyQuestions: (n: number) => (n > 1 ? `Вопросов: ${n}.` : "Ответ можно собрать из вариантов или написать свой."),
  readAndDecide: "Прочитать и решить",
  commandLabel: "Что именно будет выполнено",
  readToEnd: "Прокрути до конца, тогда кнопки заработают.",
  askSent: "Ответ отправлен.",
  decisionLost: (project: string) => `${project}: твой ответ не засчитан. Запрос уже закрыт, действие могло начаться.`,
  yourText: (text: string) => `Твой текст: ${text}`,
  textLost: (project: string) => `${project}: запрос закрыт, твой текст не отправлен. Скопируй его, если он нужен.`,
  gotIt: "Понятно",
  putAway: "Убрать в каплю",

  dictate: "Диктовать",
  dictateEnd: "Закончить запись",
  dictateKey: "⌃⌥Пробел",
  dictateKeys: "⌃⌥Пробел, Esc отменит",
  voiceStarting: "Включаю микрофон",
  voiceRecording: "Слушаю",
  voiceThinking: "Распознаю",
  voiceQuiet: "Ничего не слышно. Попробуй ещё раз, ближе к микрофону.",
  voiceDropped: "Запись отменена: панель свернули.",
  voiceNowhere: "Здесь нет поля для текста. Вернись ко всем проектам или открой другую сессию.",
  voiceStuck: (message: string) => `Запись не остановилась, микрофон может слушать. ${message}`,
  voiceNoModel: "Нет модели распознавания.",
  voiceLost: (place: string) => `${place}: это поле уже закрыто, надиктованное не вставлено. Скопируй его, если нужно.`,
  noMicrophone: "macOS не даёт MADE микрофон. Разреши его в настройках и начни запись снова.",
  openMacSettings: "Открыть настройки macOS",
  voiceFailed: (name: string, message: string) => `${name} не скачалась. ${message}`,
  voiceNotLoaded: (message: string) => `Не скачалась. ${message}`,
  voiceReady: "Голос готов. Нажми ⌃⌥Пробел или микрофон и говори.",
  voiceChecking: "Проверяю модели распознавания…",
  voiceQuestion: "Чем распознавать голос?",
  voicePrivate: "Модель скачается один раз, голос не покидает этот Mac.",
  voiceLoading: "Окно можно закрыть, модель докачается сама.",
  voiceProgress: "Скачано",
  voiceModels: {
    tiny: { name: "TinyASR", about: "Самая маленькая. Часть терминов пишет по-английски, иногда ошибается. Доли секунды на фразу." },
    whisper: { name: "Whisper", about: "Точнее всех с английскими терминами. 1–2 секунды на фразу." },
    gigaam: { name: "GigaAM", about: "Самая быстрая, доли секунды. Термины пишет по-русски." },
  } satisfies Record<VoiceModelId, unknown>,
  megabytes: (n: number) => `${n} МБ`,
  recommended: "рекомендуем",
  chosen: "выбрана",
  choose: "Выбрать",
  chooseModel: "Выбрать модель",
  download: "Скачать",
  remove: "Удалить",
  notNow: "Не сейчас",
  askInTerminal: "Сам вопрос виден только в терминале этой сессии.",
  answerInYourTerminal: "Ответь в том терминале, где открыта эта сессия.",

  providers: { claude: "Claude", codex: "Codex" } satisfies Record<Provider, string>,
  agent: "Агент",
  agentHint: "Кто возьмёт задачу",

  newTask: "Новая задача",
  start: "Запустить",
  starting: "Запускаю…",
  started: (project: string) => `Запущена в ${project}, сейчас появится.`,
  project: "Проект",
  chooseProject: "Выбери проект",
  addProject: "Добавить проект…",
  removeProject: "Убрать",
  newProject: "Добавить проект",
  newProjectHint: "Выбери папку и дай первую задачу",
  notStarted: "ещё не начат",
  beginProject: (project: string) => `${project}: напиши или продиктуй, с чего начать.`,
  noProject: "Сначала выбери проект.",

  noTranscript: "Эту сессию остановили до первого ответа, продолжить её нельзя. Текст на месте.",
  sendToNew: "Отправить в новую сессию",
  untrusted: (project: string, agent: string) => `${agent} ещё не доверяет папке ${project}. Подтверди это в терминале, текст задачи сохранён.`,
  openTerminal: "Открыть терминал",
  trustTitle: "Доверие к папке",
  sendAgain: "Отправить задачу ещё раз",

  allProjects: "Все проекты",
  sessionsLabel: "Сессии проекта",
  agents: "Агенты",
  terminalTab: "Терминал",
  tasks: "Задачи",
  doneOf: (done: number, all: number) => `${done} из ${all}`,
  taskStates: { pending: "Впереди", active: "Сейчас", done: "Готово" } satisfies Record<Task["state"], string>,
  changed: "Изменил",
  now: "сейчас",
  waitsForYou: "ждёт тебя",
  agentDone: "закончил",
  earlierAgents: (n: number) => `Раньше работали ещё: ${n}.`,
  flowLabel: "Ход работы агентов. Стрелки листают шаги.",

  reply: "Ответ",
  replyPlaceholder: "Написать главному агенту",
  send: "Отправить",
  sending: "Отправляю…",
  to: "Кому",
  you: "Ты",
  sent: "Отправлено.",
  sentBusy: "Отправлено. Ответ появится здесь, когда агент закончит текущий ход.",
  stopFailed: (project: string, message: string) => `Сессия в ${project} не остановлена. ${message}`,
  replyFailed: (project: string, message: string) => `Ответ в ${project} не отправлен, текст сохранён в сессии. ${message}`,
  answerInTerminal: "Сначала ответь на вопрос в терминале",
  answerAbove: "Сначала ответь на вопрос выше",
  replyBlocked: (need: string) => `Не отправлено: сессия ждёт ${need}. Сначала реши это, текст сохранён.`,
  stop: "Остановить",
  stopQuestion: "Остановить сессию?",
  stopping: "Останавливаю…",
  no: "Нет",
  gone: "Сессии больше нет в списке.",
  goneShort: "нет в списке",
  interactiveGone: "Этой сессии больше нет в списке. Если ты перевёл её в фон, она теперь отдельная сессия проекта.",
  interactiveHint: ["Чтобы отвечать, останавливать и видеть терминал отсюда, набери в нём ", "/bg", ": сессия перейдёт в фон."],
  codexInteractive: "Сессия Codex открыта в твоём терминале, ответить ей можно только там.",
  noHooks: "Сессия открыта в твоём терминале. MADE видит только её состояние и имя.",
  connectHooks: "Показывать шаги и вопросы",
  noSteps: "Шагов от этой сессии ещё не было.",
  noShortId: (agent: string) => `${agent} не сообщил идентификатор этой сессии, поэтому управлять ей отсюда нельзя.`,

  terminalLabel: "Терминал сессии",
  terminalOpening: "Открываю терминал…",
  terminalAsleep: "Процесс этой сессии завершён. Терминал запустит его снова, но новый ход не начнётся.",
  terminalClosed: "Терминал закрылся.",
  terminalReopen: "Открыть снова",

  settings: "Настройки",
  language: "Язык / Language",
  handover: "Ждать ответа здесь",
  handoverHint: "Потом вопрос субагента появится в терминале. Касается сессий, открытых в терминале.",
  minutes: "мин",
  less: "Меньше",
  greater: "Больше",
  handoverRange: (from: number, to: number) => `Нужно целое число от ${from} до ${to}.`,
  claudePath: "Путь к claude",
  claudePathHint: "Оставь пустым, чтобы найти автоматически.",
  save: "Сохранить",
  saving: "Сохраняю…",
  cancel: "Отмена",
  close: "Закрыть",
  tryAgain: "Попробовать ещё раз",

  hooksTitle: "Сессии из терминала",
  hooksChecking: "Читаю настройки Claude Code…",
  hooksOn: "Подключены: шаги и вопросы видны здесь.",
  hooksOff: "Не подключены: видно только состояние.",
  connect: "Подключить",
  disconnect: "Отключить",
  hooksExplain: "Claude Code будет сообщать MADE о шагах и вопросах всех сессий. Для этого в его настройки нужно добавить строки:",
  hooksRemove: "MADE уберёт из настроек Claude Code только свои строки:",
  changeFile: "Изменить файл",
  hooksDone: "Готово. Шаги появятся со следующим действием сессии.",
  hooksRemoved: "Готово. Строки MADE убраны.",
  hooksCopy: (path: string) => (path ? `Прежний файл сохранён: ${path}` : "Файла настроек раньше не было, копия не нужна."),
  hooksFailed: (problem: string) => `Сессии из терминала: файл не изменён. ${problem}`,
  hooksWarnings: "Важно знать",
  hooksReplanned: "Ничего не изменено. Ниже новый вариант, проверь его.",

  voiceTitle: "Голос",

  keys: "Клавиши",
  keyMap: [
    ["← ↑ ↓ →", "по проектам и шагам агентов"],
    ["Enter", "открыть проект"],
    ["Пробел", "отметить просмотренным"],
    ["⌘O", "добавить проект"],
    ["Esc", "назад, потом свернуть"],
    ["⌘J", "к следующему, кто ждёт"],
    ["⌘N", "новая задача"],
    ["⌘P", "выбрать проект"],
    ["⌘[", "назад, в том числе из терминала"],
    ["⌘T", "терминал или агенты"],
    ["⌘R", "к ответу"],
    ["⌃⌥Пробел", "диктовать, из любого приложения"],
    ["⌘.", "остановить сессию"],
    ["⌘,", "настройки"],
  ],

  startedAgo: (t: string) => `запущена ${t} назад`,
  units: { s: "с", m: "мин", h: "ч", d: "д" },
};

export type Strings = typeof ru;
export type Language = "ru" | "en";

const STORED = "language";
/** Выбранный в настройках, а пока не выбран, первый язык системы. Тестам без окна достаётся русский. */
export const language: Language = (() => {
  if (typeof document === "undefined") return "ru";
  const chosen = localStorage.getItem(STORED);
  if (chosen === "ru" || chosen === "en") return chosen;
  return navigator.language.startsWith("ru") ? "ru" : "en";
})();

/** Строки читают при построении окна, поэтому новый язык включает перезагрузка страницы. */
export function chooseLanguage(next: Language) {
  localStorage.setItem(STORED, next);
  sessionStorage.setItem(REOPEN, "1");
  location.reload();
}
const REOPEN = "reopen";
/** Страница загружена заново из-за языка: вернуть человека в настройки. */
export function reopening(): boolean {
  const asked = sessionStorage.getItem(REOPEN) !== null;
  sessionStorage.removeItem(REOPEN);
  return asked;
}

export const strings: Strings = language === "en" ? en : ru;
