# llm-bridge Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 用 Rust 做一個 stdio MCP server（`llm-bridge`），讓雲端 coding agent 把寫 code 的任務委派給 Strata 上的地端 Qwen。Qwen 在受限的 harness 裡自己找 context、改檔、驗證，最後回傳精簡摘要給雲端。

**Architecture:** 單一執行檔，每個 client session 各起一個程序。對外是 rmcp MCP server（5 個工具）；對內每個任務跑一個背景 harness 迴圈：Qwen（OpenAI 相容 API，tool calling）⇄ 沙箱化的檔案工具 + codegraph（rmcp client 子程序）→ verify 指令 → 結果。任務狀態與還原快照存磁碟。

**Tech Stack:** Rust stable（edition 2024）、tokio、rmcp 3.12（server + client）、reqwest 0.13、serde/serde_json、schemars 1、ignore + grep-regex + grep-searcher、similar 3、directories 6、dunce、sha2、uuid（v7）、toml、tracing、anyhow/thiserror、tokio-util（CancellationToken）；測試用 tempfile、wiremock。

**Spec:** `docs/superpowers/specs/2026-11-30-local-llm-mcp-design.md`

## Global Constraints

- 平台：Windows 與 Linux 都要能 build、test、執行。CI 在 `windows-latest` 和 `ubuntu-latest` 跑 `cargo fmt --check`、`cargo clippy -- -D warnings`、`cargo test`。
- **stdout 只能輸出 MCP 協定內容。** 所有 log 用 `tracing` 寫到 stderr 和 log 檔。
- Strata 預設：`base_url = "http://127.0.0.1:47831/v1"`、`model = "iq3_s"`、`api_key = ""`。
- 預設上限：`max_tool_rounds = 40`、`max_verify_attempts = 3`、`task_timeout_secs = 1800`、`request_timeout_secs = 600`。單一工具結果上限 32,000 字元（約 8K token）。`read_file` 單次最多 400 行。`delegate_task` / `await_task` 的 `wait_secs` 預設 45。
- 回傳給雲端的 diff：總 diff ≤ 40 行才附上。verify 失敗時附輸出最後 30 行。
- 對話歷史只追加、不改寫前面的訊息（配合 Strata 的 prefix cache）。`reasoning_content` 不放回歷史，也不回傳給雲端。
- Qwen 不能執行任意指令。只有 server 依設定執行 verify：Windows `cmd /C <verify>`、Linux `sh -c <verify>`，cwd 為 project_root。
- 檔案操作限制在 `project_root` 內，拒絕 `.git/` 底下的路徑。`project_root` 必須是 git repo（含 `.git`）。
- 不自動 `git commit`、不自動 `codegraph init`。任何結局（success / verify_failed / gave_up / error / cancelled）都保留修改。
- 路徑：設定檔在 `directories::ProjectDirs::from("", "", "llm-bridge")` 的 `config_dir()/config.toml`；資料在 `data_local_dir()` 底下的 `tasks/` 與 `logs/`。環境變數 `LLM_BRIDGE_CONFIG`、`LLM_BRIDGE_DATA_DIR` 可覆蓋（測試隔離用）。
- codegraph 子程序要設 `CODEGRAPH_TELEMETRY=0`。

## Review Focus

1. **Qwen 送出壞掉的 tool call**（arguments 不是合法 JSON、工具名不存在、缺必填參數）→ 把錯誤文字當作 tool result 回給 Qwen，迴圈繼續，計入輪數；不能 panic 或讓整個任務失敗。（Task 10）
2. **CRLF 檔案**：Qwen 給的 `old_text` 是 LF 換行 → 仍要比對成功，寫回時保留 CRLF。（Task 5）
3. **路徑逃逸**：`../x`、絕對路徑、指向根目錄外的 symlink、`.git/config`，以及 Windows 的大小寫差異（`C:\Proj` 對 `c:\proj`）→ 一律拒絕或正確判斷，絕不能讀寫根目錄外的檔案。（Task 2）
4. **Strata 連不上或請求逾時** → 任務以 `error` 結束，附清楚訊息（「無法連線到 http://...」）。`bridge_status` 回報不可用，不能卡住。（Task 6、Task 10）
5. **二進位檔、非 UTF-8、超大檔案**：`read_file` / `grep` 遇到這類檔案時回傳清楚的錯誤或跳過，不 panic，也不把一大塊亂碼塞進 context。（Task 3）

---

## File Structure

```
Cargo.toml
.github/workflows/ci.yml
src/
  main.rs          # 初始化 tracing（stderr）、載入設定、啟動 MCP server（stdio）
  lib.rs           # 公開各模組，供整合測試使用
  config.rs        # Config / ProjectConfig 載入、路徑解析
  sandbox.rs       # Sandbox：專案根目錄內的路徑解析與檢查
  tools/
    mod.rs         # ToolError、truncate_output()
    read.rs        # read_file, list_dir
    grep.rs        # grep
    write.rs       # edit_file, create_file
  store.rs         # TaskStore / TaskRecorder：任務狀態、快照、revert
  llm.rs           # OpenAI 相容 chat client + ChatBackend trait
  codegraph.rs     # 偵測 codegraph、每個專案一個 MCP client、工具定義
  verify.rs        # 執行 verify 指令
  report.rs        # diffstat / diff / 結果文字格式
  prompt.rs        # Qwen 的 system prompt
  harness.rs       # 單一任務的 tool-calling 迴圈
  manager.rs       # TaskManager：背景任務、專案排隊、長輪詢、取消
  server.rs        # rmcp server：5 個 MCP 工具 + instructions
tests/
  mcp_e2e.rs       # 以子程序啟動 binary，用 rmcp client + wiremock 假 Strata 跑完整流程
README.md
```

