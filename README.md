# llm-bridge

讓雲端 coding agent（Claude Code、Codex、Antigravity）把寫 code 的工作委派給**地端模型**的 MCP server，目的是**省雲端額度**。

```
雲端 agent ──MCP(stdio)──▶ llm-bridge ──OpenAI API──▶ Strata（地端 Qwen）
                              │
                              ├─ 沙箱內的讀檔 / 搜尋 / 編輯工具（+ codegraph，選配）
                              └─ 改完執行 verify 指令，失敗就讓地端模型自己修
```

雲端 agent 只要交代一句話，地端模型會自己找 context、直接改檔、跑驗證，最後回傳一份精簡報告：狀態、改了哪些檔、驗證結果、一段說明。雲端不用把 code 讀進來再寫出去。

設計文件：[`docs/superpowers/specs/`](docs/superpowers/specs/)（本體、單一專案 init、委派調校）

## 安裝

不用 clone repo，也不用裝 Rust。分兩步：先裝，再開一個**新的終端機**設定這台電腦要連的 server。支援 Windows 和 Linux（x86_64）。

**1. 安裝**：下載預編譯的執行檔，放進 `~/.cargo/bin`（Windows 是 `%USERPROFILE%\.cargo\bin`）並加到 PATH。

### Linux
```bash
curl -fsSL https://github.com/WayneWu1017/llm-bridge/releases/latest/download/llm-bridge-installer.sh | sh
```

### Windows（PowerShell）
```powershell
irm https://github.com/WayneWu1017/llm-bridge/releases/latest/download/llm-bridge-installer.ps1 | iex
```

**2. 開新的終端機**（安裝腳本改的 PATH 只對之後開的終端機生效），設定 server：

```bash
llm-bridge config
```

**找不到 `llm-bridge`？** 安裝腳本只改系統記錄的 PATH，已經開著的視窗不會更新。Windows Terminal 或 VS Code 開「新分頁」也不夠，要把整個程式關掉再開。不想重開的話，在目前的視窗執行：

```powershell
# Windows（PowerShell）
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
```

```bash
# Linux
. "$HOME/.cargo/env"
```

- **更新：** 重跑第 1 步的安裝指令，或執行 `llm-bridge-update`。
- **開發者：** 需要 Rust stable（Windows 要有 MSVC Build Tools），在 clone 下來的 repo 裡 `cargo install --path .`。
- 安裝**不會**執行 `llm-bridge init`。llm-bridge 一律逐專案啟用，進專案後再跑 `init`（見下）。

## 設定

不放設定檔就用預設值，預設會連 Strata 的 `http://127.0.0.1:47831/v1`、model `iq3_s`。每台電腦不一樣的四個值（server 類型 `server`、`base_url`、`api_key`、`model`）用 `llm-bridge config` 設定，不必手改 toml：

```bash
llm-bridge config                       # 在終端機裡依序問 server 類型 → base_url → API key → model，直接按 Enter 就保留目前的值
llm-bridge config --server ollama       # 換 server 類型：base_url 會一併重設成該類型的預設位址（要用別的位址就加 --base-url）
llm-bridge config --base-url http://100.64.0.5:47831/v1 --model iq3_s --api-key KEY
                                        # 帶旗標就不問，只寫給的值（腳本用）；--api-key "" 清除
                                        # 注意：api key 寫在指令列會留在 shell 歷史裡；自己用就走上面的互動模式（輸入時不回顯）
llm-bridge config --show                # 顯示目前生效的值和設定檔位置（api key 只顯示有沒有設定），以及實際會送哪些推理欄位
```

它只改全域設定檔 `[llm]` 的這四個鍵，檔案裡的註解和其他設定都保留。互動模式問 model 之前會先向 server 查一次模型清單當提示。寫完會對 `<base_url>/models` 試連一次：連不上只警告，值照樣存。`limits`、`reasoning_effort` 等其他設定要手動編輯（見下面的範例檔）。**換 server 後，已經開著的 Claude Code / Codex 要重開才會用新設定。**

