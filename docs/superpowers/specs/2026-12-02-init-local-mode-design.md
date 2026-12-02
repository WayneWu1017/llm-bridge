# `llm-bridge init --local`：讓 repo 完全乾淨

狀態：已實作（PR #6，2026-12-02）

## 為什麼

別的專案拿 llm-bridge 來開發時，`init` 寫的檔案會被 `git status` 看到（`.mcp.json`、`.codex/config.toml`、`.agents/plugins/`、`.llm-bridge.toml`，加上 `CLAUDE.md` / `AGENTS.md` 裡被插進去的段落）。
個人使用的專案不想讓這些進 PR，也不想改動團隊共用的 `.gitignore` 或 `CLAUDE.md` / `AGENTS.md`。目標是跑完 `init --local` 之後，`git status` 什麼都看不到。

## 目標與非目標

- 目標：`llm-bridge init --local` 之後，專案裡沒有任何已追蹤檔案被改動，也沒有任何新檔案出現在 `git status`。
- 目標：`llm-bridge uninit` 能把 local 和一般兩種形式都清乾淨，包含 exclude 的條目。
- 非目標：不寫任何全域設定；不改委派說明的文字內容；不把說明搬進 server 的 `instructions`（見「其他做法」）。
- 反目標：local 模式下為了讓說明生效而去改 `CLAUDE.md` / `AGENTS.md` / `GEMINI.md`，即使技術上能動也不行。

## 做法

不加 `--local` 時，行為完全不變。加了 `--local`：

| Client | 委派說明寫到 | 其他檔案 |
|---|---|---|
| Claude Code | `.claude/settings.local.json` 裡的 SessionStart hook：執行 `llm-bridge guidance`，它把同一份說明印到 stdout，Claude Code 會把這段輸出加進 context。（不用 `CLAUDE.local.md`：實測被 git 忽略的 `CLAUDE.local.md` 這個版本的 Claude Code 讀不到，見「驗證結果」） | `.mcp.json`、`.claude/settings.local.json` |
| Codex | `.codex/config.toml` 的 `developer_instructions`（字串內用同一組標記包住，既有內容保留） | `.codex/config.toml` |
| Antigravity | `.agents/rules/llm-bridge.md`，檔頭 `trigger: always_on`，整份檔案由 init 擁有 | `.agents/plugins/llm-bridge/` |
| 共用 | — | `.llm-bridge.toml` |

- **exclude：** 把上表會建立或修改的路徑，用 `# llm-bridge:start` / `# llm-bridge:end` 包成一個區塊寫進 `.git/info/exclude`（只在本機有效，不碰共用的 `.gitignore`）。`uninit` 移除這個區塊；區塊外的內容不動。exclude 檔的位置要能處理 worktree 和 `.git` 是檔案的情況（用 `git rev-parse --git-path info/exclude` 或等價做法）。
- **已被追蹤的檔案：** exclude 對已追蹤的檔案沒用。如果 `.mcp.json`、`.codex/config.toml`、`.llm-bridge.toml` 已經被追蹤，照常寫入，但在輸出裡警告「這個檔案已被追蹤，`git status` 會看到改動」。local 模式不會碰 `CLAUDE.md` / `AGENTS.md`，所以它們不受影響。
- **已追蹤的 `CLAUDE.md` / `AGENTS.md` 裡有一般模式留下的段落：** `--local` 不動它們（反目標優先於「移走另一種形式」），只在輸出裡提醒「這個檔案已被追蹤、段落還在，說明會載入兩次，請自己移除」。沒被追蹤的檔案照常切換。（最終審查發現的缺口。）
- **Codex 的 `developer_instructions` 寫成單行字串**（換行用 `
` 跳脫），這樣 CRLF 的 `config.toml` 不會被改寫換行而每次都變。
- **exclude 檔的處理：** 先寫 exclude 再寫專案檔（失敗時不會有沒被排除的檔案）；移除我們的區塊後即使檔案空了也保留（可能原本就是使用者的，git 把空檔當沒有）。`CLAUDE.md` 是指向 `AGENTS.md` 的 symlink 時，只要 Codex / Antigravity 還用一般模式，就不移除那一段。使用者 `developer_instructions` 那行的行尾註解保留。
- **hook 的識別：** 我們加的 hook 項目，`command` 就是 `llm-bridge guidance`。`init` 只增刪這一項，使用者自己的其他 hook 和設定保留；`SessionStart` 在 resume / clear / compact 也會觸發，所以說明會在每次這些時刻重新注入，這是預期行為。
- **新子命令 `llm-bridge guidance`：** 把 `markdown::guidance()` 印到 stdout，沒有其他輸出，結束碼 0。
- **模式切換：** 每次 `init` 只留下一種形式的說明。從一般模式改跑 `--local`（或反過來）時，先移除另一種形式的說明（`CLAUDE.md` / `AGENTS.md` 的段落，或 SessionStart hook、`developer_instructions`、`.agents/rules/llm-bridge.md`），避免同一份說明被載入兩次。
- **`uninit`：** 不需要旗標，兩種形式都清；`.agents/rules/` 底下只刪 `llm-bridge.md`，資料夾空了才刪。

