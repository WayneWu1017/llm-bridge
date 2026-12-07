# run_check：任務中途跑快速檢查

日期：2026-12-07
狀態：已實作（PR #19，2026-12-07）
相關：`2026-11-30-local-llm-mcp-design.md`（本體：verify 迴圈）、`2026-12-07-file-delete-move-design.md`、`2026-12-07-dependency-source-design.md`、`2026-12-07-show-changes-design.md`（同一批新工具，建議照這個順序實作：本文件 → 刪檔/搬檔 → 相依套件原始碼 → show_changes）

## 1. 目的

現在地端模型只有在呼叫 `finish` 之後才看得到編譯或測試錯誤（`harness.rs` 的 `finish()` 才會跑 verify）。實測的後果：

- 寫了一大批檔案才發現第一個檔案就編不過，後面的檔案全是建立在錯的假設上。
- 撞到 `max_tool_calls` 時，模型常常還沒看過任何編譯結果（見 `2026-12-01-delegation-tuning-design.md` §1 第 5 點）。
- `finish` 的每次 verify 失敗都吃掉一次 `max_verify_attempts`（預設 3 次），修錯的機會很少。

做法：給模型一個 `run_check` 工具，讓它在任務進行中隨時跑一次**專案預先設定好的**檢查指令，看到錯誤就地修。

## 2. 目標 / 非目標 / 反目標

**目標**
- 模型寫完一批檔案後，可以馬上看到編譯／型別錯誤，不必等到 `finish`。
- 檢查指令由專案設定，模型不能傳入任何指令字串。
- 沒設定檢查指令的專案，行為跟現在完全一樣（工具不出現）。

**非目標**
- 不開放任意 shell，也不讓模型指定要跑什麼（本體設計文件的非目標，現在也維持）。
- 不取代 `finish` 之後的 verify。`run_check` 通過不代表任務完成，也不會讓 `finish` 跳過 verify。
- 不新增 `delegate_task` 參數。檢查指令只從 `.llm-bridge.toml` 來，不讓雲端 agent 每次傳（避免多一個要寫的欄位；要用不同指令就改 toml）。

**反目標**
- 模型反覆呼叫 `run_check` 而不動手改，把工具呼叫次數和時間耗光。
- 一次檢查跑太久，整個任務被拖到超時。

## 3. 設計

### 3.1 設定

`.llm-bridge.toml` 新增一個可選鍵：

```toml
verify = "cargo check && cargo test --quiet"
check  = "cargo check --message-format short"   # 新增，可省略
```

解析順序（`verify.rs` 新增 `resolve_check`）：

1. `.llm-bridge.toml` 的 `check`（非空白）。
2. 沒設 `check` 就退回這個任務實際使用的 verify 指令（可能來自 `delegate_task` 的 `verify` 參數）。
3. 兩者都沒有 → 不提供 `run_check`。

退回 verify 的理由：很多專案的 verify 本來就夠快（`tsc --noEmit`、`python -m py_compile`），不必逼使用者再設一次。慢的 verify（完整測試）才建議另外設 `check`。

全域 `[limits]` 新增：

| 鍵 | 預設 | 說明 |
|---|---|---|
| `max_check_calls` | 6 | 一次任務最多呼叫 `run_check` 幾次 |
| `check_timeout_secs` | 300 | 單次檢查的逾時，另外會被剩餘的任務時間限制 |

### 3.2 工具

```
run_check()   // 沒有參數
```

描述（給模型的）：「Run the project's quick check (build / type-check) and show the errors. Use it after a batch of edits, before finish. It does not replace finish.」

行為：

- 用 `run_verify_cancellable` 執行，工作目錄是專案根目錄，環境用 `verify_env`（`[env]` 設定，同 verify）。
- 逾時 = `min(check_timeout_secs, 剩餘任務時間)`，剩餘時間至少 10 秒（跟 `finish()` 一樣的下限）。
- 回傳文字：通過時 `check passed`；失敗時 `check failed (exit N):` 加上最後 30 行輸出（`VERIFY_TAIL_LINES`），逾時時說逾時。總長度走 `truncate_output`。
- 超過 `max_check_calls` 時回 `Error: check limit reached (N); fix what you know and call finish`，不執行指令。

