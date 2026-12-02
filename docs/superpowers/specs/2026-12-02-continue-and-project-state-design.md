# llm-bridge 第二輪調校：接續任務、專案內狀態、讀檔防護

日期：2026-12-02
狀態：已實作（PR #5，2026-12-02）
相關：`2026-12-01-delegation-tuning-design.md`（上一輪，已實作）、`2026-11-30-local-llm-mcp-design.md`（本體）、`2026-11-30-project-init-design.md`（init）

## 1. 目的

上一輪（PR #4）合併後，在 `language_helper` 的 TS / Next 部分又委派了一批任務。雲端 agent 的回饋，加上實測，歸納出以下問題：

1. **撞到 tool call 上限，但 verify 其實通過了，仍然回報 `gave_up`。** 雲端看到 `gave_up` 很容易當成失敗，而不是去看 verify 的結果。
2. **任務停在一半，沒辦法接著做。** 目前只能開新任務，地端模型要重新讀一遍檔案、重新理解，已經做完的進度和 prefix cache 都用不上。
3. **reasoning 佔輸出的 68～71%，即使已經設成 `low`。** 實測（§10）發現：
   - 佔比高的主因是輪數多：一個任務的 reasoning 約 11k tokens，分散在約 20 輪，平均每輪只有 500 多 tokens。
   - `low` 偶爾會想到停不下來：同樣的題目，有一次單題輸出 24.8k tokens、花了 437 秒。
4. **大檔、生成檔會浪費輪數和 context。** 另外，Next 16 專案的 `web/AGENTS.md` 要求 agent 去讀 `node_modules/next/dist/docs/`，所以 `node_modules` 不能整個擋掉。
5. **回報的統計看不出地端 GPU 實際算了多少。** 上一輪拿掉了累計 input tokens（容易被誤讀成 context 大小），但也因此看不出 prefix cache 有沒有發揮作用。
6. **Antigravity 的 sandbox 看不到全域資料目錄**，所以 `llm-bridge wait` 要加 `BypassSandbox: true` 才能用。這是各 client 的 sandbox 旗標，不是 llm-bridge 能控制的，日後 client 一改就會壞。
7. **我們寫在 guidance 裡的 `max_tool_calls` 範例（15）對多檔案任務太小**，容易不必要地撞限。

## 2. 目標 / 非目標 / 反目標

**目標**
- 撞到 tool call 上限但 verify 通過的任務，回報 `success`，並明講「模型沒有自己呼叫 finish」。
- 停在一半的任務可以接著做，保留已改的檔案、對話歷史和 prefix cache。
- 把 thinking 失控的最壞情況擋掉，而且品質不下降。
- 地端模型不再把大檔整個讀下去。
- 回報看得出 prefix cache 的命中率與實際算的 prompt 量。
- `llm-bridge wait` 在各 client 的 sandbox 裡都能讀到任務狀態，不必靠 `BypassSandbox`。
- 一次委派多件任務時，一個 `llm-bridge wait` 就能等全部，雲端少被叫醒幾次。

**非目標**
- 不擋 `node_modules`。
- 不提供「清除舊任務」的功能。任務資料（現在搬到專案內）一直都是只增不減，這點不變。
- 不開放雲端自己設定 thinking 上限（見 §3）。
- 不支援在 `continue_task` 時換 reasoning 等級或換 verify 指令，沿用原任務的設定。
- 不做跨 process 的 cancel（維持上一輪的非目標）。

**反目標**
- 為了讓回報好看，把沒做完的任務標成 `success`。`success` 只用在 verify 真的通過的情況，而且要附說明。
- thinking 上限造成品質下降（§10 的數據是底線）。
- 專案內的狀態資料進到 git，或是被地端模型讀到、改到。
- 改壞既有行為：舊的 state.json、舊的 config、全域資料目錄裡的舊任務都要能照常使用。

## 3. 考慮過的做法

