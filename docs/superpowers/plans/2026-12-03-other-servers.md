# 支援 Strata 以外的 server 實作計畫

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `llm-bridge config` 能選 server 類型，依類型的能力表決定要不要送 `reasoning_effort` / `thinking_budget`，Strata 的請求內容維持不變。

**Architecture:** 新增 `ServerKind` 列舉和能力表（`src/server_kind.rs`）；`LlmConfig` 多三個鍵（`server`、`send_reasoning_effort`、`send_thinking_budget`）；`manager.rs` 一個單一入口 `request_fields` 決定送出的欄位，`delegate` 和 `continue_task` 都走它；`config` 子命令加類型選擇、`--server`、`sends:` 顯示。

**Tech Stack:** Rust、serde / toml / toml_edit、clap、wiremock（測試）。

**Spec:** `docs/superpowers/specs/2026-12-03-other-servers-design.md`

## Global Constraints

- 沒有 `server` 鍵的既有設定檔，行為等於 `strata`；選 Strata 時送出去的請求內容跟現在逐位元組一樣。
- 能力表每筆要標明來源；**只有 strata 的狀態是「實測」**，其餘一律「待測」。不得把「文件說支援」寫成「已驗證」。
- `config` 不會寫 `send_reasoning_effort` / `send_thinking_budget`，也不改 `reasoning_effort` / `thinking_budget`。
- `reasoning_effort = ""` 和 `thinking_budget = 0` 仍然表示不送，覆蓋鍵也蓋不過這兩個。
- `SavedInput.reasoning_effort` 存的是**未過濾**的等級；過濾只發生在組 `TaskInput` 的時候，用目前的設定。
- 寫檔規則不變：保留註解、CRLF、BOM、原子寫入、0600；API key 不得出現在任何輸出。
- 預設位址：strata `http://127.0.0.1:47831/v1`、ollama `http://127.0.0.1:11434/v1`、llamacpp `http://127.0.0.1:8080/v1`、lmstudio `http://127.0.0.1:1234/v1`、vllm `http://127.0.0.1:8000/v1`、other 無。
- 使用者看到的文字用繁體中文；程式識別字和 commit 訊息用英文。每個 commit 訊息結尾加 `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。
- 每個 task 結束前 `cargo test` 和 `cargo clippy --all-targets -- -D warnings` 都要過。

## Review Focus

1. `send_reasoning_effort = true` 但 `reasoning_effort = ""`（又沒有任務層級）：什麼都不送，覆蓋鍵不能繞過「空字串 = 不送」。→ Task 2
2. 設定檔裡 `server` 值不合法（打錯字、大小寫不對）：`--show`、`serve`、`config` 都報錯，訊息有檔案路徑和合法值，不能默默退回 strata。→ Task 1、3
3. 互動模式把類型改成 `other` 後在 base_url 按 Enter：不能保留舊的 Strata 位址，要重問。→ Task 4
4. Ollama 之類的 server 有幾十個模型：`/models` 提示要截斷；查不到（逾時、401）時不影響後面的流程，也不印出 key。→ Task 4
5. CRLF、帶 BOM、`server` 行已存在且有行尾註解的設定檔：寫入 `server` 後格式和註解都保留。→ Task 3

---

### Task 1: `ServerKind`、能力表、設定鍵

**Files:**
- Create: `src/server_kind.rs`
- Modify: `src/lib.rs`（加 `pub mod server_kind;`）、`src/config.rs`、`src/llm.rs`（測試用的 `cfg()` 補欄位）
- Test: `src/server_kind.rs`、`src/config.rs` 的 `#[cfg(test)]`

