# delete_file / move_file 實作計畫

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 地端模型能刪除單一檔案、搬移或改名單一檔案；兩者都能被 `revert_task` 完整還原，報告裡看得出哪些檔案是新的、哪些被刪。

**Architecture:** 不改 `store.rs` 的資料結構：`delete_file` 與 `move_file` 先呼叫 `TaskRecorder::before_write`（快照原內容）再動檔案，現有的 `revert` 對「有快照且原本存在」的項目還原內容、對「原本不存在」的項目刪除。新增兩個工具函式在 `src/tools/write.rs`；`Sandbox` 多一個公開的 `lexical_path`（用來在解析符號連結之前檢查路徑本身是不是符號連結）；`report.rs` 的 `FileChange` 多一個 `kind`，`render` 與 diff 標頭據此標示 `new` / `deleted`；`harness.rs` 加工具定義與分派。

**Tech Stack:** Rust、`similar`（diff）、tempfile（測試）。

**Spec:** `docs/superpowers/specs/2026-12-07-file-delete-move-design.md`

## Global Constraints

- 只處理**單一一般檔案**。目錄、符號連結一律拒絕，錯誤訊息要告訴模型下一步怎麼做。
- 路徑一律走 `Sandbox`（來源 `resolve`、目的地 `resolve_new`）；`.git/`、`.llm-bridge/`、專案根目錄之外的路徑被擋的行為不得放寬。
- `move_file` 不覆蓋已存在的目的地，不更新任何引用。失敗時不退而求其次用複製加刪除。
- 超過 8 MiB 的檔案拒絕刪除或搬移（快照會複製一份到磁碟）。
- `delete_file` / `move_file` 動檔案之前，一定先 `before_write`；快照失敗就不動檔案。
- 不改 `store.rs` 的 manifest 格式、`revert` 邏輯和 `SavedInput`。
- 沒有刪檔搬檔的任務，報告的 `changed:` 行與 diff 必須跟現在逐字相同（一般修改仍是 `path (+a -b)`）。
- 使用者看到的文字用繁體中文；程式識別字、工具描述、錯誤訊息與 commit 訊息用英文。每個 commit 訊息結尾加 `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。
- 每個 task 結束前 `cargo test`、`cargo clippy --all-targets -- -D warnings`、`cargo fmt --check` 都要過。

## Review Focus

1. 刪除、搬移之後 `revert_task` 的結果：刪掉的檔案回來、搬走的檔案回到原位且新位置消失、工作目錄逐位元組回到任務前。→ Task 2
2. 已經被任務動過的檔案（manifest 已有該筆）再被刪除或搬走：還原回的是**任務開始前**的內容，不是中途的內容。→ Task 2
3. 先 `create_file` 再 `delete_file` 的檔案：revert 不報錯，報告裡不出現這個檔案（前後都不存在）。→ Task 1、2
4. 空檔案被刪除、空檔案被建立：報告仍要列出（目前 `compute_changes` 會因為內容相同而略過）。→ Task 1
5. 符號連結：`resolve` 會跟著連結走到目標，直接刪會刪掉目標；必須在解析之前擋掉。→ Task 2
6. `move_file` 的來源與目的地指向同一個檔案（含 Windows 大小寫）：拒絕，不能因為「目的地已存在」的檢查順序而漏判成覆蓋。→ Task 2
7. 沒有用到新工具的任務：system prompt 多的那一句不影響既有測試；報告格式不變。→ Task 3

---

### Task 1: 報告區分新增、刪除與修改

**Files:**
- Modify: `src/report.rs`（`FileChange`、`compute_changes`、`render`）
- Test: `src/report.rs` 的 `#[cfg(test)]`