| | Windows | Linux |
|---|---|---|
| 全域設定 | `%APPDATA%\llm-bridge\config\config.toml` | `~/.config/llm-bridge/config.toml` |
| log、任務索引 | `%LOCALAPPDATA%\llm-bridge\data\` | `~/.local/share/llm-bridge/` |

全域設定的完整範例在 [`examples/config.toml`](examples/config.toml)。Linux 機器要連別台電腦上的 Strata 時，改 `base_url` 就好，例如 Tailscale 位址。

每個專案可以在根目錄放一個 `.llm-bridge.toml`，設定驗證指令（範例：[`examples/llm-bridge.toml`](examples/llm-bridge.toml)）：

```toml
verify = "cargo check && cargo test --quiet"
```

**任務紀錄放在專案裡。** 每個任務的狀態、對話歷史（`continue_task` 要用）和修改前的快照（`revert_task` 要用）都在 `<專案>/.llm-bridge/tasks/<task_id>/`。這個資料夾自帶一個內容為 `*` 的 `.gitignore`，所以不會進 git，也不需要改你自己的 `.gitignore`。地端模型讀不到、也改不了它。它跟 `.llm-bridge.toml`（設定檔）是兩個不同的東西。`llm-bridge uninit` 會保留 `.llm-bridge/`，因為快照可能還用得到，不需要時自己刪掉。升級前留在全域資料目錄的舊任務仍然讀得到，但不能 `continue_task`。

驗證指令的優先順序：`delegate_task` 的 `verify` 參數 → `.llm-bridge.toml` → 不驗證（報告會標示 unverified）。

client 啟動得比工具安裝早，導致 verify 拿到舊的 PATH 時，可以在 `.llm-bridge.toml` 加上 `[env]`。這些環境變數只套用到 verify 指令。`${NAME}` 會換成 llm-bridge 自己看到的值，沒有這個變數就換成空字串：

```toml
verify = "cd mobile && flutter test"

[env]
PATH = 'C:\Users\me\flutter\bin;${PATH}'   # 單引號：反斜線照字面
```

## 接其他 server

llm-bridge 講的是 OpenAI 相容 API，Strata 以外的 server 也可以接：`llm-bridge config` 選 server 類型就會套用該類型的預設位址，並決定要不要送 `reasoning_effort` 和 `thinking_budget`（見下一節）。**只有 Strata 是實測過的**；其他類型的行為都還沒測，表裡寫「待測」。

| 類型 | 預設位址 | reasoning_effort | thinking_budget | 測試狀態 | 注意 |
|---|---|---|---|---|---|
| `strata` | `http://127.0.0.1:47831/v1` | 送 | 送 | 實測 | — |
| `ollama` | `http://127.0.0.1:11434/v1` | 不送 | 不送 | 待測；文件說支援 `reasoning_effort` | api key 會被忽略 |
| `llamacpp` | `http://127.0.0.1:8080/v1` | 不送 | 不送 | 待測；`reasoning_effort` 是否生效看版本 | **啟動要加 `--jinja`，否則 tool calling 不能用**；預設埠以 `llama-server --help` 為準 |
| `lmstudio` | `http://127.0.0.1:1234/v1` | 不送 | 不送 | 待測 | tool use 要 LM Studio 0.3.6 以上 |
| `vllm` | `http://127.0.0.1:8000/v1` | 不送 | 不送 | 待測 | 啟動時要開 tool calling 和對應的 parser |
| `other` | 無（必須自己填） | 不送 | 不送 | 待測 | 嚴格的 server（例如 OpenAI 官方）只接受特定模型的 `reasoning_effort` |

沒有 `server` 這個鍵的舊設定檔等於 `strata`，送出去的請求跟以前一樣。

「不送」是因為沒把握，不是因為確定不行。你測過自己的 server 吃某個欄位之後，在 `[llm]` 加：

