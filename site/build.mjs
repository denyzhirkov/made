// Собирает страницу проекта в site/dist: node site/build.mjs. Живое окно собирает `pnpm site`.
import { cpSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";

const at = (path) => new URL(path, import.meta.url);
const base = "https://denyzhirkov.github.io/made/";
const repo = "https://github.com/denyzhirkov/made";
const version = readFileSync(at("../src-tauri/Cargo.toml"), "utf8").match(/^version = "(.+)"/m)[1];

const pages = {
  en: {
    path: "", root: "", other: "ru/", otherName: "Русский",
    title: "MADE: an ADE for macOS to run Claude Code and Codex sessions",
    description: "Free, open-source ADE (agentic development environment) for macOS. Run parallel Claude Code and Codex sessions, see which agent is waiting, answer in one click, dictate tasks by voice.",
    h1: "Many coding agents. One look to see who needs you.",
    lead: "MADE is an ADE, an agentic development environment for macOS. It runs Claude Code and Codex, sits on top of your windows and shows every project as a drop. Orange waits for you, teal is working.",
    download: "Download for Mac", source: "Get the source on GitHub",
    demoTitle: "MADE running with made-up projects",
    demo: "This is the real interface with made-up projects. Answer the question, or click the capsule to open it.",
    demoAlt: "MADE home screen: four projects as liquid drops, one of them asks for permission to run a migration",
    adeTitle: "We used to work in an IDE. Now there is the ADE.",
    adeText: "ADE stands for agentic development environment. Agents write more and more of the code, so your job moves from typing it to giving tasks and making decisions. That needs a different window. The name MADE ends with it.",
    ade: [
      ["IDE: you write the code", "One project is open in front of you. Files, an editor and a debugger help you type, read and fix."],
      ["ADE: agents write, you decide", "Several projects move at once. You see who is working, who is stuck and on what question, and answer without hunting for the right tab."],
    ],
    features: [
      ["capsule", "Questions pour out of the drop", "An agent asks something and the question appears next to the capsule, with the options as buttons. Pick one and it flows back. Your editor keeps the keyboard the whole time.", "A question from an agent next to the capsule, with two answer buttons"],
      ["project", "Every subagent is on the timeline", "Open a project to see who is doing what right now, the task list and the changed files. The small drops circling a project are its running subagents, one drop each.", "Project screen with a timeline of the main agent and three subagents, a task list and changed files"],
      ["voice", "Dictate the next task from any app", "Press ⌃⌥Space and speak. TinyASR, Whisper or GigaAM turns it into text on your Mac, you fix a word if needed and send it yourself.", "Choice of three speech models: TinyASR, Whisper and GigaAM"],
    ],
    safeTitle: "Your rules and your login stay with your agents",
    safe: [
      ["MADE never approves anything", "Every decision is your click. A long command has to be read to the end before the buttons work."],
      ["No access to your credentials", "Login is handled by Claude Code and Codex themselves. MADE never reads or stores tokens."],
      ["No telemetry", "MADE goes online only for the speech model you choose and to ask GitHub about updates, which you can turn off. The hook server listens on 127.0.0.1 and needs a secret token."],
      ["Settings change only with your consent", "You see the diff of settings.json first, a backup is kept, and disconnecting removes only MADE's lines."],
    ],
    installTitle: "Install MADE",
    installText: "Download the DMG, open it and drag MADE into Applications. The app is signed and notarized by Apple. You need a Mac with Apple silicon, macOS 11 or later (14 for voice), Claude Code, and Codex if you want it. To build from source, you also need Rust, Node.js 22, pnpm, CMake and Xcode Command Line Tools:",
    copy: "Copy commands", copied: "Copied",
    faqTitle: "Questions about MADE",
    faq: [
      ["Is MADE a GUI for Claude Code?", "Yes, for managing sessions: start, watch, answer and continue them. The agent itself is the regular Claude Code CLI you already use."],
      ["Does it work with Codex?", "Yes. Choose Claude or Codex when you start a task, and MADE remembers the choice for each project. Permission requests from Codex come to you the same way."],
      ["Does an ADE replace my IDE?", "No. Keep your editor for reading and editing code. MADE takes over the part an editor does not cover: several agents working in parallel and waiting for your answers."],
      ["Does it see sessions from my own terminal?", "With Claude Code, yes. Connect them in settings and MADE shows their steps and lets you answer their questions. To send new messages from MADE, move the session to the background with /bg. Codex sessions are visible only if you started them from MADE."],
      ["What happens to sessions when I quit MADE?", "Background sessions keep running. MADE only watches them, so closing or updating it does not stop any work."],
      ["Does it cost anything?", "No. MADE is free and open source under GPL-3.0. You use your own Claude or ChatGPT plan, or API access."],
      ["Does it work on Windows or Linux?", "No, only on macOS."],
    ],
    footer: "An independent project, not affiliated with Anthropic or OpenAI. Claude and Claude Code are trademarks of Anthropic. Codex is a product of OpenAI.",
    changelog: "Changelog", license: "GPL-3.0 license", skip: "Skip to content",
  },
  ru: {
    path: "ru/", root: "../", other: "../", otherName: "English",
    title: "MADE: ADE для macOS, чтобы вести сессии Claude Code и Codex",
    description: "Бесплатная открытая ADE (среда агентной разработки) для macOS: параллельные сессии Claude Code и Codex на одном экране. Видно, какой агент ждёт, ответ в один щелчок, ввод задач голосом.",
    h1: "Много агентов сразу. Видно, кому нужен ты.",
    lead: "MADE это ADE, среда агентной разработки для macOS. Она запускает Claude Code и Codex, живёт поверх твоих окон и показывает каждый проект каплей: оранжевая ждёт тебя, бирюзовая работает.",
    download: "Скачать для Mac", source: "Открыть код на GitHub",
    demoTitle: "MADE с выдуманными проектами",
    demo: "Это настоящий интерфейс с выдуманными проектами. Ответь на вопрос или нажми на капсулу, чтобы её раскрыть.",
    demoAlt: "Главный экран MADE: четыре проекта каплями, один просит разрешения выполнить миграцию",
    adeTitle: "Раньше все работали в IDE. Теперь есть ADE.",
    adeText: "ADE расшифровывается как agentic development environment, среда агентной разработки. Всё больше кода пишут агенты, а ты ставишь задачи и принимаешь решения. Для этого нужно другое окно. Название MADE на эти три буквы и заканчивается.",
    ade: [
      ["IDE: код пишешь ты", "Перед тобой один проект. Файлы, редактор и отладчик помогают набирать, читать и чинить."],
      ["ADE: пишут агенты, решаешь ты", "Идут сразу несколько проектов. Видно, кто работает, кто застрял и на каком вопросе, и ответить можно, не разыскивая нужную вкладку."],
    ],
    features: [
      ["capsule", "Вопрос выливается из капли", "Агент о чём-то спросил, и вопрос появился рядом с капсулой, варианты ответа стали кнопками. Выбрал, и карточка втекла обратно. Клавиатура всё это время остаётся у твоего редактора.", "Вопрос агента рядом с капсулой и две кнопки ответа"],
      ["project", "Каждый субагент на ленте", "Открой проект и увидишь, кто чем занят прямо сейчас, список задач и изменённые файлы. Маленькие капли вокруг проекта это его работающие субагенты, по одной на каждого.", "Экран проекта: лента главного агента и трёх субагентов, задачи и изменённые файлы"],
      ["voice", "Задачу можно продиктовать из любого приложения", "Нажми ⌃⌥Пробел и говори. TinyASR, Whisper или GigaAM превратит речь в текст прямо на Mac, ты поправишь слово и отправишь сам.", "Выбор из трёх моделей речи: TinyASR, Whisper и GigaAM"],
    ],
    safeTitle: "Правила и вход остаются у твоих агентов",
    safe: [
      ["Ничего не одобряет за тебя", "Каждое разрешение это твой щелчок. Длинную команду нужно дочитать до конца, только тогда кнопки заработают."],
      ["Не видит данных для входа", "Входом занимаются сами Claude Code и Codex. MADE не читает и не хранит токены."],
      ["Без телеметрии", "В сеть MADE выходит только за выбранной моделью речи и чтобы узнать у GitHub об обновлении, это можно выключить. Сервер хуков слушает 127.0.0.1 и требует секретный ключ."],
      ["Настройки меняет только с согласия", "Сначала показывает изменения в settings.json, делает копию, а при отключении убирает только свои строки."],
    ],
    installTitle: "Установка",
    installText: "Скачай DMG, открой и перетащи MADE в «Программы». Приложение подписано и проверено Apple. Нужны Mac на Apple silicon, macOS 11 или новее (для голоса 14), Claude Code и по желанию Codex. Для сборки из исходников понадобятся ещё Rust, Node.js 22, pnpm, CMake и Xcode Command Line Tools:",
    copy: "Скопировать команды", copied: "Скопировано",
    faqTitle: "Вопросы о MADE",
    faq: [
      ["MADE это графический интерфейс для Claude Code?", "Да, для управления сессиями: запускать, следить, отвечать и продолжать. Сам агент это обычный Claude Code, который у тебя уже стоит."],
      ["Работает ли она с Codex?", "Да. Выбери Claude или Codex, когда запускаешь задачу, MADE запомнит выбор для каждого проекта. Запросы разрешений от Codex приходят тебе так же."],
      ["ADE заменяет IDE?", "Нет. Читать и править код удобнее в редакторе. MADE берёт то, чего в нём нет: несколько агентов работают параллельно и ждут твоих ответов."],
      ["Видит ли она сессии из моего терминала?", "С Claude Code да. Подключи их в настройках: MADE покажет шаги и даст ответить на вопросы. Чтобы писать в такую сессию из MADE, переведи её в фон командой /bg. Сессии Codex видны, только если запущены из MADE."],
      ["Что будет с сессиями, если закрыть MADE?", "Фоновые сессии продолжат работать. MADE только наблюдает, поэтому закрытие и обновление ничего не останавливают."],
      ["Сколько это стоит?", "Нисколько. MADE бесплатная и открытая, лицензия GPL-3.0. Работает на твоей подписке Claude или ChatGPT либо доступе к API."],
      ["Есть ли версия для Windows или Linux?", "Нет, только для macOS."],
    ],
    footer: "Независимый проект, не связан с Anthropic и OpenAI. Claude и Claude Code являются товарными знаками Anthropic, Codex это продукт OpenAI.",
    changelog: "Изменения", license: "Лицензия GPL-3.0", skip: "К содержанию",
  },
};

const commands = `git clone ${repo}.git\ncd made\npnpm install\npnpm app:install\nopen ~/Applications/MADE.app`;
const esc = (s) => s.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll('"', "&quot;");
const image = (t, lang, name, alt, extra = "") =>
  `<img src="${t.root}images/${name}-${lang}.webp" alt="${esc(alt)}" ${extra}>`;

const html = (lang, t) => `<!doctype html>
<html lang="${lang}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${esc(t.title)}</title>
<meta name="description" content="${esc(t.description)}">
<link rel="canonical" href="${base}${t.path}">
<link rel="alternate" hreflang="en" href="${base}">
<link rel="alternate" hreflang="ru" href="${base}ru/">
<link rel="alternate" hreflang="x-default" href="${base}">
<meta property="og:type" content="website">
<meta property="og:title" content="${esc(t.title)}">
<meta property="og:description" content="${esc(t.description)}">
<meta property="og:url" content="${base}${t.path}">
<meta property="og:image" content="${base}images/share-${lang}.png">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta property="og:locale" content="${lang === "en" ? "en_US" : "ru_RU"}">
<meta name="twitter:card" content="summary_large_image">
<meta name="theme-color" content="#14181d">
<link rel="icon" type="image/png" href="${t.root}images/icon.png">
<link rel="stylesheet" href="${t.root}style.css">
<script type="application/ld+json">${JSON.stringify([
  { "@context": "https://schema.org", "@type": "SoftwareApplication", name: "MADE", description: t.description, url: base + t.path, image: `${base}images/share-${lang}.png`, applicationCategory: "DeveloperApplication", operatingSystem: "macOS 11+", softwareVersion: version, license: "https://www.gnu.org/licenses/gpl-3.0.html", offers: { "@type": "Offer", price: "0", priceCurrency: "USD" }, codeRepository: repo },
  { "@context": "https://schema.org", "@type": "FAQPage", mainEntity: t.faq.map(([q, a]) => ({ "@type": "Question", name: q, acceptedAnswer: { "@type": "Answer", text: a } })) },
])}</script>
</head>
<body>
<a class="skip" href="#main">${t.skip}</a>
<header class="wrap top">
  <a class="brand" href="${t.root || "./"}${t.path}"><img src="${t.root}images/icon.png" alt="" width="34" height="34">MADE</a>
  <nav><a href="${t.other}" hreflang="${lang === "en" ? "ru" : "en"}">${t.otherName}</a><a href="${repo}">GitHub</a></nav>
</header>
<main id="main">
  <section class="wrap hero">
    <h1>${t.h1}</h1>
    <p>${t.lead}</p>
    <div class="actions"><a class="button main" href="${repo}/releases/latest">${t.download}</a><a class="button" href="${repo}">${t.source}</a></div>
  </section>
  <section class="live" aria-label="${esc(t.demoTitle)}">
    ${image(t, lang, "home", t.demoAlt, 'width="1040" height="700"')}
    <p>${t.demo}</p>
  </section>
  <section class="wrap">
    <h2>${t.adeTitle}</h2>
    <p>${t.adeText}</p>
    <dl class="safe">${t.ade.map(([q, a]) => `<div><dt>${q}</dt><dd>${a}</dd></div>`).join("")}</dl>
  </section>
  ${t.features.map(([name, title, text, alt]) => `<section class="wrap feature ${name}">
    <div><h2>${title}</h2><p>${text}</p></div>
    ${image(t, lang, name, alt, 'loading="lazy"')}
  </section>`).join("\n  ")}
  <section class="wrap">
    <h2>${t.safeTitle}</h2>
    <dl class="safe">${t.safe.map(([q, a]) => `<div><dt>${q}</dt><dd>${a}</dd></div>`).join("")}</dl>
  </section>
  <section class="wrap" id="install">
    <h2>${t.installTitle}</h2>
    <p>${t.installText}</p>
    <div class="code"><pre tabindex="0"><code>${commands}</code></pre><button class="button" type="button" data-copied="${t.copied}">${t.copy}</button></div>
  </section>
  <section class="wrap faq">
    <h2>${t.faqTitle}</h2>
    ${t.faq.map(([q, a]) => `<details><summary>${q}</summary><p>${a}</p></details>`).join("\n    ")}
  </section>
</main>
<footer class="wrap">
  <p>${t.footer}</p>
  <nav><a href="${repo}">GitHub</a><a href="${repo}/blob/main/CHANGELOG${lang === "en" ? ".en" : ""}.md">${t.changelog} ${version}</a><a href="${repo}/blob/main/LICENSE">${t.license}</a></nav>
</footer>
<script>
  const live = document.querySelector(".live");
  // Окну нужна мышь и ширина, на телефоне остаётся снимок.
  if (matchMedia("(min-width: 900px) and (hover: hover)").matches) {
    try { localStorage.setItem("language", "${lang}"); } catch {}
    const frame = document.createElement("iframe");
    frame.title = ${JSON.stringify(t.demoTitle)};
    frame.src = "${t.root}demo/?state=busy&bg=site";
    live.querySelector("img").replaceWith(frame);
    live.classList.add("on");
  }
  const copy = document.querySelector(".code button"), label = copy.textContent;
  copy.addEventListener("click", async () => {
    await navigator.clipboard.writeText(document.querySelector(".code code").textContent);
    copy.textContent = copy.dataset.copied;
    setTimeout(() => (copy.textContent = label), 1600);
  });
</script>
</body>
</html>
`;

const out = at("dist/");
mkdirSync(new URL("ru/", out), { recursive: true });
for (const [lang, t] of Object.entries(pages)) writeFileSync(new URL(`${t.path}index.html`, out), html(lang, t));
cpSync(at("style.css"), new URL("style.css", out));
cpSync(at("images/"), new URL("images/", out), { recursive: true });
writeFileSync(new URL("sitemap.xml", out), `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${Object.values(pages).map((t) => `  <url><loc>${base}${t.path}</loc></url>`).join("\n")}\n</urlset>\n`);
