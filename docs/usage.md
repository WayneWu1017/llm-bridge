# llm-bridge usage guide

English | [繁體中文](usage.zh-TW.md)

For installation and a quick start, see the [README](../README.md). This guide covers configuration, servers, clients and tools in full.

## Configuration

Without a config file, defaults apply: Strata at `http://127.0.0.1:47831/v1` with model `iq3_s`. The four values that differ between machines (server type `server`, `base_url`, `api_key`, `model`) are set with `llm-bridge config`, so you do not need to edit TOML by hand:

```bash
llm-bridge config                       # asks for server type → base_url → API key → model; press Enter to keep the current value
llm-bridge config --server ollama       # switch server type: base_url is reset to that type's default (add --base-url to use another)
llm-bridge config --base-url http://100.64.0.5:47831/v1 --model iq3_s --api-key KEY
                                        # with flags it asks nothing and writes only the values given (for scripts); --api-key "" clears the key
                                        # note: an API key on the command line stays in shell history; interactive mode does not echo it
llm-bridge config --show                # show the effective values, the config file location (not the API key, only whether one is set) and which reasoning fields are sent
```

It changes only those four keys under `[llm]` in the global config file and keeps comments and other settings. In interactive mode it first fetches the server's model list as a hint before asking for the model. After writing, it tries `<base_url>/models` once; if the server is unreachable you get a warning and the values are still saved. Other settings such as `limits` and `reasoning_effort` are edited by hand (see the example file below). **After switching servers, restart any open Claude Code / Codex session so it picks up the new settings.**

| | Windows | Linux |
|---|---|---|
| Global config | `%APPDATA%\llm-bridge\config\config.toml` | `~/.config/llm-bridge/config.toml` |
| Logs, task index | `%LOCALAPPDATA%\llm-bridge\data\` | `~/.local/share/llm-bridge/` |

A complete global config example is in [`examples/config.toml`](../examples/config.toml). To use Strata on another computer from a Linux machine, just change `base_url`, for example to a Tailscale address.

Each project can have a `.llm-bridge.toml` in its root to set the verify command (example: [`examples/llm-bridge.toml`](../examples/llm-bridge.toml)):

```toml
verify = "cargo check && cargo test --quiet"
```

**Task records live in the project.** Each task's status, conversation history (used by `continue_task`) and pre-change snapshots (used by `revert_task`) are in `<project>/.llm-bridge/tasks/<task_id>/`. The folder contains its own `.gitignore` with `*`, so it never enters git and your `.gitignore` needs no change. The local model cannot read or modify it. It is not the same thing as `.llm-bridge.toml`, the config file. `llm-bridge uninit` keeps `.llm-bridge/` because the snapshots may still be useful; delete it yourself when you no longer need it. Tasks left in the global data directory by older versions can still be read, but not continued with `continue_task`.

The verify command is chosen in this order: the `verify` parameter of `delegate_task` → `.llm-bridge.toml` → none (the report says unverified).

**Quick checks during a task (optional).** The local model has a `run_check` tool that runs a check at any time before `finish`, so it sees compile or type errors right away. The command is `check` from `.llm-bridge.toml`; if unset, it falls back to the task's verify command, and with neither the tool is not offered. The model cannot choose the command. `check` should only compile or type-check and must not modify files; put the full test suite in `verify`:

```toml
verify = "cargo check && cargo test --quiet"
check = "cargo check --message-format short"
```

`run_check` does not count as a verify attempt, and verify still runs after `finish`. A task can call it at most `max_check_calls` times (default 6), each limited to `check_timeout_secs` (default 300 seconds); both are under `[limits]` in the global config. Each call counts as one tool call. If the model used it, the report gains a line such as `checks: 3 (last: passed)`.

If the client was started before a tool was installed, verify may see a stale PATH. Add `[env]` to `.llm-bridge.toml`; these variables apply to the verify command only. `${NAME}` is replaced with the value llm-bridge itself sees, or an empty string if the variable does not exist:

```toml
verify = "cd mobile && flutter test"

