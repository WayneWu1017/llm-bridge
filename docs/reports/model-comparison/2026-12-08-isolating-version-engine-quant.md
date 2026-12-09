# 模型比較｜分開 llm-bridge 版本、引擎與量化：Strata 重跑與 Basalt 上的 Flash-Next IQ3_XXS、GSQ-RCO IQ3_S（受控測試）

> 返回 [模型比較總覽](README.md) ｜ [報告總覽](../README.md) ｜ [機台規格對照表](../hardware-profiles.md)

這份報告不是現場協作實測（那類見 [現場實測報告](../field/README.md)），而是受控的 A/B 比較：同一批任務、同一套設定，只換 llm-bridge 版本、引擎或量化。兩者的資料不能直接合併計算，所以這份不併入現場實測總覽的累計數字。

[2026-12-07 的 Basalt 報告](2026-12-07-basalt-model-switching.md)與 [2026-12-05 的 Strata 報告](2026-12-05-model-comparison-real-tasks.md)相比，同時變了三件事：引擎（Strata → Basalt）、量化（例如 `GSQ-RCO-IQ3_S` → `UD-IQ2_XS`）、llm-bridge 版本（之後新增了 `run_check`、`delete_file`／`move_file`、`dep:` 唯讀路徑等工具）。所以 Basalt 那份裡 qwen4 全過、flash-next 變慢，原因無法歸給任何一個。這份補了三組新測試，把這三件事拆開一部分：

1. **新版 llm-bridge 在 Strata 上重跑 12-05 的兩個模型**（模型檔、量化、引擎、設定都與 12-05 相同，只有 llm-bridge 版本不同）。
2. **Basalt 上的 Flash-Next `UD-IQ3_XXS`**（比 12-07 的 `UD-IQ2_XS` 更大、更接近 Strata 的 `IQ3_S`），其餘設定與 12-07 完全相同。
3. **Strata 用的同一份 `GSQ-RCO-IQ3_S` 權重放到 Basalt 上**：用 Basalt 的轉換器把 Strata 的 GGUF 轉成 `.basalt`，`--verify` 逐張量比對 `1224` 個張量，`0` 個不同。這組讓「量化配方」不再是變數，剩下的差別是引擎（與引擎的設定）。

- **測試日期**：`2026-12-07`～`2026-12-08`
- **llm-bridge 版本**：`0.3.0`（PR #29 的最終內容，與合併後的 `main` 相同，release 建置）
- **推論機**：`win-5060ti`（單 GPU，一次處理一個請求）
- **引擎**：`strata`（兩個模型都是使用者在桌面程式手動換載）、`basalt-0.7.1`；§2.7 只重測任務 A 用的是 `basalt-0.7.1-effortend`（`basalt-0.7.1` 加本機 patch，見[推論機台規格對照表](../hardware-profiles.md)），模型設定代號 `flash-next-gsq-effortend`
- **雲端環境**：無。委派由腳本直接透過 MCP（stdio）呼叫 `delegate_task`，沒有雲端 agent 參與，所以這裡量不到雲端消耗，只量地端表現。
- **這份新測的四組（各 `12` 次）**：

| 簡稱 | 模型代號 | 引擎 | 引擎上的名稱 | 名稱 | 參數量 |
| --- | --- | --- | --- | --- | --- |
| qwen4（Strata） | `qwen4-q4kxl` | `strata` | `qwen4-35b-a3b-ud-q4_k_xl` | `Qwen4-35B-A3B UD-Q4_K_XL` | 35B（A3B，每個 token 啟用約 3B） |
| flash-next（Strata） | `flash-next-iq3s` | `strata` | `iq3_s` | `Qwen3.8-Flash-Next IQ3_S`（`GSQ-RCO-IQ3_S`，約 83.6 GB） | 約 125B |
| flash-next（Basalt） | `flash-next-iq3xxs` | `basalt-0.7.1` | `flash-next-xxs` | `Qwen3.8-Flash-Next UD-IQ3_XXS`（`Qwen3.8-FN-UD-IQ3_XXS.basalt`，87.6 GB） | 約 125B |
| flash-next（Basalt，Strata 的權重） | `flash-next-gsq` | `basalt-0.7.1` | `flash-next-gsq` | `Qwen3.8-Flash-Next GSQ-RCO IQ3_S`（`Qwen3.8-FN-GSQ-RCO-IQ3_S.basalt`，87.6 GB，由 Strata 用的 GGUF 轉出） | 約 125B |

- **並排用的既有資料（不是這份新測的，數字取自原報告）**：`qwen4-nvfp4`、`flash-next-iq2xs`（[12-07](2026-12-07-basalt-model-switching.md)，Basalt），以及 12-05 用舊版 llm-bridge 在 Strata 上的 `qwen4-q4kxl`、`flash-next-iq3s`（[12-05](2026-12-05-model-comparison-real-tasks.md)）。

Flash-Next 這幾個檔案大小接近（Basalt `IQ2_XS` 79.9 GB、Strata `IQ3_S` 約 83.6 GB、Basalt `IQ3_XXS` 87.6 GB），但量化配方不同：Strata 的是 `GSQ-RCO`（ISTA DASLab 的 GGUF），Basalt 官方的是 Unsloth 的動態量化（`UD-`）。名稱裡的位元數不能直接當成品質的差距。第四組（`GSQ-RCO IQ3_S` 轉成 `.basalt`）用的就是 Strata 那一份權重。

