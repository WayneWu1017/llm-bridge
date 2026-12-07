# 支援 Basalt，並讓 delegate_task 能指定地端模型

日期：2026-12-07
狀態：已實作（PR #29，2026-12-07）
相關：`2026-12-03-other-servers-design.md`（能力表與 `server` 類型）、`2026-12-01-delegation-tuning-design.md`（報告格式）

## 1. 為什麼

使用者在同一台推論機（`win-5060ti`）上裝了 Basalt（Strata 的分支，v0.7.1），並備好兩個模型：Qwen4-35B-A3B（NVFP4）和 Qwen3.8-Flash-Next（IQ2_XS）。要在 llm-bridge 上測這兩個模型，但 bridge 現在對 Basalt 有三個缺口：

1. **能力表沒有 Basalt。** 選 `other` 時 reasoning 欄位一個都不送。
2. **思考預算的欄位不對。** bridge 送 `thinking_budget`，但實測 Basalt 會忽略它；有效的是 `reasoning_budget_tokens`（2026-12-07 實測：設 64 把思考從 1757 字元壓到 381）。`reasoning_effort` 有效（`none` 會關掉思考，`medium` 被接受）。
3. **模型寫死在啟動時。** `LlmClient` 的 `model` 在啟動時從設定檔讀一次，之後每個請求都用它。要換模型只能改設定檔再重開 client。

使用者決定做**每個任務指定模型**（`delegate_task` 的 `model` 參數），原因是之後想讓雲端 agent 自己切換地端模型。這推翻了 2026-12-06 「暫不做多模型委派」的決定；當時的理由是 Strata 沒有切換 API，而 Basalt 的 router 依請求的 `model` 欄位切換，條件不同了。

另外，報告文件的「推論機對照表」把一台機器綁死一個引擎和一個預設模型，換引擎、換模型就寫不下（見 §6）。

## 2. 目標 / 非目標 / 反目標

**目標**
- 新增 `basalt` server 類型，帶預設位址，並送對的思考預算欄位。
- `delegate_task` 多一個選填的 `model` 參數。
- **引擎不支援換模型時，要明確拒絕，不能默默忽略。** 「能不能換」記在能力表裡，設定檔可以覆蓋。
- 雲端 agent 能查到「這個引擎能不能換、有哪些模型可選」。
- 報告顯示實際使用的模型。
- 報告文件（推論機對照表與各報告標頭）能同時記錄機器、引擎、模型三件事。

**非目標**
- 每個模型各自的設定（reasoning 預設、預算、給 agent 看的描述）：見 §7，寫入未來計畫。
- `continue_task` 換模型。
- 呼叫 Basalt 的 `POST /v1/load` 預先載入。
- 排程或序列化不同模型的並行任務。
- 自動偵測引擎類型。
- 回頭補寫舊報告缺的引擎與模型欄位（只補報告自己已寫明的）。

**反目標**
- 引擎不支援卻默默用了別的模型，讓 A/B 比較的結果錯得看不出來。
- 動到 Strata 的請求內容：選 Strata（或沒有 `server` 鍵）且沒傳 `model` 時，送出去的請求跟現在逐位元組一樣。
- 把「文件說支援」寫成「已驗證」。能力表每一筆都標來源是實測還是文件。

## 3. 現況（讀過的程式）

- `ServerKind` / `Caps`（`src/server_kind.rs`）：六種類型，每種有預設位址、送不送 `reasoning_effort` 和 `thinking_budget`、測試狀態、注意事項。
- `request_fields`（`src/manager/request.rs`）：決定每個任務送出的 `(reasoning_effort, thinking_budget)`；`delegate` 和 `continue_task` 都走它。
- `LlmClient::complete`（`src/llm/client.rs`）：請求本文固定放 `self.model`；`thinking_budget` 寫死這個鍵名。`list_models()` 已存在，回傳 id 清單。
- SSE 解析（`src/llm/stream.rs`）只處理 `data:` 開頭的行，其他行（包括 Basalt swap 期間每 10 秒送的 keep-alive 註解）直接略過；任何位元組到達都會重置 idle timeout。
- `SavedInput` 存任務的 reasoning 等級（未過濾），`continue_task` 用目前設定重新過濾。模型要比照辦理。
- Basalt 行為（文件 `docs/configuration/models.md` 與 2026-12-07 的實測）：
  - 多個模型寫在 `basalt_config.json` 的 `models`，請求的 `model` 欄位（別名或檔名）選模型，一次載一個，換模型時 client 會等；串流回應在等待時每 10 秒送 keep-alive。
  - 不認得的名稱回 404；設定了多個模型時不帶 `model` 也是 404。
  - `/v1/models` 顯示每個模型 `loaded` / `loading` / `unloaded` / `failed`。**這個狀態在回應裡的欄位名稱還沒實測過。**
  - Windows 上不能把模型停放在 RAM（`model-cache-mib` 被拒），所以每次換模型都是重新載入。Qwen4 約 24 秒；Flash-Next 的 pack 有 80 GB，**還沒量過**。
  - 目前 `basalt_config.json` 只列了 `qwen4`；Flash-Next 的 pack（`Qwen3.8-FN-UD-IQ2_XS.basalt`）已下載但未加入。

