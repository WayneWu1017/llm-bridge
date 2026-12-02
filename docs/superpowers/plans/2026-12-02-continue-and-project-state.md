# 第二輪調校 Implementation Plan（接續任務、專案內狀態、讀檔防護）

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal：** 撞限但 verify 通過回報 `success`；新增 `continue_task` 接續停在一半的任務；任務狀態改放專案內的 `.llm-bridge/`；擋住大檔整個讀；回報加上 cache 統計；thinking 加上每輪上限；`llm-bridge wait` 一次等多個任務。

**Architecture：**
- `TaskStore` 改成「用 task id 找資料夾」：新任務放專案內，舊的全域資料夾和全域索引當作 fallback。
- harness 在每一批 tool call 全部有結果之後，把新增的訊息附加到任務資料夾的 `messages.jsonl`；接續時從這份歷史重建對話。
- manager 把 `delegate` 裡「排隊、啟動、結束」的部分抽出來，讓 `delegate` 和 `continue_task` 共用。

**Tech Stack：** 沿用既有 crate，不新增依賴。

**Spec：** `docs/superpowers/specs/2026-12-02-continue-and-project-state-design.md`（已核准）

## Global Constraints

- `thinking_budget` 預設 4096，`0` 表示不送；只在最後使用的 reasoning 等級是 `low` 或 `medium` 時才送；`delegate_task` 不開放這個參數。
- `read_file`：超過 256 KiB 且沒給 `start_line` / `end_line` 就拒絕；給了範圍照讀，每次最多 400 行。`grep` 命中行超過 300 字元就截斷並加 `…`。不擋 `node_modules`。
- 任務資料夾是 `<project_root>/.llm-bridge/tasks/<id>/`，`.llm-bridge/.gitignore` 內容是 `*`。log 檔仍在全域資料目錄。
- Sandbox 只拒絕「專案根目錄底下」的 `.llm-bridge`，不拒絕子資料夾裡的同名資料夾。
- 對話歷史只附加、不改寫；只在一批 tool call 全部有結果之後才寫入磁碟。
- `continue_task`：同一個 task id；每次接續是一次新的 run（計數、時間、提醒都重算）；`revert_task` 還原到第一次 run 之前。
- `wait` 多個 id：全部結束才返回，沒有 `--any`；exit 0 全部結束 / 2 有 id 找不到 / 3 逾時；等待期間 stdout 不輸出；輸出依命令列順序，id 重複只算一次。
- 舊的 state.json、舊的全域 `tasks/<id>/`、舊的 config 都要讀得進來。
- 不新增 crate。
- 每個 commit 都要通過 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`。Windows 和 Linux CI 都要過。
- commit 訊息結尾加上 `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。

## Review Focus

1. **在 tool 執行到一半被取消的任務，再 `continue_task`**：磁碟上的歷史不能出現只有 `tool_calls`、沒有對應 tool 結果的訊息。測試在 Task 7。
2. **專案內的 `.llm-bridge/` 不能出現在 `git status`，地端模型也碰不到它**：讀、寫、建立都被拒絕，`list_dir` 和 `grep` 不列出、不搜尋。測試在 Task 5、6。
3. **升級後舊的全域任務、從子目錄執行 `llm-bridge wait`**：舊任務仍然找得到、`revert_task` 仍然有效；在專案子目錄、沒有全域資料目錄的情況下，`wait` 找得到專案內的狀態。測試在 Task 6。
4. **`thinking_budget` 不能跟 `high` / `none` / 不送 effort 一起送**（實測最差的組合）。測試在 Task 1。
5. **`wait` 多個 id 時其中一個 id 不存在、重複、或 heartbeat 過期**：不存在就不開始等；重複只印一份；過期的標成 interrupted，其他照常等。測試在 Task 9。
6. **連續接續兩次，再 revert**：還原的是第一次 run 之前的內容。測試在 Task 8。

---

## File Structure