| 項目 | 採用 | 不採用與原因 |
|---|---|---|
| 撞限後 verify 通過 | 狀態用 `success`，附說明 | 新增狀態值（例如 `gave_up_verified`）：每個 client 的 guidance 都要學一個新值，而雲端真正在意的只有「能不能用」 |
| 接續任務 | `continue_task`，沿用同一個 task id，從磁碟上的對話歷史接著跑 | 開新任務並把上一份報告貼進去：丟掉地端模型的理解和 cache，而且 revert 會被切成兩段。不做：雲端每次都重新委派，成本就是現在這樣 |
| 對話歷史怎麼存 | 逐則附加到任務資料夾裡的 jsonl | 每輪整份重寫：40 輪下來大約寫 8 MB，沒必要 |
| thinking 失控 | config 預設每輪 `thinking_budget` 4096，只在 effort 是 `low` / `medium` 時才送 | 對每個任務開放給雲端設定：雲端可能只設上限、不降 effort，變成實測最差的組合（只設 2048、effort 維持 high，全對率只有 2/6）。固定用 1024：這次 n 太小，分不出 1024、2048、4096 的差別，選最寬鬆的 4096，因為它只需要擋住失控 |
| 狀態放哪裡 | 專案內的 `.llm-bridge/`，用自帶的 `.gitignore`（內容 `*`）排除；另外在全域資料目錄放一個「task id → 專案」的索引 | 維持全域目錄、要求 client 加 `BypassSandbox`：現況，依賴各 client 的旗標。另外複製一份到專案內給 `wait` 讀：兩個寫入者，heartbeat 要寫兩次，容易不一致 |
| 大檔 | `read_file` 對超過 256 KiB 的檔案，沒給行號範圍就拒絕，並叫模型改用 grep 或指定範圍 | 靜默只回前 400 行：模型以為就是整個檔案。直接擋 `node_modules`：Next 16 專案會讀它 |
| uninit 要不要刪專案內的 `.llm-bridge/` | 保留，並印出提示 | 一併刪除：裡面有 revert 要用的快照，使用者可能還要用 |

## 4. 撞限後 verify 通過回報 success（A）

- 條件：因為 tool call 用完而停止、至少有一個檔案實際變更、有設定 verify，且撞限後那一次 verify 通過。
- 結果：
  - 狀態 `success`。
  - `verify:` 那一行沿用上一輪的寫法：`passed (run after the tool-call limit)`。
  - `note:` 在原本的「stopped after N tool calls without finishing」後面接上：`verify passed, but the model never called finish, so the work may be incomplete; compare the diff with the task`。
- 其他情況不變：
  - 撞限但 verify 失敗，仍是 `gave_up`。
  - 沒有改檔、或沒設定 verify，仍是 `gave_up`。
  - 因時間到而停止，仍是 `gave_up`，不跑 verify。

## 5. `continue_task`（B）

### 5.1 對話歷史要存到磁碟

- 任務資料夾（§8）新增 `messages.jsonl`，一行一則訊息，只附加不改寫。
- **寫入時機要在「一致的點」**：每輪的 assistant 訊息和它所有 tool call 的結果都已經收齊之後，才把這一批寫進去。這樣檔案裡永遠不會出現「有 tool_call 但沒有結果」的歷史（OpenAI 格式不允許，Strata 會拒絕或行為不明）。
  - 在 tool 執行到一半被取消：這一輪不寫入，接續時會重做這一輪。
  - `finish` 被呼叫的那一輪：寫入時要補上 `finish` 的結果。verify 通過寫 `finished`；verify 失敗且次數用完時，寫失敗的回饋文字。
  - 撞限停止：最後一輪的結果已經都在，直接是一致的。
- 任務資料夾另存接續所需的輸入：task 文字、files、verify 指令、reasoning 等級、這次的 `max_tool_calls` 和 `timeout_secs`。接續時 `[env]` 重新從專案設定讀。
- system prompt 與 tool 清單照常重新產生。

### 5.2 工具介面

