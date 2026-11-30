# llm-bridge init / uninit Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 新增 `llm-bridge init` / `uninit` 子指令，只在單一專案裡設定 Claude Code、Codex、Antigravity CLI 的 MCP 註冊、委派說明和 verify 指令，並能乾淨移除。

**Architecture:** 每一種設定檔各有一組純函式（輸入舊內容字串、輸出新內容），負責合併與移除。plan 層先讀進並解析所有檔案，算出要做的變更，任何解析失敗就整個中止。apply 層再用暫存檔加 rename 的方式寫入，並印出報告。`main.rs` 沒帶子指令時，照舊以 stdio MCP server 執行。

**Tech Stack:** 既有的 crate，加上 `clap` 4.6（derive）、`toml_edit` 0.25。

**Spec:** `docs/superpowers/specs/2026-11-30-project-init-design.md`

## Global Constraints

- 絕不寫入專案根目錄以外的任何檔案，也不碰全域設定。
- MCP 註冊一律用指令名稱 `"llm-bridge"`，不用絕對路徑。
- 說明段落的標記：`<!-- llm-bridge:start -->` / `<!-- llm-bridge:end -->`。標記以外的 byte 不改；CRLF 的檔案寫回後仍是 CRLF。
- 寫 JSON 一律 2 格縮排，結尾加換行。
- 先全部解析成功才開始寫；寫入用暫存檔加 rename。
- 重跑結果相同：init 第二次執行時，所有檔案都是 `unchanged`。
- 沒帶子指令時，行為和現在完全一樣（stdio MCP server）。
- Windows 和 Linux 都要通過 CI（fmt、clippy `-D warnings`、test）。

## Review Focus

1. **既有設定檔有使用者的其他內容**（其他 MCP server、TOML 註解、`permissions` 裡的其他規則）→ init 之後和 uninit 之後都要完整保留。（Task 2）
2. **使用者手動改過標記中間的內容，或標記不完整**（只有 start、沒有 end）→ 不能吃掉標記以外的文字；標記不完整時拒絕動這個檔案並報錯。（Task 3）
3. **既有檔案是壞的 JSON/TOML** → 一個檔案都不寫，錯誤訊息要指出是哪個檔案。（Task 4）
4. **在 repo 的子目錄執行** → 要往上找到 repo 根目錄，設定寫在根目錄，不寫在子目錄。（Task 4）
5. **`.mcp.json` 裡的 llm-bridge 項目被使用者改過**（例如加了 `env`）→ 重跑 init 時保留使用者加的 key，只確保 `command` 存在。（Task 2）

---

## File Structure

```
src/init/mod.rs        # InitOptions, Target, run_init / run_uninit, find_repo_root, 報告
src/init/edit_json.rs  # .mcp.json、.claude/settings.local.json、Antigravity plugin 檔的純函式
src/init/edit_toml.rs  # .codex/config.toml、.llm-bridge.toml 的純函式（toml_edit）
src/init/markdown.rs   # 標記段落的 upsert/remove，以及委派說明文字
src/init/detect.rs     # verify 自動偵測
src/main.rs            # clap：無子指令 = serve；init / uninit
tests/init_cli.rs      # 端到端：實際跑 binary 的 init/uninit
```

---

### Task 1: JSON 設定檔編輯（edit_json）

**Files:** Create `src/init/mod.rs`（目前只放 `pub mod` 宣告）、`src/init/edit_json.rs`；Modify `src/lib.rs`（加 `pub mod init;`）