**Interfaces:**
- Produces（`src/report.rs`）：
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum ChangeKind { Modified, Created, Deleted }

  pub struct FileChange {
      pub rel: String,
      pub kind: ChangeKind,   // 新欄位
      pub added: usize,
      pub removed: usize,
      pub diff: String,
  }
  ```
  `render` 的 `changed:` 行格式：`Modified` → `src/a.rs (+3 -1)`（不變）；`Created` → `src/a.rs (new, +40)`；`Deleted` → `src/b.rs (deleted, -30)`。
  diff 標頭：`Created` 用 `--- /dev/null`、`+++ b/<rel>`；`Deleted` 用 `--- a/<rel>`、`+++ /dev/null`；`Modified` 不變（`a/<rel>`、`b/<rel>`）。

判斷規則（`compute_changes` 的 `touched` 每筆是 `(abs, existed, original)`）：
- `existed` 且檔案現在不存在 → `Deleted`（即使內容是空的也要列出）。
- 不 `existed` 且檔案現在存在 → `Created`（即使內容是空的也要列出）。
- 其他：內容相同 → 略過；不同 → `Modified`。
- 不 `existed` 且現在也不存在（建立後又刪除）→ 略過。

- [ ] **Step 1: 寫失敗的測試**
  - `deleted_file_is_reported_as_deleted`：`(abs, true, Some(b"a\nb\n"))`，磁碟上沒有這個檔案 → `kind == Deleted`、`(added, removed) == (0, 2)`、`diff` 含 `+++ /dev/null`。
  - `deleted_empty_file_is_still_reported`：`(abs, true, Some(b""))`，檔案不存在 → 回傳一筆 `Deleted`。
  - `created_empty_file_is_still_reported`：`(abs, false, None)`，磁碟上有空檔 → 一筆 `Created`。
  - `created_then_deleted_file_is_omitted`：`(abs, false, None)` 而檔案不存在 → 空結果。
  - `new_file_counts_all_added`（既有）補斷言 `kind == Created`、diff 含 `--- /dev/null`；`counts_added_removed`（既有）補斷言 `kind == Modified`。
  - `render_labels_new_and_deleted`：`changes` 含一筆 Created（+40）、一筆 Deleted（-30）、一筆 Modified（+3 -1）→ 報告的 `changed:` 行恰好是 `changed: n.rs (new, +40), d.rs (deleted, -30), m.rs (+3 -1)`。
  - 既有測試裡手動組 `FileChange { … }` 的 `change()` 輔助函式補 `kind: ChangeKind::Modified`，其餘既有 render 測試的期望字串不得變。

- [ ] **Step 2: 跑測試確認失敗**

  Run: `cargo test report:: 2>&1 | tail -20`
  Expected: 編譯失敗（`ChangeKind` 不存在）

- [ ] **Step 3: 實作**
  - `compute_changes`：先算 `exists_now = abs.exists()`（用 `symlink_metadata().is_ok()`，與 `create_file` 一致），依上面的規則決定 `kind` 或略過；內容相同只在 `Modified` 路徑略過。
  - 標頭：`similar` 的 `unified_diff().header(a, b)` 直接傳 `/dev/null` 字串即可。
  - `render`：`changed:` 行依 `kind` 組字串；`stats` 與其他行不動。
  - 產品程式碼裡只有 `compute_changes` 建立 `FileChange`；`harness.rs` 用 `compute_changes(...).is_empty()` 判斷「有沒有改檔」，語意不變（刪檔也算有改）。

- [ ] **Step 4: 跑測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
  Expected: 全部 PASS（既有的 harness、e2e 報告斷言不受影響）

- [ ] **Step 5: Commit**

  ```bash
  git add src/report.rs
  git commit -m "feat(report): mark new and deleted files in the changed list"
  ```

---

### Task 2: `delete_file`、`move_file` 與還原

**Files:**
- Modify: `src/sandbox.rs`（公開 `lexical_path`）、`src/tools/write.rs`、`src/tools/mod.rs`（常數）
- Test: `src/tools/write.rs` 的 `#[cfg(test)]`（沿用該檔的 `recorder()` 輔助函式與 `read::tests::project()`）

