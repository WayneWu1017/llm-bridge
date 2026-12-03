# 測試機台規格對照表（Hardware Profiles）

本表登記參與 `llm-bridge` 雲地協作實測的各台機器規格，並與 Heptabase `llm-bridge` 白板上的機台 Section 與 `機台規格對照表` 卡片維持同步。若為跨機推論，於單次實測報告標註 `開發機 → 推論機`。

| 機台代號 | 作業系統 | CPU | 記憶體 | GPU | 推論引擎與預設模型 |
| --- | --- | --- | --- | --- | --- |
| `win-5060ti` | Windows 11（Build 26200, 25H2） | AMD Ryzen 7 9700X 8-Core Processor | 93.6 GB | NVIDIA GeForce RTX 5060 Ti（16,311 MiB / 16 GB VRAM） | Strata（`http://127.0.0.1:47831/v1`）/ `Qwen3.8-Flash-Next IQ3_S`（`iq3_s`，`n_ctx: 262144`） |