**Interfaces（Produces）：**
- `pub const SERVER: &str = "llm-bridge";`
- `pub fn mcp_json_add(existing: Option<&str>) -> Result<String, String>`：確保 `mcpServers.llm-bridge.command == "llm-bridge"`。已存在的 entry 保留它的其他 key；沒有 `args` 時補上 `[]`。
- `pub fn mcp_json_remove(existing: &str) -> Result<Option<String>, String>`：移除 entry。如果 `mcpServers` 因此變空就刪掉這個 key；整個物件變空時回傳 `None`，代表要刪檔。
- `pub fn claude_settings_add(existing: Option<&str>) -> Result<String, String>`：`enabledMcpjsonServers` 加入 `"llm-bridge"`，`permissions.allow` 加入 `"mcp__llm-bridge"`，已有就不重複加。
- `pub fn claude_settings_remove(existing: &str) -> Result<Option<String>, String>`：拿掉上面加的兩項；陣列變空就刪掉 key，空物件也刪掉；最外層變空時回傳 `None`。
- `pub fn antigravity_plugin_json() -> String`：`{"name":"llm-bridge","version":env!("CARGO_PKG_VERSION"),"description":"Delegate coding tasks to a local LLM (llm-bridge)"}`
- `pub fn antigravity_mcp_config() -> String`：`{"mcpServers":{"llm-bridge":{"command":"llm-bridge"}}}`
- 錯誤字串的格式是 `"not valid JSON: …"` 或 `"expected a JSON object"`，由呼叫端在前面加上檔名。
- 輸出用 `serde_json::to_string_pretty` 加 `"\n"`。要保留 key 的原本順序，Cargo.toml 的 serde_json 要開 `preserve_order` feature。

- [ ] **Step 1: 寫失敗的測試**
  - `mcp_add_creates_from_nothing`：`mcp_json_add(None)` 解析回來後，`mcpServers.llm-bridge.command == "llm-bridge"`、`args == []`
  - `mcp_add_keeps_other_servers_and_order`：既有 `{"mcpServers":{"a":{"command":"x"}},"z":1}` → `a` 和 `z` 都還在，而且 `mcpServers` 仍然排在 `z` 前面
  - `mcp_add_keeps_user_keys_on_entry`：既有的 llm-bridge entry 有 `"env":{"K":"V"}` → 執行後保留 `env`
  - `mcp_add_is_idempotent`：執行兩次，結果的字串相同
  - `mcp_remove_deletes_file_when_only_ours`：`mcp_json_remove(mcp_json_add(None))` 回傳 `None`
  - `mcp_remove_keeps_others`：其他 server 還在
  - `mcp_bad_json_is_error`：`mcp_json_add(Some("{oops"))` 回傳 Err，訊息包含 `"not valid JSON"`
  - `settings_add_and_remove_roundtrip`：既有 `{"permissions":{"allow":["Bash(ls)"]},"model":"x"}` → add 之後兩個陣列都有我們的項目，`Bash(ls)` 和 `model` 還在；再 remove 之後，解析出來的值和原本的值相等
  - `settings_remove_only_ours_returns_none`
  - `plugin_files_are_valid_json`：兩個 plugin 檔都能解析，`name == "llm-bridge"`
- [ ] **Step 2:** `cargo test --lib init::edit_json`，預期 FAIL。
- [ ] **Step 3:** 實作。
- [ ] **Step 4:** `cargo test --lib init::edit_json`，預期 PASS。
- [ ] **Step 5:** Commit：`feat(init): JSON config editors for Claude Code and Antigravity`

### Task 2: TOML 設定檔編輯（edit_toml）

**Files:** Create `src/init/edit_toml.rs`；Cargo 加 `toml_edit`

**Interfaces（Produces）：**
- `pub fn codex_add(existing: Option<&str>) -> Result<String, String>`：確保 `[mcp_servers.llm-bridge]` 裡有 `command = "llm-bridge"`，沒有 `tool_timeout_sec` 時設為 `120`；這個 table 裡的其他 key 保留。
- `pub fn codex_remove(existing: &str) -> Result<Option<String>, String>`：刪掉這個 table；`mcp_servers` 因此變空就一併刪掉；文件只剩空白時回傳 `None`。
- `pub fn bridge_toml(existing: Option<&str>, verify: Option<&str>, force: bool) -> Result<Option<String>, String>`：
  - `existing` 是 `None` → 回傳 `Some`，內容是第一行註解 `# llm-bridge project settings`，接著如果有 verify 就寫 `verify = "…"`。
  - `existing` 是 `Some`、`force` 是 false → 回傳 `None`（不動）。
  - `force` 是 true 且有 verify → 用 toml_edit 只改 `verify`，其他保留。
- 錯誤字串格式：`"not valid TOML: …"`。