## 動手前要先驗證（spike）

這幾件事目前只有文件或 agent 自述當依據，實作前要各實測一次：

1. Antigravity：`.agents/rules/llm-bridge.md` 被列入 `.git/info/exclude` 之後，`agy` 還讀不讀得到。Antigravity 自己的回答提醒過，檔案存取可能尊重 git 忽略清單，所以這一項必須實測。
2. Claude Code：被 exclude 的檔案是否還會載入。（結果：`CLAUDE.local.md` 不會，所以改用 SessionStart hook，見「驗證結果」。）
3. Codex：`developer_instructions` 的內容有被送進 session，並且不影響原本的 `AGENTS.md`。

若第 1 項失敗，Antigravity 在 `--local` 下不寫說明，只在輸出裡提醒「這個 client 在 local 模式下沒有委派說明」，仍不去動 `AGENTS.md`。第 2、3 項失敗則回頭修改這份設計（第 2 項已因此改了設計）。

## 其他做法（沒採用）

- **Claude Code 用 `CLAUDE.local.md` 或 `.claude/rules/`：** 實測被 git 忽略後讀不到（見「驗證結果」），所以不可行。

- **只做 exclude，`CLAUDE.md` / `AGENTS.md` 照寫：** 最簡單，但這兩個檔案常常已被追蹤，段落會直接出現在 diff 裡，達不到「完全乾淨」。
- **把說明全部搬進 server 的 `instructions`：** 兩份說明（server 的簡短版和 md 段落）會合而為一，但它同時改變一般模式的行為，三個 client 都要重新驗證會不會照做，風險和範圍都比這次要的大。

## 留給實作者決定

- `--local` 的旗標名稱之外的輸出格式（沿用現有的 created / updated / unchanged 列表，新增 exclude 一行即可）。
- Codex `developer_instructions` 在使用者已經自己寫了一段時，標記區塊放在前面還是後面（保持現有內容不動即可）。
- 測試：沿用 `src/init/mod.rs` 現有的暫存目錄測試風格，覆蓋「local 之後 `git status` 乾淨」「uninit 還原」「已追蹤檔案警告」「模式切換」。

## 文件

- README「在專案裡啟用」那一節的檔案表加一欄 local 模式的位置，並補一段「完全乾淨」的說明和已追蹤檔案的限制。

## 驗證結果（2026-12-02，Claude Code 2.1.334、agy、codex，scratch repo，檔案都已在 `.git/info/exclude`、`git status` 為空）

| Client | 做法 | 結果 |
|---|---|---|
| Antigravity | `.agents/rules/llm-bridge.md`（`trigger: always_on`）被 exclude | **通過**：答得出暗號 |
| Claude Code | `CLAUDE.local.md` 被 exclude | **失敗**：連跑 3 次都答 UNKNOWN。對照：沒 exclude 時答對；改放 `.gitignore`、改成不加斜線的 exclude 條目，仍然失敗；`CLAUDE.md` 在同樣的 `-p` 流程下答對。結論：這個版本的 Claude Code 讀不到被 git 忽略的 `CLAUDE.local.md` |
| Claude Code | `.claude/rules/llm-bridge.md` 被 exclude | **失敗**（UNKNOWN） |
| Claude Code | excluded `.claude/settings.local.json` 裡的 SessionStart hook（`command` 為 `cat <檔案>`） | **通過**：stdout 是純文字，或是 `{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"…"}}` 兩種都答對（第一次測試用 `echo` 帶 JSON，Windows 引號壞掉才失敗）。採用純文字 stdout，最簡單 |
| Codex | `developer_instructions` | **部分通過**：用 `-c developer_instructions=...` 答對（key 有效）；AGENTS.md 並存正常。專案檔 `.codex/config.toml` 的路徑因為沒辦法在不動全域設定的前提下把 scratch repo 設為 trusted，沒有端到端驗證 |