**Interfaces:**
- Produces（`src/sandbox.rs`）：
  ```rust
  /// The path joined onto the root and normalized, without touching the filesystem
  /// (symlinks are not followed). Fails like `resolve` when it leaves the root.
  pub fn lexical_path(&self, rel: &str) -> Result<PathBuf, SandboxError>
  ```
  （包裝現有的私有 `lexical`，不改它的行為。）
- Produces（`src/tools/mod.rs`）：`pub const MAX_MOVE_BYTES: usize = 8 * 1024 * 1024;`
- Produces（`src/tools/write.rs`）：
  ```rust
  pub fn delete_file(sb: &Sandbox, rec: &TaskRecorder, path: &str) -> Result<String, ToolError>
  pub fn move_file(sb: &Sandbox, rec: &TaskRecorder, from: &str, to: &str) -> Result<String, ToolError>
  ```
  成功訊息：`deleted src/a.rs` / `moved src/a.rs -> src/b.rs`。

共用檢查（內部函式 `check_movable(sb, path) -> Result<PathBuf, ToolError>`，回傳來源的絕對路徑）：
1. `sb.lexical_path(path)?`，再 `symlink_metadata`：是符號連結 → `Invalid("'<path>' is a symbolic link; symbolic links are not supported")`。
2. `abs = sb.resolve(path)?`（不存在 → 既有的 `NotFound`）。
3. `abs.is_dir()` → `Invalid("'<path>' is a directory; use these tools on files: list_dir it and handle each file")`。
4. 檔案大小 > `MAX_MOVE_BYTES` → `Invalid("'<path>' is <size>; too large to delete or move")`（大小格式沿用 `read.rs` 的 `human_size`；若它是私有的就改成 `pub(crate)`）。

`delete_file`：`check_movable` → `rec.before_write(&abs)?` → `std::fs::remove_file(&abs)?`。
`move_file`：
1. `from_abs = check_movable(from)`。
2. `to_abs = sb.resolve_new(to)?`。
3. `to_abs == from_abs`（Windows 用不分大小寫比較，沿用 `Sandbox` 內 `contains` 的做法，或比較 canonical 路徑）→ `Invalid("'<from>' and '<to>' are the same file")`。
4. `symlink_metadata(&to_abs)` 成功（含懸空連結）→ `Exists(to)`。
5. `rec.before_write(&from_abs)?`；`rec.before_write(&to_abs)?`。
6. `create_dir_all(to_abs.parent())`；`std::fs::rename(&from_abs, &to_abs)?`。

- [ ] **Step 1: 寫失敗的測試**

  `delete_file`：
  - `delete_removes_the_file_and_revert_restores_it`：刪除成功、檔案不在；`rec.finalize()`、`store.revert("t1", false)` 後內容逐位元組回來，`RevertReport.restored == ["src/a.rs"]`。
  - `delete_missing_file_is_not_found`、`delete_directory_is_refused`（訊息含 `list_dir`）。
  - `delete_symlink_is_refused`（只在 Unix 跑：`#[cfg(unix)]`，建符號連結指向專案內的檔案；斷言連結目標沒被刪）。
  - `delete_rejects_escape_git_and_bridge_dir`：`../x`、`.git/config`、`.llm-bridge/x` 都回 `ToolError::Sandbox(_)`，檔案不受影響。
  - `delete_too_large_file_is_refused`：寫 `MAX_MOVE_BYTES + 1` 個位元組，回 `Invalid` 且檔案還在、沒有快照。
  - `delete_a_file_the_task_created_leaves_nothing`：`create_file` 再 `delete_file`；`finalize` 後 `revert` 不報錯、檔案不存在。
  - `delete_after_edit_restores_the_original_content`：`edit_file` 再 `delete_file`；revert 後內容是**編輯前**的（Review Focus 2）。

  `move_file`：
  - `move_renames_and_revert_restores_both_sides`：搬完 `from` 不在、`to` 有原內容；revert 後 `from` 回來、`to` 不存在（`restored` 含 from、`deleted` 含 to）。
  - `move_creates_parent_dirs`：`to` 在不存在的資料夾裡。
  - `move_refuses_existing_destination`：回 `Exists`，兩個檔案都沒動，也沒有留下快照以外的副作用（`from` 內容不變）。
  - `move_same_path_is_refused`：`from == to` → `Invalid`；另一個案例 `src/../src/a.rs` 這種正規化後相同的寫法同樣被拒。
  - `move_rejects_escape`：`to = "../x"` 與 `from = "../x"` 都被擋。
  - `move_directory_is_refused`。
  - `move_then_revert_after_second_move`：`a -> b` 再 `b -> c`；revert 後 `a` 回來、`b`、`c` 都不在（Review Focus 1、2）。

  在 `src/sandbox.rs` 加 `lexical_path_does_not_follow_symlinks_and_rejects_escape`。

