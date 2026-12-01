# llm-bridge 委派調校：速度、進度回報、免輪詢等待

日期：2026-12-01
狀態：已實作（PR #4，2026-12-01）
相關：`2026-11-30-local-llm-mcp-design.md`（本體）、`2026-11-30-project-init-design.md`（init）

## 1. 目的

在 `language_helper` 專案實際委派了 3 個任務（由 Antigravity 擔任雲端 agent），結果如下：

| 任務 | 結果 | tool calls | 耗時 | 輸出 tokens |
|---|---|---|---|---|
| 1. 寫一支 Python 腳本 | gave_up，verify 沒跑 | 40 | 4m35s | 15.4k |
| 2. Flutter models + repository | success | 20 | 1m31s | 4.1k |
| 3. Flutter 畫面 + 接線 | gave_up，verify 沒跑 | 40 | 12m13s | 40.6k |

雲端 agent 的回饋，加上逐輪 log 的分析，歸納出以下問題：

1. **慢在模型想太久，不是 context 太大。**
   - 單一輪的 context 最大只有 46k。回報裡的「863.6k in」是把每一輪送進去的量加總，而 prefix cache 每一輪都有命中。
   - 時間幾乎都花在生成：任務 3 的第 28 輪光是為了呼叫一次 read_file，就輸出了 13.6k tokens，大約 3.5 分鐘。
   - 根本原因是 llm-bridge 沒有送任何 thinking 參數，而 Strata 的預設等於 `high`。
2. **非串流請求超過 5 分鐘會被 Strata 切掉。**
   - 實測在第 5 分 4 秒收到 HTTP 502 `{"message":"fetch failed"}`，連續發生 3 次。
   - 改用串流之後，跑 7 分鐘以上都沒問題。
   - 現在只要某一輪想超過 5 分鐘，整個任務就會變成 error。
3. **雲端看不到進度。** `await_task` 只回 `status: running`，雲端無法判斷是快完成了，還是已經卡死。
4. **小任務沒辦法設比較小的上限。** 上限固定是 40 次 tool call、30 分鐘。
5. **撞到上限時什麼都不驗證。**
   - 任務 1 在第 11 輪就寫完檔案，接下來 8 輪都在重複讀檔，最後撞到上限。
   - 結果回報 `verify not run`，雲端無從得知這份初版能不能用。
6. **回報的數字容易誤讀。**
   - `rounds: 40 tool calls` 會被讀成 40 輪。
   - 累計的 input tokens 會被讀成 context 很大。
7. **對已經結束的任務呼叫 `cancel_task`，仍然回「cancel requested」。** 雲端會誤以為取消成功。
8. **verify 拿到的 PATH 可能是舊的。**
   - verify 的環境變數沿用 client 啟動時的值，在 Windows 上 PATH 可能是舊的。
   - 現在的變通做法是把 `set PATH=...&&` 寫進 verify 字串。
9. **輪詢很花雲端額度。**
   - `wait_secs` 上限是 50 秒，10 分鐘的任務就要輪詢 12 次。
   - 每一次都要把整段對話重新讀一遍。

## 2. 目標 / 非目標 / 反目標

**目標**
- 有思考難度的任務，單次耗時降到原本的 1/5 以下，程式品質不能下降（實測數據見 §13）。
- 任何一輪生成都不會因為超過 5 分鐘而失敗。
- 雲端隨時查得到任務進行到哪裡。
- 等待委派結果時不需要輪詢，或是輪詢次數降到每 5 分鐘最多 1 次。
- 撞到上限的任務，只要有改檔，就一定附上 verify 結果。

**非目標**
- 不壓縮或改寫已經送出的歷史訊息。這樣做會讓 prefix cache 失效（見 §3）。
- 不依變更路徑自動挑選 verify 指令。雲端每個任務本來就可以傳 `verify`。
- 不讀 Windows registry 來刷新 PATH，改用明確的 `[env]` 設定。
- 不提高 MCP `await_task` 的等待上限（維持 50 秒）。三個 client 都有更好的等待方式。
- 不支援跨 process 取消：某個 client 的 llm-bridge 跑起來的任務，只能從同一個 client 取消。