[env]
PATH = 'C:\Users\me\flutter\bin;${PATH}'   # single quotes: backslashes stay literal
```

## Web search (optional)

With an [Exa](https://exa.ai) API key the local model gets two more tools, so it can look up an error message or a library's documentation while it works:

- `web_search`: searches the trusted sites and returns titles, addresses and short extracts.
- `web_fetch`: reads one page of a trusted site from Exa's cache.

```bash
llm-bridge config --exa-key KEY         # "" clears it; note: a key on the command line stays in shell history
llm-bridge config --show                # says whether a key is set, never the key
```

Restart any open Claude Code / Codex session afterwards. `bridge_status` shows `web search: on (Exa)`, or why it is off. Without a key nothing changes.

**What leaves your computer.** llm-bridge contacts only Exa (`[web] base_url`), never the addresses the model names. Exa receives the search words (at most 300 characters) and the page addresses, with everything after `?` and `#` removed. The model is told to send only error messages, package names and API names, never code, paths or secrets, but that is an instruction to a model, not a guarantee. The report lists every query and address that was sent:

```
web: 1 search, 1 page
  search: tokio spawn_blocking panic
  fetch: https://docs.rs/tokio/latest/tokio/
```

A call that llm-bridge refuses (an untrusted address, a query over 300 characters, a limit already reached) is listed too, as `(refused, not sent)`. An address outside the trusted sites can mean that text the model read is steering it, so check the diff. At most 5 refused calls are listed.

**Trusted sites.** By default `doc.rust-lang.org`, `docs.rs`, `developer.mozilla.org`, `docs.python.org`, `nodejs.org`, `typescriptlang.org`, `react.dev`, `go.dev`, `learn.microsoft.com`, `stackoverflow.com` and `github.com`, including their subdomains. Pages must be `https`, and only pages Exa already has cached can be read. In the global config you can replace the list and change the limits:

```toml
[web]
sites = ["docs.rs", "github.com/tokio-rs"]   # replaces the built-in list; [] turns web search off

[limits]
max_web_searches = 5   # per run of a task; 0 = no search tool
max_web_fetches = 5    # per run of a task; 0 = no page tool
```

To turn it off for one project, put `web = false` in that project's `.llm-bridge.toml`. A project file cannot add a key or a site. Each run of a task counts its own searches and pages, so `continue_task` starts again from zero; a refused call is not counted. Exa bills each request: at the default limits one task costs a few US cents at most, and Exa gives free credits every month (check [their pricing](https://exa.ai/pricing)).

**The risk that stays.** Anyone can post on Stack Overflow and GitHub, and text there can try to steer the model (prompt injection). llm-bridge marks everything from the web as untrusted and keeps the model away from files that run commands or instruct agents, but code the model writes is still run by `verify` and `check` (build scripts and tests included) with your own permissions. Turn web search off for projects where that is not acceptable.

## Connecting other servers

llm-bridge speaks the OpenAI-compatible API, so servers other than Strata work too. Choosing a server type in `llm-bridge config` applies that type's default address and decides whether `reasoning_effort` and `thinking_budget` are sent (see the next section). **Only Strata and Basalt have been tested**; the behavior of the other types is marked "untested" in the table.

| Type | Default address | reasoning_effort | Thinking budget (key sent) | Per-task model switching | Test status | Notes |
|---|---|---|---|---|---|---|
| `strata` | `http://127.0.0.1:47831/v1` | sent | sent (`thinking_budget`) | no (tested: a model that is not loaded returns 404) | tested | — |
| `basalt` | `http://127.0.0.1:8080/v1` | sent | sent (`reasoning_budget_tokens`) | yes | tested (2026-12-07): `reasoning_effort`, `reasoning_budget_tokens` and per-task model switching | see "Basalt" below |
| `ollama` | `http://127.0.0.1:11434/v1` | not sent | not sent | no (untested) | untested; its docs say `reasoning_effort` is supported | the API key is ignored |
| `llamacpp` | `http://127.0.0.1:8080/v1` | not sent | not sent | no (untested) | untested; whether `reasoning_effort` works depends on the version | **start it with `--jinja`, or tool calling does not work**; check the default port with `llama-server --help` |
| `lmstudio` | `http://127.0.0.1:1234/v1` | not sent | not sent | no (untested) | untested | tool use needs LM Studio 0.3.6 or later |
| `vllm` | `http://127.0.0.1:8000/v1` | not sent | not sent | no (untested) | untested | enable tool calling and the matching parser at startup |
| `other` | none (you must set it) | not sent | not sent (`thinking_budget` if turned on) | no (untested) | untested | strict servers (such as the official OpenAI API) accept `reasoning_effort` only for certain models |

