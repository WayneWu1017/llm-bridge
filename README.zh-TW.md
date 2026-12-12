# llm-bridge

[English](README.md) | 繁體中文

讓雲端 coding agent（Claude Code、Codex、Antigravity）把寫 code 的工作委派給**地端模型**的 MCP server，目的是**省雲端額度**。

```
雲端 agent ──MCP(stdio)──▶ llm-bridge ──OpenAI API──▶ 地端模型 server（Strata、Basalt 等）
                              │
                              ├─ 沙箱內的讀檔 / 搜尋 / 編輯工具（+ codegraph，選配）
                              └─ 改完執行 verify 指令，失敗就讓地端模型自己修
```

雲端 agent 只要交代任務，地端模型會自己找 context、直接改檔、跑驗證，最後回傳一份精簡報告：狀態、改了哪些檔、驗證結果、一段說明。雲端不用把 code 讀進來再寫出去。

## 效益

雲端 agent 的花費很大一部分來自「讀檔、改碼、編譯失敗、再改」的迴圈，而且每一輪都要重讀整段對話。把這個迴圈交給地端模型，雲端只需要寫任務、看報告、抽查 diff。

9 批真實專案的實測（[完整報告](docs/reports/field/README.md)）：

| 指標 | 結果 |
| --- | --- |
| 委派任務通過率 | 56/74（約 76%） |
| 地端累計寫出的程式碼與測試 | 約 18,600 行 |
| 地端 prompt cache 命中率 | 79%–100% |

另外用同一批任務比較不同地端模型（[模型比較](docs/reports/model-comparison/README.md)）：在 RTX 5060 Ti 16 GB 的 Strata 上，Qwen4-35B 與 Qwen3.8-Flash-Next 最近一次都是 12/12 通過，35B 明顯比較快。

使用前要知道的限制：

- **淨省多少雲端額度還沒有乾淨的量測。** 實測的 session 混有規劃、審查和實機測試，拆不開；其中一批扣掉雲端開銷後反而是負的。
- **小改動自己做比較划算。** 約 40 行以內的修改，寫任務、等待、讀報告的來回比它還貴。
- **最常見的失敗是工具呼叫次數用完**，多檔接線和多狀態的介面尤其如此。
- **只過靜態檢查不代表能用。** 驗證指令越能測到行為，結果越可靠。

行數的算法和各批的問題都寫在報告裡。

## 需要什麼

- Windows 或 Linux（x86_64）。
- 一個支援 tool calling、OpenAI 相容 API 的地端模型 server。**目前只實測過 Strata 和 [Basalt](https://github.com/jesdga95/basalt)**；Ollama、llama.cpp、LM Studio、vLLM 可以設定，但還沒測（見[接其他 server](docs/usage.zh-TW.md#接其他-server)）。
- 一個雲端 coding agent：Claude Code、Codex 或 Antigravity。

## 安裝

不用 clone repo，也不用裝 Rust。

**1. 安裝**：下載預編譯的執行檔，放進 `~/.cargo/bin`（Windows 是 `%USERPROFILE%\.cargo\bin`）並加到 PATH。

Linux：

```bash
curl -fsSL https://github.com/WayneWu1017/llm-bridge/releases/latest/download/llm-bridge-installer.sh | sh
```

Windows（PowerShell）：

```powershell
irm https://github.com/WayneWu1017/llm-bridge/releases/latest/download/llm-bridge-installer.ps1 | iex
```

**2. 開新的終端機**（安裝腳本改的 PATH 只對之後開的終端機生效），設定要連的 server：

```bash
llm-bridge config
```

它會依序詢問 server 類型、`base_url`、API key 和 model，直接按 Enter 就保留目前的值。

**找不到 `llm-bridge`？** 已經開著的視窗不會更新 PATH。Windows Terminal 或 VS Code 開「新分頁」也不夠，要把整個程式關掉再開。不想重開的話，在目前的視窗執行：

```powershell
# Windows（PowerShell）
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
```

```bash
# Linux
. "$HOME/.cargo/env"
```

**更新**：重跑第 1 步的安裝指令，或執行 `llm-bridge-update`。

**從原始碼安裝**：需要 Rust stable（Windows 要有 MSVC Build Tools），在 clone 下來的 repo 裡執行 `cargo install --path .`。

## 在專案裡啟用

安裝不會自動啟用任何東西。llm-bridge 一律逐專案啟用，不寫全域設定。到你的專案目錄執行：

```bash
llm-bridge init              # 設定 Claude Code、Codex、Antigravity CLI
llm-bridge init --local      # 同上，但所有檔案都不進 git
llm-bridge uninit            # 移除 init 加過的所有東西
```

`init` 會註冊 MCP server、在 `CLAUDE.md` / `AGENTS.md` 加上委派說明，並依專案類型偵測驗證指令（可用 `--verify "make test"` 指定）。Claude Code 和 Codex 還需要信任這個專案，細節見[單一專案設定](docs/usage.zh-TW.md#單一專案一鍵設定建議)。

接著照常使用你的雲端 agent。超過小修改、又有測試或其他指令能檢查完成與否的實作工作，它會主動委派出去，你也可以直接說「這個交給地端模型做」。

## 安全性

- 地端模型只能讀寫專案根目錄內的檔案（另可唯讀查看相依套件原始碼），碰不到 `.git/` 和 `.llm-bridge/`。能執行指令或指揮 agent 的檔案（`.llm-bridge.toml`、`.mcp.json`、`.vscode/`、`.claude/`、`.codex/`、`.agents/`、`CLAUDE.md`、`AGENTS.md`、`GEMINI.md`，[完整清單](docs/usage.zh-TW.md#地端模型能做的事)）也不能改。
- 地端模型**不能執行任何指令**。只有你設定的 `verify` 和 `check` 指令會由 llm-bridge 執行。
- 修改不會自動 commit；不滿意可以用 `revert_task` 還原。
- 沒設 Exa 金鑰，地端模型不上網；設了之後只能搜尋和讀[信任網站](docs/usage.zh-TW.md#上網搜尋選配)。

## 文件

- [使用說明](docs/usage.zh-TW.md)：設定、其他 server、thinking 等級、工具參數、省額度的用法、疑難排解
- [設定檔範例](examples/)
- [實測報告](docs/reports/README.md)
