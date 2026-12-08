# 模型比較報告

> 返回 [實測報告](../README.md) ｜ [機台規格對照表](../hardware-profiles.md)

這裡的報告是受控的 A/B 比較：同一批任務、同一套設定，只換地端模型。委派由腳本直接呼叫，沒有雲端助理參與，所以只量地端模型的表現，量不到雲端額度的消耗。

測法與 [現場實測](../field/README.md) 不同，兩邊的數字不能直接相加或互相比較。

## 歷次比較

| 日期 | 比較的模型 | 專案（技術棧） | 通過率 | 摘要 |
| --- | --- | --- | --- | --- |
| 2026-12-05 | `Qwen3.8-Flash-Next IQ3_S`（125B）vs `Qwen4-35B-A3B UD-Q4_K_XL` | llm-bridge（Rust）、一個私有 Web 專案（Next.js / React / TypeScript，已去識別化） | 3.8：`12/12`；qwen4：`9/12` | 規格明確的任務 qwen4 一樣可靠，速度快約 `3.5` 倍；邊界條件多的邏輯題 qwen4 較容易失敗。詳見[報告](2026-12-05-model-comparison-real-tasks.md) |
| 2026-12-07 | `Qwen4-35B-A3B NVFP4` vs `Qwen3.8-Flash-Next IQ2_XS`（同一個 Basalt，用 `delegate_task` 的 `model` 逐任務切換） | llm-bridge（Rust）、一個私有 Web 專案（Next.js / React / TypeScript，已去識別化） | qwen4：`12/12`；flash-next：`11/12` | 兩個模型的簡單任務都過，qwen4 快約 `5`–`8` 倍；flash-next 輸出量大很多，Rust 任務有一次失敗。兩者大小與量化都不同，且引擎不同於上一份，數字不能與上一份相比。之後另有一份補測拆開版本、引擎與量化，見 2026-12-08 一列。詳見[報告](2026-12-07-basalt-model-switching.md) |
| 2026-12-08 | 同一份新版 llm-bridge：Strata 上的 `Qwen4-35B-A3B UD-Q4_K_XL`、`Qwen3.8-Flash-Next IQ3_S`，Basalt 上的 `Qwen3.8-Flash-Next UD-IQ3_XXS` 與 Strata 同一份權重轉成 `.basalt` 的 `GSQ-RCO IQ3_S`；並排前兩份報告的數字 | llm-bridge（Rust）、一個私有 Web 專案（Next.js / React / TypeScript，已去識別化） | Strata qwen4：`12/12`（12-05 舊版 `9/12`）；Strata flash-next：`12/12`；Basalt `IQ3_XXS`：`11/12`；Basalt `GSQ-RCO IQ3_S`：`10/12` | 目的是拆開 llm-bridge 版本、引擎與量化。新版 llm-bridge 本身就讓 qwen4 進步；flash-next 在 Basalt 上無論 `IQ2_XS`、`IQ3_XXS` 或 Strata 的同一份 `GSQ-RCO IQ3_S`，都比 Strata 輸出多約 `2` 倍，所以差別不在量化配方，而在引擎或其設定：每輪思考更長（不是輪數變多），且重播實驗指向 Strata 把思考等級那句話放在 prompt 最後、Basalt 放最前面（Basalt 沒有設定可改；只驗證了重播單一請求）。詳見[報告](2026-12-08-isolating-version-engine-quant.md) |