**反目標**
- 為了加快速度而讓 verify 通過率下降。所以不可以把預設設成 `none` 或很小的 thinking budget。
- 進度回報讓 Strata 變慢，或是每個 token 都寫一次磁碟。
- 改壞既有行為：舊的 config、舊的 state.json、舊的 `.llm-bridge.toml` 都要能照常使用。

## 3. 考慮過的做法

| 問題 | 採用 | 不採用與原因 |
|---|---|---|
| 生成慢 | 送 `reasoning_effort`，預設 `medium` | 壓縮舊的 tool output：每一輪都要重算整個 context，反而更慢，而且 context 本來就不大。`none` 或 `thinking_budget: 1024`：實測 6 次錯 2 次 |
| 5 分鐘 502 | 改用串流 | 只把 timeout 調大：問題出在 Strata 的代理，不在我們這邊 |
| 輪詢成本 | `llm-bridge wait` CLI 搭配各 client 的背景等待機制 | 提高 `await_task` 上限：會撞到各 client 的 tool timeout，而且還是要輪詢 |
| `wait` 怎麼得知任務狀態 | 讀磁碟上的 state.json，加上 heartbeat | 透過 IPC 問 MCP server：server 走 stdio，沒有其他對外的通道；另開 socket 太複雜 |
| 舊 PATH | `.llm-bridge.toml` 的 `[env]` | 讀 registry：只適用 Windows，而且行為不透明 |

## 4. thinking 控制

- `config.toml` 的 `[llm]` 新增 `reasoning_effort`：
  - 預設 `"medium"`。
  - 有值時，原樣放進每個 chat 請求的頂層 `reasoning_effort` 欄位。
  - 空字串表示不送這個欄位，給不支援它的相容 server 用。
- `delegate_task` 新增選填參數 `reasoning`：
  - 只接受 `none` / `low` / `medium` / `high` 四個值，只對這一個任務生效。
  - 工具說明要寫清楚：
    - 規格寫死的小任務用 `low`。
    - 預設是 `medium`。
    - 演算法或邏輯很繞的任務才用 `high`。
    - `none` 實測會讓錯誤變多，不建議使用。
- 回報裡要寫出這個任務用了哪個等級（見 §9）。

## 5. 串流請求

- chat 請求加上 `"stream": true` 和 `"stream_options": {"include_usage": true}`。
- 依照 Strata 實測到的 SSE 格式（標準 OpenAI 格式）組回完整訊息：
  - `delta.content` 依序串接。
  - `delta.tool_calls[]` 依 `index` 分組：
    - `id` 和 `function.name` 取自第一個片段。
    - `function.arguments` 依序串接。
    - 同一則訊息可能有多個平行的 tool call。
  - `delta.reasoning_content` 只計數、不保存。歷史訊息照舊不帶 reasoning。
  - `finish_reason` 跟 `timings` 在同一個 chunk，從 `timings.cache_n` 讀 cache 命中數。
  - 最後一個 chunk 是 `choices: []` 加上 `usage`：
    - 讀 `prompt_tokens`、`completion_tokens`。
    - 有 `completion_tokens_details.reasoning_tokens` 的話也一起讀。
  - 收到 `data: [DONE]` 表示結束。
- 如果 response 的 Content-Type 是 `application/json`（代表 server 忽略了 stream 參數），改走原本的非串流解析。
- **timeout 改成「閒置 timeout」。**
  - chat 請求不再設整體 timeout，改成連續 `request_timeout_secs` 秒沒有收到任何資料才算 timeout。
  - 預設值維持 600。
  - connect timeout 維持 10 秒。
  - 整個任務的時間上限，仍由 task timeout 負責。
- 串流途中斷線時，依原因分類成 `Unreachable`、`Timeout` 或 `BadResponse`。原本的錯誤訊息照樣有用。
- 串流途中要把產出的量回報給進度（§6）：
  - 收到 reasoning delta，階段標成「思考中」。
  - 收到 content 或 tool_calls delta，階段標成「輸出中」。
  - 每個 delta 計為大約 1 個 token。