```
src/config.rs        # LlmConfig.thinking_budget
src/llm.rs           # ChatRequest.thinking_budget，送進請求頂層
src/tools/mod.rs     # 新常數 MAX_WHOLE_READ_BYTES、MAX_GREP_LINE_CHARS
src/tools/read.rs    # 大檔防護；list_dir 略過 .llm-bridge
src/tools/grep.rs    # 長命中行截斷；略過 .llm-bridge
src/sandbox.rs       # BRIDGE_DIR、拒絕根目錄底下的 .llm-bridge
src/store.rs         # 專案內任務資料夾、全域索引、舊位置 fallback、messages.jsonl、SavedInput、runs
src/report.rs        # cache 統計、run 行
src/harness.rs       # 撞限後 verify 通過 → success；逐批寫入對話；從歷史接續
src/manager.rs       # effective_thinking_budget；continue_task；抽出共用的 start
src/server.rs        # continue_task 工具；說明文字
src/wait.rs          # wait_all_on_disk
src/main.rs          # wait 接受多個 id；從 cwd 往上找；找不到時的說明
src/init/markdown.rs # guidance
src/init/mod.rs      # uninit 保留 .llm-bridge/ 並提示
src/testing.rs       # ScriptedBackend 記錄 thinking_budget、可在回答後取消
tests/wait_cli.rs    # 多 id、專案內狀態
tests/project_state.rs  # 新檔：真的 git 看不到 .llm-bridge/
README.md
```

---

### Task 1: thinking_budget（G）

**Files:**
- Modify: `src/config.rs`、`src/llm.rs`（`ChatRequest`、請求 body、測試 helper）、`src/manager.rs`、`src/harness.rs`、`src/testing.rs`
- 另外：開分支並 commit spec 與本計畫

**Interfaces:**
- Produces:
  - `LlmConfig.thinking_budget: u32`，預設 4096。
  - `ChatRequest.thinking_budget: Option<u32>`；有值時請求頂層送 `"thinking_budget": N`。
  - `pub fn effective_thinking_budget(effort: Option<&str>, config_budget: u32) -> Option<u32>`（manager.rs）：只有 `effort` 是 `"low"` 或 `"medium"` 且 `config_budget > 0` 時回 `Some`。
  - `TaskInput.thinking_budget: Option<u32>`。
  - `ScriptedBackend.budgets: Mutex<Vec<Option<u32>>>`，依呼叫順序記錄。

- [ ] **Step 0：** `git switch -c feat/continue-and-project-state`，把 spec 與本計畫 commit 為 `docs: spec and plan for continue_task and project-local state`。
- [ ] **Step 1：寫失敗的測試**
  - config.rs：`thinking_budget_defaults_to_4096`；`thinking_budget_zero_is_kept`（toml 寫 `thinking_budget = 0`）。
  - manager.rs：`effective_thinking_budget_rules`——`(Some("low"),4096)=Some(4096)`、`(Some("medium"),4096)=Some(4096)`、`high`/`none`/`None` 都是 `None`、`(Some("low"),0)=None`。
  - llm.rs（wiremock，沿用 `sends_stream_and_reasoning_effort` 的寫法）：`sends_thinking_budget_when_set` 驗證 body 含 `"thinking_budget": 4096`；`omits_thinking_budget_when_none`。
  - harness.rs：`task_thinking_budget_reaches_backend`——`TaskInput.thinking_budget = Some(4096)`，斷言 `backend.budgets == [Some(4096), …]`。
- [ ] **Step 2：** `cargo test thinking_budget effective_thinking` → FAIL（欄位不存在）。
- [ ] **Step 3：實作。** `ChatRequest` 加欄位後，所有建構處（harness、llm 測試 helper）依編譯錯誤補齊。manager.delegate 用 `effective_thinking_budget(input.reasoning_effort.as_deref(), config.llm.thinking_budget)` 填 `TaskInput.thinking_budget`。
- [ ] **Step 4：** `cargo test` 全過，再跑 `cargo fmt --check` 與 clippy。
- [ ] **Step 5：Commit** `feat: per-turn thinking_budget as a runaway guard for low/medium`。

---

### Task 2: 讀檔防護（C）

**Files:**
- Modify: `src/tools/mod.rs`、`src/tools/read.rs`、`src/tools/grep.rs`、`src/harness.rs`（`read_file` 的工具說明）

**Interfaces:**
- Produces: `pub const MAX_WHOLE_READ_BYTES: usize = 256 * 1024;`、`pub const MAX_GREP_LINE_CHARS: usize = 300;`

- [ ] **Step 1：寫失敗的測試**（read.rs、grep.rs 的 tests，用既有的 `project()` helper）
  - `read_file_refuses_large_file_without_range`：寫 `MAX_WHOLE_READ_BYTES + 1` bytes 的檔案，`read_file(.., None, None)` 回 `ToolError::Invalid`，訊息含 `too large`、`grep`、`start_line`。
  - `read_file_large_file_with_range_is_read`：同一個檔，`Some(1)`、`Some(3)` 回前 3 行。
  - `read_file_at_threshold_is_read`：剛好 `MAX_WHOLE_READ_BYTES` bytes，沒給範圍，照讀。
  - `grep_truncates_long_lines`：一行 1000 字元含關鍵字，命中行長度 ≤ `rel:行號: ` 前綴 + 300 字元 + `…`，且以 `…` 結尾。