計數：每次 `run_check` 算一次工具呼叫（吃 `max_tool_calls`），跟其他工具一樣，這樣上限邏輯不用改。**不**算 `verify_attempts`。

### 3.3 實作位置

- `harness.rs`：`drive()` 建工具清單時，有檢查指令才加入 `run_check` 的定義。
- `run_check` 要能被取消並殺掉整個行程樹（`kill_on_drop` 只殺 shell，不殺子行程）。`dispatch()` 目前沒有 `cancel` 參數，所以跟 `finish` 一樣在 `drive()` 迴圈裡特別處理，或把 `cancel` 傳進 `dispatch`。實作時選改動小的那個。
- `Phase`：沿用 `Phase::Tool("run_check")`，不新增階段。進度裡的 `verify_attempts` 不變。
- `RunStats` 新增 `check_calls: u32` 與最後一次檢查結果；`report.rs` 在報告加一行 `checks: 3 (last: passed)`，沒呼叫過就不印。這樣雲端看得到模型有沒有用。
- `system_prompt`：工作步驟加一條「After a batch of edits, call run_check, fix the errors it shows, then call finish」，只在工具存在時加（跟 codegraph 一樣條件式）。

### 3.4 與 verify 的關係

```
編輯 … run_check → 修 … run_check → 通過 → finish → verify（完整，最多 3 次）
```

`finish` 永遠照舊跑 verify。`run_check` 的存在只是讓模型比較少把爛東西送到 `finish`。

## 4. 邊界與風險

- **同專案同時跑兩個任務**：兩個 `cargo check` 會互相等 `target` 目錄的鎖。這跟現在 verify 的情況一樣，不另外處理。
- **模型把 `run_check` 當成迴圈**：`max_check_calls` 擋住。上限 6 是起點，實測後調整。
- **檢查指令改了檔案**（例如 `cargo fmt` 之類）：檢查指令是使用者自己設定的，責任在設定。`compute_changes` 比的是任務前後的檔案內容，被指令改到的檔案也會被列為變更；文件在設定範例旁邊註明「check 不應該修改檔案」。
- **Windows `cmd /C` 引號問題**：沿用 `verify.rs` 現有的 `raw_arg` 處理，不新增路徑。

## 5. 測試

- `resolve_check`：`check` 優先、退回 verify、全無回 None、空白視為沒設。
- `local_tool_defs`／工具清單：有檢查指令才含 `run_check`；`local_tools_are_defined` 測試維持原樣（`run_check` 是條件式工具，不放進固定清單）。
- harness（ScriptedBackend）：`run_check` 失敗後模型修好再呼叫通過、之後 `finish` 仍然跑 verify；超過 `max_check_calls` 回錯誤且不執行；取消時中斷檢查。
- 報告：有呼叫時出現 `checks:` 行；沒呼叫時沒有。

## 6. 驗收

在 `docs/reports/` 的實測任務裡挑 3 個曾經 `gave_up` 或 verify 失敗兩次以上的重跑：

- verify 失敗的次數（`verify_attempts`）下降，或第一次 `finish` 就通過的比例上升。
- 總工具呼叫數沒有明顯增加（`run_check` 本身多出的呼叫要被省下的修錯來回抵銷）。
- 記錄成功任務的工具呼叫數分布（p50、p90），據此決定要不要調 `max_tool_calls`：多數成功任務貼近 40 才調高預設值，或把 `run_check` 排除在次數之外（另計於 `max_check_calls`）；大多落在 15 到 25 就維持原狀。上線前不預先放寬。

沒有改善就回頭檢討預設值（上限、提示語），不是直接加大上限。

## 7. 待確認

- `check` 退回 verify 時，如果 verify 其實很慢（完整測試要 5 分鐘），模型呼叫一次就吃掉大半時間。要不要在退回 verify 時把 `max_check_calls` 降到 2？傾向先不做，看實測。
- `llm-bridge init` 要不要在偵測到專案類型時順便寫入 `check` 範例（Rust：`cargo check`；TypeScript：`tsc --noEmit`）？範圍不同，另開文件討論，這份不處理。