- **要實測確認的事：** Strata 正在處理別的 client 的請求時，新的串流請求會不會馬上收到 header。如果不會，閒置 timeout 600 秒是否夠用？要記錄實測結果。

## 6. 進度回報

**內容**
- 階段，下列其中一種：
  - `queued`：同專案已有任務在跑。
  - `model thinking`
  - `model writing`
  - `running tool <name> <path>`
  - `running verify`
- 模型輪數。
- tool calls 已用量／上限。
- verify 次數／上限。
- 已經過時間／時間上限。
- 目前 context 大小：上一輪的 `prompt_tokens`。
- 這一輪已輸出的 token 數。
- 最後一個工具：名稱加上路徑參數（如果有的話）。

**存放方式**
- 放在記憶體裡，用現有的 watch channel 發布，不用每個 token 都寫一次磁碟。
- heartbeat（§11）每次寫 state.json 時，順便把當下的進度也寫進去。

**`await_task` 和 `delegate_task` 回 running 時的文字**
```
task: 01a2...
status: running
now: model thinking (2.1k tokens this turn)
progress: turn 18, tool calls 23/40, verify 1/3, 6m12s of 30m
context: 46.3k tokens
last tool: edit_file mobile/lib/awl/awl_word_bank_view.dart
To wait without polling, run `llm-bridge wait 01a2...` as a background command (see the llm-bridge section in AGENTS.md / CLAUDE.md), or call await_task again.
```

**`bridge_status`**
- 每個進行中的任務一行：id、狀態、`now`、tool calls 用量、已經過時間、任務敘述的前 60 字。

## 7. 單一任務上限

- `delegate_task` 新增兩個選填參數：
  - `max_tool_calls`：限制在 1 到 config 上限之間。
  - `timeout_secs`：限制在 60 到 config 的 `task_timeout_secs` 之間。
- 數值超出範圍時直接夾到邊界，不回錯誤。
- config 的 `max_tool_rounds` 改名為 `max_tool_calls`，用 serde alias 讓舊名稱繼續有效。這個欄位計算的本來就是 tool call 次數，不是輪數。

## 8. 接近上限與撞到上限

**接近上限時提醒一次**
- 觸發條件，先到者為準，整個任務只提醒一次：
  - 剩餘 tool calls ≤ max(3, 上限/8)。上限 40 時是 5 次。
  - 已用時間 ≥ 80% 的時間上限。
- 做法：在該輪的 tool 結果之後，附加一則 user 訊息。
- 訊息內容寫明還剩多少，例如：
  > Only 5 tool calls left (or about 6 minutes). Stop exploring: make the remaining edits now and call finish.
- 因為是加在對話尾端，不會破壞 prefix cache。

**因為 tool call 用完而停止時**
- 條件：至少有一個檔案有實際變更，而且有設定 verify。
- 做法：照樣跑一次 verify。
  - 這次計入 verify 次數。
  - 可用時間是任務剩餘時間，最少 60 秒。
  - 可以被取消。
- 狀態維持 `gave_up`，但 verify 那一行要寫出結果，並註明是在撞到上限之後才跑的。

**因為時間到而停止時**
- 不跑 verify，因為已經超過時限。
- verify 那一行寫 `not run (task time limit reached)`。

## 9. 回報格式

取代原本的 `rounds:` 那一行：

```
task: 01a2...
status: gave_up
changed: mobile/lib/a.dart (+403 -0), mobile/lib/b.dart (+80 -4)
verify: `cd mobile && flutter test` passed (run after the tool-call limit)
work: 30 model turns, 40/40 tool calls, 1/3 verify attempts, 12m13s
local model: reasoning medium, peak context 46.3k tokens, output 40.6k tokens (reasoning 31.2k)
note: ...
```

- `peak context` 是各輪 `prompt_tokens` 的最大值。
- `reasoning` 的數字取自 usage 的 `reasoning_tokens`。server 沒提供時，連同括號一起省略。
- 不再列出累計的 input tokens。

## 10. cancel_task

