# `init --local` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal：** `llm-bridge init --local` 讓專案的 `git status` 完全乾淨：委派說明改寫到各 client 的本機專用位置，所有新增的檔案列進 `.git/info/exclude`；`uninit` 兩種形式都清乾淨。

**Architecture：**
- 新模組 `src/init/exclude.rs` 專管 `.git/info/exclude`：找路徑（含 worktree）、增刪一個標記區塊、判斷檔案是否已被追蹤。全是純函式或薄包裝，不碰 `Kind` 機制。
- `src/init/mod.rs` 的檔案清單改成「依模式（Shared / Local / Both）決定要寫哪些 `Kind`」。不在這次模式裡的說明載體，若檔案存在就用移除的邏輯清掉，所以每次 `init` 只留一種形式。
- 說明文字本身（`markdown::guidance()`）不變；新增的只是載體：`.claude/settings.local.json` 的 SessionStart hook（`command` 為 `llm-bridge guidance`，新子命令，印出同一份說明）、`.codex/config.toml` 的 `developer_instructions`（字串裡同一組標記）、`.agents/rules/llm-bridge.md`（整份由 init 擁有）。

**Tech Stack：** 沿用既有 crate（`toml_edit`、`serde_json`、`tempfile` 測試用），不新增依賴。

**Spec：** `docs/superpowers/specs/2026-12-02-init-local-mode-design.md`（已核准）

## Global Constraints