## 1. 測試方法

### 任務從哪裡來

與 12-05、12-07 是同一批任務、同一套做法：每個任務取自專案真實的 git 歷史，以某個真實 commit 的上一版當起點（移除 `docs/`），把該 commit 的測試放進專案，任務描述用英文寫給地端模型並註明「測試已在某檔案，讓它通過，不要改測試」，驗證指令就是那些測試（Web 專案另加 `tsc --noEmit`）。事前已驗證：標準答案通過、起點狀態失敗。

### 怎麼跑

- `delegate_task`，`reasoning: low`，`max_tool_calls` 依任務大小設 `30` 或 `40`，`thinking_budget` 使用預設值（`4096`；Strata 以 `thinking_budget` 送出，Basalt 以 `reasoning_budget_tokens` 送出）。
- 每個任務每個模型跑 `2` 次，每次用全新的專案副本，依序執行（不並行）。四組各 `12` 次，共 `48` 次。
- 結果以 llm-bridge 的報告為準，並由腳本**獨立再跑一次驗證指令**，同時檢查測試檔有沒有被改動。兩者在 `48` 次裡都一致，沒有測試檔被改動。
- **換模型的方式**：Strata 上由使用者在桌面程式手動換載（先載 qwen4 跑完 12 次，再載 flash-next 跑 12 次），llm-bridge 的設定 `server = "strata"`、`model` 填引擎上的名稱；Basalt 上用 `delegate_task` 的 `model` 參數帶 `flash-next-xxs`、`flash-next-gsq`，測前用 `POST /v1/load` 先載入（載入各約 `40` 秒，不計入任何任務的耗時）。
- **`GSQ-RCO IQ3_S` 的 `.basalt` 怎麼做**：用 Basalt `v0.7.1` 原始碼的 `tools/convert/convert.py --gguf <Strata 的 GGUF 第 1 片> --sections-from <UD-IQ3_XXS 的 .basalt>`，轉換 `226` 秒。`--sections-from` 讓 drafter（MTP）與 vision 區段從 `UD-IQ3_XXS` 的 pack 原樣複製，所以這個 pack 的 MTP drafter 不是 `GSQ-RCO` 專用的；experts（`50,292,326,400` bytes）與 dense（`1,538,035,200` bytes）的大小與 Strata 自己的 pack 完全相同。轉完用 `--verify` 比對來源 GGUF：`1224` 個張量、`0` 個不同。轉換器會警告自己轉的 pack 比官方的慢，所以這組的速度數字只能參考。

### 兩批專案

| 專案 | 技術棧 | 公開性 | 任務數 |
| --- | --- | --- | --- |
| llm-bridge 本身 | Rust | 公開 | 3（A、B、C，內容同 12-07 §2） |
| 專案 Y | Next.js / React / TypeScript Web 前端 | 私有（已去識別化，不列出名稱、檔名、commit、文案） | 3（Y1、Y2、Y3，內容同 12-07 §2） |

## 2. 結果

### 2.1 Strata ＋ 新版 llm-bridge（本份新測）

| 任務 | 次 | qwen4 結果 | qwen4 耗時 | qwen4 calls | flash-next 結果 | flash-next 耗時 | flash-next calls |
| --- | --- | --- | --- | --- | --- | --- | --- |
| A | 1 | `success` | 40s | 15 | `success` | 132s | 21 |
| A | 2 | `success` | 31s | 10 | `success` | 284s | 28 |
| B | 1 | `success` | 94s | 16 | `success` | 293s | 19 |
| B | 2 | `success` | 179s | 20 | `success` | 450s | 25 |
| C | 1 | `success` | 60s | 22 | `success` | 233s | 23 |
| C | 2 | `success` | 61s | 19 | `success` | 210s | 23 |
| Y1 | 1 | `success` | 23s | 12 | `success` | 66s | 21 |
| Y1 | 2 | `success` | 19s | 11 | `success` | 78s | 27 |
| Y2 | 1 | `success` | 27s | 10 | `success` | 59s | 12 |
| Y2 | 2 | `success` | 24s | 8 | `success` | 46s | 9 |
| Y3 | 1 | `success` | 41s | 18 | `success` | 115s | 22 |
| Y3 | 2 | `success` | 38s | 18 | `success` | 117s | 25 |
| **合計** | | **12/12** | Rust 平均 78s、Y 平均 29s | 平均 14.9 | **12/12** | Rust 平均 267s、Y 平均 80s | 平均 21.3 |

兩個模型 12 次都第一次 verify 就過。每次都用了 `run_check`（`1`–`5` 次）。flash-next 的 reasoning 占輸出的大宗：Rust 任務平均輸出 `14.3k` tokens，其中 reasoning `11.2k`。

### 2.2 Basalt 上的 Flash-Next `UD-IQ3_XXS`（本份新測）