- **任務已經結束：** 回傳實際狀態，例如：
  ```
  task: 01a2...
  status: gave_up
  note: already finished; nothing to cancel
  ```
  用一般結果回傳，不標成錯誤。
- **任務還在 queued 或 running：** 送出取消，然後最多等 10 秒讓任務收尾。
  - 收尾完成：回傳最終報告，狀態是 `cancelled`。
  - 10 秒內沒收尾：回傳 `cancel requested; still stopping`。
- **任務是另一個 process 的 llm-bridge 跑起來的**（例如 Codex 啟動的任務，在 Claude Code 那邊取消），從磁碟讀狀態來判斷：
  - 已經結束：同第一種情況。
  - 仍在進行（heartbeat 還新鮮）：回錯誤，說明這個任務屬於另一個 llm-bridge session，要從那個 client 取消。
  - 已經沒有在跑：標成 `interrupted`，做法同 §11。

## 11. heartbeat，以及修正跨 process 的 interrupted 誤判

- `TaskState` 新增兩個欄位，都要加 `serde(default)`，讀舊的 state.json 才不會失敗：
  - `heartbeat_at`：unix 秒數。
  - `progress`：選填。
- 寫入時機：
  - 擁有該任務的 server，在任務 queued 或 running 期間，每 15 秒寫一次 state.json，內容含 heartbeat 和當下的進度。
  - 每次狀態改變時也寫一次（現有行為）。
- **寫入順序不能錯亂。**
  - heartbeat 和狀態變更都會寫 state.json，必須保證任務結束的狀態寫入之後，不會被比它舊的 running 狀態蓋掉。
  - 做法例如：所有寫入都由同一個寫入者依序執行；或是 heartbeat 寫入前先確認任務還沒結束，並且跟狀態變更共用同一把鎖。
  - 寫入失敗只記 log，下一次照樣再寫。
- 判定方式：
  - 未結束的任務，heartbeat 超過 60 秒沒有更新，就視為該 process 已經不在了。
  - 沒有 `heartbeat_at` 的舊檔案，同樣視為過期。
- **修正既有的 bug：**
  - 現在 `load_foreign` 只要記憶體裡沒有這個任務，就一律標成 interrupted 並寫回磁碟。
  - 所以同時開著兩個 client 時，A 的 server 會把 B 的 server 正在跑的任務誤標成 interrupted。
  - 改成只在 heartbeat 過期時才標記。
  - heartbeat 還新鮮的外部任務，`await_task` 改成輪詢磁碟，直到任務結束或 `wait_secs` 到期，用法跟 `wait` CLI 一樣。

## 12. `llm-bridge wait <task_id>`

**用途與用法**
- 新的子指令，讓雲端 agent 以背景指令的方式等待，不必輪詢。
- 參數：`llm-bridge wait <task_id> [--timeout-secs N]`。不給 `--timeout-secs` 就一直等到任務結束。

**行為**
- 每 2 秒讀一次 `data_dir/tasks/<id>/state.json`。等待期間 stdout 完全不輸出，以免 client 把中間的輸出當成已經有結果。
- 讀取或解析失敗時（例如剛好碰上寫入），下一次再讀，不要直接結束。
- 任務結束時：在 stdout 印出最終報告（跟 `await_task` 回傳的內容相同），exit 0。不論任務成功或失敗都是 0，因為任務結果寫在報告文字裡。
- heartbeat 過期時：依 §11 標成 interrupted，印出 interrupted 報告，exit 0。
- 找不到這個 task id：stderr 印出錯誤，exit 2。
- 等到 `--timeout-secs` 時任務還沒結束：stdout 印出 running 文字（含進度），exit 3。
- 終端機提示（main.rs 的 TTY 判斷）只套用在不帶子指令執行的情況，不影響 `wait`。

**資料目錄**
- 用 `config::data_dir()` 決定。
- README 要提醒：如果 `LLM_BRIDGE_DATA_DIR` 只設在 MCP client 的 env 裡，`wait` 會看不到。

**各 client 怎麼用**（寫進 guidance 和 README，依據是 §13 的實測）

