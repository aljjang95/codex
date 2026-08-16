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

## Run Codex like Grok Bot (dispatcher + workers + inbox)

The interactive session stays a lightweight dispatcher — heavy, multi-step
work is handed to detached background workers built on the existing unattended
`codex exec` path, so the chat window is never blocked. State lives under
`$CODEX_HOME/bot` (`~/.codex/bot` by default).

```shell
# 1) Hand heavy work to a background worker and get your prompt back instantly.
codex bot dispatch "refactor the parser module and make the tests pass"
#    -> job jb-20260816-101530-1a2b3c: worker started (turn 1)

# 2) A follow-up goes to THAT worker's thread, not a new one.
codex bot dispatch --follow-up jb-20260816-101530-1a2b3c "also update the docs"

# 3) Or queue work in the inbox and let the scheduled tick pick it up.
codex bot enqueue "nightly: triage new issues"
codex bot tick            # picks up queued jobs + due routines, spawns workers
codex bot tick --dry-run  # shows what would happen without starting anything

# 4) Watch progress.
codex bot list
codex bot show jb-20260816-101530-1a2b3c
```

Recurring routines (same idea as Grok Bot routines) are declared in
`$CODEX_HOME/bot/routines.toml` and enqueued by `codex bot tick`:

```toml
[[routines]]
name = "morning-report"
prompt = "Summarize overnight CI failures and open PR reviews."
every = "1h"
```

Schedule the tick on Windows (PowerShell / Task Scheduler):

```powershell
schtasks /Create /SC MINUTE /MO 5 /TN "codex-bot-tick" /TR "codex bot tick"
```

or with cron on macOS/Linux:

```cron
*/5 * * * * codex bot tick
```

Safety: workers run the unattended `codex exec` path — approvals are `never`
and the default sandbox is `workspace-write`, so a worker cannot silently
delete files outside its workspace or spend money. Anything genuinely
dangerous simply fails instead of waiting on a human. Full access requires an
explicit `--sandbox danger-full-access` at dispatch time. Prefer MCP servers
(`codex mcp add ...`) when a service has a connector.

See [`codex-rs/bot/README.md`](./codex-rs/bot/README.md) for the full design
(inbox layout, job records, follow-up routing, reaping).

## Grok Bot처럼 실행하기 (디스패처 + 백그라운드 워커 + 인박스)

대화 세션은 가벼운 디스패처로 남고, 무겁고 여러 단계가 필요한 작업은 분리된
백그라운드 워커(`codex exec` 무인 실행 경로)에게 넘깁니다. 채팅 창은 절대
막히지 않습니다. 상태는 `$CODEX_HOME/bot`(기본 `~/.codex/bot`)에 저장됩니다.

```shell
# 1) 무거운 작업을 백그라운드 워커에게 넘기고 즉시 돌아옵니다.
codex bot dispatch "파서 모듈을 리팩터링하고 테스트를 통과시켜 줘"

# 2) 후속 지시는 새 워커가 아니라 그 작업을 맡은 워커(같은 스레드)로 전달됩니다.
codex bot dispatch --follow-up <JOB_ID> "문서도 같이 업데이트해 줘"

# 3) 인박스에 작업을 쌓아두고 tick이 주기적으로 처리하게 할 수도 있습니다.
codex bot enqueue "새로 올라온 이슈를 분류해 줘"
codex bot tick            # 대기 중인 작업 + 예정된 루틴을 워커로 실행
codex bot tick --dry-run  # 실제 실행 없이 어떤 일이 일어날지 미리 보기

# 4) 진행 상황 확인.
codex bot list
codex bot show <JOB_ID>
```

반복 루틴은 `$CODEX_HOME/bot/routines.toml`에 선언하고, Windows 작업
스케줄러(`schtasks /Create /SC MINUTE /MO 5 /TN "codex-bot-tick" /TR "codex bot tick"`)
또는 cron으로 `codex bot tick`을 주기 실행하면 됩니다.

안전 장치: 워커는 승인 프롬프트 없이(`never`) 기본 `workspace-write` 샌드박스로
실행되므로, 워크스페이스 밖 파일을 지우거나 결제를 하는 등 위험한 동작은
조용히 실행되지 않고 실패합니다. 전체 접근이 필요하면 디스패치할 때
`--sandbox danger-full-access`를 명시적으로 지정해야 합니다.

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