| 任務 | 次 | 結果 | 耗時 | calls |
| --- | --- | --- | --- | --- |
| A | 1 | `gave_up`¹ | 377s | 30 |
| A | 2 | `success`¹ | 313s | 31 |
| B | 1 | `success` | 443s | 18 |
| B | 2 | `success` | 857s | 25 |
| C | 1 | `success` | 306s | 28 |
| C | 2 | `success` | 412s | 23 |
| Y1 | 1 | `success` | 60s | 20 |
| Y1 | 2 | `success` | 71s | 25 |
| Y2 | 1 | `success` | 71s | 14 |
| Y2 | 2 | `success` | 55s | 10 |
| Y3 | 1 | `success` | 138s | 24 |
| Y3 | 2 | `success` | 217s | 36 |
| **合計** | | **11/12**（Rust `5/6`、Y `6/6`） | Rust 平均 451s、Y 平均 102s | Rust 平均 25.8、Y 平均 21.5 |

¹ 模型把 tool calls 用完都沒有自己呼叫 `finish`。llm-bridge 在上限之後仍跑一次 verify：A 第 1 次未通過（`gave_up`，編譯錯誤是 `keep_eol` 與 `parse` 兩個函式是私有的，沒有改成可被新模組使用），A 第 2 次通過，所以記為 `success`（報告註明「模型沒有自己呼叫 finish」）。

| 地端用量 | Rust（6 次） | Y（6 次） |
| --- | --- | --- |
| 輸出 tokens（平均） | 30.3k | 5.6k |
| 第一次 verify 就過 | 5/6 | 6/6 |
| 最終通過 | 5/6 | 6/6 |
| Prompt cache 命中率 | 90%–94% | 85%–96% |

Basalt 的回應沒有 reasoning tokens 的分項，所以這裡沒有「其中 reasoning」一列（輸出 tokens 已包含思考）。

### 2.3 Basalt 上的 Flash-Next `GSQ-RCO IQ3_S`（Strata 的同一份權重，本份新測）

| 任務 | 次 | 結果 | 耗時 | calls |
| --- | --- | --- | --- | --- |
| A | 1 | `gave_up`² | 478s | 30 |
| A | 2 | `gave_up`² | 250s | 30 |
| B | 1 | `success` | 631s | 24 |
| B | 2 | `success` | 605s | 31 |
| C | 1 | `success` | 457s | 39 |
| C | 2 | `success` | 345s | 29 |
| Y1 | 1 | `success` | 65s | 27 |
| Y1 | 2 | `success` | 75s | 28 |
| Y2 | 1 | `success` | 92s | 23 |
| Y2 | 2 | `success` | 80s | 17 |
| Y3 | 1 | `success` | 195s | 37 |
| Y3 | 2 | `success` | 210s | 36 |
| **合計** | | **10/12**（Rust `4/6`、Y `6/6`） | Rust 平均 461s、Y 平均 120s | Rust 平均 30.5、Y 平均 28.0 |

² 兩次 A 都用完 `30` 個 tool calls、沒有自己呼叫 `finish`，之後的 verify 都因為同一個編譯錯誤失敗：`keep_eol` 與 `parse` 兩個函式是私有的（與 `IQ3_XXS` 的 A 第 1 次是同一種錯）。兩次都沒有用 `run_check`；兩次分別用了 `18`、`21` 個 calls 讀 `dep:` 路徑，而寫檔動作只有 `create_file` 與 `edit_file` 各 `1` 次。

| 地端用量 | Rust（6 次） | Y（6 次） |
| --- | --- | --- |
| 輸出 tokens（平均） | 29.6k | 6.8k |
| 第一次 verify 就過 | 4/6 | 6/6 |
| 最終通過 | 4/6 | 6/6 |
| Prompt cache 命中率 | 88%–95% | 88%–95% |

B、C 的 `4` 次都有用 `run_check`（各 `2`–`3` 次），A 的 `2` 次都沒有。同樣沒有 reasoning tokens 分項。

### 2.4 並排（每格 6 次）

下表標「12-05」「12-07」的欄位，數字取自該份報告，不是這份新測的。

| | qwen4：Strata 舊版（12-05） | qwen4：Strata 新版 | qwen4：Basalt（12-07） | flash-next：Strata 舊版（12-05） | flash-next：Strata 新版 | flash-next：Basalt `IQ2_XS`（12-07） | flash-next：Basalt `IQ3_XXS` | flash-next：Basalt `GSQ-RCO IQ3_S` |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 量化 | `UD-Q4_K_XL` | `UD-Q4_K_XL` | `NVFP4` | `GSQ-RCO-IQ3_S` | `GSQ-RCO-IQ3_S` | `UD-IQ2_XS` | `UD-IQ3_XXS` | `GSQ-RCO-IQ3_S`（同 Strata 的檔） |
| llm-bridge 版本 | 舊 | 新 | 新 | 舊 | 新 | 新 | 新 | 新 |
| Rust 通過 | 3/6 | **6/6** | **6/6** | 6/6 | **6/6** | 5/6 | 5/6 | 4/6 |
| Rust 第一次 verify 就過 | 1/6 | 6/6 | 5/6 | 5/6 | 6/6 | 5/6 | 5/6 | 4/6 |
| Rust 平均耗時 | 110s | 78s | 64s | 369s | 267s | 497s | 451s | 461s |
| Rust 平均 calls | 23 | 17.0 | 18.5 | 25 | 23.2 | 31.3 | 25.8 | 30.5 |
| Rust 平均輸出 tokens | 10.0k | 6.9k | 6.7k | 19.0k | 14.3k | 34.3k | 30.3k | 29.6k |
| Y 通過 | 6/6 | 6/6 | 6/6 | 6/6 | 6/6 | 6/6 | 6/6 | 6/6 |
| Y 平均耗時 | 27s | 29s | 21s | 94s | 80s | 107s | 102s | 120s |
| Y 平均輸出 tokens | 2.4k | 2.2k | 2.4k | 4.1k | 3.5k | 6.8k | 5.6k | 6.8k |

