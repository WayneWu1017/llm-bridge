# 模型比較｜分開 llm-bridge 版本、引擎與量化：Strata 重跑與 Basalt 上的 Flash-Next IQ3_XXS（受控測試）

> 返回 [模型比較總覽](README.md) ｜ [報告總覽](../README.md) ｜ [機台規格對照表](../hardware-profiles.md)

這份報告不是現場協作實測（那類見 [現場實測報告](../field/README.md)），而是受控的 A/B 比較：同一批任務、同一套設定，只換 llm-bridge 版本、引擎或量化。兩者的資料不能直接合併計算，所以這份不併入現場實測總覽的累計數字。

[2026-12-07 的 Basalt 報告](2026-12-07-basalt-model-switching.md)與 [2026-12-05 的 Strata 報告](2026-12-05-model-comparison-real-tasks.md)相比，同時變了三件事：引擎（Strata → Basalt）、量化（例如 `GSQ-RCO-IQ3_S` → `UD-IQ2_XS`）、llm-bridge 版本（之後新增了 `run_check`、`delete_file`／`move_file`、`dep:` 唯讀路徑等工具）。所以 Basalt 那份裡 qwen4 全過、flash-next 變慢，原因無法歸給任何一個。這份補了兩組新測試，把這三件事拆開一部分：

1. **新版 llm-bridge 在 Strata 上重跑 12-05 的兩個模型**（模型檔、量化、引擎、設定都與 12-05 相同，只有 llm-bridge 版本不同）。
2. **Basalt 上的 Flash-Next `UD-IQ3_XXS`**（比 12-07 的 `UD-IQ2_XS` 更大、更接近 Strata 的 `IQ3_S`），其餘設定與 12-07 完全相同。

- **測試日期**：`2026-12-07`～`2026-12-08`
- **llm-bridge 版本**：`0.3.0`（PR #29 的最終內容，與合併後的 `main` 相同，release 建置）
- **推論機**：`win-5060ti`（單 GPU，一次處理一個請求）
- **引擎**：`strata`（兩個模型都是使用者在桌面程式手動換載）、`basalt-0.7.1`
- **雲端環境**：無。委派由腳本直接透過 MCP（stdio）呼叫 `delegate_task`，沒有雲端 agent 參與，所以這裡量不到雲端消耗，只量地端表現。
- **這份新測的三組（各 `12` 次）**：

| 簡稱 | 模型代號 | 引擎 | 引擎上的名稱 | 名稱 | 參數量 |
| --- | --- | --- | --- | --- | --- |
| qwen4（Strata） | `qwen4-q4kxl` | `strata` | `qwen4-35b-a3b-ud-q4_k_xl` | `Qwen4-35B-A3B UD-Q4_K_XL` | 35B（A3B，每個 token 啟用約 3B） |
| flash-next（Strata） | `flash-next-iq3s` | `strata` | `iq3_s` | `Qwen3.8-Flash-Next IQ3_S`（`GSQ-RCO-IQ3_S`，約 83.6 GB） | 約 125B |
| flash-next（Basalt） | `flash-next-iq3xxs` | `basalt-0.7.1` | `flash-next-xxs` | `Qwen3.8-Flash-Next UD-IQ3_XXS`（`Qwen3.8-FN-UD-IQ3_XXS.basalt`，87.6 GB） | 約 125B |

- **並排用的既有資料（不是這份新測的，數字取自原報告）**：`qwen4-nvfp4`、`flash-next-iq2xs`（[12-07](2026-12-07-basalt-model-switching.md)，Basalt），以及 12-05 用舊版 llm-bridge 在 Strata 上的 `qwen4-q4kxl`、`flash-next-iq3s`（[12-05](2026-12-05-model-comparison-real-tasks.md)）。

Flash-Next 這幾個檔案大小接近（Basalt `IQ2_XS` 79.9 GB、Strata `IQ3_S` 約 83.6 GB、Basalt `IQ3_XXS` 87.6 GB），但量化配方不同：Strata 的是 `GSQ-RCO`，Basalt 的是 Unsloth 的動態量化（`UD-`）。名稱裡的位元數不能直接當成品質的差距。

## 1. 測試方法

### 任務從哪裡來

與 12-05、12-07 是同一批任務、同一套做法：每個任務取自專案真實的 git 歷史，以某個真實 commit 的上一版當起點（移除 `docs/`），把該 commit 的測試放進專案，任務描述用英文寫給地端模型並註明「測試已在某檔案，讓它通過，不要改測試」，驗證指令就是那些測試（Web 專案另加 `tsc --noEmit`）。事前已驗證：標準答案通過、起點狀態失敗。

### 怎麼跑

