# Local LLM MCP Server — 設計文件

日期：2026-11-30
狀態：已實作（PR #1，2026-12-01）

## 1. 目的與動機

把地端模型（目前是 Strata 上的 Qwen）包成一個 MCP Server，讓雲端 coding agent（Claude Code，之後可能是 Codex、Antigravity）把「寫 code」這段工作委派給地端模型。

**為什麼：省雲端額度。** 雲端 agent 負責判斷與規劃，地端模型負責讀檔、改檔、自我修正這些吃 token 的苦工。雲端只看到精簡的結果摘要。

分工一句話：**Cloud agent drives, Qwen writes the code and applies it locally, cloud agent reviews a compact summary.**

## 2. 目標 / 非目標 / 反目標

**目標**
- 雲端 agent 用一句任務描述就能委派，不必先讀檔、也不必把 code 貼過去。
- 地端模型自己找 context、自己改檔、自己跑驗證並修錯，修好（或放棄）才回報。
- 回傳給雲端的內容精簡：改了哪些檔、diffstat、驗證結果、一段短說明。
- 任何支援 stdio MCP 的 client 都能接（Claude Code、Codex、Antigravity），換 client 不改 server。
- 有 codegraph 的專案用 codegraph 取 context，沒有就退回 grep + read_file。

**非目標（v1 不做）**
- 不做通用的聊天代理或多模型路由（但 endpoint/model 可設定，任何 OpenAI 相容服務都能接）。
- 不讓地端模型執行任意指令。
- 不自動 git commit。
- 不做 UI。
- 不自動對專案執行 `codegraph init`。

**反目標（就算能動也算失敗）**
- 雲端 agent 監督、修正 Qwen 花的 token 比自己寫還多。
- 地端模型改到專案根目錄以外的檔案。
- 任務時間超過 client 的 tool timeout，導致 client 報錯、狀態不明。
- server 的 stdout 被 log 汙染，弄壞 MCP stdio 協定。

## 3. 現況與限制（實測）

**Strata（地端模型）**
- Endpoint：`http://127.0.0.1:47831/v1`，OpenAI 相容。Model id：`iq3_s`（Qwen3.8-Flash-Next IQ3_S），context 256K。
- 生成約 63–68 tok/s；冷的 prompt 處理約 1,800–2,300 tok/s（16.6K token 花 9.3 秒；短 prompt 量到的 230 tok/s 是固定開銷造成的）。
- **有 prefix cache（實測）**：同一段 16.6K token 前綴加一輪新對話，`cache_n=16645`，只重算 27 個 token，0.28 秒。→ **harness 的對話歷史必須只追加、不改寫前面的訊息**，才能每輪只付新增部分的成本。不做歷史摘要或修剪（v1）；靠單一工具結果上限與總輪數上限控制總長度。
- 回應帶 `reasoning_content`（思考過程）。不要回傳給雲端，也不要放回後續對話歷史（浪費地端 context）。
- **支援 OpenAI tool calling**，且會平行呼叫多個工具（實測一次呼叫 `read_file` 兩個檔案）。
- IQ3_S 量化重，品質有風險 → 工具集要小、要有輪數上限、要有本機驗證。

**codegraph（`@colbymchenry/codegraph` 1.6.6）**
- 安裝位置：`%LOCALAPPDATA%\codegraph\current\bin\codegraph(.cmd)`，不在 PATH。
- 每個專案各自 `codegraph init`，索引在 `<專案>/.codegraph/codegraph.db`。
- MCP 啟動：`codegraph serve --mcp --path <專案>`（stdio）。可加 `--no-watch`。
- 實測握手、呼叫成功。**`tools/list` 只列出 `codegraph_explore`**，但 `codegraph_node`、`codegraph_callers`、`codegraph_callees`、`codegraph_impact`、`codegraph_search` 都能直接呼叫（參數名為 `symbol`）。→ server 需自己寫死這些工具的 schema。
- 搜尋是**字面比對**，不是語意（`sum of numbers` 查無結果，`add` / `total` 才查得到）。→ 給 Qwen 的提示要說明用程式碼裡的實際名稱查詢。
- Qwen 改檔後索引會過時：使用 watch 模式（預設）讓它自動更新。

