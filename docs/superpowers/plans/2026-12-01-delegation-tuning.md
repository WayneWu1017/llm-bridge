# llm-bridge 委派調校 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal：** 讓委派任務變快（控制 thinking 長度、改用串流）、讓雲端看得到進度，並能不輪詢地等結果（`llm-bridge wait`）。順便修正上限、回報、cancel、verify 環境變數，以及跨 process 誤判 interrupted 的問題。

**Architecture：**
- `llm.rs` 改成串流：新增可單獨測試的 SSE 累積器，以及閒置 timeout。
- 新增 `progress.rs`：進度結構、`ProgressSink`（包一層 watch channel），以及 running 文字的渲染。harness 透過 sink 更新進度。
- manager 負責 heartbeat，並依新鮮度判斷外部任務的狀態。
- 新增 `wait.rs`：只讀磁碟，給 CLI 使用。

**Tech Stack：** 沿用既有 crate，不新增依賴。SSE 解析和 `${NAME}` 展開都自己寫。

**Spec：** `docs/superpowers/specs/2026-12-01-delegation-tuning-design.md`

## Global Constraints

- 預設 `reasoning_effort = "medium"`。空字串表示不送這個欄位。任務層級只接受 `none` / `low` / `medium` / `high`。
- chat 請求固定加上 `"stream": true, "stream_options": {"include_usage": true}`。回應若是 `application/json`，走非串流 fallback。
- 閒置 timeout 等於 `request_timeout_secs`，預設 600。connect timeout 維持 10 秒。
- 歷史訊息只能往尾端附加，不得改寫已經送出的訊息（為了 prefix cache）。
- heartbeat 每 15 秒寫一次，超過 60 秒沒更新就算過期。沒有 `heartbeat_at` 的舊 state 一律視為過期。
- `MAX_WAIT_SECS` 維持 50。
- `wait` CLI：
  - 等待期間 stdout 不輸出任何內容。
  - exit code：任務結束為 0、找不到 id 為 2、`--timeout-secs` 到期為 3。
  - 每 2 秒輪詢一次。
- 舊的 config、`.llm-bridge.toml`、state.json 一律要讀得進來。`max_tool_rounds` 透過 alias 繼續有效。
- 不新增 crate。
- 每個 commit 都要通過 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`。Windows 和 Linux CI 都要過。
- commit 訊息結尾加上 `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。

## Review Focus

1. **串流中途斷線，或 server 送完 `finish_reason` 卻沒送 `[DONE]` 就關閉連線**：
   - 有 `finish_reason` 時，照常回傳結果。
   - 沒有 `finish_reason` 時，回傳 `BadResponse("stream ended early")`，不可以把半截的 tool call 交給 harness。
   - 測試放在 Task 3。
2. **heartbeat 和任務結束的寫入互相競爭**：任務結束後，state.json 不能被 running 狀態蓋回去。測試放在 Task 6。
3. **Claude Code 和 Codex 同時開著**：
   - A 的 server 不能把 B 正在跑的任務標成 interrupted。
   - 對 B 的任務呼叫 `await_task` 時，要能等到它結束。
   - 測試放在 Task 6。
4. **對已經結束的任務呼叫 cancel**：回傳真實狀態並標明不是錯誤，不能回「cancel requested」。測試放在 Task 6、7。
5. **使用者在 `.llm-bridge.toml` 加了 `[env]`**：
   - verify 拿到的是展開後的值。
   - uninit 要保留這個檔案。
   - 測試放在 Task 2。

---

## File Structure

```
src/config.rs        # LlmConfig.reasoning_effort、Limits.max_tool_calls(alias)、ProjectConfig.env
src/verify.rs        # expand_env、verify 子行程套用 env
src/llm.rs           # ChatRequest、StreamPhase、串流 + SSE 累積器 + 閒置 timeout、JSON fallback
src/progress.rs      # 新檔：Progress、Phase、ProgressSink、state_text / running_text / status_line
src/harness.rs       # 套用任務層級上限、更新進度、提醒一次、撞上限後跑 verify
src/report.rs        # RunStats 新欄位、新的 work / local model 兩行、VerifyContext
src/store.rs         # TaskState.heartbeat_at / progress、is_stale、TaskStore::interrupt
src/manager.rs       # 參數夾值、heartbeat、外部任務等待、cancel 結果
src/server.rs        # 新參數、running 文字、bridge_status、cancel 文字、instructions
src/wait.rs          # 新檔：wait_on_disk（同步、只讀磁碟）
src/main.rs          # `wait` 子指令
src/init/markdown.rs # guidance 改為分 client 的等待說明與任務分級
src/init/edit_json.rs# Claude Code 權限加上 Bash(llm-bridge wait:*)
src/testing.rs       # ScriptedBackend 記錄 reasoning_effort、觸發進度回呼
tests/wait_cli.rs    # 新檔：wait 子指令端到端測試
tests/mcp_e2e.rs     # 新參數與新文字
README.md、examples/config.toml、examples/llm-bridge.toml
```

---

### Task 1: Config 欄位

**Files:** Modify `src/config.rs`、`src/harness.rs`（改名後的欄位）、`examples/config.toml`

**Interfaces (Produces):**
- `LlmConfig.reasoning_effort: String`，預設 `"medium"`。
- `Limits.max_tool_calls: u32`，加上 `#[serde(alias = "max_tool_rounds")]`，預設 40。原本的 `max_tool_rounds` 欄位移除，所有用到的地方一律改名。
- `ProjectConfig.env: std::collections::BTreeMap<String, String>`，預設為空，對應 TOML 的 `[env]` table。

