# 一行指令安裝，加 `llm-bridge config` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 Windows 和 Linux 上用一行指令裝好預編譯的 llm-bridge，並用 `llm-bridge config` 設定這台電腦的 Strata 位址、模型和 api key。

**Architecture:** `config` 分兩層：`src/config_edit.rs` 是純函式（用 `toml_edit` 改 `[llm]` 的三個鍵），`src/config_cmd.rs` 負責旗標、互動提示、`--show`、連線檢查；`main.rs` 只接 clap 子命令。發版交給 cargo-dist 產生的 `release.yml`，推 `v*` tag 觸發。

**Tech Stack:** Rust 2024、clap、toml_edit（已有）、reqwest 經由既有的 `LlmClient::list_models`、wiremock（測試）、cargo-dist。

**Spec:** `docs/superpowers/specs/2026-12-03-install-and-config-design.md`

## Global Constraints

- 目標平台只有 `x86_64-pc-windows-msvc` 和 `x86_64-unknown-linux-gnu`；不做 macOS、arm64、套件管理器、簽章。
- `config` 只改 `[llm]` 的 `base_url`、`model`、`api_key`；不碰 `limits`、`reasoning_effort`、`thinking_budget`、codegraph。
- 不蓋掉 `config.toml` 裡的註解、其他區段、CRLF/LF 換行；解析失敗就整個中止、不寫任何東西。
- 設定檔路徑一律用 `config::config_path()`（含 `LLM_BRIDGE_CONFIG` 覆蓋），上層資料夾不存在就建立。
- `api_key` 在 `--show` 只顯示有沒有設定，不印內容。
- 連線檢查連不上只警告，不影響 exit code，值照樣存。
- 非終端機又沒給旗標：不問問題，印用法、exit 1。
- 不自動執行 `llm-bridge init`；既有的 `ci.yml` 不動；安裝位置維持 cargo-dist 預設的 `~/.cargo/bin`。
- 使用者看得到的文字用繁體中文，跟現有輸出一致；程式碼註解用英文。
- 每個 commit 訊息結尾加：`Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。

## Review Focus

1. 使用者的 `config.toml` 是 CRLF（Windows 編輯器存的）：改完換行不變，註解還在。（Task 1）
2. `[llm]` 區段不存在，或 `llm` 不是 table：前者建立區段，後者報錯且不寫檔。（Task 1）
3. `base_url` 前後有空白，或貼成沒有 `http://` / `https://` 開頭的字串：前者去掉空白，後者報錯、不寫檔。（Task 1，我的決定，spec 沒寫）
4. `api_key` 不能出現在任何輸出：`--show`、互動提示、連線檢查的錯誤訊息都不行。（Task 2）
5. 互動模式在 stdin 結束（Ctrl-D、管線結束）時：剩下的題目當成 Enter 保留；全部都保留就不建立、不改檔，印「沒有變更」。（Task 2）

---

### Task 1: `[llm]` 設定檔編輯器

**Files:**
- Create: `src/config_edit.rs`
- Modify: `src/lib.rs`（加 `pub mod config_edit;`）
- Modify: `src/init/edit_toml.rs:163,171`（`keep_eol`、`parse` 改成 `pub(crate)`，給新模組重用）
- Test: 同檔 `#[cfg(test)] mod tests`

**Interfaces:**
- Consumes: `init::edit_toml::{keep_eol(original: &str, out: String) -> String, parse(text: &str) -> Result<DocumentMut, String>}`
- Produces:
  - `#[derive(Debug, Default, Clone, PartialEq)] pub struct LlmEdits { pub base_url: Option<String>, pub model: Option<String>, pub api_key: Option<String> }`，加 `impl LlmEdits { pub fn is_empty(&self) -> bool }`（三個都是 `None`）
  - `pub fn validate_base_url(s: &str) -> Result<String, String>`：回傳去掉前後空白的字串；不是 `http://` 或 `https://` 開頭（比較時忽略大小寫）就回 `Err`。
  - `pub fn apply_llm_edits(existing: Option<&str>, edits: &LlmEdits) -> Result<String, String>`：只寫 `Some` 的鍵；`base_url` 先過 `validate_base_url`；`api_key` 的 `Some("")` 會寫成空字串（用來清除）。

- [ ] **Step 0: 把已核准的 spec 和這份計畫 commit**

