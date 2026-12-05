# Old｜Next.js / TypeScript 全端網頁 實測

<!-- heptabase-card-id: fdeca19b-6ce8-4e72-a11f-5a48c7c61913 -->

> 返回 [實測報告總覽](README.md) ｜ [機台規格對照表](../hardware-profiles.md)

- **llm-bridge 版本**：`Old`（建立於版本號制度前）
- **測試日期**：`未記錄`
- **技能樹／技術棧**：Next.js / TypeScript 全端網頁
- **雲端環境**：Antigravity / Gemini 4 Hydrogen (High)
- **推論機**：`win-5060ti`
- **模型設定**：Strata `Qwen3.8-Flash-Next IQ3_S`（`iq3_s`，`reasoning: low`）

## 1. 任務執行與地端數據

| 任務 | 任務類型 | 模組角色（已去識別化） | 結果 | 耗時 | Turns / Tool Calls | Peak Context | 地端輸出 Tokens（Reasoning） | Prompt / Cache 命中率 | 產出規模 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Task 2a | `跨檔整合` | 型別定義、錯誤類別與 API 用戶端 | `gave_up` | `47s` | `— / 15/15` | `10.5k` | `2.4k（1.2k）` | `—` | 寫完型別與錯誤定義檔（零錯誤），額度耗盡前未寫到用戶端模組 |
| Task 2b | `單檔實作` | API 用戶端模組 | `success` | `53s` | `— / 9/15` | `8.9k` | `2.8k（1.2k）` | `—` | 一次通過測試與型別檢查（`tsc`） |
| Task 3 | `跨檔整合` | BFF Proxy 與 4 支 API Routes | `gave_up` | `2m21s` | `— / 25/25` | `17.9k` | `7.6k（4.1k）` | `—` | `8/8` 測試全過，僅剩環境變數型別調整（已先實作內部環境型別） |
| Task 4 | `單檔實作` | 詞庫查詢邏輯與 API Route | `gave_up`（限額後 `verify` 已通過） | `1m57s` | `— / 20/20` | `9.5k` | `6.2k（4.2k）` | `—` | 僅因撞 tool limit 被標 `gave_up`（後續雲端調整為子字串比對） |
| Task 5 | `UI / 樣式` | 回饋面板與練習畫面 UI 元件 | `success` | `4m39s` | `— / 21/25` | `15.3k` | `15.8k（11.2k）` | `—` | 主動發現測試框架缺少全域清理並補齊設定後通過驗證 |
| Task 6 | `UI / 樣式` | 複習畫面與詞庫列表 UI 元件 | `success` | `1m41s` | `— / 15/25` | `14.7k` | `6.0k（2.4k）` | `—` | 第一輪 `verify` 一次過，幾乎零修改 |
| Task 7 | `跨檔整合` | 主殼層元件與頁面整合 | `gave_up` | `4m10s` | `— / 25/25` | `25.0k` | `15.5k（10.7k）` | `—` | 寫完 `353` 行主殼層元件，僅漏 1 個圖示 import |

## 2. 雲端消耗與 Token 節省實測

- **雲端消耗**（來源：`transcript.jsonl` 實測）：
  - 純委派機制開銷（Task 2–7 共 `7` 次委派、`14` turns）：呼叫 `delegate_task`（`7` turns）耗 `uncached_in 21,377`、`cache_read 1,285,363`、`output 6,793`；呼叫等待指令（`7` turns）耗 `uncached_in 22,999`、`cache_read 1,292,397`、`output 1,225`；小計 `uncached_in 44,376`、`cache_read 2,577,760`、`output 8,018` tokens。
  - Task 2–7 完整實作區間（`55` 個雲端 turns，含補寫測試、檢視程式碼、修補、驗證與 commit）：`uncached_in 170,060`、`cache_read 10,795,147`、`output 38,661` tokens（整場 `179` turns 累計：`uncached_in 2,431,827`、`cache_read 34,595,298`、`output 156,296`）。
- **地端移轉工作量**：`3/7` 任務標記 `success`（另 `1` 任務撞限後 `verify` 已通過、`2` 任務完成度逾 `95%`）；合計吸收 `130` 次 tool calls、地端輸出 `56.3k` tokens，寫出 `1,300+` 行生產程式碼。
- **粗估雲端 Output 節省**：本批次未逐任務拆分 `+行數`（合計產出 `1,300+` 行生產程式碼）；以地端產出 `1,300` 行依 `15` 雲端 output tok/行基準估算，對應約 `19,500` output tokens 移轉量；扣除純委派機制實測雲端 `output 8,018` tokens 後，純委派層面粗估淨省約 `11,482` output tokens（約 `11.5k`）。若計入 Task 2–7 雲端接手修補與驗證之完整區間 `output 38,661` tokens，則雲端收尾消耗高於該基準估算；且主對話 context 於 Task 5–7 達 `160k–220k`，`7` 次等待額外讀取 `1.29M` `cache_read`。

## 3. 實測效益與發生問題

- **已驗證有效項目**：
  - 介面鎖定且具備測試 oracle 的模組表現穩定：`Task 2b`、`Task 5`、`Task 6` 均一次通過或幾乎零修改；`Task 5` 主動排查並補齊測試框架設定的全域清理邏輯。
  - Output 產出量明顯移轉至地端：型別定義、BFF Proxy、5 支 API routes、詞庫查詢與全套 UI 元件共 `1,300+` 行主要由地端寫出。
- **實測問題與限制**：
  - 撞限後狀態誤判：`Task 4` 第 `20/20` 次寫完檔案且 post-limit `verify` 已通過，仍回傳 `gave_up`；`Task 3`、`Task 7` 完成 `95%` 以上但撞限無法接續，既有 `18k–25k` KV cache context 未能沿用。
  - Reasoning 佔比偏高：即使設定 `reasoning: low`，`Task 4`、`Task 5`、`Task 7` 推理佔總輸出比例仍達 `68%–71%`（`4.2k/6.2k`、`11.2k/15.8k`、`10.7k/15.5k`）。
  - 大型無關檔案消耗步數：`Task 2a` 因讀取規格文件與掃描 `800KB` 資料檔耗盡 `15` 步額度；`Task 3` 曾誤讀框架相依套件內部文件目錄。
  - 跨系統隱含契約與非同步競態需雲端收尾：涵蓋後端序列化省略零值導致欄位缺席、子目錄忽略規則覆蓋根目錄例外、框架渲染設定衝突、React hook lint 與過期非同步回應競態。
