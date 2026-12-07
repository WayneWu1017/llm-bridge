# 支援 Basalt 與每個任務指定地端模型 實作計畫

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 新增 `basalt` server 類型（送 `reasoning_budget_tokens`），讓 `delegate_task` 能用選填的 `model` 參數指定地端模型；不支援依請求換模型的引擎要明確拒絕。

**Architecture:** 能力表（`src/server_kind.rs`）多兩欄 `budget_field`、`model_switch`，`[llm].model_switch` 可覆蓋。模型名稱改成跟著每個請求走：`ChatRequest.model`、`TaskInput.model`、`SavedInput.model`。`delegate` 與 `continue_task` 在任務開始前呼叫同一個 `TaskManager::resolve_model` 做驗證（能力表 → `/v1/models` 名單）。報告的 `local model:` 行顯示實際模型與引擎類型。

**Tech Stack:** Rust、serde、clap、tokio、wiremock（測試）。

**Spec:** `docs/superpowers/specs/2026-12-07-basalt-and-model-switching-design.md`

## Global Constraints

- 選 Strata（或沒有 `server` 鍵）且沒傳 `model` 時，送出去的請求本文跟現在逐位元組一樣（`model` 欄位的值也是設定檔的 `model`）。
- 能力表每筆標明來源：只有 Strata 是「實測」；basalt 是「部分實測」（`reasoning_effort`、`reasoning_budget_tokens` 已測，換模型只有文件，待測）；其餘「待測」。不得把「文件說支援」寫成「已驗證」。
- 能換模型（`model_switch`）：strata 否、basalt 是、ollama / llamacpp / lmstudio / vllm / other 一律否。
- 預設位址：basalt `http://127.0.0.1:8080/v1`，其餘不變。
- 引擎不能換模型時，傳不同的 `model` 回明確錯誤，**不得默默忽略**；`model` 沒傳、空白、或等於設定檔的 `model` 時不報錯，也不呼叫 `/v1/models`。
- `config` 子命令不會寫 `model_switch`；`send_thinking_budget` 的意思不變（只決定送不送，送哪個鍵由類型決定）。
- `continue_task` 沒有 `model` 參數，沿用任務存下來的模型名稱。
- 程式識別字、錯誤訊息和 commit 訊息用英文；README 與 `config` 互動文字用繁體中文。每個 commit 訊息結尾加 `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。
- 不改 `Cargo.toml` 版本（發版由 release workflow 處理，spec 建議的 `0.4.0` 在發版時決定）。
- 每個 task 結束前 `cargo test` 和 `cargo clippy --all-targets -- -D warnings` 都要過。

## Review Focus

1. 傳了 `model`、但等於設定檔的 `model`，而引擎不能換（例如 Strata）：不報錯、不打 `/v1/models`。→ Task 4
2. `model` 是空字串或只有空白、前後有空白（`" qwen4 "`）：空的當沒傳；前後空白去掉再比對；大小寫不同（`Qwen4`）視為不在名單內。→ Task 4
3. 要換模型但 `/v1/models` 打不到或逾時：回錯誤，而且**不能留下一個 queued 的任務**（驗證必須在存任務狀態之前）。→ Task 4
4. `continue_task`：設定檔後來改成不能換的引擎、而任務存的模型不同；或存的模型已不在名單：回錯誤，任務狀態與 `runs` 都不變。→ Task 4
5. 舊的 `input.json`（沒有 `model` 欄位）接續時用目前設定檔的模型，不報錯。→ Task 3

---

### Task 1: `Basalt` 類型、能力表新欄位、`model_switch` 覆蓋

**Files:**
- Modify: `src/server_kind.rs`、`src/config.rs`、`src/config_cmd.rs`（選單提示）、`tests/config_cli.rs`、`tests/mcp_e2e.rs`
- Test: 上述檔案既有的 `#[cfg(test)]` 與 `tests/`