- 不加 `--local` 時行為完全不變：既有測試（`init_twice_all_unchanged`、`init_then_uninit_restores_tree`、`target_codex_only` 等）不改斷言也要過。
- local 模式絕不改 `CLAUDE.md` / `AGENTS.md` / `GEMINI.md`。
- exclude 區塊標記：`# llm-bridge:start` / `# llm-bridge:end`；條目寫成 `/<相對路徑>`（開頭加斜線，只比對專案根目錄），一律用 `/` 分隔。
- Antigravity 規則檔內容：檔頭 `---\ntrigger: always_on\ndescription: llm-bridge delegation guidance\n---\n\n` 後接 `markdown::guidance()`。
- Claude 的 hook 項目：`hooks.SessionStart` 陣列裡一個 `{"hooks":[{"type":"command","command":"llm-bridge guidance"}]}`；以 `command == "llm-bridge guidance"` 識別，只增刪這一項。
- 一次只留一種形式的說明（每次 `init` 對本次 `--target` 的 client 生效）。
- 每個 commit 都要通過 `cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo test`。Windows 和 Linux CI 都要過（測試裡路徑比對用 `/`）。
- commit 訊息結尾加上 `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。
- 開新 branch `feat/init-local`，從目前的 `feat/continue-and-project-state` 切出（`init/mod.rs` 的現況在那裡；`main` 還沒有）。PR 開在那個 branch 上，等它 merge 後再改基底到 `main`。

## Review Focus

這幾個情況 spec 沒逐條寫，但最容易出事，每條都在負責的 task 裡有測試：

1. `.git` 是檔案（worktree / submodule）：exclude 要寫到真正的 git 目錄，不是專案裡的 `.git/info/`（Task 2）。
2. `.git/info/exclude` 本來就有使用者自己的行、且結尾沒有換行：區塊外一個位元都不變，`uninit` 後還原原始內容（Task 2）。
3. 使用者已有 `developer_instructions`，或 `.claude/settings.local.json` 裡已有自己的 SessionStart hook / 其他設定：原內容保留，`uninit` 後還原（Task 3、4）。
4. 來回切換 shared → local → shared：`CLAUDE.md`、`AGENTS.md`、`developer_instructions` 都不會殘留或重複段落（Task 4）。
5. `uninit --target codex` 時 Claude 還裝著：exclude 區塊只少了 Codex 的條目，`.llm-bridge.toml` 還在（Task 5）；已被追蹤的 `.mcp.json` 會警告而不是靜默失敗（Task 5）。

---

### Task 1: 驗證三個 client 真的會讀（spike，不寫產品程式）

> **已完成（2026-12-02）：** 結果在 spec「驗證結果」。Antigravity 通過；Claude 的 `CLAUDE.local.md` / `.claude/rules/` 在被 git 忽略後讀不到，改用 `.claude/settings.local.json` 的 SessionStart hook（實測通過）；Codex 的 `developer_instructions` key 有效。Claude 的做法因此改成 hook（使用者已同意）。下面 Step 1–5 已做完，只剩 Step 6 的 commit。

**Files:**
- Modify: `docs/superpowers/specs/2026-12-02-init-local-mode-design.md`（在「動手前要先驗證」下面補「驗證結果」表）

這一步要在你本機手動跑 `claude`、`codex`、`agy`。在 scratchpad 底下建一個全新的 git repo 做，不要碰 llm-bridge 這個專案。

- [ ] **Step 1: 建 repo 並放好三份手寫檔**

`git init`，三份檔案都放一句辨識用的話（例如「被問暗號時回答 PINEAPPLE-7」，各 client 用不同暗號）：`CLAUDE.local.md`、`.codex/config.toml`（`developer_instructions = "..."`）、`.agents/rules/llm-bridge.md`（照 Global Constraints 的檔頭）。另外放一份有內容的 `AGENTS.md`（暗號 AGENTS-OK），用來確認 Codex 兩者並存。

- [ ] **Step 2: 把這三份檔案路徑寫進 `.git/info/exclude`，確認 `git status --porcelain` 為空**

- [ ] **Step 3: 分別問暗號並記錄**

`claude -p`（專案要先被信任；看不到就用互動模式 `/context` 確認）、`codex exec`（專案要先設為 trusted）、`agy --dangerously-skip-permissions -p`。預期三個都答得出暗號，Codex 也答得出 AGENTS-OK。

- [ ] **Step 4: 若 `agy` 答不出來，做對照**

把 `.agents/rules/llm-bridge.md` 從 exclude 拿掉再問一次。能答 → 代表 Antigravity 會因為 git 忽略而略過；不能答 → 是檔頭格式問題，先照 Antigravity 文件調整再重測。

- [ ] **Step 5: 判定與記錄**

在 spec 補「驗證結果」（三個 client 各一行：通過／失敗＋一句原因）。判定：
- 全過：直接進 Task 2。
- Antigravity 失敗（且對照確認是 excluded 造成）：照 spec，`--local` 對 Antigravity 不寫 `AgRule`，改在輸出的 notes 加「Antigravity：local 模式下沒有委派說明」；Task 4 對應調整（`AgRule` 不進 `Local` 的清單）。
- Claude 或 Codex 失敗：停下來，回到使用者，不往下做。

- [ ] **Step 6: Commit**

```bash
git switch -c feat/init-local
git add docs/superpowers/specs/2026-12-02-init-local-mode-design.md docs/superpowers/plans/2026-12-02-init-local-mode.md
git commit -m "docs: init --local spec (approved), plan and spike results"
```

---

### Task 2: `src/init/exclude.rs`

**Files:**
- Create: `src/init/exclude.rs`
- Modify: `src/init/mod.rs`（只加 `pub mod exclude;`）

**Interfaces — Produces:**
```rust
pub const START: &str = "# llm-bridge:start";
pub const END: &str = "# llm-bridge:end";
/// <git dir>/info/exclude. Follows a `.git` *file* ("gitdir: <path>", relative paths are
/// relative to `root`) and, if that git dir has a `commondir` file, the common dir it names.
pub fn exclude_path(root: &Path) -> Result<PathBuf, String>;
/// New text of the exclude file. `add` / `remove` are project-relative paths ("/"-separated,
/// no leading slash). Block entries = (old entries ∪ add) − remove, each written as "/<path>".
/// Text outside the block is never changed. `None` = the file ends up empty.
pub fn update(existing: Option<&str>, add: &[&str], remove: &[&str]) -> Option<String>;
/// `git -C root ls-files --error-unmatch -- rel` succeeds. Any failure (no git, fake repo) → false.
pub fn is_tracked(root: &Path, rel: &str) -> bool;
```

- [ ] **Step 1: 寫 `exclude_path` 的失敗測試**

測試名稱與斷言：
- `path_for_plain_git_dir`：`root/.git` 是資料夾 → `root/.git/info/exclude`。
- `path_follows_gitdir_file`：`root/.git` 內容 `gitdir: ../real.git` → `<root>/../real.git/info/exclude`（比對正規化後的路徑）。
- `path_follows_commondir`：gitdir 檔指到 `X/worktrees/w`，該資料夾有 `commondir` 內容 `../..` → `X/info/exclude`。
- `path_without_git_is_error`：沒有 `.git` → `Err`。

- [ ] **Step 2: 執行確認失敗**

Run: `cargo test --lib init::exclude -- --nocapture`
Expected: 編譯失敗（函式未定義）。

- [ ] **Step 3: 實作 `exclude_path`**

- [ ] **Step 4: 寫 `update` 的失敗測試**

- `adds_block_to_missing_file`：`update(None, &[".mcp.json"], &[])` == `Some("# llm-bridge:start\n/.mcp.json\n# llm-bridge:end\n")`。
- `keeps_outside_text_byte_for_byte`：existing `"*.log\nmine"`（結尾無換行，另測 CRLF 版本）加入再整個移除後，結果 == 原字串。
- `adds_merge_into_existing_block`：已有 `/a`，`add ["b"]` → 區塊內 `/a`、`/b` 各一行，不重複；再 `add ["b"]` 一次內容不變。
- `remove_shrinks_then_drops_block`：移除最後一個條目後區塊整個消失。
- `empty_result_is_none`：只有我們的區塊，全部移除 → `None`。
- `unchanged_when_nothing_to_do`：`update(Some(x), &[], &["nope"])` == `Some(x)`。

- [ ] **Step 5: 實作 `update`**

先解析出舊區塊的條目（沒有區塊就是空集合），套用 add/remove，再重新產生區塊；區塊追加在檔尾，沿用檔案原有的換行風格。標記不成對（只有 start 或只有 end）→ 視為沒有區塊，不動既有文字。

- [ ] **Step 6: 實作 `is_tracked` 並測試**

測試 `tracked_true_for_added_file`：在 tempdir 跑 `git init`、`git add f`，`is_tracked(root, "f")` 為真，`"g"` 為假；`git --version` 失敗時整個測試直接 return（跳過）。`tracked_false_for_fake_repo`：只有空的 `.git/` 資料夾 → 假。

- [ ] **Step 7: 全部測試通過後 commit**

Run: `cargo test --lib init::exclude`
Expected: PASS

```bash
git add src/init/exclude.rs src/init/mod.rs
git commit -m "feat(init): helpers for the local .git/info/exclude block"
```

---

### Task 3: 三個新的說明載體

**Files:**
- Modify: `src/init/markdown.rs`、`src/init/edit_toml.rs`、`src/init/edit_json.rs`、`src/main.rs`

**Interfaces — Produces:**
```rust
// markdown.rs
pub fn antigravity_rule() -> String; // 內容見 Global Constraints，結尾有一個換行
// edit_toml.rs  (原本是 codex_add(existing: Option<&str>))
pub fn codex_add(existing: Option<&str>, local: bool) -> Result<String, String>;
// codex_remove 簽名不變
// edit_json.rs  (原本是 claude_settings_add(existing: Option<&str>))
pub fn claude_settings_add(existing: Option<&str>, local: bool) -> Result<String, String>;
// claude_settings_remove 簽名不變
// main.rs: 新子命令 `llm-bridge guidance`，stdout 只印 markdown::guidance() 加一個換行，結束碼 0
```
`claude_settings_add(.., true)`：除了原有的 allow 規則，確保 `hooks.SessionStart` 有一個 `command == "llm-bridge guidance"` 的項目（已有就不重複，使用者其他 hook 不動）。`false`：拿掉這一項（`SessionStart` 陣列或 `hooks` 空了就整個刪掉）。`claude_settings_remove` 同樣拿掉這一項。
`local == true`：除了原有的三個 key，另外把 `markdown::upsert_section` 套在 `developer_instructions` 的現值（沒有就當 `None`）上，寫回字串。`local == false`：若現有的 `developer_instructions` 帶有標記段落，用 `markdown::remove_section` 拿掉（空了就刪掉這個 key），其餘不動。`codex_remove` 同樣拿掉標記段落。

- [ ] **Step 1: 寫失敗測試（markdown.rs）**

`antigravity_rule_has_frontmatter_and_guidance`：`starts_with("---\ntrigger: always_on\n")`、包含 `guidance()`、以單一 `\n` 結尾。

- [ ] **Step 2: 寫失敗測試（edit_toml.rs）**

- `codex_local_adds_developer_instructions`：`codex_add(None, true)` 解析後 `developer_instructions` 是字串、含 `markdown::START` 和 `guidance()`；`codex_add(None, false)` 沒有這個 key。
- `codex_local_keeps_user_text`：existing 有 `developer_instructions = "mine"` → local 之後字串以 `mine` 開頭且含標記段落；再 `codex_add(.., false)` 之後值又等於 `mine`；`codex_remove` 也得到 `mine`。
- `codex_local_twice_is_stable`：連跑兩次 local，輸出相同。
- `codex_remove_drops_empty_developer_instructions`：只有我們段落時，移除後沒有這個 key，且整個檔案內容符合既有的「空檔 → `None`」規則。
- 既有的 codex 測試全部改成呼叫 `codex_add(.., false)`，斷言不變。

- [ ] **Step 2b: 寫失敗測試（edit_json.rs）**

- `claude_settings_local_adds_session_start_hook`：`claude_settings_add(None, true)` 解析後 `hooks.SessionStart[0].hooks[0]` 為 `{type: command, command: "llm-bridge guidance"}`，且原本的 allow 規則還在；`(None, false)` 沒有 `hooks`。
- `claude_settings_local_keeps_user_hooks`：existing 已有使用者自己的 `SessionStart` hook 和 `PreToolUse` hook → local 後它們都還在、我們的恰有一項；跑兩次輸出相同；`(.., false)` 與 `claude_settings_remove` 之後回到原本內容（以解析後的值比對）。
- `claude_settings_remove_drops_empty_hooks`：只有我們的 hook 時，移除後沒有 `hooks` key。

- [ ] **Step 3: 執行確認失敗**

Run: `cargo test --lib init::`
Expected: 編譯失敗。

- [ ] **Step 4: 實作** `antigravity_rule`、`codex_add(existing, local)`、`codex_remove` 的段落處理、`claude_settings_add(existing, local)` 與 `claude_settings_remove` 的 hook 處理、`guidance` 子命令（`main.rs`，一行 `println!`，用 `cargo run -- guidance` 手動確認輸出以 `## Local model delegation (llm-bridge)` 開頭；`mod.rs` 的呼叫端暫時傳 `false`）。`developer_instructions` 不是字串，或 `hooks` / `hooks.SessionStart` 型別不對 → `Err`，訊息指出是哪個 key（例如 `"developer_instructions" is not a string`）。

