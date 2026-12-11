# llm-bridge 現場實測報告總覽

本文件彙整 `llm-bridge` 在各類技術棧實測的累積效益與已知限制（機台規格見 [hardware-profiles.md](../hardware-profiles.md)）。內容僅收錄客觀實測結果，專案資訊均已去識別化。

## 一眼看懂效益（At a Glance）

| 指標 | 累計實測結果 |
| --- | --- |
| 累計實測批次 | `9` 批（最新版本 `v0.4.0`；`strata` `7` 批、`basalt` `2` 批） |
| 任務總通過率 | 全體 `56/74`（`75.7%`）；分引擎：`strata` `38/48`（`79.2%`）、`basalt` `18/26`（`69.2%`） |
| 地端累計產出 | 約 `18,661+` 行程式碼與測試（吸收 `2,206+` 次地端 tool calls） |
| 粗估移轉 / 淨省 Output | 約 `279.9k` tokens 總移轉量（`strata` `198.5k` / `basalt` `81.4k`；基準：`15` tok/行，未扣除雲端開銷） |
| Prompt Cache 命中率 | `79%–100%`（有量測批次；排除 `1` 筆 `0%` 單輪連線冒煙測試） |

## 整體效益

- **高快取移轉逾 1.8 萬行**：9 批通過 +18,661 行、2,206+ 次呼叫，快取 79%–100%。
- **35B 模型明顯提速**：Basalt 搭 NVFP4 單任務 22s–3m15s，快於 125B 模型。
- **TDD 搭接續機制提升過關率**：先寫測試並延續既有脈絡，跨檔與除錯批次穩定通過。
- **行為測試與拆半寫法更可靠**：預附行為驗證並拆分複雜介面，減少前端只過 lint 的假象。

## 已知缺點

- **工具步數上限仍為主因**：多檔接線與多狀態介面易用盡額度，單輪批次呼叫亦會略超上限。
- **靜態 lint 不等於互動可用**：前端僅過靜態檢查常漏接線，須跑行為測試或開窗驗證。
- **未呼叫 finish 與漏編譯易誤判**：少數任務驗證過關但未收尾，或僅測單模組漏錯。
- **混合作業難單獨拆算淨省**：真實會話混雜規劃、審查與實機測試，無法直接扣除計算雲端淨省。

## 歷次實測報告

| 日期 | 版本 | 技術棧（報告連結） | 雲端 | 推論機 / 引擎 / 模型 | 通過率 | 一句話摘要 |
| --- | --- | --- | --- | --- | --- | --- |
| 2026-12-03 | `Old` | [Python / Flutter / Go 跨端應用](2026-12-03-old-python-flutter-go.md) | `Gemini 4 Hydrogen (High)` | `win-5060ti` / `strata` / `flash-next-iq3s` | `1/3` | 產出約 `1,200` 行（移轉約 `18.0k` tok），等待輪詢與接手抵銷淨省 |
| 2026-12-03 | `Old` | [Next.js / TypeScript 全端網頁](2026-12-03-old-nextjs-typescript.md) | `Gemini 4 Hydrogen (High)` | `win-5060ti` / `strata` / `flash-next-iq3s` | `3/7` | 產出 `1,300+` 行（移轉約 `19.5k` tok，純委派淨省約 `11.5k`），受撞限與接手影響 |
| 2026-12-02 | `v0.1.0` | [Rust / Tauri / Svelte 桌面應用](2026-12-02-v0.1.0-rust-tauri-svelte.md) | `—` | `win-5060ti` / `strata` / `flash-next-iq3s` | `4/7` | 有效產出 `+1,102` 行（移轉約 `16.5k` tok），快取 `79%–99%`，系統 API 驗證受阻 |
| 2026-12-03 | `v0.1.0` | [Rust / Tauri / Svelte 桌面應用](2026-12-03-v0.1.0-rust-tauri-svelte.md) | `Gemini 4 Hydrogen (High)` | `win-5060ti` / `strata` / `flash-next-iq3s` | `3/3` | 產出 `+767` 行（移轉約 `11.5k` tok），前端極快但 Rust 推理耗時近 20 分鐘 |
| 2026-12-04 | `v0.1.0` | [Rust / Tauri / Windows Service 桌面應用](2026-12-04-v0.1.0-rust-tauri-windows-service.md) | `Gemini 4 Hydrogen (High)` | `win-5060ti` / `strata` / `flash-next-iq3s` | `11/11` | 產出 `+1,910` 行（移轉約 `28.7k` tok），TDD 搭接續機制全過，快取 `80%–99%` |
| 2026-12-07 | `v0.2.0` | [Vue 3 / TypeScript / Vite 網頁應用（含 Playwright E2E）](2026-12-07-v0.2.0-vue-typescript.md) | `Codex / gpt-6.2-sol (High)` | `win-5090` / `strata` / `flash-next-iq3s` | `3/3` | 主交付 `8` 輪產出 `+1,880` 行（移轉約 `28.2k` tok），快取 `93%–100%`，雲端審查驗收開銷較高 |
| 2026-12-09 | `v0.3.0` | [Rust / Tauri / 原生前端桌面應用](2026-12-09-v0.3.0-rust-tauri-vanilla.md) | `Claude Code / Sonnet 5.5` | `win-5060ti` / `strata` / `qwen4-gsq-iq3s` | `13/14` | 改用 Strata 搭 35B 模型，通過 `+5,076` 行（移轉約 `76.1k` tok；純後端 `11/11` `+3,083`），`2` 項 UI 僅過 lint |
| 2026-12-09 | `v0.4.0` | [Rust / Tauri / Svelte 桌面應用](2026-12-09-v0.4.0-rust-tauri-svelte.md) | `Gemini 4 Hydrogen (High)` | `win-5060ti` / `basalt-0.7.2-effortend` / `qwen4-nvfp4` | `5/6` | 改用 Basalt 引擎與 NVFP4，通過 `+1,488` 行（移轉約 `22.3k` tok），單任務僅 `30s–1m07s` |
| 2026-12-10 | `v0.4.0` | [Rust / Tauri / 原生前端桌面應用](2026-12-10-v0.4.0-rust-tauri-vanilla.md) | `Claude Code / Sonnet 5.5` | `win-5060ti` / `basalt-0.7.1-effortend`, `basalt-0.7.2-effortend` / `qwen4-nvfp4` | `13/20` | 改用 Basalt（跨 `0.7.1→0.7.2`），通過 `+3,938` 行（移轉約 `59.1k` tok；無補修 `5/20` `+1,660`），`7` 項撞上限 |