- [ ] **Step 1: 寫失敗的測試**
  - `codex_add_from_nothing`：結果能解析，`mcp_servers.llm-bridge.command == "llm-bridge"`、`tool_timeout_sec == 120`
  - `codex_add_preserves_comments_and_other_tables`：既有內容是 `# my settings\nmodel = "o5"\n\n[mcp_servers.other]\ncommand = "x"\n` → 結果仍包含 `# my settings`、`model = "o5"` 和 `[mcp_servers.other]`
  - `codex_add_keeps_user_timeout`：既有的 `tool_timeout_sec = 300` 維持 300
  - `codex_add_is_idempotent`
  - `codex_remove_restores_original`：`codex_remove(codex_add(Some(orig)))` 的結果等於 `orig`（逐字比對；`orig` 本來就有別的 `[mcp_servers.other]`）
  - `codex_remove_only_ours_is_none`
  - `bridge_toml_creates_with_verify`、`bridge_toml_creates_without_verify`（不含 `verify =`）
  - `bridge_toml_keeps_existing_without_force`（回傳 `None`）
  - `bridge_toml_force_updates_verify_only`：既有 `verify = "a"\nother = 1\n` 加上 force 和 `b` → 變成 `verify = "b"`，`other = 1` 還在
  - `codex_bad_toml_is_error`
- [ ] **Step 2:** `cargo test --lib init::edit_toml`，預期 FAIL。
- [ ] **Step 3:** 實作。
- [ ] **Step 4:** `cargo test --lib init::edit_toml`，預期 PASS。
- [ ] **Step 5:** Commit：`feat(init): TOML config editors for Codex and .llm-bridge.toml`

### Task 3: 說明段落與 verify 偵測（markdown、detect）

**Files:** Create `src/init/markdown.rs`、`src/init/detect.rs`

**Interfaces（Produces）：**
- `pub const START: &str = "<!-- llm-bridge:start -->"; pub const END: &str = "<!-- llm-bridge:end -->";`
- `pub fn guidance() -> String`：委派說明（英文，依 spec §5.1；開頭是 `## Local model delegation (llm-bridge)`）。
- `pub fn upsert_section(existing: Option<&str>) -> Result<String, String>`：
  - 沒有檔案 → `START\n{guidance}\n{END}\n`。
  - 已有完整的一組標記 → 只替換 START 到 END（含）這段。
  - 沒有標記 → 原內容如果不是以換行結尾，先補一個換行，再加一個空行，接著是段落。
  - 只有 START 沒有 END、END 在 START 前面、或有多組標記 → `Err("found an incomplete llm-bridge section; fix or remove the markers by hand")`。
  - 換行格式依檔案原本的：原內容含 `\r\n` 時，插入的段落一律用 `\r\n`。
- `pub fn remove_section(existing: &str) -> Result<Option<String>, String>`：移除段落，連同 upsert 加在前面的那個空行。結果只剩空白時回傳 `None`；沒有標記時原樣回傳 `Some(existing)`；標記不完整時回傳 Err。
- `pub fn detect_verify(root: &Path) -> Option<String>`：依 spec §5.2 的對照表。`package.json` 必須有 `scripts.test`，而且不等於 npm 預設的 `echo "Error: no test specified" && exit 1`。

- [ ] **Step 1: 寫失敗的測試**
  - `upsert_creates_new`
  - `upsert_appends_after_existing_text`：`"# Proj\nhello"` → 以 `"# Proj\nhello\n\n<!-- llm-bridge:start -->"` 開頭
  - `upsert_replaces_existing_section_only`：段落前後各有使用者文字，段落中間被手動改過 → upsert 後，前後文字完全一樣，段落內容回到 `guidance()`
  - `upsert_is_idempotent`
  - `upsert_crlf_file_stays_crlf`：結果裡每個 `\n` 前面都是 `\r`
  - `incomplete_markers_are_error`：只有 START → Err；remove 也是 Err
  - `upsert_then_remove_restores_bytes`：分別用 `"# Proj\nhello\n"`、`"# Proj\nhello"`（結尾沒有換行）、CRLF 檔測試，`remove(upsert(x)) == x`。用段落結尾有沒有換行，記住原檔結尾有沒有換行：
    - 原檔以換行結尾：附加 `"\n" + START…END + "\n"`。
    - 原檔不以換行結尾：附加 `"\n\n" + START…END`，結尾不加換行。
    - remove 時：檔案以 `END` 結尾（後面沒有換行）→ 移除 `"\n\n" + START…END`；以 `END + "\n"` 結尾 → 移除 `"\n" + START…END + "\n"`。
    - 段落不在檔案結尾時（使用者在後面又加了內容）→ 移除 START…END 加上後面的一個換行，再加上前面的一個空行。
  - `remove_only_section_is_none`
  - `guidance_mentions_tools`：說明裡有 `delegate_task`、`await_task`、`revert_task`、`git diff`
  - `detect_cargo`、`detect_npm_with_real_test_script`、`detect_npm_default_script_is_none`、`detect_python`、`detect_go`、`detect_nothing`
