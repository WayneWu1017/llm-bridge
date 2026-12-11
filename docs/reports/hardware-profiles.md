# 推論機台規格對照表（Hardware Profiles）

一次測試由三件事決定：**推論機**（硬體）、**推論引擎**（軟體與版本）、**模型設定**（模型、量化與引擎設定）。三者分開登記，報告用代號引用。開發機僅影響專案本身的 `verify` 編譯時間，不固定列入機台對照。

本頁與 Heptabase `llm-bridge` 白板上的 `機台規格對照表` 卡片維持同步。

## 推論機

只放硬體。

| 推論機代號 | 作業系統 | CPU | 記憶體 | GPU |
| --- | --- | --- | --- | --- |
| `win-5060ti` | Windows 11 | AMD Ryzen 7 9700X 8-Core | 93.6 GB | NVIDIA GeForce RTX 5060 Ti 16 GB |
| `win-5090` | Windows 11 | Intel Core Ultra 9 285K | 63.3 GB | NVIDIA GeForce RTX 5090 32 GB |

## 推論引擎

| 引擎代號 | 引擎與版本 | 依請求換模型 | 備註 |
| --- | --- | --- | --- |
| `strata` | Strata 桌面版 | 否（未載入的模型回 404；要在 Strata 介面手動換） | 版本待補 |
| `basalt-0.7.1` | Basalt v0.7.1（Strata 的分支，Blackwell 專用引擎） | 是（依請求的 `model` 欄位；2026-12-07 已用 llm-bridge 實測） | Windows 上無法把模型停放在 RAM，每次換模型都重新載入：qwen4 → flash-next 約 35 秒，反向約 27 秒 |
| `basalt-0.7.1-effortend` | Basalt v0.7.1 加一個本機 patch：`serve/service.py` 讓 `effort_end`（非預設的思考等級改成放在 prompt 最後的 system 輪，與 Strata 的 `effort_position: end` 相同）由環境變數 `BASALT_EFFORT_END=1` 開啟 | 是（同 `basalt-0.7.1`） | **必須以 `BASALT_EFFORT_END=1` 啟動才有效；沒帶就等於 `basalt-0.7.1`，而 llm-bridge 與報告都看不出差別。** 發行檔沒有這個設定，透過本機 patch 套用；已向上游提 [issue #1881](https://github.com/jesdga95/basalt/issues/1881)。原因與驗證見 [2026-12-08 報告](model-comparison/2026-12-08-isolating-version-engine-quant.md) §2.6、§2.7 |
| `basalt-0.7.2-effortend` | Basalt v0.7.2 加同一個 `effort_end` 本機 patch（`BASALT_EFFORT_END=1`） | 是（同 `basalt-0.7.1`） | 2026-12-09 至 2026-12-10 現場實測使用；需自行套用本機 patch 並以 `BASALT_EFFORT_END=1` 啟動 |

## 模型設定

| 模型代號 | 引擎 | 模型與量化 | 引擎上的名稱 | 引擎設定 | 參數量 |
| --- | --- | --- | --- | --- | --- |
| `flash-next-iq3s` | `strata` | `Qwen3.8-Flash-Next IQ3_S` | `iq3_s` | `n_ctx: 262144` | 約 125B |
| `qwen4-q4kxl` | `strata` | `Qwen4-35B-A3B UD-Q4_K_XL` | `qwen4-35b-a3b-ud-q4_k_xl` | `n_ctx: 262144` | 35B（A3B，每個 token 啟用約 3B） |
| `qwen4-gsq-iq3s` | `strata` | `Qwen4-35B-A3B GSQ-RCO-IQ3_S` | `qwen4-35b-a3b-gsq-rco-iq3_s` | `n_ctx: 262144` | 35B（A3B） |
| `qwen4-nvfp4` | `basalt-0.7.1` | `Qwen4-35B-A3B NVFP4`（`Qwen4-35B-A3B-NVFP4.basalt`） | `qwen4` | KV `int8`，`max-context: 262144` | 35B（A3B） |
| `flash-next-iq2xs` | `basalt-0.7.1` | `Qwen3.8-Flash-Next IQ2_XS`（`Qwen3.8-FN-UD-IQ2_XS.basalt`，79.9 GB） | `flash-next` | KV `int8`，`max-context: 262144` | 約 125B（同 `flash-next-iq3s` 的基底模型） |
| `flash-next-iq3xxs` | `basalt-0.7.1` | `Qwen3.8-Flash-Next UD-IQ3_XXS`（`Qwen3.8-FN-UD-IQ3_XXS.basalt`，87.6 GB） | `flash-next-xxs` | KV `int8`，`max-context: 262144` | 約 125B（同 `flash-next-iq3s` 的基底模型） |
| `flash-next-gsq` | `basalt-0.7.1` | `Qwen3.8-Flash-Next GSQ-RCO IQ3_S`（`Qwen3.8-FN-GSQ-RCO-IQ3_S.basalt`，87.6 GB，由 Strata 用的 GGUF 轉出，權重與 `flash-next-iq3s` 相同） | `flash-next-gsq` | KV `int8`，`max-context: 262144` | 約 125B（同 `flash-next-iq3s` 的基底模型） |
| `flash-next-gsq-effortend` | `basalt-0.7.1-effortend` | 同 `flash-next-gsq`（`Qwen3.8-FN-GSQ-RCO-IQ3_S.basalt`） | `flash-next-gsq` | KV `int8`，`max-context: 262144`，`tail-role-token: 8678`（`system` 的 token id，只幫忙保住 prompt cache 的檢查點） | 約 125B（同 `flash-next-gsq`） |

> 備註：`Qwen4-35B-A3B-NVFP4.basalt` 作者曾於 2026-12-07 22:08 UTC 以同名檔案重傳更新 MTP 權重；受影響批次會在個別報告標註新舊權重版本。

## 舊報告怎麼讀

2026-12-07 之前的報告只寫了推論機與模型設定，沒有獨立的引擎欄位，這些報告一律用 Strata 跑，各報告標頭的 `引擎` 與 `模型` 已依當時所寫的內容補上代號。