```bash
git add docs/superpowers/specs/2026-12-03-install-and-config-design.md docs/superpowers/plans/2026-12-03-install-and-config.md
git commit -m "docs: spec and plan for one-line install and llm-bridge config"
```

- [ ] **Step 1: 寫失敗的測試**（`src/config_edit.rs` 的 tests，先只放 `LlmEdits` / 函式的 `todo!()` 骨架讓它能編譯）

  - `creates_file_content_when_missing`：`apply_llm_edits(None, &edits{base_url: "http://10.0.0.5:47831/v1"})` 的結果解析後 `[llm].base_url` 等於該值，且沒有 `model`、`api_key` 鍵。
  - `keeps_comments_and_other_sections`：既有文字 `"# mine\n[llm]\nmodel = \"x\" # keep\n[limits]\nmax_tool_calls = 12\n"`，只改 `base_url`；結果仍含 `# mine`、`# keep`、`max_tool_calls = 12`，`model = "x"` 不變。
  - `adds_llm_section_when_absent`：既有 `"[limits]\nmax_tool_calls = 12\n"`，改 `model = "m"` 後兩個區段都在。
  - `crlf_file_stays_crlf`：既有文字用 `\r\n`，結果裡沒有單獨的 `\n`（`!out.replace("\r\n", "").contains('\n')`）。
  - `llm_not_a_table_is_an_error`：既有 `"llm = 3\n"` → `Err`，訊息含 `llm`。
  - `invalid_toml_is_an_error`：既有 `"[llm\n"` → `Err`。
  - `empty_api_key_clears`：既有 `api_key = "abc"`，edits `api_key: Some("")` → 結果 `api_key = ""`。
  - `none_fields_are_untouched`：`LlmEdits::default()` 對既有文字回傳完全相同的字串。
  - `base_url_is_trimmed`：`validate_base_url("  http://a/v1 \n")` == `Ok("http://a/v1")`。
  - `base_url_needs_scheme`：`validate_base_url("10.0.0.5:47831")` → `Err`；`"HTTPS://a/v1"` → `Ok`。
  - `bad_base_url_writes_nothing`：`apply_llm_edits` 帶 `base_url: Some("nope")` → `Err`。

- [ ] **Step 2: 跑測試確認失敗**

Run: `cargo test config_edit -- --nocapture`
Expected: 全部 FAIL（`not yet implemented`）。

- [ ] **Step 3: 實作** `validate_base_url` 和 `apply_llm_edits`

用 `parse` 取得 `DocumentMut`，`entry("llm")` 取 table（沒有就建，不是 table 就回 `Err("\"llm\" is not a table")`），用 `value(...)` 設鍵（既有鍵的註解 decor 要保留，所以改值用 `item["key"] = value(..)`，不要整個換掉 Item），最後 `keep_eol(existing.unwrap_or(""), doc.to_string())`。`existing` 為 `None` 且只有新建區段時，開頭不要多出空行。

- [ ] **Step 4: 跑測試確認通過**