- [ ] **Step 2：** 跑上述測試 → FAIL。
- [ ] **Step 3：實作。** `read_file` 在讀檔前用 `std::fs::metadata` 判斷；錯誤訊息格式見 spec §6，大小用 KB / MB 一位小數。`grep` 在組命中行時用字元數截斷。
- [ ] **Step 4：** 測試全過；`read_file` 的工具說明加一句「超過 256 KiB 的檔案要給 start_line / end_line」。
- [ ] **Step 5：Commit** `feat(tools): refuse whole-file reads of large files, cut long grep lines`。

---

### Task 3: cache 統計（D）

**Files:**
- Modify: `src/report.rs`、`src/harness.rs`

**Interfaces:**
- Produces: `RunStats` 新增 `prompt_tokens: u64`、`cached_tokens: u64`、`cache_reported_turns: u32`（有回報 `cache_n` 的輪數）。`render` 在 `local model:` 行尾加 `, prompt computed {format_tokens(prompt - cached)} tokens (cache hit {pct}%)`，只有 `cache_reported_turns == model_turns && prompt_tokens > 0` 時才加。`pct = cached * 100 / prompt`，四捨五入。

- [ ] **Step 1：寫失敗的測試**
  - report.rs：`render_shows_cache_stats`——`prompt_tokens: 1000, cached_tokens: 930, cache_reported_turns == model_turns` → 含 `prompt computed 70 tokens (cache hit 93%)`。
  - report.rs：`render_omits_cache_stats_when_any_turn_is_unreported`。
  - harness.rs：`cache_stats_are_summed_over_turns`——ScriptedBackend 預設每輪 `prompt_tokens 100, cache_n Some(90)`，兩輪 → 報告含 `cache hit 90%`；加一輪 `text_turn`（`cache_n None`）→ 報告不含 `cache hit`。
- [ ] **Step 2：** 跑 → FAIL。
- [ ] **Step 3：實作。** harness 每輪累加；既有 report 測試若比對整行 `local model:`，依新格式調整。
- [ ] **Step 4：** `cargo test` 全過。
- [ ] **Step 5：Commit** `feat(report): show computed prompt tokens and cache hit rate`。

---

### Task 4: 撞限後 verify 通過回報 success（A）

**Files:**
- Modify: `src/harness.rs`（`run_task`、既有測試 `tool_limit_with_changes_runs_verify`）

**Interfaces:**
- Consumes: `Run::run_verify(...) -> Option<VerifyResult>`（`None` = 被取消）。
- Produces: 撞 tool call 上限、有改檔、有 verify 時：
  - verify 通過 → 狀態 `Success`，`note` 在原句後加 `; verify passed, but the model never called finish, so the work may be incomplete; compare the diff with the task`。
  - verify 失敗 → 維持 `GaveUp`。
  - 撞限後的 verify 被取消 → `Cancelled`（順便修掉上一輪遺留的 minor #4）。

- [ ] **Step 1：寫失敗的測試**（harness.rs）
  - `tool_limit_verify_passed_is_success`：改檔後撞限，verify 指令 `exit 0` → `status == Success`、報告含 `passed (run after the tool-call limit)` 與 `never called finish`。更新既有 `tool_limit_with_changes_runs_verify` 的預期。
  - `tool_limit_verify_failed_stays_gave_up`。
  - `tool_limit_without_changes_stays_gave_up`、`time_limit_stays_gave_up`（沿用既有測試，補斷言狀態）。
  - `cancel_during_post_limit_verify_is_cancelled`：沿用 `cancel_interrupts_verify` 的做法。
- [ ] **Step 2：** 跑 → FAIL。
- [ ] **Step 3：實作。** `status` 改成 `let mut status`，依 `run_verify` 的結果調整 `status` 與 `run.note`。
- [ ] **Step 4：** `cargo test` 全過。
- [ ] **Step 5：Commit** `feat: report success when verify passes after the tool-call limit`。

---

### Task 5: Sandbox 擋住 `.llm-bridge`（E 之一）

**Files:**
- Modify: `src/sandbox.rs`、`src/tools/read.rs`（`list_dir`）、`src/tools/grep.rs`

