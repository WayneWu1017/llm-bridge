# llm-bridge init / uninit — 單一專案一鍵設定

日期：2026-11-30
狀態：已實作（PR #2，2026-12-01）
相關：`2026-11-30-local-llm-mcp-design.md`（llm-bridge 本體）

## 1. 目的

像 `codegraph install` 一樣，提供一鍵設定。差別在於**只作用在單一專案**，絕不寫入全域設定，因為不是每個專案都想用地端模型。另外提供 `uninit`，讓專案可以乾淨退出。

設定完成後，雲端 agent 要**主動委派**：遇到明確、局部的實作工作，自己呼叫 `delegate_task`，不必使用者每次指示。

## 2. 目標 / 非目標 / 反目標

**目標**
- `llm-bridge init` 在專案內寫好 Claude Code、Codex、Antigravity CLI 的 MCP 註冊、委派說明和 verify 設定。
- 重複執行結果相同：重跑只會更新 llm-bridge 自己的部分，不會重複加。
- `llm-bridge uninit` 移除 init 加過的所有東西，其他內容原封不動。
- Windows 和 Linux 行為一致。

**非目標**
- 不寫任何全域設定（`~/.claude.json`、`~/.codex/config.toml`、`~/.gemini/...`）。
- 不幫使用者 git commit，也不改 `.gitignore`。要不要把設定檔納入版控，由使用者自己決定。
- 不自動執行 `codegraph init`（維持 v1 的決定）。
- 不支援 Antigravity IDE 的專案設定（未驗證，見 §6）。

**反目標**
- 弄壞使用者既有的設定檔：JSON/TOML 解析失敗、既有的 key 或註解或排版不見、說明檔裡原本的文字被改動。
- init 失敗到一半，留下半套設定。

## 3. 考慮過的做法

| 做法 | 取捨 |
|---|---|
| **在現有 binary 加 `init` / `uninit` 子指令（採用）** | `cargo install` 完就能用；同一份程式跨平台；能用正規的 JSON/TOML 程式庫安全地合併設定 |
| PowerShell 和 bash 各寫一份腳本 | 要維護兩份；用字串處理合併 JSON/TOML，很容易寫壞 |
| 做成 MCP 工具，讓 agent 自己設定 | 雞生蛋問題，要先註冊好 llm-bridge 才呼叫得到 |

## 4. 指令

```
llm-bridge init   [--path <dir>] [--target claude,codex,antigravity] [--verify "<cmd>"] [--force]
llm-bridge uninit [--path <dir>] [--target ...]
llm-bridge            # 不帶子指令：照舊以 stdio MCP server 執行（client 就是這樣啟動它）
```

- `--path` 預設為目前目錄，往上找到含 `.git` 的目錄當專案根目錄。找不到就報錯：「不是 git repo」。
- `--target` 預設三個都設定。
- `--verify` 會覆蓋自動偵測的結果。
- `--force`：已有 `.llm-bridge.toml` 時，也會改寫裡面的 `verify`。不加的話保留使用者原本的設定。

## 5. init 寫入的檔案

所有 MCP 註冊都用指令名稱 `llm-bridge`，不寫絕對路徑。執行檔要靠 `cargo install` 放進 PATH，這樣同一份設定在 Windows 和 Linux 都能用。

| 對象 | 檔案 | 內容 | 合併方式 |
|---|---|---|---|
| Claude Code | `.mcp.json` | `mcpServers.llm-bridge = {"command": "llm-bridge", "args": []}` | 用 serde_json 讀進來，只設定這個 key，其他 key 保留；輸出時縮排 2 格 |
| Claude Code | `.claude/settings.local.json` | `enabledMcpjsonServers` 加入 `"llm-bridge"`；`permissions.allow` 加入 `"mcp__llm-bridge"` | 陣列已有就不重複加，其他設定保留。這個檔案預設不進 git，只影響使用者自己的電腦 |
| Codex | `.codex/config.toml` | `[mcp_servers.llm-bridge]`，內容是 `command = "llm-bridge"`、`tool_timeout_sec = 120` | 用 `toml_edit` 只改這個 table，保留其他內容、註解和排版 |
| Antigravity CLI | `.agents/plugins/llm-bridge/plugin.json` | `{"name":"llm-bridge","version":<crate 版本>,"description":...}` | 整個檔案由 llm-bridge 管理，直接覆寫 |
| Antigravity CLI | `.agents/plugins/llm-bridge/mcp_config.json` | `{"mcpServers":{"llm-bridge":{"command":"llm-bridge"}}}` | 同上，直接覆寫 |
| Claude Code | `CLAUDE.md` | 委派說明段落（§5.1） | 用標記包住，見下方 |
| Codex、Antigravity | `AGENTS.md` | 同一段委派說明 | 同上 |
| 共用 | `.llm-bridge.toml` | `verify = "<偵測到的指令>"` | 檔案不存在才建立。已存在時只在 `--force` 下更新 `verify`，用 toml_edit 保留其他內容 |

說明段落的寫法：
- 用 `<!-- llm-bridge:start -->` 和 `<!-- llm-bridge:end -->` 包住。
- 檔案已有這組標記就替換中間的內容；沒有就附加到檔尾，前面空一行；檔案不存在就建立。
- 標記以外的文字一個 byte 都不改，原本的換行格式（CRLF/LF）也照舊。

