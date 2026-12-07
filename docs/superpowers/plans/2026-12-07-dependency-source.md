# 唯讀查看相依套件原始碼（`dep:`）實作計畫

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 地端模型能用 `read_file`、`list_dir`、`grep` 讀專案相依的 Rust 套件原始碼（`dep:<套件>/...`），不再靠猜 module path；寫入類工具碰到 `dep:` 一律拒絕。

**Architecture:** 新模組 `src/deps.rs` 負責「找出套件與其本機原始碼目錄」：解析 `Cargo.lock`，對每個 registry 套件檢查 `$CARGO_HOME/registry/src/*/<名稱>-<版本>/` 是否存在，結果存成 `DepRoots`。`Sandbox` 持有一份 `Arc<DepRoots>`，新增 `resolve_readable`（`dep:` 走查表，其餘走原本的 `resolve`）；`resolve`／`resolve_new`／`lexical_path` 遇到 `dep:` 一律回「唯讀」錯誤，所以寫入工具天然拒絕。`DepRoots` 在 manager 建立任務時算一次，放進 `TaskInput`（跟 `check` 同一個模式），harness 據此決定要不要在工具描述與提示詞裡提 `dep:`。

**Tech Stack:** Rust、`toml`（解析 `Cargo.lock`）、`ignore`（walker）、`directories`（找 home）、tempfile（測試）。

**Spec:** `docs/superpowers/specs/2026-12-07-dependency-source-design.md`

## Global Constraints

- 第 1 階段只做 Rust；只讀 `Cargo.lock`，不呼叫 `cargo`、不連網、不下載。Node／Python 不在這份計畫。
- 允許讀的只有「`Cargo.lock` 解析出來、且本機真的有的個別套件目錄」。`~/.cargo` 其餘部分（`credentials.toml`、`config.toml`、registry 內其他套件）不可讀。
- 套件名稱先驗證字元 `[A-Za-z0-9_.@-]`、長度 1–100，再用**查表**取得目錄；不把模型給的字串拼進路徑做成第一層目錄。
- 套件內相對路徑 canonicalize 後必須仍在該套件目錄內（Windows 不分大小寫，沿用 `Sandbox::contains` 的比較方式）。
- 寫入類工具（`edit_file`、`create_file`、`delete_file`、`move_file`）遇到 `dep:` 路徑回錯誤 `dependency sources are read-only`。
- `grep` 對 `dep:` 路徑不套用 `.gitignore`，且有 10 秒牆鐘上限。
- 沒有 `Cargo.lock`、讀不懂、或沒有任何套件在本機：`DepRoots` 為空；此時工具描述與提示詞完全不提 `dep:`，一般路徑的行為與現在逐字相同。
- 使用者看到的文字用繁體中文；程式識別字、工具描述、錯誤訊息與 commit 訊息用英文。每個 commit 訊息結尾加 `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`。
- 每個 task 結束前 `cargo test`、`cargo clippy --all-targets -- -D warnings`、`cargo fmt --check` 都要過。

## Review Focus

1. 跳出套件目錄：`dep:foo/../bar/src/lib.rs`、`dep:foo/../../../credentials.toml`、套件名稱帶 `/`、`\`、`..`、`:`（`dep:C:\Windows`）；Unix 上套件內指向套件外的符號連結。全部拒絕，不洩漏路徑以外的內容。→ Task 1、3
2. 同一套件多個版本（這個專案自己的 `Cargo.lock` 就有 `windows-sys 0.52.0` 與 `0.61.2`）：沒指定版本時回錯誤並列出可選版本，不能默默挑一個。→ Task 1
3. `Cargo.lock` 不存在、格式壞掉、或套件從沒 build 過（registry 裡沒有）：不 panic、不報錯給模型一堆雜訊；`dep:` 列表只含本機有的，其餘提示「not available locally」。→ Task 1、4
4. 大套件（`windows-sys`）上的 `grep`：撞時間上限要回已找到的結果並提示縮小範圍，不能卡住任務。→ Task 3
5. 沒用到 `dep:` 的任務：工具描述、提示詞、報告、既有測試完全不變；有 `dep:` 時，續跑（`continue_task`）重算套件清單不出錯。→ Task 4

---

### Task 1: `DepRoots`：找出套件並解析 `dep:` 路徑

**Files:**
- Create: `src/deps.rs`
- Modify: `src/lib.rs`（`pub mod deps;`）、`src/sandbox.rs`（把 `contains` 的比較抽成 `pub(crate) fn starts_with_root(p: &Path, base: &Path) -> bool`，`contains` 改呼叫它，行為不變）
- Test: `src/deps.rs` 的 `#[cfg(test)]`