**Interfaces:**
- Produces:
  - `pub const BRIDGE_DIR: &str = ".llm-bridge";`（sandbox.rs）
  - `SandboxError::BridgeDir`，訊息 `paths inside .llm-bridge/ are internal to llm-bridge and not available`。
  - `Sandbox::resolve` / `resolve_new` 在「根目錄底下第一層」是 `.llm-bridge`（不分大小寫）時回 `BridgeDir`；`sub/.llm-bridge/x` 不受影響。
  - `list_dir` 與 `grep` 不列出、不搜尋 `<root>/.llm-bridge`。

- [ ] **Step 1：寫失敗的測試**
  - sandbox.rs：`rejects_bridge_dir`（`.llm-bridge/tasks/x/state.json`、`.LLM-BRIDGE/a` 都拒絕，`resolve` 與 `resolve_new` 都測）；`allows_nested_bridge_named_dir`（`sub/.llm-bridge/a.txt` 可 resolve）。
  - read.rs：`list_dir_hides_bridge_dir`（建立 `.llm-bridge/` 且**沒有**自己的 `.gitignore`，仍不列出）。
  - grep.rs：`grep_skips_bridge_dir`（`.llm-bridge/a.txt` 內有關鍵字，沒有命中）。
  - write.rs 或 harness.rs：`create_file_into_bridge_dir_is_refused`。
- [ ] **Step 2：** 跑 → FAIL。
- [ ] **Step 3：實作。** `list_dir` / `grep` 的 `filter_entry` 多一個條件：路徑等於 `sb.root().join(BRIDGE_DIR)` 時略過。
- [ ] **Step 4：** `cargo test` 全過。
- [ ] **Step 5：Commit** `feat(sandbox): keep the local model out of .llm-bridge/`。

---

### Task 6: 任務狀態放進專案（E 之二）

**Files:**
- Modify: `src/store.rs`、`src/main.rs`（`serve`、`run_wait`）
- Create: `tests/project_state.rs`
- Modify: `tests/wait_cli.rs`

**Interfaces:**
- Consumes: `sandbox::BRIDGE_DIR`。
- Produces（`TaskStore`，對外簽名除標註者外不變）：
  - `TaskStore::new(data_dir: &Path) -> io::Result<Self>`：建立 `<data>/index/`，不再建立 `<data>/tasks/`。
  - `pub fn with_search_from(self, cwd: &Path) -> Self`：`locate` 多一個起點，從 `cwd` 往上找。
  - `pub fn searched_places(&self, id: &str) -> Vec<PathBuf>`：找不到時列出找過的位置（給 `wait` 的錯誤訊息）。
  - 內部 `fn locate(&self, id: &str) -> Option<PathBuf>`，順序：`cwd` 各層祖先的 `.llm-bridge/tasks/<id>` → 索引（`<data>/index/<id>`，內容是專案根目錄路徑）→ 舊版 `<data>/tasks/<id>`。
  - `save(&TaskState)`：該 id 已有資料夾就寫進去（含舊版位置）；沒有就在 `state.project_root` 的 `.llm-bridge/tasks/<id>/` 建立，確保 `.llm-bridge/.gitignore`（內容 `*\n`，已存在就不動）存在，並寫索引。
  - `load`、`interrupt`、`interrupt_if_unchanged`、`recorder`、`revert` 全部改用 `locate`；新任務的 `recorder` 同 `save` 的建立規則。
  - `wait` 子指令的 `run_wait` 改用 `TaskStore::new(..)?.with_search_from(&current_dir)`；找不到時 stderr：`llm-bridge wait: unknown task id '<id>'`，接著 `Looked in: <每個 searched_places>`，再一句 `Run this from the project directory.`，最後保留原本關於 sandbox 的提示。

- [ ] **Step 1：寫失敗的測試**
  - store.rs：
    - `new_task_lives_in_the_project`：`save` 後 `<proj>/.llm-bridge/tasks/<id>/state.json` 存在，`<proj>/.llm-bridge/.gitignore` 內容是 `*\n`，`<data>/tasks` 不存在。
    - `gitignore_is_not_overwritten`：先放一個自訂 `.gitignore`，`save` 後內容不變。
    - `other_store_finds_task_through_the_index`：兩個 `TaskStore`（同一個 data dir），A 存、B 能 `load`。
    - `legacy_global_task_is_found_and_updated_in_place`：把 state.json 手寫到 `<data>/tasks/<id>/`，`load`、`interrupt` 都作用在那裡，專案內不產生資料夾。
    - `search_from_finds_project_state_without_index`：data dir 是空的，從 `<proj>/sub/dir` 往上找得到。
    - `revert_works_for_project_tasks`（沿用既有 revert 測試改用新位置）。
    - 既有測試中直接用 `store.task_dir(..)` 的地方改用 `locate`。
  - tests/project_state.rs：`bridge_dir_is_invisible_to_git`——真的 `git init` 一個暫存專案，`TaskStore::save` 之後 `git status --porcelain` 輸出為空。
  - tests/wait_cli.rs：`wait_finds_state_in_project_from_subdir`（data dir 空，狀態檔寫在專案 `.llm-bridge/tasks/<id>/`，cwd 設成專案子目錄）；`wait_unknown_id_lists_places`（stderr 含 `Looked in` 與 `project directory`）；沿用既有 legacy 版面的 `write_state`，其餘既有測試要繼續通過。