- [ ] **Step 1：寫失敗的測試**（`src/config.rs` tests）
  - `defaults_when_file_missing`：補上 `assert_eq!(c.llm.reasoning_effort, "medium"); assert_eq!(c.limits.max_tool_calls, 40);`
  - `old_max_tool_rounds_key_still_works`：檔案內容 `"[limits]\nmax_tool_rounds = 12\n"`，期望 `max_tool_calls == 12`。
  - `empty_reasoning_effort_is_kept`：`"[llm]\nreasoning_effort = \"\"\n"`，期望讀到 `""`。
  - `project_config_reads_env`：`"verify = \"x\"\n[env]\nPATH = \"C:\\\\bin;${PATH}\"\n"`，期望 `env["PATH"] == "C:\\bin;${PATH}"`。
- [ ] **Step 2：執行 `cargo test config::`**，預期編譯失敗或測試失敗。
- [ ] **Step 3：實作欄位與預設值**，並修正 harness 和 tests 裡所有 `max_tool_rounds` 的引用。`examples/config.toml` 加上 `reasoning_effort = "medium"` 和說明註解，並把 `max_tool_rounds` 改成 `max_tool_calls`。
- [ ] **Step 4：`cargo test`** 全部通過。
- [ ] **Step 5：Commit**：`feat(config): reasoning_effort, max_tool_calls and project [env]`

### Task 2: `[env]` 套用到 verify

**Files:** Modify `src/verify.rs`、`src/harness.rs`（`TaskInput`）、`src/manager.rs`（解析 env）、`src/init/edit_toml.rs`（只加測試）、`examples/llm-bridge.toml`

**Interfaces:**
- Consumes: `ProjectConfig.env`（Task 1）
- Produces:
  - `pub fn expand_env(value: &str, lookup: impl Fn(&str) -> Option<String>) -> String`：只展開 `${NAME}`，`NAME` 必須符合 `[A-Za-z_][A-Za-z0-9_]*`。查不到時換成空字串。其他文字（包括單獨一個 `$`，或格式不完整的 `${`）原樣保留。
  - `pub fn resolve_env(project: &ProjectConfig) -> Vec<(String, String)>`：用 `std::env::var` 當 lookup，依 key 排序。
  - `run_verify_cancellable(cmd, cwd, timeout, cancel, env: &[(String, String)])`；`run_verify` 同步加上 `env` 參數。每一對都用 `Command::env` 設定。
  - `TaskInput.verify_env: Vec<(String, String)>`，由 manager 在 `delegate` 時用 `resolve_env(&project)` 填入。

- [ ] **Step 1：寫失敗的測試**
  - `expand_env_cases`：lookup 為 `|k| (k == "A").then(|| "1".to_string())`。
    - `"x${A}y"` → `"x1y"`
    - `"${MISSING}"` → `""`
    - `"$A ${ bad} ${A"` → 原樣
    - `"${A}${A}"` → `"11"`
  - `verify_sees_env`（verify.rs，async）：
    - 命令：Windows 用 `if "%LB_TEST%"=="ok" (exit 0) else (exit 1)`，Unix 用 `test "$LB_TEST" = ok`。
    - env：`[("LB_TEST", "ok")]`。
    - 期望：`passed`。
  - `bridge_toml_with_env_is_not_generated`（edit_toml.rs）：`bridge_toml_is_generated("verify = \"x\"\n\n[env]\nA = \"1\"\n") == false`。
- [ ] **Step 2：執行測試**，預期失敗。
- [ ] **Step 3：實作**，並更新所有 `run_verify*` 的呼叫端（harness 傳入 `&input.verify_env`）。`examples/llm-bridge.toml` 加上註解掉的 `[env]` 範例。
- [ ] **Step 4：`cargo test`** 通過。
- [ ] **Step 5：Commit**：`feat(verify): per-project [env] with ${NAME} expansion`

### Task 3: 串流請求與 thinking 參數

**Files:** Modify `src/llm.rs`、`src/testing.rs`、`src/harness.rs`（呼叫端改用新的 trait 簽名，先傳 `None` 和空的 progress）

**Interfaces (Produces):**
```rust
pub struct ChatRequest<'a> {
    pub messages: &'a [ChatMessage],
    pub tools: &'a [ToolDef],
    pub reasoning_effort: Option<&'a str>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamPhase { Thinking, Writing }
pub type ProgressFn<'a> = &'a (dyn Fn(StreamPhase) + Send + Sync);
pub trait ChatBackend: Send + Sync {
    fn chat<'a>(&'a self, req: ChatRequest<'a>, progress: ProgressFn<'a>) -> ChatFuture<'a>;
}
// ChatOutcome 新增：
pub reasoning_tokens: Option<u64>,
```
- `LlmClient::new(cfg, idle_timeout)`：
  - reqwest client 不再設定整體 `.timeout`，只保留 connect timeout。
  - `idle_timeout` 存在 struct 裡。
  - `list_models` 自己包一層 `tokio::time::timeout(idle_timeout)`。
- request body：
  - 一律帶 `stream: true`、`stream_options.include_usage: true`。
  - `reasoning_effort` 是 `Some(s)` 時才加入 `"reasoning_effort": s`。
- 等 header 和讀每一個 `resp.chunk()` 都各自包 `tokio::time::timeout(idle)`。逾時回傳 `LlmError::Timeout`。
- 回應的 `content-type` 以 `application/json` 開頭時，整個 body 交給原本的非串流解析，同樣受閒置 timeout 保護。
- `pub(crate) struct StreamAccumulator`：
  - `fn push_line(&mut self, line: &str, progress: ProgressFn) -> Result<bool, LlmError>`：回傳 true 代表讀到 `[DONE]`。
  - `fn finish(self) -> Result<ChatOutcome, LlmError>`。
  - 規則依 spec §5：
    - 不是 `data:` 開頭的行一律忽略。
    - tool_calls 依 `index` 合併。
    - 每個 reasoning delta 呼叫一次 `progress(Thinking)`。
    - 每個 content 或 tool_calls delta 呼叫一次 `progress(Writing)`。
    - 從 `timings.cache_n` 讀 cache 命中數。
    - usage 讀 `prompt_tokens`、`completion_tokens`、`completion_tokens_details.reasoning_tokens`。
  - `finish` 的判斷：沒有 `finish_reason` 時，回傳 `BadResponse("stream ended early")`。
  - 位元組切成行的方式：自己保留一個緩衝區，以 `\n` 切行，去掉行尾的 `\r`；收到 EOF 時，緩衝區剩下的內容也當成最後一行處理。