- [ ] **Step 2: 跑測試確認失敗**

  Run: `cargo test tools::write sandbox:: 2>&1 | tail -20`
  Expected: 編譯失敗

- [ ] **Step 3: 實作**：照 Interfaces 的流程。錯誤一律用既有的 `ToolError` 變體；不新增變體。

- [ ] **Step 4: 跑測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
  Expected: 全部 PASS

- [ ] **Step 5: Commit**

  ```bash
  git add src/sandbox.rs src/tools/mod.rs src/tools/write.rs src/tools/read.rs
  git commit -m "feat(tools): delete_file and move_file with snapshot-based revert"
  ```

---

### Task 3: harness 接線與提示詞

**Files:**
- Modify: `src/harness.rs`（`local_tool_defs`、`dispatch`、「unknown tool」字串、`tool_label`、import）、`src/prompt.rs`
- Test: `src/harness.rs`、`src/prompt.rs`

**Interfaces:**
- Produces：`local_tool_defs()` 變成 8 個，順序固定為 `read_file, list_dir, grep, edit_file, create_file, delete_file, move_file, finish`。
  - `delete_file`：描述 `Delete one file. It can be restored by revert_task. Directories are not supported.`，參數 `path`（required）。
  - `move_file`：描述 `Move or rename one file. 'to' must not exist. Imports and references are not updated: grep for the old path afterwards.`，參數 `from`、`to`（都 required）。
- `dispatch` 的 unknown tool 提示改成 `available: read_file, list_dir, grep, edit_file, create_file, delete_file, move_file, finish`。
- `tool_label`：沒有 `path` 但有字串 `from` 時，標籤用 `move_file <from>`（進度顯示用）。
- `system_prompt`：第 4 點改成 `4. Use create_file only for files that do not exist yet. To remove or rename a file use delete_file or move_file; references are not updated, so grep for the old path and fix it afterwards.`（編號不變，條件式的 `run_check` 那一步仍照舊插在 5 之前）。

- [ ] **Step 1: 寫失敗的測試**
  - `local_tools_are_defined`（既有）：名單改成上面的 8 個。
  - `delete_file_through_the_loop`：腳本 `delete_file {"path": "src/a.txt"}` → `finish`；報告 `changed: src/a.txt (deleted, -1)`，檔案不在。
  - `move_file_through_the_loop`：腳本 `move_file {"from": "src/a.txt", "to": "src/b.txt"}` → `finish`；報告的 `changed:` 同時含 `src/a.txt (deleted, -1)` 與 `src/b.txt (new, +1)`。
  - `move_then_grep_old_path_then_edit`：`move_file`、`grep`（舊名稱）、`edit_file` 的流程，確認工具結果與最終內容。
  - `deleted_files_revert_after_the_task`：任務結束後 `e.store.revert("t1", false)`，`src/a.txt` 回到 `hello\n`。
  - `continue_after_delete_keeps_one_baseline`：先讓任務刪檔後撞 `max_tool_calls` 變 `GaveUp`（沿用 manager 測試的 `limited` 手法），`continue_task` 後 `revert_task` 還原到**最初**的內容（放在 `src/manager.rs` 測試）。
  - `bad_arguments_are_reported_as_errors`：`delete_file {}`、`move_file {"from": "a"}` → `Error:` 開頭的 tool result，任務繼續。
  - `unknown_tool_lists_new_tools`：既有的 unknown tool 測試（約 1092 行）補斷言訊息含 `delete_file`、`move_file`。
  - `src/prompt.rs`：`prompt_mentions_delete_and_move`（含 `delete_file` 與 `move_file`）；既有的編號測試仍通過。