**環境**
- **支援 Windows 與 Linux**（使用者兩邊都會開發，Linux 上一樣接 Strata）。Windows 11 為主力平台，三個 client 都已安裝在本機。
- 跨平台要點：
  - 設定、log、任務狀態路徑用 `directories` crate 取平台慣例位置（Windows：`%APPDATA%` / `%LOCALAPPDATA%`；Linux：`~/.config` / `~/.local/share`，遵守 XDG）。
  - verify 指令：Windows 用 `cmd /C`，Linux 用 `sh -c` 執行。
  - codegraph 預設位置：Windows `%LOCALAPPDATA%\codegraph\current\bin\codegraph.cmd`；Linux 先找 PATH 上的 `codegraph`，再找 `~/.local/share/codegraph/current/bin/codegraph`（實作時確認 Linux 安裝位置）；都找不到就停用 codegraph。
  - 路徑檢查：canonicalize 後比較；Windows 不分大小寫、要處理 `\\?\` 前綴；換行保留檔案原本的 CRLF / LF。
  - Strata 的 `base_url` 可設定，Linux 機器可連本機或區網 / Tailscale 上的 Strata。
  - CI（GitHub Actions）在 `windows-latest` 與 `ubuntu-latest` 都跑 build + test。
- **本機尚未安裝 Rust**：需要 rustup + MSVC Build Tools。
- 使用者所有專案都用 git。

## 4. 考慮過的做法

| 做法 | 說明 | 取捨 |
|---|---|---|
| 1. 純塞 context | 雲端指定檔案，server 讀檔塞進 prompt，Qwen 一次輸出修改 | 最穩；但雲端得先知道要改哪些檔，省得少 |
| 2. 完整 agent | Qwen 有讀、寫、搜尋、執行指令全套工具 | 最省；但 IQ3_S 容易跑偏，任意執行指令有安全疑慮 |
| **3. 混合（採用）** | Qwen 有唯讀探索工具 + 受限的 search/replace 編輯；驗證指令由 server 固定執行；有輪數上限 | 保留大部分省額度效果，又壓住量化模型的風險 |

**使用者選擇：做法 3。** 修改**直接寫入**檔案（不經雲端確認），出錯靠 git / revert 還原。

**語言：Rust**（使用者指定）。官方 SDK `rmcp` 同時支援 server 與 client，可以一邊對雲端當 server，一邊對 codegraph 當 client。

## 5. 架構

```
Cloud agent (Claude Code / Codex / Antigravity)
   │  MCP over stdio
   ▼
[llm-bridge  (Rust 單一執行檔)]
   ├─ MCP server 層：提供 delegate_task / await_task / revert_task / bridge_status
   ├─ Task runner：每個任務一個 harness 迴圈（背景 tokio task）
   │     ├─ Qwen ⇄ OpenAI chat completions（reqwest，含 tool calling）
   │     ├─ 內部工具：read_file / list_dir / grep / edit_file / create_file / finish
   │     │             + codegraph_*（專案有 .codegraph/ 時）
   │     └─ 驗證：finish 後執行 verify 指令，失敗則把錯誤餵回 Qwen
   └─ codegraph client：依專案根目錄啟動並快取 `codegraph serve --mcp` 子程序