**Interfaces:**
- Produces（`src/server_kind.rs`）：
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum BudgetField { ThinkingBudget, ReasoningBudgetTokens }
  impl BudgetField { pub fn key(self) -> &'static str } // "thinking_budget" | "reasoning_budget_tokens"
  // Caps 新增：pub budget_field: BudgetField, pub model_switch: bool
  // ServerKind 新增變體 Basalt；ALL: [ServerKind; 7]，順序 strata, basalt, ollama, llamacpp, lmstudio, vllm, other；as_str() = "basalt"
  ```
- Produces（`src/config.rs`）：
  ```rust
  // LlmConfig 新欄位：pub model_switch: Option<bool>（預設 None）
  impl LlmConfig {
      pub fn switches_models(&self) -> bool;   // 覆蓋值，否則能力表
      pub fn switching_line(&self) -> String;  // "model switching: yes (server type table)" / "... (config override)"
  }
  // sends_line() 新格式：
  // "sends: reasoning_effort=yes, thinking_budget=yes (reasoning_budget_tokens), model switching=yes"
  // 括號只在「有送預算且鍵不是 thinking_budget」時出現；其他情況 "thinking_budget=yes" / "thinking_budget=no"
  ```

- [ ] **Step 1: 寫失敗的測試**
  - `server_kind.rs`：更新 `caps_table_matches_the_spec` 涵蓋七筆（basalt：位址 `http://127.0.0.1:8080/v1`、`reasoning_effort` 與 `thinking_budget` 皆 `true`、`budget_field == ReasoningBudgetTokens`、`model_switch == true`；strata：`ThinkingBudget`、`model_switch == false`；其餘五筆 `ThinkingBudget`、`model_switch == false`）。更新 `only_strata_is_marked_tested`（basalt 的 `status` 以「部分實測」開頭且含「待測」，不算「實測」）。新增 `budget_field_keys`（兩個鍵名）、`basalt_note_mentions_the_config_and_reloading`（`note` 含 `basalt_config.json`）。`from_str` 的錯誤訊息要列出 `basalt`。
  - `config.rs`：`model_switch_defaults_from_the_table`（strata → `switches_models() == false`；`server = "basalt"` → `true`）；`model_switch_override_wins_both_ways`（basalt + `model_switch = false` → `false`；strata + `model_switch = true` → `true`）；`switching_line_names_its_source`（無覆蓋含 `server type table`，有覆蓋含 `config override`）；更新既有 `sends_line` 的 `assert_eq!`：strata `"sends: reasoning_effort=yes, thinking_budget=yes, model switching=no"`、ollama `"sends: reasoning_effort=no, thinking_budget=no, model switching=no"`、basalt `"sends: reasoning_effort=yes, thinking_budget=yes (reasoning_budget_tokens), model switching=yes"`。
  - `config_cmd.rs` / `tests/config_cli.rs`：選單編號因為 basalt 排第二而位移，把依編號選類型的既有測試改成新編號；新增 `menu_lists_basalt_second` 與 `choosing_basalt_prints_its_note_and_resets_base_url`（輸出含 `basalt_config.json` 與 `http://127.0.0.1:8080/v1`）；`config_cli.rs` 裡列出 `config` 不會寫的鍵（`send_reasoning_effort`、`send_thinking_budget` 那一組）加上 `model_switch`；`--server basalt` 能寫入。

- [ ] **Step 2: 跑測試，確認失敗**

  Run: `cargo test 2>&1 | tail -30`（編譯錯誤也算失敗）

- [ ] **Step 3: 實作**
  - `BudgetField`、`Caps` 兩個新欄位、`ServerKind::Basalt`。basalt 的 `status`：`"部分實測：reasoning_effort 與 reasoning_budget_tokens 已測；換模型只有文件，待測"`；`note`：`"要換模型的話，每個模型都要寫進 basalt_config.json；Windows 上每次換模型都會重新載入"`。`untested` closure 補上 `budget_field: ThinkingBudget`、`model_switch: false`；strata 同。
  - `LlmConfig` 加 `model_switch`、`switches_models`、`switching_line`，改 `sends_line`。
  - `config_cmd.rs` 顯示「注意」的條件（目前只有 llamacpp / vllm / lmstudio）加上 `Basalt`。

- [ ] **Step 4: 跑測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings`
  Expected: 全部 PASS（`tests/mcp_e2e.rs` 的 `sends:` 斷言是 `contains`，新增的結尾不影響）

- [ ] **Step 5: Commit** — `feat: basalt server kind, model_switch capability and override`

---

### Task 2: 思考預算依類型選鍵

**Files:**
- Modify: `src/llm/client.rs`
- Test: `src/llm/tests.rs`、`tests/mcp_e2e.rs`

**Interfaces:**
- Consumes: Task 1 的 `BudgetField::key()`、`ServerKind::caps().budget_field`。
- Produces: `LlmClient` 新私有欄位 `budget_key: &'static str`，`LlmClient::new` 從 `cfg.server.caps().budget_field.key()` 取得；`complete` 用它當預算的鍵名。`ChatRequest.thinking_budget` 型別不變。

- [ ] **Step 1: 寫失敗的測試**
  - `llm/tests.rs`：`basalt_budget_is_sent_as_reasoning_budget_tokens`（`cfg` 的 `server = ServerKind::Basalt`，請求帶 `thinking_budget: Some(64)`；用現有的 `NoKey` matcher 與 `body_partial_json` 斷言本文有 `"reasoning_budget_tokens": 64`、沒有 `thinking_budget`）；`strata_budget_keeps_its_key`（Strata 仍是 `"thinking_budget": 4096`）。
  - `tests/mcp_e2e.rs`：`e2e_basalt_requests_use_reasoning_budget_tokens`（`start_with("server = \"basalt\"")`，`delegate_low`：每個本文 `reasoning_effort == "low"`、`reasoning_budget_tokens == 4096`、沒有 `thinking_budget`）；`e2e_other_with_budget_override_still_sends_thinking_budget`（`server = "other"` 加 `base_url` 已由 harness 提供、`send_thinking_budget = true`、`send_reasoning_effort = true`：本文有 `thinking_budget`）。

- [ ] **Step 2: 跑測試確認失敗**

  Run: `cargo test --lib llm:: 2>&1 | tail -15`

- [ ] **Step 3: 實作** `budget_key` 欄位與 `complete` 裡那一行（`body[self.budget_key] = budget.into()`）。

- [ ] **Step 4: 跑測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings`

- [ ] **Step 5: Commit** — `feat(llm): send the thinking budget under the server kind's key`

---

### Task 3: 模型名稱跟著請求走，報告顯示模型與引擎

**Files:**
- Modify: `src/llm/types.rs`、`src/llm/client.rs`、`src/harness/mod.rs`、`src/harness/run.rs`、`src/manager/start.rs`、`src/store/state.rs`、`src/report.rs`、`src/testing.rs`，以及所有組 `TaskInput` / `ChatRequest` / `RunStats` 的測試輔助函式（`src/harness/tests/mod.rs`、`deps.rs`、`run_check.rs`、`src/llm/tests.rs` 的 `req()`）
- Test: 上述各處的 `#[cfg(test)]`、`tests/mcp_e2e.rs`

**Interfaces:**
- Produces:
  ```rust
  // ChatRequest 新增：pub model: &'a str   — 請求本文的 "model" 值；LlmClient 不再自己存 model
  // TaskInput 新增：pub model: String, pub server: &'static str  — 這次 run 每個請求用的模型；ServerKind::as_str()
  // SavedInput 新增：#[serde(default)] pub model: Option<String>  — 解析後的名稱；舊檔沒有 → None
  // RunStats 新增：pub model: String, pub server: &'static str
  // ScriptedBackend 新增：pub models_used: Mutex<Vec<String>>  — 每個請求的 model，依序
  ```
- 此 task 內 `delegate` / `continue_task` 一律用 `config.llm.model`（換模型在 Task 4 才開）：`delegate` 存 `SavedInput.model = Some(<設定檔的 model>)`；`continue_task` 用 `saved.model.unwrap_or(<設定檔的 model>)`，並把解析結果寫回 `SavedInput.model`。

- [ ] **Step 1: 寫失敗的測試**
  - `llm/tests.rs`：`sends_the_requested_model_not_the_configured_one`（`cfg` 的 model 是 `iq3_s`，請求的 `model` 是 `qwen4`，wiremock `body_partial_json({"model": "qwen4"})` 命中）。
  - `store/tests.rs`：`saved_input_without_model_still_loads`（沒有 `model` 的 JSON 字串反序列化成功、`model == None`）；`saved_input_roundtrips_its_model`。
  - `report.rs`：既有斷言整行 `local model:` 的測試（`render_*`，以及用 `stats()` 輔助函式的）改成新格式，`stats()` 補 `model: "iq3_s".into()`、`server: "strata"`；期望值如 `local model: iq3_s (strata), reasoning low, peak context 41.2k tokens, output 3.1k tokens (reasoning 2.0k)`；新增 `render_names_the_model_and_server`（model `qwen4`、server `basalt` → 行以 `local model: qwen4 (basalt), reasoning ` 開頭，沒有 `reasoning_effort` 時仍是 `reasoning default`）。
  - `manager/tests/request.rs`：`delegate_names_the_configured_model_on_every_request`（`b.models_used` 全是設定檔的 model、`load_input(&id).model == Some(那個值)`）；`continue_without_a_saved_model_uses_the_config_model`（用 `store.save_input` 寫一個 `model: None` 的任務輸入，接續後 `models_used` 全是設定檔的 model，且 `load_input` 之後 `model == Some(設定檔的 model)`）——這是 Review Focus 5。
  - `tests/mcp_e2e.rs`：`e2e_strata_requests_keep_reasoning_fields` 加斷言每個本文 `b["model"] == "iq3_s"`；`e2e_delegate_accepts_new_params` 加斷言報告含 `local model: iq3_s (strata)`。

- [ ] **Step 2: 跑測試確認失敗**（編譯錯誤也算）

  Run: `cargo test 2>&1 | tail -30`

- [ ] **Step 3: 實作**
  - `ChatRequest.model`；`LlmClient` 移除 `model` 欄位，`complete` 用 `req.model`；`run.rs` 組請求時帶 `input.model`。
  - `TaskInput.model` / `server`；`start.rs` 兩處組 `TaskInput` 的地方照上面的規則填；`run_task` 把兩者放進 `RunStats`。
  - `render` 的 `local model:` 行改成 `local model: {model} ({server}), reasoning ...`，其餘不動。
  - `ScriptedBackend::chat` 把 `req.model` 記進 `models_used`。

- [ ] **Step 4: 跑測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings`

- [ ] **Step 5: Commit** — `feat: carry the model name on every request and show it in the report`

---

### Task 4: `delegate_task` 的 `model` 參數與驗證

**Files:**
- Modify: `src/llm/types.rs`、`src/llm/client.rs`、`src/testing.rs`、`src/manager/request.rs`、`src/manager/mod.rs`（re-export）、`src/manager/start.rs`、`src/server.rs`
- Create: `src/manager/tests/model.rs`（並在 `src/manager/tests/mod.rs` 加 `mod model;`）
- Test: `src/manager/tests/request.rs`、`src/manager/tests/model.rs`、`tests/mcp_e2e.rs`

**Interfaces:**
- Consumes: Task 1 的 `LlmConfig::switches_models()`；Task 3 的 `TaskInput.model`、`SavedInput.model`。
- Produces:
  ```rust
  // src/llm/types.rs
  pub type ModelsFuture<'a> = Pin<Box<dyn Future<Output = Result<Vec<String>, LlmError>> + Send + 'a>>;
  // ChatBackend 新增帶預設實作的方法：fn models<'a>(&'a self) -> ModelsFuture<'a>;
  //   預設回 Err(LlmError::BadResponse("this backend cannot list models".into()))；LlmClient 實作成呼叫 list_models()
  // src/testing.rs：ScriptedBackend 新增 pub models_calls: AtomicUsize、with_models(self, Vec<String>) -> Self，並覆寫 models()
  // src/manager/request.rs
  pub fn plan_model(llm: &LlmConfig, requested: Option<&str>) -> Result<Option<String>, String>;
  //   None / 空白 / 去空白後等於 llm.model → Ok(None)；不同且 !llm.switches_models() → Err；不同且能換 → Ok(Some(去空白的名稱))
  pub fn check_listed(name: &str, listed: &[String]) -> Result<(), String>; // 區分大小寫；Err 訊息列出 listed（以 ", " 連接）
  // DelegateRequest 新增：pub model: Option<String>
  // TaskManager（私有）：async fn resolve_model(&self, requested: Option<&str>) -> Result<String, String>
  //   plan_model → None 則回 config.llm.model；Some 則 5 秒逾時內 backend.models().await，再 check_listed
  // src/server.rs：DelegateParams 新增 pub model: Option<String>
  ```

- [ ] **Step 1: 寫失敗的測試**
  - `request.rs` 測試（純函式）：`plan_model_rules`——strata：`None`、`Some("")`、`Some("  ")`、`Some("iq3_s")`（預設 model）皆 `Ok(None)`；`Some("qwen4")` 為 `Err`，訊息含 `strata`；basalt（model 設 `flash-next`）：`Some(" qwen4 ")` → `Ok(Some("qwen4"))`、`Some("flash-next")` → `Ok(None)`；ollama + `model_switch = Some(true)` → `Ok(Some(..))`；basalt + `model_switch = Some(false)` → `Err`。`check_listed_rules`——在名單內 `Ok`；`"Qwen4"` 對 `["qwen4"]` 為 `Err`；`Err` 訊息含 `"flash-next, qwen4"`。
  - `model.rs`（manager 層，用 `ScriptedBackend::new(..).with_models(vec!["iq3_s".into(), "qwen4".into()])`）：
    - `delegate_with_a_listed_model_sends_it_on_every_request`：basalt、`model: Some("qwen4")` → `models_used` 全是 `qwen4`、`load_input(..).model == Some("qwen4")`、`models_calls == 1`。
    - `delegate_with_the_configured_model_never_lists_models`：strata、`model: Some("iq3_s")` → 成功、`models_calls == 0`（Review Focus 1）。
    - `delegate_rejects_a_switch_on_an_engine_that_cannot`：strata、`model: Some("qwen4")` → `Err` 含 `strata`；`b.requests()` 為空；資料目錄下找不到任何 `state.json`。
    - `delegate_rejects_an_unlisted_model_and_creates_no_task`：basalt、`model: Some("nope")` → `Err` 含 `iq3_s, qwen4`；資料目錄下找不到 `state.json`。
    - `delegate_fails_cleanly_when_models_cannot_be_listed`：basalt、後端沒設 `with_models` 且 `models()` 回 Err → `Err`；資料目錄下找不到 `state.json`（Review Focus 3）。
    - `continue_uses_the_saved_model_after_the_config_model_changed`：以 basalt 派 `model: Some("qwen4")` 的任務（`max_tool_calls` 1 讓它 `GaveUp`），再用另一個設定檔 model 為 `iq3_s`、同為 basalt 的 `TaskManager`（寫法同 `continue_after_switching_server_follows_the_current_config`）接續 → 新請求全是 `qwen4`。
    - `continue_refuses_when_the_engine_can_no_longer_switch`：同上但接續的 manager 是 strata → `Err` 含 `strata`；`load(&id)` 的 `runs` 與 `status` 與接續前相同（Review Focus 4）。
  - `tests/mcp_e2e.rs`：把 `start_with` 改成呼叫新的 `start_full(extra_llm, &[&str])`（`/v1/models` 的 id 清單可指定，`start_with` 傳 `["iq3_s"]`）。新增 `e2e_basalt_delegate_with_model_uses_it`（`server = "basalt"`、`model = "flash-next"`、清單 `["flash-next","qwen4"]`，`delegate_task` 傳 `"model": "qwen4"`：每個 chat 本文 `model == "qwen4"`，報告含 `local model: qwen4 (basalt)`）；`e2e_strata_rejects_a_different_model`（`is_error == true`，文字含 `strata`）；`e2e_unlisted_model_error_lists_the_names`（文字含 `flash-next, qwen4`）。

- [ ] **Step 2: 跑測試確認失敗**

  Run: `cargo test 2>&1 | tail -30`

- [ ] **Step 3: 實作**
  - 上面 Interfaces 的每一項。錯誤訊息：不能換 → `this server ({kind}) cannot switch models per task; change \`model\` in the llm-bridge config and restart the client`；不在名單 → `model '{name}' is not offered by the server; available: {list}`；列不出名單 → `cannot list the server's models: {reason}`（逾時用 `no answer within 5s`）。
  - `delegate`：`resolve_model` 放在 `ProjectConfig::load` 之後、`store.save(&state)` 之前；`SavedInput.model = Some(解析結果)`。`continue_task`：`resolve_model(saved.model.as_deref())` 放在 `load_input` 之後、`save_input` 與 `claim_run` 之前。
  - `server.rs`：`DelegateParams.model` 的說明文字：`Only set this when bridge_status says model switching is supported; naming a model other than the default on a server that cannot switch returns an error.`；`delegate_task` 把它放進 `DelegateRequest`。

- [ ] **Step 4: 跑測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings`

- [ ] **Step 5: Commit** — `feat: delegate_task takes a model, checked against the server's capabilities and model list`

---

### Task 5: `bridge_status` 顯示換模型支援

**Files:**
- Modify: `src/server.rs`
- Test: `tests/mcp_e2e.rs`

**Interfaces:**
- Consumes: Task 1 的 `LlmConfig::switching_line()`。
- Produces: `bridge_status` 輸出在 `sends:` 那行之後多兩行：`default model: <設定檔的 model>` 和 `switching_line()` 的結果，各一行。`models:` 清單照舊（可達時一律列出，比 spec 的「能換時才列」多，這是刻意的：Strata 的清單就是它載入的模型）。

- [ ] **Step 1: 寫失敗的測試**（`tests/mcp_e2e.rs`）
  - `e2e_bridge_status_shows_model_switching`：預設（strata）輸出含 `model switching: no (server type table)` 與 `default model: iq3_s`；`server = "basalt"` 且清單 `["flash-next","qwen4"]` 時含 `model switching: yes (server type table)` 與 `models: flash-next, qwen4`；`server = "ollama"` 加 `model_switch = true` 時含 `model switching: yes (config override)`。

- [ ] **Step 2: 跑測試確認失敗**

  Run: `cargo test --test mcp_e2e bridge_status 2>&1 | tail -15`

- [ ] **Step 3: 實作** 在 `bridge_status` 的 `format!` 加兩行。

- [ ] **Step 4: 跑測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings`

- [ ] **Step 5: Commit** — `feat(status): show whether the server can switch models per task`

---

### Task 6: README、範例設定、spec 狀態

**Files:**
- Modify: `README.md`、`examples/config.toml`、`src/server.rs`（`tool_handler` 的 `instructions` 加一句）、`docs/superpowers/specs/2026-12-07-basalt-and-model-switching-design.md`

- [ ] **Step 1: README**
  - 「接其他 server」那張表加 `basalt` 一列，並新增「思考預算的鍵」與「換模型」兩欄（basalt：`reasoning_budget_tokens`、是；其餘 `thinking_budget`、否；strata 是「否（實測：未載入的模型回 404）」，其餘「否（待測）」）；測試狀態欄 basalt 寫「部分實測」，並說明「只有 Strata 是完整實測」的那句話要同步改。
  - 新增「Basalt」短節：`basalt_config.json` 要把兩個模型都列進 `models` 並各給別名；bridge 設定範例（`server = "basalt"`、`model = "qwen4"`）；預算由 bridge 依 reasoning 等級送、不用另外在 Basalt 設定；`delegate_task` 的 `model` 用法與「不能換的引擎會回錯誤」；換模型的等待時間會算進任務耗時；兩個不同模型的任務同時跑會讓 Basalt 來回換載，測試時一次只跑一個模型。
  - 範例報告裡的 `local model:` 行（目前約第 253 行）改成新格式；說明 `reasoning default` 的那句保留。
  - 覆蓋鍵那一段加 `model_switch`。
- [ ] **Step 2:** `examples/config.toml` 加註解掉的 `# model_switch = true`（一行說明：覆蓋能力表）。`tool_handler` 的 `instructions` 加一句：`To compare local models, pass \`model\` to delegate_task, but only when bridge_status says model switching is supported.`
- [ ] **Step 3: spec 狀態**：開 PR 後，把 spec 狀態行改成 `狀態：已實作（PR #N，YYYY-MM-DD）`（先填 PR 編號，見 `CLAUDE.md`）；實作若偏離 spec，在 spec 對應段落補註。
- [ ] **Step 4:** Run: `cargo test && cargo clippy --all-targets -- -D warnings`
- [ ] **Step 5: Commit** — `docs: Basalt and per-task model selection`

---

### Task 7: 對真實的 Basalt 手動驗證（無法自動化）

**Files:** 不改程式；結果寫進 `src/server_kind.rs` 的 basalt 能力表、README 的 Basalt 一節，以及 spec §4.5 / §8 的對應段落（補上實測結果）。

這一步會啟動 Basalt 並載入模型（占用 GPU，Qwen4 約 24 秒、Flash-Next 的 pack 約 80 GB），**開始前先問使用者**。

- [ ] **Step 1:** 把 `D:\basalt\basalt-v0.7.1-windows-x64\basalt_config.json` 的 `models` 加上 `Qwen3.8-FN-UD-IQ2_XS.basalt`（別名由使用者決定，暫用 `flash-next`），啟動 `bin\basalt serve --config basalt_config.json`；`llm-bridge config --server basalt --model qwen4`。
- [ ] **Step 2:** 用 bridge 對同一個小專案各跑一個小任務：先 qwen4，再 `delegate_task` 帶 `model: "flash-next"`，再 qwen4。確認每次 Basalt 主控台出現 `[server] swap: ...`，報告的 `local model:` 行名稱正確。
- [ ] **Step 3（spec §4.5）:** 量換模型時「送出請求到收到 HTTP header」與「到第一個 token」各多久、Flash-Next 載入多久；和 `limits.request_timeout_secs` 比。header 要等到載完才來且超過逾時的話，**回報使用者決定**（調高設定值，或換模型時用不同的 header 逾時），不要自己改行為。
- [ ] **Step 4（spec §8.3）:** `curl http://127.0.0.1:8080/v1/models`，記下狀態欄位（`loaded` / `loading` / `unloaded`）的欄位名稱；若穩定存在，另開 PR 讓 `bridge_status` 一併顯示。
- [ ] **Step 5（spec §8.4）:** 切到 Strata（`llm-bridge config --server strata`），對 `delegate_task` 傳不同的 `model`，確認得到明確錯誤。
- [ ] **Step 6:** 依結果更新 basalt 能力表的 `status`（換模型改成「實測」才可以寫，且只在 Step 2 真的成功時）、README、`docs/reports/hardware-profiles.md` 引擎表的「依請求換模型」那格，開 PR。
