/** Английское содержимое выдуманных проектов из mock.ts: для снимков и проверки английского окна. */
const WORDS: Record<string, string> = {
  "Перенести расчёт комиссий на numeric": "Move fee calculation to numeric",
  "Вынести отправку писем в отдельный модуль, не меняя внешнего поведения": "Extract email sending into its own module without changing behaviour",
  "Обновить тексты на странице тарифов": "Update the copy on the pricing page",
  "Вынести НДС в отдельный модуль": "Extract VAT into its own module",
  "Разобраться, почему падает миграция 0042": "Find out why migration 0042 fails",
  "Тесты на определение состояния": "Tests for state detection",
  "Поиск по заметкам": "Search across notes",
  "Проверить часовые пояса": "Check time zones",
  "Ответы шлюза с кодом 3-D Secure": "Gateway replies with a 3-D Secure code",
  "Главный": "Main", "Разведка": "Scout", "Ревью схемы": "Schema review", "Ревью": "Review", "Тесты": "Tests",
  "Ждёт разрешения": "Waiting for permission", "Ждёт ответа": "Waiting for an answer",
  "нашла 14 мест с float": "found 14 uses of float", "замечаний нет": "no remarks", "одобрило": "approved",
  "Искал f64 в src/": "Searched for f64 in src/", "Обдумал округление": "Thought about rounding",
  "Прочитал ": "Read ", "Изменил ": "Edited ", "Запустил ": "Ran ", "Правит ": "Edits ",
  "ищет вызовы roundHalf": "looks for roundHalf calls", "Сравнивает две схемы базы": "Compares two database schemas", "читает migrations/": "reads migrations/",
  "Найти, где комиссия в float": "Find fees stored as float", "Добавить тип Money": "Add a Money type", "Перевести расчёт на numeric": "Switch the maths to numeric",
  "Написать миграцию": "Write the migration", "Применить миграцию локально": "Apply the migration locally", "Проверить отчёты за квартал": "Check the quarterly reports",
  "Применить миграцию к локальной базе?": "Apply the migration to the local database?",
  "Собрать тексты тарифов": "Collect the pricing copy", "Выбрать вид скидки": "Choose how to show the discount", "Обновить страницу": "Update the page",
  "Как показывать годовую скидку?": "How should the yearly discount be shown?", "Процентом": "As a percentage", "Суммой": "As an amount",
  "Найти расчёты НДС": "Find VAT calculations", "Описать интерфейс модуля": "Describe the module interface", "Перенести округление": "Move rounding", "Перенести ставки": "Move the rates",
  "Обновить вызовы": "Update the callers", "Покрыть тестами": "Cover with tests", "Убрать старый код": "Remove the old code", "Проверить счета": "Check the invoices",
  "Повторить падение": "Reproduce the failure", "Сравнить схемы": "Compare the schemas", "Исправить": "Fix it", "Проверить откат": "Check the rollback",
  "Собрать примеры ответов": "Collect sample replies", "Написать тесты": "Write the tests", "Прогнать всё": "Run everything",
  "Девять тестов добавлены, все проходят": "Nine tests added, all passing",
  "- MADE сама узнаёт о новой версии и ставит её по нажатию.\\n- Капли двигаются плавнее.": "- MADE finds out about a new version by itself and installs it on one press.\\n- Drops move more smoothly.",
  "GitHub не отвечает. Проверь интернет": "GitHub isn't responding. Check your connection",
  "Агент не знает параметра --nope.": "The agent doesn't know --nope.", "Параметры отключают запросы разрешений.": "The parameters turn off permission requests.",
  "148 строк": "148 lines", "Выполнить эту команду?": "Run this command?", "1. Да": "1. Yes", "2. Нет, сделай иначе": "2. No, do it differently",
};
// Длинные раньше: короткие бывают их частью.
const ORDER = Object.keys(WORDS).sort((a, b) => b.length - a.length);

export function translate<T>(value: T): T {
  let text = JSON.stringify(value);
  for (const word of ORDER) text = text.replaceAll(word, WORDS[word]!);
  return JSON.parse(text) as T;
}