```toml
send_reasoning_effort = true   # 或 false；不設就照上表
send_thinking_budget = true
```

這兩個鍵只決定「送不送」；送什麼值仍由 `reasoning_effort`、`thinking_budget` 和任務的 `reasoning` 決定，而 `reasoning_effort = ""`、`thinking_budget = 0` 照舊表示不送。雲端 agent 在 `delegate_task` 傳的 `reasoning` 在不送的 server 上會被忽略；報告裡的 `local model: reasoning default` 就代表這次沒有送這個欄位。`bridge_status` 和 `llm-bridge config --show` 的 `sends:` 那行會顯示目前實際會送哪些欄位。

測過任何一種（不管能不能用），歡迎回報結果，表格會跟著更新。

## thinking 等級（速度與品質）

Strata 預設會讓模型想到最長（等同 `high`），有時候光是決定下一步要做什麼，就要想好幾分鐘。llm-bridge 預設送 `reasoning_effort = "medium"`。在全域設定的 `[llm]` 可以改，雲端 agent 也可以在每次 `delegate_task` 用 `reasoning` 參數個別指定。

2026-12-01 的實測：兩道題各跑 3 次，用自動測試評分（cron 解析器 250 個案例、算式求值器 392 個案例）。

| 設定 | 全對 | 平均輸出 tokens | 平均耗時 |
|---|---|---|---|
| Strata 預設（high） | 6/6 | ~25,000 | ~430s |
| `medium`（llm-bridge 預設） | 6/6 | 3,700–5,500 | 50–76s |
| `low` | 6/6 | 3,100–4,400 | 40–60s |
| `none` | 4/6 | 1,200–2,400 | 16–33s |

`none` 錯得比較多，不建議使用。

**每輪 thinking 上限。** `[llm]` 的 `thinking_budget`（預設 4096，`0` 表示不送）會在 `low` 或 `medium` 時一起送出，作用是擋住模型想到停不下來的情況：實測 `low` 有一次單題輸出 24.8k tokens、花了 437 秒。它不會送給 `high` 或 `none`，也沒有開放給雲端設定，因為只設上限、不降低 effort 時，模型照 `high` 的節奏想到一半被切斷，結果更差（6 次只有 2 次全對）。真實任務一輪的 reasoning 平均只有 500 多 tokens，這個上限平常碰不到，reasoning 佔輸出的比例主要取決於輪數。**升級注意：** 舊的設定檔沒有寫 `reasoning_effort` 時也會套用 `medium`。想維持舊行為就設成 `"high"`。Strata 以外的 server 預設就不送這個欄位，見「接其他 server」。

請求一律以串流方式送出。Strata 的代理會切斷超過 5 分鐘的非串流請求，回傳 HTTP 502；改用串流後，長時間的回答也不受影響。`request_timeout_secs` 現在的意思是「模型多久沒送任何資料就放棄」。

## 單一專案一鍵設定（建議）

不是每個專案都適合交給地端模型，所以 llm-bridge 一律逐專案啟用，**不寫任何全域設定**。在專案裡執行：

```bash
llm-bridge init                              # 設定 Claude Code、Codex、Antigravity CLI
llm-bridge init --target claude,codex        # 只設定部分 client
llm-bridge init --local                      # 完全不動 git：檔案全部列進 .git/info/exclude（見下）
llm-bridge init --verify "make test"         # 指定驗證指令（預設依專案類型自動偵測）
llm-bridge uninit                            # 移除 init 加過的所有東西
```

在子目錄執行也可以，會往上找到 git repo 的根目錄。寫入的檔案如下：

