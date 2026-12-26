import assert from "node:assert/strict";
import { test } from "node:test";
import { age, duration, ownNotes, plural, reveal, tilde } from "./format.ts";

test("описание версии на своём языке, а без пары какое есть", () => {
  const both = "- New\n- More\n\n* * *\n\n- Новое";
  assert.equal(ownNotes(both, "en"), "- New\n- More");
  assert.equal(ownNotes(both.replaceAll("\n", "\r\n"), "ru"), "- Новое");
  assert.equal(ownNotes("- Одно", "en"), "- Одно");
  assert.equal(ownNotes("- Одно", "ru"), "- Одно");
});

test("duration", () => {
  assert.equal(duration(-5), "0 с");
  assert.equal(duration(59_999), "59 с");
  assert.equal(duration(60_000), "1 мин");
  assert.equal(duration(3_600_000), "1 ч");
  assert.equal(duration(3_900_000), "1 ч 5 мин");
  assert.equal(duration(49 * 3_600_000), "2 д");
});

test("age не выдаёт возраст сессии за время ожидания", () => {
  assert.equal(age({ since: 1000, startedAt: 0 }, 6000), "5 с");
  assert.equal(age({ since: null, startedAt: 0 }, 60_000), "запущена 1 мин назад");
});

test("plural", () => {
  const words = ["сессия", "сессии", "сессий"] as const;
  assert.deepEqual([1, 2, 5, 11, 12, 21, 112].map((n) => plural(n, words)), [
    "1 сессия", "2 сессии", "5 сессий", "11 сессий", "12 сессий", "21 сессия", "112 сессий",
  ]);
});

test("reveal показывает невидимое в команде", () => {
  assert.equal(reveal("ls -la\n\tпривет"), "ls -la\n\tпривет");
  assert.equal(reveal("rm \u202ecba"), "rm ⟨U+202E⟩cba");
  assert.equal(reveal("a\u200bb\rc\x1b[8m"), "a⟨U+200B⟩b⟨U+000D⟩c⟨U+001B⟩[8m");
  assert.equal(reveal("a\u{e0041}\u00a0b"), "a⟨U+E0041⟩⟨U+00A0⟩b");
});

test("tilde сокращает только домашнюю папку", () => {
  assert.equal(tilde("/Users/user/Projects/atlas"), "~/Projects/atlas");
  assert.equal(tilde("/Users/user"), "~");
  assert.equal(tilde("/opt/Users/user/x"), "/opt/Users/user/x");
});