`continue_task` 參數：
- `task_id`（必填）。
- `instruction`（選填）：給地端模型的新指示。沒給就用預設的「Continue where you stopped. Finish the task, then call finish.」。
- `extra_tool_calls`（選填）：這一次接續可用的 tool calls。預設是上一次的 `max_tool_calls`，夾在 1 到 config 上限之間。
- `wait_secs`（選填），同 `delegate_task`。

行為：
- 可接續的任務：已結束，而且磁碟上有對話歷史。`success` 也可以接續（雲端看完 diff 想補一點東西，這樣最便宜）。
- 不可接續，回錯誤：
  - 還在 queued 或 running。
  - 沒有對話歷史（例如在排隊時就被取消）。錯誤訊息建議改用 `delegate_task`。
- **同一個 task id 回到 queued，然後 running**：
  - 一樣經過同專案的鎖，所以會跟其他任務排隊。
  - 狀態回到 queued、重新有 heartbeat。
  - 地端的對話是舊歷史加上一則新的 user 訊息（`instruction`）。既有的訊息一個位元組都不改，prefix cache 才有效。
  - 每次接續都是一次「run」：tool call 計數、verify 次數、時間、near-limit 提醒全部重新計算，各自套用這次的限額。
- 修改紀錄是**累計**的：第一次動檔案前的快照不變，所以 `revert_task` 還原的是整個任務（所有 run）改的檔案。接續前，`finalized` 要重新設成未完成，結束時再 finalize 一次。
- 任何 session 都可以接續一個已經結束的任務，不限於啟動它的那個。
- 回報多一行（只在第 2 次以後的 run 出現）：`run: 2 (continued; run 1 ended gave_up)`。`work:` 和 `local model:` 只算這一次 run。
- state.json 記錄 run 的次數。舊檔案沒有這個欄位時視為 1。

### 5.3 guidance

- `status: gave_up` 或 `verify_failed`，而且 diff 方向是對的：用 `continue_task`，不要整個重做。
- 小修小補（`success` 之後想再補一點）也用 `continue_task`。
- 改的方向就是錯的：`revert_task`，重新委派。

## 6. 讀檔防護（C）

- `read_file`：檔案超過 256 KiB，而且沒有給 `start_line` 或 `end_line` 時，不讀檔，回錯誤：
  `'<path>' is 1.2 MB (too large to read whole). Find what you need with grep, then read a range with start_line/end_line.`
  - 有給範圍時照常讀，仍然每次最多 400 行。
  - 閾值寫成常數。
- `grep`：每一個命中行超過 300 個字元時截斷，後面加 `…`。壓縮過的 JS、lockfile 一行就可能有幾十 KB。
- **不擋 `node_modules`**：維持現有行為，`list_dir` 和 `grep` 照 `.gitignore`，`read_file` 不看 `.gitignore`。

## 7. 統計（D）

`local model:` 那一行多一段：

```
local model: reasoning medium, peak context 46.3k tokens, output 40.6k tokens (reasoning 31.2k), prompt computed 61.2k tokens (cache hit 93%)
```

- `prompt computed`：各輪 prompt 裡沒有從 cache 取得的 tokens 加總。
- `cache hit`：各輪 cache 命中的 tokens 加總，除以各輪 `prompt_tokens` 加總。
- 只要有任何一輪沒有回報 cache 資訊（server 沒提供 `timings.cache_n`），這一整段省略，不要用不完整的數字。
- 這是這一次 run 的數字（見 §5.2）。

## 8. 任務狀態放進專案（E）

**位置**
- 任務資料夾改成 `<project_root>/.llm-bridge/tasks/<id>/`，裡面是原本的 `state.json`、`manifest.json`、`snapshots/`，加上 §5 的 `messages.jsonl` 和輸入檔。
- 建立 `.llm-bridge/` 時，若沒有 `.gitignore`，寫入一個內容為 `*` 的 `.gitignore`。這個檔案連同整個資料夾都會被 git 忽略，不需要改專案自己的 `.gitignore`。
- log 檔（`logs/<id>.jsonl`、`llm-bridge.log`）仍放全域資料目錄，不搬。