**Interfaces:**
- Produces（`src/server_kind.rs`）：
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
  #[serde(rename_all = "lowercase")]
  pub enum ServerKind { #[default] Strata, Ollama, Llamacpp, Lmstudio, Vllm, Other }
  pub struct Caps {
      pub default_base_url: Option<&'static str>,
      pub reasoning_effort: bool,
      pub thinking_budget: bool,
      pub status: &'static str, // 「實測」或「待測；…」
      pub note: &'static str,   // 啟動注意事項；沒有就是 ""
  }
  impl ServerKind {
      pub const ALL: [ServerKind; 6]; // 順序：strata, ollama, llamacpp, lmstudio, vllm, other
      pub fn as_str(self) -> &'static str; // "strata" … "other"
      pub fn caps(self) -> Caps;
  }
  impl std::str::FromStr for ServerKind { type Err = String; } // 錯誤訊息列出六個合法值
  ```
- Produces（`src/config.rs`，`LlmConfig` 新欄位與方法）：
  ```rust
  pub server: ServerKind,                    // 預設 Strata
  pub send_reasoning_effort: Option<bool>,   // 預設 None
  pub send_thinking_budget: Option<bool>,    // 預設 None
  impl LlmConfig {
      pub fn sends_reasoning_effort(&self) -> bool; // 覆蓋值，否則能力表
      pub fn sends_thinking_budget(&self) -> bool;
      pub fn sends_line(&self) -> String; // "sends: reasoning_effort=yes, thinking_budget=no"
  }
  ```

- [ ] **Step 1: 寫失敗的測試**

  `src/server_kind.rs`：
  - `caps_table_matches_the_spec`：六筆各自斷言 `default_base_url`（other 為 `None`）、`reasoning_effort` / `thinking_budget`（strata 兩個 `true`，其餘五個全 `false`）。
  - `only_strata_is_marked_tested`：`ALL` 裡 `status.starts_with("實測")` 的恰好一筆且是 `Strata`；其他每筆 `status` 含「待測」。
  - `startup_notes`：llamacpp 的 `note` 含 `--jinja`；lmstudio 含 `0.3.6`；vllm 含 `tool calling`；strata 的 `note` 為空。
  - `from_str_roundtrip_and_error`：`ALL` 每個 `as_str()` 能 parse 回自己；`"nope".parse::<ServerKind>()` 的錯誤同時含 `llamacpp` 和 `lmstudio`；`"Ollama"`（大小寫不同）也是錯誤。

  `src/config.rs`：
  - `server_defaults_to_strata`：檔案不存在、或 `[llm]` 沒有 `server` 鍵時，`llm.server == ServerKind::Strata`、兩個 `send_*` 為 `None`、`sends_reasoning_effort()` 和 `sends_thinking_budget()` 為 `true`。
  - `server_ollama_sends_nothing_by_default`：`server = "ollama"` → 兩個 `sends_*` 都 `false`，`sends_line()` 等於 `"sends: reasoning_effort=no, thinking_budget=no"`。
  - `overrides_win_both_ways`：ollama + `send_reasoning_effort = true` → 該項 `true`、另一項 `false`；strata + `send_thinking_budget = false` → 該項 `false`。
  - `unknown_server_is_an_error_naming_file_and_values`：`server = "nope"` → `Config::load_from` 的錯誤字串含檔案路徑、`llamacpp`。

- [ ] **Step 2: 跑測試，確認因為找不到 `ServerKind` 而失敗**

  Run: `cargo test --lib server_kind config:: 2>&1 | tail -20`（編譯錯誤也算失敗）

- [ ] **Step 3: 實作**
  - `src/server_kind.rs`：照上面的 Interfaces 與 Global Constraints 的位址，`caps()` 用 `match`；`status` 文字：strata `"實測"`；ollama `"待測；文件說支援 reasoning_effort"`；llamacpp `"待測；reasoning_effort 是否生效看版本"`；其餘 `"待測"`。`note` 照 spec 能力表「注意」欄（llamacpp 另含「預設埠以 `llama-server --help` 為準」）。
  - `LlmConfig` 加三個欄位和三個方法（`Option::unwrap_or(self.server.caps().…)`），`Default` 補值；`src/llm.rs` 測試的 `cfg()` 補上新欄位（用 `..LlmConfig::default()` 最省事）。

- [ ] **Step 4: 跑測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings`
  Expected: 全部 PASS

- [ ] **Step 5: Commit**

  ```bash
  git add src/server_kind.rs src/lib.rs src/config.rs src/llm.rs
  git commit -m "feat: server kinds, capability table and the [llm] server keys"
  ```

---

### Task 2: 送不送推理欄位的單一入口

**Files:**
- Modify: `src/manager.rs`（`delegate`、`continue_task`、新函式）、`src/server.rs`（`reasoning` 參數說明）
- Test: `src/manager.rs` 的 `#[cfg(test)]`、`tests/mcp_e2e.rs`

**Interfaces:**
- Consumes: Task 1 的 `LlmConfig::sends_reasoning_effort()` / `sends_thinking_budget()`；現有 `effective_reasoning`、`effective_thinking_budget`。
- Produces（`src/manager.rs`）：
  ```rust
  /// (reasoning_effort, thinking_budget) to put on this task's requests.
  pub fn request_fields(llm: &LlmConfig, requested: Option<&str>) -> (Option<String>, Option<u32>)
  ```
  規則：`level = effective_reasoning(requested, &llm.reasoning_effort)`；effort = `level` 且 `sends_reasoning_effort()`；budget = `sends_thinking_budget()` 且 `effective_thinking_budget(level, llm.thinking_budget)` 有值（budget 看的是 `level`，不是 effort 有沒有送）。

- [ ] **Step 1: 寫失敗的測試**

  `src/manager.rs`：
  - `request_fields_rules`：用 `LlmConfig { server, send_reasoning_effort, send_thinking_budget, reasoning_effort, thinking_budget, ..Default::default() }` 逐列斷言（左：設定與任務層級；右：結果）
    - strata，`Some("low")` → `(Some("low"), Some(4096))`；strata，`None` → `(Some("medium"), Some(4096))`
    - strata，`Some("high")` → `(Some("high"), None)`；`Some("none")` → `(Some("none"), None)`
    - strata，`thinking_budget = 0`，`Some("low")` → `(Some("low"), None)`
    - ollama，`Some("low")` → `(None, None)`
    - ollama + `send_reasoning_effort = Some(true)`，`Some("low")` → `(Some("low"), None)`
    - ollama + `send_thinking_budget = Some(true)`，`Some("low")` → `(None, Some(4096))`
    - strata + `send_reasoning_effort = Some(false)`，`Some("low")` → `(None, Some(4096))`
    - ollama + `send_reasoning_effort = Some(true)` + `reasoning_effort = ""`，`None` → `(None, None)`；同設定、`Some("low")` → `(Some("low"), None)`（Review Focus 1）
  - `delegate_on_ollama_sends_no_reasoning_fields`：`env` 換成 ollama 設定，`DelegateRequest { reasoning: Some("low".into()), .. }`，跑完後 `ScriptedBackend.efforts` 與 `.budgets` 全是 `None`。
  - `continue_after_switching_server_follows_the_current_config`：strata manager 派任務（`reasoning: Some("low")`，`limited(…, 1)` 讓它 `GaveUp`），斷言 `efforts[0] == Some("low")`、`budgets[0] == Some(4096)`；用同一個 `store`（`e.store.clone()`）新建一個 ollama 設定、另一個 `ScriptedBackend` 的 `TaskManager`，`continue_task`，斷言新 backend 的 `efforts`、`budgets` 全是 `None`；再斷言 `store.load_input(&id)` 的 `reasoning_effort` 仍是 `Some("low")`（沒被過濾掉）。

  `tests/mcp_e2e.rs`：把 `start()` 改成 `start_with(extra_llm: &str)`（`extra_llm` 接在 `[llm]` 的 `base_url` 行後面；`start()` 呼叫 `start_with("")`），新增：
  - `e2e_strata_requests_keep_reasoning_fields`：預設設定、`reasoning: "low"`，每個 chat 請求本文 `reasoning_effort == "low"` 且 `thinking_budget == 4096`。
  - `e2e_ollama_requests_carry_no_reasoning_fields`：`server = "ollama"`、`reasoning: "low"`，每個 chat 請求本文都沒有 `reasoning_effort` 和 `thinking_budget` 這兩個鍵；報告含 `reasoning default`。
  - `e2e_ollama_override_sends_effort_only`：`server = "ollama"` 加 `send_reasoning_effort = true`，每個 chat 請求有 `reasoning_effort == "low"`，沒有 `thinking_budget`。

- [ ] **Step 2: 跑測試確認失敗**

  Run: `cargo test request_fields ollama continue_after_switching 2>&1 | tail -20`
  Expected: 編譯失敗（`request_fields` 不存在）或 e2e 斷言失敗

- [ ] **Step 3: 實作 `request_fields`，並改接兩個呼叫點**
  - `delegate`：`SavedInput.reasoning_effort` 仍存 `effective_reasoning(…)` 的結果；`TaskInput.reasoning_effort` 與 `.thinking_budget` 改用 `request_fields(&self.inner.config.llm, req.reasoning.as_deref())`。
  - `continue_task`：用 `request_fields(&self.inner.config.llm, saved.reasoning_effort.as_deref())`。
  - `src/server.rs`：`delegate_task` 的 `reasoning` 參數說明加一句「server 不接受這個欄位時會被忽略」（英文，跟該處其他說明同風格）。

- [ ] **Step 4: 跑全部測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings`
  Expected: 全部 PASS（包含既有的 `e2e_delegate_accepts_new_params`，證明 Strata 不變）

- [ ] **Step 5: Commit**

  ```bash
  git add src/manager.rs src/server.rs tests/mcp_e2e.rs
  git commit -m "feat: decide which reasoning fields to send per server kind"
  ```

---

### Task 3: `config --server`、寫入、`--show`、換 server 提醒

**Files:**
- Modify: `src/config_edit.rs`、`src/config_cmd.rs`（`run`、`show_text`、`USAGE`）、`src/main.rs`（`Config` 子命令的旗標與說明文字）
- Test: `src/config_edit.rs`、`tests/config_cli.rs`

**Interfaces:**
- Consumes: Task 1 的 `ServerKind`（`FromStr`、`as_str`、`caps`）、`LlmConfig::sends_line`。
- Produces:
  - `LlmEdits` 新欄位 `pub server: Option<ServerKind>`；`is_empty()` 把它算進去；`apply_llm_edits` 寫入 `[llm].server = "<as_str>"`（用既有 `set_str`，保留行尾註解）。
  - `config_cmd.rs`（私有）：`fn resolve_server_edit(current: &LlmConfig, edits: &mut LlmEdits) -> Result<Option<String>, String>`：`edits.server` 為 `Some(k)` 且 `k != current.server` 且 `edits.base_url` 為 `None` 時，把 `base_url` 設成 `k.caps().default_base_url` 並回傳一行說明（含新位址）；`k` 沒有預設位址（`other`）則回 `Err`，訊息要求加 `--base-url`。其他情況回 `Ok(None)`。
  - `show_text` 在 `base_url:` 前多印 `server: <類型>`，最後多印 `cfg.sends_line()`。

- [ ] **Step 1: 寫失敗的測試**

  `src/config_edit.rs`（沿用既有 `edits()` 輔助函式，補上 `server: None` 欄位）：
  - `server_is_written`：`apply_llm_edits(None, …server: Some(Ollama))` → `[llm].server == "ollama"`。
  - `server_only_edit_is_not_empty`：`LlmEdits { server: Some(..), ..Default::default() }.is_empty()` 為 `false`。
  - `existing_server_line_keeps_its_comment`：`"[llm]\nserver = \"strata\" # mine\n"` 改成 ollama 後含 `# mine`。
  - `crlf_and_bom_file_keeps_format_with_server`：`"\u{feff}[llm]\r\nmodel = \"x\"\r\n"` 加 `server` 後仍以 BOM 開頭、沒有裸的 `\n`（Review Focus 5）。

  `tests/config_cli.rs`（沿用 `run()`、`tmp()`；不可達的位址沿用 `http://127.0.0.1:9/v1`）：
  - `server_flag_is_written_and_shown`：`config --server ollama --base-url http://127.0.0.1:9/v1` → 檔案含 `server = "ollama"`；之後 `--show` 含 `server: ollama` 和 `sends: reasoning_effort=no, thinking_budget=no`。
  - `show_without_server_key_says_strata`：無檔案時 `--show` 含 `server: strata` 和 `sends: reasoning_effort=yes, thinking_budget=yes`。
  - `changing_type_resets_base_url`：先寫入 `base_url = http://10.0.0.5:47831/v1`，再 `config --server ollama` → 檔案的 `base_url` 是 `http://127.0.0.1:11434/v1`，stdout 提到新位址。
  - `explicit_base_url_beats_the_type_default`：同上但加 `--base-url http://10.0.0.9:11434/v1` → 用給的。
  - `same_type_keeps_a_custom_base_url`：檔案已有 `server = "ollama"` 和自訂 `base_url`；`config --server ollama` → `base_url` 不變。
  - `other_without_base_url_errors_and_writes_nothing`：`config --server other`（檔案不存在）→ 退出碼 1、stderr 含 `--base-url`、檔案不存在。
  - `other_with_base_url_is_written`。
  - `invalid_server_flag_exits_1_and_writes_nothing`：`--server nope` → 退出碼 1，stderr 含 `ollama`，檔案不存在。
  - `invalid_server_in_the_file_is_an_error`：檔案裡 `server = "Ollama"` → `config --show` 退出碼 1，stderr 含檔案名和 `llamacpp`（Review Focus 2）。
  - `saving_prints_the_restart_reminder`：stdout 含 `重開`。
  - `config_never_writes_the_override_keys`：`config --server ollama --base-url http://127.0.0.1:9/v1` 後，檔案不含 `send_reasoning_effort`、`send_thinking_budget`、`reasoning_effort`、`thinking_budget`。

- [ ] **Step 2: 跑測試確認失敗**

  Run: `cargo test --test config_cli && cargo test config_edit 2>&1 | tail -30`
  Expected: 編譯失敗或斷言失敗

- [ ] **Step 3: 實作**
  - `LlmEdits.server`、`apply_llm_edits` 如上；`main.rs` 與 `config_edit.rs` 測試裡所有 `LlmEdits { … }` 字面量補欄位。
  - `main.rs`：`Config` 子命令加 `#[arg(long)] server: Option<String>`，並把子命令說明從「Strata address…」改成泛用說法；`run_config` 在做任何事之前把字串用 `ServerKind::from_str` 轉成 `Option<ServerKind>`，失敗就回傳 `anyhow` 錯誤（訊息來自 `FromStr`，退出碼 1，不寫檔）。
  - `config_cmd::run`：算出 `edits` 後（旗標與互動兩條路徑都要）呼叫 `resolve_server_edit`；`Err` 印到 stderr、回 1；`Ok(Some(note))` 印到 `out`。存檔成功並印 `saved:` 之後印一行：`已經開著的 Claude Code / Codex 要重開，才會用新設定。`
  - `USAGE` 加 `--server <strata|ollama|llamacpp|lmstudio|vllm|other>` 一行。

- [ ] **Step 4: 跑全部測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings`
  Expected: 全部 PASS

- [ ] **Step 5: Commit**

  ```bash
  git add src/config_edit.rs src/config_cmd.rs src/main.rs tests/config_cli.rs
  git commit -m "feat(config): --server flag, server key, sends line and restart reminder"
  ```

---

### Task 4: 互動模式（類型選單、新題目順序、`/models` 提示）

**Files:**
- Modify: `src/config_cmd.rs`（取代 `prompt_edits`；`run` 的互動分支）
- Test: `src/config_cmd.rs` 的 `#[cfg(test)]`（既有的 `prompt_*` 測試改成新順序）

**Interfaces:**
- Consumes: Task 1 的 `ServerKind::ALL` / `caps()`；Task 3 的 `LlmEdits.server`、`resolve_server_edit`；現有 `check_connection(&LlmConfig) -> Result<Vec<String>, ConnectionError>`。
- Produces（`src/config_cmd.rs`）：
  ```rust
  /// server 類型 → base_url → API key。回傳 (已問到的編輯, 輸入是否已結束)。
  pub fn prompt_connection(current: &LlmConfig, input: &mut dyn BufRead, out: &mut dyn Write,
      read_secret: &mut dyn FnMut(&str) -> io::Result<String>) -> io::Result<(LlmEdits, bool)>;
  /// 問 model；`models` 是 /models 查到的清單（查不到為 None）。Enter 或輸入結束回 None。
  pub fn prompt_model(current_model: &str, models: Option<&[String]>, type_changed: bool,
      input: &mut dyn BufRead, out: &mut dyn Write) -> io::Result<Option<String>>;
  /// current 套上 edits 的 server / base_url / model / api_key（給 /models 查詢用）。
  fn merged_config(current: &LlmConfig, edits: &LlmEdits) -> LlmConfig;
  ```
  為什麼拆成兩個：`/models` 要在得到 base_url 和 key 之後才能打，而那是 async，`prompt_*` 保持同步才好測。

- [ ] **Step 1: 寫失敗的測試**（`prompt()` 輔助函式改成呼叫 `prompt_connection`；`typed` 依序回答「類型、base_url」，key 走 `secret`）
  - `enter_keeps_everything`：輸入 `"\n\n"`、key 空 → `(LlmEdits::default(), false)`。
  - `picking_a_type_sets_it_and_defaults_the_address`：目前 strata，輸入 `"2\n\n"` → `server == Some(Ollama)`、`base_url == Some("http://127.0.0.1:11434/v1")`；輸出裡 base_url 題目的括號是 `11434` 那個位址。
  - `picking_the_current_type_keeps_the_address`：輸入 `"1\n\n"` → `server == Some(Strata)`、`base_url == None`。
  - `typed_address_beats_the_type_default`：`"2\nhttp://h:1/v1\n"` → `base_url == Some("http://h:1/v1")`。
  - `other_needs_an_address`：`"6\n\nhttp://h:1/v1\n"` → 第一次 Enter 被拒（輸出含「必須」），最後 `base_url == Some("http://h:1/v1")`（Review Focus 3）。
  - `bad_menu_answer_asks_again`：`"9\nabc\n3\n\n"` → `server == Some(Llamacpp)`，輸出含錯誤提示。
  - `startup_notes_are_printed_for_three_types`：選 llamacpp 輸出含 `--jinja`；lmstudio 含 `0.3.6`；vllm 含 `tool calling`；選 ollama 和 strata 不含 `--jinja`。
  - `eof_at_the_first_question`：輸入空 → `(default, true)`，輸出不含 base_url 題目；`eof_after_the_address_skips_the_key_prompt`：`"1\nhttp://h:1/v1\n"` 後 EOF → `base_url` 有值、`api_key == None`、`read_secret` 呼叫 0 次。
  - `model_hint_lists_names_and_caps_at_twenty`：`prompt_model` 給 25 個名稱 → 輸出含前 20 個、不含第 21 個，且含總數 `25`（Review Focus 4）。
  - `model_hint_is_skipped_when_unknown`：`models = None` → 仍問 model，輸出不含「模型」清單提示；輸入 `"m\n"` 回 `Some("m")`；輸入空行回 `None`。
  - `model_warning_only_when_type_changed_and_missing`：`type_changed = true`、清單不含目前 model → 輸出含警告；`type_changed = false`、或清單含目前 model、或 `models = None` → 都沒有警告。
  - `merged_config_uses_new_address_and_key`：edits 的 `base_url`、`api_key` 蓋過 current。

- [ ] **Step 2: 跑測試確認失敗**

  Run: `cargo test config_cmd 2>&1 | tail -30`
  Expected: 編譯失敗（新函式不存在）

- [ ] **Step 3: 實作**
  - `prompt_connection`：選單印 `ServerKind::ALL` 的編號、`as_str()` 與目前類型標記；只接受 1–6 的數字，Enter 保留，其他重問；選到的類型與目前不同時，base_url 的預設括號顯示新類型的預設位址，Enter 就把它存進 `edits.base_url`；`other` 沒有預設位址，Enter 要重問；輸入有效位址的處理沿用現有的 `validate_base_url`。選到 `Llamacpp`、`Vllm`、`Lmstudio` 時印該類型的 `caps().note`。選單與題目文字（繁體中文）由實作者決定。
  - `prompt_model`：清單提示格式與 `MAX_MODELS_SHOWN = 20` 常數由實作者決定，超過時要顯示總數。
  - `run` 的互動分支：`prompt_connection` → 若輸入沒結束，用 `merged_config` 呼叫 `check_connection`（忽略錯誤、不印錯誤內容）→ `prompt_model`（`type_changed` = `edits.server` 為 `Some(k)` 且 `k != current.llm.server`）→ 設 `edits.model`。其後的 `resolve_server_edit`、寫檔、存檔後檢查沿用 Task 3。
  - 移除舊的 `prompt_edits`，更新既有 `prompt_*` 測試。

- [ ] **Step 4: 跑全部測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings`
  Expected: 全部 PASS

- [ ] **Step 5: 手動確認一次互動流程**

  Run: `LLM_BRIDGE_CONFIG=<暫存檔> cargo run -- config`（Windows PowerShell：先 `$env:LLM_BRIDGE_CONFIG = "<暫存檔>"`），依序選 `2`、Enter、Enter（key）、Enter（model）。
  Expected: 題目順序為類型 → base_url（預設 `11434`）→ key → model；檔案寫入 `server = "ollama"` 和 11434 的 `base_url`；印出重開提醒。

- [ ] **Step 6: Commit**

  ```bash
  git add src/config_cmd.rs
  git commit -m "feat(config): interactive server type menu and model hint"
  ```

---

### Task 5: `bridge_status` 的 `sends:` 行與連線錯誤文字

**Files:**
- Modify: `src/server.rs`（`bridge_status`）、`src/manager.rs`（`TaskManager::llm_config`）、`src/llm.rs`（`LlmError::Unreachable` 訊息）
- Test: `tests/mcp_e2e.rs`、`src/llm.rs`

**Interfaces:**
- Consumes: Task 1 的 `LlmConfig::sends_line()`、Task 2 的 `start_with`。
- Produces: `impl TaskManager { pub fn llm_config(&self) -> &LlmConfig }`。

- [ ] **Step 1: 寫失敗的測試**
  - `e2e_bridge_status_shows_what_is_sent`（`tests/mcp_e2e.rs`）：預設設定 → 輸出含 `sends: reasoning_effort=yes, thinking_budget=yes`；`start_with("server = \"ollama\"")` → 含 `sends: reasoning_effort=no, thinking_budget=no`。
  - `unreachable_server_is_clear_error`（`src/llm.rs`，既有）加兩條斷言：訊息含 `is the server running?`、不含 `Strata`。

- [ ] **Step 2: 跑測試確認失敗**

  Run: `cargo test e2e_bridge_status unreachable_server_is_clear_error 2>&1 | tail -20`

- [ ] **Step 3: 實作**：`bridge_status` 在 `local model:` 行之後加 `sends_line()`（透過 `self.manager.llm_config()`）；`Unreachable` 訊息改成 `(is the server running?)`。

- [ ] **Step 4: 跑全部測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings`

- [ ] **Step 5: Commit**

  ```bash
  git add src/server.rs src/manager.rs src/llm.rs tests/mcp_e2e.rs
  git commit -m "feat: bridge_status shows what is sent; neutral unreachable message"
  ```

---

### Task 6: 文件、範例設定、版本

**Files:**
- Modify: `README.md`、`examples/config.toml`、`Cargo.toml`（`version = "0.2.0"`）、`Cargo.lock`

沒有新行為，驗證靠建置和人工對照。

- [ ] **Step 1: `examples/config.toml`**：在 `[llm]` 加三個註解掉的鍵 `# server = "strata"`（註解列出合法值）、`# send_reasoning_effort = true`、`# send_thinking_budget = true`，並說明「不設 = 用能力表」。`base_url` 那行的註解仍提醒預設位址依類型而定。

- [ ] **Step 2: `README.md`**
  - 「設定」一節（約第 56–66 行）：改成四個值（server 類型、base_url、key、model）和新的題目順序；補 `--server` 範例；說明存檔後已經開著的 Claude Code / Codex 要重開。
  - 新增「接其他 server」一節（放在「thinking 等級」之前）：Task 1 能力表的六列，含「測試狀態」欄，只有 Strata 寫「實測」；說明「不送」是沒把握、不是確定不行；兩個覆蓋鍵的用法；llama.cpp 要加 `--jinja`；`local model: reasoning default` 代表沒送這個欄位；歡迎回報測試結果。
  - 「thinking 等級」一節第 109 行附近的「server 不接受這個欄位時設成 `""`」改成指向新一節。
  - 「疑難排解」第一條的「確認 Strata 連得上」改成「確認 server 連得上」。

- [ ] **Step 3: 版本**：`Cargo.toml` 改 `0.2.0`；`cargo build` 讓 `Cargo.lock` 跟著更新。發版步驟（打 tag）不在這個計畫裡做，照 README 的「發版」，由使用者決定時機。

- [ ] **Step 4: 驗證**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings`
  Expected: 全部 PASS；手動對照 README 表格與 `server_kind.rs` 的能力表一致（位址、送不送、狀態）。

- [ ] **Step 5: Commit**

  ```bash
  git add README.md examples/config.toml Cargo.toml Cargo.lock
  git commit -m "docs: other servers section, example keys, bump to 0.2.0"
  ```

---

## 收尾

- 開 PR 時，依 `CLAUDE.md` 的 spec 封存規則，在同一個 PR 把 spec 的狀態行改成 `狀態：已實作（PR #N，YYYY-MM-DD）`，先填入實際的 PR 編號（先開 PR 取得編號，再補一個 commit 推上去）。
- 無法自動驗證：任何 Strata 以外的真實 server。表裡「待測」的每一筆要使用者之後手動測。

## Self-review

- **Spec 覆蓋：** §1 設定鍵 → Task 1；§2 能力表 → Task 1；§3 單一入口、continue 用目前設定、`reasoning` 說明 → Task 2；§4 互動、旗標、寫入、`--show`、`bridge_status`、重開提醒 → Task 3、4、5；§5 錯誤文字、README、example、版本 → Task 5、6。驗證段的每一項都對得到測試（能力表、`request_fields`、wiremock 請求本文、接續、`config` 各項、不認得的 `server`）。
- **型別一致：** `ServerKind`、`Caps`、`LlmConfig::sends_*`、`request_fields`、`LlmEdits.server`、`resolve_server_edit`、`prompt_connection` / `prompt_model` / `merged_config`、`start_with`、`TaskManager::llm_config` 在各 task 的名稱一致。
- **已知取捨：** `request_fields` 的 `requested` 參數在 `continue_task` 傳的是存下來的等級；存的是 `None`（當時設定為 `""` 且任務沒指定）而目前設定有值時，會套用目前的值，這符合 spec「用目前的設定」。