---

### Task 1: 專案骨架、設定載入、CI

**Files:**
- Create: `Cargo.toml`、`src/main.rs`、`src/lib.rs`、`src/config.rs`、`.github/workflows/ci.yml`
- Test: `src/config.rs`（`#[cfg(test)]`）

**Interfaces:**
- Produces:
  - `pub struct Config { pub llm: LlmConfig, pub limits: Limits, pub codegraph: CodegraphConfig }`，全部 `#[serde(default)]`
  - `pub struct LlmConfig { pub base_url: String, pub model: String, pub api_key: String }`
  - `pub struct Limits { pub max_tool_rounds: u32, pub max_verify_attempts: u32, pub task_timeout_secs: u64, pub request_timeout_secs: u64 }`
  - `pub struct CodegraphConfig { pub command: String }`（`""` = 自動偵測，`"off"` = 停用）
  - `impl Config { pub fn load() -> anyhow::Result<Config>; pub fn load_from(path: &Path) -> anyhow::Result<Config> }`：檔案不存在就回傳預設值
  - `pub fn config_path() -> PathBuf`、`pub fn data_dir() -> PathBuf`（會先看 `LLM_BRIDGE_CONFIG` / `LLM_BRIDGE_DATA_DIR`）
  - `pub struct ProjectConfig { pub verify: Option<String> }`；`impl ProjectConfig { pub fn load(project_root: &Path) -> anyhow::Result<ProjectConfig> }`，讀 `<root>/.llm-bridge.toml`，不存在就回傳預設值

- [ ] **Step 1:** 執行 `cargo init --name llm-bridge`，把 Tech Stack 的 crate 加進 `Cargo.toml`（rmcp features：`server`、`client`、`macros`、`schemars`、`transport-io`、`transport-child-process`；reqwest features：`json`、`rustls`，不用 native-tls，Linux 才不需要 OpenSSL）。`main.rs` 先放一個空的 `#[tokio::main]`。執行 `cargo build`，預期成功。
- [ ] **Step 2: 寫失敗的測試**
  - `defaults_when_file_missing`：`load_from` 一個不存在的路徑，預期 `base_url == "http://127.0.0.1:47831/v1"`、`model == "iq3_s"`、`max_tool_rounds == 40`、`max_verify_attempts == 3`、`task_timeout_secs == 1800`、`request_timeout_secs == 600`、`codegraph.command == ""`。
  - `partial_file_overrides_only_given_fields`：檔案內容只有 `[llm]\nmodel = "x"`，預期 model 變成 `"x"`，其他欄位維持預設。
  - `project_config_reads_verify`：tempdir 裡寫 `.llm-bridge.toml`，內容 `verify = "cargo check"`，預期 `Some("cargo check")`；沒有這個檔案時預期 `None`。
- [ ] **Step 3:** 執行 `cargo test config`，預期 FAIL（還沒實作）。
- [ ] **Step 4:** 實作 `config.rs`。
- [ ] **Step 5:** 執行 `cargo test config`，預期 PASS。
- [ ] **Step 6:** 寫 `ci.yml`：matrix `[windows-latest, ubuntu-latest]`，跑 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`。
- [ ] **Step 7:** Commit：`feat: scaffold crate with config loading and CI`

### Task 2: Sandbox（路徑安全）

**Files:**
- Create: `src/sandbox.rs`

**Interfaces:**
- Produces:
  - `pub struct Sandbox { root: PathBuf }`
  - `pub fn Sandbox::new(project_root: &Path) -> Result<Sandbox, SandboxError>`：canonicalize 之後用 `dunce` 去掉 `\\?\`。必須存在 `.git`，否則回傳 `SandboxError::NotGitRepo`。
  - `pub fn root(&self) -> &Path`
  - `pub fn resolve(&self, rel: &str) -> Result<PathBuf, SandboxError>`：目標必須已存在
  - `pub fn resolve_new(&self, rel: &str) -> Result<PathBuf, SandboxError>`：目標可以不存在；往上找到第一個存在的祖先 canonicalize，再接回剩下的路徑
  - `pub fn relative(&self, abs: &Path) -> String`：回傳 `/` 分隔的相對路徑，用在顯示
  - `pub enum SandboxError { NotGitRepo, Escape(String), GitDir, NotFound(String), Io(std::io::Error) }`，Display 訊息要讓 Qwen 看得懂

- [ ] **Step 1: 寫失敗的測試**（tempdir 裡建 `.git/`、`src/a.rs`）
  - `rejects_non_git_root`
  - `resolves_relative_inside`：`resolve("src/a.rs")` 結果以 root 開頭
  - `rejects_parent_escape`：`resolve("../x")`、`resolve_new("src/../../x")` → `Escape`
  - `rejects_absolute_outside`：傳另一個 tempdir 的絕對路徑 → `Escape`
  - `rejects_git_dir`：`resolve(".git/config")`、`resolve_new(".git/hooks/x")` → `GitDir`
  - `resolve_new_allows_missing_file`：`resolve_new("src/new/b.rs")` → Ok
  - `#[cfg(unix)] rejects_symlink_escape`：`src/link` 指向 root 外的目錄，`resolve("src/link/f")` → `Escape`
  - `#[cfg(windows)] case_insensitive_root`：用大小寫不同的 root 字串建 Sandbox，`resolve("src/a.rs")` 仍成功