Antigravity 不另外在 plugin 裡放 `rules/`，因為它本來就會讀專案根目錄的 `AGENTS.md`，避免同樣的說明被讀兩次。

### 5.1 委派說明（英文，寫進 CLAUDE.md / AGENTS.md）

大意，最終措辭由實作者定：
- 這個專案有 `llm-bridge` MCP server，會把寫 code 的工作交給本機模型，以節省雲端額度。
- **主動委派**明確、局部的實作工作，例如加函式、補測試、照既有模式改程式、小型重構、修有明確錯誤訊息的 bug。呼叫 `delegate_task` 時，`task` 要寫清楚完成標準，`files` 要列出已知的檔案或符號。
- 留在雲端自己做的：需求釐清、架構設計、跨很多檔案的大改、需要判斷取捨的地方、最終審查。
- 收到 `status: running` 就呼叫 `await_task`。拿到報告後，只對列出的檔案用 `git diff` 抽查，不要整份重讀。結果錯了就 `revert_task`，或自己修。
- 報告是 `verify_failed` 或 `gave_up` 時，看報告的錯誤摘要決定：自己修，或改寫任務描述再委派一次。

### 5.2 verify 自動偵測

依序檢查專案根目錄，第一個符合的就採用：

| 找到的檔案 | verify |
|---|---|
| `Cargo.toml` | `cargo check && cargo test --quiet` |
| `package.json`，且有 `scripts.test` | `npm test` |
| `pyproject.toml`、`setup.py` 或 `pytest.ini` | `pytest -q` |
| `go.mod` | `go build ./... && go test ./...` |
| 都沒有 | 不寫 `verify`，並在輸出中提醒使用者補上 |

## 6. Antigravity 的依據與限制

- 依據是 Antigravity CLI（agy）內建文件：專案根目錄的 `.agents/` 會被自動發現，屬於專案專用設定；plugin 放在 `.agents/plugins/<name>/`，裡面的 `mcp_config.json` 定義的 MCP server 會被啟動。
- 已用 `agy plugin validate` 驗證過 plugin 格式（`mcpServers 1`）。
- **實作時要做真機驗證：** 在一個測試 repo 裡用 `agy -p` 開一次短對話，確認 llm-bridge 的工具有載入。這會用到少量 Antigravity 額度，使用者已同意。
- Antigravity **IDE** 是否也讀 `.agents/plugins/` 還沒驗證，init 的輸出會標註這一點。

## 7. 執行結果輸出

init 和 uninit 結束時，印出一份清單：每個檔案標示 created、updated、unchanged 或 removed，再列出需要使用者手動處理的事：
- `llm-bridge` 不在 PATH 上時，提醒執行 `cargo install --path <repo>`。
- Codex 要在 Codex 裡把這個專案設為 trusted，`.codex/config.toml` 才會生效。
- Claude Code 第一次開啟專案時，可能會詢問是否啟用 `.mcp.json` 裡的 server。
- 沒偵測到 verify 指令時，提醒到 `.llm-bridge.toml` 補上。
- Antigravity IDE 未驗證。

## 8. 失敗處理

- 動手前，先把所有要改的檔案讀進來並解析。任何一個解析失敗（例如既有的 `.mcp.json` 不是合法 JSON），就整個中止、一個檔案都不寫，並說明是哪個檔案的哪個問題。
- 寫入時採用「先寫暫存檔再 rename」的方式。

## 9. uninit

- `.mcp.json`：刪除 `mcpServers.llm-bridge`。如果 `mcpServers` 因此變空、而且檔案裡沒有其他 key，就刪掉整個檔案。
- `.claude/settings.local.json`：移除上面加的兩個項目。檔案因此變成空物件就刪除。
- `.codex/config.toml`：刪除 `[mcp_servers.llm-bridge]`。檔案因此變空就刪除。
- `.agents/plugins/llm-bridge/`：整個資料夾刪除。
- `CLAUDE.md` / `AGENTS.md`：移除標記段落，連同 init 時在前面多加的那一個空行。檔案因此變空就刪除。
- `.llm-bridge.toml`：刪除。
- 空掉的 `.codex/`、`.claude/`、`.agents/plugins/`、`.agents/` 資料夾一併刪除。只要裡面還有別的檔案，就保留。

## 10. 測試重點（給實作者）

- 對空專案執行 init，產生所有檔案，內容正確。
- 既有的 `.mcp.json`、`config.toml`、`CLAUDE.md` 已有其他內容時，那些內容完全保留，包括 TOML 註解。
- init 跑兩次，結果和跑一次相同；第二次每個檔案都顯示 unchanged。
- init 之後 uninit，專案回到 init 前的狀態，用逐 byte 比對確認。
- 既有的 `.mcp.json` 損壞時，什麼都不寫，並回報錯誤。
- `--target codex` 只動 Codex 相關檔案，加上 `AGENTS.md` 和 `.llm-bridge.toml`。
- 使用 CRLF 的 `CLAUDE.md`，插入段落後仍然是 CRLF。

## 11. 交給實作者決定

- CLI 參數解析：用 `clap`，或自己寫一個小 parser。
- 說明段落的最終措辭。
- 模組怎麼切分。