### 2.5 對照檢查：取樣、思考等級與每輪輸出量

這一節是為了回答「Basalt 上輸出多一倍，是不是設定不同造成的」，分三部分。

**取樣預設（讀兩邊的原始碼與設定檔，不是實測）。** llm-bridge 不送任何取樣參數（`temperature`、`top_p`、`top_k` 在原始碼裡都沒有）。Strata（目前啟用的元件版本 `0.1.76`；測試當時是否同一版未核對）對沒指定取樣的請求，用 model card 的值：`temperature 1.0`、`top_p 0.95`、`top_k 20`；只有 `qwen35moe` 家族才會改走 greedy，Flash-Next（`qwen4exp`）不在其中。使用者的 Strata 設定檔裡沒有 `sampling` 欄位。Basalt 從 pack 的 metadata 讀到同樣的 `1.0`／`0.95`／`20`。兩邊的取樣預設一樣。Strata 的桌面程式另有一層「Chat 設定」可能覆寫，從檔案看不出來。

**`reasoning_effort` 的單輪探測（同一個提示、直接打各引擎的 `/v1/chat/completions`、不經過 llm-bridge、每個等級各 `1` 次，Strata 用串流）：**

| 等級 | Strata 輸出 tokens | Strata 思考（字元） | Strata 耗時 | Basalt 輸出 tokens | Basalt 思考（字元） | Basalt 耗時 |
| --- | --- | --- | --- | --- | --- | --- |
| `none` | 658 | 0 | 9s | 542 | 0 | 6s |
| `low` | 3,654 | 9,761 | 56s | 1,378 | 856 | 17s |
| `medium` | 6,536 | 19,035 | 101s | 1,682 | 1,357 | 21s |
| `high` | 10,383 | 30,306 | 161s | 7,525 | 21,932 | 106s |

兩邊對 `low` 注入的都是模板裡同一句話（`Reasoning effort is set to low. Keep your thinking brief and focused, moving directly to the conclusion without unnecessary elaboration.`）。這個探測的結果與工具迴圈**方向相反**：單輪對話裡，Strata 在每個等級都比 Basalt 想得多（`low` 是 `9,761` 對 `856` 字元）。所以 `reasoning_effort` 的等級不能解釋 Basalt 在工具迴圈裡輸出較多；兩個引擎對同一等級的反應也不同，這份沒有查明原因。

**每輪輸出量（Rust 任務，每組 `6` 次，資料取自每次執行的每輪 `completion_tokens`）：**

| | Strata `IQ3_S`（新版） | Basalt `IQ3_XXS` | Basalt `GSQ-RCO IQ3_S` |
| --- | --- | --- | --- |
| 總輪數 | 108 | 118 | 138 |
| 每次平均輪數 | 18.0 | 19.7 | 23.0 |
| 每輪輸出，中位數 | 266 | 945 | 860 |
| 每輪輸出，平均 | 794 | 1,542 | 1,286 |
| 每輪輸出超過 2,000 tokens 的比例 | 12% | 32% | 23% |

輪數只差 `1.1`–`1.3` 倍，但每輪輸出的中位數差 `3.2`–`3.6` 倍。也就是說，Basalt 上輸出變多，主要是每一輪寫得比較長，不是多跑很多輪。

**差別從第 4 輪之後才出現（每輪輸出 tokens 的中位數，依該次執行內的輪次分組）：**

| 輪次 | Strata `IQ3_S`（新版） | Basalt `IQ3_XXS` | Basalt `GSQ-RCO IQ3_S` |
| --- | --- | --- | --- |
| 第 0 輪 | 64（n=6） | 66（n=6） | 65（n=6） |
| 第 1–3 輪 | 91（n=18） | 80（n=18） | 103（n=18） |
| 第 4–8 輪 | 722（n=30） | 2,013（n=30） | 1,366（n=30） |
| 第 9 輪以後 | 328（n=54） | 1,384（n=64） | 970（n=84） |

前幾輪（列目錄、讀檔）三組一樣短；每輪平均工具呼叫數也一樣（`1.29`／`1.31`／`1.33`）。分歧發生在上下文長到約 `16k` tokens 以上、模型開始規劃與動手改檔的階段。

