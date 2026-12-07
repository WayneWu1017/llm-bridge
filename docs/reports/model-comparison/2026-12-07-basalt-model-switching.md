# 模型比較｜Basalt 上的兩個模型，用 `delegate_task` 的 `model` 逐任務切換（受控測試）

> 返回 [模型比較總覽](README.md) ｜ [報告總覽](../README.md) ｜ [機台規格對照表](../hardware-profiles.md)

這份報告不是現場協作實測（那類見 [現場實測報告](../field/README.md)），而是受控的 A/B 比較：同一批任務、同一套設定，只換地端模型。兩者的資料不能直接合併計算，所以這份不併入現場實測總覽的累計數字。

這是第一份用 llm-bridge 的 `delegate_task` `model` 參數換模型的比較：兩個模型都在同一個 Basalt 上，不用在引擎介面手動換載入。

- **測試日期**：`2026-12-07`
- **llm-bridge 版本**：`0.3.0`（含 Basalt 與依任務換模型的 `feat/basalt-model-switching` 分支，release 建置）
- **推論機**：`win-5060ti`（單 GPU，一次處理一個請求）
- **引擎**：`basalt-0.7.1`（兩個模型都在上面跑）
- **雲端環境**：無。委派由腳本直接透過 MCP（stdio）呼叫 `delegate_task`，沒有雲端 agent 參與，所以這裡量不到雲端消耗，只量地端表現。
- **比較的兩個模型**：

| 簡稱 | 模型代號 | 引擎上的名稱 | 名稱 | 參數量 |
| --- | --- | --- | --- | --- |
| qwen4 | `qwen4-nvfp4` | `qwen4` | `Qwen4-35B-A3B NVFP4` | 35B（A3B，每個 token 啟用約 3B） |
| flash-next | `flash-next-iq2xs` | `flash-next` | `Qwen3.8-Flash-Next IQ2_XS`（79.9 GB） | 約 125B |

兩者的模型大小與量化都不同（約 125B 的模型配 `IQ2_XS`，對上 35B（A3B）的模型配 `NVFP4`），所以結果混合了兩個因素，無法分開歸因。`IQ2_XS` 這個名稱聽起來位元數很低，但 Unsloth 的動態量化（`UD-`）會把部分層留在較高位元：這個 pack 是 79.9 GB，和 12-05 報告在 Strata 上用的 `IQ3_S`（`Qwen3.8-Flash-Next-GSQ-RCO-IQ3_S`，兩個分片合計約 83.6 GB）只差約 4%。所以不能只看名稱，就說這次的 flash-next 是「位元數低很多」的版本；兩個檔的量化配方也不同（`UD-` 對 `GSQ-RCO`），位元分配的差異沒有量過。

## 1. 測試方法

### 任務從哪裡來

與 [2026-12-05 的比較](2026-12-05-model-comparison-real-tasks.md)是同一批任務、同一套做法：每個任務取自專案真實的 git 歷史，以某個真實 commit 的上一版當起點（移除 `docs/`），把該 commit 的測試放進專案，任務描述用英文寫給地端模型並註明「測試已在某檔案，讓它通過，不要改測試」，驗證指令就是那些測試（Web 專案另加 `tsc --noEmit`）。事前已驗證：標準答案通過、起點狀態失敗。

### 怎麼跑

- `delegate_task`，`reasoning: low`，`max_tool_calls` 依任務大小設 `30` 或 `40`，`thinking_budget` 使用預設值（`4096`；Basalt 以 `reasoning_budget_tokens` 收到）。
- 每個任務每個模型跑 `2` 次，每次用全新的專案副本，依序執行（不並行），共 `24` 次。
- 結果以 llm-bridge 的報告為準，並由腳本**獨立再跑一次驗證指令**，同時檢查測試檔有沒有被改動。兩者在 24 次裡都一致，沒有測試檔被改動。
- **換模型的方式**：整批只啟動一個 llm-bridge 設定（`server = "basalt"`，預設模型 `qwen4`），每個任務都在 `delegate_task` 帶 `model`。先跑完 qwen4 的全部 12 次，再跑 flash-next 的 12 次，所以整批只換載一次（qwen4 → flash-next）；換載的時間（約 35 秒）算在 flash-next 第一個任務（A 第 1 次）的耗時裡。全部跑完後另外再丟一個 qwen4 任務確認能切回去（成功，59 秒；不列入下面的表）。每個任務的報告都標明了實際用的模型（`local model: <模型> (basalt)`）。