- `testing.rs`：
  - `ScriptedBackend` 新增 `pub efforts: Mutex<Vec<Option<String>>>`。
  - 每次 `chat` 都依序呼叫 `progress(Thinking)`、`progress(Writing)` 各一次。
  - `PanickingBackend` 跟著改成新的簽名。

- [ ] **Step 1：寫失敗的測試**（`src/llm.rs` tests；SSE 測試資料照 Strata 實際格式寫，參考 spec §5）
  - `stream_accumulates_parallel_tool_calls`：
    - 輸入：兩個 tool call，arguments 分 4 段送；`finish_reason: "tool_calls"` 和 `timings.cache_n: 300` 在同一個 chunk；最後一個 chunk 是 `choices: []` 加上 usage `{prompt_tokens: 290, completion_tokens: 87, completion_tokens_details: {reasoning_tokens: 32}}`；結尾是 `[DONE]`。
    - 期望：2 個 call；arguments 分別是 `{"path":"src/a.py"}` 和 `{"path":"src/b.py"}`；`id` 正確；`cache_n == Some(300)`；`reasoning_tokens == Some(32)`；序列化後不含 `"reasoning"`。
  - `stream_reports_phases`：3 個 reasoning delta 加 2 個 content delta，期望 progress 收到 `[Thinking, Thinking, Thinking, Writing, Writing]`，`content == "hi"`。
  - `stream_without_finish_reason_is_error`：只有 content delta 就 EOF，期望 `BadResponse`，且訊息包含 `"ended early"`。
  - `stream_finish_without_done_is_ok`：有 `finish_reason` 但沒有 `[DONE]`，期望 `Ok`。
  - `missing_usage_is_zero`：沒有 usage chunk，期望 `prompt_tokens == 0`、`reasoning_tokens == None`。
  - `client_parses_sse_response`（wiremock）：`set_body_raw(sse_text, "text/event-stream")`，期望與累積器單元測試的結果相同。
  - `client_falls_back_to_json`：保留既有的 `parses_tool_calls_and_drops_reasoning`，回應維持 `set_body_json`。
  - `sends_stream_and_reasoning_effort`：用 `body_partial_json({"stream": true, "stream_options": {"include_usage": true}, "reasoning_effort": "low"})` 加上 `.expect(1)` 驗證請求內容。
  - `omits_reasoning_effort_when_none`：用自訂 matcher 檢查 body 沒有 `reasoning_effort` 這個 key。
  - `idle_timeout_while_streaming`：
    - 用 `tokio::net::TcpListener` 自己寫一個 server：回 `200` 和 `content-type: text/event-stream`，送出一行 reasoning delta 之後 sleep 3 秒。
    - client 的 idle 設為 300ms。
    - 期望：`Timeout`，而且總耗時小於 2 秒。
  - 保留既有的 timeout、unreachable、blackhole、HTTP error 測試，只需改成新的呼叫方式。
- [ ] **Step 2：執行 `cargo test llm::`**，預期失敗。
- [ ] **Step 3：實作 `ChatRequest`、`StreamAccumulator`、串流版 `complete`，以及 JSON fallback**，並把 harness 和 testing 改成新的簽名（harness 暫時傳 `reasoning_effort: None` 和 `&|_| {}`）。
- [ ] **Step 4：`cargo test`** 全部通過，`tests/mcp_e2e.rs` 透過 JSON fallback 不需修改。
- [ ] **Step 5：Commit**：`feat(llm): streaming chat with idle timeout and reasoning_effort`

### Task 4: 進度、任務層級的上限與 thinking 參數

**Files:** Create `src/progress.rs`（並在 `src/lib.rs` 宣告）；Modify `src/harness.rs`、`src/manager.rs`、`src/report.rs`（`format_duration`、`format_tokens` 改成 `pub`）

**Interfaces (Produces):**
```rust
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "detail")]
pub enum Phase { #[default] Queued, Starting, ModelThinking, ModelWriting, Tool(String), Verify }

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub phase: Phase,
    pub model_turns: u32,        // 請求開始時就加 1
    pub tool_calls: u32,
    pub max_tool_calls: u32,
    pub verify_attempts: u32,
    pub max_verify_attempts: u32,
    pub started_at: u64,         // unix 秒；0 表示尚未開始
    pub timeout_secs: u64,
    pub context_tokens: u64,     // 上一輪的 prompt_tokens
    pub turn_output_tokens: u64, // 本輪收到的 delta 數，每輪開始時歸零
    pub last_tool: Option<String>,
}

#[derive(Clone)]
pub struct ProgressSink(Arc<tokio::sync::watch::Sender<Progress>>);
impl ProgressSink {
    pub fn new(initial: Progress) -> (Self, tokio::sync::watch::Receiver<Progress>);
    pub fn update(&self, f: impl FnOnce(&mut Progress));   // send_modify
    pub fn get(&self) -> Progress;
}
```
- `TaskInput` 新增：`reasoning_effort: Option<String>`、`max_tool_calls: u32`、`timeout_secs: u64`。harness 的上限檢查與時間預算一律改用這兩個欄位；`limits` 只用來取 `max_verify_attempts`。
- `run_task(..., cancel, progress: ProgressSink)`。
- harness 更新進度的時機：
  - **每次 chat 之前**：`model_turns += 1`，`phase = ModelThinking`，`turn_output_tokens = 0`。
  - **串流回呼**：`Thinking` 設成 `ModelThinking`，`Writing` 設成 `ModelWriting`，每次都 `turn_output_tokens += 1`。
  - **chat 之後**：`context_tokens = prompt_tokens`。
  - **每次 dispatch 之前**：
    - `phase = Tool(label)`，`last_tool = Some(label)`。
    - `label` 的格式：args 裡有字串 `path` 時為 `name + " " + path`，否則只有 `name`。
    - `tool_calls` 同步更新。
  - **verify 之前**：`phase = Verify`，`verify_attempts` 同步更新。
