# delete_file / move_file：刪檔與搬檔

日期：2026-12-07
狀態：已實作（PR #20，2026-12-07）
相關：`2026-11-30-local-llm-mcp-design.md`（本體：沙箱、快照、revert）、`2026-12-07-run-check-design.md`、`2026-12-07-dependency-source-design.md`、`2026-12-07-show-changes-design.md`

## 1. 目的

目前的寫入工具只有 `edit_file`（取代文字）和 `create_file`（建新檔，已存在就失敗）。模型**沒辦法刪檔，也沒辦法搬檔或改名**。重構類任務因此：

- 要搬一個模組，只能 `create_file` 寫新檔、再把舊檔 `edit_file` 掏空，舊檔留在原地，雲端還得自己善後。
- 實測報告裡的重構任務（例如 `-269` 行的整合重構）都是靠繞路完成。

做法：新增 `delete_file` 和 `move_file` 兩個工具，沿用現有的快照與 `revert_task`，不新增還原機制。

## 2. 目標 / 非目標 / 反目標

**目標**
- 模型能刪除檔案、搬移或改名檔案。
- 兩者都能被 `revert_task` 完整還原，包含「刪掉的檔案回來」「搬走的檔案回到原位、新位置的檔案消失」。
- 報告裡看得出哪些檔案被刪、哪些是新的。

**非目標**
- 不支援目錄（v1）。刪整個目錄或搬整個目錄要一個檔案一個檔案做。理由：目錄操作要對每個檔案各做一份快照，邊界案例多（符號連結、空目錄、巨大目錄），先看單檔版夠不夠用。
- 不自動更新 import／引用。搬完檔案後引用還是舊路徑，由模型自己用 `grep` 找出來再改，編譯錯誤會提醒它。
- 不刪除空目錄。

**反目標**
- 刪到專案根目錄以外、`.git/`、`.llm-bridge/` 裡的東西。
- 刪檔之後無法還原。

## 3. 設計

### 3.1 工具

```
delete_file(path)
move_file(from, to)
```

`delete_file` 描述：「Delete one file. It can be restored by revert_task. Directories are not supported.」
`move_file` 描述：「Move or rename one file. 'to' must not exist. Imports and references are not updated: grep for the old path afterwards.」

### 3.2 規則

兩者共用的檢查：

- 路徑一律走 `Sandbox`：來源用 `resolve`（必須存在），目的地用 `resolve_new`。既有的擋 `.git`、`.llm-bridge`、跳出專案根目錄的檢查全部沿用。
- 來源必須是**一般檔案**。是目錄 → 回錯誤 `use it on files, not directories; list_dir then handle each file`。
- 來源是符號連結 → 拒絕（`resolve` 會跟著連結走到目標，直接刪會刪到連結指向的檔案而不是連結本身，所以先用 `symlink_metadata` 擋掉）。
- 檔案超過 8 MiB → 拒絕（快照會複製一份到磁碟，不為了刪大檔浪費空間）。原始碼檔不會碰到這個限制。

`move_file` 額外：

- `to` 已存在 → 錯誤 `'<to>' already exists`（不覆蓋，跟 `create_file` 一致）。
- `from == to`（正規化之後）→ 錯誤。
- 目的地的父目錄不存在就建立（跟 `create_file` 一致）。
- 用 `std::fs::rename`。都在同一個專案根目錄底下，不會有跨磁碟問題；失敗時回錯誤，不退而求其次用複製加刪除。

### 3.3 快照與 revert

不需要改 `store.rs` 的資料結構，因為現有機制已經夠用：

| 操作 | 呼叫 | revert 結果 |
|---|---|---|
| `delete_file(a)` | `before_write(a)` 再 `remove_file` | `a` 的快照存在且 `existed = true` → 還原內容 |
| `move_file(a, b)` | `before_write(a)`、`before_write(b)` 再 `rename` | `a` 還原；`b` 原本不存在 → 被刪除 |

要確認的細節（各補一個測試）：