Run: `cargo test config_edit && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
Expected: PASS，clippy 和 fmt 沒有輸出。

- [ ] **Step 5: Commit**

```bash
git add src/config_edit.rs src/lib.rs src/init/edit_toml.rs
git commit -m "feat(config): pure editor for the [llm] keys in config.toml"
```

---

### Task 2: `llm-bridge config` 子命令

**Files:**
- Create: `src/config_cmd.rs`
- Modify: `src/lib.rs`（加 `pub mod config_cmd;`）
- Modify: `src/main.rs`（新增 `Command::Config`；`TERMINAL_HINT` 加一行）
- Test: `src/config_cmd.rs` 的 tests；`tests/config_cli.rs`（新檔，端到端）

**Interfaces:**
- Consumes: `config_edit::{LlmEdits, apply_llm_edits, validate_base_url}`；`config::{Config, LlmConfig, config_path}`；`llm::LlmClient::{new(&LlmConfig, Duration), list_models() -> Result<Vec<String>, LlmError>}`。
- Produces:
  - `pub struct ConfigArgs { pub edits: LlmEdits, pub show: bool, pub interactive: bool }`（`interactive` = stdin 是終端機，由 `main` 填）
  - `pub fn prompt_edits(current: &LlmConfig, input: &mut dyn std::io::BufRead, out: &mut dyn std::io::Write) -> std::io::Result<LlmEdits>`：問 `base_url`、`model`、`api_key` 三題；題目顯示目前的值（`api_key` 只顯示「已設定」或「未設定」）；空行或 EOF = 保留（回 `None`）；輸入值前後空白去掉。
  - `pub fn show_text(cfg: &LlmConfig, path: &std::path::Path) -> String`：四行，格式固定：`config: <path>`、`base_url: <值>`、`model: <值>`、`api_key: set` 或 `api_key: not set`。
  - `pub async fn check_connection(cfg: &LlmConfig) -> Result<Vec<String>, String>`：用 `LlmClient::list_models`，5 秒逾時；錯誤字串不含 api_key。
  - `pub async fn run(args: ConfigArgs, input: &mut dyn BufRead, out: &mut dyn Write) -> anyhow::Result<i32>`：回傳 exit code（0 成功、1 用法或檔案錯誤）。
  - clap：`config [--base-url <U>] [--model <M>] [--api-key <K>] [--show]`。

行為：
1. 先 `Config::load_from(&config_path())` 取目前的值；解析失敗 → 印錯誤（含路徑）到 stderr、回 1、不寫檔。
2. `--show` → 印 `show_text`，回 0，不做其他事（旗標同時給了也一樣）。
3. 給了任一值旗標 → 用旗標的值（`base_url` 先過 `validate_base_url`）；沒給旗標但 `interactive` → `prompt_edits`；兩者都不是 → 印用法（列出三個旗標和 `--show`）、回 1。
4. `edits.is_empty()` → 印 `沒有變更`，回 0，不建立檔案。
5. 否則寫檔：`create_dir_all` 上層、讀既有內容（不存在 = `None`）、`apply_llm_edits`、寫回；印 `saved: <path>`。
6. 寫完用「新的設定值」跑 `check_connection`，印 `reachable: yes` 加 `models: a, b`，或 `reachable: no (<原因>)` 加一行提醒值已存檔。回 0。

`main.rs`：`Command::Config { base_url, model, api_key, show }` 呼叫一個 `#[tokio::main] async fn run_config(...)`，傳入 `std::io::stdin().lock()`、`std::io::stdout()`，`interactive` 用 `std::io::IsTerminal::is_terminal(&std::io::stdin())`，再 `std::process::exit(code)`（0 時正常返回）。`TERMINAL_HINT` 加一行：`  llm-bridge config    set the Strata address, model and API key for this computer`。

- [ ] **Step 1: 寫失敗的單元測試**（`src/config_cmd.rs` tests，函式先放 `todo!()` 骨架）

  - `prompt_enter_keeps_everything`：輸入 `"\n\n\n"`，`prompt_edits(...)` == `LlmEdits::default()`。
  - `prompt_takes_typed_values_trimmed`：輸入 `"  http://h:1/v1 \nm2\nsecret\n"` → 三個欄位都是 `Some`，值為 `http://h:1/v1`、`m2`、`secret`。
  - `prompt_eof_keeps_the_rest`：輸入 `"http://h:1/v1\n"`（只有一行）→ `base_url: Some`，其餘 `None`。
  - `prompt_never_prints_the_key`：`current.api_key = "TOPSECRET"`，輸入 `"\n\n\n"`；`out` 的內容含 `已設定` 且不含 `TOPSECRET`。
  - `show_text_masks_key`：`api_key = "TOPSECRET"` → 輸出含 `api_key: set`、不含 `TOPSECRET`；空字串 → `api_key: not set`。