- [ ] **Step 2:** `cargo test sandbox`，預期 FAIL。
- [ ] **Step 3:** 實作。比對用 canonical 路徑做 `starts_with`。Windows 上比對前把兩邊轉小寫；任何 path component 等於 `.git` 就拒絕。
- [ ] **Step 4:** `cargo test sandbox`，預期 PASS。
- [ ] **Step 5:** Commit：`feat: add project sandbox for path resolution`

### Task 3: 唯讀工具（read_file、list_dir、grep）

**Files:**
- Create: `src/tools/mod.rs`、`src/tools/read.rs`、`src/tools/grep.rs`

**Interfaces:**
- Consumes: `Sandbox`（Task 2）
- Produces:
  - `pub enum ToolError { Sandbox(SandboxError), Binary(String), NotUnique { count: usize }, NotFound(String), Exists(String), Invalid(String), Io(std::io::Error) }`，Display 訊息是給 Qwen 看的
  - `pub const MAX_TOOL_OUTPUT_CHARS: usize = 32_000;`、`pub const MAX_READ_LINES: usize = 400;`
  - `pub fn truncate_output(s: String) -> String`：超過上限時截斷，並在結尾加 `\n…[truncated, N more chars]`
  - `pub fn read_file(sb: &Sandbox, path: &str, start_line: Option<usize>, end_line: Option<usize>) -> Result<String, ToolError>`：輸出帶行號（`{n:>5}│{line}`），行號從 1 開始。最多 400 行；不只 400 行時在結尾註明 `[showing lines a-b of N; use start_line to read more]`。
  - `pub fn list_dir(sb: &Sandbox, path: &str) -> Result<String, ToolError>`：只列一層，遵守 `.gitignore`（用 `ignore::WalkBuilder`，`max_depth(1)`），目錄名稱後面加 `/`，排序後輸出。
  - `pub fn grep(sb: &Sandbox, pattern: &str, path: Option<&str>, glob: Option<&str>) -> Result<String, ToolError>`：regex 搜尋，遵守 `.gitignore`，略過二進位檔。輸出格式 `rel/path:line: text`，最多 100 筆，超過要註明。

- [ ] **Step 1: 寫失敗的測試**
  - `read_file_numbers_lines`：3 行的檔案 → 輸出包含 `    1│` 和 `    3│`
  - `read_file_range`：`start_line=2, end_line=2` → 只有第 2 行
  - `read_file_caps_at_400_lines`：1000 行的檔案 → 輸出最後一行是 400，並包含 `of 1000`
  - `read_file_rejects_binary`：內含 `\0` 的檔案 → `ToolError::Binary`
  - `read_file_lossy_non_utf8`：內容是 Latin-1 bytes 的檔案 → Ok，用替代字元顯示，不 panic
  - `list_dir_respects_gitignore`：`.gitignore` 寫了 `target/` → 輸出不包含 `target/`，包含 `src/`
  - `grep_finds_matches_and_skips_ignored`：在 `src/` 找得到，`target/` 裡的同名內容不出現
  - `grep_caps_results`：200 處符合 → 輸出 100 筆，並註明有更多
  - `truncate_output_marks_cut`
- [ ] **Step 2:** `cargo test tools::`，預期 FAIL。
- [ ] **Step 3:** 實作。判斷二進位檔：前 8KB 內出現 `\0` 就當成二進位。
- [ ] **Step 4:** `cargo test tools::`，預期 PASS。
- [ ] **Step 5:** Commit：`feat: add read-only file tools for the local model`

### Task 4: TaskStore（任務狀態、快照、revert）

**Files:**
- Create: `src/store.rs`

**Interfaces:**
- Produces:
  - `pub type TaskId = String;`（`Uuid::now_v7().simple().to_string()`）
  - `pub enum TaskStatus { Queued, Running, Success, VerifyFailed, GaveUp, Error, Cancelled, Interrupted }`，serde 用 snake_case
  - `pub struct TaskState { pub id: TaskId, pub project_root: PathBuf, pub task: String, pub status: TaskStatus, pub report: Option<String>, pub pid: u32, pub created_at: u64 }`
  - `pub struct TaskStore { dir: PathBuf }`；`TaskStore::new(data_dir: &Path) -> io::Result<Self>`，實際目錄是 `data_dir/tasks`
  - `pub fn save(&self, s: &TaskState) -> io::Result<()>`：寫到 `<id>/state.json`，先寫暫存檔再 rename，確保原子性
  - `pub fn load(&self, id: &str) -> io::Result<Option<TaskState>>`
  - `pub fn recorder(&self, id: &str, project_root: &Path) -> io::Result<TaskRecorder>`
  - `pub struct TaskRecorder`（Clone，內部用 `Arc<Mutex<..>>`）
    - `pub fn before_write(&self, abs: &Path) -> io::Result<()>`：每個檔案只在第一次呼叫時記錄。檔案已存在就把原內容複製到 `<id>/snapshots/<n>`；不存在就記成新檔。manifest 存到 `<id>/manifest.json`：`[{ rel, existed, snapshot }]`
    - `pub fn finalize(&self) -> io::Result<()>`：記錄每個檔案目前的 sha256（檔案已被刪除就記 `None`）
    - `pub fn touched(&self) -> Vec<(PathBuf /*abs*/, bool /*existed*/, Option<Vec<u8>> /*original*/)>`：給 report 算 diff 用
  - `pub fn revert(&self, id: &str, force: bool) -> io::Result<RevertReport>`
  - `pub struct RevertReport { pub restored: Vec<String>, pub deleted: Vec<String>, pub skipped_conflicts: Vec<String> }`