- 請求帶出 `reasoning_effort: input.reasoning_effort.as_deref()`。
- `DelegateRequest` 新增：`reasoning: Option<String>`、`max_tool_calls: Option<u32>`、`timeout_secs: Option<u64>`。
- `pub fn effective_limits(req_calls: Option<u32>, req_secs: Option<u64>, limits: &Limits) -> (u32, u64)`：
  - tool calls 夾在 `1..=limits.max_tool_calls`。
  - 秒數夾在 `60..=limits.task_timeout_secs`；如果 config 的上限本身小於 60，就以 config 為準。
  - 沒有傳入時，直接使用 config 的值。
- `pub fn effective_reasoning(req: Option<&str>, config: &str) -> Option<String>`：
  - 有傳入任務層級的值就用它。
  - 否則 config 非空時用 config 的值。
  - config 是空字串時回傳 `None`。
- manager 的 `Handle` 新增 `progress: watch::Receiver<Progress>`。`delegate` 建立 sink，初始值為 `Phase::Queued`，並把上限也填進去。拿到 project lock 之後，設 `phase = Starting`、`started_at = now_secs()`。
- 在這個 task 裡，manager 的 `wait` 和 `active` 回傳的 `TaskState` 先不填 progress。進度要等 Task 6 才寫進 `TaskState`；這裡先用 `TaskManager::progress(&self, id) -> Option<Progress>` 讓測試讀得到。

- [ ] **Step 1：寫失敗的測試**
  - `effective_limits_clamps`（manager.rs）：limits 設為 `(40, 1800)`。
    - `(None, None)` → `(40, 1800)`
    - `(Some(0), Some(5))` → `(1, 60)`
    - `(Some(99), Some(99999))` → `(40, 1800)`
    - `(Some(15), Some(600))` → `(15, 600)`
  - `effective_reasoning_rules`：
    - `(Some("low"), "medium")` → `Some("low")`
    - `(None, "medium")` → `Some("medium")`
    - `(None, "")` → `None`
  - `task_reasoning_reaches_backend`（harness）：`TaskInput.reasoning_effort = Some("low")`，期望 `backend.efforts` 全部是 `Some("low")`。
  - `task_tool_limit_is_used`（harness）：`max_tool_calls = 2`，腳本先 3 次 read_file 再 finish，期望狀態是 `GaveUp`、只發出 2 次請求。
  - `progress_tracks_turns_and_tools`（harness）：
    - 腳本：edit_file 之後 finish（verify `exit 0`）。
    - 期望：結束時 `model_turns == 2`、`tool_calls == 2`、`verify_attempts == 1`、`last_tool == Some("edit_file src/a.txt")`、`turn_output_tokens == 2`。最後這個值來自 ScriptedBackend 每輪各觸發一次 Thinking 和 Writing。
  - `queued_task_shows_queued_phase`（manager）：同一個專案連續送出兩個任務，backend 加延遲。期望第二個任務的 `progress(id).phase == Phase::Queued`，第一個任務的 `started_at > 0`。
- [ ] **Step 2：執行測試**，預期失敗。
- [ ] **Step 3：實作。**
- [ ] **Step 4：`cargo test`** 通過。
- [ ] **Step 5：Commit**：`feat: live progress, per-task limits and reasoning level`

### Task 5: 接近上限的提醒、撞上限後跑 verify、新的回報格式

**Files:** Modify `src/harness.rs`、`src/report.rs`

**Interfaces:**
- Consumes: `Progress`、`TaskInput` 的新欄位（Task 4）。
- Produces:
  - `RunStats` 的欄位改為：
    ```rust
    pub struct RunStats {
        pub model_turns: u32, pub tool_calls: u32, pub max_tool_calls: u32,
        pub verify_attempts: u32, pub max_verify_attempts: u32, pub elapsed: Duration,
        pub peak_context: u64, pub completion_tokens: u64,
        pub reasoning_tokens: Option<u64>,   // 任一輪有回報就是 Some，數值為加總
        pub reasoning_effort: Option<String>,
    }
    ```
    原本的 `prompt_tokens` 欄位移除。
  - `pub enum VerifyContext { Normal, AfterToolLimit, TimeLimit }`。`render` 新增 `ctx: VerifyContext` 參數。verify 那一行的規則：
    - `AfterToolLimit` 加上已跑過 verify：在 `passed` 或 `FAILED (...)` 後面加上 ` (run after the tool-call limit)`。
    - `TimeLimit` 加上有設定 verify：`` verify: `cmd` not run (task time limit reached) ``。
  - 原本的 `rounds:` 那一行換成兩行：
    - `work: {model_turns} model turns, {tool_calls}/{max_tool_calls} tool calls, {verify_attempts}/{max_verify_attempts} verify attempts, {duration}`
    - `local model: reasoning {effort 或 "default"}, peak context {k} tokens, output {k} tokens` 後面接 ` (reasoning {k})`，只有在 `reasoning_tokens` 是 Some 時才加這段。
  - `pub fn limit_reminder(tool_calls: u32, max_calls: u32, elapsed: Duration, timeout: Duration) -> Option<String>`：
    - 觸發條件：`max_calls - tool_calls <= max(3, max_calls / 8)`，或 `elapsed >= timeout * 4 / 5`。
    - 內容：`Only {n} tool calls left (about {m} minutes). Stop exploring: make the remaining edits now and call finish.`
    - `m` 為剩餘分鐘，無條件進位，最小是 1。
  - harness 的行為：
    - **提醒**：每一輪的 tool 結果都推進 messages 之後，如果還沒提醒過，而且 `limit_reminder` 回傳 Some，就推入一則 user 訊息，並把 `reminded` 設為 true。
    - **停止原因**：`Run` 新增 `stop: Option<StopReason>`，`enum StopReason { ToolLimit, TimeLimit }`，在兩個 GaveUp 分支裡設定。
    - **撞上 tool call 上限時**：在 `run_task` 裡，於 `finalize` 之前做以下判斷，最後依 `stop` 對應到 `VerifyContext`：
      - 狀態是 `GaveUp`，停止原因是 `ToolLimit`，有設定 verify，而且 `compute_changes(...)` 不為空：
      - 就跑一次 verify：時間是剩餘時間，最少 60 秒；可取消；`verify_attempts += 1`；結果寫進 `last_verify`。