**Interfaces:**
- Produces（`src/sandbox.rs`）：`pub(crate) fn starts_with_root(p: &Path, base: &Path) -> bool`（Windows 不分大小寫）。
- Produces（`src/deps.rs`）：
  ```rust
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct DepPackage {
      pub name: String,
      pub version: String,
      pub dir: PathBuf,     // canonical source directory
      pub direct: bool,     // listed in a path (workspace) package's dependencies
  }

  #[derive(Debug, Clone, Default)]
  pub struct DepRoots { /* packages sorted by (name, version) */ }

  impl DepRoots {
      pub fn discover(project_root: &Path) -> DepRoots;          // CARGO_HOME env, else <home>/.cargo
      pub fn discover_in(project_root: &Path, cargo_home: Option<&Path>) -> DepRoots;
      pub(crate) fn from_packages(packages: Vec<DepPackage>) -> DepRoots;
      pub fn is_empty(&self) -> bool;
      /// The `dep:` listing: one `name@version` per line.
      pub fn list(&self) -> String;
      /// `spec` is the text after `dep:` and is not empty. Returns the canonical path.
      pub fn resolve(&self, spec: &str) -> Result<PathBuf, DepLookupError>;
      /// `dep:name@version/rel/path` for a path inside a package directory.
      pub fn display(&self, abs: &Path) -> Option<String>;
  }

  #[derive(Debug, PartialEq, Eq)]
  pub enum DepLookupError {
      /// The message is shown to the model as is.
      Invalid(String),
      NotFound(String),   // the inner path does not exist
  }
  ```

探索規則（`discover_in`）：
- `Cargo.lock`：先找 `project_root`，沒有就逐層往上找，取第一個找到的（workspace 成員的鎖定檔在上層）。讀不到或 `toml` 解析失敗 → 空的 `DepRoots`。
- 每個 `[[package]]`：`source` 以 `registry+` 或 `sparse+` 開頭才算；在 `<cargo_home>/registry/src/` 下一層的每個索引目錄裡找 `<name>-<version>/`，存在才收（多個索引目錄都有時取名稱排序第一個）；`dir` 用 `dunce::canonicalize`。
- `direct`：沒有 `source` 的 `[[package]]`（workspace 成員與 path 依賴）其 `dependencies` 陣列裡的名稱；每個元素的第一個以空白分隔的詞是套件名稱（元素可能是 `"name"`、`"name 1.2.3"` 或 `"name 1.2.3 (source)"`）。
- `cargo_home` 為 `None` → 回空。`discover` 先看環境變數 `CARGO_HOME`，沒有就用 `directories::BaseDirs` 的 home 加 `.cargo`。

`list()`：全部套件 ≤ 200 時每行 `name@version`；超過時只列 `direct` 的，最後加一行 `[N more packages not listed; name them directly, e.g. dep:<package>]`。沒有套件時回 `(no dependency sources available)`。

