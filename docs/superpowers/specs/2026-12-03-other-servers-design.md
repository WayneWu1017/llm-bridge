# 支援 Strata 以外的 OpenAI 相容 server

狀態：已實作（PR #14，2026-12-03）

## 為什麼

llm-bridge 的連線層是標準的 OpenAI 相容 API，但有兩件事是 Strata 專屬的：每個請求都帶 `reasoning_effort`，並在 low 或 medium 時帶 `thinking_budget`。換成別的 server 時，嚴格的 server（例如 OpenAI 官方 API）可能回 400，寬鬆的只是忽略。而且雲端 agent 在 `delegate_task` 傳的 `reasoning` 會蓋過設定檔（`manager.rs` 的 `effective_reasoning`），所以光把設定檔留空擋不住。

使用者平常只會用一個地端模型（資源有限），目前開發都用 Strata，Ollama 和 llama.cpp 以前跑過（gemma、Qwen3 和一些小模型）。這份 spec 的目標是：換 server 時，`llm-bridge config` 選一下類型就設好，而且不會對不吃這些欄位的 server 送出去。**Strata 是唯一實測過的；其他類型一律標「待測」，之後測過再逐筆更新。**

## 目標與非目標

- 目標：`config` 能選 server 類型（Strata、Ollama、llama.cpp、LM Studio、vLLM、其他 OpenAI 相容），套用該類型的預設位址，並決定要不要送推理欄位。
- 目標：每個類型的行為記在程式裡的一張**能力表**，之後測過哪個就改哪一筆，不必動別的程式。
- 目標：能力表可以被設定檔個別蓋過（表錯了或 server 升級了，使用者自己改設定就好）。
- 目標：已經存在的設定檔（沒有 `server` 這個鍵）行為完全不變，等於 Strata。
- 非目標：同時設定多個 server、profile 切換、每個專案各用不同 server。換 server 就是重跑一次 `config`。
- 非目標：自動偵測 server 支援什麼；實測 Strata 以外的 server（留給使用者之後測，這份只負責讓它能被測）。
- 非目標：改 `init`、專案設定檔 `.llm-bridge.toml`。
- 反目標：把「文件說支援」寫成「已驗證」。表裡每一筆都要標明來源是實測還是文件。
- 反目標：動到 Strata 現有的請求內容。選 Strata（或沒有 `server` 鍵）時，送出去的請求跟現在逐位元組一樣。

## 做法

### 1. 設定檔

`[llm]` 新增三個鍵，其餘不變：

| 鍵 | 預設 | 意思 |
|---|---|---|
| `server` | `"strata"` | `strata`、`ollama`、`llamacpp`、`lmstudio`、`vllm`、`other` 之一；不認得的值讀設定時報錯（訊息列出合法值） |
| `send_reasoning_effort` | 不設（用能力表） | `true` / `false` 蓋過能力表 |
| `send_thinking_budget` | 不設（用能力表） | `true` / `false` 蓋過能力表 |

既有的 `reasoning_effort`（預設 `"medium"`）和 `thinking_budget`（預設 4096）仍然決定**送什麼值**；能力表和上面兩個鍵決定**送不送**。`reasoning_effort = ""` 和 `thinking_budget = 0` 的既有意思不變（不送）。

### 2. 能力表

放在 `src/config.rs`（或新檔 `src/server_kind.rs`，由實作者決定）的一個 `ServerKind` 列舉和一個查表函式。每一筆有：預設位址、送不送 `reasoning_effort`、送不送 `thinking_budget`、測試狀態、一句啟動注意事項。

| 類型 | 預設位址 | reasoning_effort | thinking_budget | 測試狀態 | 注意 |
|---|---|---|---|---|---|
| strata | `http://127.0.0.1:47831/v1` | 送 | 送 | 實測 | — |
| ollama | `http://127.0.0.1:11434/v1` | 不送 | 不送 | 待測；文件說支援 `reasoning_effort` | api key 會被忽略 |
| llamacpp | `http://127.0.0.1:8080/v1` | 不送 | 不送 | 待測；`reasoning_effort` 是否生效看版本 | **啟動要加 `--jinja`，否則 tool calling 不能用**；預設埠以 `llama-server --help` 為準 |
| lmstudio | `http://127.0.0.1:1234/v1` | 不送 | 不送 | 待測 | tool use 要 LM Studio 0.3.6 以上 |
| vllm | `http://127.0.0.1:8000/v1` | 不送 | 不送 | 待測 | 啟動時要開 tool calling 和對應的 parser |
| other | 無（必須自己填） | 不送 | 不送 | 待測 | 嚴格的 server（例如 OpenAI 官方）只接受特定模型的 `reasoning_effort` |

「不送」是因為沒把握，不是因為確定不行。使用者測過後，可以在設定檔設 `send_reasoning_effort = true`，或由維護者改這張表。

### 3. 送不送的判斷（單一入口）

一個函式，輸入：設定、任務要求的 reasoning 等級（可能沒有）；輸出：這次任務送出去的 `(reasoning_effort: Option<String>, thinking_budget: Option<u32>)`：

1. 等級 = `effective_reasoning(任務要求, 設定的 reasoning_effort)`（現有邏輯）。
2. `reasoning_effort` 只有在「能力表（或覆蓋）允許送」時才用等級，否則為 `None`。
3. `thinking_budget` 只有在「能力表（或覆蓋）允許送」且 `effective_thinking_budget(等級, 設定的 thinking_budget)` 有值時才送（既有規則：只配 low / medium）。