- 已經被任務動過的檔案（manifest 已有該筆）再被刪除或搬走，不重複快照，還原回的是**任務開始前**的內容。
- 先 `create_file` 再 `delete_file` 的檔案：`existed = false`，revert 時什麼都不用做，報告列為 deleted 即可。
- `finalize` 之後 `final_hash` 對已刪除的檔案是 `None`；`revert` 的衝突偵測拿它跟「現在是否仍不存在」比，行為正確。若有人在任務結束後重新建了同名檔案，會被判定為衝突而跳過（非 force），這是想要的行為。
- 已刪除的檔案，`hash_file` 回 `None` 的路徑要確認不會 panic（現有程式碼已處理 `NotFound`）。

### 3.4 報告

`compute_changes` 已經能處理檔案不存在的情況（`after` 讀不到時視為空字串，結果是全部算 removed），所以刪檔會顯示成 `(+0 -N)`。要補的是**標示**：

- `FileChange` 加一個 `kind`：`Modified` / `Created` / `Deleted`。`touched()` 已回傳 `existed`，再看現在檔案在不在即可判斷。
- `render` 的 `changed:` 行對新檔寫 `src/a.rs (new, +40)`，對刪除寫 `src/b.rs (deleted, -30)`，一般修改維持 `(+a -b)`。
- 搬檔在報告裡就是一個 deleted 加一個 new。不做 rename 偵測（v1）。雲端用 `git status` 會看到 git 自己的 rename 偵測，不需要我們重做。

### 3.5 其他要動的地方

- `harness.rs`：`local_tool_defs()` 加兩個定義；`dispatch()` 加兩個分支；「unknown tool」的提示字串列出的可用工具要更新；`local_tools_are_defined` 測試的名單要更新。
- `system_prompt`：第 4 點後面加一條「To remove or rename a file use delete_file / move_file, then grep for the old path and fix references.」
- 工具清單從 6 個變 8 個。因為量化模型怕工具多，這是這份文件刻意只加兩個、且沒有目錄版的原因之一。

## 4. 邊界與風險

- **codegraph 索引**：搬刪檔案後索引由 watch 模式更新（本體文件已有此假設），不另外處理。
- **模型誤刪**：任務的目的就是改檔，刪檔跟改檔一樣可被 revert；沒有額外確認步驟。若實測發現模型亂刪，再考慮限制只能刪「自己 `create_file` 建的檔」或要求任務描述裡出現「刪除」。
- **大小寫不敏感的檔案系統**（Windows）：`move_file("a.rs", "A.rs")` 在 Windows 上 `to` 會被判成已存在。先照「已存在」處理，列入待確認。

## 5. 測試

- `delete_file`：刪除成功、不存在、是目錄、是符號連結（Unix 才測）、超過大小上限、`.git` 與 `.llm-bridge` 與跳出根目錄被拒。
- `move_file`：成功（含建立父目錄）、目的地已存在、來源不存在、`from == to`、目的地跳出根目錄。
- revert：刪檔還原、搬檔還原（舊位置回來、新位置消失）、先建後刪的檔案、`continue_task` 之後在第二次執行裡再刪已動過的檔案。
- 報告：`Deleted` / `Created` 標示正確。
- harness：模型呼叫 `move_file` 之後 `grep` 舊路徑再 `edit_file` 的情境。

## 6. 驗收

挑一個需要搬檔的重構任務（可用 `docs/reports/` 裡曾經用繞路完成的）重跑：舊檔真的被移除、`revert_task` 後工作目錄完全回到任務前，且工具呼叫數不比繞路版多。

## 7. 待確認

- 目錄支援要不要做？看實測：如果常出現「連續 10 次以上 `move_file` 搬同一個資料夾」，才值得加（屆時要對目錄內每個檔案各做快照）。
- Windows 上只改大小寫的改名怎麼處理？可能要先確認 `to` 是否與 `from` 指向同一個檔案（比較 canonical 路徑）再決定算不算「已存在」。