- [ ] **Step 2：** 跑 → FAIL。
- [ ] **Step 3：實作。** manager 與 harness 只透過 `TaskStore` 的公開方法存取，應該不需要改；若 `cargo build` 指出呼叫端需要調整，就地修。
- [ ] **Step 4：** `cargo test` 全過（含 manager 與 harness 既有測試——它們的專案暫存資料夾現在會產生 `.llm-bridge/`，確認沒有測試被它干擾）。
- [ ] **Step 5：Commit** `feat: keep task state in <project>/.llm-bridge/, find tasks by id`。

---

### Task 7: 對話歷史存檔與接續的 harness 部分（B 之一）

**Files:**
- Modify: `src/store.rs`、`src/harness.rs`、`src/report.rs`、`src/testing.rs`

**Interfaces:**
- Consumes: Task 6 的 `locate` 與任務資料夾。
- Produces:
  - store.rs：
    - `pub struct SavedInput { pub task: String, pub files: Vec<String>, pub verify: Option<String>, pub reasoning_effort: Option<String>, pub max_tool_calls: u32, pub timeout_secs: u64 }`（`Debug, Clone, PartialEq, Serialize, Deserialize`）。
    - `TaskStore::save_input(&self, id: &str, input: &SavedInput) -> io::Result<()>`、`load_input(&self, id: &str) -> io::Result<Option<SavedInput>>`（檔名 `input.json`）。
    - `TaskStore::append_messages(&self, id: &str, msgs: &[ChatMessage]) -> io::Result<()>`、`load_messages(&self, id: &str) -> io::Result<Option<Vec<ChatMessage>>>`（檔名 `messages.jsonl`，一則一行；沒有檔案回 `None`）。
    - `TaskState.runs: u32`，`#[serde(default = "first_run")]`（舊檔案視為 1）；新任務是 1。
    - `TaskStore::recorder` 在開啟已存在且 `finalized` 的 manifest 時，把 `finalized` 設回 false 並存檔。
  - harness.rs：
    - `pub struct Resume { pub history: Vec<ChatMessage>, pub instruction: String, pub run: u32, pub previous_status: TaskStatus }`；`TaskInput.resume: Option<Resume>`。
    - `FinishOutcome::Done(TaskStatus, String)`：第二個值是要寫進歷史的 `finish` 工具結果（成功 `"finished"`；verify 次數用完寫失敗回饋；被取消寫 `"cancelled before verification finished"`）。
    - 寫入規則：開始時（沒有 `resume`）把 system 與第一則 user 訊息寫入；之後每一批 tool call 全部有結果、near-limit 提醒或 nudge 也已附加之後，把新增的訊息寫入。中途 `return`（取消、時間到、LLM 錯誤）時，這一批不寫。寫入失敗只記 `tracing::warn!`，不中斷任務。
    - `tokio::select!` 在 tool 執行處加 `biased;`，取消優先。
    - 有 `resume` 時：`messages = history + user(instruction)`（instruction 也寫入），`RunStats` 重新開始，並設 `stats.run`、`stats.continued_from`。
  - report.rs：`RunStats.run: u32`（0 或 1 = 第一次）、`RunStats.continued_from: Option<TaskStatus>`；`run >= 2` 時在 `verify:` 行之後、`work:` 之前加 `run: {run} (continued; run {run-1} ended {status})`。
  - testing.rs：`ScriptedBackend.cancel_after_call: Mutex<Option<CancellationToken>>`——回答完（取出腳本結果之後）取消這個 token；`budgets` 若 Task 1 已加就沿用。