`delegate` 和 `continue_task` **都**要走這個函式，用的是**目前**的設定。`SavedInput` 存的仍是未過濾的等級，所以先在 Strata 派任務、換成 Ollama 之後再接續，不會把 Strata 的欄位帶過去；換回來也不會丟掉。

報告裡 `local model: reasoning X` 那行：沒送時 `reasoning_effort` 是 `None`，現有的顯示就是 `reasoning default`，不需要改報告程式，只要在 README 說明這代表「沒送」。`delegate_task` 的 `reasoning` 參數說明加一句「server 不接受時會被忽略」。

### 4. `llm-bridge config`

- **互動模式**的題目順序改為：**server 類型** → `base_url` → API key → `model`（原本是 base_url、model、key）。
  - server 類型：編號選單，Enter 保留目前的類型。
  - `base_url`：括號裡的預設是目前值；**類型有改變時**，預設改成新類型的預設位址（`other` 沒有預設位址，必須填）。
  - API key：行為不變（不回顯）。
  - `model`：問之前，用剛得到的 `base_url` 和 key 打一次 `/models`（5 秒逾時），列出查到的模型名稱當提示；打不到就不列，不影響流程。類型有改變、而且查得到清單、而且目前的 model 不在清單裡時，印一行警告（不中止）。
  - 選到 `llamacpp`、`vllm`、`lmstudio` 時，印該類型「注意」欄的那一行。
- **旗標**：新增 `--server <類型>`；不合法的值報錯、不寫檔。`--server` 改變了類型而沒給 `--base-url` 時，`base_url` 重設成新類型的預設位址並在輸出說明；`other` 沒給 `--base-url` 時報錯。
- **寫入**：`server` 寫進 `[llm]`；其餘規則（保留註解、CRLF、BOM、原子寫入、0600）跟現在一致。`config` **不會**寫 `send_reasoning_effort` / `send_thinking_budget`、也不會改 `reasoning_effort` / `thinking_budget`（那是使用者的值）。
- **`--show`** 多印：`server: <類型>`，以及一行 `sends: reasoning_effort=<yes/no>, thinking_budget=<yes/no>`（含覆蓋後的結果）。`bridge_status` 也印同一行 `sends:`，方便除錯。
- **換 server 後**：`config` 存檔後印一行提醒「已經開著的 Claude Code / Codex 要重開才會用新設定」。

### 5. 其他

- `LlmError::Unreachable` 的訊息把 `(is Strata running?)` 改成 `(is the server running?)`，更新用到舊文字的測試。
- README 新增「接其他 server」一節：上面那張表（含「測試狀態」欄，只有 Strata 是「實測」）、覆蓋用的兩個鍵、llama.cpp 的 `--jinja`、換 server 後要重開 client、歡迎回報測試結果。`examples/config.toml` 補上三個新鍵（註解掉）。
- `Cargo.toml` 版本升到 `0.2.0`（設定檔新增鍵、`config` 題目順序改變），發版步驟照 README 的「發版」。

## 其他做法

- **A：只換預設位址，推理欄位不管。** 最小，但漏洞還在：Ollama 等還是會收到 `thinking_budget`，雲端 agent 傳的 `reasoning` 也照送。
- **B：一個 `send_reasoning` 開關，Strata 開、其他關。** 更簡單，補了漏洞；但每個 server 要分別對待時（例如測過 Ollama 吃 `reasoning_effort`）就沒地方放。
- **C（使用者選的）：能力表加個別覆蓋。** 比 B 多一張表和兩個覆蓋鍵，換來之後測過一個就能單獨打開一個。代價是表裡的內容要誠實標示來源（見反目標）。
- **D：自動偵測**（先送、收到 400 就拿掉重送並記住）。最省事，但會多一次失敗請求、結果依賴各 server 的錯誤格式，不在這次範圍。

## 驗證

- 單元測試：能力表每一筆（預設位址、旗標）；送不送的函式（Strata 與舊設定檔結果與現在相同；非 Strata 兩個都不送；覆蓋 `true`/`false` 各生效；等級 `high` 或 `none` 時不送 budget；`thinking_budget = 0` 不送）。
- 請求內容測試（wiremock，`llm.rs` 現有風格）：`server = "ollama"` 的請求本文沒有 `reasoning_effort` 和 `thinking_budget`，即使任務傳了 `reasoning: "low"`；`strata` 的請求內容跟現在相同；`send_reasoning_effort = true` 的 `ollama` 有送。
- 接續測試：以 strata 派任務、改設定為 ollama、`continue_task`，後續請求不含推理欄位。
- `config` 測試：`--server` 寫入、改變類型時 `base_url` 重設且 `--base-url` 優先、`other` 沒有位址時報錯、不合法的類型不寫檔、互動模式選單與預設值、查得到/查不到模型清單、`--show` 和 `bridge_status` 的 `sends:` 行；沒有 `server` 鍵的舊設定檔，`--show` 顯示 `server: strata`。
- 設定載入：不認得的 `server` 值報錯並列出合法值。
- **無法自動驗證：** 任何 Strata 以外的真實 server。表裡「待測」的每一筆都需要使用者之後手動測，並回報結果再更新表。

## 留給實作者決定

- 能力表放哪個檔案、列舉和查表的寫法。
- 互動選單的確切文字（繁體中文）。
- `/models` 提示的格式與最多列出幾個。
- `0.2.0` 的版本號若實作時發現更適合 `0.1.2`，可以調整，並在 PR 說明原因。