## 4. 設計

### 4.1 `basalt` server 類型與能力表

`ServerKind` 加 `Basalt`（選單排在 Strata 之後）。`Caps` 擴充兩個欄位：

| 新欄位 | 意思 |
|---|---|
| `budget_field` | 思考預算用哪個鍵送：`thinking_budget`（Strata，及 `other` 被覆蓋開啟時，行為與現在相同）或 `reasoning_budget_tokens`（Basalt） |
| `model_switch` | 這個引擎能不能依請求的 `model` 換模型 |

`send_thinking_budget` 的意思不變（只決定「送不送」）；送哪個鍵由類型決定。

能力表的變動：

| 類型 | 預設位址 | reasoning_effort | 思考預算（鍵） | 換模型 | 測試狀態 | 注意 |
|---|---|---|---|---|---|---|
| strata | 不變 | 送 | 送（`thinking_budget`） | **否** | 實測（切換：2026-12-06 實測，未載入的模型回 404 `model_not_found`） | — |
| basalt | `http://127.0.0.1:8080/v1` | 送 | 送（`reasoning_budget_tokens`） | 是 | 部分實測：`reasoning_effort`、`reasoning_budget_tokens` 已測；換模型只有文件，**待測** | 要換模型的話，每個模型都要寫進 `basalt_config.json`；Windows 上每次換都重載 |
| ollama / llamacpp / lmstudio / vllm / other | 不變 | 不變 | 不變 | 否 | 待測 | 不變 |

「換模型」對未測過的引擎一律先設「否」，理由跟 §2 反目標一致：沒把握就不開。使用者測過後改這張表，或在設定檔覆蓋。

設定檔 `[llm]` 新增一個鍵：`model_switch`（`true` / `false`，不設時用能力表），跟 `send_reasoning_effort` 同樣的覆蓋方式。`config --show` 和 `bridge_status` 的 `sends:` 那行加上換模型這一項，例如 `sends: reasoning_effort=yes, thinking_budget=yes (reasoning_budget_tokens), model switching=yes`。

`config` 的互動選單與 `--server` 旗標接受 `basalt`；選到時照其他類型的規則重設 `base_url`、列出 `/models` 查到的名稱。

### 4.2 `delegate_task` 的 `model` 參數

`delegate_task` 新增選填字串 `model`。解析規則（在任務開始之前，同步檢查，錯誤直接回給呼叫端）：

| 情況 | 結果 |
|---|---|
| 沒傳 `model`，或傳的值等於設定檔的 `model` | 照舊；**即使引擎不能換也不報錯**（沒有要換） |
| 傳了不同的值，引擎不能換（能力表與覆蓋後的結果） | 錯誤：說明「這個 server（類型名）不支援依任務換模型」，並提示「要換模型請改設定檔的 model 後重開 client」 |
| 傳了不同的值，引擎能換，但不在 `/v1/models` 的清單裡 | 錯誤：列出清單裡可用的名稱 |
| 傳了不同的值，引擎能換，也在清單裡 | 任務用該模型；整個任務的所有請求都帶這個 `model` |
| 引擎能換，但 `/v1/models` 打不到 | 照現有的 `Unreachable` 錯誤回報，任務不開始 |

實作上，`ChatRequest` 新增 `model` 欄位，`LlmClient` 的設定檔模型只當預設值。`DelegateRequest` 加 `model: Option<String>`。

**`continue_task`** 沒有 `model` 參數，沿用原任務實際用的模型：`SavedInput` 存下解析後的模型名稱（不是「沿用預設」這個意思，是名稱本身），所以設定檔後來改了，接續的任務仍用原本的模型，上下文才會接得上。存的模型若已不在清單裡（Basalt 設定改過），錯誤照上表第三列處理。

### 4.3 讓雲端 agent 知道能不能換、能換成什麼

