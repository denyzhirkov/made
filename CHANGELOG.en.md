# Changelog

[По-русски](CHANGELOG.md). Versions follow [SemVer](https://semver.org).

## 0.3.2

- Remove a finished session from the screen, one or all of them in a project. The conversation is kept, and the session comes back if you continue it.

## 0.3.1

- "What's new" in the update line speaks the language of the interface.
- When a new question appears while you type in the terminal, MADE says that the keys were not accepted instead of dropping them silently.

## 0.3.0

- MADE learns about a new version and installs it when you press Update. You can turn the check off in settings. From 0.2.0 and earlier, update by hand with the DMG.
- A session opens straight to its terminal, and there is no separate reply line. Agent steps are one key away, ⌘T. Decision buttons stay above the terminal.
- Keep alive for new Claude Code tasks: the session keeps running after an idle hour for as long as MADE is open. MADE remembers the choice for each project.
- Launch parameters for Claude Code and Codex in settings, such as `--model opus --effort high`. Parameters that turn off Claude Code's permission requests are saved only after a warning, and such sessions are marked.
- Give files to an agent: drop them on the window or the capsule, or paste with ⌘V, screenshots included.
- Voice input on a session goes into the terminal's input line. You send it yourself.
- A task in a new folder starts by itself once you trust the folder.
- "Read on" for long commands is a separate button, away from Allow.
- A session that has just finished its turn no longer says it is waiting for you.

## 0.2.0

- Codex as a second agent: start, permission requests, questions, replies, stop, subagents, terminal. Its sessions keep running when MADE is closed.
- Choose the agent when you start a task. MADE remembers the choice for each project.
- The input line shows who you are writing to and what you have just sent.
- Drops no longer lag behind the text when you scroll.
- If a new path to Claude Code can't be saved, the previous one stays in use.

## 0.1.1

- The capsule shows its drops again: in 0.1.0 the page was pushed below the edge of its own window.

## 0.1.0

First version: projects as drops in a capsule on top of your windows, answers in one click, a timeline of agents, a built-in terminal and voice input transcribed on your Mac.