- `delegate_task`，`reasoning: low`，`max_tool_calls` 依任務大小設 `30` 或 `40`，`thinking_budget` 使用預設值（`4096`；Strata 以 `thinking_budget` 送出，Basalt 以 `reasoning_budget_tokens` 送出）。
- 每個任務每個模型跑 `2` 次，每次用全新的專案副本，依序執行（不並行）。三組各 `12` 次，共 `36` 次。
- 結果以 llm-bridge 的報告為準，並由腳本**獨立再跑一次驗證指令**，同時檢查測試檔有沒有被改動。兩者在 `36` 次裡都一致，沒有測試檔被改動。
- **換模型的方式**：Strata 上由使用者在桌面程式手動換載（先載 qwen4 跑完 12 次，再載 flash-next 跑 12 次），llm-bridge 的設定 `server = "strata"`、`model` 填引擎上的名稱；Basalt 上用 `delegate_task` 的 `model` 參數帶 `flash-next-xxs`，測前用 `POST /v1/load` 先載入（載入 `39` 秒，不計入任何任務的耗時）。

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

### 2.3 並排（每格 6 次）

下表標「12-05」「12-07」的欄位，數字取自該份報告，不是這份新測的。

| | qwen4：Strata 舊版（12-05） | qwen4：Strata 新版 | qwen4：Basalt（12-07） | flash-next：Strata 舊版（12-05） | flash-next：Strata 新版 | flash-next：Basalt `IQ2_XS`（12-07） | flash-next：Basalt `IQ3_XXS` |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 量化 | `UD-Q4_K_XL` | `UD-Q4_K_XL` | `NVFP4` | `GSQ-RCO-IQ3_S` | `GSQ-RCO-IQ3_S` | `UD-IQ2_XS` | `UD-IQ3_XXS` |
| llm-bridge 版本 | 舊 | 新 | 新 | 舊 | 新 | 新 | 新 |
| Rust 通過 | 3/6 | **6/6** | **6/6** | 6/6 | **6/6** | 5/6 | 5/6 |
| Rust 第一次 verify 就過 | 1/6 | 6/6 | 5/6 | 5/6 | 6/6 | 5/6 | 5/6 |
| Rust 平均耗時 | 110s | 78s | 64s | 369s | 267s | 497s | 451s |
| Rust 平均 calls | 23 | 17.0 | 18.5 | 25 | 23.2 | 31.3 | 25.8 |
| Rust 平均輸出 tokens | 10.0k | 6.9k | 6.7k | 19.0k | 14.3k | 34.3k | 30.3k |
| Y 通過 | 6/6 | 6/6 | 6/6 | 6/6 | 6/6 | 6/6 | 6/6 |
| Y 平均耗時 | 27s | 29s | 21s | 94s | 80s | 107s | 102s |
| Y 平均輸出 tokens | 2.4k | 2.2k | 2.4k | 4.1k | 3.5k | 6.8k | 5.6k |

## 3. 觀察