- [ ] **Step 1: 寫失敗的測試**
  - `save_load_roundtrip`
  - `before_write_snapshots_once`：同一個檔案呼叫兩次，第二次呼叫前先改過內容 → revert 後還原成**第一次**記錄的內容
  - `revert_restores_and_deletes_new`：一個檔案被修改、一個是新建的 → revert 後 `restored` 和 `deleted` 各有一筆，檔案內容與原本一致，新建的檔案已刪除
  - `revert_skips_files_changed_after_finalize`：`finalize` 之後外部又改了檔案 → `skipped_conflicts` 包含它，內容維持外部改過的版本
  - `revert_force_overwrites_conflicts`：同上情境，`force=true` → 還原
- [ ] **Step 2:** `cargo test store`，預期 FAIL。
- [ ] **Step 3:** 實作。
- [ ] **Step 4:** `cargo test store`，預期 PASS。
- [ ] **Step 5:** Commit：`feat: add task store with snapshots and revert`

### Task 5: 寫入工具（edit_file、create_file）

**Files:**
- Create: `src/tools/write.rs`

**Interfaces:**
- Consumes: `Sandbox`、`ToolError`、`TaskRecorder::before_write`
- Produces:
  - `pub fn edit_file(sb: &Sandbox, rec: &TaskRecorder, path: &str, old_text: &str, new_text: &str) -> Result<String, ToolError>`：成功時回傳 `"edited {rel}: -{a} +{b} lines"`
  - `pub fn create_file(sb: &Sandbox, rec: &TaskRecorder, path: &str, content: &str) -> Result<String, ToolError>`：檔案已存在就回傳 `ToolError::Exists`；自動建立缺少的上層目錄

- [ ] **Step 1: 寫失敗的測試**
  - `edit_replaces_unique_match`
  - `edit_rejects_zero_matches`：`NotFound`，訊息提示先用 read_file 確認原文
  - `edit_rejects_multiple_matches`：`NotUnique { count: 2 }`，訊息提示加更多上下文
  - `edit_crlf_file_with_lf_old_text`：檔案用 `\r\n` 換行，`old_text`、`new_text` 用 `\n` → 比對成功，寫回後全檔仍是 `\r\n`，沒有混入單獨的 `\n`
  - `edit_calls_recorder_before_writing`：edit 之後 revert，內容回到原本
  - `create_rejects_existing`
  - `create_makes_parent_dirs`
  - `edit_rejects_escape`：`path = "../x"` → `ToolError::Sandbox`
- [ ] **Step 2:** `cargo test tools::write`，預期 FAIL。
- [ ] **Step 3:** 實作。檔案含 `\r\n` 時，先把 `old_text` / `new_text` 的 `\n` 轉成 `\r\n`（已經是 `\r\n` 的不重複轉）再比對與取代。
- [ ] **Step 4:** `cargo test tools::write`，預期 PASS。
- [ ] **Step 5:** Commit：`feat: add edit and create tools with snapshot recording`

### Task 6: LLM client（OpenAI 相容）

**Files:**
- Create: `src/llm.rs`

**Interfaces:**
- Consumes: `LlmConfig`、`Limits.request_timeout_secs`
- Produces:
  - `pub struct ChatMessage { pub role: String, pub content: Option<String>, pub tool_calls: Option<Vec<ToolCall>>, pub tool_call_id: Option<String> }`，加上 `system()`、`user()`、`tool_result(id, content)` 建構函式；序列化時略過 `None` 欄位
  - `pub struct ToolCall { pub id: String, #[serde(rename="type")] pub kind: String, pub function: FunctionCall }`、`pub struct FunctionCall { pub name: String, pub arguments: String }`
  - `pub struct ToolDef { pub name: String, pub description: String, pub parameters: serde_json::Value }`，序列化成 OpenAI 的 `{"type":"function","function":{...}}`
  - `pub struct ChatOutcome { pub message: ChatMessage /* role=assistant，不含 reasoning */, pub prompt_tokens: u64, pub completion_tokens: u64, pub cache_n: Option<u64> }`
  - `pub trait ChatBackend: Send + Sync { fn chat(&self, messages: &[ChatMessage], tools: &[ToolDef]) -> impl Future<Output = Result<ChatOutcome, LlmError>> + Send; }`
  - `pub struct LlmClient`；`LlmClient::new(cfg: &LlmConfig, request_timeout: Duration) -> Self`；`impl ChatBackend for LlmClient`；`pub async fn list_models(&self) -> Result<Vec<String>, LlmError>`
  - `pub enum LlmError { Unreachable(String /*url*/), Timeout, Http(u16, String), BadResponse(String) }`

- [ ] **Step 1: 寫失敗的測試**（用 wiremock）
  - `parses_tool_calls_and_drops_reasoning`：mock 回傳實測格式（`content: null`、`reasoning_content`、兩個 `tool_calls`、`timings.cache_n`）→ `message.tool_calls` 有 2 筆、序列化後的 message 不含 `reasoning_content`、`cache_n == Some(..)`
  - `sends_model_and_tools`：用 wiremock 的 body matcher 確認 request 裡有 `"model":"iq3_s"` 和 `"tools":[{"type":"function",...}]`
  - `unreachable_server_is_clear_error`：base_url 指到一個沒有人監聽的 port → `LlmError::Unreachable`，訊息裡包含該 URL
  - `timeout_maps_to_timeout`：mock 延遲 2 秒回應、client timeout 設 200ms → `LlmError::Timeout`
  - `list_models_reads_ids`