| Client | 做法 | 輪詢次數 |
|---|---|---|
| Claude Code | 用 Bash 工具並設 `run_in_background: true`，指令結束時會收到通知 | 0 |
| Antigravity CLI | 用 `run_command` 並設 `WaitMsBeforeAsync: 500`，然後結束這一輪，指令結束時會被自動叫醒 | 0 |
| Codex CLI | 先用 `exec_command` 啟動，再用 `write_stdin`（chars 留空、`yield_time_ms: 300000`）等待。指令一結束就會返回，沒結束就重複這個呼叫 | 每 5 分鐘最多 1 次 |
| 其他 client | `await_task` | 每 50 秒 1 次 |

**init 的配套**
- **guidance**（`src/init/markdown.rs`）：
  - 把「`status: running` 就呼叫 `await_task`」那一條，換成上表的分 client 說明。
  - 另外加一條：依任務大小設定 `reasoning` 和 `max_tool_calls`。
  - 既有專案重跑 `llm-bridge init`，就會用 upsert 換成新內容。
- **Claude Code 權限**：
  - init 在 `.claude/settings.local.json` 的 `permissions.allow` 加上 `Bash(llm-bridge wait:*)`。
  - uninit 時移除。
- **Codex 和 Antigravity**：
  - 實作時要實測兩件事：sandbox 能不能讀到 data dir；執行 `llm-bridge wait` 會不會跳出核准提示。
  - 結果寫進 README。
  - 如果有專案層級的設定可以免除核准，就一併由 init 寫入；沒有的話，在 README 說明。
- **MCP server 的 instructions**（`server.rs` 的 `tool_handler`）：同步提到 `wait` 和 `reasoning`。

## 13. 實測依據（2026-12-01，Strata iq3_s）

**thinking 等級對品質與速度的影響**
- 題目有兩道：
  - cron 解析器，用暴力法做參考解，250 個測試案例。
  - 算式求值器，用 Python `eval` 做參考解，392 個隨機案例。
- 每種設定各跑 3 次。
- 評分程式經過驗證：故意寫錯的版本都有被扣分。

| 設定 | 全對 | 平均輸出 tokens | 平均耗時 |
|---|---|---|---|
| 預設（等同 high） | 6/6 | ~25,000 | ~430s |
| medium | 6/6 | 3,700–5,500 | 50–76s |
| low | 6/6 | 3,100–4,400 | 40–60s |
| thinking_budget 1024 | 4/6 | ~2,000 | ~30s |
| none | 4/6 | 1,200–2,400 | 16–33s |

**Strata 認得的參數**
- 有效：`reasoning_effort`（none/low/medium/high）、`thinking_budget`、`chat_template_kwargs.enable_thinking`。
- 無效：`thinking: {type: disabled}`、`reasoning_budget`。

**5 分鐘上限**
- 非串流請求在 5m4s 時收到 502 `fetch failed`，連續 3 次。
- 改用串流後，跑 413–439s 的請求全部成功。

**背景等待**（client 版本：agy 1.5.20、codex-cli 0.169.0，各自實際跑一個 40 秒的背景指令）
- Antigravity：agent 先進入 idle，指令結束後自動被叫醒。
- Codex：`write_stdin` 的空白輪詢在指令結束當下就返回，沒有等滿設定的 300 秒。

## 14. 相容性

- **既有的 config.toml**：沒有 `reasoning_effort` 時，套用預設值 `medium`。這是行為改變，要寫進 README 和 release 說明。
- **既有的 state.json**：缺少新欄位也讀得進來；未結束的舊任務視為過期。
- **既有專案的 guidance 和權限**：要重跑 `llm-bridge init` 才會更新。README 要提醒這件事。
- **既有的 `.llm-bridge.toml`**：沒有 `[env]` 時，行為跟現在相同。
- **使用者自己加了 `[env]` 的 `.llm-bridge.toml`**：已經不算是 init 產生的檔案，所以 uninit 必須保留它。
  - 現有的 `bridge_toml_is_generated` 會比對全文，所以加了 `[env]` 的檔案本來就會被判定為非 init 產生，這點已經成立。
  - 補一個測試，防止日後改動時回歸。