**用 task id 找任務**
- MCP 端：`await_task`、`cancel_task`、`revert_task`、`continue_task` 只拿到 task id，不知道專案在哪。建立任務時，在全域資料目錄寫一個索引（task id → 專案路徑）。查詢順序：
  1. 這個 process 自己記憶體裡的任務。
  2. 全域索引。
  3. 舊版的全域 `tasks/<id>/`（相容用，§13）。
- `llm-bridge wait <id>`：
  1. 從目前工作目錄往上找 `.llm-bridge/tasks/<id>/state.json`。這一步不需要全域資料目錄，所以 Antigravity 的 sandbox 內也能用（工作目錄就是專案）。
  2. 找不到再走全域索引和舊版位置。
  3. 還是找不到：exit 2，stderr 說明找過哪些位置。提示改成「請在專案目錄裡執行」，原本的 sandbox 提示保留成次要的一句。

**地端模型不能碰這個資料夾**
- Sandbox 拒絕專案根目錄底下的 `.llm-bridge`（讀、寫、建立都拒絕），錯誤訊息比照 `.git`。
- `list_dir` 和 `grep` 要明確略過它（自帶的 `.gitignore` 不會讓它自己從列表中消失）。

**已知風險**：heartbeat 每 15 秒改寫一次專案內的 state.json。有些開發伺服器或 watch 模式（`next dev`、`vite`、`jest --watch`）會監看整個專案資料夾，可能被觸發。寫入用「寫暫存檔再改名」，只會留下一個很小的 JSON，預期影響有限。實機驗證要在 `language_helper` 的 `next dev` 之下確認（§14）。

**init / uninit**
- init 不需要建立 `.llm-bridge/`，由 server 在第一個任務時建立。
- uninit **保留** `.llm-bridge/`，並在輸出加一則提示：這個資料夾放的是任務紀錄（含 `revert_task` 要用的快照），不再需要時請自行刪除。只有目錄存在時才印這則提示。
- init 寫給 Antigravity 的 guidance 拿掉 `BypassSandbox: true`，改成「在專案目錄裡執行」。Antigravity 的 `run_command` 預設的工作目錄是否為專案，要在實機驗證時確認（§14）；如果不是，guidance 要寫明 `cd` 到專案根目錄。

## 9. guidance 與工具說明（F）

- `max_tool_calls` 的建議：
  - 只改一個檔案：15。
  - 要動多個檔案，或需要先讀幾個檔案才能動手：30～40（預設就是 40）。
  - 同步修改：init 寫入的 guidance、`delegate_task` 參數的說明、MCP server 的 `instructions`。
- 新增 `continue_task` 的用法（§5.3）。
- 等待方式那一段，依 §8 的結果更新。

## 10. thinking 上限（G）

**實測依據**（2026-12-01，Strata `iq3_s`，同樣兩道自動評分題，每種設定跑 3 次，共 6 個樣本）

| 設定 | 全對 | 平均輸出 tokens |
|---|---|---|
| `low` | 6/6 | ~8,300（有一次 24.8k tokens、437 秒） |
| `low` + `thinking_budget` 1024 | 6/6 | ~1,800 |
| `low` + `thinking_budget` 2048 | 4/6 | ~2,800 |
| `low` + `thinking_budget` 4096 | 6/6 | ~3,600 |
| `medium` + `thinking_budget` 2048 | 5/6 | ~3,000 |
| 只設 `thinking_budget` 2048（等於 high 加上限） | 2/6 | ~3,100 |

- 上限一定要搭配 `low` 或 `medium`。只設上限會在 high 的思考中途被切斷，品質明顯下降。
- 1024、2048、4096 三者的差異在這個樣本數下是雜訊。
- 真實任務一輪的 reasoning 平均只有 500 多 tokens，4096 平常碰不到，只會擋住失控的情況。它不會讓你看到的 68～71% 明顯下降，那個比例要靠減少輪數（A、B、C）。