- [ ] **Step 2:** `cargo test llm`，預期 FAIL。
- [ ] **Step 3:** 實作。api_key 非空時才加 `Authorization: Bearer` header。
- [ ] **Step 4:** `cargo test llm`，預期 PASS。
- [ ] **Step 5:** Commit：`feat: add OpenAI-compatible chat client for Strata`

### Task 7: codegraph 整合

**Files:**
- Create: `src/codegraph.rs`

**Interfaces:**
- Consumes: `CodegraphConfig`、`ToolDef`
- Produces:
  - `pub fn detect_command(cfg: &CodegraphConfig) -> Option<PathBuf>`：`"off"` 回傳 `None`；非空字串就用那個路徑（檔案要存在）；空字串時自動偵測：先找 PATH 上的 `codegraph`（Windows 找 `codegraph.cmd`），再找平台預設位置（Windows `%LOCALAPPDATA%\codegraph\current\bin\codegraph.cmd`，Linux `~/.local/share/codegraph/current/bin/codegraph`）
  - `pub struct CodegraphPool`；`CodegraphPool::new(command: Option<PathBuf>) -> Self`
  - `pub async fn get(&self, project_root: &Path) -> Option<Arc<CodegraphClient>>`：沒有 command，或專案裡沒有 `.codegraph/` 時回傳 `None`。同一個 root 共用一個子程序，第一次用到時才啟動（`<cmd> serve --mcp --path <root>`、env `CODEGRAPH_TELEMETRY=0`，watch 模式保持開啟）。啟動失敗時回傳 `None` 並記 warn log，不讓任務失敗
  - `pub async fn CodegraphClient::call(&self, tool: &str, args: serde_json::Value) -> Result<String, String>`：把回傳的 text content 串起來；`isError` 為真時回傳 `Err(text)`
  - `pub fn tool_defs() -> Vec<ToolDef>`：寫死 6 個工具的 schema（已從 codegraph 1.6.6 原始碼確認）：
    - `codegraph_node { symbol: string (required), file?: string, includeCode?: boolean }`
    - `codegraph_callers { symbol (required), file?, limit?: number }`
    - `codegraph_callees { symbol (required), file?, limit? }`
    - `codegraph_impact { symbol (required), file?, depth?: number }`
    - `codegraph_search { query (required), kind?: string, limit? }`
    - `codegraph_explore { query (required), maxFiles?: number }`
    - 每個工具的 description 都要寫明：「Lexical match on real identifiers in the code, not semantic search」
  - `pub fn is_codegraph_tool(name: &str) -> bool`

- [ ] **Step 1: 寫失敗的測試**
  - `detect_off_returns_none`
  - `detect_explicit_missing_path_returns_none`
  - `tool_defs_have_required_fields`：6 個工具名稱正確；`node`、`callers`、`callees`、`impact` 的 required 是 `["symbol"]`，`search`、`explore` 是 `["query"]`
  - `pool_returns_none_without_codegraph_dir`
  - `#[ignore] live_codegraph_node`（需要本機裝好 codegraph）：tempdir 建 `.git` 和 `src/lib.rs`（含 `fn add` 與呼叫它的 `fn total`），執行 `codegraph init`，再透過 pool 呼叫 `codegraph_callers {symbol:"add"}`，結果要包含 `total`
- [ ] **Step 2:** `cargo test codegraph`，預期 FAIL。
- [ ] **Step 3:** 實作。用 rmcp 的 `().serve(TokioChildProcess::new(Command::new(cmd).configure(...)))`，子程序的 stderr 導到 null。
- [ ] **Step 4:** `cargo test codegraph` 預期 PASS。另外在本機執行 `cargo test codegraph -- --ignored`，預期 PASS。
- [ ] **Step 5:** Commit：`feat: integrate codegraph as an optional context source`

### Task 8: Verify 執行器

**Files:**
- Create: `src/verify.rs`

**Interfaces:**
- Consumes: `ProjectConfig`
- Produces:
  - `pub fn resolve_verify(param: Option<&str>, project: &ProjectConfig) -> Option<String>`：參數優先，其次專案設定，都沒有就回傳 `None`。空字串視同 `None`
  - `pub struct VerifyResult { pub passed: bool, pub exit_code: Option<i32>, pub tail: String /* 合併 stdout 與 stderr 後的最後 30 行 */, pub timed_out: bool }`
  - `pub async fn run_verify(cmd: &str, cwd: &Path, timeout: Duration) -> VerifyResult`：Windows 用 `cmd /C`，其他平台用 `sh -c`；逾時要 kill 子程序

- [ ] **Step 1: 寫失敗的測試**
  - `resolve_prefers_param`、`resolve_falls_back_to_project`、`resolve_empty_is_none`
  - `passing_command`：`exit 0` → `passed`
  - `failing_command_tail`：輸出 50 行再 `exit 1` → `!passed`，`tail` 正好 30 行，最後一行是第 50 行
  - `timeout_kills`：一個會 sleep 的指令（依平台寫法）、timeout 200ms → `timed_out`