- [ ] **Step 1：寫失敗的測試**
  - `render_new_work_lines`（report.rs）：
    - stats：`model_turns 30`、`tool_calls 40/40`、`verify 1/3`、`192s`、`peak_context 46_300`、`completion_tokens 40_600`、`reasoning_tokens Some(31_200)`、`reasoning_effort Some("medium")`。
    - 期望包含 `work: 30 model turns, 40/40 tool calls, 1/3 verify attempts, 3m12s`。
    - 期望包含 `local model: reasoning medium, peak context 46.3k tokens, output 40.6k tokens (reasoning 31.2k)`。
    - 期望不含 `rounds:`。
  - `render_omits_reasoning_when_unknown`：`reasoning_tokens None`、`reasoning_effort None`。期望包含 `reasoning default`，並以 `output 40.6k tokens` 結尾，後面沒有括號。
  - `render_after_tool_limit_and_time_limit`：
    - `AfterToolLimit` 加上通過的 verify：期望包含 `passed (run after the tool-call limit)`。
    - `TimeLimit` 加上沒跑的 verify：期望包含 `not run (task time limit reached)`。
  - `limit_reminder_thresholds`：
    - `(34, 40, 1min, 30min)` → `None`
    - `(35, 40, ..)` → `Some`，內容包含 `Only 5 tool calls left`
    - `(0, 40, 24min, 30min)` → `Some`，內容包含 `about 6 minutes`
    - `(0, 10, 0, 30min)`：剩 10 次大於門檻 3，期望 `None`。
  - `reminder_appended_once_and_history_append_only`（harness）：
    - 設定：`max_tool_calls = 6`，腳本是 5 次 read_file 再 finish。
    - 期望：所有請求中，提醒訊息只出現在一則 user 訊息裡。
    - 期望：每一次請求的 messages，都是下一次請求 messages 的前綴（沿用既有 `history_is_append_only` 的寫法）。
  - `tool_limit_with_changes_runs_verify`：
    - 設定：`max_tool_calls = 2`，腳本是 edit_file、read_file、read_file，verify 為 `exit 0`。
    - 期望：狀態 `GaveUp`、report 包含 `passed (run after the tool-call limit)`、`verify_attempts == 1`。
  - `tool_limit_without_changes_skips_verify`：腳本只有 read_file，期望 report 包含 `not run`，而且不包含 `after the tool-call limit`。
- [ ] **Step 2：執行測試**，預期失敗。
- [ ] **Step 3：實作。**
- [ ] **Step 4：`cargo test`** 通過，並修正 `report.rs` 既有測試的 `stats()`。
- [ ] **Step 5：Commit**：`feat(harness): limit reminder, verify after tool limit, clearer report`

### Task 6: heartbeat、外部任務、cancel 結果

**Files:** Modify `src/store.rs`、`src/manager.rs`