- [ ] **Step 2: 寫失敗的端到端測試**（`tests/config_cli.rs`，風格比照 `tests/init_cli.rs`：用 `env!("CARGO_BIN_EXE_llm-bridge")`、`stdin(Stdio::null())`、`LLM_BRIDGE_CONFIG` 指向暫存檔；需要伺服器的用 wiremock，`#[tokio::test]`，子行程用 `std::process::Command` 在 `spawn_blocking` 裡跑）

  - `flags_write_the_file_and_show_reads_it_back`：`config --base-url http://127.0.0.1:9/v1 --model m --api-key TOPSECRET` → exit 0、stdout 含 `saved:`；再跑 `config --show` → 含 `base_url: http://127.0.0.1:9/v1`、`model: m`、`api_key: set`，且 stdout 和 stderr 都不含 `TOPSECRET`。
  - `unreachable_server_warns_but_keeps_the_values`：同上（埠 9 沒人聽）→ exit 0、stdout 含 `reachable: no`，檔案內容含 `http://127.0.0.1:9/v1`。
  - `reachable_server_lists_models`：wiremock 對 `GET /v1/models` 回 `{"object":"list","data":[{"id":"iq3_s","object":"model"}]}`；`config --base-url <uri>/v1` → stdout 含 `reachable: yes` 和 `iq3_s`。
  - `no_flags_without_a_terminal_is_a_usage_error`：`config`（stdin 是 null）→ exit 1，stderr 或 stdout 含 `--base-url`，設定檔沒被建立。
  - `bad_base_url_exits_1_and_writes_nothing`：`config --base-url nope` → exit 1，檔案不存在。
  - `invalid_existing_file_aborts`：檔案內容 `"[llm\n"`，`config --model x` → exit 1，stderr 含該檔路徑，檔案內容沒變。
  - `existing_comments_survive`：檔案內容 `"# mine\n[limits]\nmax_tool_calls = 7\n"`，`config --model x` 之後檔案仍含 `# mine` 和 `max_tool_calls = 7`。
  - `show_with_no_file_prints_defaults`：沒有設定檔時 `config --show` → exit 0、含 `base_url: http://127.0.0.1:47831/v1` 和 `model: iq3_s`，且沒有建立檔案。
  - `bare_binary_hint_mentions_config`：不帶子命令、stdin 是終端機的情況沒辦法在測試裡造出來，所以改在 `main.rs` 的 `TERMINAL_HINT` 常數旁用一個單元測試確認字串含 `llm-bridge config`（若 `TERMINAL_HINT` 不方便從測試存取，就把它移到 `lib` 的一個 `pub const`）。

- [ ] **Step 3: 跑測試確認失敗**

Run: `cargo test config_cmd && cargo test --test config_cli`
Expected: FAIL（`not yet implemented` 或 unknown subcommand）。

- [ ] **Step 4: 實作**上面「Interfaces」和「行為」，並在 `main.rs` 接上

`check_connection`：`LlmClient::new(cfg, Duration::from_secs(5))`，外面再包 `tokio::time::timeout(Duration::from_secs(5), ...)`；逾時回 `Err("timed out after 5s")`。`LlmError` 的 `Display` 若可能帶出請求標頭就改成自己組字串；先確認它不含 key。

- [ ] **Step 5: 跑全部測試**