- [ ] **Step 1：寫失敗的測試**
  - store.rs：`messages_roundtrip_and_append`（兩次 append，`load_messages` 依序回傳）；`messages_missing_is_none`；`input_roundtrip`；`old_state_without_runs_reads_as_one`；`recorder_reopen_unfinalizes`（finalize 後再 `recorder(..)`，`revert(id, false)` 不再因為舊的 `final_hash` 而全部跳過——用一個 finalize 後又被改過的檔案驗證）。
  - harness.rs：
    - `conversation_is_saved_after_each_batch`：腳本 `read_file` → `finish`；`load_messages` 結果是 system、user、assistant(read_file)、tool、assistant(finish)、tool(`finished`)。
    - `saved_history_has_no_dangling_tool_calls`：用輔助函式 `assert_consistent(&[ChatMessage])`（每個 assistant 的 `tool_calls` id，在下一個 assistant 訊息之前都有對應 tool 訊息）檢查撞限、時間到、verify 用完、LLM 錯誤這幾種結尾的歷史。
    - `cancel_mid_batch_does_not_save_the_batch`：腳本一輪兩個 `read_file`（`multi_tool_turn`），`cancel_after_call` 取消 → 狀態 `Cancelled`，`load_messages` 只有 system、user。
    - `resume_appends_instruction_and_keeps_history_identical`：第一次 run 在 `max_tool_calls = 2` 撞限；第二次用 `Resume`；`backend.requests()[0]`（第二次 run 的第一個請求）的前 N 則訊息與第一次存下的歷史完全相同，最後一則是 `instruction`。
    - `resumed_run_counts_from_zero`：第二次 run 的報告 `work:` 的 tool calls 從 0 起算，含 `run: 2 (continued; run 1 ended gave_up)`。
  - report.rs：`render_has_run_line_only_after_the_first_run`。
- [ ] **Step 2：** 跑 → FAIL。
- [ ] **Step 3：實作。** 以「已寫入的訊息數」指標記錄寫到哪裡，每批結束時把 `messages[persisted..]` 附加進去。`finish` 那一批要先把 `finish` 的 tool 結果 push 進 `messages`（現在是先 break、不 push），再寫入。
- [ ] **Step 4：** `cargo test` 全過。
- [ ] **Step 5：Commit** `feat: persist the conversation and resume it (harness)`。

---

### Task 8: `continue_task`（B 之二）

**Files:**
- Modify: `src/manager.rs`、`src/server.rs`、`tests/mcp_e2e.rs`（若它列舉工具）

**Interfaces:**
- Consumes: Task 7 的 `SavedInput`、`load_messages`、`Resume`、`TaskState.runs`。
- Produces:
  - `pub struct ContinueRequest { pub task_id: String, pub instruction: Option<String>, pub extra_tool_calls: Option<u32> }`（manager.rs）。
  - `TaskManager::continue_task(&self, req: ContinueRequest) -> Result<TaskId, String>`：
    - 用 `current_state` 取得狀態（跨 process 的任務走 `load_foreign` 的過期判斷）；沒結束 → `Err("task '<id>' is still <status>; wait for it or cancel it first")`。
    - `load_messages` 為 `None` 或空 → `Err("nothing to continue: no saved conversation for '<id>' (started before continue_task existed, or cancelled before it started); use delegate_task")`。
    - 上限：`effective_limits(Some(extra_tool_calls 或 saved.max_tool_calls), Some(saved.timeout_secs), &config.limits)`。`[env]` 重新從 `.llm-bridge.toml` 讀；verify、reasoning 沿用 `SavedInput`；`thinking_budget` 重新依 `effective_thinking_budget` 算。
    - 預設 instruction：`Continue where you stopped. Finish the task, then call finish.`
    - 同一個 id：`state.status = Queued`、`report = None`、`runs += 1`、heartbeat 更新、`progress = None`；覆蓋 `input.json`；換掉記憶體裡的 `Handle`；經過同專案的鎖。
  - 抽出共用函式 `fn start(&self, state: TaskState, input: TaskInput) -> TaskId`（排隊、publish、heartbeat、spawn worker），`delegate` 與 `continue_task` 都呼叫它；`delegate` 在建立任務時要 `save_input`。
  - server.rs：`ContinueParams { task_id, instruction: Option<String>, extra_tool_calls: Option<u32>, wait_secs: Option<u64> }` 與 `continue_task` 工具（描述：「Resume a finished task from where it stopped: same task id, keeps the files it changed. Use it after gave_up / verify_failed, or to ask for a follow-up change.」）；回傳方式同 `delegate_task`（`wait_text`）。

