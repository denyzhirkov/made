<div align="center">

<img src="site/images/icon.png" width="128" alt="MADE logo: four liquid drops standing in for the letters M, A, D, E">

# MADE

**An ADE (agentic development environment) for macOS: run many Claude Code and Codex sessions at once.**
See which agent is waiting for you, answer it in one click, get back to work.

[Русский](README.ru.md) · [Website](https://denyzhirkov.github.io/made/) · [Changelog](CHANGELOG.en.md)

</div>

![MADE home screen: every project is a drop, the orange one needs permission](site/images/home-en.webp)

When you run several [Claude Code](https://code.claude.com/docs) or [Codex](https://github.com/openai/codex) sessions in parallel, one of them is usually stuck on a question in a terminal tab you are not looking at. MADE is a small glass capsule on top of your windows that shows every project as a liquid drop. Orange means it needs you. Teal means it is working. Small drops circling around are its subagents, one drop each.

We used to work in an IDE, where you write the code. In an ADE agents write it, and you give tasks and make decisions. MADE is the window for that second job, next to your editor, not instead of it.

MADE is not another agent. It is a shell over the Claude Code and Codex you already have, with your own logins. Pick the agent when you start a task, and MADE remembers the choice for each project.

## What it does

- **Shows who is waiting.** Permission requests and questions from all your sessions in one place, including Claude Code sessions you started in your own terminal.
- **Lets you answer right there.** A question pours out of its drop next to the capsule, with the options as buttons. No window switching.
- **Shows the full command before you allow it.** Long commands have to be read to the end, and invisible characters are made visible.
- **Tracks agents and subagents.** A live timeline of steps, the task list, changed files.
- **Starts and continues work.** Pick a folder, type or dictate a task, then talk to the agent in the built-in terminal. Launch parameters, such as the model, live in settings.
- **Voice input that stays on your Mac.** Press <kbd>⌃</kbd><kbd>⌥</kbd><kbd>Space</kbd> anywhere and speak. Speech is transcribed locally with TinyASR, Whisper or GigaAM.
- **Speaks English and Russian.**

| A project | The capsule |
| --- | --- |
| ![Agent and subagent timeline, task list and changed files of one project](site/images/project-en.webp) | ![A question from an agent pouring out of a drop, with answer buttons](site/images/capsule-en.webp) |

## Safe by design

- MADE never approves anything on its own. Every decision is yours.
- It never reads, stores or asks for your credentials. Login is handled by Claude Code and Codex themselves.
- No telemetry, no server of ours. MADE goes online only for the speech model you choose and for its own updates: once a day it asks GitHub whether there is a new version. You can turn that check off, and nothing is installed until you press Update. The local hook server listens on `127.0.0.1` only and requires a secret token.
- Closing or crashing MADE does not stop background sessions.
- Codex sessions started from MADE can write inside the project folder and the system temp folder. For anything beyond that Codex has to ask, and the question comes to you.
- To see Claude Code sessions from your own terminal, MADE adds hooks to `~/.claude/settings.json`. It shows you the diff first, keeps a backup, and removes only its own lines when you disconnect.

## Install

Download the DMG from the [latest release](https://github.com/denyzhirkov/made/releases/latest), open it and drag MADE into Applications. The app is signed and notarized by Apple. You need:

- macOS 11 or later (macOS 14 or later for voice). The download is for Apple silicon only.
- [Claude Code](https://code.claude.com/docs), installed and logged in. Developed against version 2.1.358.
- Optional: [Codex CLI](https://github.com/openai/codex), installed and logged in. Developed against version 0.180.0.

### Build from source

You also need [Rust](https://rustup.rs), Node.js 22+, [pnpm](https://pnpm.io), CMake and Xcode Command Line Tools.

```sh
git clone https://github.com/denyzhirkov/made.git
cd made
pnpm install
pnpm app:install   # builds MADE.app and puts it into ~/Applications
open ~/Applications/MADE.app
```

## Shortcuts

| Key | Action |
| --- | --- |
| <kbd>⌘J</kbd> | next project waiting for you |
| <kbd>⌘N</kbd> | new task |
| <kbd>⌘O</kbd> | add a project |
| <kbd>⌘T</kbd> | terminal or agents |
| <kbd>⌘.</kbd> | stop the session, or remove a finished one |
| <kbd>⌃⌥Space</kbd> | dictate, from any app |
| <kbd>Esc</kbd> | back, then collapse into the capsule |

## FAQ

**Is this a Claude Code GUI?** Yes, for managing sessions: start, watch, answer, continue. The agent itself is the regular Claude Code CLI. The same goes for Codex.

**Does it work with sessions from iTerm, Ghostty or the VS Code terminal?** With Claude Code, yes. Connect them in Settings → Sessions from your terminal. You can see their steps and answer their questions. To send new messages from MADE, move the session to the background with `/bg`. Codex sessions are visible only if you started them from MADE.

**Which agents does it work with?** Claude Code and OpenAI Codex.

**Does my voice leave the computer?** No. Audio is transcribed on your Mac and the recording is deleted right after.

## Development

Built with [Tauri 2](https://tauri.app), Rust and TypeScript without a framework. The drops are a WebGL2 shader.

```sh
pnpm dev                                  # the interface alone with made-up projects
pnpm tauri dev                            # the whole app
pnpm test && pnpm build                   # interface tests and type check
cd src-tauri && cargo test && cargo clippy --all-targets
```

Open `http://127.0.0.1:1420/?state=busy&open=home` after `pnpm dev`. Code comments are in Russian.

## License

[GPL-3.0](LICENSE). MADE links the [`tinyasr`](https://crates.io/crates/tinyasr) crate, which is GPL-3.0.

MADE is an independent project. It is not affiliated with or endorsed by Anthropic or OpenAI. Claude and Claude Code are trademarks of Anthropic. Codex is a product of OpenAI.