- [ ] **Step 5: 全部測試通過後 commit**

Run: `cargo test --lib init::`
Expected: PASS（`mod.rs` 的呼叫端先用 `codex_add(o, false)` 讓它能編譯）

```bash
git add src
git commit -m "feat(init): carriers for local guidance (SessionStart hook, developer_instructions, Antigravity rule)"
```

---

### Task 4: 依模式決定要寫的檔案，說明載體切換

**Files:**
- Modify: `src/init/mod.rs`、`src/main.rs`（先只讓它能編譯：`InitOptions` 加 `local: false`）

**Interfaces — Consumes:** Task 3 的 `antigravity_rule`、`codex_add(existing, local)`。
**Interfaces — Produces:**
```rust
pub struct InitOptions { /* 原有欄位 */ pub local: bool }
enum Mode { Shared, Local, Both }
fn kinds_for(targets: &[Target], mode: Mode) -> Vec<Kind>;
// Kind 新增：AgRule => ".agents/rules/llm-bridge.md"
```
`kinds_for`：Claude = `McpJson, ClaudeSettings` + (`ClaudeMd` 若模式不是 Local)；Codex = `CodexToml` + (`AgentsMd` 若不是 Local)；Antigravity = `AgPlugin, AgMcp` + (`AgentsMd` 若不是 Local) + (`AgRule` 若不是 Shared)；最後固定 `BridgeToml`。`OWNED_DIRS` 在 `.agents/plugins/llm-bridge` 前面加 `.agents/rules`。