- `bridge_status` 增加兩行：換模型支援（含來源：能力表或設定覆蓋）；能換時列出 `/v1/models` 的清單，並附上伺服器回報的狀態（有就附）。查不到清單時只印一行說明，不讓 `bridge_status` 失敗。
- `delegate_task` 的 `model` 參數說明：「只有在 `bridge_status` 顯示支援換模型時才傳。不支援時傳不同的模型會回錯誤。」
- 不新增 `list_models` 工具（見 §5 做法 Y 的取捨）。

### 4.4 報告

`local model:` 那一行開頭加上實際使用的模型與引擎類型：

```
local model: qwen4 (basalt), reasoning medium, peak context 46.3k tokens, output 40.6k tokens (reasoning 31.2k)
```

沒有送 `reasoning_effort` 的情況維持現有的 `reasoning default`。`RunStats` 新增 `model: String` 和 `server: &'static str`。連續兩次接續的 run，各自標自己的模型（它們一定相同，見 §4.2，但標出來方便核對）。

這是報告格式的變動：既有的測試要比對整行 `local model:` 的地方一併更新，README 的範例也要改。換模型造成的等待時間不另外顯示（見 §4.5）。

### 4.5 換模型的等待：待量測，先不改行為

換模型時請求會被 Basalt 卡住。串流回應的 keep-alive 能避免 idle timeout，**前提是 Basalt 在換模型等待期間已經送出 HTTP header**；`LlmClient::start` 在等 header 時用同一個 `idle_timeout`，如果 Basalt 到載完才送 header，長的換模型（例如 Flash-Next 的 80 GB）就會逾時。文件沒寫這一點。

這份 spec 先**不改行為**，只要求實作時量一次並記錄：

1. 對 Basalt 先請求 qwen4，再請求 Flash-Next，量「送出請求到收到 header」和「到第一個 token」各多久。
2. 比對 `limits.request_timeout_secs` 的現值。
3. 若 header 要等到載完才來且超過現值：回報給使用者決定（調高設定值，或在換模型時用不同的 header 逾時）。
4. 換模型的時間算不算進 `task_timeout_secs`：量完再定。目前 `elapsed` 會包含它，報告的「耗時」因此會偏長；README 先註明這一點。

### 4.6 並行任務

Basalt 一次只載一個模型，`delegate_task` 可以並行。兩個任務指定不同模型時，Basalt 會排隊並來回換載，兩個都會變慢。bridge 不處理這件事；README 的 Basalt 一節註明，並建議測試時一次只跑一個模型的任務。

### 4.7 Basalt 設定與 README

README「接其他 server」那張表加 `basalt` 一列（含「換模型」一欄）。新增 Basalt 的短節：

- `basalt_config.json` 要把兩個模型都列進 `models`，並各給別名（`qwen4`、`flash-next` 之類）；bridge 的 `model` 填別名。
- 範例設定：`[llm]` 設 `server = "basalt"`、`model = "qwen4"`。
- `reasoning_budget_tokens` 由 bridge 依任務的 reasoning 等級送；不需要在 Basalt 設定檔另外設。
- 並行與換模型的注意事項（§4.5、§4.6）。

`examples/config.toml` 補 `model_switch` 一鍵（註解掉）。

## 5. 做法比較

- **X：只傳 `model`，不驗證、不探索。** 最小。但錯誤要等到 Basalt 回 404 才出現，雲端 agent 也不知道可以用什麼名稱。
- **Y（選這個）：傳 `model`，加能力表的 `model_switch`、對照 `/v1/models` 驗證、`bridge_status` 列清單。** 錯誤在任務開始前就回，訊息列出可用的名稱；不支援的引擎有明確的錯誤。代價是 `delegate_task` 在換模型時多打一次 `/v1/models`。
- **Z：Y 加每個模型各自的設定。** 對「雲端 agent 自己選模型」很有用，但現在只有兩個模型，先不做；寫進 §7。

另一個考慮過但沒採用的：獨立的 `list_models` 工具。`bridge_status` 已經是雲端 agent 看狀態的地方，多一個工具就多一份工具說明占用雲端的 context；之後如果模型清單長到不適合放在 `bridge_status`，再拆出來。

## 6. 報告文件：推論機對照表

### 現況的問題

`docs/reports/hardware-profiles.md` 的表把「推論引擎與預設模型」放在機台那一列的最後一欄：

```
| win-5060ti | Windows 11 … | Ryzen 7 9700X | 93.6 GB | RTX 5060 Ti 16 GB | Strata（:47831）/ Qwen3.8-Flash-Next IQ3_S（iq3_s，n_ctx 262144） |
```

同一台機器現在要跑 Strata、Basalt（也許還有 llama.cpp），每個引擎各自有多個模型與量化，這一欄塞不下，也讓「機台代號」同時代表硬體和軟體設定。各報告的標頭（`推論機`、`模型設定`）和總覽表的 `推論機` 欄也都只有一個機台代號。