Run: `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
Expected: 全部 PASS，clippy 和 fmt 沒有輸出。

- [ ] **Step 6: 手動確認一次真的互動**（無法自動化，因為測試造不出終端機）

在終端機跑 `LLM_BRIDGE_CONFIG=<暫存路徑> cargo run -- config`：三題都按 Enter → 印 `沒有變更`、沒建立檔案；再跑一次，輸入新的 `model` → 檔案出現且只有 `model`。

- [ ] **Step 7: Commit**

```bash
git add src/config_cmd.rs src/lib.rs src/main.rs tests/config_cli.rs
git commit -m "feat(config): llm-bridge config sets base_url, model and api_key"
```

---

### Task 3: cargo-dist 發版流程

**Files:**
- Modify: `Cargo.toml`（加 `repository = "https://github.com/WayneWu1017/llm-bridge"`、`description`；cargo-dist 的設定放哪裡依它當時的版本決定）
- Create: `.github/workflows/release.yml`（由 `dist init` 產生，不手寫）
- Create（若該版本需要）: `dist-workspace.toml`

**Interfaces:**
- Consumes: 無。
- Produces: 推 `v*` tag 會建置兩個平台並建立 GitHub Release，附 `llm-bridge-installer.sh`、`llm-bridge-installer.ps1`、壓縮檔、updater。

- [ ] **Step 1: 安裝 cargo-dist**（這台電腦目前沒有）

Run: `cargo install cargo-dist --locked`
Expected: 裝好，`dist --version` 印出版本。

- [ ] **Step 2: 初始化**

Run: `dist init --yes`，然後檢查它問或寫入的設定：targets 只留 `x86_64-pc-windows-msvc`、`x86_64-unknown-linux-gnu`；installers 只留 `shell`、`powershell`；開啟 updater；CI 為 `github`。其他預設值照它的。若它自動加了其他平台或 installer（例如 `homebrew`、`msi`），移除。

- [ ] **Step 3: 驗證設定**

Run: `dist plan`
Expected: 列出的 artifacts 只有兩個平台的壓縮檔、`llm-bridge-installer.sh`、`llm-bridge-installer.ps1`，沒有別的平台。

- [ ] **Step 4: 本機建置驗證**（Windows 這台能建 Windows 的）

Run: `dist build --artifacts=local --target x86_64-pc-windows-msvc`
Expected: 成功，`target/distrib/` 裡有 `.zip`；解壓後執行檔 `llm-bridge.exe --version` 印出 `0.1.0`。

- [ ] **Step 5: 確認既有的 CI 不受影響**

Run: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`
Expected: PASS。`ci.yml` 沒有出現在 `git diff --stat`。

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml .github/workflows/release.yml dist-workspace.toml Cargo.lock
git commit -m "build: cargo-dist release workflow for Windows and Linux"
```

（沒有 `dist-workspace.toml` 就不要 add 它。）

- [ ] **Step 7: 發版演練（需要使用者同意才做）**

推 tag 會在公開的 GitHub 上建立 Release，屬於對外動作。這一步**先停下來問使用者**，同意後才：推這個分支、開 PR、merge 後在 main 上推 `v0.1.0-rc.1`（prerelease），到 GitHub Actions 看 release workflow 成功、Release 頁面有兩個平台的壓縮檔和兩支安裝腳本。失敗就看 Actions 的 log 修 `release.yml` 的來源設定再重新 `dist init`，不要手改產生的檔案。

---

### Task 4: README 和 spec 狀態

**Files:**
- Modify: `README.md`（「安裝」「設定」章節，新增「發版」小節）
- Modify: `docs/superpowers/specs/2026-12-03-install-and-config-design.md`（狀態行）

**Interfaces:**
- Consumes: Task 2 的 `config` 用法與輸出；Task 3 的 Release 檔名。
- Produces: 使用者文件。

- [ ] **Step 1: 改 README**

  - 「安裝」改成兩條路：一般使用者貼一行指令（Linux：`curl -fsSL https://github.com/WayneWu1017/llm-bridge/releases/latest/download/llm-bridge-installer.sh | sh && llm-bridge config`；Windows：`irm https://github.com/WayneWu1017/llm-bridge/releases/latest/download/llm-bridge-installer.ps1 | iex; & "$env:USERPROFILE\.cargo\bin\llm-bridge.exe" config`），並說明 Windows 要用完整路徑是因為目前的終端機不會更新 PATH；開發者用 `cargo install --path .`。
  - 「設定」章節開頭加 `llm-bridge config` 的三種用法（互動、旗標、`--show`）和一句「只管這三個值，其他設定手動編輯 `config.toml`」。
  - 新增「發版」小節：`git tag vX.Y.Z && git push origin vX.Y.Z`，Release 失敗時去 GitHub Actions 的 Release workflow 看 log；提到 repo 要保持公開，安裝指令才能匿名下載；更新的方式（重跑安裝指令，或 `llm-bridge-update`）。
  - `llm-bridge init` 章節不動。

- [ ] **Step 2: 開 PR 時把 spec 狀態改成已實作**

PR 開出來、有編號之後，把 spec 的狀態行改成 `狀態：已實作（PR #N，YYYY-MM-DD）`（依 `CLAUDE.md` 的規則，在同一個 PR 裡 commit，merge 後就不必再補）。

- [ ] **Step 3: 驗證**

Run: `cargo test`（確認沒有改壞）；人工把 README 裡的 URL 檔名跟 Task 3 Step 3 `dist plan` 列出的檔名逐一比對。
Expected: PASS；檔名完全一致。

- [ ] **Step 4: Commit**

```bash
git add README.md docs/superpowers/specs/2026-12-03-install-and-config-design.md
git commit -m "docs: README for one-line install and llm-bridge config"
```

---

## Self-Review 紀錄

- **Spec 涵蓋：** cargo-dist 發版 → Task 3；`config` 三種用法、保留註解與 CRLF、連線檢查、非終端機行為、`TERMINAL_HINT` → Task 1、2；README 兩條安裝路和 Windows 完整路徑 → Task 4；spec 的「實機在沒有 Rust 的電腦驗證」在 Task 3 Step 7 之後由使用者做，計畫不假裝能自動化。
- **型別一致：** `LlmEdits`、`apply_llm_edits`、`validate_base_url` 在 Task 1 定義、Task 2 使用，名稱和簽章一致。
- **Spec 沒寫、我加的決定：** `base_url` 要有 `http(s)://`、前後空白去掉（Review Focus 3）；互動模式全部保留時不建立檔案；`--show` 同時給了其他旗標時只顯示。
