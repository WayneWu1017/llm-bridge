# 放棄時說明做完與沒做完的項目；版本字串分得出建置

日期：2026-12-09
狀態：已實作（PR #32，2026-12-09）
相關：`2026-12-02-continue-and-project-state-design.md`（`gave_up`、`continue_task` 與報告的 `note:`）、`2026-12-07-basalt-and-model-switching-design.md`

## 1. 目的

2026-12-09 的實測報告（Basalt Launcher 的 14 個委派任務）找到兩個問題：

1. **`gave_up` 的報告沒說缺什麼。** 工具呼叫用完時，`note:` 只有 `stopped after 40 tool calls without finishing`。雲端得自己讀 diff、對照任務文字才知道哪些做完、哪些沒有，才能決定 `continue_task` 的指示。實際例子：一個介面雙語化的任務停在 `40/40`，語言選單沒接線、啟動時沒問語言，這些要自己檢查才看得出來。
2. **版本字串分不出有沒有 Basalt。** v0.3.0 在 12-07 發布，Basalt 支援（PR #29）在 12-08 才合併，`main` 的版本號沒變，所以另一台電腦的 `llm-bridge --version` 顯示 `0.3.0`，`config` 的選單卻沒有 `basalt`。舊版遇到 `server = "basalt"` 還會直接報 `unknown variant` 而整份設定讀不進來。

## 2. 放棄時問模型一次

任務因為**工具呼叫上限**結束（`stopped after N tool calls without finishing`）時，harness 多送一輪、**不給任何工具**的請求，內容是 `harness::ACCOUNT_REQUEST`：請模型用最多 10 行純文字回答 `Done:`（完成並檢查過的要求）與 `Not done:`（沒做完或沒把握的要求），每項點出檔案或行為，不要宣稱沒做過的事。

- 回答放進報告的 `note:`，接在原本那行後面，並標明是模型自己的說法、llm-bridge 沒有檢查：

  ```
  note: stopped after 40 tool calls without finishing
  the model's own account of the work (llm-bridge has not checked it):
  Done: ...
  Not done: ...
  ```

  驗證通過但模型沒呼叫 `finish` 的那句（`; verify passed, but the model never called finish, ...`）仍接在第一行後面，在模型的說明之前。
- 這一輪算進 `work:` 的 model turns 與 token 數，因為它確實用了本機模型。
- **不存進對話**：`continue_task` 接續的歷史與之前完全相同，不含這個問題與回答。
- 盡力而為：請求失敗、逾時（`120` 秒）、被取消或回答是空的，都只留原本的 `note:`，狀態不變。回答最多取前 `2000` 個字元。
- **只在工具呼叫上限時做。** 時間上限（`stopped after the Ns task time limit`）已經沒有時間預算，不多問；`error`、`cancelled`、`verify_failed` 另有自己的訊息，不動。

## 3. 版本字串

- `build.rs` 在建置時取 `git rev-parse --short=7 HEAD`，放進編譯期的環境變數；不是 git 檢出（例如原始碼壓縮檔）就是空字串。只認這個 crate 自己的 `.git`，不會拿到上一層別人的 repo 的雜湊。不標「有未提交的修改」，因為那個標記在重新編譯之間會過時。
- `llm-bridge -V` 印 `0.4.0 (a1b2c3d)`（沒有雜湊就只有 `0.4.0`）。`llm-bridge --version` 多一行 `server types: strata, basalt, ollama, llamacpp, lmstudio, vllm, other`，就是這個建置認得的 `server` 值，所以沒有 `basalt` 就是還不能設 Basalt。
- `bridge_status` 的第一行加 `llm-bridge: <同上>`，雲端 agent 與報告可以直接引用。
- 發布版本號：這次 `0.3.0` → `0.4.0`（新增 Basalt 與依任務換模型，是功能新增）。

## 4. 不做

- 不在 `config.toml` 讀到舊版不認得的 `server` 值時做降級；那是舊版的行為，新版只負責讓人看得出版本。
- 不自動依 `Not done:` 起 `continue_task`；是否續跑與指示怎麼寫仍由雲端決定。
- 不解析模型的回答成結構化清單（模型的格式不保證），只原樣轉述。

## 5. 測試

- `tool_limit_asks_what_is_done_and_what_is_not`：回答出現在 `note:`、這一輪沒給工具、最後一則是 `ACCOUNT_REQUEST`、model turns 多算一輪。
- `tool_limit_without_an_answer_keeps_the_plain_note`：請求失敗時報告只有原本的 `note:`。
- `tool_limit_account_follows_the_verify_note`：`verify passed, but…` 在模型的說明之前。
- `time_limit_does_not_ask_for_an_account`：時間上限不多問。
- `continue_gave_up_task_to_success`：續跑的歷史不含這個問題。
- `version::tests`：`(雜湊)` 的組法、`--version` 的 server 類型清單與選單順序一致；`cli_version`（整合測試）確認輸出含 `server types: strata, basalt,`。