| Client | 檔案 | 內容 |
|---|---|---|
| Claude Code | `.mcp.json` | 註冊 `llm-bridge` |
| Claude Code | `.claude/settings.local.json` | 預設啟用這個 server，允許它的工具和 `llm-bridge wait` 直接執行（不進 git，只影響你自己） |
| Claude Code | `CLAUDE.md` | 委派說明段落 |
| Codex | `.codex/config.toml` | `[mcp_servers.llm-bridge]`，並設 `default_tools_approval_mode = "approve"`（沒有這行時，`codex exec` 會拒絕呼叫 llm-bridge 的工具） |
| Codex / Antigravity | `AGENTS.md` | 委派說明段落 |
| Antigravity CLI | `.agents/plugins/llm-bridge/` | 工作區 plugin（`plugin.json` + `mcp_config.json`） |
| 共用 | `.llm-bridge.toml` | `verify` 指令 |

- **`--local`（完全乾淨）：** 個人使用、不想讓任何檔案進 PR 時用。所有 init 寫的檔案都列進 `.git/info/exclude`（只在你的 clone 有效，不碰共用的 `.gitignore`），`git status` 什麼都看不到。委派說明不再寫進 `CLAUDE.md` / `AGENTS.md`，改放各 client 的本機專用位置：

  | Client | `--local` 時說明放在 |
  |---|---|
  | Claude Code | `.claude/settings.local.json` 的 SessionStart hook，執行 `llm-bridge guidance`（印出同一份說明）。實測被 git 忽略的 `CLAUDE.local.md` 和 `.claude/rules/` 讀不到，所以用 hook |
  | Codex | `.codex/config.toml` 的 `developer_instructions`（既有內容保留，我們的段落用同一組標記包住） |
  | Antigravity | `.agents/rules/llm-bridge.md`（`trigger: always_on`，整份檔案由 init 擁有） |

  已經被 git 追蹤的檔案（例如專案原本就有 `.mcp.json`）exclude 擋不住，init 會警告但照常寫入。`init` 在 `--local` 和一般模式之間切換時，會自動移走另一種形式的說明，不會載入兩份；`uninit` 不需要旗標，兩種形式都清（包含 exclude 區塊）。Claude Code 的 hook 要 `llm-bridge` 在 PATH 上。如果一般模式留下的說明已經被 commit 進 `CLAUDE.md` / `AGENTS.md`，`--local` 不會去改這些已追蹤的檔案，只會提醒你自己移除那段，否則說明會載入兩次。Codex 的專案設定會蓋過全域設定，所以如果你在 `~/.codex/config.toml` 設了自己的 `developer_instructions`，在 local 模式的專案裡它可能被專案的值取代（這點沒有實測）。
- **主動委派：** 說明段落會告訴雲端 agent，把明確、局部的實作工作主動交給 `delegate_task`，設計和審查留給自己做。段落用 `<!-- llm-bridge:start -->` / `<!-- llm-bridge:end -->` 包住，重跑 `init` 只會更新這一段。
- **不破壞既有內容：** 既有設定裡的其他 server、TOML 註解、說明檔原本的文字都會保留。任何一個檔案解析失敗，就整個中止，一個檔案都不寫。`uninit` 後專案會回到 init 前的狀態，只有一個例外：JSON 檔如果原本不是 2 格縮排，會被重新排版。
- **verify 自動偵測：** `Cargo.toml` → `cargo check && cargo test --quiet`；有 test script 的 `package.json` → `npm test`；Python → `pytest -q`；Go → `go build ./... && go test ./...`。已經有 `.llm-bridge.toml` 時不會覆蓋，要覆蓋就加 `--force`。
- **Codex：** 要在 Codex 把這個專案設為 trusted，`.codex/config.toml` 才會生效。
- **Claude Code：** 專案也要先被信任（在專案裡以互動模式開一次 Claude Code，接受信任對話框），`.claude/settings.local.json` 裡的允許規則才會生效。
- **Antigravity CLI：** 實測過，在專案裡看得到 llm-bridge 的工具（當時是 5 個，現在多了 `continue_task`），專案外看不到。**Antigravity IDE** 是否也會讀 `.agents/plugins/` 還沒驗證。
- **已經設定過的專案：** 升級 llm-bridge 後要重跑一次 `llm-bridge init`，才會更新說明段落（等待方式、任務分級、`continue_task`）以及 Claude Code 的權限。