- [ ] **Step 2:** `cargo test verify`，預期 FAIL。
- [ ] **Step 3:** 實作。
- [ ] **Step 4:** `cargo test verify`，預期 PASS。
- [ ] **Step 5:** Commit：`feat: add verify command runner`

### Task 9: 結果報告

**Files:**
- Create: `src/report.rs`

**Interfaces:**
- Consumes: `TaskRecorder::touched()`、`Sandbox::relative`、`VerifyResult`、`TaskStatus`
- Produces:
  - `pub struct FileChange { pub rel: String, pub added: usize, pub removed: usize, pub diff: String /* unified，3 行 context */ }`
  - `pub fn compute_changes(sb: &Sandbox, touched: &[(PathBuf, bool, Option<Vec<u8>>)]) -> Vec<FileChange>`：用 `similar` 比對原始內容與目前內容；檔案已被刪除時視為全部移除
  - `pub struct RunStats { pub tool_calls: u32, pub verify_attempts: u32, pub elapsed: Duration, pub prompt_tokens: u64, pub completion_tokens: u64 }`
  - `pub fn render(task_id: &str, status: TaskStatus, changes: &[FileChange], verify: Option<&VerifyResult>, verify_cmd: Option<&str>, stats: &RunStats, note: &str) -> String`

`render` 的輸出格式（依照 spec §6）：
```
task: <id>
status: success
changed: src/foo.rs (+12 -3), src/bar.rs (+1 -1)
verify: `cargo check` passed
rounds: 14 tool calls, 2 verify attempts, 3m12s, local tokens 41.2k in / 3.1k out
note: <Qwen 的說明>
diff:
<只在所有 FileChange 的 diff 加起來 ≤ 40 行時附上>
```
- verify 失敗時：`verify: \`cargo check\` FAILED (exit 101)`，下一行附上 `tail`
- 沒有設定 verify 指令時：`verify: none configured (unverified)`
- 沒有任何修改時：`changed: (none)`

- [ ] **Step 1: 寫失敗的測試**
  - `counts_added_removed`
  - `new_file_counts_all_added`
  - `render_includes_small_diff`：總 diff 10 行 → 輸出包含 `diff:`
  - `render_omits_large_diff`：總 diff 60 行 → 輸出不包含 `diff:`
  - `render_unverified`、`render_verify_failed_includes_tail`
- [ ] **Step 2:** `cargo test report`，預期 FAIL。
- [ ] **Step 3:** 實作。
- [ ] **Step 4:** `cargo test report`，預期 PASS。
- [ ] **Step 5:** Commit：`feat: add compact task report rendering`

### Task 10: Harness 迴圈

**Files:**
- Create: `src/prompt.rs`、`src/harness.rs`

**Interfaces:**
- Consumes: Task 2–9 的所有介面
- Produces:
  - `pub fn system_prompt(has_codegraph: bool) -> String`（`prompt.rs`）。措辭交給實作者，但必須包含以下規則：先查再改；`edit_file` 的 `old_text` 必須逐字複製自 `read_file` 的輸出（不含行號）；修改要最小化；完成時呼叫 `finish` 並附 2–4 句說明；如果有 codegraph，要說明它是用實際識別字做字面比對
  - `pub struct TaskInput { pub id: TaskId, pub project_root: PathBuf, pub task: String, pub files: Vec<String>, pub verify: Option<String> }`
  - `pub struct HarnessOutcome { pub status: TaskStatus, pub report: String }`
  - `pub async fn run_task<B: ChatBackend>(backend: &B, input: TaskInput, limits: &Limits, codegraph: Option<Arc<CodegraphClient>>, store: &TaskStore, log_path: &Path, cancel: CancellationToken) -> HarnessOutcome`

**迴圈規則：**
- 開頭的 messages 是 `[system, user(task + files 提示)]`，之後只往後追加。
- 每輪：呼叫 `backend.chat` → 把 assistant message 追加到歷史 → 逐一執行 tool call → 每個結果用 `tool_result` 追加（經過 `truncate_output`）。每個 tool call 算一輪。
- 輪到的工具：`read_file`、`list_dir`、`grep`、`edit_file`、`create_file`、`finish {summary}`。有 codegraph 時再加上 `tool_defs()` 的 6 個工具。
- 工具出錯（arguments 解析失敗、未知工具名稱、`ToolError`）時，把 `"Error: …"` 當作 tool result 回給 Qwen，迴圈繼續。
- assistant 回傳時沒有 tool_calls → 追加一則 user 訊息：「Use tools to continue, or call finish when done.」，計一輪。
- `finish`：
  - 沒有 verify 指令 → 狀態 `Success`，報告標示 unverified。
  - verify 通過 → `Success`。
  - verify 失敗 → 如果 `verify_attempts < max_verify_attempts`，把 `tail` 當作 tool result 回給 Qwen 讓它繼續修；否則 `VerifyFailed`。
- 輪數超過 `max_tool_rounds` → `GaveUp`。總時間超過 `task_timeout_secs` → `GaveUp`。`LlmError` → `Error`，報告裡附上錯誤訊息。`cancel` 被觸發 → `Cancelled`。
- 不論是哪一種結局，都要呼叫 `recorder.finalize()`，再用 `report::render` 產生報告。
- 每一輪都把 `{round, request_messages_len, tool_calls, results(截斷), cache_n, tokens}` 以 JSONL 追加寫入 `log_path`。

