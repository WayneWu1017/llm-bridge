# 推論機台規格對照表（Hardware Profiles）

本表僅登記負責跑地端推論引擎（Strata 等）的**推論機**硬體規格，並與 Heptabase `llm-bridge` 白板上的機台 Section 與 `機台規格對照表` 卡片維持同步（開發機僅影響專案本身的 `verify` 編譯時間，不固定列入機台對照）。

| 推論機代號 | 作業系統 | CPU | 記憶體 | GPU | 推論引擎與預設模型 |
| --- | --- | --- | --- | --- | --- |
| `win-5060ti` | Windows 11（Build 26200, 25H2） | AMD Ryzen 7 9700X 8-Core Processor | 93.6 GB | NVIDIA GeForce RTX 5060 Ti（16,311 MiB / 16 GB VRAM） | Strata（`http://127.0.0.1:47831/v1`）/ `Qwen3.8-Flash-Next IQ3_S`（`iq3_s`，`n_ctx: 262144`） |