**設計**
- `config.toml` 的 `[llm]` 新增 `thinking_budget`：預設 `4096`，`0` 表示不送。
- 只有當這個任務最後使用的 reasoning 等級是 `low` 或 `medium` 時，才在請求的頂層送 `thinking_budget`。`high`、`none`，以及空字串（不送 effort）都不送上限。
- `delegate_task` 不開放這個參數。
- 回報不需要多列欄位。

## 11. `llm-bridge wait` 一次等多個任務（H）

雲端一次委派好幾件獨立任務時，每件各跑一個 `wait`，就會被叫醒好幾次，每次都要重讀整段 context。同專案的任務本來就是排隊一個一個跑，併行派工省不了執行時間，能省的只有雲端的回合數。

- 用法：`llm-bridge wait <id> [<id> ...] [--timeout-secs N]`。只給一個 id 時，行為跟現在完全一樣。
- 全部任務都結束才返回（不提供「任何一個結束就返回」，要的話就各自開 `wait`）。
- 輸出：依命令列給的順序，每個任務印一份報告，報告之間空一行。等待期間 stdout 完全不輸出（沿用上一輪）。
- exit code：
  - 0：全部都已結束（不論成功或失敗；interrupted 也算結束）。
  - 2：有任何 id 找不到。一開始就檢查，stderr 列出找不到的 id，不開始等待。
  - 3：`--timeout-secs` 到期時還有任務沒結束。stdout 仍印出每個任務目前的狀態，已結束的印報告，未結束的印 running 文字（含進度）。
- 每個 id 各自判斷 heartbeat 是否過期（各自一個 `StaleWatch`），各自依 §8 的順序找狀態檔。
- 同一個 id 重複給，只算一次。
- MCP 的 `await_task` 不改，仍然只接受一個 id。
- guidance 要補上：一次委派多件獨立任務後，用一個 `wait` 等全部。

## 12. 回報範例

```
task: 01a2...
status: success
changed: web/src/a.ts (+120 -3), web/src/b.ts (+40 -0)
verify: `cd web && npm test` passed (run after the tool-call limit)
run: 2 (continued; run 1 ended gave_up)
work: 14 model turns, 20/20 tool calls, 1/3 verify attempts, 3m02s
local model: reasoning medium, peak context 38.0k tokens, output 6.1k tokens (reasoning 3.8k), prompt computed 21.4k tokens (cache hit 94%)
note: stopped after 20 tool calls without finishing; verify passed, but the model never called finish, so the work may be incomplete; compare the diff with the task
```

## 13. 相容性

- **既有的全域 `tasks/<id>/`**：還是讀得到（`wait`、`await_task`、`revert_task` 都會找）。這些舊任務沒有 `messages.jsonl`，所以不能 `continue_task`。
- **既有的 state.json**：缺少 run 次數時視為 1。
- **既有 config**：沒有 `thinking_budget` 時採預設 4096。這是行為改變（只有 effort 是 low / medium 才生效），README 要寫明。
- **既有專案的 guidance 和權限**：要重跑 `llm-bridge init` 才會更新，README 沿用上一輪的提醒。
- **已經設定 `BypassSandbox` 的 Antigravity 使用者**：不受影響，只是不再需要。

## 14. 測試重點（給實作者）

**單元測試**
- **A**：撞限 + 有改檔 + verify 通過 → `success` 且 note 有那句話；verify 失敗、沒改檔、沒設 verify、時間到，仍是 `gave_up`。
- **B**：
  - 對話歷史只在一致的點寫入：模擬 tool 執行到一半被取消，檔案裡沒有只有 tool_call 的訊息。
  - `finish` 那一輪補上結果（verify 通過寫 `finished`，用完次數寫失敗回饋）。
  - `continue_task` 前後，既有訊息的內容完全不變（append-only）。
  - 不可接續的情況：running、queued、沒有對話歷史。
  - `success` 可以接續。
  - 接續後 `revert_task` 還原到第一次 run 之前。
  - 第 2 次 run 的 tool call 計數、verify 次數、時間從零開始。
  - 回報在第 2 次以後有 `run:` 那一行，第 1 次沒有。
  - 另一個 process 結束的任務，可以由這個 process 接續。