- [ ] **Step 1: 寫失敗的測試**（用 `ScriptedBackend`：依序回傳預先準備好的 `ChatOutcome`，同時記錄每次收到的 messages）
  - `happy_path_edit_then_finish`：腳本依序是 read_file → edit_file → finish，verify 指令是 `exit 0` → `Success`，檔案內容已修改，報告包含 `changed:`
  - `history_is_append_only`：每次呼叫收到的 messages，都以前一次的 messages 作為前綴（逐一比對序列化結果）
  - `malformed_arguments_are_returned_as_error`：一個 arguments 是 `"{not json"` 的 tool call，接著 finish → `Success`，第二次呼叫的歷史裡有一則包含 `Error:` 的 tool result
  - `unknown_tool_is_returned_as_error`
  - `verify_failure_feeds_back_then_succeeds`：verify 指令依 marker 檔決定成敗，第一次失敗、第二次通過 → `Success`，`verify_attempts == 2`
  - `verify_exhausted_is_verify_failed`：`max_verify_attempts = 2`，每次都失敗 → `VerifyFailed`，修改仍保留
  - `round_limit_gives_up`：`max_tool_rounds = 3`，腳本一直回傳 read_file → `GaveUp`
  - `llm_error_is_error_status`：backend 回傳 `LlmError::Unreachable` → `Error`，報告包含 URL
  - `cancel_stops_loop`：在第一輪之前就 cancel → `Cancelled`
  - `log_file_written`：`log_path` 每一輪各有一行
- [ ] **Step 2:** `cargo test harness`，預期 FAIL。
- [ ] **Step 3:** 實作 `prompt.rs` 和 `harness.rs`。
- [ ] **Step 4:** `cargo test harness`，預期 PASS。
- [ ] **Step 5:** Commit：`feat: add tool-calling harness loop for local model`

### Task 11: TaskManager（背景任務、排隊、長輪詢、取消）

**Files:**
- Create: `src/manager.rs`

**Interfaces:**
- Consumes: `run_task`、`TaskStore`、`CodegraphPool`、`LlmClient`、`Config`、`ProjectConfig`、`resolve_verify`、`Sandbox::new`
- Produces:
  - `pub struct DelegateRequest { pub project_root: PathBuf, pub task: String, pub files: Vec<String>, pub verify: Option<String> }`
  - `pub struct TaskManager`（Clone，內部用 Arc）；`TaskManager::new<B: ChatBackend + 'static>(backend: Arc<B>, config: Config, store: TaskStore, pool: CodegraphPool, log_dir: PathBuf) -> Self`
    - 型別參數可以改用 `enum Backend { Real(LlmClient), #[cfg(test)] Scripted(..) }`，由實作者決定；不論哪一種，測試都要能注入假的 backend
  - `pub async fn delegate(&self, req: DelegateRequest) -> Result<TaskId, String>`：先同步檢查 `Sandbox::new`（不是 git repo 就立刻回傳錯誤）；把狀態存成 `Queued`；spawn 一個 tokio task：取得該 project_root 的 `tokio::sync::Mutex`（同一個程序內，同專案的任務排隊）→ 狀態改成 `Running` → 呼叫 `run_task` → 存最終狀態
  - `pub async fn wait(&self, id: &str, wait_secs: u64) -> Result<TaskState, String>`：在 `wait_secs` 內等到任務結束就回傳，時間到就回傳目前狀態。記憶體中沒有這個任務時去讀磁碟；磁碟上的狀態是 `Queued` 或 `Running`、但 `pid` 不是本程序時，回傳 `Interrupted`（並寫回磁碟）
  - `pub fn cancel(&self, id: &str) -> Result<(), String>`
  - `pub fn revert(&self, id: &str, force: bool) -> Result<RevertReport, String>`：只有已結束的任務能 revert

- [ ] **Step 1: 寫失敗的測試**（用 scripted backend）
  - `delegate_rejects_non_git`
  - `wait_returns_running_after_timeout`：backend 每次回應前 sleep 1 秒，`wait(id, 0)` → 狀態是 `Queued` 或 `Running`
  - `wait_returns_final`：任務快速完成，`wait(id, 5)` → `Success`，`report` 不是 None
  - `same_project_runs_serially`：同一個 root 的兩個任務，backend 記錄同時在執行的數量，最大值必須是 1
  - `different_projects_run_concurrently`：兩個不同的 root，最大同時數量 2
  - `cancel_running_task`：→ `Cancelled`
  - `foreign_running_state_is_interrupted`：手動在磁碟寫一筆 `Running`、`pid = 本程序 pid + 1` 的狀態，`wait` → `Interrupted`
  - `revert_after_finish`：任務改了檔案，revert 後內容還原
- [ ] **Step 2:** `cargo test manager`，預期 FAIL。
- [ ] **Step 3:** 實作。`wait` 透過 `tokio::sync::watch` 訂閱狀態變化，配合 `tokio::time::timeout` 使用。
- [ ] **Step 4:** `cargo test manager`，預期 PASS。
- [ ] **Step 5:** Commit：`feat: add task manager with queueing, long-poll and cancel`

### Task 12: MCP server 與端到端測試

**Files:**
- Create: `src/server.rs`、`tests/mcp_e2e.rs`
- Modify: `src/main.rs`