## 接上 client（全域，不建議）

想讓每個專案都能用時，才用下面的全域設定方式。一般建議改用上面的 `llm-bridge init`。

**Claude Code**

```bash
# Windows
claude mcp add --scope user llm-bridge -- "%USERPROFILE%\.cargo\bin\llm-bridge.exe"
# Linux
claude mcp add --scope user llm-bridge -- ~/.cargo/bin/llm-bridge
```

**Codex**：在 `~/.codex/config.toml` 加上

```toml
[mcp_servers.llm-bridge]
command = 'C:\Users\<you>\.cargo\bin\llm-bridge.exe'   # Linux: "/home/<you>/.cargo/bin/llm-bridge"
tool_timeout_sec = 120
```

**Antigravity**：在 MCP 設定（Manage MCP Servers → View raw config）的 `mcp_config.json` 加上

```json
{
  "mcpServers": {
    "llm-bridge": { "command": "C:\\Users\\<you>\\.cargo\\bin\\llm-bridge.exe" }
  }
}
```

## 提供給雲端 agent 的工具

| 工具 | 用途 |
|---|---|
| `delegate_task` | 交辦任務，參數有 `project_root`、`task`，選填 `files`、`verify`、`wait_secs`、`reasoning`（`none`/`low`/`medium`/`high`）、`max_tool_calls`、`timeout_secs`（後兩者不能超過全域上限）。45 秒內完成就直接回傳報告，否則回傳 `status: running`、task id 和目前進度 |
| `continue_task` | 接續已經結束的任務：同一個 task id，保留已經改的檔案和地端模型讀過的內容。參數有 `task_id`，選填 `instruction`、`extra_tool_calls`、`wait_secs`。`gave_up` 或 `verify_failed` 而且方向對的時候用它，不必重做；`success` 之後想補一點東西也可以。`revert_task` 還原的是整個任務（所有次的接續） |
| `await_task` | 繼續等一個任務，用長輪詢（最多 50 秒） |
| `cancel_task` | 中止任務，最多等 10 秒讓它收尾，已經做的修改會保留。任務已經結束時會回傳它實際的狀態 |
| `revert_task` | 還原任務改過的檔案。任務結束後又被別人改過的檔案會跳過，加 `force=true` 才覆蓋 |
| `bridge_status` | 檢查 Strata 連不連得上，並列出執行中的任務和各自的進度 |

任務還在跑的時候，回傳的文字會附上進度：

```
task: 01a2...
status: running
now: model thinking (2.1k tokens this turn)
progress: turn 18, tool calls 23/40, verify 1/3, 6m12s of 30m00s
context: 46.3k tokens
last tool: edit_file mobile/lib/awl/awl_word_bank_view.dart
To wait without polling, run `llm-bridge wait 01a2...` as a background command ...
```

報告範例：

```
task: 019ad3...
status: success
changed: src/lib.rs (+18 -3)
verify: `cargo test --quiet` passed
work: 8 model turns, 9/40 tool calls, 1/3 verify attempts, 1m05s
local model: reasoning medium, peak context 7.2k tokens, output 2.4k tokens (reasoning 1.1k)
note: parse_percent now returns Result ...
```

- 剩下的 tool calls 或時間不多時，地端模型會收到一次提醒，要它停止探索、盡快收尾。
- tool calls 用完時，只要有改檔，llm-bridge 仍會跑一次 verify，這時報告會寫 `(run after the tool-call limit)`。verify 通過就回報 `success`，並在 `note` 註明模型沒有自己呼叫 finish、內容可能不完整，要對照 diff 檢查；verify 沒過仍是 `gave_up`。因為時間到而停止時則不跑 verify。
- `local model:` 那一行最後的 `prompt computed … (cache hit …%)` 是地端 GPU 實際算了多少 prompt，以及 prefix cache 的命中率。只要有任何一輪沒回報 cache 資訊就整段省略。
- 超過 256 KiB 的檔案，`read_file` 沒給 `start_line` / `end_line` 就會拒絕，並叫模型先用 `grep` 找位置。`grep` 的命中行超過 300 字元會截斷。`node_modules` 不擋（有些框架的文件就放在裡面）。