### 兩批專案

| 專案 | 技術棧 | 公開性 | 任務數 |
| --- | --- | --- | --- |
| llm-bridge 本身 | Rust | 公開 | 3 |
| 專案 Y | Next.js / React / TypeScript Web 前端 | 私有（已去識別化，不列出名稱、檔名、commit、文案） | 3 |

## 2. 任務

### llm-bridge（Rust）

| 任務 | 取自 | 內容 | 難度重點 |
| --- | --- | --- | --- |
| A | `cdaa651` | 新增 `[llm]` 設定編輯模組（約 76 行，另改 2 個檔案） | 單一模組，規格明確 |
| B | `2fa1de6` | 新增 `.git/info/exclude` 區塊處理模組（約 180 行，13 個測試） | 邊界條件多：還原成原本的位元組、成對與不成對的標記、CRLF、無結尾換行 |
| C | `a498ef2` | 修正 `config` 指令的多個行為（驗證旗標值、401/403 的提示） | 跨 2 個檔案，要看懂既有程式 |

### 專案 Y（Next.js / React / TypeScript）

| 任務 | 內容 | 難度重點 |
| --- | --- | --- |
| Y1 | 新增純邏輯查詢模組，加一個 API route（3 個新檔） | 規格明確，有測試 |
| Y2 | 新增一個 React 元件（1 個新檔） | 文案與狀態都已寫在描述裡 |
| Y3 | 修正 BFF 的兩個問題：回應資料正規化、環境變數驗證與錯誤處理（修改 2 個檔案） | 跨檔案，要符合多個測試 |

## 3. 結果

### 3.1 llm-bridge（Rust）

| 任務 | 次 | qwen4 結果 | qwen4 耗時 | qwen4 calls | flash-next 結果 | flash-next 耗時 | flash-next calls |
| --- | --- | --- | --- | --- | --- | --- | --- |
| A | 1 | `success` | 25s | 9 | `success`¹ | 432s | 31 |
| A | 2 | `success` | 34s | 13 | `gave_up` | 377s | 30 |
| B | 1 | `success` | 165s | 39 | `success` | 507s | 21 |
| B | 2 | `success` | 71s | 16 | `success` | 662s | 30 |
| C | 1 | `success` | 38s | 16 | `success`¹ | 621s | 40 |
| C | 2 | `success` | 50s | 18 | `success` | 384s | 36 |
| **合計** | | **6/6** | 平均 64s | 平均 18.5 | **5/6** | 平均 497s | 平均 31.3 |

¹ 模型把 tool calls 用完都沒有自己呼叫 `finish`；llm-bridge 在上限之後仍跑了一次 verify，通過所以記為 `success`（報告註明「模型沒有自己呼叫 finish」）。flash-next 的 A 第 1 次與 C 第 1 次屬於這種。

| 地端用量（6 次） | qwen4 | flash-next |
| --- | --- | --- |
| 輸出 tokens（平均） | 6.7k | 34.3k |
| 第一次 verify 就過 | 5/6 | 5/6 |
| 最終通過 | 6/6 | 5/6 |
| Prompt cache 命中率 | 78%–96% | 90%–95% |

Basalt 的回應沒有 reasoning tokens 的分項，所以這份報告沒有「其中 reasoning」這一列（輸出 tokens 已包含思考）。

### 3.2 專案 Y（Next.js / React / TypeScript）