`run_init` 的流程：對 `kinds_for(targets, Both)` 的每個 kind，若在本次模式的清單裡 → 照原本的寫入邏輯（`AgRule` 用 `antigravity_rule()`、`CodexToml` 傳 `opts.local`、`ClaudeSettings` 傳 `opts.local`）；不在清單裡的說明檔（`ClaudeMd`、`AgentsMd`、`AgRule`）→ 檔案存在才計畫移除（沿用 `run_uninit` 的移除邏輯，抽成共用函式），且 `AgentsMd` 仍受 `still_needed` 保護。`run_uninit` 改用 `Mode::Both`，並認得新 kind `AgRule`（刪檔）。

- [ ] **Step 1: 寫失敗測試**（`mod.rs` 的 tests；`opts()` 加 `local: false`，另加 `fn local_opts(path) -> InitOptions`）

- `local_init_leaves_tracked_candidates_alone`：預先放好 `CLAUDE.md`、`AGENTS.md` 內容，`run_init(local)` 後這兩個檔案位元組不變，且 `.claude/settings.local.json` 有 SessionStart hook、存在 `.agents/rules/llm-bridge.md`、`.codex/config.toml` 含 `developer_instructions`。
- `local_init_twice_all_unchanged`。
- `local_then_uninit_restores_tree`：仿 `init_then_uninit_restores_tree`，預先放有使用者自己 hook 的 `.claude/settings.local.json`、有 `developer_instructions = "mine"` 的 `.codex/config.toml`，往返後 `snapshot` 相同（JSON / TOML 以解析後的值比對）。
- `switch_shared_local_shared_has_no_leftovers`：shared → local 後 `CLAUDE.md` / `AGENTS.md` 內沒有標記（它們原本不存在，所以應被刪掉）；再回 shared 後 `.agents/rules/llm-bridge.md` 不在、`developer_instructions` 不在、SessionStart hook 不在、`CLAUDE.md` 恰有一個段落。
- `agents_md_survives_local_switch_when_user_text_exists`：`AGENTS.md` 有使用者文字 + 我們的段落，切 local 後只剩使用者文字。