## 等待委派結果（不輪詢）

每次 `await_task` 都會讓雲端 agent 把整段對話重讀一遍，長任務反覆輪詢很耗額度。改用 `llm-bridge wait <task_id>`：它會一直等到任務結束，然後印出跟 `await_task` 一樣的報告。等待期間不會輸出任何東西。把它當成背景指令執行，就不必輪詢：

| Client | 做法 | 雲端呼叫次數 |
|---|---|---|
| Claude Code | Bash 工具設 `run_in_background: true`，指令結束時會收到通知 | 0 次輪詢 |
| Antigravity CLI | `run_command` 設 `WaitMsBeforeAsync: 500`（在專案目錄裡執行），然後結束這一輪，指令結束時會被自動叫醒 | 0 次輪詢 |
| Codex CLI | 先 `exec_command`，再用 `write_stdin`（`chars` 留空、`yield_time_ms: 300000`）等待，指令一結束就會返回 | 每 5 分鐘最多 1 次 |
| 其他 | `await_task` | 每 50 秒 1 次 |

- exit code：0 表示任務已結束（不論成功或失敗，結果寫在報告裡）；2 表示找不到這個 task id；3 表示 `--timeout-secs` 先到了。
- `llm-bridge init` 寫進 CLAUDE.md / AGENTS.md 的說明已經包含上表，雲端 agent 會自己照做。
- `wait` 會從目前的工作目錄往上找 `<專案>/.llm-bridge/tasks/<task_id>/`，所以在專案裡執行就找得到，sandbox 看不到全域資料目錄也沒關係。找不到時才去查全域資料目錄的索引（如果你只在 MCP client 的設定裡設了 `LLM_BRIDGE_DATA_DIR`，要讓 `wait` 也拿到同一個環境變數）。
- 一次委派好幾件獨立任務時，用一個指令等全部：`llm-bridge wait <id1> <id2> ...`。全部結束才返回，報告依命令列的順序印出，之間空一行；有任何 id 找不到就直接 exit 2；`--timeout-secs` 到期時 exit 3，已結束的印報告，還沒結束的印進度。同一個專案的任務本來就是排隊一個一個跑，這樣做省的是雲端被叫醒的次數，不是執行時間。

## 省額度的用法建議

- 規劃（brainstorming、寫計畫）做完之後，開一個乾淨的新對話再執行計畫。雲端每一輪都要重讀整段對話，context 從 180k 掉回 30–50k，每一輪的成本就少 3、4 倍。
- 驗收靠 verify 和 `git diff --stat` 抽檢，不必把整個檔案讀進雲端 context。
- 單一檔案的小改動給 `max_tool_calls: 15`，要動多個檔案給 30–40。撞限的任務用 `continue_task` 接著做，不要重新委派。

## 地端模型能做的事

- 唯讀：`read_file`、`list_dir`、`grep`（遵守 `.gitignore`、略過二進位檔），只能存取專案根目錄內的檔案，`.git/` 和 `.llm-bridge/` 不能碰。
- 改檔：`edit_file`（精確 search/replace，`old_text` 必須只出現一次；保留 CRLF/LF 換行）、`create_file`。
- **不能執行任何指令。** 只有 server 依設定執行 verify 指令；逾時會殺掉整個程序樹。
- 每個任務的工具呼叫輪數、驗證次數、總時間都有上限。不論結果如何，修改都會保留，不自動 commit。

## codegraph（選配）

