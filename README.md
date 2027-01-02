# QuotaMaestro · 额度指挥家（原 Codex Usage Overlay）

[![GitHub Release](https://img.shields.io/github/v/release/SeptYagu/quota-maestro?color=3b82f6&logo=github)](https://github.com/SeptYagu/quota-maestro/releases/latest)
[![CI](https://github.com/SeptYagu/quota-maestro/actions/workflows/ci.yml/badge.svg)](https://github.com/SeptYagu/quota-maestro/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-10b981.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/Platform-Windows-0078D6?logo=windows)](https://github.com/SeptYagu/quota-maestro/releases/latest)

简体中文 · [English](README.en.md)

一个始终置顶的 Windows 小悬浮窗，显示 AI 编程工具还剩多少额度。支持 **Codex**、**Claude Code**、**Antigravity**、**MiniMax Code** 和 **DSH Codex 订阅**，显示 5 小时和每周剩余额度、重置倒计时、消耗速度和用量历史，并可在额度耗尽前暂停或拦截请求。

## 功能

- **剩余额度一目了然**：按颜色区分 5 小时和每周剩余百分比，显示重置倒计时、可选的消耗速度（%/h），以及来源提供的余额。
- **同时监控多个来源**：所有已启用的来源都在后台监控。点击来源图标切换，或让浮窗自动轮播。
- **额度不足时保护**。开启后，Codex、MiniMax Code 和 DSH 会自动向符合条件的活动会话发送协作式暂停请求。Claude Code 和 Antigravity 通过钩子拒绝新请求。各来源阈值独立设置。
- **重置通知**：每个额度可单独提醒，使用 Windows 提示音或自选音频文件。
- **用量历史**：时间折线、每日消耗和历次额度窗口，只保存在本机。
- **浮窗贴边与鼠标穿透**：可贴边收成两条细额度条，也可让点击传到下方窗口。
- 支持简体中文、繁体中文、英文和俄文。

## 安装

从 QuotaMaestro 的[发布页](https://github.com/SeptYagu/quota-maestro/releases/latest)下载 NSIS 安装程序（`-setup.exe`）、MSI 安装包或便携 ZIP：

- `x64` 适用于常见的 Intel/AMD 电脑，`arm64` 适用于 Snapdragon 等 ARM 电脑。
- 全新 NSIS 默认安装到 `%LOCALAPPDATA%\Programs\QuotaMaestro`，MSI 默认安装到 `%ProgramFiles%\QuotaMaestro`。原地升级沿用已注册的路径。
- 便携版解压后运行 `QuotaMaestro.exe`。原来的 `CodexUsageOverlay.exe` 是兼容入口。
- `SHA256SUMS.txt` 包含全部安装包的校验值。

需要 Windows 10 或 11、WebView2，以及至少一个已安装并登录的受支持来源。

**更新**：有新版本时托盘菜单会提示，点击状态行即可安装。可在设置 → 通用中开启自动检查，以及在退出时自动安装更新；开启“更新时包含预览版”可同时收到预览版。每个副本只更新到同一架构的安装包；在 ARM 电脑上已安装 x64 版时，安装一次 ARM64 版即可改用原生版本，设置和历史都会保留。

**便携版更新**会保留旧程序以便回滚，并在新版本成功启动后自动清理旧备份和暂存文件。若检测到当前程序属于 MSI 安装，会阻止便携更新覆盖它。

**设置与历史**会从常见的写入中断中恢复。应用会保留无法读取、已损坏或由更新版本创建的 `settings.json`，避免用默认设置覆盖。用量历史会跳过上次退出时未写完的记录。

**兼容性**方面，QuotaMaestro 永久沿用 `%LOCALAPPDATA%\CodexUsageOverlay` 数据目录以及原有钩子和桥接标识，已有设置、历史和连接继续使用同一目录。

## 使用浮窗

- 左键**拖动**浮窗；**右键**打开菜单：刷新、设置、用量历史、隐藏、退出。
- **托盘图标**：左键显示或隐藏浮窗，右键打开托盘菜单。图标是当前来源的额度环，悬停提示显示具体数值。
- 点击浮窗开头的图标**切换来源**。“自动轮播额度”（设置 → 额度轮播）每 3–30 秒轮换所选来源，鼠标悬停或操作时暂停。
- **自动贴边隐藏**开启时，已在屏幕外边缘的浮窗立即收起，即使开启了鼠标穿透也无需重新拖动。还可以将浮窗拖到外边缘收起。多屏之间的接缝不会触发收起。关闭鼠标穿透后，悬停可展开。
- **贴边额度条**收起后继续轮播。开启轮播和“显示来源图标”时，图标随来源切换，竖条下方、横条左侧显示。可另行开启 10% 刻度。完全隐藏浮窗时暂停轮播。
- **鼠标穿透悬浮窗**：鼠标操作落到浮窗下方的窗口；可随时从托盘菜单关闭。
- **外观**可在设置 → 浮窗中调整，包括“分组胶囊”和“指标堆叠”布局、100%–250% 缩放、背景透明度、余额和消耗速度的显示。

### 切换主题

打开 **设置 → 浮窗 → 外观 → 主题**。默认的 **跟随 Windows** 使用系统的默认应用模式。选择 **浅色** 或 **深色** 可固定外观。

切换会立即应用到悬浮窗、设置、用量历史和托盘菜单，也会改变设置和用量历史的标题栏。重新启动后会保留选择。

主题选项在 `v1.11.1` 之后加入。可在[版本历史](CHANGELOG.md)中查看发布状态。

## 设置

从托盘或浮窗右键菜单打开设置。左侧边栏先是应用级页面：

- **通用**：语言、开机自启和更新。
- **浮窗**：外观、显示内容和行为。
- **额度轮播**
- **用量历史**

然后每个来源一页，分为四节：

- **监控**：开关、连接和刷新间隔。
- **保护**：暂停或拦截阈值。
- **显示**：为每个来源选择要显示的额度窗口。5 小时消耗速度估算，可选经典、加权或个性化（实验性）。估算需要新鲜、连续的额度样本。每周额度显示剩余量、重置时间和历史。
- **通知**：重置提醒和提示音。

改动即时生效。

### 为每个来源选择额度窗口

打开 **设置 → 对应来源 → 显示 → 额度显示**。浮窗、贴边额度条和托盘跟随当前显示的来源，自动轮播时也会切换。Antigravity 只显示当前额度池的读数，历史记录仍保留旧版 Argon 数据。

| 同时显示 | 仅 5 小时 | 仅每周 |
| --- | --- | --- |
| ![同时显示](docs/quota-display/both.png) | ![仅 5 小时](docs/quota-display/fiveHourOnly.png) | ![仅每周](docs/quota-display/weeklyOnly.png) |

新安装默认使用**自动**。首次取得有效读数前显示两个占位符，之后按来源实际提供的额度显示。如果一项读数消失而另一项仍可用，前两次有效刷新保留缺失项，第三次仍缺失时隐藏，恢复后立即显示。两项都缺失时保留原布局。刷新失败时保留上一次读数。

选择**同时显示**、**仅 5 小时**或**仅每周**可固定布局。选中的额度缺失时，悬停提示会显示另一项可用的读数。斜纹和 `--%` 表示数据未知，红色端点和 `0%` 表示额度耗尽。只有重置时间未知时，倒计时才显示 `--h --m`。

**只有周额度的订阅**。本机 Codex 和 DSH 会优先显示有效的周额度，即使此前选择了“仅 5 小时”。同时采信实际窗口和套餐信息。GPT Pro 的空白 5 小时占位不会触发“需要注意”，有效的 5 小时读数仍会参与保护。读数过期、账号不明和投递失败仍会提示。

升级时，原来开启“显示 5 小时额度”的用户会为每个来源保留**同时显示**，关闭的用户保留**仅每周**。显示方式不影响监控、保护、通知或历史记录。

## 来源

### Codex

通过本机 Codex 应用的 `app-server`（`account/rateLimits/read`）读取额度。不读取或保存 `auth.json`，不修改 Codex 安装文件。会在 `PATH`、CLI 和 Microsoft Store 版中查找 Codex；如在其他位置，可设置 `CODEX_CLI_PATH`。

“额度不足时暂停 Codex”默认关闭。5 小时或周额度达到阈值（默认 5% 和 2%）时，系统自动查找当前账号下正在运行的会话，逐个复核并请求暂停，无需勾选。接近阈值时每 15 秒检查一次。两种暂停文案可分别编辑。请求被接收后，仍需确认任务是否已经停止。

### Claude Code

1. 在 Claude 页面点击“连接 Claude Code”。这会把附带的 `claude-usage-bridge.exe` 注册为 Claude Code 的状态栏，并在 `~/.claude/settings.json`（遵循 `CLAUDE_CONFIG_DIR`）中添加两个钩子。原文件会备份一次为 `settings.json.codex-overlay.bak`；原有状态栏通过助手继续显示，“断开连接”会恢复它。
2. 之后，只要使用**终端 `claude` CLI**（Claude Code 2.1.80 或更高版本，Pro 或 Max 套餐），额度就会更新。接收这些状态栏读数时，浮窗无需读取 Claude 凭据或联网。
3. 如需在使用桌面版或 IDE 扩展时也能读取，开启“使用 Claude 登录实时读取额度”。浮窗常规轮询最多每分钟请求一次 Claude Code `/usage` 背后的接口，使用终端 CLI 保存在 `~/.claude/.credentials.json` 中的登录。登录窗口关闭或成功续期后，可额外立即重读一次。开关实时读取不会重置请求或续期的等待时间。令牌每次请求时读取，不会保存、记录或发送到其他地方。该接口未公开，可能变化。桌面版的登录不会共享，请先在终端用 `claude` → `/login` 登录一次。

Claude Code 会自行续期登录。浮窗发现登录已过期时，会请 Claude Code 续期（运行 `claude plugin list`，必要时再运行 `claude doctor`，最多每十分钟一次），不消耗额度，浮窗也从不写入凭据。每次登录还有一个在登录时设定的最终截止时间，过期后只能重新 `/login`：浮窗会提前约三天提醒；过期后在浮窗上显示琥珀色标记、调暗上次读数，并弹出通知提示运行 `/login`。Claude Code 自己结束登录时（凭据中记录 `loginEnded`，例如到达时限），浮窗会直接按登录已过期提示，不再尝试续期。

需要重新登录时，“Claude Code 连接”下方会出现“打开登录窗口”按钮：它在单独的控制台窗口中运行 `claude auth login`，你在该窗口和浏览器中完成登录。窗口关闭后，浮窗立即重新读取额度。浮窗只启动这个命令，不接触登录内容。

“额度不足时拦截 Claude Code 请求”：任一额度达到或低于阈值时，钩子拒绝新的提问和工具调用，Claude Code 会显示原因。钩子须核对当前账号和组织。身份无法确认时放行，避免旧账号的额度拦截新账号。

卸载前请先断开连接，否则 Claude Code 会继续调用已删除的助手。

Claude 设置可开启**观察提示缓存**。它从已连接的 Claude Code 2.1.251 或更新版本的状态栏读取各会话主对话的缓存状态、预计到期时间和最近一次响应的缓存读写 token。缓存观测只读取本机状态栏数据，不会发送保温消息。

### Antigravity

默认通过 Antigravity CLI（`agy /usage`）实时读取额度。可选择监控额度池：

- 自动：随当前模型切换。
- Gemini
- Argon
- 第三方（Claude / GPT）

“连接 Antigravity”会安装附带的 `antigravity-usage-bridge.exe`，用于从状态栏读取额度并添加 `PreInvocation` 钩子；有了该钩子，“额度不足时拦截 Antigravity 请求”会在达到阈值时阻止新的模型请求。Antigravity 报告 AI Credits 时可一并显示。

### MiniMax Code

在 Windows 国区桌面端登录，打开 **设置 → MiniMax Code → 监控此来源**。首次使用和升级后，这个来源默认关闭。浮窗自动查找桌面端的数据目录，也可用 `MINIMAX_USAGE_DATA_DIR` 指定实际的 `.minimax` 目录。登录到期时，请打开 MiniMax Code 续期。

浮窗沿用 5 小时、每周和余额栏。开启余额显示后，CR 表示购买积分，BCR 表示赠送积分。∞ 表示不限量，这类窗口不会触发重置提醒或暂停。积分明细读取失败时仍会更新额度。

**自动暂停**单独开启。建议先在“保护”下设置阈值和消息，再打开“额度不足时请求暂停 MiniMax Code 会话”。默认在 5 小时剩余 ≤ 5% 或每周剩余 ≤ 2% 时触发，按未取整读数判断。仅 5 小时额度不足时，跳过已识别的 M4 和 DeepSeek V4.1 Flash。若还在运行旧版独立浮窗，请只在一处启用暂停。

- 暂停需要 MiniMax Code 的 Diagnostic Sidecar。QuotaMaestro 只连接本机 `127.0.0.1`，默认端口 `18492`。若已连接，可直接使用。额度监控本身无需此接口。
- 每次低额度期间，对每个符合条件的可见运行中会话至多尝试一次。发送前复核会话和登录，结果不明时请在原会话检查。消息可能消耗额度，若会话刚好结束，消息可能成为下一轮输入。
- 默认消息请会话暂停并安排一次性继续。`{resumeAt}` 表示触发的额度窗口中最晚的重置时间加 1 分钟，使用 UTC。是否暂停和按时继续由 MiniMax Code 会话决定，浮窗不会批准权限、强行终止任务或主动重启客户端。

<details>
<summary>尚未启用本机会话接口时如何配置</summary>

仅在需要暂停、且信任本机其他程序的情况下启用此诊断接口。支持该功能的客户端可在启动前设置以下 Windows 用户环境变量。更改后，在合适的时间重新打开 MiniMax Code 和 QuotaMaestro。

| 变量 | 值 |
| --- | --- |
| `MAVIS_ELECTRON_ENABLE_DIAGNOSTIC_SIDECAR` | `1` |
| `MAVIS_ELECTRON_DIAGNOSTIC_PORT` | `18492` 或自选本机端口 |
| `MAVIS_ELECTRON_DIAGNOSTIC_MANIFEST` | 实际 `.minimax` 目录下 `sidecar-manifest.json` 的完整路径 |

</details>

### DSH Codex 订阅

开启 DSH 监控后，浮窗会寻找运行中的 DSH Desktop，通过其自带 CLI 配置随包适配层，并读取订阅额度。Windows 默认配置下无需手动安装插件或配对。DSH 中有多个订阅账户时，额度轮播逐个显示它们，标为 A1、A2 等，可在设置中关闭。保护和历史只跟随当前活动账户。v1.12.9 起，启用低额度暂停就会保护当前订阅下符合条件的活动会话，重启后重新核验。升级保留开关，旧版勾选列表不再限制保护范围。若只想查看额度，请关闭暂停。详见 [DSH 主动连接与行为边界](docs/dsh-subscription.md) 和[适配层协议](integrations/dsh-bridge/README.md)。

### 周额度重置后发送消息

这项功能默认关闭，与低额度暂停分开设置。本机 Codex 和 DSH 使用专用会话，同一时间只启用其中一个。Antigravity 需要选择已有工作区和会话。切换账号、有效额度池或 CLI 路径后，须重新选择并启用。换周后修改消息不会补发。投递会消耗额度，结果未知时请先检查原会话。

## 用量历史

从托盘菜单、浮窗右键菜单或设置中打开“用量历史”。每个来源显示：

- 最近 24 小时至 90 天的时间折线，可显示剩余或已用额度，并标出重置和无读数时段；
- 每日消耗；
- 历次额度窗口表：已用峰值、是否触及上限、到达上限用时，以及重置时未用的额度。

读数只保存在本机。可在设置 → 用量历史中停止记录、清除历史，或选择保留期限：三个月、六个月、一年或全部保留（默认）。

## 数据与隐私

所有设置和状态保存在 `%LOCALAPPDATA%\CodexUsageOverlay\`，用量历史位于其 `history\` 子目录，每个来源每月一个文件。自定义音效文件保留在你选择的位置。

浮窗不发送遥测数据。以下操作可能联网。

- **本机工具**。浮窗通过本机的 Codex、Antigravity CLI 和 DSH 等工具读取已启用来源的额度。工具本身可能连接各自的服务。开启周激活后，符合条件时会通过相应工具向所选会话发送配置的消息。
- **MiniMax Code** 监控开启后，Rust 后端只读当前桌面登录，向 MiniMax 请求通用额度和可选的积分明细。浮窗不保存登录令牌，也不将其传给前端或本机会话接口。暂停去重文件 `minimax-pause-state.json` 保存登录和会话标识的摘要、额度周期及投递状态。
- **Claude 实时读取**。此选项默认关闭。开启后，浮窗会向 Anthropic 请求用量。
- **应用更新**。默认开启自动检查。自动或手动检查会访问本项目的 GitHub Releases。选择安装或开启自动安装后，还会下载更新包。
- **Antigravity CLI 安装**。打开设置或切换页面不会下载 CLI。点击下载或在失败后点击重试，浮窗才会读取 Google 的官方清单，从 Google Cloud Storage 下载 CLI，并在安装前核验摘要和签名。

## 开发

需要 Node.js 22、当前稳定版 Rust 工具链和 Windows 上的 Tauri 构建依赖。

```powershell
npm ci
npm test
npm run build
cargo test --manifest-path src-tauri/Cargo.toml --workspace --locked
npm run tauri dev
```

推送 `v` 标签后，GitHub 的 **Release overlay** 工作流负责构建、签名和发布。步骤见 [RELEASING.md](RELEASING.md)，版本历史见 [CHANGELOG.md](CHANGELOG.md)。

## 开源协议

[MIT](LICENSE)。来源图标取自 Simple Icons（Claude，CC0）和 LobeHub Icons（OpenAI，MIT），商标归各自所有者。

反馈邮箱：septwind@agent.qq.com