**多出來的主要是思考，不是程式碼。** 以 `edit_file`／`create_file` 的參數字元數除以 `3.5` 粗估，每次執行寫出的內容 Strata 約 `2.0k` tokens、Basalt 約 `3.1k`–`3.3k` tokens（編輯次數 `4.8` 對 `6.5`–`6.8`）；這只佔輸出差距（約 `15k` tokens）的一小部分。Strata 的 flash-next 輸出 `14.3k` 中有 `11.2k` 是 reasoning；Basalt 沒有分項，但扣掉寫出的內容後，思考約有 `26k` tokens（粗估，約為 Strata 的 `2.3` 倍）。

### 2.6 對照實驗：把同一份請求重播給兩個引擎

為了不靠各自產生的軌跡，我用一個記錄用的代理程式（原樣轉發、只存請求）錄下 llm-bridge 實際送出的請求，再把同一個請求原樣重播給兩個引擎，各 `3` 次。請求取自任務 B 各錄一次的執行（Strata 一次、Basalt 一次，兩次都 `success`），所以「歷史」分兩種：Strata 自己產生的、Basalt 自己產生的。引擎名稱與模型：Strata 用 `iq3_s`，Basalt 用 `flash-next-gsq`（同一份權重）。思考預算兩邊都是 `4096`（Strata 以 `thinking_budget`、Basalt 以 `reasoning_budget_tokens`）。

**重播輸出 tokens（每格 `3` 次的平均，括號是各次）：**

| 歷史來源 | 請求（第幾輪） | Strata | Basalt |
| --- | --- | --- | --- |
| Strata 產生 | 第 3 輪 | 3,985（4,185／3,557／4,214） | 4,001（4,213／4,214／3,577） |
| Strata 產生 | 第 4 輪 | 5,385（5,992／6,000／4,162） | 5,565（6,377／6,150／4,168） |
| Strata 產生 | 第 8 輪 | 48（34／54／57） | 252（224／395／138） |
| Strata 產生 | 第 12 輪 | 510（505／513／512） | 537（564／509／537） |
| Basalt 產生 | 第 7 輪 | 2,221（2,961／234／3,468） | 4,222（3,711／4,142／4,813） |
| Basalt 產生 | 第 8 輪 | 2,031（2,495／2,117／1,482） | 3,478（2,706／3,439／4,290） |
| Basalt 產生 | 第 9 輪 | 562（1,501／93／93） | 2,707（3,750／2,296／2,074） |
| Basalt 產生 | 第 11 輪 | 41（53／23／46） | 2,672（2,611／1,703／3,703） |

在 Strata 產生的歷史上兩邊差不多；在 Basalt 產生的歷史上，Basalt 想得多很多（後面的輪次差到約 `60` 倍）。所以不能說是 Basalt 的軌跡比較難：同一份歷史交給 Strata，它後面的輪次只想幾十個 tokens。

**找到的差異：思考等級那句話放在哪裡。** 每個請求，Strata 回報的 prompt tokens 都剛好比 Basalt 多 `42`。我用 Basalt 的斷詞器數同一個請求的渲染結果，與 Basalt 回報的數字一致（`15,954`），且兩邊的 frontend 套完模板後的文字逐字相同（`44,700` 字元），所以多的 `42` 是 Strata 在模板之後加的。對 Strata 送一個極短的訊息（`hi`）：預設與 `high` 是 `53` tokens，`medium` 是 `79`，`low` 是 `83`，`none` 是 `55`。`low` 比預設多 `30`，剛好是一個 system 輪的長度（`<|im_start|>system\n` ＋ `Reasoning effort is set to low. Keep your thinking brief and focused, moving directly to the conclusion without unnecessary elaboration.` ＋ `<|im_end|>\n`，用同一個斷詞器數是 `30`）。這是 Strata 的 `effort_position: end` 模式（Strata 的 `server.py` 裡 `render_prompt` 的 `effort_end` 分支）：歷史以預設等級（`xhigh`）渲染，非預設等級的那句話另外當成最後一個 system 輪，緊貼在模型要回答的位置。`42 = 30（最後那輪）＋ 12（最前面 xhigh 句子 37 tokens 比 low 句子 25 tokens 多的部分）`。Basalt 只在 prompt 最前面放一次 `low` 的那句話；它的程式也有 `effort_end` 這個旗標，但在發行檔的 `serve/service.py` 裡只被設成 `False`，沒有任何路徑把它打開。

**驗證：在 Basalt 上用 Strata 的排版重播。** 用 `/v1/completions` 送原始文字，排版與 Strata 相同（歷史照預設等級渲染、`low` 那句話當最後一個 system 輪、再接 `<|im_start|>assistant\n<think>\n`）；這樣組出的 prompt tokens 與 Strata 回報的完全相同（例如第 11 輪 `20,402`）。對照組同樣走 `/v1/completions`，但把 `low` 放在最前面。取 Basalt 產生的歷史的同一組 `4` 個請求，各 `3` 次：

| 請求 | Strata（原本） | Basalt chat（原排版） | Basalt completions，`low` 放最前（對照） | Basalt completions，`low` 放最後（Strata 排版） |
| --- | --- | --- | --- | --- |
| 第 7 輪 | 2,221 | 4,222 | 4,282 | 3,249 |
| 第 8 輪 | 2,031 | 3,478 | 3,440 | 1,634 |
| 第 9 輪 | 562 | 2,707 | 1,914 | 1,458 |
| 第 11 輪 | 41 | 2,672 | 1,304 | 72 |
| **`12` 次平均** | **1,214** | **3,270** | **2,735** | **1,603** |
| `12` 次中位數 | 858 | 3,571 | 3,013 | 1,146 |

