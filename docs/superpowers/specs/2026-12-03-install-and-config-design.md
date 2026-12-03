# 一行指令安裝，加 `llm-bridge config`

狀態：已實作（PR #7，2026-12-03）

## 為什麼

現在要在別台電腦用 llm-bridge，得先裝 Rust 工具鏈（Windows 還要 MSVC Build Tools），clone 專案，跑 `cargo install --path .`，再手動編輯 `config.toml`。使用者想在其他電腦上，像很多開源工具那樣貼一行 `irm ... | iex`（或 `curl ... | sh`）就裝好，不用 clone repo、不用裝 Rust，裝完再跑一次指令把這台電腦要設的東西設好。

## 目標與非目標

- 目標：Windows（x86_64）和 Linux（x86_64）上，一行指令裝好 llm-bridge 的預編譯執行檔。
- 目標：`llm-bridge config` 設定每台電腦不同的三個值：`[llm]` 的 `base_url`、`model`、`api_key`。
- 目標：發版只需要推一個 `v*` tag。
- 非目標：macOS、arm64、套件管理器（winget、scoop、brew、apt）、程式碼簽章。
- 非目標：`config` 不處理 `limits`、`reasoning_effort`、`thinking_budget`、codegraph 路徑（預設值夠用，要改就手動編輯 `config.toml`）。
- 反目標：安裝腳本或 `config` 自動執行 `llm-bridge init`。llm-bridge 一律逐專案啟用、不寫任何全域設定，這一點不能因為安裝方便而破壞。
- 反目標：`config` 蓋掉使用者在 `config.toml` 裡手寫的註解或其他設定。

## 做法

### 1. 發版：cargo-dist

- 用 cargo-dist 產生 `.github/workflows/release.yml` 和 `dist-workspace.toml`（實作時 cargo-dist 是 0.34.0，設定放在這個檔，不再放 `Cargo.toml` 的 `[workspace.metadata.dist]`）。
- 目標平台：`x86_64-pc-windows-msvc`、`x86_64-unknown-linux-gnu`。
- 安裝器：`shell`（`llm-bridge-installer.sh`）和 `powershell`（`llm-bridge-installer.ps1`）。附上 updater（`llm-bridge-update`）。
- 推 `v*` tag 觸發：建置兩個平台、建立 GitHub Release、上傳壓縮檔和安裝腳本。
- 既有的 `ci.yml` 不動。
- 安裝位置維持 cargo-dist 預設的 `~/.cargo/bin`，跟現在 `cargo install` 的位置相同，兩者互相覆蓋，不會留兩份。
- 這個做法要求 repo 保持公開（Release 檔案要能匿名下載）。

### 2. `llm-bridge config`

| 用法 | 行為 |
|---|---|
| `llm-bridge config`（stdin 是終端機） | 依序問 `base_url`、`model`、`api_key`，每題顯示目前的值，直接按 Enter 就保留 |
| `llm-bridge config --base-url U --model M --api-key K` | 有給旗標就不問問題，只寫給的那幾個值（腳本用） |
| `llm-bridge config --show` | 印出生效的三個值和 `config.toml` 的路徑；`api_key` 只顯示是否有設定，不印內容 |

- **寫入：** 用 `toml_edit`（已經是相依套件）只改 `[llm]` 的這三個鍵，保留註解、其他區段和 CRLF/LF 換行。檔案或上層資料夾不存在就建立。路徑沿用現有的 `config::config_path()`（含 `LLM_BRIDGE_CONFIG` 覆蓋）。
- **輸入檢查：** `base_url` 必須是帶主機名稱的 `http(s)://` 位址；`model` 和 `api_key` 去掉前後空白，空白的 `model` 會被拒絕（`api_key` 空白代表清除）。互動模式和旗標模式規則相同。
- **API key 輸入不回顯：** 互動模式讀 key 時關掉終端機的回顯（`rpassword`），避免留在畫面捲動區。旗標模式的 key 會留在 shell 歷史，README 提醒自用時走互動模式。
- **寫檔方式：** 先寫同資料夾的暫存檔再改名，避免中途失敗留下半個檔案；Unix 上新檔權限是 0600（裡面有 api key）。檔頭的 UTF-8 BOM 會保留。
- **連不上的提示：** HTTP 401 或 403 時提示「server 拒絕了這個 API key」，其他失敗仍提示「server 起來之後再確認」。
- **互動模式的輸入結束（Ctrl-D）：** 不再問後面的題目，已經回答的值照常寫入。
- **既有檔案解析失敗：** 整個中止、不寫任何東西，錯誤訊息帶檔案路徑（跟 `init` 的規則一致）。
- **連線檢查：** 寫入之後對 `<base_url>/models` 打一次請求，印出「連得上」或警告原因。連不上不影響 exit code，值照樣存（Tailscale 位址有時網路還沒起來）。
- **非終端機且沒給旗標：** 不問問題，印用法並 exit 1，避免在腳本裡卡住。
- **`api_key` 空字串：** 在互動模式輸入空白代表「保留目前的值」；要清掉就用 `--api-key ""`。
- **提示：** 還沒有 `config.toml` 時，在終端機直接執行 `llm-bridge` 顯示的說明（現有的 `TERMINAL_HINT`）加一行「先跑 `llm-bridge config`」。

### 3. README

- 「安裝」章節改成兩條路：一行指令（一般使用者）和 `cargo install --path .`（開發者）。
- 安裝指令後面接 `llm-bridge config`。Windows 的 PATH 在當前終端機不會更新，所以 Windows 的範例用完整路徑呼叫：`& "$env:USERPROFILE\.cargo\bin\llm-bridge.exe" config`。
- 新增「發版」小節：推 tag 的步驟，以及 Release 失敗時去哪裡看。
- 「設定」章節補上 `llm-bridge config`。

## 其他做法

- **手寫 release workflow 加自己的安裝腳本：** 結果一樣，但 PATH 處理、更新、各平台下載邏輯都要自己維護，沒有好處。
- **只用 `cargo install --git`：** 零設定，但每台電腦都要有 Rust 工具鏈、從原始碼編譯幾分鐘，不符合「不用 clone、不用裝 Rust」。
- **安裝腳本裝完自動跑 `config`：** cargo-dist 的腳本不支援安裝後執行自訂指令，要自己再包一層腳本，這層腳本也要維護。改成 README 的指令後面直接接 `config`，效果相同。

## 驗證

- 單元測試：`config` 的寫入保留註解、保留其他區段、CRLF 檔案換行不變、檔案不存在時建立、解析失敗時不寫、`--show` 不印 `api_key`。
- 端到端測試（`tests/`，跟 `init_cli.rs` 同樣用假的環境變數指向暫存目錄）：旗標模式寫入後 `config --show` 看得到；用假的 server（wiremock）驗證連線檢查成功和失敗兩種輸出。
- 發版：在 fork 或測試 tag（例如 `v0.1.0-rc.1`）上跑一次 release workflow，確認 Release 有兩個平台的壓縮檔和兩支安裝腳本。
- 實機：在一台沒有 Rust 的 Windows 或 Linux 上貼 README 的指令，確認執行檔在 PATH、`llm-bridge config` 能跑、`llm-bridge --version` 正確。**這項要使用者的另一台電腦，我沒辦法自己驗。**

## 留給實作者決定

- cargo-dist 的版本和 `dist init` 產生的設定細節。
- `config` 互動提示的確切文字（用繁體中文，跟現有輸出一致）。
- 連線檢查的逾時秒數（建議幾秒，不要讓 `config` 卡很久）。