**Interfaces:**
- Consumes: `TaskManager`、`LlmClient::list_models`、`Config`
- Produces: MCP 工具（參數 struct 都要 derive `schemars::JsonSchema`，每個欄位都寫 description）
  - `delegate_task { project_root: String, task: String, files?: Vec<String>, verify?: String, wait_secs?: u64 }`：完成時回傳報告；還沒完成時回傳 `task: <id>\nstatus: running\nCall await_task with this task id to keep waiting.`
  - `await_task { task_id: String, wait_secs?: u64 }`：格式同上
  - `cancel_task { task_id: String }`
  - `revert_task { task_id: String, force?: bool }`：回傳 `restored: …\ndeleted: …\nskipped (changed since task ended; use force=true to overwrite): …`
  - `bridge_status {}`：回傳 Strata URL、可不可以連線、model 清單、本程序中所有未結束的任務
  - 參數錯誤或專案錯誤（例如不是 git repo）一律回傳 `isError: true` 的 tool result，不回傳協定層級的錯誤
  - `get_info()` 的 `instructions`（英文，5 行以內）要涵蓋：適合委派的任務（明確、局部的實作工作）；任務描述要寫清楚完成標準，並在 `files` 列出已知的檔案或符號；收到 `running` 就呼叫 `await_task`；拿到結果後用 `git diff` 抽查，不要整份重讀；不滿意就 `revert_task`
- `main.rs`：`tracing_subscriber` 寫到 stderr，加上 `data_dir/logs/llm-bridge.log`；`Config::load()`；組裝 `TaskManager`；`Bridge::new(manager).serve(stdio()).await?.waiting().await`

- [ ] **Step 1: 寫失敗的端到端測試**（`tests/mcp_e2e.rs`）：
  - 用 wiremock 啟動一個假 Strata：`/v1/models` 回傳 `iq3_s`；`/v1/chat/completions` 依呼叫次數，第 1 次回傳 `edit_file` tool call，第 2 次回傳 `finish`
  - tempdir 專案：`git init`，內含 `a.txt`（`hello`）和 `.llm-bridge.toml`，verify 設成兩個平台都會成功的指令（`exit 0`）
  - 寫一份測試用設定檔，`base_url` 指向 wiremock；設定 `LLM_BRIDGE_CONFIG` 和 `LLM_BRIDGE_DATA_DIR` 環境變數，用 rmcp client（`TokioChildProcess`）啟動 `env!("CARGO_BIN_EXE_llm-bridge")`
  - `e2e_lists_five_tools`：`list_tools` 回傳的名稱集合，正好是上面 5 個
  - `e2e_delegate_edits_file`：`delegate_task { wait_secs: 30 }` → 結果文字包含 `status: success` 和 `a.txt (+1 -1)`；`a.txt` 的內容已改變
  - `e2e_revert`：接著呼叫 `revert_task` → `a.txt` 變回 `hello`
  - `e2e_non_git_is_tool_error`：`isError == true`
  - `e2e_stdout_is_clean`：這是個隱含條件。只要 client 握手成功、所有呼叫都正常，就代表 stdout 沒有被 log 汙染
- [ ] **Step 2:** `cargo test --test mcp_e2e`，預期 FAIL。
- [ ] **Step 3:** 實作 `server.rs`（用 `#[tool_router]` / `#[tool_handler]`），並改好 `main.rs`。
- [ ] **Step 4:** `cargo test`（全部測試），預期 PASS。
- [ ] **Step 5:** Commit：`feat: expose delegate/await/cancel/revert/status as MCP tools`

### Task 13: README、client 設定、真機驗證

**Files:**
- Create: `README.md`、`examples/config.toml`、`examples/llm-bridge.toml`

- [ ] **Step 1:** README 要涵蓋（中文）：
  - 用途
  - 安裝：`cargo install --path .`，執行檔會放在 `~/.cargo/bin`
  - 全域設定和專案設定的位置與範例
  - 三個 client 的接法，各附一份 Windows 和 Linux 的設定片段：
    - Claude Code：`claude mcp add --scope user llm-bridge -- <path-to-llm-bridge>`
    - Codex：在 `~/.codex/config.toml` 加 `[mcp_servers.llm-bridge]`，設定 `command` 和 `tool_timeout_sec = 120`
    - Antigravity：`mcp_config.json` 的 `mcpServers.llm-bridge.command`
  - codegraph 是選配：在專案裡執行 `codegraph init` 就會自動啟用
  - 疑難排解：log 位置、怎麼確認 Strata 有沒有在跑（`bridge_status`）
- [ ] **Step 2: 真機驗證（Windows）。** 用 `cargo install --path .` 安裝，再用 `claude mcp add` 接上 Claude Code。在一個有跑過 `codegraph init` 的小型 Rust 測試專案裡，請 Claude 委派「替某函式加上輸入檢查並補一個測試」，驗證設成 `cargo test`。
  - 預期結果：`status: success`、測試通過，而且 log 裡第 2 輪之後的 `cache_n` 都大於 0
  - 把實際的報告和耗時記到 README 的「實測」小節
- [ ] **Step 3: 真機驗證（Linux）。** 同樣的流程，`base_url` 指向 Strata 實際所在的位置。確認 codegraph 的自動偵測找得到；找不到的話，把正確路徑補進 `detect_command` 和 spec。
- [ ] **Step 4:** Commit：`docs: add README with client setup and field results`

---

## 備註（給實作者）

- rmcp 3.x 支援 MCP 2026-07-28 的 long-running Tasks。v1 刻意不用，改走 `delegate_task` 加 `await_task` 輪詢，因為三個 client 對新規範的支援程度不一。等 client 普遍支援後，再評估改用。
- `rmcp` 3.x 的確切巨集寫法請以 docs.rs 上的 3.12 版文件為準；README 裡有 `#[tool_router(server_handler)]` 的範例。