```

工作名稱 `llm-bridge`，可再改。

## 6. 對雲端提供的 MCP 工具

### `delegate_task`
參數：
- `project_root`（必填）：專案絕對路徑，必須是 git repo。
- `task`（必填）：任務描述，自然語言。
- `files`（選填）：建議先看的檔案或符號。
- `verify`（選填）：驗證指令，覆蓋專案設定。
- `wait_secs`（選填，預設 45）：最多等多久再回傳。

行為：建立任務、背景執行。在 `wait_secs` 內完成就直接回傳結果；否則回傳 `{task_id, status: "running"}`，由 `await_task` 繼續等。
→ 原因：Codex 的 MCP tool timeout 預設約 60 秒，地端任務常需數分鐘。

### `await_task`
參數：`task_id`、`wait_secs`（預設 45）。長輪詢，完成即回傳結果。

### `revert_task`
參數：`task_id`、`force`（選填，預設 false）。把該任務動過的檔案還原到任務開始前的內容（server 在第一次改檔前快照原內容；新建的檔案刪除）。不依賴 git 狀態，工作區有未 commit 的修改時也安全。

- 快照與任務狀態**寫到磁碟**（`%LOCALAPPDATA%\llm-bridge\tasks\<task_id>\`），client 重啟後仍可 revert / 查詢結果。
- 衝突處理：任務結束時記錄每個被改檔案的 hash。revert 時若檔案已被別人改過（hash 不同），預設**不還原該檔**並在結果中列出；`force=true` 才覆蓋。

### `cancel_task`
參數：`task_id`。中止執行中的任務，已做的修改保留（可再 `revert_task`）。

### `bridge_status`
回報 Strata 是否可連線、model id、目前執行中的任務。

### 回傳結果格式（精簡為原則）
```
status: success | verify_failed | gave_up | error
changed: src/foo.rs (+12 -3), src/bar.rs (+1 -1)
verify: `cargo check` passed            （失敗時附最後 ~30 行輸出）
rounds: 14 tool calls, 2 verify attempts, 3m12s, local tokens in/out
note: Qwen 的 2–4 句說明（做了什麼、有無疑慮）
diff: 只在總 diff ≤ 40 行時附上；否則雲端自己用 git diff 看需要的部分
```

### Server instructions
在 MCP `initialize` 回應的 `instructions` 欄位中，簡短告訴雲端 agent：何時適合委派（明確、局部的實作任務）、怎麼寫任務描述、拿到結果後用 `git diff` 抽查即可，不要整份重讀。

## 7. 地端 harness（Qwen 端）

**工具**（全部限制在 `project_root` 內，路徑 canonicalize 後檢查，拒絕跳出根目錄與 `.git/`）：
- `read_file(path, start_line?, end_line?)`：帶行號；單次最多約 400 行。
- `list_dir(path)`：遵守 `.gitignore`。
- `grep(pattern, path?, glob?)`：遵守 `.gitignore`，結果數量有上限。
- `codegraph_node / callers / callees / impact / search / explore`：專案有 `.codegraph/` 時才提供，原樣轉發給 codegraph。
- `edit_file(path, old_text, new_text)`：`old_text` 必須在檔案中恰好出現一次，否則回錯誤讓 Qwen 重試。
- `create_file(path, content)`：檔案已存在則拒絕。
- `finish(summary)`：宣告完成，觸發驗證。

**迴圈**
1. System prompt：角色、工具使用規則（codegraph 用實際名稱查、先查再改、改動最小化）、任務描述、`files` 提示。
2. 重複：呼叫模型 → 執行 tool calls → 把結果放回對話。歷史中丟棄 `reasoning_content`。
3. Qwen 呼叫 `finish` → 執行 verify：
   - 通過 → `success`。
   - 失敗 → 把截斷的錯誤輸出餵回，繼續迴圈；超過驗證次數上限 → `verify_failed`（修改保留在檔案中，雲端可決定修或 revert）。
4. 超過工具輪數上限或總時間上限 → `gave_up`。
5. 沒設 verify 指令 → 跳過驗證，結果標示「未驗證」。
6. **任何結局（`verify_failed` / `gave_up` / `error` / 取消）都保留已做的修改**，不自動回滾；結果中明列改了哪些檔，由雲端決定修、收或 `revert_task`。
7. 歷史只追加（配合 prefix cache）；`reasoning_content` 不放回歷史（Qwen 的 chat template 本來就會丟掉舊回合的思考，只影響最後一輪的快取，成本很小）。

**預設上限**（可設定）：工具呼叫 40 輪、驗證 3 次、總時間 30 分鐘（多任務排隊時需寬鬆；真正防失控的是輪數上限）、單一工具結果約 8K token。

**並行與排隊**（使用者會同時開多個 client）：
- 每個 client session 各自啟動一個 llm-bridge 程序（stdio MCP 的天性）。**不做常駐 daemon、不做跨程序鎖。**
- 排隊交給 Strata：它一次只處理一個請求，其他請求排隊。多個任務的請求會交錯處理，各自變慢但都會前進。使用者接受「卡住就等」。
- 實測交錯不會洗掉彼此快取：A → B → A 順序下，A 第二輪仍命中 13,832 token 快取（0.23 秒）。Strata 能保留幾份快取未知；log 記錄每輪 `cache_n` 以便觀察。
- 對 Strata 的單次 HTTP 請求逾時設 10 分鐘（包含排隊時間）。
- 同一個程序內，同一個 `project_root` 同時只跑一個任務（第二個排隊），避免兩個任務改同一批檔案。跨程序（不同 client 對同一專案）不防護，由使用者避免。
- client session 結束時，該程序內執行中的任務隨之中止；修改與快照已在磁碟上，之後可查詢與 revert。

**完整紀錄**：每個任務的完整對話與工具呼叫寫到 `%LOCALAPPDATA%\llm-bridge\logs\<task_id>.jsonl`，方便除錯與評估省下多少，不回傳給雲端。

## 8. 設定

全域設定（不存在就用預設值）：Windows `%APPDATA%\llm-bridge\config.toml`，Linux `~/.config/llm-bridge/config.toml`：
```toml
[llm]
base_url = "http://127.0.0.1:47831/v1"
model = "iq3_s"
api_key = ""            # Strata 不需要