**Interfaces:**
- Consumes: `ProgressSink` 和 `Handle.progress`（Task 4）。
- Produces:
  - `TaskState` 新增 `#[serde(default)] pub heartbeat_at: u64` 和 `#[serde(default, skip_serializing_if = "Option::is_none")] pub progress: Option<Progress>`。
  - `pub const HEARTBEAT_SECS: u64 = 15; pub const STALE_SECS: u64 = 60;`（放在 store.rs）
  - `pub fn is_stale(s: &TaskState, now: u64) -> bool`：條件是任務未結束，而且 `now.saturating_sub(s.heartbeat_at) > STALE_SECS`。
  - `impl TaskStore { pub fn interrupt(&self, s: TaskState) -> io::Result<TaskState> }`：
    - 把原本 `load_foreign` 裡標成 interrupted 的那段邏輯（報告文字不變）搬過來。
    - 寫回磁碟後，回傳新的 state。
  - manager 的寫入一律集中由 `Inner::persist(&self, slot: &std::sync::Mutex<TaskState>, f: impl FnOnce(&mut TaskState))` 處理：
    - 在鎖內先修改 state，再 `save`，最後 `tx.send`。
    - 原本的 `publish` 改成呼叫它。
  - heartbeat：
    - `delegate` 時另外 spawn 一個 ticker，每 `HEARTBEAT_SECS` 執行一次 `persist`。
    - 每次執行時，在同一把鎖內先檢查任務是否已經結束：已經結束就不寫並結束 ticker；否則設 `heartbeat_at = now`、`progress = Some(sink.get())`。
    - 每次狀態改變時也要更新 `heartbeat_at`。
    - 測試時，可以透過 `TaskManager::with_heartbeat(Duration)` 把間隔調短。
  - `wait` 和 `active` 回傳 unfinished 的 state 時，要把 `progress` 填上記憶體裡最新的值。
  - `load_foreign`：
    - heartbeat 過期時：`store.interrupt(state)`。
    - heartbeat 新鮮時：原樣回傳。
  - 外部任務的等待：如果 `wait` 要等的任務不在這個 process 的記憶體裡，而且 heartbeat 新鮮，就每 1 秒讀一次磁碟，直到任務結束、heartbeat 過期，或 `wait_secs` 到期。
  - cancel：
    ```rust
    pub enum CancelOutcome { AlreadyFinished(TaskState), Stopped(TaskState), Stopping, OtherSession }
    pub async fn cancel(&self, id: &str) -> Result<CancelOutcome, String>
    ```
    - 任務在這個 process 裡，而且已經結束：回傳 `AlreadyFinished`。
    - 任務在這個 process 裡，而且未結束：取消它，再用 `wait(id, 10)` 等；等到結束回 `Stopped`，沒等到回 `Stopping`。
    - 任務不在這個 process 裡：
      - 已經結束：回 `AlreadyFinished`。
      - heartbeat 新鮮：回 `OtherSession`。
      - heartbeat 過期：先 `interrupt`，再回 `AlreadyFinished`。
      - 找不到這個 id：回 `Err`。

- [ ] **Step 1：寫失敗的測試**
  - `old_state_without_heartbeat_loads_and_is_stale`（store.rs）：把一份不含新欄位的舊 JSON 寫進 state.json，期望讀得進來、`heartbeat_at == 0`、`is_stale(.., now_secs())` 為 true。
  - `fresh_foreign_task_is_not_interrupted`（manager）：
    - 準備：手動 `store.save` 一個 running 狀態的 state，`heartbeat_at = now_secs()`。
    - 期望：`mgr.wait(id, 0)` 的狀態仍是 `Running`，磁碟上也沒有被改寫。
  - `stale_foreign_task_is_interrupted`：沿用既有的 `foreign_running_state_is_interrupted`，改成 `heartbeat_at = now - 120`。
  - `await_foreign_task_until_it_finishes`：
    - 準備：存入一個 heartbeat 新鮮的 running state；另外 spawn 一個背景工作，1.5 秒後把它改成 success，並附上 report `"done"`。
    - 期望：`mgr.wait(id, 10)` 在 5 秒內回傳 `Success`。
  - `heartbeat_never_overwrites_finished_state`：
    - 設定：`with_heartbeat(50ms)`，backend 延遲 300ms；腳本是 finish，沒有 verify。
    - 等任務結束後再 sleep 200ms。
    - 期望：磁碟上的 state 仍是 `Success`，而且 `heartbeat_at > 0`。
  - `heartbeat_persists_progress`：
    - 設定：`with_heartbeat(50ms)`，backend 延遲 500ms。
    - 在任務跑到一半時讀磁碟。
    - 期望：`progress.is_some()`、`heartbeat_at` 在 2 秒內，而且 phase 是 `ModelThinking` 或 `ModelWriting`。
  - cancel 的四種情況：
    - `cancel_finished_reports_status`：任務已結束，期望 `AlreadyFinished`，狀態是 `Success`。
    - `cancel_running_stops`：沿用既有的 `cancel_running_task`，期望 `Stopped`，狀態是 `Cancelled`。
    - `cancel_fresh_foreign_is_other_session`：期望 `OtherSession`。
    - `cancel_stale_foreign_marks_interrupted`：期望 `AlreadyFinished`，狀態是 `Interrupted`。
- [ ] **Step 2：執行測試**，預期失敗。
- [ ] **Step 3：實作。**
- [ ] **Step 4：`cargo test`** 通過。
- [ ] **Step 5：Commit**：`fix(manager): heartbeat-based liveness, cross-session await, honest cancel`

### Task 7: MCP 介面（server.rs）

**Files:** Modify `src/server.rs`、`src/progress.rs`、`tests/mcp_e2e.rs`