- [ ] **Step 1：寫失敗的測試**（manager.rs，沿用既有 `env()`、`req()`、`ScriptedBackend`）
  - `continue_gave_up_task_to_success`：第一次 `max_tool_calls: 1` 撞限；`continue_task` 後腳本 `edit_file` → `finish` → `Success`；task id 相同；報告含 `run: 2`；第二次的第一個請求以第一次存下的歷史開頭。
  - `continue_success_task_is_allowed`。
  - `continue_running_task_is_refused`（錯誤含 `still running`）。
  - `continue_without_history_is_refused`（手寫一個沒有 `messages.jsonl` 的 finished state，錯誤含 `nothing to continue`）。
  - `continue_finished_task_of_another_process`：用另一個 `TaskStore` 實例建立的 finished 任務與歷史，可由這個 manager 接續。
  - `continue_clamps_extra_tool_calls`：`extra_tool_calls: 1000` → `work:` 的上限等於 config 的 `max_tool_calls`。
  - `revert_after_two_continues_restores_the_original`：run 1 改 `src/a.txt`，continue 兩次各再改一次，`revert` 之後內容回到 `hello\n`。
  - `continue_wait_sees_new_run`：continue 之後 `wait` 回來的是第二次 run 的最終狀態，不是舊的。
- [ ] **Step 2：** 跑 → FAIL。
- [ ] **Step 3：實作。** tests/mcp_e2e.rs 若檢查工具清單或數量，更新成包含 `continue_task`。
- [ ] **Step 4：** `cargo test` 全過。
- [ ] **Step 5：Commit** `feat: continue_task resumes a finished task on the same id`。

---

### Task 9: `llm-bridge wait` 一次等多個任務（H）

**Files:**
- Modify: `src/wait.rs`、`src/main.rs`、`tests/wait_cli.rs`

**Interfaces:**
- Produces:
  - `pub struct WaitAll { pub states: Vec<TaskState>, pub timed_out: bool }`（`states` 與輸入的 id 順序相同）。
  - `pub fn wait_all_on_disk(store: &TaskStore, ids: &[String], poll: Duration, timeout: Option<Duration>, confirm: Duration) -> Result<WaitAll, String>`：一開始就檢查每個 id；有找不到的就 `Err`（訊息列出全部找不到的 id，不開始等）。每個 id 各自一個 `StaleWatch`。
  - `wait_on_disk` 改成呼叫 `wait_all_on_disk` 的薄包裝，簽名與行為不變。
  - CLI：`Wait { #[arg(required = true)] task_ids: Vec<String>, #[arg(long)] timeout_secs: Option<u64> }`。重複 id 去掉（保留第一次出現的順序）。輸出：每個任務一份 `state_text`，之間空一行；單一 id 時輸出與現在完全相同。

- [ ] **Step 1：寫失敗的測試**（tests/wait_cli.rs，沿用 `write_state`、`wait_cmd`）
  - `wait_many_returns_after_all_finish`：兩個任務先後結束，exit 0，輸出順序依命令列。
  - `wait_many_unknown_id_exits_2_without_waiting`：stderr 含找不到的 id；stdout 空。
  - `wait_many_timeout_exits_3`：一個結束、一個還在跑 → stdout 同時有報告和 running 文字。
  - `wait_many_dedups_ids`：同一個 id 給兩次，只印一份。
  - `wait_many_interrupts_only_the_stale_one`：一個 heartbeat 過期（`now() - 120`）、一個在跑 → 過期的標成 interrupted，另一個結束後全部返回。
  - `wait_single_id_output_unchanged`：沿用既有 `wait_prints_report_when_finished`。
  - wait.rs 單元測試：`wait_all_reports_every_unknown_id`。
- [ ] **Step 2：** 跑 → FAIL。
- [ ] **Step 3：實作。**
- [ ] **Step 4：** `cargo test` 全過。
- [ ] **Step 5：Commit** `feat(wait): wait for several tasks with one command`。

---

### Task 10: guidance、工具說明、uninit 提示、README（F）

**Files:**
- Modify: `src/init/markdown.rs`、`src/init/mod.rs`、`src/server.rs`、`src/main.rs`（`Wait` 的說明文字）、`README.md`

