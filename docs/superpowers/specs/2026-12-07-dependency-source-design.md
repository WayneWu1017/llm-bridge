# 唯讀查看相依套件原始碼（`dep:` 路徑）

日期：2026-12-07
狀態：已實作（PR #24，2026-12-07）
相關：`2026-11-30-local-llm-mcp-design.md`（本體：沙箱）、`2026-12-07-run-check-design.md`、`2026-12-07-file-delete-move-design.md`、`2026-12-07-show-changes-design.md`

## 1. 目的

實測報告（`docs/reports/field/2026-12-04-v0.1.0-rust-tauri-windows-service.md`）記錄了這個痛點：

> 涉及 `windows-sys 0.59` 與 `windows-service 0.8` 細節的 Task 4 與 Task 6 首次執行時因反覆試探 module path 耗盡 `max_tool_calls`（分別達 `35/35` 與 `25/25`）。

原因是模型不知道這些套件的 API 長什麼樣，只能猜 module path、編譯、看錯誤、再猜。而套件的原始碼其實就在本機（`~/.cargo/registry/src/...`），只是**在沙箱外面**，模型讀不到。

做法：讓 `read_file`、`list_dir`、`grep` 這三個既有工具多接受一種**唯讀的虛擬路徑** `dep:<套件>/...`，指向專案相依套件的原始碼。不新增工具，工具清單維持不變。

## 2. 目標 / 非目標 / 反目標

**目標**
- 模型能列出、搜尋、閱讀專案相依套件的原始碼，用來確認實際的 API。
- 範圍是**這個專案實際用到的套件與版本**，不是整台電腦。
- 絕對唯讀。`edit_file`、`create_file`、`delete_file`、`move_file` 碰到 `dep:` 路徑一律拒絕。

**非目標**
- 不開放讀取專案根目錄以外的任意路徑。
- 不下載任何東西。套件不在本機（沒 build 過、沒安裝）就是找不到，不去網路抓。
- 不做網路搜尋或文件站爬取。
- v1 不支援所有語言（見 §3.3），先做有實測證據的 Rust，再做在專案目錄內的 Node 與 Python。

**反目標**
- 模型藉由這個功能讀到憑證、設定檔或別的專案的程式碼。
- 一次 `grep` 掃一個巨大套件，拖慢任務。

## 3. 設計

### 3.1 路徑格式

```
dep:                         列出可用的套件（名稱@版本）
dep:windows-sys              只有一個版本時等於 dep:windows-sys@0.59.0
dep:windows-sys@0.59.0       套件根目錄
dep:windows-sys/src/lib.rs   套件裡的檔案
```

- 套件名稱只接受 `[A-Za-z0-9_.@-]`，且不得包含路徑分隔符號、`..`；`@` 後面是版本。
- 同一個套件有多個版本時，沒指定版本會回錯誤並列出可選版本，不猜。
- `dep:` 之後第一段以外的部分是套件內的相對路徑，走跟專案根目錄一樣的詞法正規化（擋 `..`）與 canonicalize 後比對。

`read_file` 的行數上限、二進位檔判斷、`grep` 的輸出截斷全部沿用。

### 3.2 解析與沙箱

在 `sandbox.rs` 加一層「唯讀根目錄表」，不放寬現有 `Sandbox::resolve`（寫入工具繼續用它，所以天然拒絕 `dep:`）：

- 新增 `Sandbox::resolve_readable(path)`：不是 `dep:` 開頭就走原本的 `resolve`；是 `dep:` 就走 `DepRoots`。
- `DepRoots` 在任務開始時建立一次：掃專案的套件清單，把「套件@版本 → 本機原始碼目錄」記下來。**允許讀的是這些個別的套件目錄**，不是 `~/.cargo`、也不是 `registry/src` 整個資料夾。
- 解析結果必須 canonicalize 後仍在對應的套件目錄裡（跟 `Sandbox::contains` 同樣的比較方式，Windows 不分大小寫），避免套件裡的符號連結繞出去。
- `read_file`、`list_dir`、`grep` 三個工具改呼叫 `resolve_readable`；`grep` 對 `dep:` 路徑用 `ignore` 的 walker 但**不套用 `.gitignore`**（套件內的 `.gitignore` 沒意義，也要能讀到 `node_modules`）。

寫入類工具呼叫 `resolve`/`resolve_new`，收到 `dep:...` 會被當成一般相對路徑，找不到或跳出專案根目錄。為了讓模型看得懂，錯誤訊息特別處理：路徑以 `dep:` 開頭時回 `dependency sources are read-only`。

### 3.3 各語言怎麼找套件

| 語言 | 套件清單來源 | 原始碼位置 | 階段 |
|---|---|---|---|
| Rust | 專案根目錄（含 workspace 上層）的 `Cargo.lock` | `$CARGO_HOME/registry/src/*/<名稱>-<版本>/`（`CARGO_HOME` 沒設就用 `~/.cargo`；`*` 是 registry 索引目錄，掃一層即可） | 第 1 階段（有實測證據） |
| Node | 專案的 `package.json` 依賴 | `<專案>/node_modules/<名稱>/`（只看專案根目錄，不往上找） | 第 2 階段 |
| Python | 專案內的虛擬環境 | `<專案>/.venv/Lib/site-packages`（Windows）或 `.venv/lib/python*/site-packages`（Linux） | 第 2 階段 |
| Dart / Flutter | `pubspec.lock` | `~/.pub-cache/hosted/pub.dev/<名稱>-<版本>/` | 待確認：報告裡有 Flutter 專案，但沒有相依套件猜 API 的紀錄 |
| Go | `go.sum` | `$GOMODCACHE` | 待確認：同上 |

