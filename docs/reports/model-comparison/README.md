# 模型比較報告

> 返回 [實測報告](../README.md) ｜ [機台規格對照表](../hardware-profiles.md)

這裡的報告是受控的 A/B 比較：同一批任務、同一套設定，只換地端模型。委派由腳本直接呼叫，沒有雲端助理參與，所以只量地端模型的表現，量不到雲端額度的消耗。

測法與 [現場實測](../field/README.md) 不同，兩邊的數字不能直接相加或互相比較。

## 歷次比較

| 日期 | 比較的模型 | 專案（技術棧） | 通過率 | 摘要 |
| --- | --- | --- | --- | --- |
| 2026-12-05 | `Qwen3.8-Flash-Next IQ3_S`（125B）vs `Qwen4-35B-A3B UD-Q4_K_XL` | llm-bridge（Rust）、一個私有 Web 專案（Next.js / React / TypeScript，已去識別化） | 3.8：`12/12`；qwen4：`9/12` | 規格明確的任務 qwen4 一樣可靠，速度快約 `3.5` 倍；邊界條件多的邏輯題 qwen4 較容易失敗。詳見[報告](2026-12-05-model-comparison-real-tasks.md) |
| 2026-12-07 | `Qwen4-35B-A3B NVFP4` vs `Qwen3.8-Flash-Next IQ2_XS`（同一個 Basalt，用 `delegate_task` 的 `model` 逐任務切換） | llm-bridge（Rust）、一個私有 Web 專案（Next.js / React / TypeScript，已去識別化） | qwen4：`12/12`；flash-next：`11/12` | 兩個模型的簡單任務都過，qwen4 快約 `5`–`8` 倍；flash-next 輸出量大很多，Rust 任務有一次失敗。兩者大小與量化都不同，且引擎不同於上一份，數字不能與上一份相比。報告末段另用新版 llm-bridge 在 Strata 上重跑 12-05 的兩個模型（各 `12/12`），顯示 llm-bridge 新版本身就讓 qwen4 從 `9/12` 進步到 `12/12`。詳見[報告](2026-12-07-basalt-model-switching.md) |
