# llm-bridge

English | [繁體中文](README.zh-TW.md)

An MCP server that lets cloud coding agents (Claude Code, Codex, Antigravity) delegate coding work to a **local model**, to **save cloud quota**.

```
cloud agent ──MCP(stdio)──▶ llm-bridge ──OpenAI API──▶ local model server (Strata, Basalt, ...)
                                │
                                ├─ sandboxed read / search / edit tools (+ codegraph, optional)
                                └─ runs your verify command; failures go back to the local model to fix
```

The cloud agent only has to describe the task. The local model finds its own context, edits the files, runs verification and returns a compact report: status, changed files, verify result and a short note. The cloud agent never has to read the code in and write it back out.

## Why

Much of a cloud agent's cost goes into the loop of reading files, editing, hitting a compile error and editing again, and every turn of that loop re-reads the whole conversation. With the loop handed to a local model, the cloud agent only writes the task, reads the report and spot-checks the diff.

Results from 9 batches of work on real projects ([full reports](docs/reports/field/README.md), in Traditional Chinese):

| Metric | Result |
| --- | --- |
| Delegated tasks that passed | 56/74 (about 76%) |
| Code and tests written by the local model | about 18,600 lines |
| Local prompt cache hit rate | 79%–100% |

A separate comparison ran the same set of tasks on different local models ([model comparisons](docs/reports/model-comparison/README.md), in Traditional Chinese). In the latest run on Strata with an RTX 5060 Ti 16 GB, Qwen4-35B and Qwen3.8-Flash-Next both passed 12/12, and the 35B model was clearly faster.

Limitations to know before you start:

- **There is no clean measurement of the net cloud quota saved yet.** The measured sessions also contained planning, review and manual testing, which cannot be separated out. In one batch the net figure was negative once cloud spending was subtracted.
- **Small changes are cheaper to make yourself.** For roughly 40 lines or less, writing the task, waiting and reading the report costs more than the edit.
- **The most common failure is running out of tool calls**, especially for multi-file wiring and interfaces with many states.
- **Passing static checks does not mean it works.** The more behavior your verify command exercises, the more reliable the result.

The reports explain how lines are counted and what went wrong in each batch.

## Requirements

- Windows or Linux (x86_64).
- A local model server with an OpenAI-compatible API and tool calling. **Only Strata and [Basalt](https://github.com/jesdga95/basalt) have been tested.** Ollama, llama.cpp, LM Studio and vLLM can be configured but are untested (see [Connecting other servers](docs/usage.md#connecting-other-servers)).
- A cloud coding agent: Claude Code, Codex or Antigravity.

## Installation

You do not need to clone the repository or install Rust.

**1. Install.** This downloads a prebuilt binary into `~/.cargo/bin` (`%USERPROFILE%\.cargo\bin` on Windows) and adds it to your PATH.

Linux:

```bash
curl -fsSL https://github.com/WayneWu1017/llm-bridge/releases/latest/download/llm-bridge-installer.sh | sh
```

Windows (PowerShell):

```powershell
irm https://github.com/WayneWu1017/llm-bridge/releases/latest/download/llm-bridge-installer.ps1 | iex
```

**2. Open a new terminal** (the PATH change only applies to terminals opened afterwards) and point llm-bridge at your server:

```bash
llm-bridge config
```

It asks for the server type, `base_url`, API key and model in turn. Press Enter to keep the current value.

**`llm-bridge` not found?** Windows that were already open do not pick up the new PATH. A new tab in Windows Terminal or VS Code is not enough; close the whole application and open it again. To keep the current window instead, run:

```powershell
# Windows (PowerShell)
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
```

```bash
# Linux
. "$HOME/.cargo/env"
```

**Update:** run the install command from step 1 again, or run `llm-bridge-update`.

**Build from source:** with Rust stable installed (plus MSVC Build Tools on Windows), run `cargo install --path .` in a clone of the repository.

## Enable it in a project

Installing does not enable anything by itself. llm-bridge is enabled per project and writes no global settings. In your project directory, run:

```bash
llm-bridge init              # set up Claude Code, Codex and Antigravity CLI
llm-bridge init --local      # same, but none of the files go into git
llm-bridge uninit            # remove everything init added
```

`init` registers the MCP server, adds delegation guidance to `CLAUDE.md` / `AGENTS.md`, and detects a verify command from the project type (override it with `--verify "make test"`). Claude Code and Codex also need to trust the project; see [per-project setup](docs/usage.md#one-command-per-project-setup-recommended).

Then use your cloud agent as usual. It delegates on its own any implementation work bigger than a small edit that tests or another command can check, and you can also just say "hand this to the local model".

## Safety

- The local model can only read and write files inside the project root (plus read-only access to dependency sources), and cannot touch `.git/` or `.llm-bridge/`. It cannot change files that run commands or instruct your agents (`.llm-bridge.toml`, `.mcp.json`, `.vscode/`, `.claude/`, `.codex/`, `.agents/`, `CLAUDE.md`, `AGENTS.md`, `GEMINI.md`; see the [full list](docs/usage.md#what-the-local-model-can-do)).
- The local model **cannot run commands**. llm-bridge runs only the `verify` and `check` commands you configured.
- Changes are never committed automatically, and `revert_task` undoes a task.
- The local model is offline unless you set an Exa key; with one it can search and read [trusted sites only](docs/usage.md#web-search-optional).

## Documentation

- [Usage guide](docs/usage.md): configuration, other servers, thinking levels, tool parameters, saving quota, troubleshooting
- [Example config files](examples/)
- [Measurement reports](docs/reports/README.md) (Traditional Chinese)
