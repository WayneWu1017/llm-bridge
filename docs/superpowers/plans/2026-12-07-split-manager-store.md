# 拆分 `manager.rs` 與 `store.rs` 實作計畫

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 延續 `2026-12-07-split-harness-llm.md`：把 `src/manager.rs`（1770 行）與 `src/store.rs`（1094 行）拆成資料夾模組，**不改行為、不改對外名稱**。

**Architecture:** 純搬移，做法與驗證方式跟前一份計畫相同：`mod.rs` 用 `pub use` 維持 `crate::manager::X`、`crate::store::X`；只在編譯器需要時放寬可見度，且只放寬到 `pub(super)`；每個 task 一個 commit。

**Spec:** 無（不改行為的重構）。

## Global Constraints

- 不改函式本體、訊息文字與測試斷言；搬移以外的 diff 只允許 `mod`／`use`／可見度，以及 rustfmt 因縮排改變而重新折行。
- 測試名稱清單（去掉模組路徑後排序）前後逐行相同，總數 432（431 個執行、1 個 ignored）。
- `src/server.rs`、`src/harness/`、`src/testing.rs`、`src/main.rs`、`tests/*.rs` 等其他檔案不得出現在 `git diff --stat`。
- 每個 task 結束前 `cargo test`、`cargo clippy --all-targets -- -D warnings`、`cargo fmt --check` 都要過。
- commit 訊息用英文，結尾加 `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。

## Review Focus

1. 測試沒有少、沒有被改過（名稱清單相同；排序後逐行比對只剩 `use`／`mod`／可見度差異）。→ 每個 task
2. `TaskManager` 的 `impl` 分散在多個檔案後，私有欄位（`inner` 等）與私有方法仍只有 `manager` 模組內看得到，沒有被放寬成 `pub`。→ Task 1
3. `store` 的 `Manifest`／`ManifestEntry` 欄位只放寬到 `pub(super)`；`manifest.json` 的序列化格式不變（`serde` 屬性隨 struct 搬移，測試 `revert_*`、`legacy_*`、`old_state_*` 覆蓋）。→ Task 2

## 目標結構

```
src/manager/
  mod.rs        TaskManager, Inner, Handle, Slot, Persisted, CancelOutcome,
                new / llm_config / with_*, Inner::publish, heartbeat, pub use
  request.rs    DelegateRequest, ContinueRequest, DEFAULT_CONTINUE,
                effective_limits, effective_reasoning,
                effective_thinking_budget, request_fields
  start.rs      ContinueClaim, TaskManager::{delegate, continue_task, start}
  observe.rs    TaskManager::{wait, cancel, revert, progress, active,
                with_progress, wait_foreign, forget_if_superseded, retire,
                current_state, load_foreign, project_lock}
  tests/        mod.rs（共用輔助函式）+ lifecycle / request / check /
                continuing / foreign
src/store/
  mod.rs        mod 宣告與 pub use
  state.rs      TaskId, TaskStatus, TaskState, SavedInput, 常數,
                is_stale, StaleWatch, new_task_id, now_secs
  task_store.rs TaskStore, consistent_prefix
  recorder.rs   RevertReport, Manifest, ManifestEntry,
                TaskRecorder, RecorderInner
  io.rs         project_task_dir, is_safe_id, write_json_atomic,
                read_json, hash_file
  tests.rs      原本的全部測試
```

---

### Task 1: `manager.rs` → `manager/`

**Files:** Move `src/manager.rs` → `src/manager/mod.rs` 後依上面的歸屬切成 `request.rs`、`start.rs`、`observe.rs`，測試放 `tests/`。

- [ ] **Step 1: 基準**：`cargo test --lib -- --list` 取測試名稱（去掉模組路徑）排序存檔。
- [ ] **Step 2: 搬移**：`git mv`；用一次性腳本依項目名稱切段（腳本放暫存目錄，不進 repo）。測試分組：`request.rs`（`effective_*`、`request_fields_rules`、`override_cannot_send_an_empty_reasoning_effort`、`delegate_on_ollama_sends_no_reasoning_fields`、`continue_after_switching_server_follows_the_current_config`）、`check.rs`（`delegate_offers_run_check_*`、`delegate_falls_back_to_verify_for_check`、`delegate_without_any_command_has_no_run_check`、`continue_task_resolves_check_again`、`saved_input_has_no_check_key`）、`foreign.rs`（名稱含 `foreign`、`heartbeat`、`superseded`、`stale`）、`continuing.rs`（其餘以 `continue_` 開頭，加上 `revert_after_two_continues_restores_the_original`、`concurrent_continue_runs_only_once`）、`lifecycle.rs`（其餘）。只被單一主題使用的輔助函式搬進該主題檔。
- [ ] **Step 3: 驗證**：測試名稱清單相同；`cargo test`、`cargo clippy --all-targets -- -D warnings`、`cargo fmt --check` 全過；`git status --short` 只有 `src/manager*`。
- [ ] **Step 4: Commit**：`refactor(manager): split the manager into request, start and observe modules`

### Task 2: `store.rs` → `store/`

**Files:** Move `src/store.rs` → `src/store/mod.rs` 後依上面的歸屬切成 `state.rs`、`task_store.rs`、`recorder.rs`、`io.rs`、`tests.rs`。

- [ ] **Step 1: 搬移**：同上；`ManifestEntry`／`Manifest` 欄位與 `io.rs` 的函式只放寬到 `pub(super)`。
- [ ] **Step 2: 驗證**：同 Task 1 Step 3；`git status --short` 只有 `src/store*`。
- [ ] **Step 3: Commit**：`refactor(store): split task state, the store and the recorder into modules`

## 收尾

- 開 PR，說明只搬移、不改行為，附驗證方式。
- 不在範圍：`config_cmd.rs`、`report.rs` 等其餘檔案（正式程式碼都在 500 行以下，職責單一）。