`resolve(spec)`：
1. `spec` 以第一個 `/` 或 `\` 切成 `pkg` 與 `inner`。`pkg` 驗證字元與長度，失敗 → `Invalid`。
2. `pkg` 以最後一個 `@` 切成 `name`、可選的 `version`；`name` 查表。沒有這個名稱 → `Invalid("no dependency named 'x' with source available locally; list_dir {\"path\": \"dep:\"} shows the choices")`。有 `version` 就要完全相符，否則 `Invalid("... version 'v' not available; available: x@1.0.0, x@2.0.0")`；沒有 `version` 而有多個 → `Invalid("'x' has several versions; use one of: x@1.0.0, x@2.0.0")`。
3. `inner` 與套件目錄詞法正規化（`.` 略過、`..` 往上，跳出套件目錄 → `Invalid("path escapes the dependency's source")`），`dunce::canonicalize`（不存在 → `NotFound`），再用 `starts_with_root` 確認仍在套件目錄內，否則 `Invalid` 同上訊息。

- [ ] **Step 1: 寫失敗的測試**（輔助函式 `fake_home(root, &[("foo", "1.0.0")])` 在暫存目錄建 `registry/src/index.crates.io-abc/foo-1.0.0/src/lib.rs`；`write_lock(dir, text)` 寫 `Cargo.lock`）
  - `discover_keeps_registry_packages_present_locally`：鎖定檔含 `app`（無 source，dependencies `["foo", "bar 2.0.0"]`）、`foo 1.0.0`（registry，在本機）、`bar 2.0.0`（registry，不在本機）、`gitdep 0.1.0`（`git+https://...`）→ `list() == "foo@1.0.0"`；`foo` 的 `direct == true`。
  - `direct_follows_path_packages_dependencies_only`：`foo` 在 `app` 的 dependencies、`inner` 只在 `foo` 的 dependencies → `foo.direct`、`!inner.direct`。
  - `lock_in_an_ancestor_is_found`：鎖定檔在專案根目錄的上一層 → 仍找到。
  - `missing_or_broken_lock_gives_empty_roots`：沒有 `Cargo.lock`、內容是 `not toml {{` 各一個案例 → `is_empty()`，`list()` 為 `(no dependency sources available)`。
  - `no_cargo_home_gives_empty_roots`：`discover_in(root, None)` → 空。
  - `list_over_200_shows_only_direct_packages`：用 `from_packages` 建 201 筆，其中 3 筆 `direct` → 只有 3 行加 `[198 more packages not listed; ...]`。
  - `resolve_package_root_and_inner_file`：`resolve("foo")`、`resolve("foo@1.0.0")`、`resolve("foo/src/lib.rs")`、`resolve("foo@1.0.0/src")` 都成功，且 `starts_with(dir)`。
  - `resolve_several_versions_needs_a_choice`：`windows-sys` 的 `0.52.0` 與 `0.61.2` 都在 → `resolve("windows-sys")` 是 `Invalid` 且訊息含兩個 `windows-sys@...`；`resolve("windows-sys@0.9.9")` 是 `Invalid` 且列出可選版本。
  - `resolve_unknown_package_points_to_the_list`：訊息含 `list_dir`。
  - `resolve_rejects_bad_package_names`：`..`、`a:b`、`C:\Windows`、`foo..bar/x`（含 `..` 但字元合法的名稱，只要查不到就是 `Invalid`）、空段（`"/src"`）、101 個字元的名稱 → 都是 `Invalid`。
  - `resolve_cannot_leave_the_package_directory`：已有 `foo-1.0.0` 與 `bar-1.0.0` 兩個套件，`resolve("foo/../bar-1.0.0/src/lib.rs")`、`resolve("foo/../../../x")` → `Invalid`；`resolve("foo/nothing.rs")` → `NotFound`。
  - `resolve_refuses_a_symlink_that_points_outside`（`#[cfg(unix)]`）：套件內 `escape -> <暫存目錄外的檔案>`，`resolve("foo/escape")` → `Invalid`。
  - `display_prefixes_dep_and_package`：`display(dir.join("src/lib.rs")) == Some("dep:foo@1.0.0/src/lib.rs")`；專案內路徑 → `None`。
  - `windows_comparison_ignores_case`（`#[cfg(windows)]`）：`display` 對大小寫不同的 `dir` 路徑仍回 `Some`。

- [ ] **Step 2: 跑測試確認失敗**

  Run: `cargo test deps:: 2>&1 | tail -15`
  Expected: 編譯失敗（模組不存在）

- [ ] **Step 3: 實作**：照 Interfaces 與上面的規則。`Cargo.lock` 用 `toml` 解析成只含需要欄位的私有 `serde` struct。

- [ ] **Step 4: 跑測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
  Expected: 全部 PASS

- [ ] **Step 5: Commit**

  ```bash
  git add src/deps.rs src/lib.rs src/sandbox.rs
  git commit -m "feat(deps): find dependency sources from Cargo.lock and resolve dep: paths"
  ```

---

### Task 2: `Sandbox` 的 `dep:` 讀取入口與寫入拒絕