對照組與原本的 chat 結果接近（端點不是變因）。只把那句話移到最後，Basalt 的平均從 `2,735` 降到 `1,603`，中位數從 `3,013` 降到 `1,146`，接近 Strata。這是 `4` 個請求 × `3` 次、全部來自同一條軌跡，個別格子的雜訊很大（例如第 11 輪對照組有一次 `3,559`），所以不要把數字當精確值。

### 2.7 端到端：在 Basalt 上打開 `effort_end`，只重測任務 A（`4` 次）

Basalt 發行檔沒有設定能打開這個功能，所以測試用的安裝（引擎代號 `basalt-0.7.1-effortend`）做了兩處修改：`serve/service.py` 的 `self.effort_end = False` 改成「環境變數 `BASALT_EFFORT_END=1` 時為真」（另加 `import os`，其餘不變），以及 `flash-next-gsq` 那一項加 `"tail-role-token": 8678`（`system` 這個詞的 token id）。啟動時帶 `BASALT_EFFORT_END=1`。確認方式：同一個極短訊息（`hi`）的 prompt tokens，Basalt 在各等級是 `53`（預設）、`53`（`high`）、`79`（`medium`）、`83`（`low`）、`55`（`none`），與 Strata 逐一相同。其餘設定與 §2.3 的 `GSQ-RCO IQ3_S` 相同，只重跑任務 A，`4` 次（比其他組多，因為 A 是原本失敗的任務）。

| 次 | 結果 | 耗時 | calls | 自己呼叫 `finish` | `run_check` | `dep:` 讀取 | 輸出 tokens |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `success` | 143s | 15 | 是 | 1 | 0 | 8.8k |
| 2 | `success` | 125s | 19 | 是 | 1 | 2 | 6.7k |
| 3 | `success`³ | 223s | 30 | 否 | 2 | 11 | 13.5k |
| 4 | `success` | 189s | 29 | 是 | 1 | 10 | 11.3k |
| **合計** | **4/4**，第一次 verify 就過 `4/4` | 平均 170s | 平均 23.2 | `3/4` | | | 平均 10.1k |

³ 用完 `30` 個 tool calls 都沒有自己呼叫 `finish`，之後的 verify 通過，記為 `success`（報告註明模型沒有呼叫 `finish`）。

與同一個任務 A 的其他組合比較：

| | Strata `IQ3_S` | Basalt（`low` 放最前，三種量化合計 `6` 次） | Basalt `GSQ-RCO IQ3_S`，打開 `effort_end` |
| --- | --- | --- | --- |
| 次數 | 2 | 6 | 4 |
| 最終通過 | 2/2 | 2/6 | **4/4** |
| 自己呼叫 `finish` | 2/2 | 0/6 | 3/4 |
| 平均耗時 | 208s | `GSQ-RCO IQ3_S` 兩次平均 364s（另外四次分別為 `377s`、`313s` 與 12-07 的 `IQ2_XS` 兩次，這裡不合計） | 170s |
| 平均輸出 tokens | 10.3k | `GSQ-RCO IQ3_S` 兩次平均 21.9k | 10.1k |
| `dep:` 讀取（每次，`30` 個 calls 以內） | `6`、`11` | `14`–`21` | `0`、`2`、`11`、`10` |

這是 `4` 次、只有任務 A、一個任務、同一個引擎設定；Rust 的 B、C 與 Web 專案沒有重測，所以不知道整體的輸出量與耗時降多少。任務 A 的結果與 Strata 接近（耗時 `170s` 對 `208s`，輸出 `10.1k` 對 `10.3k`，通過率相同）。

## 3. 觀察