### 調整

`hardware-profiles.md` 拆成三張表，報告引用代號：

| 表 | 內容 | 代號例子 |
|---|---|---|
| 推論機 | 只放硬體：OS、CPU、記憶體、GPU。**拿掉原本最後一欄。** | `win-5060ti` |
| 推論引擎 | 引擎名稱與版本、位址、支援換模型嗎、安裝位置、備註 | `strata`、`basalt-0.7.1` |
| 模型設定 | 模型名稱、量化或格式、在哪個引擎上的名稱（`iq3_s`、`qwen4`）、context 上限、KV 等引擎設定、參數量 | `flash-next-iq3s`、`qwen4-nvfp4` |

已知的列（只填實際知道的，不知道的欄位寫「待補」）：

- 引擎：`strata`（桌面版，`http://127.0.0.1:47831/v1`，不支援依請求換模型）；`basalt-0.7.1`（`D:\basalt\basalt-v0.7.1-windows-x64`，`http://127.0.0.1:8080/v1`，支援依請求換模型，換模型待實測）。
- 模型：`flash-next-iq3s`（Strata，`Qwen3.8-Flash-Next IQ3_S`，`iq3_s`，`n_ctx 262144`）；`qwen4-q4kxl`（Strata，`Qwen4-35B-A3B UD-Q4_K_XL`，`qwen4-35b-a3b-ud-q4_k_xl`）；`qwen4-nvfp4`（Basalt，`Qwen4-35B-A3B-NVFP4.basalt`，別名 `qwen4`，KV int8，max-context 262144）；`flash-next-iq2xs`（Basalt，`Qwen3.8-FN-UD-IQ2_XS.basalt`，別名待定）。

報告標頭改為三行（新報告用）：

```
- **推論機**：`win-5060ti`
- **引擎**：`basalt-0.7.1`
- **模型**：`qwen4-nvfp4`（`reasoning: medium`）
```

原本的 `模型設定` 一行改名為 `模型`，括號內仍寫 reasoning 等級、取樣等本次實際設定。

**舊報告不改**：2026-12-06 之前的報告維持現狀。`hardware-profiles.md` 在表下加一行說明：「未標引擎與模型的舊報告，以該報告 `模型設定` 一行所寫為準；沒有寫的一律視為 `strata` + `flash-next-iq3s`」——實作者要先抽查每份舊報告再寫這句，不符的在說明裡列例外。

總覽表（`field/README.md`、`model-comparison/README.md`）的 `推論機` 欄改為 `推論機 / 引擎 / 模型`；舊列只填報告自己寫明的值，其餘維持 `win-5060ti`。

`docs/reports/README.md` 加一段閱讀提醒：**引擎不同的數字不能直接比較**（內核、量化、draft 設定都不同；2026-12-07 的 Qwen4 在 llama.cpp、Strata、Basalt 上的速度差異不是同一組 prompt 測的，也不是同一種量化）。

**Heptabase 同步：** 表頭註明這份文件與 Heptabase 白板上的「機台規格對照表」卡片同步。拆成三張表之後，那張卡片要由使用者（或下一次明確要求時）同步更新；這份 spec 不碰 Heptabase。

## 7. 未來計畫（目前不做，使用者要求記下）

這些是這次刻意留下的，理由都是「等有實測再做」：

1. **每個模型各自的設定（做法 Z）。** 設定檔新增 `[models.<名稱>]`：該模型的 reasoning 預設與預算、是否送 `reasoning_effort`、一行給雲端 agent 看的描述（例如「快，適合改檔」「慢但穩，適合跨檔」）。`bridge_status` 把描述一起列出，雲端 agent 才有依據自己選模型。前提：兩個模型都實測過，知道它們各自的強弱。
2. **`continue_task` 換模型。** 例如同一個任務在小模型卡住後，用大模型接手。需要先想清楚上下文是否能接。
3. **`delegate_task` 之外的模型選擇。** 例如 bridge 依任務類型建議模型。
4. **獨立的 `list_models` 工具。** 模型清單長到不適合放 `bridge_status` 時再拆。
5. **預先載入。** 呼叫 Basalt 的 `POST /v1/load` 在任務開始前換好，換模型的等待就不算進任務耗時；同時能把換模型時間單獨顯示在報告裡。
6. **序列化或分組不同模型的並行任務**，避免 Basalt 來回換載。
7. **其他引擎的換模型**：Ollama、LM Studio、llama.cpp 的 router 模式都有依請求換模型的行為（llama.cpp 的 router 模式 2026-12-06 實測過可用）。逐一測過再把能力表的「換模型」改成「是」。
8. **llama.cpp 當正式的第二後端。** 2026-12-06 的結論是速度約 Strata 的一半，先不做；Basalt 就緒後如果還需要，再評估。