**Files:**
- Modify: `src/sandbox.rs`
- Test: `src/sandbox.rs`；`src/tools/write.rs`（四個寫入工具各一個測試）

**Interfaces:**
- Consumes：`DepRoots`、`DepLookupError`、`starts_with_root`（Task 1）。
- Produces（`src/sandbox.rs`）：
  ```rust
  pub enum Readable {
      /// A real path: `dep` is true when it is inside a dependency's source directory.
      Path { abs: PathBuf, dep: bool },
      /// The bare `dep:` path: the dependency listing.
      DepList,
  }

  impl Sandbox {
      pub fn with_deps(self, deps: Arc<DepRoots>) -> Sandbox;
      pub fn deps(&self) -> &DepRoots;
      /// `dep:` paths go through the dependency table; everything else through `resolve`.
      pub fn resolve_readable(&self, rel: &str) -> Result<Readable, SandboxError>;
      /// Path as shown to the model: `dep:name@ver/...` inside a dependency, else `relative`.
      pub fn display_path(&self, abs: &Path) -> String;
  }
  ```
  `SandboxError` 多兩個變體：`#[error("dependency sources are read-only")] DepReadOnly`、`#[error("{0}")] Dep(String)`。`Sandbox::new` 建出的 `Sandbox` 預設帶空的 `DepRoots`。
- 行為：`lexical`（`resolve`、`resolve_new`、`lexical_path` 共用）在 `rel` 以 `dep:` 開頭時回 `DepReadOnly`。`resolve_readable`：`rel == "dep:"`（或只有 `dep:/`）→ `DepList`；其他 `dep:` → `deps.resolve(rest)`，`Invalid(m)` → `Dep(m)`、`NotFound` → `NotFound(rel)`；不以 `dep:` 開頭 → `resolve` 的結果包成 `Path { dep: false }`。`DepRoots` 為空時 `dep:foo` 仍回 `Dep("no dependency named ...")`。

- [ ] **Step 1: 寫失敗的測試**
  - `sandbox.rs`：`dep_paths_are_read_only_for_every_resolver`（`resolve`、`resolve_new`、`lexical_path` 對 `dep:foo/src/lib.rs` 都回 `DepReadOnly`，訊息 `dependency sources are read-only`）；`resolve_readable_sends_dep_paths_to_the_table`（帶 `foo` 的 `DepRoots` → `Path { dep: true }`，且 `abs` 在套件目錄內；`dep:` → `DepList`）；`resolve_readable_leaves_project_paths_alone`（`src/a.txt` → `Path { dep: false }`，`../x` 仍是 `Escape`，`.git/config` 仍是 `GitDir`）；`resolve_readable_with_no_deps_explains`（空 `DepRoots` 時 `dep:foo` → `Dep` 訊息含 `list_dir`）；`display_path_uses_dep_prefix_only_inside_packages`。
  - `tools/write.rs`：`edit_file`、`create_file`、`delete_file`、`move_file`（`from` 與 `to` 兩種位置）對 `dep:foo/src/lib.rs` 都回 `ToolError::Sandbox(SandboxError::DepReadOnly)`，且實際原始碼檔沒被動、`rec.touched()` 為空。

- [ ] **Step 2: 跑測試確認失敗**

  Run: `cargo test sandbox:: tools::write 2>&1 | tail -15`（兩個過濾條件分開跑）
  Expected: 編譯失敗

- [ ] **Step 3: 實作**：`Sandbox` 加欄位 `deps: Arc<DepRoots>`（`Clone` 不變）；其餘照 Interfaces。

- [ ] **Step 4: 跑測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
  Expected: 全部 PASS

- [ ] **Step 5: Commit**

  ```bash
  git add src/sandbox.rs src/tools/write.rs
  git commit -m "feat(sandbox): read-only dep: paths and refusal for writers"
  ```

---

### Task 3: `read_file`、`list_dir`、`grep` 讀 `dep:`

**Files:**
- Modify: `src/tools/read.rs`、`src/tools/grep.rs`、`src/tools/mod.rs`（常數 `MAX_DEP_GREP_SECS: u64 = 10`）
- Test: 兩個檔案的 `#[cfg(test)]`（用 Task 1 的 `fake_home` 風格建假的 `CARGO_HOME`，再 `Sandbox::with_deps`；若 `fake_home` 在 `deps.rs` 的 `tests` 內，改成 `pub(crate)` 共用）