**Interfaces:**
- Consumes: Task 4 和 Task 6 產出的 manager API。
- Produces:
  - `#[derive(Deserialize, JsonSchema)] #[serde(rename_all = "lowercase")] pub enum Reasoning { None, Low, Medium, High }`，附 `as_str()`。
  - `DelegateParams` 新增 `reasoning: Option<Reasoning>`、`max_tool_calls: Option<u32>`、`timeout_secs: Option<u64>`。三者的 doc comment 都會成為工具說明，要寫清楚 spec §4 的建議，以及 `none` 不建議使用。
  - `progress.rs` 新增：
    - `pub fn state_text(s: &TaskState, now: u64) -> String`：
      - 任務已結束時，回傳 report。
      - 未結束時，回傳 running 文字，格式照 spec §6 的範例。原本 `server.rs` 的 `state_text` 移到這裡。
      - 各行規則：
        - `now:` 依 phase 顯示：
          - `queued (another task is running in this project)`
          - `starting`
          - `model thinking ({k} tokens this turn)`
          - `model writing ({k} tokens this turn)`
          - `running tool {label}`
          - `running verify (attempt {verify_attempts})`
        - `progress: turn {model_turns}, tool calls {a}/{b}, verify {c}/{d}, {elapsed} of {timeout}`：時間用 `format_duration`；`started_at == 0` 時 elapsed 視為 0。
        - `context: {k} tokens`：只在大於 0 時顯示。
        - `last tool: …`：只在有值時顯示。
        - 結尾一行：``To wait without polling, run `llm-bridge wait {id}` as a background command (see the llm-bridge section in AGENTS.md / CLAUDE.md), or call await_task again.``
        - 沒有 progress 時，只顯示 `task`、`status` 和結尾那一行。
    - `pub fn status_line(s: &TaskState, now: u64) -> String`：格式為 `- {id} [{status}] {now 的文字} · tool calls {a}/{b} · {elapsed} · {任務敘述前 60 字}`。
  - `cancel_task` 的文字：
    - `AlreadyFinished`：`task: {id}\nstatus: {s}\nnote: already finished; nothing to cancel`，用一般結果回傳。
    - `Stopped`：回傳該任務的 report。
    - `Stopping`：`task: {id}\ncancel requested; still stopping`。
    - `OtherSession`：回錯誤，訊息為 `task '{id}' runs in another llm-bridge session (another client); cancel it from there`。
  - `bridge_status`：每個任務一行，使用 `status_line`。
  - `tool_handler` 的 `instructions` 改成：
    > Delegates coding work to a local model to save cloud quota.
    > Good fits: clear, local implementation tasks. Put the definition of done in `task` and known files/symbols in `files`.
    > Size it: `reasoning: "low"` and a smaller `max_tool_calls` for small, fully specified changes; default `medium`; `high` only for tricky logic; avoid `none`.
    > If the result says status: running, wait without polling: run `llm-bridge wait <task_id>` as a background command (see AGENTS.md / CLAUDE.md), or call await_task.
    > The report is compact on purpose: spot-check with `git diff` on the listed files.
    > If the change is wrong, call revert_task, or fix it yourself.