**實測結果（2026-12-07，Basalt v0.7.1、RTX 5060 Ti，兩個模型都不在 RAM 裡暫存）：**

| 換模型 | 送出到收到 HTTP header | 送出到第一個 token | Basalt 自己記的載入時間 |
| --- | --- | --- | --- |
| qwen4 → flash-next（IQ2_XS，約 80 GB） | 10.2 秒 | 35.6 秒 | 35.1 秒（再一次實跑：35.2 秒） |
| flash-next → qwen4 | 10.3 秒 | 27.2 秒 | 26.6 秒（再一次實跑：28.1 秒） |

- header 在第一個 10 秒的 keep-alive 時就送出，之後每 10 秒一次 keep-alive，遠小於 `request_timeout_secs`（600）。**不需要改行為**，也不需要另設 header 逾時。
- 換載期間 `/v1/models` 立刻回應（每次 < 0.05 秒），所以 `delegate_task` 換模型時的 5 秒清單逾時不會誤傷。
- 換模型的時間算在任務的 `elapsed` 內：實跑中第一個 flash-next 任務的 432 秒含這 35 秒。README 已註明。

## 8. 驗證

單元測試：
- 能力表：`basalt` 的預設位址、`reasoning_effort`、預算、`budget_field`、`model_switch`；Strata 與舊設定檔（沒有 `server` 鍵）的結果與現在相同；`model_switch` 覆蓋 `true` / `false` 各生效。
- `delegate_task` 的 `model` 解析：沒傳、傳了相同值、不能換引擎傳不同值（錯誤訊息含類型名與提示）、能換但不在清單（錯誤列出清單）、能換且在清單、清單打不到。
- `continue_task`：沿用原任務的模型，即使設定檔的 `model` 後來改了；原任務的模型已不在清單時的錯誤。
- 報告：`local model:` 行含模型與引擎類型，其他欄位與現有測試一致；沒送 `reasoning_effort` 時仍是 `reasoning default`。

請求內容測試（wiremock）：
- `server = "strata"`、沒傳 `model`：請求本文與現在**逐位元組相同**（反目標）。
- `server = "basalt"`、reasoning `medium`：本文有 `reasoning_effort`、有 `reasoning_budget_tokens`、**沒有** `thinking_budget`。
- 任務指定了 `model`：整個任務所有請求的 `model` 欄位都是它。
- `server = "other"` 加 `send_thinking_budget = true`：仍送 `thinking_budget`（與現在相同）。

`config` 測試：`--server basalt`、選單、`--show` 與 `bridge_status` 的 `sends:` 行。

**無法自動驗證，要對真實的 Basalt 手動測一次，結果記回能力表與 README（已於 2026-12-07 完成，結果見 §4.5 的表與下面各項）：**
1. 兩個模型都列進 `basalt_config.json`，用 bridge 各跑一個小任務，確認 `model` 欄位真的切換了模型。
2. §4.5 的量測：swap 的 header 與第一個 token 時間，以及 Flash-Next 載入多久。
3. `/v1/models` 的狀態欄位名稱，據此決定 `bridge_status` 怎麼顯示。**結果：** 每個模型的 `id` 就是別名，狀態在 `status.value`，值為 `loaded` / `loading` / `unloaded`。要在 `bridge_status` 顯示每個模型的狀態是另一個變更，本次不做。
4. 不能換的引擎（Strata）傳了不同的 `model`，確認得到明確錯誤。**結果：** 對執行中的 Strata，`delegate_task` 帶 `model: "qwen4"` 回 `this server (strata) cannot switch models per task; ...`，沒有留下任務狀態；對 Basalt 帶不在清單的名稱則回錯誤並列出 `qwen4, flash-next`。

## 9. 留給實作者決定

- `Caps` 新欄位的型別（`budget_field` 用列舉即可）。
- 錯誤訊息的繁體中文或英文：沿用同檔案其他錯誤訊息的語言。
- `bridge_status` 清單的格式與最多列幾個。
- `/v1/models` 的狀態欄位怎麼解析（待 §8 手動測試確認）。
- 版本號：能力表與設定檔新增鍵、`delegate_task` 新增參數、報告格式改變，`0.3.0` 已發版，建議 `0.4.0`；實作時依發版慣例確認，並在 PR 說明。
- 舊報告抽查的範圍與說明文字的寫法（§6）。