**Interfaces:**
- Consumes：`Sandbox::resolve_readable`、`Readable`、`display_path`、`deps()`（Task 2）。
- Produces（`src/tools/grep.rs`）：`pub fn grep_with_limit(sb, pattern, path, glob, dep_limit: Duration) -> Result<String, ToolError>`；`grep` 呼叫它，傳 `Duration::from_secs(MAX_DEP_GREP_SECS)`。
- 行為：
  - `read_file`：`resolve_readable`；`DepList` → `Invalid("'dep:' is the dependency list; use list_dir")`；`Path` 照原流程（行數上限、256 KiB、二進位判斷不變）。
  - `list_dir`：`DepList` → `deps().list()`；`Path { dep: true }` 的 walker 用 `standard_filters(false)`（不套用 `.gitignore`；仍用 `hidden(false)` 與略過 `.git`）；`dep: false` 不變。
  - `grep`：`DepList` → `Invalid("search inside one package, e.g. path \"dep:<package>\"; list_dir {\"path\": \"dep:\"} shows them")`；`Path { dep: true }` 同樣 `standard_filters(false)`，並以 `Instant` 檢查：每處理一個檔案前若已超過 `dep_limit` 就停止，輸出已找到的結果加 `[search timed out after Ns; narrow with path or glob]`；一筆都沒有時回 `no matches found before the search timed out; narrow with path or glob`。輸出裡每筆的路徑用 `sb.display_path(entry.path())`（所以 `dep:` 結果是 `dep:foo@1.0.0/src/lib.rs:3: ...`）。專案內的搜尋輸出不變。

- [ ] **Step 1: 寫失敗的測試**
  - `read.rs`：`read_file_reads_dependency_source`（`dep:foo/src/lib.rs` 有行號）；`read_file_dep_list_is_a_directory_error`；`read_file_dep_escape_is_refused`（`dep:foo/../bar-1.0.0/src/lib.rs`）；`list_dir_lists_dependencies`（`dep:` → 含 `foo@1.0.0`）；`list_dir_in_a_package_ignores_gitignore`（套件內有 `.gitignore` 寫 `target/`，`target/` 仍列出）；`list_dir_in_a_package_shows_node_modules_like_dirs`（可併入前一個）；既有 `read_file`／`list_dir` 測試不動且通過。
  - `grep.rs`：`grep_searches_a_dependency_and_prefixes_paths`（輸出含 `dep:foo@1.0.0/src/lib.rs:1:`）；`grep_in_a_dependency_ignores_gitignore`（被套件的 `.gitignore` 排除的檔案仍被搜到）；`grep_dep_list_path_is_an_error`；`grep_dependency_time_limit_returns_a_hint`（`grep_with_limit(..., Duration::ZERO)` → 含 `timed out`）；`grep_project_paths_do_not_time_out`（`Duration::ZERO` 但搜尋專案路徑 → 正常結果，證明上限只套用在 `dep:`）。

- [ ] **Step 2: 跑測試確認失敗**

  Run: `cargo test tools:: 2>&1 | tail -15`
  Expected: 編譯失敗或測試失敗

- [ ] **Step 3: 實作**：照上面的行為；`read_file`／`list_dir`／`grep` 的簽名不變。

- [ ] **Step 4: 跑測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
  Expected: 全部 PASS

- [ ] **Step 5: Commit**

  ```bash
  git add src/tools src/deps.rs
  git commit -m "feat(tools): read_file, list_dir and grep accept dep: paths"
  ```

---

### Task 4: 接線：任務輸入、工具描述、提示詞

**Files:**
- Modify: `src/harness.rs`（`TaskInput.deps`、`local_tool_defs(has_deps)`、建立 `Sandbox` 時帶入、`system_prompt` 呼叫）、`src/prompt.rs`、`src/manager.rs`（`delegate`、`continue_task` 呼叫 `DepRoots::discover`）
- Test: `src/harness.rs`、`src/prompt.rs`、`src/manager.rs`