| 任務 | 次 | qwen4 結果 | qwen4 耗時 | qwen4 calls | flash-next 結果 | flash-next 耗時 | flash-next calls |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Y1 | 1 | `success` | 18s | 11 | `success` | 65s | 28 |
| Y1 | 2 | `success` | 16s | 13 | `success` | 51s | 19 |
| Y2 | 1 | `success` | 17s | 7 | `success` | 66s | 17 |
| Y2 | 2 | `success` | 18s | 8 | `success` | 67s | 15 |
| Y3 | 1 | `success` | 33s | 18 | `success` | 211s | 36 |
| Y3 | 2 | `success` | 25s | 17 | `success` | 182s | 38 |
| **合計** | | **6/6** | 平均 21s | 平均 12.3 | **6/6** | 平均 107s | 平均 25.5 |

| 地端用量（6 次） | qwen4 | flash-next |
| --- | --- | --- |
| 輸出 tokens（平均） | 2.4k | 6.8k |
| 第一次 verify 就過 | 6/6 | 6/6 |
| 最終通過 | 6/6 | 6/6 |
| Prompt cache 命中率 | 75%–91% | 85%–95% |

### 3.3 合計

| | qwen4 | flash-next |
| --- | --- | --- |
| 通過 | **12/12** | **11/12** |
| llm-bridge（Rust）平均耗時 | 64s | 497s（qwen4 的 7.8 倍；含一次 35 秒的換載） |
| 專案 Y（TS）平均耗時 | 21s | 107s（qwen4 的 5.1 倍） |

## 4. 觀察

- **依任務換模型可以用。** 同一個 llm-bridge 行程、同一份設定，`delegate_task` 帶 `model: "flash-next"` 時 Basalt 主控台出現 `swap: qwen4 -> flash-next`，報告的 `local model:` 行顯示 `flash-next (basalt)`；之後帶 `qwen4` 又切了回來。換載期間 Basalt 先送 HTTP 標頭與每 10 秒一次的 keep-alive，llm-bridge 沒有逾時。
- **簡單明確的任務，兩個模型都通過，qwen4 快很多。** 專案 Y 的三個任務兩個模型都 `6/6` 且第一次 verify 就過；qwen4 平均 `21s`，flash-next 平均 `107s`，tool calls 與輸出 tokens 也是 qwen4 較少（`12.3` 對 `25.5` 次、`2.4k` 對 `6.8k`）。
- **Rust 任務 qwen4 全過，flash-next 有一次失敗。** flash-next 的 A 第 2 次在 `30/30` 個 tool calls 用完時 verify 仍失敗，編譯錯誤是對 `toml_edit` 的 API 用法錯誤（呼叫不存在的 `decor_mut`、型別 `Item` 與 `Value` 搞混）。
- **flash-next 有兩次是靠上限後的那次 verify 才過。** A 第 1 次（`31/30` calls）與 C 第 1 次（`40/40` calls）模型都沒有自己收尾，見表格註腳 ¹。
- **flash-next 的輸出量大很多。** Rust 任務平均輸出 `34.3k` tokens，qwen4 為 `6.7k`；耗時差距（`7.8` 倍）主要來自這點，兩者的 cache 命中率都在高檔。
- **qwen4 在邊界條件最多的任務 B 上這次沒有失手。** 兩次都過：第 1 次用了 `39` 個 tool calls、`20.6k` 輸出 tokens，第 2 次 verify 才過；第 2 次只用 `16` 個 tool calls、`7.7k` 輸出 tokens，第 1 次 verify 就過。

## 5. 限制