- [ ] **Step 2:** `cargo test --lib init::markdown init::detect`，預期 FAIL。
- [ ] **Step 3:** 實作。
- [ ] **Step 4:** 同一個指令，預期 PASS。
- [ ] **Step 5:** Commit：`feat(init): guidance section editor and verify detection`

### Task 4: plan / apply 引擎與報告

**Files:** Modify `src/init/mod.rs`

**Interfaces（Produces）：**
- `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Target { Claude, Codex, Antigravity }`
- `pub fn parse_targets(s: &str) -> Result<Vec<Target>, String>`：用逗號分隔，不分大小寫。
- `pub struct InitOptions { pub path: PathBuf, pub targets: Vec<Target>, pub verify: Option<String>, pub force: bool }`
- `pub enum Action { Created, Updated, Unchanged, Removed }`
- `pub struct FileResult { pub rel: String, pub action: Action }`
- `pub struct Outcome { pub root: PathBuf, pub files: Vec<FileResult>, pub notes: Vec<String> }`
- `pub fn find_repo_root(start: &Path) -> Result<PathBuf, String>`：從 `start` 往上找第一個含 `.git` 的目錄（canonicalize 時用 `dunce`）。
- `pub fn run_init(opts: &InitOptions) -> Result<Outcome, String>`
- `pub fn run_uninit(opts: &InitOptions) -> Result<Outcome, String>`
- `pub fn render_outcome(o: &Outcome, verb: &str) -> String`

**依 target 決定要處理哪些檔案：**

| Target | 檔案 |
|---|---|
| Claude | `.mcp.json`、`.claude/settings.local.json`、`CLAUDE.md` |
| Codex | `.codex/config.toml`、`AGENTS.md` |
| Antigravity | `.agents/plugins/llm-bridge/plugin.json`、`.agents/plugins/llm-bridge/mcp_config.json`、`AGENTS.md` |
| 一定處理 | `.llm-bridge.toml` |

`AGENTS.md` 被多個 target 要到時，只處理一次。

**流程：**
1. 讀取所有目標檔案，套用 Task 1–3 的純函式，算出每個檔案的新內容或刪除動作。任何一個回傳 Err，就整個回傳 `Err("<rel>: <msg>")`，一個檔案都不寫。
2. 寫入：先建立需要的上層目錄，寫到 `<file>.llm-bridge-tmp`，再 rename 成正式檔名。新內容和舊內容相同時記為 `Unchanged`，不寫。
3. uninit 結束後，由深到淺嘗試刪除空的 `.agents/plugins/llm-bridge`、`.agents/plugins`、`.agents`、`.codex`、`.claude` 資料夾；只有空的才刪。

**notes（init）：**
- 用 `which` 的方式在 PATH 上找不到 `llm-bridge` 時：`llm-bridge is not on PATH: run cargo install --path <this repo>`。
- 有 Codex 時：`Codex: mark this project as trusted, or .codex/config.toml is ignored`。
- 沒有 verify 時：`No verify command detected: set verify in .llm-bridge.toml`。
- 有 Antigravity 時：`Antigravity IDE support for .agents/plugins is unverified (Antigravity CLI loads it)`。

**`render_outcome` 輸出：** 第一行 `llm-bridge {verb} in {root}`，接著每個檔案一行 `  {action:<9} {rel}`，最後如果有 notes，列出 `next steps:` 和 `  - …`。