**Interfaces:**
- Consumes：`DepRoots::discover`、`Sandbox::with_deps`（Task 1、2）。
- Produces：
  - `TaskInput.deps: Arc<DepRoots>`（不寫進 `SavedInput`，跟 `check` 一樣每次由 manager 重算）。
  - `pub fn local_tool_defs(has_deps: bool) -> Vec<ToolDef>`：`has_deps` 為 true 時，`read_file` 的 `path` 描述加 ` or dep:<package>/<path> for a dependency's source`，`list_dir` 的加 ` or "dep:" to list dependencies`，`grep` 的加 ` or dep:<package> to search a dependency`；為 false 時與現在逐字相同。
  - `pub fn system_prompt(has_codegraph: bool, has_check: bool, has_deps: bool) -> String`：`has_deps` 時在最後（codegraph 段之前）加一段：`To check how a dependency's API really looks, read its source with read_file / list_dir / grep using dep:<package>/... paths (list the choices with list_dir {"path": "dep:"}). Do not guess module paths. Items may sit behind #[cfg(feature = "...")]: compare with the features in the project's Cargo.toml.`；步驟編號不變。
- `drive()`：`Sandbox::new(...)?.with_deps(input.deps.clone())`；`has_deps = !input.deps.is_empty()` 傳給 `local_tool_defs` 與 `system_prompt`。`run_task` 內其他用到 `Sandbox::new` 的地方照樣帶入。
- manager：`deps: Arc::new(DepRoots::discover(&root))`，`delegate` 與 `continue_task` 兩處。

- [ ] **Step 1: 寫失敗的測試**
  - `prompt.rs`：`deps_hint_only_with_deps`（`system_prompt(false, false, true)` 含 `dep:<package>` 與 `Do not guess`，`false` 時不含 `dep:`）；既有編號測試（`no_check_prompt_keeps_its_numbering` 等）補上第三個參數後仍通過。
  - `harness.rs`（測試輔助 `with_deps(e, packages)`：在 `e.proj` 寫 `Cargo.lock`，用 `fake_home` 建 `foo-1.0.0`，`DepRoots::discover_in(project, Some(home))` 放進 `input.deps`）：
    - `local_tools_are_defined` 改呼叫 `local_tool_defs(false)`；`dep_hint_in_tool_descriptions_only_with_deps`（`true` 時三個工具描述含 `dep:`，`false` 時整個 `local_tool_defs` 序列化後不含 `dep:`）。
    - `dependency_source_through_the_loop`：腳本 `list_dir {"path": "dep:"}` → `read_file {"path": "dep:foo/src/lib.rs"}` → `grep {"pattern": "needle", "path": "dep:foo"}` → `finish`；三個工具結果分別含 `foo@1.0.0`、行號內容、`dep:foo@1.0.0/src/lib.rs:`；第一個請求的 system 訊息含 `dep:<package>`。
    - `writing_to_a_dependency_is_refused_and_the_task_continues`：`edit_file`、`create_file`、`delete_file`、`move_file`（路徑都是 `dep:foo/src/lib.rs`）→ 四個工具結果都以 `Error:` 開頭且含 `read-only`；原始碼檔未變；任務仍 `Success`。
    - `no_deps_means_no_dep_hints`：不設 `deps` 的 `input()` → 第一個請求的 system 訊息與工具描述都不含 `dep:`；`read_file {"path": "dep:foo/x"}` 的結果是 `Error:` 且含 `list_dir`。
  - `manager.rs`：`delegate_without_cargo_lock_has_no_deps`（沿用 `ScriptedBackend.tool_names` 的做法，確認一般專案的工具描述沒有 `dep:`——以請求的 system 訊息不含 `dep:` 判斷）；`continue_task_recomputes_deps_without_error`（任務撞上限後 `continue_task`，兩次都成功跑完）。

- [ ] **Step 2: 跑測試確認失敗**

  Run: `cargo test --lib 2>&1 | grep -E "FAILED|error" | head`
  Expected: 編譯失敗

- [ ] **Step 3: 實作**：照 Interfaces。所有 `TaskInput { ... }` 與 `local_tool_defs()`／`system_prompt(...)` 的呼叫點（harness、manager、測試輔助）都補上新參數；要列出的呼叫點用 `cargo build` 的錯誤找。

- [ ] **Step 4: 跑測試確認通過**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
  Expected: 全部 PASS（`tests/mcp_e2e.rs` 與其他整合測試不需改動；若有失敗，代表沒有 `dep:` 時的行為不是逐字相同，回頭修）