在專案裡執行 `codegraph init` 建好索引後，llm-bridge 會自動啟動 `codegraph serve --mcp`，讓地端模型多 6 個查詢工具：`codegraph_node`、`callers`、`callees`、`impact`、`search`、`explore`。這些工具用符號名稱精確查詢，地端模型不用整個檔案讀進來。沒有 `.codegraph/` 的專案會自動改用 `grep` 加 `read_file`。

codegraph 執行檔會自動偵測：先找 PATH，再找 Windows 的 `%LOCALAPPDATA%\codegraph\current\bin\codegraph.cmd` 和 Linux 的 `~/.local/share/codegraph/current/bin/codegraph`。都找不到時，在全域設定的 `[codegraph] command` 填入完整路徑。

## 多個 client 同時用

每個 client session 會各自啟動一個 llm-bridge 程序。Strata 一次只處理一個請求，其他請求會排隊。多個任務同時跑時，請求會輪流處理，Strata 的 prefix cache 不會因此被洗掉（實測過）。同一個 session 內，同一個專案的任務會依序執行。

執行中的任務每 15 秒會在狀態檔寫一次 heartbeat。因此另一個 client 的 `await_task`、`llm-bridge wait` 都能等它結束。heartbeat 超過 60 秒沒更新時，等待的一方還會再觀察 20 秒，確認 heartbeat 一直沒恢復，才判定跑它的程序已經不在，把任務標成 `interrupted`。這段觀察期是為了避免電腦睡眠喚醒後，把還活著的任務誤判成中斷。要取消任務，只能從啟動它的那個 client 取消。

## 疑難排解

- 先呼叫 `bridge_status`，確認 server 連得上。
- log 在資料目錄的 `logs/llm-bridge.log`。每個任務另外有一份 `logs/<task_id>.jsonl`，記錄每一輪的工具呼叫、token 數和 `cache_n`。
- 想看更詳細的 log：設定環境變數 `LLM_BRIDGE_LOG=debug`。

## 開發

```bash
cargo test                                  # 單元測試 + 端到端測試（用假的 Strata）
cargo test codegraph -- --ignored           # 需要本機有安裝 codegraph
cargo clippy --all-targets -- -D warnings
```

### 發版