- **llm-bridge 新版本身就有明顯效果。** 同一個引擎、同一個模型檔，只換 llm-bridge 版本：qwen4 的 Rust 通過從 `3/6` 變 `6/6`，第一次 verify 就過從 `1/6` 變 `6/6`；12-05 在任務 B 失手的兩次，這次都過了。flash-next 本來就通過，但輸出從 `19.0k` 降到 `14.3k`，耗時從 `369s` 降到 `267s`。這個版本差包含 `run_check`、`delete_file`／`move_file`、`dep:` 路徑與其他改動，這裡分不出是哪一個；新版的 qwen4 在 Strata 與 Basalt 的 `24` 次都用了 `run_check`，從未用到 `dep:` 路徑。
- **qwen4 換引擎、換量化後，表現相近。** `UD-Q4_K_XL`（Strata）對 `NVFP4`（Basalt）：Rust 平均 `78s` 對 `64s`，輸出 `6.9k` 對 `6.7k`，通過都是 `6/6`。所以 12-07 裡 qwen4 全過，要歸因於 llm-bridge 新版，不是 Basalt 或 NVFP4。
- **Flash-Next 在 Basalt 上，`IQ2_XS` 與 `IQ3_XXS` 差不多，兩者都比 Strata 的 `IQ3_S` 囉嗦。** `IQ2_XS` 對 `IQ3_XXS`：Rust 平均輸出 `34.3k` 對 `30.3k`，耗時 `497s` 對 `451s`，通過都是 `5/6`；Y 平均輸出 `6.8k` 對 `5.6k`。Strata `IQ3_S`（新版）是 Rust 輸出 `14.3k`、耗時 `267s`。也就是說，在 Basalt 的 `UD-` 系列內把檔案從 79.9 GB 加到 87.6 GB，只讓差距縮小一點點，沒有接近 Strata 的數字。
- **所以 12-07 裡 flash-next 的退步，不能用「`IQ2_XS` 位元太低」解釋。**
- **同一份權重放到 Basalt 上，仍然比 Strata 囉嗦，所以不是量化配方。** 第四組用的是 Strata 那份 `GSQ-RCO IQ3_S`（`--verify` `0` 個張量不同），在 Basalt 上 Rust 平均輸出 `29.6k`、耗時 `461s`、通過 `4/6`，與 Basalt 的 `UD-IQ3_XXS`（`30.3k`、`451s`、`5/6`）幾乎一樣，而 Strata 是 `14.3k`、`267s`、`6/6`。Web 專案也是同方向（耗時 `120s` 對 `80s`，輸出 `6.8k` 對 `3.5k`，都是 `6/6`）。三種不同量化在 Basalt 上的表現相近，同一份權重換到 Strata 就明顯不同，剩下的差別在引擎或引擎的設定。
- **差別在每一輪寫得比較長，不是輪數變多。** 見 §2.5：每次平均輪數 Strata `18.0`、Basalt `19.7`–`23.0`；但每輪輸出的中位數是 `266` 對 `860`–`945` tokens。取樣預設（讀兩邊原始碼與設定）一樣、`reasoning_effort: low` 注入的句子也一樣；單輪探測裡反而是 Strata 想得比較多（§2.5）。所以這個差別不是取樣或思考等級的值造成的。它只出現在多輪工具迴圈、上下文長到約 `16k` tokens 以上的階段，而且主要是思考變長。§2.6 的重播與排版實驗指向一個原因：Strata 把「思考等級」那句話放在 prompt 最後（`effort_position: end`），Basalt 只放在最前面。
- **思考等級那句話的位置，是目前最像原因的差異。** 同一份請求重播給兩個引擎，在 Strata 產生的歷史上兩邊的輸出量接近，在 Basalt 產生的歷史上 Basalt 想得多很多（§2.6）；每個請求 Strata 的 prompt 都比 Basalt 多 `42` tokens，原因是 Strata 開著 `effort_position: end`。在 Basalt 上用 Strata 的排版重播，`12` 次的平均從 `2,735` 降到 `1,603`（中位數 `3,013` 到 `1,146`），Strata 是 `1,214`（`858`）。這是強烈的線索，但重播只是 `4` 個請求 × `3` 次、一條軌跡。端到端的驗證見 §2.7：把 Basalt 的 `effort_end` 打開後，原本全部沒有自己收尾的任務 A，`4` 次全部通過、`3` 次自己呼叫 `finish`，輸出與耗時接近 Strata；但只有 A，所以不能說這就是全部的原因，也不能說其他任務會縮短多少。
- **另一個沒有驗證的線索：思考迴圈的防護。** Strata 的伺服器層會每隔 `512` 個輸出 token 檢查一次思考內容，若最近 `2000` 字中有 `25%` 落在重複三次的 `12` 字片語裡就結束思考；Basalt 預設只在「同一個 token 連續重複 `256` 次」時才結束思考（`thinking-loop-tokens`）。這可能讓 Strata 的思考比較短，但我沒有在 Strata 的 log 裡找到這個機制觸發的紀錄，所以只是候選；§2.6 的重播已經能用排版的差異解釋大部分輸出量的差別，這一項的重要性因此較低。
- **Basalt 上的生成速度沒有比較慢。** 以平均輸出 tokens 除以平均耗時粗估（含工具執行時間），Rust 任務 Strata `IQ3_S` 約 `53` tok/s、Basalt `IQ3_XXS` 約 `67` tok/s、Basalt `IQ2_XS` 約 `69` tok/s、Basalt `GSQ-RCO IQ3_S` 約 `64` tok/s（這組的 pack 是自己轉的，轉換器說明自己轉的 pack 比官方的慢）。慢是因為寫得多：Rust 輸出約為 `2.1` 倍（`30.3k` 對 `14.3k`）。
- **Flash-Next 在任務 A 花很多 tool calls 在 `dep:` 路徑（讀依賴套件原始碼）上，Basalt 上更多。** 從每個任務的工具呼叫紀錄統計，`dep:` 只被 flash-next 用過，而且只出現在 A（依賴 `toml_edit`）：Strata 新版 `6`、`11` 個（該次共 `21`、`28` 個 calls），Basalt `IQ2_XS` 為 `18`、`14` 個（共 `31`、`30`），Basalt `IQ3_XXS` 為 `15`、`16` 個（共 `30`、`31`），Basalt `GSQ-RCO IQ3_S` 為 `18`、`21` 個（共 `30`、`30`）。qwen4 在新版 llm-bridge 下的 `24` 次（Strata、Basalt 各 `12` 次）一次都沒用到。
- **Basalt 上的 flash-next 在任務 A 全部撞到 tool-call 上限。** `IQ2_XS`、`IQ3_XXS`、`GSQ-RCO IQ3_S` 各 `2` 次，共 `6/6` 次 A 在上限時還沒呼叫 `finish`（`2` 次仍通過、`4` 次失敗）；Strata `IQ3_S` 的 A 兩次都在 `28` 個 calls 以內自己收尾。Basalt 這 `6` 次也都沒有用 `run_check`，Strata 的兩次分別用了 `2`、`3` 次；qwen4 在 Basalt 的 A 有用 `run_check`（`1`、`3` 次）。`GSQ-RCO IQ3_S` 的 `dep:` 讀取是 `18`、`21` 個（共 `30`、`30`）。上限被讀依賴原始碼吃掉一半以上，是這個差別的一個可能原因，但這是 `6` 對 `2` 次的觀察，不是結論。
- **Flash-Next 在 Basalt 上的 `4` 次失敗，有 `3` 次是同一種錯。** `IQ2_XS` 的 A 第 2 次是 `toml_edit` 的 API 用錯；`IQ3_XXS` 的 A 第 1 次與 `GSQ-RCO IQ3_S` 的 A 兩次，都是漏改既有函式（`keep_eol`、`parse`）的可見性，編譯錯誤 `E0603`。這 `4` 次都是用完 tool calls 後才驗證，過程中沒有跑 `run_check`。
- **簡單明確的任務所有組合都過。** 專案 Y 的 `8` 組（每組 `6` 次）全部 `6/6`；差別只在耗時與輸出量。