- **C**：超過閾值且沒給範圍 → 錯誤；給範圍 → 照讀；剛好等於閾值 → 照讀；grep 長命中行被截斷。
- **D**：全部輪都有 cache 資訊時的格式；缺任何一輪時整段省略。
- **E**：
  - 建立 `.llm-bridge/` 時有 `.gitignore`，而且 `git status` 看不到它。
  - 沙盒拒絕 `.llm-bridge`；`list_dir`、`grep` 不會列出裡面的東西。
  - 用 task id 查任務的順序：記憶體、全域索引、舊版全域位置。
  - `wait` 從子目錄往上找得到專案內的狀態；找不到時 exit 2，stderr 列出找過的位置。
  - uninit 保留 `.llm-bridge/`，有目錄時才印提示。
- **G**：`low`、`medium` 會送 `thinking_budget`；`high`、`none`、空字串不送；`thinking_budget = 0` 不送。
- **H**（`wait` CLI，放在 `tests/`，執行真的 binary）：
  - 兩個任務先後結束：全部結束才返回，exit 0，輸出順序依命令列順序。
  - 其中一個 id 不存在：exit 2，不開始等待。
  - 逾時：exit 3，已結束的印報告、未結束的印 running。
  - 重複的 id 只印一份。
  - 其中一個任務的 heartbeat 過期：該任務被標成 interrupted，其他任務照常等。
  - 只給一個 id：輸出與上一輪完全相同。

**實機驗證**（PR 之前要做）
- 用 Strata：
  - 委派一個 `max_tool_calls` 很小的任務讓它撞限，再用 `continue_task` 接續到成功。確認：同一個 task id、`revert_task` 還原整個任務、第二次 run 的 cache 命中率很高。
  - 確認請求裡有送 `thinking_budget`。
- Antigravity：不加 `BypassSandbox`，在專案目錄執行 `llm-bridge wait`，確認讀得到專案內的狀態；並確認 `run_command` 預設的工作目錄。
- `language_helper` 的 `web/`：
  - 在 `next dev` 執行中委派任務，確認 heartbeat 寫檔不會觸發重新編譯。
  - 對大檔試 `read_file`，確認被擋下來並改用 grep。
- 用 Antigravity 一次委派 2 件任務，只開一個 `wait <id1> <id2>`，確認全部結束時被叫醒一次。
- 結果寫進 README。

## 15. 交給實作者決定

- 全域索引的格式與位置（每個 task id 一個小檔，或一個合併的檔案）。
- `messages.jsonl` 與接續所需輸入的實際檔案格式。
- `ChatBackend` 的請求怎麼帶 `thinking_budget`。
- `TaskStore` 要改成「依 task id 找資料夾」還是「建立時就帶專案路徑」。
- 讀檔閾值與 grep 截斷長度（暫定 256 KiB 與 300 字元），實作時可依測試調整。
- `.llm-bridge/` 自帶的 `.gitignore` 內容若已存在，要不要檢查或修正。

## 16. 這份文件裡我自己決定的部分

這些是沒有經過你確認、由我選定的，請特別看一下：

- `success` 也能 `continue_task`（§5.2）。
- `continue_task` 不能換 reasoning 或 verify（§2 非目標）。
- 讀檔閾值 256 KiB、grep 截斷 300 字元（§6）。
- `thinking_budget` 預設 4096，只在 `low` / `medium` 時送，不開放給雲端（§10）。
- Sandbox 只擋「專案根目錄底下」的 `.llm-bridge`，不擋子資料夾裡的同名資料夾（§8）。
- `wait` 多個 id 只提供「全部結束才返回」，不提供 `--any`（§11）。
