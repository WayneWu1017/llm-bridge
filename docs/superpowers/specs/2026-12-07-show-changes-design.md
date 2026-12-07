# show_changes：讓模型在 finish 前檢視自己的改動

日期：2026-12-07
狀態：已核准（2026-12-07）
相關：`2026-11-30-local-llm-mcp-design.md`（本體：報告與 diff）、`2026-12-07-run-check-design.md`、`2026-12-07-file-delete-move-design.md`、`2026-12-07-dependency-source-design.md`

## 1. 目的

模型改了很多檔之後，沒有地方可以回頭看「我到底改了什麼」。它只能靠對話歷史裡自己先前的 `edit_file` 呼叫去回想，或是重新 `read_file`。小模型常見的問題是改漏、改錯行、同一處改兩次、留下半套改動。

做法：新增 `show_changes`，回傳**這次任務**到目前為止對檔案做的修改（原始內容與現在內容的差異），讓模型在 `finish` 前自我檢查。

## 2. 命名：為什麼不叫 `git_diff`

最初的構想是 `git_diff`。改成 `show_changes`，因為它**不呼叫 git**：

- `git diff` 會包含專案裡本來就有的未 commit 修改，以及同一個專案中其他並行任務的修改，模型看到會混淆，也可能誤以為那些是自己的責任。
- 任務已經有每個檔案「任務開始前」的快照（`TaskRecorder`），報告用的 `compute_changes` 就是拿快照跟現在比。直接用它，結果正好是「這個任務」的改動。
- 不需要 git 執行檔，不啟動行程，Windows 和 Linux 行為一致，也沒有 git 設定（pager、autocrlf）造成的差異。

## 3. 目標 / 非目標 / 反目標

**目標**
- 一個無參數就能用的工具，回傳這次任務目前的改動摘要與 diff。
- 輸出大小受控，不會一次吃掉大量 context。

**非目標**
- 不顯示任務以外的改動，也不是通用的 git 工具（沒有 `git_log`、`git_blame`）。
- 不改報告給雲端的格式。雲端報告照舊由 `compute_changes` 產生。

**反目標**
- 模型每改一個檔就呼叫一次，context 越吃越多。
- 輸出太長，讓模型在 diff 裡迷路。

## 4. 設計

### 4.1 工具

```
show_changes(path?)
```

描述：「Show what you have changed in this task so far (not other uncommitted work). Use once before finish to double-check. Pass path to see the full diff of one file.」

行為：

- 沒有 `path`：回傳每個變更檔案一行（`src/a.rs (+12 -3)`，新檔與刪除沿用 `2026-12-07-file-delete-move-design.md` §3.4 的標示），接著若**全部 diff 總行數 ≤ 200**，附上所有 diff；超過就只給摘要，並加一行 `diff too long; call show_changes with a path`。
- 有 `path`：回傳該檔案完整的 unified diff（走 `sb.resolve` 檢查路徑；該檔沒被這個任務動過就回 `no changes to <path> in this task`）。
- 沒有任何改動：回傳 `no changes yet`。
- 結果走 `truncate_output`（32K 字元上限）。

### 4.2 實作

- `report.rs` 的 `compute_changes(sb, touched)` 已經是需要的邏輯，直接重用：`self.rec.touched()` 取得快照、`compute_changes` 比對。
- 唯讀、不呼叫 `before_write`、不動 manifest。
- `dispatch()` 加一個分支；`local_tool_defs()` 加一個定義；「unknown tool」提示字串與 `local_tools_are_defined` 測試更新。
- 每次呼叫都重新比對所有被動過的檔案，成本是讀檔加 diff，任務內最多幾十個檔，可忽略。

### 4.3 提示詞

`system_prompt` 的第 5 點（完成時）前面加一條：

> "Before finish, call show_changes once and check that every change is intended and nothing is half done."

只建議一次，並在工具描述寫「Use once」。`NUDGE` 與 `limit_reminder`（快撞上限時提醒收尾）不動。

## 5. 風險與取捨

這是四份裡**證據最弱**的一項：報告裡沒有明確記錄「模型因為看不到自己的改動而出錯」。它是合理的猜測，不是已知問題的解法。所以：

- 排在最後一個實作。
- 要用 A/B 實測決定留不留：同一批任務各跑有／無 `show_changes`，比較 `success` 比例、`verify` 一次通過比例、總 token 數。**沒有改善（或 token 成本大於改善）就移除**，不要因為已經寫好就留著。
- 成本：多一個工具定義放進每一輪的 prompt（對 prefix cache 沒有影響，因為每個任務的工具清單固定），加上一次呼叫的 diff 內容。diff 上限 200 行約 3 到 4K tokens，要拿來跟省下的修錯來回比。

與 `run_check` 的分工：`run_check` 抓得到編譯與型別錯誤，`show_changes` 抓得到「語法沒錯但改錯地方、改漏、留殘渣」。如果 `run_check` 上線後 verify 失敗已經很少，`show_changes` 的價值會更低。

## 6. 測試

- 沒改動、改了一個檔、改了多個檔、新檔、刪除檔（要等刪檔工具完成才有這個案例）。
- 總 diff 剛好 200 行與超過 200 行的邊界。
- `path` 參數：被改過的檔、沒改過的檔、跳出根目錄、`.git`、不存在。
- 呼叫 `show_changes` 不會改變 manifest 與任何檔案（呼叫前後比對）。
- 與 `continue_task`：第二次執行的 `show_changes` 顯示的是**整個任務**（含上一次執行）的改動，因為快照基準是任務開始前。這點要在描述或測試註明。

## 7. 驗收

A/B 在 `docs/reports/model-comparison/` 的同一批任務上做，每組至少各跑 2 次以平均掉模型本身的隨機性：

- 通過標準：`success` 比例不降，且「第一次 `finish` 就通過 verify」的比例上升或總 token 數下降。
- 不通過就移除工具，並在這份文件把狀態改成「已被取消」並寫下數據。

## 8. 待確認

- 200 行的門檻是起點。實測看模型有沒有真的讀完整份 diff，再調。
- 要不要讓 `show_changes` 在 `finish` 被呼叫但模型從沒用過它時，自動在 `finish` 的結果前面附上摘要？這樣不用靠提示詞，但會讓 `finish` 的語意變複雜，傾向不做。