- **樣本小**：每格只有 `2` 次，總共 `6` 個任務、`24` 次。`12/12` 對 `11/12` 是方向，不是統計結論；flash-next 唯一一次失敗也可能只是這次的隨機結果。
- **模型與量化都不同**：`qwen4-nvfp4` 是 35B（A3B）配 `NVFP4`，`flash-next-iq2xs` 是約 125B 配 `IQ2_XS`（Unsloth 動態量化，檔案 79.9 GB），差異無法分開歸因。不能由這份結果推論「Flash-Next 比 Qwen4 差」；它只說明在這台機器、這個引擎上，這兩個模型檔的表現。
- **與 2026-12-05 的報告不能直接比**：那份在 `strata` 上用 `iq3_s`（`Qwen3.8-Flash-Next IQ3_S`）與 `qwen4-35b-a3b-ud-q4_k_xl`；這份是不同引擎、不同量化，兩份的數字不要放在一起算差異。
- **這份也無法說明差異來自引擎、量化還是工具。** 兩份報告之間，llm-bridge 本身也多了 `run_check`、`delete_file`／`move_file` 與 `dep:` 唯讀路徑這幾個工具（都是 12-05 之後才加的）。這份裡 qwen4 的 12 次都用了 `run_check`，flash-next 只有 A 的兩次完全沒用（正好是這批最差的兩次，一次失敗、一次靠上限後的 verify 才過），這是相關，不是因果；沒看到任何一次用到 `dep:` 路徑。這幾個因素在 [§6](#6-補測新版-llm-bridge-在-strata-上重跑) 用新版 llm-bridge 在 Strata 上重跑後已經分開了一部分。
- **任務描述寫得很具體**：描述幾乎把介面、行為甚至文案都列出來，測試也在專案裡。含糊的描述、沒有測試的任務，結果可能不同。
- **沒有雲端 agent**：量不到雲端的規劃、審查、等待輪詢的消耗，也量不到「地端失敗後雲端接手」的成本，所以不能換算淨省多少雲端額度。
- **技術棧有限**：只有 Rust 與 TypeScript。
- **換載時間混在耗時裡**：flash-next 的 A 第 1 次耗時包含一次約 35 秒的換載；其他任務沒有換載。先跑完一個模型再換，這是刻意的，避免來回換載。實際上雲端 agent 若交錯委派兩個模型的任務，每次換載都會多等 `27`–`35` 秒。
- **Basalt 沒有回報 reasoning tokens**：無法拆出思考量，輸出 tokens 是總量。

## 6. 補測：新版 llm-bridge 在 Strata 上重跑

上面的結果有三個因素同時變動（引擎、量化、llm-bridge 版本），所以在 Strata 上用 12-05 當時的**同一批模型檔**、**同一批任務**、**同樣的設定**（`server = "strata"`，`reasoning: low`，`thinking_budget` 預設，每格 `2` 次，依序執行），只把 llm-bridge 換成這個分支的新版（release 建置），再跑一次 `24` 次。

- **測試日期**：`2026-12-07`～`2026-12-08`
- **引擎**：`strata`；先載 qwen4 跑完 12 次，再由使用者手動換載 flash-next 跑 12 次（Strata 不能依任務換模型）
- **模型**：`qwen4-35b-a3b-ud-q4_k_xl`（`UD-Q4_K_XL`）、`iq3_s`（`Qwen3.8-Flash-Next-GSQ-RCO-IQ3_S`），都與 [2026-12-05 的報告](2026-12-05-model-comparison-real-tasks.md)相同
- 結果同樣由腳本獨立再跑一次驗證指令並檢查測試檔，24 次都一致，沒有測試檔被改動。

### 6.1 Strata + 新版 llm-bridge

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

兩個模型 12 次都第一次 verify 就過。每次都用了 `run_check`（`1`–`5` 次）。

### 6.2 三組條件並排（每格 6 次）

| | qwen4：Strata 舊版（12-05） | qwen4：Strata 新版 | qwen4：Basalt 新版 | flash-next：Strata 舊版（12-05） | flash-next：Strata 新版 | flash-next：Basalt 新版 |
| --- | --- | --- | --- | --- | --- | --- |
| 量化 | `UD-Q4_K_XL` | `UD-Q4_K_XL` | `NVFP4` | `GSQ-RCO-IQ3_S` | `GSQ-RCO-IQ3_S` | `UD-IQ2_XS` |
| Rust 通過 | 3/6 | **6/6** | **6/6** | 6/6 | **6/6** | 5/6 |
| Rust 第一次 verify 就過 | 1/6 | 6/6 | 5/6 | 5/6 | 6/6 | 5/6 |
| Rust 平均耗時 | 110s | 78s | 64s | 369s | 267s | 497s |
| Rust 平均 calls | 23 | 17.0 | 18.5 | 25 | 23.2 | 31.3 |
| Rust 平均輸出 tokens | 10.0k | 6.9k | 6.7k | 19.0k | 14.3k | 34.3k |
| Y 通過 | 6/6 | 6/6 | 6/6 | 6/6 | 6/6 | 6/6 |
| Y 平均耗時 | 27s | 29s | 21s | 94s | 80s | 107s |
| Y 平均輸出 tokens | 2.4k | 2.2k | 2.4k | 4.1k | 3.5k | 6.8k |

### 6.3 從這份補測看得到的

- **llm-bridge 新版本身就有明顯效果。** 同一個引擎、同一個模型檔，只換 llm-bridge 版本：qwen4 的 Rust 通過從 `3/6` 變成 `6/6`，第一次 verify 就過從 `1/6` 變成 `6/6`；12-05 在任務 B 失手的兩次，這次都過了。flash-next 本來就通過，但輸出從 `19.0k` 降到 `14.3k`，耗時從 `369s` 降到 `267s`。這個版本差包含 `run_check`、`delete_file`／`move_file`、`dep:` 路徑與其他改動，這裡分不出是哪一個，但 qwen4 這 12 次全部用了 `run_check`。
- **qwen4 換引擎、換量化後，表現相近。** `Q4_K_XL`（Strata）對 `NVFP4`（Basalt）：Rust 平均 `78s` 對 `64s`，輸出 `6.9k` 對 `6.7k`，通過都是 `6/6`。所以 Basalt 本身不會讓模型變差，qwen4 在 Basalt 上全過，要歸因於 llm-bridge 新版，不是引擎。
- **flash-next 在 Basalt 上的退步，是這個模型加這個 pack 才有的。** 同一份新版 llm-bridge，`GSQ-RCO-IQ3_S`（Strata）對 `UD-IQ2_XS`（Basalt）：Rust 輸出 `14.3k` 對 `34.3k`（約 2.4 倍），耗時 `267s` 對 `497s`，calls `23.2` 對 `31.3`，Y 的輸出也是 `3.5k` 對 `6.8k`。三個 Rust 任務都是 Basalt 較慢（A `132`／`284s` 對 `432`／`377s`，B `293`／`450s` 對 `507`／`662s`，C `233`／`210s` 對 `621`／`384s`）。通過 `6/6` 對 `5/6` 只差一次，不能算數。
- **這分不開「pack／量化」與「這個引擎對這個模型的處理」。** flash-next 在 Basalt 上變差、qwen4 沒有，代表原因跟 flash-next 這個模型有關：可能是 `UD-IQ2_XS` 的量化配方，也可能是 Basalt 對這個模型的某個執行細節（例如 MTP 預測）。要區分，要在同一個引擎上換量化（例如 Basalt 上的 `UD-IQ3_XXS`，87.6 GB，這台機器的 RAM 可能載不起來），或把 Strata 的 IQ3_S 轉成 `.basalt`，這份補測沒做。
- **「Strata 對大模型調得比較好」這個說法既不能證實也不能排除。** qwen4（35B，A3B）在兩個引擎上表現相近；較大的 flash-next 在 Strata 上較好，但這同時是量化不同。
- **樣本仍然小。** 每格 `2` 次、每組 `6` 次，通過率的差別（`5/6` 對 `6/6`）不能當證據，耗時與輸出量的差別因為在所有任務上方向一致，才比較可信。
