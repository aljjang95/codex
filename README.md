# Codex CLI — The Luxury Lord fork

> **This is a hard product fork.** This repository is maintained by
> [aljjang95](https://github.com/aljjang95) ("The Luxury Lord") and is a hard
> fork of [openai/codex](https://github.com/openai/codex). It is not an
> upstream contribution and it is not affiliated with or endorsed by OpenAI.
> Like upstream, all code in this tree is licensed under the
> [Apache-2.0 License](LICENSE).
>
> The **ChatGPT Codex desktop app is closed source and is not in this tree**.
> This fork does not attempt to recreate that GUI. Instead it turns the CLI
> into a Grok Bot-style work structure: a fast dispatcher, detached background
> workers, and a local inbox with scheduled ticks.

---

## One window, like Grok Bot / Grok Bot처럼: 창 하나면 됩니다

**English —** Run `codex bot`. That is the whole workflow: ONE durable
dispatcher thread that reopens every time you launch it. You never start a
second Codex session and there is no list of agents to manage. The dispatcher
answers quickly in that thread; anything heavy or multi-step is handed to
invisible background workers (unattended `codex exec`, sandboxed, approvals
only for genuinely dangerous access). Say "also update the docs" about a
running job and it is routed to *that* worker, never a new one. Close the
window, come back later — same thread, and the results of jobs that finished
while you were away are delivered to you right there. Recurring work goes in
`~/.codex/bot/routines.toml`; while the window is open an embedded ticker
runs the inbox, and for fully unattended operation schedule
`codex bot tick` (Windows: `schtasks /Create /SC MINUTE /MO 5 /TN
"codex-bot-tick" /TR "codex bot tick"`, macOS/Linux cron:
`*/5 * * * * codex bot tick`).

**한국어 —** `codex bot` 하나만 실행하면 됩니다. 항상 같은 대화 스레드가 다시
열리는, 하나뿐인 상주 디스패처 창입니다. 작업마다 새 세션을 열 필요가 없고
관리해야 할 에이전트 목록도 없습니다. 디스패처는 그 스레드에서 바로바로
답하고, 무겁거나 여러 단계가 필요한 일은 보이지 않는 백그라운드 워커(무인
`codex exec`, 샌드박스 적용, 정말 위험한 접근에만 승인 필요)에게 넘깁니다.
진행 중인 작업에 "문서도 같이 업데이트해 줘"라고 하면 새 워커가 아니라 그
작업을 맡은 워커에게 전달됩니다. 창을 닫았다가 나중에 돌아오면 같은
스레드에서, 자리를 비운 사이 끝난 작업의 결과를 바로 받아볼 수 있습니다.
반복 루틴은 `~/.codex/bot/routines.toml`에 선언하면 되고, 창이 열려 있는
동안은 내장 티커가 인박스를 처리하며, 완전 무인 운영은 `codex bot tick`을
Windows 작업 스케줄러나 cron에 등록하면 됩니다.

```shell
codex bot                 # the always-on window (same durable thread every time)
codex bot chat --new      # start a fresh dispatcher thread (jobs are kept)
codex bot list            # background jobs at a glance
codex bot show <JOB_ID>   # one job's full record and latest result
codex bot tick            # standalone heartbeat for Task Scheduler / cron
```

The worker bus underneath (`enqueue`, `dispatch`, the inbox layout, job
records, follow-up routing, reaping) is documented in
[`codex-rs/bot/README.md`](./codex-rs/bot/README.md). Workers default to the
`workspace-write` sandbox with approvals `never`: nothing silently deletes
files outside the workspace or spends money — dangerous actions fail instead
of waiting on a human, and full access requires an explicit
`--sandbox danger-full-access` per job. Prefer MCP connectors
(`codex mcp add ...`) when a service has one.

---

## Upstream Codex CLI docs

<p align="center"><strong>Codex CLI</strong> is a coding agent from OpenAI that runs locally on your computer.
<p align="center">
  <img src="https://github.com/openai/codex/blob/main/.github/codex-cli-splash.png" alt="Codex CLI splash" width="80%" />
</p>
</br>
If you want Codex in your code editor (VS Code, Cursor, Windsurf), <a href="https://developers.openai.com/codex/ide">install in your IDE.</a>
</br>If you are looking for the <em>cloud-based agent</em> from OpenAI, <strong>Codex Web</strong>, go to <a href="https://chatgpt.com/codex">chatgpt.com/codex</a>.</p>

### Installing and running Codex CLI

This fork is built from source (see [Installing & building](./docs/install.md)).
Upstream's prebuilt binaries can be installed with:

```shell
curl -fsSL https://chatgpt.com/codex/install.sh | sh
```

Run the following on Windows to install upstream Codex CLI:

```shell
powershell -ExecutionPolicy ByPass -c "irm https://chatgpt.com/codex/install.ps1 | iex"
```

The standalone installers download from `https://releases.openai.com/codex` by default and fall back to GitHub Releases if a metadata or asset download is unavailable. To force GitHub Releases, set `CODEX_INSTALLER_USE_RELEASES_OPENAI_COM` to `false` (`0` and `no` are also accepted):

```shell
curl -fsSL https://chatgpt.com/codex/install.sh | CODEX_INSTALLER_USE_RELEASES_OPENAI_COM=false sh
```

```powershell
$env:CODEX_INSTALLER_USE_RELEASES_OPENAI_COM='false'; irm https://chatgpt.com/codex/install.ps1 | iex
```

Upstream Codex CLI can also be installed via the following package managers:

```shell
# Install using npm
npm install -g @openai/codex
```

```shell
# Install using Homebrew
brew install --cask codex
```

Then simply run `codex` to get started.

### Using Codex with your ChatGPT plan

Run `codex` and select **Sign in with ChatGPT**. We recommend signing into your ChatGPT account to use Codex as part of your Plus, Pro, Business, Edu, or Enterprise plan. [Learn more about what's included in your ChatGPT plan](https://help.openai.com/en/articles/11369540-codex-in-chatgpt).

You can also use Codex with an API key, but this requires [additional setup](https://developers.openai.com/codex/auth#sign-in-with-an-api-key).

### Docs

- [**Codex Documentation**](https://developers.openai.com/codex)
- [**Contributing**](./docs/contributing.md)
- [**Installing & building**](./docs/install.md)
- [**Open source fund**](./docs/open-source-fund.md)

This repository is licensed under the [Apache-2.0 License](LICENSE).