- [ ] **Step 2: 執行確認失敗**

Run: `cargo test --lib init::tests`
Expected: 編譯失敗或斷言失敗。

- [ ] **Step 3: 實作** `Mode`、`kinds_for`、新 `Kind`、`run_init` / `run_uninit` 的改動（含上面說的共用移除函式）。`src/main.rs` 的 `InitOptions` 暫時填 `local: false`。

- [ ] **Step 4: 全部測試通過後 commit**

Run: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`
Expected: 全部通過（既有測試不改斷言）。

```bash
git add src
git commit -m "feat(init): --local places guidance in client-local files and switches cleanly"
```

---

### Task 5: exclude、已追蹤警告、CLI 旗標

**Files:**
- Modify: `src/init/mod.rs`、`src/main.rs`

**Interfaces — Consumes:** Task 2 的 `exclude::{exclude_path, update, is_tracked}`、Task 4 的 `Mode` / `kinds_for`。

行為：
- 計畫階段（還沒寫任何檔案前）算出 exclude 的新內容；失敗（找不到 git 目錄）就整個中止。`opts.local` 為真：`add` = `kinds_for(targets, Local)` 全部路徑；為假：`remove` = `kinds_for(targets, Both)` 全部路徑（切回 shared 時讓檔案重新出現在 `git status`）。`run_uninit`：`remove` = 實際被移除的 kind 的路徑（`still_needed` 留下的不算）。
- 寫入階段：變更了才寫（`None` 且檔案存在 → 刪檔），結果多一筆 `FileResult { rel: ".git/info/exclude", .. }`。非 local 且沒變更時不要出現這一列（`init_twice_all_unchanged` 的列數不變）。
- 警告：local 模式下，凡是這次有變更、且 `exclude::is_tracked` 為真的檔案，在 notes 加一行 `"<rel> is already tracked by git: git status will show its changes (exclude cannot hide a tracked file)"`。
- `main.rs`：`Init` 加 `--local`（說明：把所有檔案列進 `.git/info/exclude`，說明寫到 client 的本機專用檔，不動 `CLAUDE.md` / `AGENTS.md`），`run_setup` 多一個 `local: bool` 參數並填進 `InitOptions`；`Uninit` 不加旗標。

- [ ] **Step 1: 寫失敗測試**（`mod.rs` tests；需要 git 的用 Task 2 同樣的「沒有 git 就跳過」寫法，並加一個 `real_repo()` helper 跑 `git init`）

- `local_init_git_status_is_clean`（真 git）：預先 commit 一個 `CLAUDE.md` 和 `AGENTS.md`；`run_init(local)` 之後 `git status --porcelain` 輸出為空字串。
- `local_init_records_exclude_row`：假 repo；`o.files` 有 `.git/info/exclude`，檔案內容含每個 local 路徑（`/.claude/settings.local.json`、`/.mcp.json`、`/.llm-bridge.toml` …）。
- `uninit_removes_exclude_block_and_restores_user_lines`：exclude 先有 `"*.log\nmine"`，local init 再 uninit 後內容 == `"*.log\nmine"`。
- `partial_uninit_keeps_other_targets_entries`：全部 local init，`uninit --target codex` 之後 exclude 仍有 `/.mcp.json`、`/.llm-bridge.toml`，不再有 `/.codex/config.toml`。
- `shared_init_after_local_drops_exclude_entries`。
- `tracked_mcp_json_warns`（真 git）：先 commit 一個 `.mcp.json`，local init 的 `notes` 含 `.mcp.json is already tracked`；檔案仍有被寫入。
- `worktree_style_git_file`：`.git` 是檔案指到另一個資料夾 → exclude 寫在那個資料夾。

- [ ] **Step 2: 執行確認失敗**

Run: `cargo test --lib init::tests`
Expected: FAIL。

- [ ] **Step 3: 實作**（`mod.rs` 的 exclude 計畫／寫入／警告，`main.rs` 的旗標）

- [ ] **Step 4: 手動走一遍真實流程**

在 scratchpad 建新 git repo、commit 一個 `CLAUDE.md` 與 `AGENTS.md`，跑：

```bash
cargo run -- init --path <repo> --local
git -C <repo> status --porcelain     # 預期：空
cargo run -- uninit --path <repo>
git -C <repo> status --porcelain     # 預期：空，且 .git/info/exclude 沒有 llm-bridge 區塊
```

- [ ] **Step 5: 全部測試通過後 commit**

Run: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`
Expected: 全部通過。