## 15. `.llm-bridge.toml` 的 `[env]`

```toml
verify = "cd mobile && flutter test"

[env]
PATH = "C:\\Users\\me\\flutter\\bin;${PATH}"
```

- 只套用在 verify 子行程上，不影響 codegraph，也不影響 llm-bridge 本身。
- 值裡的 `${NAME}` 會換成 llm-bridge process 自己環境變數的值：
  - `NAME` 必須符合 `[A-Za-z_][A-Za-z0-9_]*`。
  - 沒有這個變數時換成空字串。
  - 不支援其他展開語法。
- Windows 上環境變數名稱不分大小寫，由 Rust 標準函式庫處理（`PATH` 和 `Path` 指的是同一個變數）。
- 雲端透過 `delegate_task` 傳入的 `verify` 指令，同樣套用專案的 `[env]`。

## 16. 測試重點（給實作者）

**單元測試**
- **SSE 解析**：
  - 純文字回覆。
  - 單一和平行的 tool_calls，arguments 分成多段送。
  - 有 reasoning delta。
  - `choices: []` 加上 usage 的最後一個 chunk。
  - 沒有 usage。
  - 中途斷線。
  - 回應是 JSON 的 fallback 情況。
- **閒置 timeout**：用 wiremock 模擬延遲送出資料，或使用最小的 TCP 測試 server。
- **請求內容**：`reasoning_effort` 依 config 和任務參數正確送出；空字串時不送。
- **上限夾值**：`max_tool_calls` 和 `timeout_secs` 會夾到合法範圍。
- **提醒訊息**：只出現一次，而且是附加在對話尾端，不改動既有訊息，確保 prefix cache 有效。
- **tool call 用完時的 verify**：有改檔時會跑，沒改檔時不跑；時間到停止時不跑。
- **回報格式**：新的 `work:` 和 `local model:` 兩行；沒有 reasoning_tokens 時要省略括號。
- **cancel**：已結束、進行中、外部 process 仍在跑、外部 process 已經不在，四種情況各一個測試。
- **heartbeat**：
  - 每 15 秒寫入一次。
  - 超過 60 秒判定過期。
  - 舊的 state.json 能讀進來。
  - `load_foreign` 不會把 heartbeat 還新鮮的任務標成 interrupted。
- **`wait` CLI**（放在 `tests/`，執行真的 binary）：
  - 任務結束時 exit 0 並印出報告。
  - heartbeat 過期時 exit 0 並印出 interrupted 報告。
  - 未知 id 時 exit 2。
  - `--timeout-secs` 到期時 exit 3。
  - 等待期間 stdout 沒有任何輸出。
- **`[env]`**：
  - `${PATH}` 會被展開。
  - 變數不存在時換成空字串。
  - 確實有傳進 verify 子行程。
- **init 和 uninit**：Claude Code 權限的新增與移除；guidance 的新內容；uninit 會保留帶有 `[env]` 的 `.llm-bridge.toml`。

**實機驗證**（PR 之前要做）
- 用 Strata 跑一個真實任務，確認以下 4 件事：
  - 串流正常。
  - 有送出 `reasoning_effort`。
  - 進度文字正確。
  - `wait` 會在任務結束時返回。
- Claude Code、Codex、Antigravity 三個 client 各用 §12 的方式，實際等待一次委派任務，並把結果寫進 README。

## 17. 交給實作者決定

- `ChatBackend` 怎麼把串流進度傳出去，例如用 callback、watch sender，或 `Arc` 包的 atomic 計數。
- 進度要怎麼從 harness 傳到 manager。
- heartbeat 要每個任務各開一個 ticker，還是全部共用一個。
- `${NAME}` 展開要自己寫還是用現成的 crate（傾向自己寫，二十行內就能完成）。
- SSE 解析要自己寫還是用 crate（傾向自己寫：只需要處理 `data:` 行，而且不會增加依賴）。
- 進度文字的細節排版，前提是 §6 列出的資訊都要有。