- [ ] **Step 5: Commit**

  ```bash
  git add src/harness.rs src/prompt.rs src/manager.rs
  git commit -m "feat(harness): offer dependency sources to the local model"
  ```

---

### Task 5: 文件

**Files:**
- Modify: `README.md`

- [ ] **Step 1: README**
  - 「地端模型能做的事」的唯讀那一條加上：`read_file`、`list_dir`、`grep` 也接受 `dep:<套件>/<路徑>`，唯讀地查看這個專案 `Cargo.lock` 裡、本機 `$CARGO_HOME/registry/src` 有的 Rust 套件原始碼；`dep:` 列出可用套件；同一套件有多個版本時要寫 `dep:套件@版本`。
  - 說明限制：目前只支援 Rust 的 registry 套件（git 與 path 依賴不列）；套件沒在本機（沒 build 過）就找不到，不會下載；寫入類工具碰 `dep:` 一律拒絕。
  - 安全說明那行補一句：可讀的範圍只有 `Cargo.lock` 列出且本機有的個別套件目錄，不含 `~/.cargo` 的其他內容。

- [ ] **Step 2: 驗證**

  Run: `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`

- [ ] **Step 3: Commit**

  ```bash
  git add README.md
  git commit -m "docs: dep: paths for dependency sources"
  ```

---

## 收尾

- 開 PR 時，依 `CLAUDE.md` 的 spec 封存規則，在同一個 PR 把 `2026-12-07-dependency-source-design.md` 的狀態行改成 `狀態：已實作（PR #N，YYYY-MM-DD）`，先填入實際的 PR 編號。
- 手動驗證（spec §6，不能自動化）：用一個用到 `windows-sys`／`windows-service` 的專案，重跑實測報告裡 Task 4、Task 6 類型的任務。看三件事：工具呼叫數是否明顯低於 `35`／`25`；log 裡有沒有 `dep:` 呼叫（沒有的話改提示詞與描述，不加功能）；記錄成功任務的呼叫數分布（p50、p90），決定要不要調 `max_tool_calls`，在確認 `dep:` 有效之前不放寬。
- spec §7 待確認事項維持開放：Node／Python 與 `cargo metadata` 取代手解 `Cargo.lock`，等有實測紀錄再議。

## Self-review

- **Spec 覆蓋：** §3.1 路徑格式、名稱驗證、多版本 → Task 1；§3.2 `resolve_readable`、唯讀拒絕、`grep` 不套 `.gitignore` → Task 2、3；§3.3 Rust 的來源（`Cargo.lock`、`CARGO_HOME`、只收 registry）→ Task 1；§3.4 牆鐘上限、200 筆只列直接依賴 → Task 3、1；§3.5 提示詞與工具描述（只在有套件時）→ Task 4；§4 安全各項 → Task 1、2 的測試；§5 測試清單每項對得到；§6 驗收 → 收尾的手動驗證。
- **與 spec 的差異（都是補 spec 沒寫清楚的實作選擇）：** `Cargo.lock` 往上層找取第一個（spec 只寫「含 workspace 上層」）；`sparse+` 來源也算 registry（新版 cargo 的鎖定檔可能這樣寫）；`DepRoots` 放進 `TaskInput`、由 manager 算，而不是在 `run_task` 內讀環境變數（讓測試能注入假的 `CARGO_HOME`，也與 `check` 一致）；`local_tool_defs` 因 spec §5「工具描述不出現這段提示」而多一個 `has_deps` 參數；`dep:` 本身（無套件名）在 `grep` 回錯誤，spec 沒定義。
- **型別一致：** `DepRoots`、`DepPackage`、`DepLookupError`、`Readable`、`Sandbox::{with_deps, deps, resolve_readable, display_path}`、`TaskInput.deps`、`local_tool_defs(has_deps)`、`system_prompt(.., has_deps)`、`grep_with_limit` 在各 task 的名稱與簽名一致。
- **已知取捨：** 只在任務開始時掃一次套件清單，任務中途 `cargo build` 才下載的套件要下一個任務才看得到；`Cargo.lock` 往上找可能找到不相干的上層專案的鎖定檔，影響只是多列一些本機有的套件。