- [ ] **Step 2: 跑測試確認失敗**

  Run: `cargo test --lib 2>&1 | grep -E "FAILED|error" | head`

- [ ] **Step 3: 實作**：照 Interfaces；`dispatch` 分支用 `arg(&args, "path")`、`arg(&args, "from")`、`arg(&args, "to")`，錯誤包成字串，跟其他工具一致。

- [ ] **Step 4: 跑測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
  Expected: 全部 PASS（e2e 的報告斷言若因 `changed:` 格式變動而失敗，代表 Task 1 的向下相容有漏，回頭修）

- [ ] **Step 5: Commit**

  ```bash
  git add src/harness.rs src/prompt.rs src/manager.rs
  git commit -m "feat(harness): offer delete_file and move_file to the local model"
  ```

---

### Task 4: 文件

**Files:**
- Modify: `README.md`

- [ ] **Step 1: README**
  - 工具清單那段（約第 292 行）改成：`改檔：`edit_file`（…）、`create_file`、`delete_file`（刪一個檔案）、`move_file`（搬移或改名一個檔案，目的地不能已存在，不會更新 import 或引用）。`，並註明只處理單一檔案、不處理目錄，刪除與搬移都能被 `revert_task` 還原。
  - 報告範例若有 `changed:` 行，補一個含 `(new, …)` 與 `(deleted, …)` 的說明句（不必改現有範例）。

- [ ] **Step 2: 驗證**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`

- [ ] **Step 3: Commit**

  ```bash
  git add README.md
  git commit -m "docs: delete_file and move_file"
  ```

---

## 收尾

- 開 PR 時，依 `CLAUDE.md` 的 spec 封存規則，在同一個 PR 把 `2026-12-07-file-delete-move-design.md` 的狀態行改成 `狀態：已實作（PR #N，YYYY-MM-DD）`，先填入實際的 PR 編號。
- 手動驗證（不能自動化）：在真實專案上委派一個需要搬檔的重構任務，確認舊檔真的消失、`revert_task` 後工作目錄完全回到任務前（`git status` 乾淨）。
- spec §7 的兩個待確認事項維持開放：目錄支援（看實測是否常出現連續搬同一資料夾）、Windows 只改大小寫的改名（目前會因為「同一個檔案」被拒）。

## Self-review

- **Spec 覆蓋：** §3.1 工具定義 → Task 3；§3.2 規則（沙箱、一般檔案、符號連結、大小上限、`move_file` 不覆蓋、同一檔案、建父目錄、`rename`）→ Task 2；§3.3 快照與 revert 的各種情況 → Task 2、3 的測試；§3.4 報告標示 → Task 1；§3.5 提示詞、工具清單、unknown tool 字串 → Task 3；§5 測試清單的每一項都對得到測試；§6 驗收 → 收尾的手動驗證。
- **型別一致：** `ChangeKind`、`FileChange.kind`、`Sandbox::lexical_path`、`MAX_MOVE_BYTES`、`delete_file` / `move_file` 的簽名在各 task 的名稱一致。
- **已知取捨：** 空檔案的新增與刪除現在會出現在報告裡，這是行為變動（原本內容相同就略過）；搬檔在報告裡是一個 `deleted` 加一個 `new`，不做 rename 偵測；刪除符號連結本身不支援（要刪連結的任務很少，且 `resolve` 的語意會讓實作變複雜）。