Rust 的 git 依賴與 path 依賴（不在 registry 裡）v1 不支援；Cargo.lock 裡 source 不是 registry 的套件直接不列。

Node 和 Python 的套件本來就在專案根目錄裡，`read_file` 已經讀得到。真正缺的是 `list_dir` 與 `grep` 預設會因為 `.gitignore` 跳過 `node_modules`、`.venv`，模型找不到；`dep:` 前綴等於告訴工具「這是要讀的相依套件，不要套 `.gitignore`」。

### 3.4 效能與大小

- `grep` 對 `dep:` 路徑加一個牆鐘時間上限（預設 10 秒），超過就回傳目前找到的結果並註明 `search timed out, narrow the path`。`windows-sys` 這類大套件檔案數量非常多。
- 提示模型「先 `list_dir` 縮小範圍，或在 `grep` 加 `path` 與 `glob`」（寫在工具描述裡）。
- 套件清單（`dep:` 列表）超過 200 筆時只列直接依賴；做法是 Cargo.lock 裡專案自己的 `[[package]]` 項目的 `dependencies`。

### 3.5 提示詞與描述

`system_prompt` 加一段（只在有可用套件時加）：

> "To check how a dependency's API really looks, read its source with read_file / list_dir / grep using dep:<package>/... paths (list the choices with list_dir {\"path\": \"dep:\"}). Do not guess module paths."

`read_file`、`list_dir`、`grep` 的 `path` 描述各加一句 `or dep:<package>/<path> for a dependency's source`。

## 4. 安全

這是這四份裡唯一動到沙箱邊界的，要逐項確認：

- 允許讀的目錄只有「從專案自己的鎖定檔解析出來的套件目錄」。`registry` 的其他套件、`~/.cargo/credentials.toml`、`config.toml` 都不在範圍內。
- 套件名稱先驗證字元，再用**查表**取得目錄，不是把使用者字串拼進路徑。
- 套件目錄內的符號連結：canonicalize 後必須仍在該套件目錄裡，否則拒絕。
- 套件原始碼裡可能含有 prompt injection（例如惡意套件的註解）。這個風險跟模型讀專案自己的檔案一樣，不因為多開 `dep:` 而新增質的差別；但要注意的是範圍變大了。模型沒有 shell、不能寫沙箱外，影響面受限於它在專案內的改動，而那已經有 `revert_task`。
- 寫入類工具對 `dep:` 一律拒絕。測試要涵蓋每一個寫入工具。

## 5. 測試

- 解析：套件名稱驗證（`..`、分隔符號、空字串、超長）；多版本沒指定版本回錯誤；版本不存在；Cargo.lock 讀不到時 `dep:` 列表為空且工具描述不出現這段提示。
- 沙箱：`dep:x/../../secret` 被擋；套件內符號連結指向套件外被擋（Unix）；Windows 大小寫。
- 唯讀：`edit_file`／`create_file`（以及完成後的 `delete_file`、`move_file`）對 `dep:` 路徑回 `read-only` 錯誤。
- `grep`：不套用 `.gitignore`；牆鐘上限。用暫存目錄建一個假的 `CARGO_HOME/registry/src/idx/foo-1.0.0/` 結構測，不依賴真的 `~/.cargo`。
- 回歸：一般路徑的 `read_file`、`list_dir`、`grep` 行為完全不變。

## 6. 驗收

重跑報告裡 Task 4 與 Task 6 同類型的任務（用到 `windows-sys`／`windows-service` 的 API）：

- 工具呼叫數明顯低於 `35`／`25`，且沒有撞上限。
- 模型有用到 `dep:`（看 log 的 tool_calls）。若模型根本沒用，改的是提示詞與描述，不是加功能。
- 記錄成功任務的工具呼叫數分布（p50、p90），據此決定要不要調 `max_tool_calls`。先確認 `dep:` 有把「猜 module path」造成的撞上限壓下來，再看是否真的需要放寬；不要在這之前先放寬，否則看不出 `dep:` 有沒有效。

## 7. 待確認

- 第 1 階段只做 Rust，是否接受？Node／Python 的需求要有實測紀錄再做。
- 是否需要 `cargo metadata --offline` 取代手解 `Cargo.lock` 加掃 registry？它能處理 git 依賴與 path 依賴，也更不容易因為 registry 目錄命名變動而壞，代價是要啟動外部行程、環境更複雜。傾向 v1 先用 `Cargo.lock`，不夠用再換。
- Rust 的 feature 旗標會影響某些符號有沒有被編進來（`windows-sys` 尤其如此）。要不要在提示裡提醒模型「`#[cfg(feature = ...)]` 要對照 `Cargo.toml` 的 features」？先放進提示詞試試，不寫程式。