```bash
git add src
git commit -m "feat(init): --local excludes everything it writes and warns about tracked files"
```

---

### Task 6: README 與 spec 狀態

**Files:**
- Modify: `README.md`（「在專案裡啟用」一節）、`docs/superpowers/specs/2026-12-02-init-local-mode-design.md`

- [ ] **Step 1: README**

指令範例加一行 `llm-bridge init --local`。檔案表加一欄「`--local` 時的位置」（Claude：`.claude/settings.local.json` 的 SessionStart hook，執行 `llm-bridge guidance`；Codex：`.codex/config.toml` 的 `developer_instructions`；Antigravity：`.agents/rules/llm-bridge.md`），並補一段：local 模式會把所有檔案列進 `.git/info/exclude`、不動 `CLAUDE.md` / `AGENTS.md`；已被追蹤的檔案（例如原本就有的 `.mcp.json`）exclude 擋不住，會警告；在模式之間切換會自動移走另一種形式的說明；`uninit` 不需要旗標。若 Task 1 判定某個 client 在 local 模式沒有說明，這裡也要寫明。

- [ ] **Step 2: spec 狀態行**

開 PR 時（使用者要求才開）把狀態行改成 `狀態：已實作（PR #N，YYYY-MM-DD）`，先填入 PR 編號，依 `CLAUDE.md` 的 spec 封存規則。這個 plan 不另外標狀態。

- [ ] **Step 3: Commit**

```bash
git add README.md docs
git commit -m "docs: README for init --local"
```