用 [cargo-dist](https://github.com/axodotdev/cargo-dist)（設定在 `dist-workspace.toml`，workflow 是 `.github/workflows/release.yml`，後者由 `dist generate` 產生，不要手改）。推一個 `v*` tag 就會在 Windows 和 Linux 上建置，並建立 GitHub Release，附上壓縮檔、`llm-bridge-installer.sh`、`llm-bridge-installer.ps1` 和更新程式：

```bash
git tag v0.1.0 && git push origin v0.1.0
```

Release 失敗時，到 GitHub 的 Actions 頁面看 Release workflow 的 log。tag 要跟 `Cargo.toml` 的 `version` 一致。上面的安裝指令是匿名下載 Release 檔案，所以 repo 要保持公開。

## 實測

2026-11-30，Windows 11，Strata `iq3_s`（Qwen3.8-Flash-Next IQ3_S），測試專案有跑過 codegraph init。

任務：「把 `parse_percent` 從 panic 改成回傳 `Result<u8, String>`，拒絕空字串、非數字和大於 100 的值，並為每種錯誤補測試；`cargo test` 通過才算完成」。

| 項目 | 結果 |
|---|---|
| 結果 | `success`，`cargo test` 第一次驗證就通過 |
| 耗時 | 1 分 01 秒，8 次模型呼叫、11 次工具呼叫 |
| 雲端 agent 這邊 | 2 次 MCP 呼叫（`delegate_task` 加 1 次 `await_task`），收到約 1,000 字元的報告 |
| 地端 token | 27.7k in / 3.4k out |
| prefix cache | 第 2 輪起每輪都命中上一輪幾乎全部的 prompt（例如 `cache_n` 5189 / prompt 5400） |
| codegraph | 模型用 `codegraph_callers` 確認沒有其他呼叫端 |

產出：+52 −3 行，除了題目要求的三種錯誤，還多處理了負數和超大數字，並加上 4 個新測試。

### 2026-12-01：背景等待與 thinking 等級

用 3 個 client 各自委派同一個小任務：在 Python 專案加上 `truncate_words(text, n)` 和 unittest。設定為 `reasoning: "low"`、`max_tool_calls: 15`、`wait_secs: 0`，然後照 init 寫入的說明在背景等待。

| Client | 等待方式 | 地端任務 | 備註 |
|---|---|---|---|
| Claude Code 2.1.333 | Bash `run_in_background: true` 執行 `llm-bridge wait`，結束時收到通知 | success，6/15 tool calls，16s | 專案要先被信任，`settings.local.json` 的允許規則才生效 |
| Codex CLI 0.169.0 | `exec_command` 執行 `llm-bridge wait`，接著 1 次 `write_stdin`，任務一結束就返回 | success，5/15 tool calls，12s | sandbox（workspace-write）讀得到資料目錄，沒有核准提示；MCP 工具需要 `default_tools_approval_mode = "approve"` |
| Antigravity CLI 1.5.20 | `run_command` 加 `BypassSandbox: true` 執行 `llm-bridge wait` | success，13s | 不加 `BypassSandbox` 時，sandbox 看不到資料目錄，會出現 `unknown task id` |

- 3 個任務的 verify 都是第一次就通過。報告顯示 `reasoning low`、單輪 context 約 2k tokens、輸出約 700 tokens，其中 reasoning 不到 100。
- Strata 排隊實測：排在另一個請求後面的串流請求，約 10 秒就收到 header，之後每 10 秒收到一次 `: keep-alive`，直到輪到它。實測排隊長達 453 秒也不會因為閒置 timeout 而中斷。

### 2026-12-02：接續任務與專案內狀態

用 MCP 直接呼叫安裝好的 llm-bridge（`reasoning: "low"`），在暫存的 git 專案裡委派「加一個 `clamp(x, lo, hi)` 函式和測試」，一開始只給 `max_tool_calls: 3`，讓它撞限；再用 `continue_task`（`extra_tool_calls: 15`）接續：

| 項目 | 結果 |
|---|---|
| 第 1 次 run | `gave_up`，3/3 tool calls（都在讀檔），4 秒，沒有改檔 |
| `continue_task` | 同一個 task id，`success`，verify 第一次就通過，3/15 tool calls，7 秒；報告多一行 `run: 2 (continued; run 1 ended gave_up)` |
| prefix cache | 第 2 次 run 的 `prompt computed 592 tokens (cache hit 81%)`：接續時不必重讀整段歷史 |
| 專案裡的紀錄 | `.llm-bridge/tasks/<id>/` 有 `state.json`、`input.json`、`messages.jsonl`、`manifest.json`、`snapshots/`；`git status` 只看到被改的兩個檔案，看不到 `.llm-bridge/` |
| `revert_task` | 兩個檔案都還原到第 1 次 run 之前 |
| 工具 | MCP 工具清單是 6 個（多了 `continue_task`） |

Antigravity CLI（`agy --dangerously-skip-permissions -p`）也驗證了：在專案目錄裡不加 `BypassSandbox`，先用 `delegate_task`（`wait_secs: 0`）派 2 件任務，再用**一個**背景指令 `llm-bridge wait <id1> <id2>` 等全部。結果兩個任務都 `success`（`calc.py` +8、`text.py` +4），agy 只被叫醒一次（畫面顯示 `waiting for 1 background task(s)`）。任務紀錄都在專案內的 `.llm-bridge/tasks/`，`git status` 看不到它。

還沒驗證的兩件事：`next dev`、`vite` 這類 watch 模式在任務執行期間（heartbeat 每 15 秒改寫一次專案內的 state.json）會不會被觸發重新編譯；`thinking_budget` 有單元測試確認請求內容，但沒有另外在 Strata 端觀察。