[limits]
max_tool_rounds = 40
max_verify_attempts = 3
task_timeout_secs = 1800
request_timeout_secs = 600

[codegraph]
command = ""   # 留空 = 自動偵測（見 §3 跨平台要點）；設為 "off" = 停用
```
專案設定 `<project_root>/.llm-bridge.toml`（選填）：
```toml
verify = "cargo check && cargo test"
```
驗證指令來源優先順序：`delegate_task` 的 `verify` 參數 → 專案設定 → 無。

## 9. 技術選型

- Rust stable，`tokio`
- `rmcp`：MCP server（stdio）+ client（以子程序連 codegraph）
- `reqwest` + `serde`：自己定義 OpenAI chat completions 的型別（需處理 `reasoning_content`、`tool_calls`），不依賴 `async-openai`，避免非標準欄位相容問題
- `ignore` + `grep-regex`/`grep-searcher`：遵守 `.gitignore` 的搜尋
- `similar`：產生 diffstat / diff
- `tracing`：log 一律輸出到 stderr / 檔案，絕不寫 stdout
- `directories`：跨平台設定 / 資料路徑
- 發佈：`cargo build --release` 產出單一執行檔（Windows `llm-bridge.exe`、Linux `llm-bridge`）

## 10. Client 接法（範例，實作時提供完整檔案）

- Claude Code：`claude mcp add llm-bridge -- D:\...\llm-bridge.exe`
- Codex：`~/.codex/config.toml` 的 `[mcp_servers.llm-bridge]`，`tool_timeout_sec` 調高到 120
- Antigravity：`mcp_config.json` 加入 stdio server

## 11. 成功標準

- 三個 client 都能呼叫 `delegate_task` 並拿到結果。
- 在一個有 codegraph 的 Rust 專案上，委派一個中等任務（例如「替某函式加 retry 並補測試」），Qwen 能自行完成並通過 `cargo test`，雲端只需看摘要。
- 每個任務的 log 記錄地端 token 用量，可以評估省下多少雲端額度。

## 12. 交給實作者決定

- crate / 模組切分、錯誤型別設計。
- System prompt 的具體措辭（以實測 Qwen 表現調整）。
- 截斷長度、上限數值的微調。
- 測試策略（建議：harness 迴圈用假的 OpenAI server 做整合測試；檔案工具做單元測試，特別是路徑逃逸）。
- `edit_file` 比對失敗時是否做空白字元寬鬆比對。

## 13. 我（Claude）替使用者做的決定，請確認

- 不自動 `git commit`，提供 `revert_task` 還原。
- 長任務改用 `delegate_task` + `await_task` 輪詢，避開 client timeout。
- Qwen 不能自己下指令，只有 server 依設定執行 verify。
- 沒有 `.codegraph/` 的專案不自動 init，退回 grep。
- 小 diff（≤ 40 行）直接附在結果裡，大的不附。
- 工作名稱 `llm-bridge`。
- 新增 `cancel_task`；任務狀態與快照存磁碟，client 重啟後仍可 revert。
- revert 遇到被別人改過的檔案預設跳過並回報，`force` 才覆蓋。
- 任何結局都保留修改，不自動回滾。
