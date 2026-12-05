# QuotaMaestro 升级验收矩阵

> **当前状态（2026-12-05）：本页的 1.11.2 / 1.11.3 候选、草稿及放行顺序是历史记录，不是待执行的发布步骤。** 旧仓库 [v1.11.2](https://github.com/SeptYagu/codex-usage-overlay/releases/tag/v1.11.2) 与新仓库 [v1.11.3](https://github.com/SeptYagu/quota-maestro/releases/tag/v1.11.3)（及后续 `v1.12.0`）均已公开。项目现已采纳 Option A，永久保留 `%LOCALAPPDATA%\CodexUsageOverlay` 与既有兼容身份，不再规划独立的数据目录迁移版 M / M′；详见[数据目录与兼容身份决议](data-root-decision.md)。原生安装、升级和重启项目仍为历史未验记录，不得按通过处理。

## 旧公开版样本（2026-11-29）

| 用途 | 版本与源码提交 | 发布时间（UTC） | 实际发布的 Windows 架构 | 发布清单 | 校验文件 |
| --- | --- | --- | --- | --- | --- |
| 最新正式版 | [`v1.11.1`](https://github.com/SeptYagu/codex-usage-overlay/releases/tag/v1.11.1) · `06482df9c771edc484ca87560fbc5878d14e912a` | 2026-11-29 02:19:31 | x64、ARM64 | [latest.json](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.1/latest.json) | [SHA256SUMS.txt](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.1/SHA256SUMS.txt) |
| 最近预览版 | [`v1.11.0-preview.2`](https://github.com/SeptYagu/codex-usage-overlay/releases/tag/v1.11.0-preview.2) · `d78afa5993f96e2b8f1e63fc9ada074f3eeaee47` | 2026-11-27 06:58:26 | x64、ARM64 | [latest.json](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.0-preview.2/latest.json) | [SHA256SUMS.txt](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.0-preview.2/SHA256SUMS.txt) |
| 较早正式版，用于跳版 | [`v1.10.0`](https://github.com/SeptYagu/codex-usage-overlay/releases/tag/v1.10.0) · `968c1909c492bcc1ca16614609b0c51bfc4d10a3` | 2026-11-24 03:57:43 | x64 | [latest.json](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.10.0/latest.json) | [SHA256SUMS.txt](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.10.0/SHA256SUMS.txt) |
| ARM64 适用范围起点 | [`v1.10.1-preview.1`](https://github.com/SeptYagu/codex-usage-overlay/releases/tag/v1.10.1-preview.1) · `c6580c8a76b6639ec86ff15b23ce3f47150ecd33` | 2026-11-25 18:57:13 | x64、ARM64 | [latest.json](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.10.1-preview.1/latest.json) | [SHA256SUMS.txt](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.10.1-preview.1/SHA256SUMS.txt) |
| ARM64 首个正式版，用于跳版 | [`v1.10.1`](https://github.com/SeptYagu/codex-usage-overlay/releases/tag/v1.10.1) · `3536ff711f0f201a0f78b65259ef38338866b0ca` | 2026-11-27 01:09:40 | x64、ARM64 | [latest.json](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.10.1/latest.json) | [SHA256SUMS.txt](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.10.1/SHA256SUMS.txt) |

- 旧仓库[正式通道入口](https://github.com/SeptYagu/codex-usage-overlay/releases/latest/download/latest.json)实际返回 `1.11.1`，与该 tag 的清单字段一致。旧仓库[预览通道入口](https://api.github.com/repos/SeptYagu/codex-usage-overlay/releases?per_page=30)也包含正式版，算法会优先选择语义版本更高的 `1.11.1`。用预览版启动一次正式通道、再启动一次含预览通道，可覆盖预览客户端跳到稳定桥接版的行为。新仓库此时无 Release。
- `v1.11.1`、`v1.11.0-preview.2`、`v1.10.1`、`v1.10.0` 的 21 个程序包已下载。每个包的文件长度、SHA-256、清单 URL 和 `.sig` 一致。用源码内置公钥校验了包内容和 Minisign 受信任注释，各更改 1 字节后均验签失败。四个 tag 和新仓库基线的 Minisign 公钥包一致，SHA-256 为 `b77f4aba4a91140e55d2ea953f41941b8236b18db882dc1d7613dd1ff8b33c81`，公钥 ID 为 `0CFA38F145C3FAF8`。对应的四个 DSH 适配层包也通过发布 SHA-256 校验。
- 用 Windows Installer 只读打开上述七份 MSI：产品名均为 `codex-usage-overlay`，UpgradeCode 均为 `{11409595-8169-536D-B99D-59B7831A5755}`。产品版本分别为 `1.10.0`、`1.10.1`、`1.11.0.2`、`1.11.1`。七个便携 ZIP 均包含 `CodexUsageOverlay.exe`、`CodexUsageUpdater.exe`、`claude-usage-bridge.exe`、`antigravity-usage-bridge.exe`、`README.md`、`README.en.md`，且各 EXE 的 PE machine 与下载架构一致。
- 旧公开仓库的迁移基线 `6fc21e8` 与新仓库样本矩阵提交 `f0b7868` 的 x64、ARM64 Windows CI 均成功。新仓库基线 `9510086` 的运行被后续提交取代而取消。 [旧仓库 Windows CI](https://github.com/SeptYagu/codex-usage-overlay/actions/runs/46322548718) · [新仓库 Windows CI](https://github.com/SeptYagu/quota-maestro/actions/runs/46325121335)

## 历史两跳安装验收

当时的计划版本为 `1.11.2`（旧仓库稳定桥接）→ `1.11.3`（新仓库首发），现在均已公开。复测时重新解析两个已发布清单，并以源码应用版本和 MSI 实际 `ProductVersion` 验证排序。下表每行需独立回放正式和预览检查。真实安装及每次重启结果保存在该行对应的验收记录中；这些历史样本不能替代未来 M / M′ 的验收。

| 用例 | 形态 | 最新正式旧样本 | 预览旧样本 | 跳版起点 | 目标版本 | 预期 | 产物／模拟／原生实测 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| X-N | x64 NSIS | [1.11.1](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.1/codex-usage-overlay_1.11.1_x64-setup.exe) | [1.11.0-preview.2](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.0-preview.2/codex-usage-overlay_1.11.0-preview.2_x64-setup.exe) | 1.10.0 | 1.11.2 → 1.11.3 | 原目录内升级，一条卸载项 | 旧包通过／打包和下载验签夹具通过／待测 |
| X-M | x64 MSI | [1.11.1](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.1/codex-usage-overlay_1.11.1_x64_en-US.msi) | [1.11.0-preview.2](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.0-preview.2/codex-usage-overlay_1.11.0-preview.2_x64_en-US.msi) | 1.10.0 | 1.11.2 → 1.11.3 | 原目录内升级，沿用 UpgradeCode，一条卸载项 | 旧包通过／打包夹具通过／待测 |
| X-P | x64 便携 | [1.11.1](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.1/CodexUsageOverlay-v1.11.1-Windows-x64.zip) | [1.11.0-preview.2](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.0-preview.2/CodexUsageOverlay-v1.11.0-preview.2-Windows-x64.zip) | 1.10.0 | 1.11.2 → 1.11.3 | 原目录内由助手替换，随后启动同一文件名 | 旧包通过／打包夹具通过／待测 |
| A-N | ARM64 NSIS | [1.11.1](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.1/codex-usage-overlay_1.11.1_arm64-setup.exe) | [1.11.0-preview.2](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.0-preview.2/codex-usage-overlay_1.11.0-preview.2_arm64-setup.exe) | 1.10.1 | 1.11.2 → 1.11.3 | 原生 ARM64、原目录内升级，一条卸载项 | 旧包通过／打包夹具通过／待测 |
| A-M | ARM64 MSI | [1.11.1](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.1/codex-usage-overlay_1.11.1_arm64_en-US.msi) | [1.11.0-preview.2](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.0-preview.2/codex-usage-overlay_1.11.0-preview.2_arm64_en-US.msi) | 1.10.1 | 1.11.2 → 1.11.3 | 原生 ARM64、沿用 UpgradeCode，一条卸载项 | 旧包通过／打包夹具通过／待测 |
| A-P | ARM64 便携 | [1.11.1](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.1/CodexUsageOverlay-v1.11.1-Windows-arm64.zip) | [1.11.0-preview.2](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.0-preview.2/CodexUsageOverlay-v1.11.0-preview.2-Windows-arm64.zip) | 1.10.1 | 1.11.2 → 1.11.3 | 原生 ARM64、原目录内由助手替换并启动 | 旧包通过／打包夹具通过／待测 |

跳版包的精确下载地址与对应平台键见上表的 tag 清单。`v1.10.0` 的 x64 和 `v1.10.1` 的 ARM64 跳版包已下载验签。

`X-N` 在 Windows x64 用仓库锁定的 `tauri-plugin-updater 2.13.0`、内置公钥及 `requireSignedVersion=true` 做了下载验签回放。回环服务把公开 `1.11.1` 提供给版本为 `1.10.0` 的模拟客户端。原 NSIS（SHA-256 `1040f7294f2466851a8b2c889ebfd169e263935f5fd5353715b91bd0fbfcc4f5`）通过验签。包内容改动一个字节后返回 `Minisign`。把原包及签名在清单中标成 `1.11.2` 时返回 `SignedVersionMismatch`。夹具停在下载验签阶段，原生安装和两跳仍待实测。 [公开清单](https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.1/latest.json)

`X-P` 已在独立临时目录运行从签名 `v1.11.1` x64 ZIP 提取的更新助手。助手把提取出的 `v1.10.0` 主程序替换成 `v1.11.1`，替换后哈希与目标一致。重启分支使用测试程序验证进程启动和参数转交。取得迁移草稿后，又用三个签名 ZIP 执行 `1.11.1 → 1.11.2 → 1.11.3` 助手回放。首跳使用旧参数和旧客户端的桥接暂存顺序，第二跳使用新暂存参数。每次复核了主程序、更新助手及两个桥接的哈希，夹具数据文件保持原样。两跳都选用退出时更新模式。应用重启、设置与历史的实际连续性仍在原生矩阵待验。

现行候选的便携助手在接受新版启动后才替换 Claude 和 Antigravity 桥接。Windows x64 以编译所得助手在独立目录直接回放旧参数、启动成功、启动失败和桥接文件被占用四种情况。启动失败时保留旧助手及两个桥接，主程序回滚。旧参数仍可完成替换。桥接缺失或被占用时保留已有文件。已发布的旧客户端仍按自身流程暂存首跳更新。应用内两跳及设置和历史的连续性留待安装矩阵验证。 [便携助手和回归](../src-tauri/src/bin/portable_updater.rs)

### 独立 Windows 环境与证据

1. 在可快照恢复的 x64 和 ARM64 Windows 环境中为每个形态安装旧样本。在快照记录写下用例 ID、应用和系统架构、安装路径、Windows 卸载项、启动项、Tauri 应用身份、`%LOCALAPPDATA%\CodexUsageOverlay` 的文件列表、便携包内部条目。保留基线快照。主机的现有用户配置不用于安装演练。
2. 预置易辨识且无敏感信息的窗口位置、主题、保护阈值、记录过的两段额度历史和一个开机启动项。在测试配置中建立 Claude／Antigravity 钩子及 DSH 连接。记录桥接版本、钩子条目数量和脱敏连接结果。凭据及含认证数据的快照留在测试环境。
3. 每次升级分别记录发现的 tag、清单和平台键、下载地址、文件 SHA-256、签名结果、安装日志和重启后的应用版号。与基线对比卸载项和启动项数量、配置及历史、钩子及 DSH 连接。另在隔离下载入口测试损坏签名和后续一次更高版本发现。ARM 主机上的 x64 仿真用例记录为 x64。
4. 用 `用例 ID / 起始 tag / 通道 / 跳次` 命名证据并在矩阵补链接。打包夹具通过只覆盖标签、签名结构、架构与合并校验。真实安装、用户数据连续性和迁移候选的应用层签名拒绝须另行取证。

首次采样在 x64 Windows 开发主机完成，尚未配置可复原的独立 Windows 快照或 ARM64 环境。原生栏仍待验，分发门槛见[实施计划](implementation-plan.md)及[发布流程](../RELEASING.md)。

## 桌面品牌与现有功能

设置标题、更新通知和保护提示覆盖英语、简体中文、繁体中文、俄语。主窗和托盘等待状态使用 QuotaMaestro。初次运行按所选来源显示连接状态。Windows 安装列表、文件名、数据目录和桥接标识的兼容说明见[中文版使用指南](../README.md)和[英文版使用指南](../README.en.md)。

| 来源 | 预测与额度 | 当前保护及可用证据 |
| --- | --- | --- |
| Codex | 5 小时消耗估算。每周显示剩余量、重置与历史。 | 已启用时向符合条件的活动会话发出协作式暂停请求。桌面桥接可确认请求已接受。模型是否停下需要进一步确认。保留当前会话的手动继续入口。 |
| Claude Code | 额度来源报告有效的 5 小时记录时可估算。每周显示剩余量、重置与历史。 | 已安装并启用钩子时拦截下一条提示或工具调用。钩子报告实际拦截次数和时间。 |
| Antigravity | 按所选有效池使用 5 小时记录；窗口显示取决于池报告的字段。 | 已安装并启用钩子时拦截下一次模型调用。钩子报告实际拦截次数和时间。 |
| DSH Codex 订阅 | 同账号的有效 5 小时记录可用于估算。每周显示剩余量、重置与历史。 | 只为用户绑定的 DSH 会话请求暂停。适配层报告请求已接受。任务是否停止需要进一步确认。 |

预测回放使用[消耗估算测试](../src-tauri/src/codex/burn_rate.rs)及[算法对照样本](../src-tauri/src/codex/burn_rate/shadow_tests.rs)，覆盖旧状态、样本过期或缺失、换号、跨窗口以及异常回退。[配置回放](../src-tauri/src/config.rs)核对旧配置反序列化和偏好保留。[保护状态测试](../src-tauri/src/pause_control/status.rs)核对过期读数与暂停请求回执。 [设置渲染](../src/components/SettingsView.test.tsx)与[通知文案测试](../src-tauri/src/commands/settings.rs)核对四种语言的标题及版本通知。原生窗口、托盘和通知中心留待独立 Windows 环境取证。

本机 x64 通过前端构建、234 个前端测试、469 个 Rust 测试（5 个保持忽略）、16 个 DSH 适配层测试、Claude 续期子进程回归及 Windows 打包回归夹具。品牌提交 `e50b777` 的 x64、ARM64 Windows CI 通过。 [Windows CI](https://github.com/SeptYagu/quota-maestro/actions/runs/46325768546)

## 历史桥接构建与放行顺序

以下记录当时的构建和发布设想；草稿与入口状态已变化，不得作为当前发布指令。

| 发布 | 发布仓库 | 应用版本 | 应用稳定和预览的检查仓库 | 清单内包的下载仓库 |
| --- | --- | --- | --- | --- |
| 桥接包 | [旧仓库桥接分支](https://github.com/SeptYagu/codex-usage-overlay/tree/quota-maestro-bridge) | `1.11.2` | `SeptYagu/quota-maestro` | `SeptYagu/codex-usage-overlay` |
| 后续首发 | `SeptYagu/quota-maestro` | `1.11.3` | `SeptYagu/quota-maestro` | `SeptYagu/quota-maestro` |

本机两仓库的清单生成、完整六平台合并、签名文件和清单字段一致、错误仓库拒绝、运行时预览筛选与草稿发布保护均已通过回放。路径变更后 Rust 工作区 470 个测试通过，5 个测试保持忽略。正式和预览入口、签名公钥及安装身份需在两份签名发布包上再核对。代码、历史版本和安装数据处理见[实施计划](implementation-plan.md)。

两套发布流程在上传前用对应源码配置的更新公钥验证全套六个安装包和便携包。验签通过后再比较经过认证的签名版本、清单版本与源码版本。本机用公开 `1.11.1` 的六个包和签名验证了这一步。改动包内容、替换清单签名、错配架构文件和使用不同公钥的样本均被拒绝。预览版被标成正式版、受信任注释被改动和签名缺少版本字段的回归也通过。 [验签器](../src-tauri/crates/release-verifier/src/main.rs) · [发布工作流](../.github/workflows/release.yml)

验签改动已进入新仓库 `main@e0668da` 与旧仓库 `quota-maestro-bridge@1d701b6`。两份提交的 Windows x64 和 ARM64 CI 均通过。本机 Rust 工作区分别通过 484 和 473 个测试，两边的前端构建、测试和发布夹具也通过。 [新仓库 Windows CI](https://github.com/SeptYagu/quota-maestro/actions/runs/46340568041) · [桥接分支 Windows CI](https://github.com/SeptYagu/codex-usage-overlay/actions/runs/46340834421)

已经对比两仓库的 57 个 tag 引用，全部一致。候选应用版本为 `1.11.0-preview.2 < 1.11.1 < 1.11.2 < 1.11.3`，对应 WiX 数值为 `1.11.0.2 < 1.11.1 < 1.11.2 < 1.11.3`。两个候选沿用正式旧版的 Tauri 产品名、应用标识和更新公钥。

| 初次诊断构建源码 | 推送位置 | Windows CI |
| --- | --- | --- |
| 桥接 `1.11.2` · [`8457320`](https://github.com/SeptYagu/codex-usage-overlay/commit/8457320b8af3b1a6195b5bf9f55e8ce6c565a97c) | 旧仓库 `quota-maestro-bridge` | [x64、ARM64 通过](https://github.com/SeptYagu/codex-usage-overlay/actions/runs/46327171236) |
| 首发 `1.11.3` · [`b2691ed`](https://github.com/SeptYagu/quota-maestro/commit/b2691edbb0e210171b8ff5abc673d5371355404b) | 新仓库 `main` | [x64、ARM64 通过](https://github.com/SeptYagu/quota-maestro/actions/runs/46327092184) |

两份候选均在本机通过 234 个前端测试和 470 个 Rust 测试（5 个保持忽略）。本机离线诊断生成了两个版本的 x64 MSI 与 NSIS。MSI 的 `ProductVersion` 分别为 `1.11.2` 和 `1.11.3`，产品名、UpgradeCode 和 6 条安装目录记录与已签名的 x64 正式版 `1.11.1` 一致。诊断构建为无签名调试包。正式签名资产与应用内升级结果仍待验。

便携更新修复已合入新仓库 `main@413516a` 和旧仓库 `quota-maestro-bridge@86f6423`，两边的 Windows x64 和 ARM64 CI 均通过。本机新仓库通过 241 个前端、494 个 Rust 自动测试，桥接仓库通过 234 个前端、475 个 Rust 自动测试，两个发布夹具均通过。新仓库一次本地 DSH 回放失败，源文件未改动的全量重跑通过，两项 Windows CI 未复现。 [新仓库 Windows CI](https://github.com/SeptYagu/quota-maestro/actions/runs/46374401238) · [桥接分支 Windows CI](https://github.com/SeptYagu/codex-usage-overlay/actions/runs/46374697525)

1. 2026-11-30 在本机用原 Tauri 私钥签名测试文件。旧正式版 `v1.11.1` 的内置公钥通过验签，公钥包 SHA-256 与样本基线一致。新仓库源码和桥接源码均内置同一公钥。已用 GitHub CLI 将验证过的原私钥配置到新仓库，并核对两个仓库的 Actions 均存在 `TAURI_SIGNING_PRIVATE_KEY`。两个发布工作流的签名资产仍需逐一验签。
2. 旧仓库及新仓库的待签源码均以各自的 `main` 通过 x64、ARM64 Windows CI 为准。旧仓库先在桥接分支预检，准备放行源码后快进至 `main`。确认通过后使用完整 SHA 创建对应草稿及 tag。按 [RELEASING.md](../RELEASING.md) 构建，两边分别核对六个包、六个签名、合并清单、校验文件和 DSH 适配层。可先用隔离入口访问受保护的草稿资产，按矩阵演练。
3. 先公开新仓库后续版本，复核其 `releases/latest`、预览 API、资产和签名。旧仓库的桥接草稿保持私有，待安装矩阵、生产影响和授权核对后，再把桥接版本标为旧仓库最新正式版。旧仓库长期保留桥接资产。
4. 生产切换后检查新旧通道分别指到正确的 tag，补一次后续更新发现证据。发现数据或安装身份异常时暂停扩大分发，对已安装版本准备更高的修复版。

### 签名草稿与下载验签（2026-11-30）

| 草稿 | 对应源码 | Windows 源码 CI | 签名发布工作流 |
| --- | --- | --- | --- |
| 旧仓库 `v1.11.2` | `86f64231523c4d8e453717f93feb9702163746f4` | [旧仓库 main，x64、ARM64](https://github.com/SeptYagu/codex-usage-overlay/actions/runs/46375585338) | [旧仓库签名构建](https://github.com/SeptYagu/codex-usage-overlay/actions/runs/46376458159) |
| 新仓库 `v1.11.3` | `413516a3a11b9e2a8455c0c476cb27b7ef23c1dc` | [新仓库 main，x64、ARM64](https://github.com/SeptYagu/quota-maestro/actions/runs/46374401238) | [新仓库签名构建](https://github.com/SeptYagu/quota-maestro/actions/runs/46375249572) |

从两个草稿分别下载了 15 项附件。用各 tag 的内置原公钥分别核对六个平台的包内容、签名和签名里的版本。每份清单的包地址都指向自身发布仓库。每组复算了六个更新包和 DSH 适配层的七个 SHA-256。四份 MSI 的产品名和 UpgradeCode 延续旧样本，版本准确。四个便携 ZIP 的文件名和四个 EXE 的 PE 架构通过复核。

两跳回环以各来源版本实际的更新器配置和锁定的 `tauri-plugin-updater 2.13.0` 运行。首跳覆盖 `1.11.1` 和 `1.11.0-preview.2` 的各六种包型，以及 `1.10.0` x64 和 `1.10.1` ARM64 的各三种跳版包型。第二跳覆盖桥接版到新仓库的六种包型。24 项均成功下载验签，单字节改动及把真实包标成更高版本的回执均被拒绝。应用内发现及安装需要独立 x64 和 ARM64 测试环境。

（2026-11-30 当时记录）两个 Release 仍为草稿。匿名复查时，旧稳定清单仍返回 `1.11.1`，旧预览 API 未列出桥接草稿。新稳定清单返回 HTTP 404，新预览 API 为空。（现均已公开，见文首说明。）

### 本机可复测与交接

- 本机 x64 Windows 可完成源码构建、回放、发布夹具、真实旧版验签和包结构核对。原生升级需可快照的独立 x64 与 ARM64 Windows 环境，按本页六个用例留存证据。
- 本机发现 Codex CLI `0.171.0-alpha.13.2`，可做无订阅消耗的桥接与回放检查。现有暂停回执只能证明请求被接收，原会话确认和自动继续还需授权测试会话。Windows 命名管道、账户及来源级边界见[实施计划](implementation-plan.md)。
- 本机 PATH 未发现 `agy`，Claude Code 为 `2.1.152`，低于计划所需的状态栏 `prompt_cache` 字段版本。M4 的原会话投递和服务端额度验证、M5 的真实缓存样本与保温对照，需要具备相应版本和授权订阅的环境。[周窗口投递要求](weekly-reset-target-session-message-requirements.md) · [Claude 缓存要求](anthropic-cache-keeper-requirements.md)