- **llm-bridge 新版本身就有明顯效果。** 同一個引擎、同一個模型檔，只換 llm-bridge 版本：qwen4 的 Rust 通過從 `3/6` 變 `6/6`，第一次 verify 就過從 `1/6` 變 `6/6`；12-05 在任務 B 失手的兩次，這次都過了。flash-next 本來就通過，但輸出從 `19.0k` 降到 `14.3k`，耗時從 `369s` 降到 `267s`。這個版本差包含 `run_check`、`delete_file`／`move_file`、`dep:` 路徑與其他改動，這裡分不出是哪一個；新版的 qwen4 在 Strata 與 Basalt 的 `24` 次都用了 `run_check`，從未用到 `dep:` 路徑。
- **qwen4 換引擎、換量化後，表現相近。** `UD-Q4_K_XL`（Strata）對 `NVFP4`（Basalt）：Rust 平均 `78s` 對 `64s`，輸出 `6.9k` 對 `6.7k`，通過都是 `6/6`。所以 12-07 裡 qwen4 全過，要歸因於 llm-bridge 新版，不是 Basalt 或 NVFP4。
- **Flash-Next 在 Basalt 上，`IQ2_XS` 與 `IQ3_XXS` 差不多，兩者都比 Strata 的 `IQ3_S` 囉嗦。** `IQ2_XS` 對 `IQ3_XXS`：Rust 平均輸出 `34.3k` 對 `30.3k`，耗時 `497s` 對 `451s`，通過都是 `5/6`；Y 平均輸出 `6.8k` 對 `5.6k`。Strata `IQ3_S`（新版）是 Rust 輸出 `14.3k`、耗時 `267s`。也就是說，在 Basalt 的 `UD-` 系列內把檔案從 79.9 GB 加到 87.6 GB，只讓差距縮小一點點，沒有接近 Strata 的數字。
- **所以 12-07 裡 flash-next 的退步，不能用「`IQ2_XS` 位元太低」解釋。** 剩下的候選原因有兩個，這份資料分不開：量化配方（`UD-` 對 `GSQ-RCO`），或 Basalt 對這個模型的處理（取樣預設、MTP 預測解碼等；兩者的差異這份沒有逐項比對）。
- **Basalt 上的生成速度沒有比較慢。** 以平均輸出 tokens 除以平均耗時粗估（含工具執行時間），Rust 任務 Strata `IQ3_S` 約 `53` tok/s、Basalt `IQ3_XXS` 約 `67` tok/s、Basalt `IQ2_XS` 約 `69` tok/s。慢是因為寫得多：Rust 輸出約為 `2.1` 倍（`30.3k` 對 `14.3k`）。
- **Flash-Next 在任務 A 花很多 tool calls 在 `dep:` 路徑（讀依賴套件原始碼）上，Basalt 上更多。** 從每個任務的工具呼叫紀錄統計，`dep:` 只被 flash-next 用過，而且只出現在 A（依賴 `toml_edit`）：Strata 新版 `6`、`11` 個（該次共 `21`、`28` 個 calls），Basalt `IQ2_XS` 為 `18`、`14` 個（共 `31`、`30`），Basalt `IQ3_XXS` 為 `15`、`16` 個（共 `30`、`31`）。qwen4 在新版 llm-bridge 下的 `24` 次（Strata、Basalt 各 `12` 次）一次都沒用到。
- **Basalt 上的 flash-next 在任務 A 全部撞到 tool-call 上限。** `IQ2_XS` 與 `IQ3_XXS` 各 `2` 次，共 `4/4` 次 A 在上限時還沒呼叫 `finish`（`2` 次仍通過、`2` 次失敗）；Strata `IQ3_S` 的 A 兩次都在 `28` 個 calls 以內自己收尾。這 `4` 次也都沒有用 `run_check`，Strata 的兩次分別用了 `2`、`3` 次；qwen4 在 Basalt 的 A 有用 `run_check`（`1`、`3` 次）。上限被讀依賴原始碼吃掉近一半，是這個差別的一個可能原因，但這是 `4` 對 `2` 次的觀察，不是結論。
- **Flash-Next 在 Basalt 上唯一的兩次失敗，錯誤類型不同。** `IQ2_XS` 的 A 第 2 次是 `toml_edit` 的 API 用錯；`IQ3_XXS` 的 A 第 1 次是漏改既有函式的可見性。兩次都是用完 tool calls 後才驗證，過程中沒有跑 `run_check`。
- **簡單明確的任務所有組合都過。** 專案 Y 的 `6` 組（每組 `6` 次）全部 `6/6`；差別只在耗時與輸出量。

## 4. 限制

- **樣本小**：每格只有 `2` 次，每組 `6`–`12` 次。通過率的差別（`5/6` 對 `6/6`）只差一次，不能當證據；耗時與輸出量的差別因為在三個 Rust 任務上方向一致，才比較可信，但仍不是統計結論。
- **引擎與量化仍混在一起。** Strata 的 flash-next 是 `GSQ-RCO-IQ3_S`，Basalt 的是 Unsloth 動態量化；沒有任何一組是「同一個量化檔放在兩個引擎上」，所以仍無法說差異來自量化配方還是引擎。要分開，需要把 Strata 的 `IQ3_S` 轉成 `.basalt`（轉換器不在 release 壓縮檔內，且這個 GGUF 不是 Unsloth 的檔，能否轉換未驗證），或在 Strata 上載入 `UD-IQ2_XS`／`UD-IQ3_XXS` 的 GGUF。
- **其他未比對的差異。** 引擎的取樣預設（Basalt 從模型檔讀到 `temperature 1.0`、`top_p 0.95`、`top_k 20`）、KV 快取型別（Basalt 用 `int8`）、MTP 預測解碼（Basalt 開啟，`spec=8`）在兩個引擎上不一定一致，這份沒有逐項核對。
- **llm-bridge 版本差無法細分。** 新舊版之間有多個改動，這份只能說「新版比舊版好」，不能說是哪個改動。
- **並排表混用了不同日期的資料。** 標 12-05、12-07 的欄位取自原報告，執行時間與環境（Strata 當時的設定、Basalt 的載入狀態）不是同一次；只有「Strata 新版」與「Basalt `IQ3_XXS`」是這份新測，且 Basalt `IQ3_XXS` 與 12-07 的 `IQ2_XS` 是同一個 llm-bridge 版本、同一組設定。
- **任務描述寫得很具體**：描述幾乎把介面、行為甚至文案都列出來，測試也在專案裡。含糊的描述、沒有測試的任務，結果可能不同。
- **沒有雲端 agent**：量不到雲端的規劃、審查、等待輪詢的消耗，也量不到「地端失敗後雲端接手」的成本，所以不能換算淨省多少雲端額度。
- **技術棧有限**：只有 Rust 與 TypeScript。
- **模型換載**：Strata 為手動換載，換載時間不計入任何任務；Basalt `IQ3_XXS` 為測前預載。
- **Basalt 沒有回報 reasoning tokens**：無法拆出 Basalt 上的思考量，只能比輸出總量。
