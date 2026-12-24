import assert from "node:assert/strict";
import { test } from "node:test";
import type { Voice, VoiceFile } from "./api.ts";
import { canDictate, downloadResult, elapsed, IDLE, isActive, modelActions, step } from "./voice.ts";
import type { DictationEvent } from "./voice.ts";

/** Проводит через события и собирает, что просили у бэкенда. */
function play(...events: DictationEvent[]) {
  let voice = IDLE;
  const effects = [];
  for (const event of events) {
    const [next, effect] = step(voice, event);
    voice = next;
    if (effect) effects.push(effect);
  }
  return { kind: voice.kind, active: isActive(voice), effects };
}

test("второе нажатие заканчивает запись, и конец записи тоже", () => {
  assert.deepEqual(play("press", "started"), { kind: "recording", active: true, effects: ["start"] });
  for (const end of ["press", "ended"] as const) {
    assert.deepEqual(play("press", "started", end), { kind: "thinking", active: true, effects: ["start", "stop"] });
    assert.deepEqual(play("press", "started", end, "settled"), { kind: "idle", active: false, effects: ["start", "stop"] });
  }
});

test("нажатия, пока ждём микрофон или текст, ничего не запускают второй раз", () => {
  assert.deepEqual(play("press", "press", "press", "started"), { kind: "recording", active: true, effects: ["start"] });
  assert.deepEqual(play("press", "started", "press", "press", "ended"), { kind: "thinking", active: true, effects: ["start", "stop"] });
});

test("отмена бросает запись и распознавание", () => {
  assert.deepEqual(play("press", "started", "cancel"), { kind: "idle", active: false, effects: ["start", "drop"] });
  assert.deepEqual(play("press", "started", "press", "cancel"), { kind: "idle", active: false, effects: ["start", "stop", "drop"] });
  assert.deepEqual(play("cancel", "ended", "started", "settled"), { kind: "idle", active: false, effects: [] });
});

test("отмена во время запроса разрешения: запись, которая всё же началась, бросаем", () => {
  assert.deepEqual(play("press", "cancel"), { kind: "starting", active: false, effects: ["start"] });
  assert.deepEqual(play("press", "cancel", "started"), { kind: "idle", active: false, effects: ["start", "drop"] });
  assert.deepEqual(play("press", "cancel", "press", "started"), { kind: "recording", active: true, effects: ["start"] });
  assert.deepEqual(play("press", "settled"), { kind: "idle", active: false, effects: ["start"] });
});

test("запись кончилась раньше, чем пришёл ответ о её начале", () => {
  assert.deepEqual(play("press", "ended", "started"), { kind: "thinking", active: true, effects: ["start", "stop"] });
});

const both = (whisper: VoiceFile, gigaam: VoiceFile, chosen: Voice["chosen"] = "whisper"): Voice => ({
  models: [{ id: "whisper", megabytes: 574, file: whisper }, { id: "gigaam", megabytes: 255, file: gigaam }], chosen, asked: true,
});
const [missing, loading, ready, failed]: VoiceFile[] = [{ kind: "missing" }, { kind: "loading", done: 0.4 }, { kind: "ready" }, { kind: "failed", message: "Нет сети." }];

test("действия с моделью", () => {
  const actions = (file: VoiceFile, chosen: Voice["chosen"]) => modelActions(both(file, missing!).models[0]!, chosen);
  assert.deepEqual(actions(missing!, null), ["choose"]);
  assert.deepEqual(actions(failed!, "whisper"), ["choose"]);
  assert.deepEqual(actions(loading!, "whisper"), ["cancel"]);
  assert.deepEqual(actions(ready!, "whisper"), ["remove"]);
  assert.deepEqual(actions(ready!, "gigaam"), ["choose", "remove"]);
});

test("пока выбранная качается, годится другая", () => {
  assert.equal(canDictate(both(loading!, ready!)), true);
  assert.equal(canDictate(both(loading!, missing!)), false);
});

test("итог скачивания: готова или ошибка, но не отмена", () => {
  assert.equal(downloadResult(both(loading!, missing!), both(ready!, missing!))?.id, "whisper");
  assert.equal(downloadResult(both(missing!, loading!), both(missing!, failed!))?.file.kind, "failed");
  assert.equal(downloadResult(both(loading!, missing!), both(missing!, missing!)), null);
  assert.equal(downloadResult(both(ready!, missing!), both(ready!, loading!)), null);
});

test("длительность записи", () => {
  assert.deepEqual([0, 7_900, 65_000, 300_000].map(elapsed), ["0:00", "0:07", "1:05", "5:00"]);
});
