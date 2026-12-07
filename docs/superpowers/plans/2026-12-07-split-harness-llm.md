# 拆分 `harness.rs` 與 `llm.rs` 實作計畫

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 把 `src/harness.rs`（1900 行，其中測試約 1165 行）與 `src/llm.rs`（1014 行）各拆成資料夾模組，**不改任何行為、不改任何對外名稱**。接下來的 `dep:`（改 `local_tool_defs`、`TaskInput`、`dispatch`）與 `show_changes`（再加一個工具）就能改在小檔案裡。

**Architecture:** 純搬移。每個 task 只搬一種東西、做完就全跑一次測試；`mod.rs` 用 `pub use` 維持原本的 `crate::harness::X`、`crate::llm::X` 路徑，所以其他檔案一行都不用改。搬移時被迫放寬的可見度只用 `pub(super)`／`pub(crate)`，不用 `pub`。

**Tech Stack:** Rust（模組、`pub use`）。

**Spec:** 無。這是不改行為的重構，沒有 spec；範圍與切法由本計畫決定。

## Global Constraints

- **不改行為。** 不改任何函式本體、訊息文字、工具定義、測試斷言；搬移以外的 diff 只允許 `mod`／`use`／可見度。
- **對外路徑不變。** `crate::harness::{TaskInput, Resume, HarnessOutcome, run_task, local_tool_defs, check_tool_def, limit_reminder, NUDGE}` 與 `crate::llm::{ChatMessage, ToolCall, FunctionCall, ToolDef, ChatRequest, StreamPhase, ProgressFn, ChatOutcome, LlmError, ChatFuture, ChatBackend, LlmClient, CONNECT_TIMEOUT}` 維持可用（以當時 `pub` 的為準，先 `grep` 確認再 `pub use`）。
- **測試一個都不能少。** 測試函式名稱清單（去掉模組路徑後排序）在每個 task 前後必須逐行相同；總數（含 `ignored`）不變。
- 使用者看到的文字用繁體中文；識別字與 commit 訊息用英文。每個 commit 訊息結尾加 `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。
- 每個 task 結束前 `cargo test`、`cargo clippy --all-targets -- -D warnings`、`cargo fmt --check` 都要過。
- 一個 task 一個 commit；搬檔用 `git mv` 讓歷史能追（`git log --follow`）。

## Review Focus

1. 測試沒有少、沒有被默默改過：名稱清單相同；搬移的測試本體與原本逐字相同（`git diff -M --stat` 看到的是 rename 加少量 `use` 行，不是大段增刪）。→ Task 1、3、4
2. 可見度沒有被放寬到對外：`cargo doc`／編譯後的公開介面與原本相同；新加的 `pub(super)` 都有編譯器需要它的理由。→ Task 2、4
3. `mod.rs` 的 re-export 完整：`src/manager.rs`、`src/server.rs`、`src/testing.rs`、`tests/*.rs` 完全沒改也能編譯。→ Task 2、4
4. 測試輔助函式（`Env`、`env()`、`run()`、`edit_then_finish()` 等）只有一份，放在共用位置，沒有為了搬移複製貼上。→ Task 3
5. 沒有留下空殼：搬完後 `src/harness.rs`、`src/llm.rs` 這兩個舊檔不存在，沒有重複的 `mod` 宣告。→ Task 1、4

## 目標結構

```
src/harness/
  mod.rs        TaskInput, Resume, HarnessOutcome, NUDGE, pub use ...      (~150 行)
  tools.rs      local_tool_defs, check_tool_def, Run::dispatch,
                tool_label, arg, opt_str, opt_usize                        (~250 行)
  run.rs        run_task, Run, StopReason, FinishOutcome, limit_reminder,
                Run::{drive, finish, run_check, run_verify,
                save_messages, log}, check_result_text                     (~330 行)
  tests/
    mod.rs      共用輔助函式（Env, env, input, limits, run, run_input,
                edit_then_finish, tool_results, assert_consistent, saved,
                check_*, with_check, edit_call, failing_verify）+ mod 宣告
    history.rs  對話儲存、續跑、append-only
    basics.rs   主迴圈：成功、錯誤參數、nudge、verify 回饋、取消、log、
                reasoning/thinking、cache 統計、progress
    run_check.rs  run_check 相關
    files.rs    工具清單、delete/move、tool_label
    limits.rs   tool 與時間上限、提醒
src/llm/
  mod.rs        pub use，模組宣告
  types.rs      ChatMessage, ToolCall, FunctionCall, ToolDef, ChatRequest,
                StreamPhase, ProgressFn, ChatOutcome, LlmError, ChatFuture,
                ChatBackend
  client.rs     LlmClient, 回應用的私有 struct, plain_outcome, impl ChatBackend,
                CONNECT_TIMEOUT
  stream.rs     PartialCall, StreamAccumulator
  tests.rs      原本 llm.rs 的全部測試與輔助函式
```

---

### Task 1: `harness.rs` 變成資料夾，測試搬出去（一個檔案）

**Files:**
- Move: `src/harness.rs` → `src/harness/mod.rs`
- Create: `src/harness/tests/mod.rs`（原本 `mod tests { ... }` 的內容，整段原樣）

**Interfaces:** 沒有新增或改動任何名稱。`mod.rs` 結尾由 `mod tests { ... }` 改成 `#[cfg(test)]\nmod tests;`。

- [ ] **Step 1: 記錄基準**

  Run: `cargo test --lib -- --list 2>/dev/null | grep ': test' | sed 's/: test$//; s/.*:://' | sort > <scratchpad>/tests-before.txt; wc -l <scratchpad>/tests-before.txt`
  Expected: 一個數字；之後每個 task 的比對都以這個檔案為準（`<scratchpad>` 用 session 的暫存目錄，不進 repo）。

- [ ] **Step 2: 搬移**：`git mv src/harness.rs src/harness/mod.rs`；把 `mod tests {` 之後到檔尾的內容（去掉最外層那一層縮排）搬進 `src/harness/tests/mod.rs`，原位置換成 `mod tests;`。測試內的 `use super::*;` 不用改。`src/lib.rs` 的 `pub mod harness;` 不用改。

- [ ] **Step 3: 驗證**

  Run: `cargo test --lib -- --list 2>/dev/null | grep ': test' | sed 's/: test$//; s/.*:://' | sort | diff - <scratchpad>/tests-before.txt && cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
  Expected: `diff` 沒有輸出，其餘全部 PASS

- [ ] **Step 4: Commit**

  ```bash
  git add -A src/harness src/harness.rs
  git commit -m "refactor(harness): turn harness.rs into a module directory and move its tests out"
  ```

---

### Task 2: 把 `harness/mod.rs` 的正式程式碼拆成 `tools.rs` 與 `run.rs`

**Files:**
- Create: `src/harness/tools.rs`、`src/harness/run.rs`
- Modify: `src/harness/mod.rs`、`src/harness/tests/mod.rs`（只調 `use` 路徑，必要時）

**Interfaces:**
- `mod.rs` 保留：`NUDGE`、`TaskInput`、`Resume`、`HarnessOutcome`、`mod tools; mod run;`，以及 `pub use tools::{local_tool_defs, check_tool_def}; pub use run::{run_task, limit_reminder};`。
- `tools.rs`：`local_tool_defs`、`check_tool_def`、`impl Run { async fn dispatch }`、`tool_label`、`arg`、`opt_str`、`opt_usize`。給 `run.rs` 用的（`tool_label`）寫成 `pub(super)`。
- `run.rs`：`run_task`、`struct Run`（欄位改 `pub(super)`，因為 `tools.rs` 的 `dispatch` 要用）、`StopReason`、`FinishOutcome`、`limit_reminder`、`impl Run { drive, finish, run_check, run_verify, save_messages, log }`、`check_result_text`。
- 不改任何函式本體；`use` 依各檔實際需要分配，不留用不到的 `use`。

- [ ] **Step 1: 搬移**：依上面的歸屬剪貼；`impl Run` 可以分散在兩個檔案（Rust 允許同一 crate 內分多處 `impl`）。可見度只在編譯器報錯時才放寬，且只放寬到 `pub(super)`。

- [ ] **Step 2: 驗證**

  Run: `cargo build 2>&1 | tail -5`，修到沒有錯誤與警告；再跑 Task 1 Step 3 的完整命令。
  Expected: `diff` 無輸出，全部 PASS；`src/manager.rs`、`src/server.rs`、`src/testing.rs`、`tests/*.rs` 沒有出現在 `git diff --stat`。

- [ ] **Step 3: Commit**

  ```bash
  git add -A src/harness
  git commit -m "refactor(harness): split the run loop and the tool layer into their own files"
  ```

---

### Task 3: 測試依主題拆成多個檔案

**Files:**
- Create: `src/harness/tests/{history,basics,run_check,files,limits}.rs`
- Modify: `src/harness/tests/mod.rs`（只留共用輔助函式與 `mod` 宣告）

**Interfaces:**
- 每個主題檔開頭 `use super::*;`；`tests/mod.rs` 的輔助函式維持私有（子模組可以存取祖先的私有項目）。
- 測試歸屬（以函式名稱為準，函式本體原樣搬）：
  - `history.rs`：`conversation_is_saved_after_each_batch`、`saved_history_has_no_dangling_tool_calls`、`two_finish_calls_in_one_batch_are_both_answered`、`cancel_mid_batch_does_not_save_the_batch`、`resume_appends_instruction_and_keeps_history_identical`、`history_is_append_only`
  - `run_check.rs`：名稱以 `check_`、`run_check_`、`cancel_interrupts_run_check`、`prompt_mentions_run_check_only_when_available` 開頭或相同的測試
  - `files.rs`：`local_tools_are_defined`、`delete_file_through_the_loop`、`move_file_through_the_loop`、`move_then_grep_old_path_then_edit`、`deleted_files_revert_after_the_task`、`bad_arguments_for_delete_and_move_are_reported_as_errors`、`tool_label_uses_from_when_there_is_no_path`
  - `limits.rs`：`task_tool_limit_is_used`、`limit_reminder_thresholds`、`reminder_appended_once_and_history_append_only`、所有 `tool_limit_*`、`time_limit_*`、`cancel_during_post_limit_verify_is_cancelled`
  - `basics.rs`：其餘所有測試
- 輔助函式（非 `#[test]`／`#[tokio::test]` 的函式與 `struct Env`）全部留在 `tests/mod.rs`。若某個輔助函式只被一個主題檔使用（例如 `check_wants_bye`、`with_check`、`slow_command` 只被 `run_check.rs` 用），搬進那個主題檔。

- [ ] **Step 1: 搬移**：寫一個一次性的腳本（放在暫存目錄，不進 repo）依函式名稱切段，避免手剪貼出錯；每個測試函式連同它前面的屬性與註解一起搬。

- [ ] **Step 2: 驗證**

  Run: Task 1 Step 3 的完整命令。
  Expected: `diff` 無輸出（測試名稱與數量不變），全部 PASS；`git diff -M --stat` 的總增刪行數只比搬移前多出每個主題檔開頭的 `use` 與 `mod` 宣告。

- [ ] **Step 3: Commit**

  ```bash
  git add -A src/harness/tests
  git commit -m "refactor(harness): split the tests by topic"
  ```

---

### Task 4: `llm.rs` 拆成 `llm/`

**Files:**
- Move: `src/llm.rs` → `src/llm/mod.rs`（先 `git mv`，再切）
- Create: `src/llm/types.rs`、`src/llm/client.rs`、`src/llm/stream.rs`、`src/llm/tests.rs`

**Interfaces:**
- `mod.rs` 只有模組文件註解（原本檔頭那段）、`mod types; mod client; mod stream;`、`#[cfg(test)] mod tests;`，以及 `pub use types::*;`（`types.rs` 內所有 `pub` 項目）、`pub use client::{LlmClient, CONNECT_TIMEOUT};`。`StreamAccumulator` 維持 `pub(crate)`，從 `stream.rs` 以 `pub(crate) use stream::StreamAccumulator;` 匯出（若目前沒有其他檔案用到它，就只放 `use`，不對外匯出）。
- `types.rs`：`ChatMessage`（含 `impl`）、`ToolCall`、`FunctionCall`、`function_kind`、`ToolDef`（含手寫的 `Serialize`）、`ChatRequest`、`StreamPhase`、`ProgressFn`、`ChatOutcome`、`LlmError`、`ChatFuture`、`ChatBackend`。
- `client.rs`：`LlmClient`、`CompletionResponse`／`Choice`／`ResponseMessage`／`Usage`／`CompletionDetails`／`Timings`／`ModelList`／`ModelEntry`、`CONNECT_TIMEOUT`、`impl LlmClient`、`plain_outcome`、`impl ChatBackend for LlmClient`。
- `stream.rs`：`PartialCall`、`StreamAccumulator` 與它的 `impl`。
- `tests.rs`：原本整個 `mod tests` 內容（約 496 行，含 `wiremock` 的測試與 `accumulate`、`sse` 等輔助函式），原樣搬入，`use super::*;` 之外視需要補 `use` 到各子模組的項目。

- [ ] **Step 1: 記錄基準**：Task 1 Step 1 的命令再跑一次，確認與 `tests-before.txt` 相同（Task 1 到 3 沒有改測試名稱）。

- [ ] **Step 2: 搬移**：依上面的歸屬剪貼；私有 struct 與函式只在需要時放寬成 `pub(super)`。

- [ ] **Step 3: 驗證**

  Run: Task 1 Step 3 的完整命令；另外 `git status --short | grep -E "src/(manager|server|testing|config_cmd)\.rs|^.. tests/"`。
  Expected: `diff` 無輸出，全部 PASS；後面的 `git status` 沒有輸出（其他檔案沒被動到）。

- [ ] **Step 4: Commit**

  ```bash
  git add -A src/llm src/llm.rs
  git commit -m "refactor(llm): split types, client and stream accumulation into modules"
  ```

---

## 收尾

- 這份計畫沒有對應的 spec，所以沒有狀態行要改。
- 開 PR：說明「只搬移、不改行為」，並附上驗證方式（測試名稱清單前後相同、`git diff -M --stat` 的 rename 比例）。
- 手動驗證不需要；行為沒變。如果想放心，可以再跑一次真的地端模型任務（用上次的暫存專案）看報告格式沒變。
- 不在範圍內：`manager.rs`、`store.rs` 等其他檔案（見對話中的評估）；等 `dep:` 與 `show_changes` 做完、看哪些檔案真的難維護再決定。

## Self-review

- **範圍涵蓋：** `harness.rs` 的正式程式碼（Task 2）與測試（Task 1、3）、`llm.rs`（Task 4）都有 task；對外路徑不變由 Global Constraints 與每個 task 的驗證保證。
- **名稱一致：** `tools.rs`、`run.rs`、`tests/{history,basics,run_check,files,limits}.rs`、`llm/{types,client,stream,tests}.rs` 在目標結構與各 task 中一致。
- **風險：** 最大的是測試被默默漏掉或改動，所以每個 task 都用「測試名稱清單相同」當閘門；其次是可見度被放寬到對外，用「其他檔案不出現在 `git diff --stat`」與只用 `pub(super)` 當限制。
- **已知取捨：** `llm` 的測試不再細拆（約 496 行、共用輔助函式多）；`harness` 的測試輔助函式雖然只放一份，但改成子模組後 `use super::*` 會多一層，換來的是每個測試檔都在 400 行以內。