**Interfaces:**
- Consumes: 前面各 task 的行為。
- Produces:
  - guidance（`markdown.rs`）：
    - 大小建議改成：單一檔案的小改動 `reasoning: "low"`、`max_tool_calls: 15`；要動多個檔案或要先讀好幾個檔案：30–40（預設 40）。
    - Antigravity 那一行拿掉 `BypassSandbox: true`，改成「在專案目錄裡執行」。
    - 多件獨立任務：「一次委派完，再用一個 `llm-bridge wait <id1> <id2> …` 等全部」。
    - `gave_up` / `verify_failed` 且方向對 → `continue_task`；成功後想補一點也用它；方向錯 → `revert_task` 再重新委派。
  - server.rs：`DelegateParams.max_tool_calls` 的說明（15 / 30–40）、MCP `instructions` 提到 `continue_task`。
  - `run_uninit` 在 `<root>/.llm-bridge` 存在時，`Outcome.notes` 加一則：`.llm-bridge/ holds task history (including the snapshots revert_task needs); delete it yourself when you no longer need it.`
  - README：`thinking_budget`、任務狀態位置與 `.llm-bridge/`（跟 `.llm-bridge.toml` 是兩個東西）、`continue_task`、多 id `wait`、大檔防護、Antigravity 不再需要 `BypassSandbox`（待 Task 11 實測後確認）、「規劃完開一個乾淨的新對話再執行」的建議、升級後要重跑 `llm-bridge init`。

- [ ] **Step 1：寫失敗的測試**
  - markdown.rs：更新 `guidance_mentions_wait_per_client`：不再要求 `BypassSandbox: true`，新增要求 `continue_task`、`llm-bridge wait <id1> <id2>`、`30–40`；新增 `guidance_does_not_mention_bypass_sandbox`。
  - init/mod.rs：`uninit_notes_leftover_bridge_dir`（建立 `.llm-bridge/` 後 uninit，notes 含 `.llm-bridge/`，而且目錄還在）、`uninit_has_no_note_without_bridge_dir`。
  - tests/mcp_e2e.rs：若它檢查 `instructions`，加上 `continue_task`。
- [ ] **Step 2：** 跑 → FAIL。
- [ ] **Step 3：實作與改文件。**
- [ ] **Step 4：** `cargo test` 全過；README 的指令與參數名稱用 `cargo run -- wait --help` 的輸出對一遍。
- [ ] **Step 5：Commit** `feat(init): sizing, continue_task and multi-id wait guidance; uninit keeps .llm-bridge/`。

---

### Task 11: 實機驗證與收尾

**Files:**
- Modify: `README.md`、`docs/superpowers/specs/2026-12-02-continue-and-project-state-design.md`（狀態行）

- [ ] **Step 1：安裝新版。** `cargo install --path . --locked`；若因執行中的 exe 被鎖而 Access denied，把舊檔改名成 `llm-bridge.old-<時間>.exe` 再裝（`%USERPROFILE%\.cargo\bin`）。
- [ ] **Step 2：用 Strata 驗證 continue。** 在暫存的 git 專案（Python 小任務）：委派 `max_tool_calls: 3` 讓它撞限；再用 `continue_task` 接續到 success。確認：task id 相同、`revert_task` 還原整個任務、第二次 run 的 `cache hit` 高、`llm-bridge.log` 看得到請求含 `thinking_budget`（`low`/`medium` 時）。
- [ ] **Step 3：Antigravity。** 在已 `llm-bridge init` 的暫存專案，不加 `BypassSandbox`，用 `llm-bridge wait` 等任務；確認讀得到專案內的狀態、確認 `run_command` 預設的工作目錄；一次委派 2 件任務，用 `wait <id1> <id2>` 只被叫醒一次。若預設工作目錄不是專案，guidance 要加上 `cd`，並回到 Task 10 修改後重跑測試。
- [ ] **Step 4：`language_helper/web`。** 在 `next dev` 執行中委派一個任務，確認 heartbeat 寫檔不會觸發重新編譯；對一個超過 256 KiB 的檔案試 `read_file`，確認被擋下來、改用 grep；確認 `git status` 看不到 `.llm-bridge/`。
- [ ] **Step 5：** 把結果寫進 README 的實測表；清掉實測用的暫存專案。
- [ ] **Step 6：開 PR。** `git push -u origin feat/continue-and-project-state`，`gh pr create`（PR 描述結尾加 `🤖 Generated with [Claude Code](https://claude.com/claude-code)`）。依 CLAUDE.md，在同一個 PR 把 spec 的狀態行改成 `狀態：已實作（PR #N，YYYY-MM-DD）`，先填入剛拿到的 PR 編號，commit 後 push。
- [ ] **Step 7：提醒使用者：** 重啟各 client 的 session 才會用新版；刪除 `%USERPROFILE%\.cargo\bin` 裡的 `llm-bridge.old-*.exe`；在 `language_helper` 重跑 `llm-bridge init`。