- [ ] **Step 1：寫失敗的測試**
  - `running_text_shows_progress`（progress.rs）：
    - progress：`phase ModelThinking`、`turn_output_tokens 2100`、`model_turns 18`、`tool calls 23/40`、`verify 1/3`、`started_at = now - 372`、`timeout 1800`、`context 46_300`、`last_tool Some("edit_file a.dart")`。
    - 期望包含以下各行：
      - `now: model thinking (2.1k tokens this turn)`
      - `progress: turn 18, tool calls 23/40, verify 1/3, 6m12s of 30m00s`
      - `context: 46.3k tokens`
      - `last tool: edit_file a.dart`
      - `` run `llm-bridge wait `` 加上 task id
  - `queued_text`：期望包含 `queued (another task is running in this project)`。
  - `finished_text_is_report`：期望回傳的就是 report 本身。
  - e2e（`tests/mcp_e2e.rs`）：
    - `e2e_delegate_accepts_new_params`：帶 `reasoning: "low"`、`max_tool_calls: 5`、`timeout_secs: 120`。期望 mock 收到的 body 包含 `"reasoning_effort":"low"`（用 `body_partial_json`），任務成功。
    - `e2e_cancel_finished_task`：任務完成後呼叫 cancel_task。期望不是 error，文字包含 `nothing to cancel`。
    - 既有的 `e2e_await_after_running`：改為檢查 running 文字包含 `llm-bridge wait`。
- [ ] **Step 2：執行測試**，預期失敗。
- [ ] **Step 3：實作。**
- [ ] **Step 4：`cargo test`** 通過。
- [ ] **Step 5：Commit**：`feat(server): task sizing params, progress text, honest cancel`

### Task 8: `llm-bridge wait` 子指令

**Files:** Create `src/wait.rs`（並在 `src/lib.rs` 宣告）、`tests/wait_cli.rs`；Modify `src/main.rs`

**Interfaces:**
- Consumes: `TaskStore::load`、`is_stale`、`TaskStore::interrupt`（Task 6）、`progress::state_text`（Task 7）。
- Produces:
  - `pub enum WaitEnd { Finished(TaskState), TimedOut(TaskState) }`
  - `pub fn wait_on_disk(store: &TaskStore, id: &str, poll: Duration, timeout: Option<Duration>) -> Result<WaitEnd, String>`，以同步方式執行：
    - 第一次讀取就得到 `Ok(None)`：回 `Err("unknown task id '{id}'")`。
    - 之後讀取發生錯誤或得到 None：視為暫時性問題，下一輪再讀。
    - 任務已結束：回 `Finished`。
    - heartbeat 過期：先 `interrupt`，再回 `Finished`。
    - 超過 timeout：回 `TimedOut`，附上最後一次讀到的 state。
  - `Command::Wait { task_id: String, #[arg(long)] timeout_secs: Option<u64> }`：
    - 用 `config::data_dir()` 建立 `TaskStore`，poll 間隔 2 秒。
    - `Finished`：用 `println!` 印出 `state_text`，exit 0。
    - `TimedOut`：`println!` 印出 `state_text`（會是 running 文字），exit 3。
    - `Err`：用 `eprintln!` 印出錯誤，exit 2。
    - 測試要能縮短 poll 間隔：讀取 `LLM_BRIDGE_WAIT_POLL_MS` 這個環境變數，只供測試使用，不寫進文件。
  - 終端機提示的判斷維持只套用在 `None`（沒有子指令）的情況。

- [ ] **Step 1：寫失敗的測試**（`tests/wait_cli.rs`，執行真的 binary，`LLM_BRIDGE_DATA_DIR` 指到 tempdir，poll 設 50ms）
  - 準備測試資料時，直接寫入 state.json，`TaskState` 的 JSON 手寫，欄位照 Task 6。
  - `wait_prints_report_when_finished`：
    - 準備：先寫入 heartbeat 新鮮的 running state，用 `spawn` 啟動 binary，300ms 後把 state 改成 success、report 為 `"task: t1\nstatus: success"`。
    - 期望：exit 0，stdout 等於 report 加上換行。
  - `wait_is_silent_until_done`：同上，在改成 success 之前讀取 stdout pipe（用 thread 搭配 channel，設 200ms timeout），期望沒有任何資料。
  - `wait_stale_heartbeat_is_interrupted`：state 為 running，`heartbeat_at = now - 120`。期望 exit 0，stdout 包含 `status: interrupted`。
  - `wait_unknown_id_exits_2`：期望 exit 2，stderr 包含 `unknown task id`。
  - `wait_timeout_exits_3`：heartbeat 新鮮的 running state，加上 `--timeout-secs 1`。期望 exit 3，stdout 包含 `status: running`。
- [ ] **Step 2：執行 `cargo test --test wait_cli`**，預期失敗。
- [ ] **Step 3：實作。**
- [ ] **Step 4：`cargo test`** 通過。
- [ ] **Step 5：Commit**：`feat: llm-bridge wait <task_id> for background waiting`

### Task 9: init 的 guidance 與權限、文件

**Files:** Modify `src/init/markdown.rs`、`src/init/edit_json.rs`、`README.md`、`tests/init_cli.rs`（如有必要）

**Interfaces:**
- `edit_json.rs` 新增 `const WAIT_PERMISSION: &str = "Bash(llm-bridge wait:*)";`：
  - `claude_settings_add` 跟 `mcp__llm-bridge` 一起加入。
  - `claude_settings_remove` 一起移除。
- `guidance()` 的內容，`If the result says status: running` 那一條換成以下文字，其餘條目不變：
  ```
  - Size each task: pass `reasoning: "low"` and a smaller `max_tool_calls` (e.g. 15) for small, fully specified changes; keep the default (`medium`) otherwise; use `high` only for tricky logic. Avoid `none`.
  - If the result says `status: running`, wait without polling: run `llm-bridge wait <task_id>` as a background command. It prints the final report when the task ends.
    - Claude Code: Bash tool with `run_in_background: true`; you are notified when it exits.
    - Antigravity: `run_command` with `WaitMsBeforeAsync: 500`, then end your turn; you are woken when it exits.
    - Codex: `exec_command`, then `write_stdin` with empty `chars` and `yield_time_ms: 300000`; repeat until it exits.
    - Anything else: call `await_task` with the task id.
  ```
- README（中文）要更新的地方：
  - 新增「等待委派結果」一節：照搬 spec §12 的表格，並說明 `LLM_BRIDGE_DATA_DIR` 的注意事項。
  - 新增「thinking 等級」一節：放 spec §13 的實測表格；說明預設是 `medium`，以及這是行為改變。
  - 新增 `[env]` 的範例。
  - 新的回報格式範例。
  - 提醒已經設定過的專案，要重跑 `llm-bridge init` 才會更新 guidance 和權限。

- [ ] **Step 1：寫失敗的測試**
  - `claude_settings_adds_wait_permission`（edit_json.rs）：`permissions.allow` 同時包含 `mcp__llm-bridge` 和 `Bash(llm-bridge wait:*)`；跑第二次時不會重複加入。
  - `claude_settings_remove_drops_wait_permission`：原本有使用者自己加的 `Bash(ls)`；移除之後只剩 `Bash(ls)`。
  - `guidance_mentions_wait_per_client`（markdown.rs）：`guidance()` 必須包含 `llm-bridge wait <task_id>`、`run_in_background`、`WaitMsBeforeAsync`、`yield_time_ms: 300000`、`reasoning: "low"`。
  - 既有的 upsert 和 remove round-trip 測試必須照樣通過。
- [ ] **Step 2：執行測試**，預期失敗。
- [ ] **Step 3：實作，並更新 README。**
- [ ] **Step 4：`cargo test`** 通過；`cargo fmt --check` 和 `cargo clippy --all-targets -- -D warnings` 都要乾淨。
- [ ] **Step 5：Commit**：`feat(init): background-wait guidance and permission; docs`

### Task 10: 實機驗證（PR 之前）

**Files:** Modify `README.md`（寫入實測結果）

- [ ] **Step 1：確認 Strata 排隊時串流的行為。**
  - 做法：
    - 先送出一個長時間的串流請求（cron 題，不帶 `reasoning_effort`）。
    - 1 秒後再送出第二個串流請求（短題）。
  - 記錄：第二個請求要過多久才收到 header 和第一個 chunk。
  - 判斷：如果等待時間可能超過 600 秒，回報給使用者，討論閒置 timeout 要不要另外處理。
- [ ] **Step 2：安裝新版。** 執行 `cargo install --path .`，然後在 scratchpad 建一個暫時用的 git 專案（一個 Python 檔，verify 為 `python -m pytest -q`），在裡面跑 `llm-bridge init`。
- [ ] **Step 3：Claude Code 實測。** 執行 `claude -p`，請它委派一個小任務，並依照 guidance 在背景執行 `llm-bridge wait`。確認以下 4 件事：
  - 委派時有送出 `reasoning_effort`（看 Strata 的請求紀錄）。
  - 進度文字正確。
  - `wait` 在任務結束時返回。
  - 回報使用新格式。
- [ ] **Step 4：Codex 實測（`codex exec`）。** 同一個題目，額外記錄兩件事：
  - sandbox 能不能讀到 data dir。
  - 執行 `llm-bridge wait` 時會不會跳出核准提示。
- [ ] **Step 5：Antigravity 實測（`agy -p`）。** 同一個題目，記錄的項目跟 Codex 一樣。
- [ ] **Step 6：把三個 client 的實測結果寫進 README**，包括哪些地方需要使用者手動核准。需要核准的 client，如果有專案層級的設定可以免除核准，就回到 Task 9 補進 init，並附上測試。
- [ ] **Step 7：Commit**：`docs: real-run results for streaming, thinking level and background wait`