- [ ] **Step 1: 寫失敗的測試**（tempdir 加 `.git/`）
  - `init_empty_repo_creates_everything`：所有檔案都是 `Created`；`.llm-bridge.toml` 在有 `Cargo.toml` 時包含 `cargo check`
  - `init_twice_all_unchanged`
  - `init_then_uninit_restores_tree`：先建好既有的 `.mcp.json`（含其他 server）、含註解的 `.codex/config.toml` 和 `CLAUDE.md` → init 後再 uninit → 列出每個檔案的路徑和 bytes，和 init 之前完全相同（`.git/` 除外）
  - `uninit_on_fresh_repo_removes_dirs`：空 repo 執行 init 再 uninit，除了 `.git` 以外什麼都不剩
  - `bad_existing_json_writes_nothing`：`.mcp.json` 內容是 `{oops` → Err 而且包含 `.mcp.json`；其他檔案（例如 `CLAUDE.md`）都沒有被建立
  - `runs_from_subdirectory`：`path = root/src/deep` → 檔案寫在根目錄
  - `not_a_repo_is_error`
  - `target_codex_only`：只建立 `.codex/config.toml`、`AGENTS.md` 和 `.llm-bridge.toml`
  - `force_updates_verify`
  - `parse_targets_cases`：`"claude,CODEX"` 可以；`"x"` 是 Err
- [ ] **Step 2:** `cargo test --lib init::tests`，預期 FAIL。
- [ ] **Step 3:** 實作。
- [ ] **Step 4:** `cargo test --lib init`，預期 PASS。
- [ ] **Step 5:** Commit：`feat(init): plan/apply engine for init and uninit`

### Task 5: CLI、端到端測試、README、Antigravity 真機驗證

**Files:** Modify `src/main.rs`、`README.md`、`Cargo.toml`（clap，features `derive`）；Create `tests/init_cli.rs`

**Interfaces：**
- `main.rs` 用 clap 定義 `Cli { #[command(subcommand)] command: Option<Command> }`。
  - `Command::Init { path: Option<PathBuf>, target: Option<String>, verify: Option<String>, force: bool }`
  - `Command::Uninit { path, target }`
  - `None` 就照原本的方式跑 MCP server。
- init/uninit 把結果印到 **stdout**，因為這時不是 MCP 模式。錯誤印到 stderr，exit code 1。
- `--version` 印 crate 版本。

- [ ] **Step 1: 寫失敗的測試**（`tests/init_cli.rs`，執行 `env!("CARGO_BIN_EXE_llm-bridge")`）
  - `cli_init_and_uninit`：在 tempdir 的 repo 裡執行 `init --path <dir>` → exit 0，stdout 包含 `created   .mcp.json`；接著 `uninit --path <dir>` → exit 0，除了 `.git` 以外什麼都不剩
  - `cli_init_not_repo_fails`：exit code 不為 0，stderr 包含 `git`
  - `cli_without_subcommand_still_serves_mcp`：沿用既有的 `tests/mcp_e2e.rs`，不用另外寫，那邊整套能過就算數
- [ ] **Step 2:** `cargo test --test init_cli`，預期 FAIL。
- [ ] **Step 3:** 實作 `main.rs`。
- [ ] **Step 4:** `cargo test`（全部），預期 PASS。
- [ ] **Step 5: README**：新增「單一專案一鍵設定」章節，內容包括 `init` / `uninit` 的用法、寫入的檔案表、主動委派的說明，以及 Codex 要設 trusted 和 Antigravity IDE 尚未驗證這兩點。原本「接上 client」章節的全域設定方式保留，但註明「建議改用 init」。
- [ ] **Step 6: Antigravity 真機驗證。**
  - 執行 `cargo install --path .`，確認 `llm-bridge` 在 PATH 上。
  - 在暫存區建一個 git repo（含 `Cargo.toml`），執行 `llm-bridge init`。
  - 在那個 repo 裡跑：`agy -p "List the names of the MCP tools you have that come from the llm-bridge server. Reply with just the tool names." --print-timeout 120s`
  - 預期：輸出包含 `delegate_task`。
  - 在 repo 外面跑同樣的指令作對照，預期**不會**出現 `delegate_task`。
  - 把結果記到 README。
- [ ] **Step 7:** Commit：`feat(init): add init/uninit CLI, docs and Antigravity check`