## 4. 限制

- **樣本小**：每格只有 `2` 次，每組 `6`–`12` 次。通過率的差別（`5/6` 對 `6/6`）只差一次，不能當證據；耗時與輸出量的差別因為在三個 Rust 任務上方向一致，才比較可信，但仍不是統計結論。
- **量化配方與引擎已分開；引擎的差異裡，已找到一項（思考等級的位置），其餘沒有拆。** 第四組讓同一份權重在兩個引擎上跑，差別不在量化配方。§2.6 找到 Strata 與 Basalt 的 prompt 排版不同（思考等級那句話在最後或最前）並用重播驗證有大幅影響；但「引擎」還包含 MTP 預測解碼的設定（Strata `--spec 4 --spec-min-p 0.5`，用自己的 drafter；Basalt `spec=8`，這組的 drafter 取自 `UD-IQ3_XXS` 的 pack）、專家快取與預取策略、思考迴圈防護、伺服器層對提示與工具呼叫的處理，這些沒有逐項關掉或對齊。
- **端到端只驗證了任務 A（`4` 次）。** 打開 `effort_end` 後 A 全部通過（§2.7）；但只重測 A，沒有重測 B、C 與 Web 專案，所以輸出量與耗時整體降多少不知道。測試用的 Basalt 安裝做了兩處本機修改（§2.7），不是發行檔的行為。
- **取樣預設、KV 型別、context 大小、思考等級的字句兩邊一樣；`effort_position` 不同。** 這是目前已知唯一確定不同的使用者可見設定（Strata 為 `end`，Basalt 沒有這個設定）。
- **llm-bridge 版本差無法細分。** 新舊版之間有多個改動，這份只能說「新版比舊版好」，不能說是哪個改動。
- **並排表混用了不同日期的資料。** 標 12-05、12-07 的欄位取自原報告，執行時間與環境（Strata 當時的設定、Basalt 的載入狀態）不是同一次；只有「Strata 新版」、「Basalt `IQ3_XXS`」與「Basalt `GSQ-RCO IQ3_S`」是這份新測，且它們與 12-07 的 `IQ2_XS` 是同一個 llm-bridge 版本、同一組設定。
- **任務描述寫得很具體**：描述幾乎把介面、行為甚至文案都列出來，測試也在專案裡。含糊的描述、沒有測試的任務，結果可能不同。
- **沒有雲端 agent**：量不到雲端的規劃、審查、等待輪詢的消耗，也量不到「地端失敗後雲端接手」的成本，所以不能換算淨省多少雲端額度。
- **技術棧有限**：只有 Rust 與 TypeScript。
- **模型換載**：Strata 為手動換載，換載時間不計入任何任務；Basalt `IQ3_XXS`、`GSQ-RCO IQ3_S` 為測前預載。`GSQ-RCO IQ3_S` 載入後不久，曾有別的用戶端要求 `qwen4`，把模型換掉了一次（不是這個測試發的請求）；我重新載入後，測試期間沒有再被換掉，但沒有逐次核對每個任務執行時載入的是哪個模型。
- **自己轉的 pack**：`GSQ-RCO IQ3_S` 的 `.basalt` 是我用轉換器轉的，drafter 取自別的 pack；轉換器說明自己轉的 pack 比官方的慢，所以這組的速度只能參考。權重本身已由 `--verify` 確認與來源一致。
- **Basalt 沒有回報 reasoning tokens**：無法拆出 Basalt 上的思考量，只能比輸出總量。