An old config file without the `server` key behaves as `strata`, and the requests are the same as before.

"Not sent" means we are not sure, not that it is known to fail. Once you have tested that your server accepts a field, add this under `[llm]`:

```toml
send_reasoning_effort = true   # or false; unset follows the table above
send_thinking_budget = true
model_switch = true            # let delegate_task name another model; unset follows the table above
```

The first two keys only decide whether a field is sent (the server type decides which key); `model_switch` decides whether a task can use a different model. The values still come from `reasoning_effort`, `thinking_budget` and the task's `reasoning`, and `reasoning_effort = ""` or `thinking_budget = 0` still mean "do not send". On a server that is not sent the field, the `reasoning` a cloud agent passes to `delegate_task` is ignored; `reasoning default` on the report's `local model:` line (for example `local model: iq3_s (ollama), reasoning default, ...`) shows that the field was not sent. The `sends:` line in `bridge_status` and `llm-bridge config --show` shows which fields are currently sent.

If you try any of these types, whether it works or not, please report the result so the table can be updated.

### Basalt

[Basalt](https://github.com/jesdga95/basalt) is a fork of Strata that switches models based on the request's `model` field (one loaded at a time).

- List every model you want to use under `models` in `basalt_config.json` and give each an alias, such as `qwen4` or `flash-next`. Set the bridge's `model` to the alias:

  ```toml
  [llm]
  server = "basalt"
  model = "qwen4"
  ```

- llm-bridge sends the thinking budget according to the task's `reasoning` level (`reasoning_budget_tokens`), so you do not need to set it in Basalt's config file.
- A cloud agent can pass `model` to `delegate_task`, but only when `bridge_status` shows `model switching: yes`. The name must be one listed by `/v1/models`. A name that is not listed, or an engine that cannot switch (such as Strata), returns an error instead of silently using another model. `continue_task` keeps the task's original model.
- Switching reloads the model, and the report's elapsed time includes the wait. Measured on an RTX 5060 Ti: qwen4 → flash-next about 35 seconds, flash-next → qwen4 about 27 seconds. During a switch Basalt sends the HTTP headers first (after about 10 seconds) and then a keep-alive every 10 seconds, so `request_timeout_secs` is not hit; `/v1/models` also answers immediately. If tasks for two different models run at once, Basalt swaps back and forth and both slow down, so when comparing models, run tasks for one model at a time.
- On Windows, Basalt cannot park models in RAM, so every switch reloads from disk.

## Thinking levels (speed and quality)

By default Strata lets the model think as long as it likes (equivalent to `high`), and deciding the next step alone can take minutes. llm-bridge sends `reasoning_effort = "medium"` by default. Change it under `[llm]` in the global config, or let the cloud agent set it per task with the `reasoning` parameter of `delegate_task`.

Measured on 2026-12-01: two problems, 3 runs each, scored by automated tests (a cron parser with 250 cases and an expression evaluator with 392 cases).

| Setting | All correct | Average output tokens | Average time |
|---|---|---|---|
| Strata default (high) | 6/6 | ~25,000 | ~430s |
| `medium` (llm-bridge default) | 6/6 | 3,700–5,500 | 50–76s |
| `low` | 6/6 | 3,100–4,400 | 40–60s |
| `none` | 4/6 | 1,200–2,400 | 16–33s |

`none` makes noticeably more mistakes and is not recommended.

**Per-turn thinking cap.** `thinking_budget` under `[llm]` (default 4096, `0` to not send it) is sent together with `low` or `medium`. It stops the model from thinking without end: in one measured `low` run a single problem produced 24.8k output tokens and took 437 seconds. It is not sent with `high` or `none`, and cloud agents cannot set it, because capping without lowering the effort cuts the model off halfway through `high`-style thinking and does worse (only 2 of 6 all correct). On real tasks a turn averages only about 500 reasoning tokens, so the cap rarely applies; the share of reasoning in the output mostly depends on the number of turns. **When upgrading:** an old config file without `reasoning_effort` now gets `medium` too. Set it to `"high"` to keep the old behavior. Servers other than Strata are not sent this field by default; see "Connecting other servers".

Requests are always streamed. Strata's proxy cuts off non-streaming requests after 5 minutes with HTTP 502; streaming avoids this for long answers. `request_timeout_secs` now means "give up when the model has sent nothing for this long".

## One-command per-project setup (recommended)

Not every project suits a local model, so llm-bridge is always enabled per project and **writes no global settings**. In the project, run:

```bash
llm-bridge init                              # set up Claude Code, Codex and Antigravity CLI
llm-bridge init --target claude,codex        # set up only some clients
llm-bridge init --local                      # leave git untouched: all files go into .git/info/exclude (see below)
llm-bridge init --verify "make test"         # set the verify command (by default detected from the project type)
llm-bridge uninit                            # remove everything init added
```

Running it from a subdirectory works too; it walks up to the git repository root. It writes these files:

| Client | File | Content |
|---|---|---|
| Claude Code | `.mcp.json` | registers `llm-bridge` |
| Claude Code | `.claude/settings.local.json` | enables the server and allows its tools and `llm-bridge wait` to run without prompting (not committed, affects only you) |
| Claude Code | `CLAUDE.md` | delegation guidance section |
| Codex | `.codex/config.toml` | `[mcp_servers.llm-bridge]` with `default_tools_approval_mode = "approve"` (without it, `codex exec` refuses to call llm-bridge's tools) |
| Codex / Antigravity | `AGENTS.md` | delegation guidance section |
| Antigravity CLI | `.agents/plugins/llm-bridge/` | workspace plugin (`plugin.json` + `mcp_config.json`) |
| Shared | `.llm-bridge.toml` | the `verify` command |

- **`--local` (completely clean):** for personal use, when you do not want any of these files in a PR. Everything init writes is listed in `.git/info/exclude` (valid only in your clone; the shared `.gitignore` is not touched), and `git status` shows nothing. The guidance is not written to `CLAUDE.md` / `AGENTS.md` but to each client's machine-local location:

  | Client | Where the guidance goes with `--local` |
  |---|---|
  | Claude Code | a SessionStart hook in `.claude/settings.local.json` that runs `llm-bridge guidance` (prints the same text). A git-ignored `CLAUDE.local.md` or `.claude/rules/` was not picked up in testing, hence the hook |
  | Codex | `developer_instructions` in `.codex/config.toml` (existing content is kept; our section is wrapped in the same markers) |
  | Antigravity | `.agents/rules/llm-bridge.md` (`trigger: always_on`; init owns the whole file) |

  Files already tracked by git (for example an existing `.mcp.json`) cannot be excluded; init warns and writes them anyway. Switching `init` between `--local` and normal mode removes the other form of the guidance, so it is never loaded twice; `uninit` needs no flag and cleans both forms (including the exclude block). The Claude Code hook needs `llm-bridge` on PATH. If guidance from normal mode was already committed to `CLAUDE.md` / `AGENTS.md`, `--local` does not edit those tracked files; it reminds you to remove that section yourself, otherwise the guidance loads twice. Codex project settings override global ones, so if you set your own `developer_instructions` in `~/.codex/config.toml`, the project value may replace it in a local-mode project (untested).
- **Proactive delegation:** the guidance tells the cloud agent to hand to `delegate_task` any work bigger than a small edit whose completion a command can check, even across many files, and to keep for itself what no command can judge (requirements, design, how a screen looks, the final review). The section is wrapped in `<!-- llm-bridge:start -->` / `<!-- llm-bridge:end -->`, and running `init` again updates only that section.
- **Existing content is preserved:** other servers in existing settings, TOML comments and the original text of instruction files are kept. If any file fails to parse, the whole run aborts and nothing is written. After `uninit` the project is back to its pre-init state, with one exception: a JSON file that was not 2-space indented gets reformatted.
- **Verify auto-detection:** `Cargo.toml` → `cargo check && cargo test --quiet`; `package.json` with a test script → `npm test`; Python → `pytest -q`; Go → `go build ./... && go test ./...`. An existing `.llm-bridge.toml` is not overwritten unless you add `--force`.
- **Codex:** mark the project as trusted in Codex, or `.codex/config.toml` has no effect.
- **Claude Code:** the project must also be trusted (open Claude Code interactively in it once and accept the trust dialog), or the allow rules in `.claude/settings.local.json` have no effect.
- **Antigravity CLI:** tested; llm-bridge's tools are visible inside the project and not outside it. Whether the **Antigravity IDE** also reads `.agents/plugins/` has not been verified.
- **Projects already set up:** after upgrading llm-bridge, run `llm-bridge init` again to update the guidance (what to delegate, how to wait, task sizing, `continue_task`, answering `needs_input`) and Claude Code's permissions.

## Connecting a client globally (not recommended)

Use the global setup below only if you want llm-bridge available in every project. Otherwise prefer `llm-bridge init` above.

**Claude Code**

```bash
# Windows
claude mcp add --scope user llm-bridge -- "%USERPROFILE%\.cargo\bin\llm-bridge.exe"
# Linux
claude mcp add --scope user llm-bridge -- ~/.cargo/bin/llm-bridge
```

**Codex:** add to `~/.codex/config.toml`

```toml
[mcp_servers.llm-bridge]
command = 'C:\Users\<you>\.cargo\bin\llm-bridge.exe'   # Linux: "/home/<you>/.cargo/bin/llm-bridge"
tool_timeout_sec = 120
```

**Antigravity:** add to `mcp_config.json` in the MCP settings (Manage MCP Servers → View raw config)

```json
{
  "mcpServers": {
    "llm-bridge": { "command": "C:\\Users\\<you>\\.cargo\\bin\\llm-bridge.exe" }
  }
}
```

## Tools offered to the cloud agent

| Tool | Purpose |
|---|---|
| `delegate_task` | Hand over a task. Parameters: `project_root`, `task`; optional `files`, `verify`, `wait_secs`, `reasoning` (`none`/`low`/`medium`/`high`), `max_tool_calls`, `timeout_secs` (the last two cannot exceed the global limits). If it finishes within 45 seconds the report is returned directly; otherwise you get `status: running`, the task id and the current progress |
| `continue_task` | Resume a finished task: same task id, keeping the files already changed and what the local model has read. Parameters: `task_id`; optional `instruction`, `extra_tool_calls`, `wait_secs`. Use it on `gave_up` or `verify_failed` when the direction is right, instead of starting over; it also works for a small addition after `success`, and for answering a task that ended `needs_input` (then `instruction` carries your answer and is required). `revert_task` reverts the whole task, including every continuation |
| `await_task` | Keep waiting for a task, by long polling (up to 50 seconds) |
| `cancel_task` | Stop a task, waiting up to 10 seconds for it to wrap up; changes already made are kept. If the task has already ended, its actual status is returned |
| `revert_task` | Restore the files a task changed. Files modified by someone else after the task ended are skipped; add `force=true` to overwrite them |
| `bridge_status` | Check that the model server is reachable, list running tasks with their progress, and list this session's tasks that wait for an answer (`needs_input`) |

While a task is running, the returned text includes its progress:

```
task: 01a2...
status: running
now: model thinking (2.1k tokens this turn)
progress: turn 18, tool calls 23/120, verify 1/3, 6m12s of 60m00s
context: 46.3k tokens
last tool: edit_file src/parser.rs
To wait without polling, run `llm-bridge wait 01a2...` as a background command ...
```

Example report:

```
task: 019ad3...
status: success
changed: src/lib.rs (+18 -3)
verify: `cargo test --quiet` passed
work: 8 model turns, 9/120 tool calls, 1/3 verify attempts, 1m05s
local model: iq3_s (strata), reasoning medium, peak context 7.2k tokens, output 2.4k tokens (reasoning 1.1k)
note: parse_percent now returns Result ...
```

- `changed:` in the report marks new and deleted files: `src/new.rs (new, +40)`, `src/old.rs (deleted, -30)`. A moved file appears as one `deleted` plus one `new`.
- When few tool calls or little time remain, the local model gets one reminder to stop exploring and wrap up.
- If the tool calls run out and files were changed, llm-bridge still runs verify once, and the report says `(run after the tool-call limit)`. If verify passes, the status is `success` and the `note` says the model did not call finish itself, so the work may be incomplete and should be checked against the diff; if it fails, the status stays `gave_up`. Verify is not run when the task stops because time ran out.
- The model can also pause a task with a question (its `ask_cloud` tool): the task then ends `needs_input`, and the report carries the question as a `question:` line. Answer it with `continue_task`, passing the answer as `instruction` (required then); the answer is sent to the model and the task keeps the files it already changed. A task gets at most `[limits] max_questions` questions over all its runs (default 1, `0` = the model never gets the tool). Older versions cannot read a task in this status, so upgrade every llm-bridge on the machine together.
- The 3rd identical call (same tool, same arguments and same result, with no file changed in between) gets one reminder to do something different; the 5th stops the task as `gave_up`.
- At 75% of the model's context window the model gets one reminder to wrap up; at 90% the task stops as `gave_up` and should not be continued (delegate the remaining work as a new task). The window comes from `[llm] context_length`, else from the server's `/models`; without it there is no such guard. The report shows it as `peak context X of Y tokens`. If your server reports one total shared by several slots (llama.cpp `--parallel`), set `context_length` yourself.
- `prompt computed … (cache hit …%)` at the end of the `local model:` line is how much prompt the local GPU actually computed and the prefix cache hit rate. It is omitted if any turn reported no cache information.
- For files over 256 KiB, `read_file` refuses a call without `start_line` / `end_line` and tells the model to locate the spot with `grep` first. `grep` truncates matching lines longer than 300 characters. `node_modules` is not blocked (some frameworks keep their documentation there).

## Waiting for results without polling

Every `await_task` makes the cloud agent re-read the whole conversation, so polling a long task is expensive. Use `llm-bridge wait <task_id>` instead: it waits until the task ends, then prints the same report as `await_task`. It prints nothing while waiting. Run it as a background command and no polling is needed:

| Client | How | Cloud calls |
|---|---|---|
| Claude Code | Bash tool with `run_in_background: true`; you are notified when the command exits | no polling |
| Antigravity CLI | `run_command` with `WaitMsBeforeAsync: 500` (run in the project directory), then end the turn; you are woken when the command exits | no polling |
| Codex CLI | `exec_command`, then wait with `write_stdin` (empty `chars`, `yield_time_ms: 300000`); it returns as soon as the command exits | at most 1 per 5 minutes |
| Other | `await_task` | 1 per 50 seconds |

- Exit codes: 0 means the task has ended (successfully or not; see the report); 2 means the task id was not found; 3 means `--timeout-secs` expired first.
- The guidance `llm-bridge init` writes into CLAUDE.md / AGENTS.md already includes this table, so the cloud agent follows it on its own.
- `wait` searches upward from the current directory for `<project>/.llm-bridge/tasks/<task_id>/`, so running it inside the project is enough, even if a sandbox cannot see the global data directory. Only when that fails does it consult the index in the global data directory (if you set `LLM_BRIDGE_DATA_DIR` only in the MCP client's settings, give `wait` the same variable).
- When you delegate several independent tasks, wait for all of them with one command: `llm-bridge wait <id1> <id2> ...`. It returns once all have ended and prints the reports in command-line order, separated by a blank line. Any unknown id exits with 2 immediately; when `--timeout-secs` expires it exits with 3, printing reports for finished tasks and progress for the rest. Tasks in the same project queue and run one at a time anyway, so this saves cloud wake-ups, not run time.

## Tips for saving quota

- After planning (brainstorming, writing a plan), execute it in a fresh conversation. The cloud model re-reads the whole conversation every turn, so dropping the context from 180k to 30–50k cuts the cost per turn by 3 to 4 times.
- Accept work based on verify and a `git diff --stat` spot check; there is no need to read whole files into the cloud context.
- Use `max_tool_calls: 30` for a single-file change and leave it unset for anything bigger. When a task hits the limit, resume it with `continue_task` instead of delegating again.
- Delegate big pieces, not small ones. For about 40 lines or less, one `edit_file` by the cloud agent is cheaper than writing a spec, waiting and reading the report. Good candidates are single tasks whose completion a command can check: a feature across several files with its interfaces decided, 300+ lines of output, or many repetitive tests.
- Put tests and implementation in the same task rather than delegating "red" and then "green", unless you really need to see the failing state first. Splitting doubles the round trips.
- The local model sometimes gets things wrong (bit fields, unfamiliar syntax). Still read the verify result and spot-check `git diff`; do not skip it just because the work was delegated.

These tips come from one measured session of 11 delegated tasks, in which the local model wrote about 1,900 lines of working code; see [this field report](reports/field/2026-12-04-v0.1.0-rust-tauri-windows-service.md) (Traditional Chinese). Most of the saving is the "read, edit, fail to compile, edit again" loop absorbed locally, which never piles up in the cloud conversation context. Finely split delegations and mistakes the cloud agent has to fix cancel part of it out, so how you delegate decides the net saving.

## What the local model can do

- Read only: `read_file`, `list_dir`, `grep`, `glob` (honors `.gitignore`, skips binary files), limited to files inside the project root; `.git/` and `.llm-bridge/` are off limits.
- It cannot change files that run commands on this computer or instruct your agents (it can read them): `.llm-bridge.toml`, `.mcp.json` and `.vscode/` in the project root; `.claude/`, `.codex/`, `.agents/`, `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md`, `AGENTS.override.md` and `GEMINI.md` in any folder. This applies with or without web search; leave such changes to the cloud agent.
- With an Exa key configured it can also search and read trusted sites: see [Web search](#web-search-optional).
- Read dependency sources: these tools also accept `dep:<package>/<path>` (for example `dep:windows-sys/src/lib.rs`), so the model can confirm a package's real API instead of guessing module paths. `list_dir` on `dep:` lists the available packages; when a package has several versions, write `dep:package@version`. The scope is only Rust registry packages that are listed in the project's `Cargo.lock` and already present in `$CARGO_HOME/registry/src` (`~/.cargo` if unset): git and path dependencies are not listed, packages never built are not found, and nothing is downloaded. Searches under `dep:` ignore `.gitignore`, and a `grep` or `glob` running over 10 seconds is stopped with a hint to narrow the scope. All write tools refuse `dep:`.
- Edit: `edit_file` (exact search/replace; `old_text` must occur exactly once; CRLF/LF line endings are preserved; it can also take `edits` to change several places in the same file at once, applied in order, all or nothing), `create_file`, `delete_file` (deletes one file), `move_file` (moves or renames one file; the destination must not exist; imports and references are not updated). Delete and move handle single files only, not directories or symlinks, and both can be undone with `revert_task`.
- Checklist: `todo_write` (the model's own list of steps, replaced as a whole; it changes no files and verifies nothing).
- **It cannot run any command.** Only the server runs the verify and `check` commands from your configuration (the model's `run_check` tool can trigger the latter but cannot change it); on timeout the whole process tree is killed.
- Each task has limits on tool calls, verify attempts and total time. Whatever the outcome, changes are kept and nothing is committed automatically.

## codegraph (optional)

After you build an index with `codegraph init` in the project, llm-bridge starts `codegraph serve --mcp` automatically and gives the local model 6 more query tools: `codegraph_node`, `callers`, `callees`, `impact`, `search`, `explore`. They query precisely by symbol name, so the model does not have to read whole files. Projects without `.codegraph/` fall back to `grep` plus `read_file`.

The codegraph executable is detected automatically: first on PATH, then `%LOCALAPPDATA%\codegraph\current\bin\codegraph.cmd` on Windows and `~/.local/share/codegraph/current/bin/codegraph` on Linux. If none is found, set the full path in `[codegraph] command` in the global config.

## Using several clients at once

Each client session starts its own llm-bridge process. Strata handles one request at a time and the others queue. When several tasks run at once their requests take turns, and this does not flush Strata's prefix cache (tested). Within one session, tasks for the same project run one after another.

A running task writes a heartbeat to its status file every 15 seconds, so `await_task` and `llm-bridge wait` from another client can wait for it. If the heartbeat has not updated for more than 60 seconds, the waiting side watches for 20 more seconds, and only if it still has not recovered does it conclude that the process running the task is gone and mark the task `interrupted`. This grace period keeps a task that is still alive from being misjudged after the computer wakes from sleep. A task can only be cancelled from the client that started it.

## Troubleshooting

- Call `bridge_status` first to confirm the server is reachable.
- The log is `logs/llm-bridge.log` in the data directory. Each task also has `logs/<task_id>.jsonl`, which records every turn's tool calls, token counts and `cache_n`.
- For more detailed logs, set the environment variable `LLM_BRIDGE_LOG=debug`.
