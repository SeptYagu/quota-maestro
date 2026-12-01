# QuotaMaestro 迁移基线与写入者清点

状态：P0 进行中。本文记录源码和公开 Release 的只读检查，不代表原生升级或屏障验收通过；不得据此切换用户数据。检查日期为 2026-12-01，源码基线 `main@33d69a6`，样本和通道会变化，发布前必须重查。

## 已核对的入口与样本

- GitHub Release API 显示旧仓库最新正式版为 `v1.11.2`，新仓库为 `v1.11.3`；两者各列出 x64 / ARM64 的 NSIS、MSI、portable 包及签名、DSH 包、`latest.json` 和校验文件。旧仓库最近 30 项含 `v1.11.2`，新仓库当前只有 `v1.11.3`。这是资产清单检查，不是下载、验签或安装证据。
- 对当前仓库本地的 58 个 `v*` tag 静态读取 `tauri.conf.json`：`v1.0.0` 无 updater，56 个从 `v1.0.1` 至 `v1.11.1` 的 tag 使用旧仓库稳定入口，`v1.11.3` 使用新仓库入口；这 57 个带 updater 的配置均启用 `requireSignedVersion` 且公钥字符串哈希一致。另从旧桥接仓库的 `v1.11.2` tag 核对了相同公钥、签名要求和新仓库稳定入口。此为 tag 配置清点，不证明各 tag 均为公开 Release，也不证明预览发现、各版本代码、资产或原生跳版已通过。
- 公开 `v1.0.0` Release 只有安装包、便携包和校验文件，tag 对应 Tauri 配置没有 updater；`v1.0.1` 有旧仓库更新入口及签名资产。`v1.0.1` 的 [旧助手源码](https://github.com/SeptYagu/codex-usage-overlay/blob/v1.0.1/src-tauri/src/bin/portable_updater.rs)使用旧参数，客户端从 ZIP 只提取旧名主程序并启动已有助手。故 `v1.0.0` 需手动升级，`v1.0.1` 的跳版需以真实样本验证；配置存在不等于升级已通过。
- 旧样本 `v1.11.1` 的已验签资产、MSI UpgradeCode、两跳下载验签和便携助手回放见[既有验收记录](migration-acceptance.md)。其中各架构、包型的真实安装及设置和历史连续性仍未完成；文中 2026-11-30 草稿状态是历史记录，不代表目前的公开状态。
- 已发布 `v1.11.3` 的预览发现地址和资产前缀硬编码在 [update_channel.rs](../src-tauri/src/update_channel.rs)，正式地址在 [tauri.conf.json](../src-tauri/tauri.conf.json)；不能通过修改当前源码改变已安装客户端。
- 本机检查环境是 Windows 10 x64，具备 PowerShell、Node、GitHub CLI 和 Rust 工具链。用户确认目前没有可用于验收的隔离环境，按其要求跳过依赖可恢复快照的安装、升级和重启验收；这些项目保持未验证，不能视为通过或解除发布门禁。GitHub 托管运行器的有限实验单独记录。真实用户目录、凭据和活动桥接未被读取或修改。

## 主要写入者和数据范围

下表是源码静态清点的起点，不保证包含所有旧版本和所有写入点。路径均指当前用户旧根，非实际用户文件内容；数据可能包含账户、会话或用量信息，复制、记录和展示须遵守[迁移方案](full-product-migration-plan.md)。

| 写入者 / 启动方式 | 对象与行为 | 来源与待验证事项 |
| --- | --- | --- |
| 主程序启动、后台监控和窗口操作 | `settings.json`、窗口位置、设置窗几何、停靠状态、来源命名空间下的状态、重置、额度历史及消耗估算状态；部分通过临时文件替换 | 已发布旧版在单实例插件初始化前写设置和保护配置；当前源码已将这些初始化移到插件之后，但 [ConfigManager](../src-tauri/src/config.rs) 仍会创建旧根，迁移门尚未接入，不能只在窗口显示后执行。 |
| 主程序历史记录 | `history/` 下按来源和月份组织的 JSONL、重写及备份文件 | [history/store.rs](../src-tauri/src/history/store.rs) 会追加、重写、恢复和清理；中断时备份与临时文件均须纳入清点。 |
| Claude 独立 status line / prompt / tool helper | `claude-rate-limits.json`、`claude-guard-state.json`、`claude-cache-observations/`；读取保护与链式命令配置 | [claude_bridge.rs](../src-tauri/src/bin/claude_bridge.rs)、[agent-bridge](../src-tauri/crates/agent-bridge/src/lib.rs)；单次短进程可由外部宿主启动，不能假定遵守主程序单实例锁。 |
| Antigravity 独立 status line / invocation helper | `antigravity-rate-limits.json`、`antigravity-guard-state.json`；读取保护与链式命令配置 | [antigravity_bridge.rs](../src-tauri/src/bin/antigravity_bridge.rs)、[常量](../src-tauri/crates/agent-bridge/src/antigravity.rs)；其调用和错误语义需真实宿主验证。 |
| 主程序连接 / 断开 / 自动修复 | Claude / Antigravity 保护配置、链式配置、Antigravity shim，以及用户的外部设置和钩子文件 | [Claude installer](../src-tauri/src/claude/install.rs)、[Antigravity installer](../src-tauri/src/antigravity/install.rs)；多个文件独立修改，现有原子替换不能证明与第三方写入协调。 |
| DSH 适配层独立进程及主程序 | `dsh-bridges/` 内发现记录、`dsh-setup/` 内本地适配层及 DSH profile 配置 | [适配层路径](../integrations/dsh-bridge/index.js)、[安全写入](../integrations/dsh-bridge/file-security.js)、[setup](../src-tauri/src/dsh/setup.rs)；JS 适配层自行解析旧根，迁移门须覆盖它，记录可能包含敏感连接信息。 |
| 通知和每周窗口状态 | `claude-sign-in-notices.json`、`weekly-window-<provider>.json`；后者包含身份和窗口证据 | [notify.rs](../src-tauri/src/notify.rs)、[weekly_window.rs](../src-tauri/src/weekly_window.rs)；不得记录身份内容。须继续逐项盘点，未知文件保留，不按名称删除。 |

## 当前可行性结论与未完成工作

- 在已发布 `v1.11.1` 源码中，主程序和桥接同样自行解析旧根，DSH 适配层也硬编码旧目录；并且 `v1.11.1` / `v1.11.3` 主程序在初始化 Tauri 单实例插件之前便会保存设置和保护配置；静态检查尚未发现覆盖全部这些进程的公共迁移屏障。这不是对 Windows 锁行为的实测结论。不能仅凭主程序的 Tauri 单实例插件或新锁认定迁移安全。
- 需继续为每个受支持版本核对写入者、数据格式和启动入口；在隔离环境实测跨会话、短进程、进程崩溃及锁语义，形成可追溯样本清单。缺少屏障时依方案保持旧根权威或暂停写入。
- 主程序现复用 Claude / Antigravity helper 的旧根解析函数，保持原有路径与调试夹具覆盖；DSH 自动安装在主程序当前数据根与该进程 `LOCALAPPDATA` 推导的旧根不一致时停止，并在状态中提示，不创建第二套安装目录。路径比较保留原始 UTF-16，可能保守拒绝部分非 ASCII 大小写等价路径。这只是主程序进程内的一致性检查；独立 DSH 进程仍自行读取其环境，尚未证明两个进程的用户、目录身份或写入门一致，也没有改变旧根权威或实现迁移。
- 当前源码增加启动冲突检查：在旧根旁发现任意 `QuotaMaestro` 项，或无法检查其状态时，主程序在创建旧根之前停止；新编译的 Claude / Antigravity helper 暂停写入并返回待恢复提示或拒绝协议，默认 DSH 适配层停止发布发现记录。已有新根即使是空目录也会暂停，不能判断它属于本应用；用户须保留两边并排查。该检查使用各进程当前路径解析，没有可信用户 / 祖先验证、事务识别或持续锁，检查后目录仍可能改变；已发布旧组件不会遵守它，已运行的新版组件也不会持续复查。真实宿主对钩子拒绝输出的行为未经验证，不得据此声称保护有效或迁移已启用。
- 2026-12-01 提交 `774c258` 的[双架构 CI](https://github.com/SeptYagu/quota-maestro/actions/runs/46664630163)通过；本机子进程测试确认主程序与 helper 对含空格和中文的合成路径使用相同根，另测不同数据根和异常 UTF-16 路径。测试没有使用真实用户数据，也不能证明真实 DSH 进程的路径一致或跨用户安全。
- DSH 适配层此前先检查发现记录目标不存在，再以可能覆盖目标的重命名发布，检查与移动之间存在竞争。当前源码用同卷硬链接创建新名称，已有目标或不支持硬链接时停止；异常终止可能留下含令牌的受限临时文件。检查和清理仍有并发窗口，文件系统身份、真实 Host 进程及迁移屏障均未证明；此更改不会使独立 DSH 进程自动支持新数据根。
- 2026-12-01 提交 `ee160fa` 的[双架构 CI](https://github.com/SeptYagu/quota-maestro/actions/runs/46666526361)通过；本机隔离合成目录的 20 项 DSH 离线测试通过，包括临界时刻创建冲突目标、硬链接不可用和取消操作。未运行真实 DSH Host 或跨用户迁移验收。
- [桥接拦截计数写入](../src-tauri/crates/agent-bridge/src/lib.rs)读取旧状态、递增后用临时文件替换；原子替换避免半文件，但没有把跨进程的读取与更新组成原子操作。两个旧钩子若先后读取相同计数再各自写入，可能丢失一次增量。这是源码推演，尚非实测；保留同一旧根不能仅凭文件替换就宣称并发写入无损。
- `v1.11.1` 与当前 [包型识别](../src-tauri/src/config.rs)先检查 `uninstall.exe`，再匹配旧产品的默认安装目录；没有这两个特征的自定义 MSI 目录会被旧客户端选为 portable。旧客户端的首次跳版可能因此以 ZIP 路径替换 MSI 管理的程序，或因目录权限失败；仅在 M 中修正识别无法改变它此前选择的包。P1 必须用真实旧 MSI 从自定义目录重放最早一跳，并设计安装记录和修复路径；不能安全覆盖时提供可恢复的手动升级。
- 需完成完整数据清单、签名和安装身份复核、稳定 / 预览客户端实际发现与六形态原生实验。P0 尚未完成；P1 的旧写入者屏障、外部配置协调和多用户回退仍未验证。
- 基线 `33d69a6` 的 Release 工作流仅对两个旧 tag 强制草稿，且已有 Release 会使用 `--clobber`。后续修改增加草稿预检、不覆盖上传、同仓库 tag 源码与主分支 CI 校验，以及构建前、每个资产上传前和上传结束后对远端 tag 目标的复核；轻量及注释 tag 均按最终提交检查。该复核与上传并非单个原子操作：中途变更可能留下部分草稿资产，也不能阻止人工并发公开。跨仓库来源验证、串行和隔离发布演练仍未完成，不能将完整的 M / M′ 发布保护视为已实现。

## 隔离旧写入者探针

[手动工作流](../.github/workflows/migration-writer-probe.yml)与[探针](../scripts/Test-PublishedWriterProbe.ps1)仅接受全新 GitHub 托管 Windows 运行器：先检查运行器用户目录没有旧根、新根或 Claude 配置；下载 `v1.11.3`，固定旧公钥指纹并验签全部六个更新包，再持有旧应用单实例互斥对象，向签名旧 Claude helper 输入合成用量，只读检查签名 MSI 的目录表，并在一次性运行器的自定义目录安装 MSI。探针不主动启动或终止悬浮窗进程，不访问本机个人数据。本地执行须拒绝。实验只覆盖列出的旧版本和写入入口，x64 / ARM64 分别记录，不能代替完整屏障、安装或多用户验收；实际结果以工作流日志为准。

扩展探针还会以合成输入测试签名的旧 Antigravity helper 和固定哈希的旧 DSH 适配层，在独占旧根目录句柄持有前、持有期间和释放后分别观察；DSH 使用合成 Host 连接。持锁期间启动失败只说明该次启动失败，不能排除部分写入或证明屏障有效。独立环境安装、真实宿主和重启验收仍按用户要求跳过；真实实验结论以托管运行日志为准。

2026-12-01 [隔离运行结果](https://github.com/SeptYagu/quota-maestro/actions/runs/46598487728)：x64 和原生 ARM64 均通过。两个运行器分别用冻结公钥验签全部六个 `v1.11.3` 包，持有 `com.codex.usage.overlay-sim` 时，签名的 Claude status line helper 仍将合成观测写入旧根。x64 ZIP SHA-256 为 `0c9bce8a5ab17baf5f7962fc75e70dcd8a19c853e329cd467508e527771b7738`，ARM64 为 `b1daba0b5cbff3633ac76ece8b974e8ed4b8a5c1517dfc89510bc22146af1a1b`。这证实旧应用单实例互斥对象不足以阻止该 helper，不能推断其他屏障或其他版本已经安全。

2026-12-01 [自定义 MSI 基线结果](https://github.com/SeptYagu/quota-maestro/actions/runs/46599510868)：x64 和 ARM64 的签名 `v1.11.3` MSI 均成功安装到一次性运行器的自定义目录，该目录既无 `uninstall.exe`，也不匹配旧默认路径。结合已发布源码，可确认这类路径满足旧识别逻辑的 portable 分支条件；尚未运行应用内更新，不能声称跳版、安装记录修复或数据迁移通过。

[只读 MSI 归属原型](../scripts/Find-LegacyMsiOwner.ps1)通过旧 UpgradeCode 列举当前可见的相关产品，读取已注册的 MSI 缓存并将程序组件路径与给定文件精确比对。未匹配返回 `Unknown`，无法读取或有多个归属时报错；它不会把未知文件当作便携版，也不修改安装记录。该原型尚未接入应用，跨用户、跨架构、损坏缓存、修复和卸载行为仍需验证。

[原生 MSI 归属组件](../src-tauri/crates/legacy-msi-owner/src/lib.rs)是相同的只读验证原型，暂未接入更新器；没有匹配时返回 `Unknown`。禁止把 `Unknown` 当作 portable。真实已安装 MSI、独立副本、损坏缓存、多个产品及用户上下文仍须按矩阵分别验证。

2026-12-01 [原生归属组件实验](https://github.com/SeptYagu/quota-maestro/actions/runs/46600833242)：在 x64 与 ARM64 一次性运行器中，真实签名 `v1.11.3` MSI 安装到自定义路径后，原生组件均识别 MSI 归属，并对复制到另一位置的可执行文件返回 `Unknown`。这不证明跨用户、损坏缓存、多产品、旧客户端首次跳版或后续修复 / 卸载行为。

2026-12-01 [文件锁实验](https://github.com/SeptYagu/quota-maestro/actions/runs/46601266240)：两种架构的已验签 `v1.11.3` Claude 钩子，在旧快照文件被持有读共享锁时仍能写入旧目录的另一状态文件。不能把单文件锁作为整个旧目录的写入屏障。独立 DSH 适配层另以冻结 SHA-256 核对发布包，并在一次性运行器中验证；DSH 包的哈希核对不等同于更新包的签名验签。

2026-12-01 [目录共享锁实验](https://github.com/SeptYagu/quota-maestro/actions/runs/46613080220)：在两种架构的一次性运行器上，以不允许共享的句柄打开旧根后，已验签 `v1.11.3` Claude status line 均未将合成值写入快照，虽然进程返回 0；关闭句柄后写入恢复。这是单个旧入口的观察，不证明所有旧写入者、已打开文件句柄、其他会话或文件系统受到阻止，也不证明保护功能仍正常。生产迁移屏障仍未建立。

2026-12-01 [扩展目录共享锁实验](https://github.com/SeptYagu/quota-maestro/actions/runs/46613677224)：x64 和 ARM64 上，旧根被独占打开时，预先打开的子文件句柄仍可写入并刷盘，直接创建子文件也成功；同次实验的旧 Claude status line 没有保存合成快照且返回 0，释放目录句柄后写入恢复。因此仅持有旧根目录共享锁不能阻止所有写入，也不能作为 3.4 的完整屏障。

2026-12-01 [旧 Antigravity 与 DSH 扩展实验](https://github.com/SeptYagu/quota-maestro/actions/runs/46668261570)：在 x64 和 ARM64 一次性运行器上，固定哈希的旧 DSH 适配层在旧根目录独占句柄持有期间仍创建并发布合成发现记录；旧 `v1.11.3` Antigravity status line 在持有旧单实例互斥对象时写入合成快照，在目录句柄持有期间未保存变更但返回 0，释放句柄后再次写入成功。旧 Claude 的现象与此前一致。DSH 使用合成 Host，并非真实 DSH 进程；单次未保存不能证明没有部分写入。两架构已确认目录独占句柄不足以作为 DSH 写入屏障，不能据此切换数据根。提交 `cf043e0` 的[双架构 CI](https://github.com/SeptYagu/quota-maestro/actions/runs/46668229791)通过。

2026-12-01 [DSH 写入者实验](https://github.com/SeptYagu/quota-maestro/actions/runs/46601693059)：x64 和原生 ARM64 一次性运行器使用固定 SHA-256 的 `0.1.2` 发布适配层，在旧应用互斥对象被持有、旧快照文件被锁时，适配层仍通过自身默认路径在旧根 `dsh-bridges/` 创建合成发现记录。实验使用合成连接，不输出令牌；因此仅协调主程序或锁住单个快照不能阻止该写入者。适配层包以哈希固定，并非通过 Tauri 更新签名验证。

[迁移决策组件](../src-tauri/crates/migration-policy/src/lib.rs)只对已验证证据作保守决策：记录不明、双根冲突、旧根基线变化或屏障缺失时停止；新根可能写入后不会选择旧根回退。它不读取 / 写入文件、不取得锁，也尚未接入任何程序；证据采集、锁持有、持久标记和断电恢复仍未实现，不能把纯逻辑测试当作迁移验收。

[写入门顺序原型](../src-tauri/crates/migration-policy/src/gate.rs)通过接口约束：先确认用户、恢复状态和持续持有的屏障，再请求持久化并刷盘 `write_possible`，最后复核屏障代次及旧根基线。测试覆盖刷盘失败、持锁期间失效及丢失后重新获取；文件日志原型现实现该标记接口，但没有真实旧写入者屏障或安全文件位置，不是断电恢复证明，也未连接应用。

[日志编码原型](../src-tauri/crates/migration-policy/src/journal.rs)在内存中检查用户绑定、事务 ID、单向阶段和意外损坏，禁止跳过写入标记或在可能写入后退回旧权威。校验和不提供认证或防重放；测试明确证明旧的有效记录仍可被解码。日志的安全存储位置、ACL、重解析点防护、可靠的防回退证据和断电恢复尚未实现。

[文件日志原型](../src-tauri/crates/migration-policy/src/journal_log.rs)从持有的目录句柄相对创建或打开固定名称的日志文件，创建与恢复使用不同接口；打开时不共享读写或删除，拒绝重解析点、目录和多个硬链接，并在日志句柄存续时保留父目录句柄。日志按用户和事务绑定顺序追加，每次写入后请求刷盘；恢复时拒绝空文件、截断、损坏、非法阶段和错误用户，写入或刷盘出错后停止使用当前句柄。测试使用独立临时文件，覆盖标记与写入门连接、失败、篡改和重新打开；完整旧前缀仍可被接受，明确不能据此证明从未写入。相对打开和共享模式的语义见 [Microsoft NtCreateFile 文档](https://learn.microsoft.com/windows/win32/api/winternl/nf-winternl-ntcreatefile)。调用方尚未证明父路径身份、ACL、现有映射与并发、目录创建落盘、防回退及旧写入者屏障；文件刷盘不等于断电验收，此原型未接入产品，也不授权迁移。

2026-12-01 [日志链接诊断](https://github.com/SeptYagu/quota-maestro/actions/runs/46644725643)：x64 和 ARM64 一次性运行器都拒绝已有的多硬链接与文件符号链接，并保留目标；持有日志文件句柄时改名被阻止，但创建新的硬链接仍然成功。因此独占打开不能阻止增加硬链接。后续源码在日志操作前后重新检查文件类型、重解析属性和链接数，发现变化停止并将写入结果视为不确定；检查之间仍有竞态，也不能检测短暂创建后删除的链接，不能取代可信目录 ACL 和写入屏障。

2026-12-01 [日志复核诊断](https://github.com/SeptYagu/quota-maestro/actions/runs/46646751447)：x64 和 ARM64 在持有实际日志句柄时创建硬链接，随后尝试推进事务阶段，两者均拒绝推进；文件符号链接和已有多硬链接的目标也均保留。提交 `7e2a351` 的 [双架构 CI](https://github.com/SeptYagu/quota-maestro/actions/runs/46646736881)通过。该样本不证明检查间不存在并发，也不证明文件位置、ACL 或断电恢复安全。

[单文件暂存原型](../src-tauri/crates/migration-policy/src/stage_file.rs)从持有的目录句柄相对打开源文件并以新建方式打开目标，限制文件大小，复制默认数据流、刷盘后重新读取源与目标核对长度和 SHA-256；失败时保留暂存文件，同一暂存句柄不再重试。它拒绝文件重解析点、多硬链接、备用数据流、扩展属性及若干特殊文件属性，无法检查时停止，不会静默跳过；Windows 备用数据流及扩展属性见 [Microsoft 文件流说明](https://learn.microsoft.com/en-us/windows/win32/fileio/file-streams)和 [扩展属性信息](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_file_ea_information)。此组件尚不遍历完整目录、不保留权限、时间及全部元数据，也未处理目录上的备用数据流；源和目标之间的并发变更、路径 / ACL、持久化及写入者屏障未证明，不能用于实际迁移或据此声称无损。托管夹具结果以工作流日志为准。

2026-12-01 [单文件暂存诊断](https://github.com/SeptYagu/quota-maestro/actions/runs/46648743843)：x64 和 ARM64 一次性运行器均复制并核对合成内容，并实际创建备用数据流，确认带该流的源文件被拒绝且数据流保留。提交 `36f56aa` 的 [双架构 CI](https://github.com/SeptYagu/quota-maestro/actions/runs/46648733036)通过；这些样本不能代替完整元数据、真实用户权限或断电恢复验收。

[目录清点原型](../src-tauri/crates/migration-policy/src/directory_inventory.rs)在持有的目录句柄下分页枚举并递归记录相对组件、文件 / 目录类型、大小和属性，保留未知名称和空目录；限制条目、深度和内存规模，遇到重解析点、目录备用数据流、扩展属性、不可读取或不支持的元数据时停止。Windows 的 [目录查询文档](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/nf-ntifs-ntquerydirectoryfile)明确并发修改可能影响枚举结果。清点不读取文件内容、不验证文件身份或 ACL；相同大小的内容改变也可能得到相同清点。它未连接暂存发布流程，不能替代旧写入者屏障、逐文件完整校验和恢复验证。托管运行器结果以工作流日志为准。

[整树暂存原型](../src-tauri/crates/migration-policy/src/stage_tree.rs)把目录清点与单文件复制连接起来：用事务 ID 新建暂存目录，保留未知文件和空目录，限制文件与总大小，并在复制前后检查调用方提供的屏障、目录清点及源 / 暂存文件哈希；失败时保留已有暂存，不覆盖同名目录。它使用 [Windows 文件 ID](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/ns-fileapi-file_id_info)拒绝可识别的源目录重叠；文件系统和路径可信性仍须验证。原型尚未证明实际旧写入者屏障、权限与全部元数据保留、目录落盘或中断恢复，也未接入产品，不得用于真实用户数据或发布。托管夹具结果以工作流日志为准。

暂存原型为每个新建目录和文件在创建时指定当前进程用户的受保护 DACL，并在写入前后检查持有句柄的所有者和 DACL；不匹配即停止，保留已创建对象。合成测试在目标父目录允许 Everyone 读取的情况下核查不继承该授权，并检查事后修改 DACL 会被发现；错误用户绑定在创建之前被拒绝。Windows 的[新对象安全描述符说明](https://learn.microsoft.com/en-us/windows/win32/secauthz/security-descriptors-for-new-objects)说明受保护 DACL 不继承父对象的权限条目。这不证明目标目录及祖先可信、预期交互用户身份、同账号进程或有特权进程隔离、权限检查与写入之间无竞争，也不保留源文件的 ACL、SACL 或其他元数据；只有合成测试，仍禁止用于实际数据。

2026-12-01 提交 `947256b` 的[双架构 CI](https://github.com/SeptYagu/quota-maestro/actions/runs/46656925419)通过，包括上述合成测试。本机迁移策略单元测试 58 项通过、2 项按条件跳过，另有 1 项集成测试通过。托管运行器不是可恢复快照的用户安装环境，不能替代安装、升级、断电和恢复验收。

2026-12-01 [整树暂存诊断](https://github.com/SeptYagu/quota-maestro/actions/runs/46653076424)：x64 与 ARM64 一次性运行器均暂存合成未知文件和空目录，在模拟屏障失效后停止并保留源文件；新建目录时遇到指向不存在目标的符号链接均拒绝且未创建目标。提交 `6ea53dc` 的 [双架构 CI](https://github.com/SeptYagu/quota-maestro/actions/runs/46653057210)通过。测试屏障是合成夹具，不能证明真实旧版写入被阻止，也不覆盖 ACL、全部元数据或断电恢复。

2026-12-01 [目录清点诊断](https://github.com/SeptYagu/quota-maestro/actions/runs/46650657997)：x64 和 ARM64 一次性运行器均记录了合成未知文件及空目录，并实际创建目录备用数据流和目录符号链接，确认清点拒绝这两类对象且保留数据流。提交 `5c9b5d7` 的 [双架构 CI](https://github.com/SeptYagu/quota-maestro/actions/runs/46650647279)通过；结果不能证明真实用户目录完整性、ACL 或并发安全。

事务原型现区分 `fresh` 与 `legacy` 来源：全新安装只有在持续证明旧根不存在且屏障有效时才能恢复或进入写入门；旧根后来出现时停止。新日志模式为版本 2，无法确认来源的版本 1 记录被拒绝，不能猜测其数据权威。此原型不执行持久化，来源证据、持续屏障和实际启动接入仍未实现。

[用户上下文原型](../src-tauri/crates/migration-policy/src/user_context.rs)只读取 Windows 进程令牌 SID 和该令牌对应的已知文件夹，身份仅以域隔离的哈希提供，不记录 SID 或路径。本机子进程测试改变 `LOCALAPPDATA` 后结果保持一致。当前会拒绝线程模拟；进程令牌只能识别运行该进程的账号，不能单独证明它是预期的交互式用户，也不验证目录 ACL、重解析点或其他用户会话。该原型未接入应用。

日志和用户上下文原型现已在内存中连接：公开的日志创建与解码接口要求进程用户上下文，内部线格式不可直接反序列化为已验证日志；调试输出不包含事务 ID 或用户绑定。进程账号与预期交互式用户之间的确认仍由未来调用方负责。

2026-12-01 本机 x64 Windows 10 的一次临时目录实验中，原型使用 `CreateFileW` 打开目录、请求读取属性、共享读写但不共享删除，并持有句柄；在该原型下 `std::fs::rename` 对测试子目录仍返回成功，导致预期阻止重命名的测试失败。实验不足以区分 Windows 语义与原型路径 / 句柄实现问题，因此已撤回原型，不能将该句柄方案作为稳定路径的证明。失败实验遗留的空临时目录清理由自动审批策略拒绝，未强行删除。

2026-12-01 [目录重命名诊断](https://github.com/SeptYagu/quota-maestro/actions/runs/46604917058)：x64 和 ARM64 托管运行器中，仅请求读取属性并禁止删除共享的句柄未阻止测试目录重命名；同时请求 `DELETE` 权限并禁止删除共享时，重命名返回共享冲突。基于此新增的 [单目录句柄原型](../src-tauri/crates/migration-policy/src/leaf_guard.rs)只处理所打开的末级目录，不证明父路径稳定、目录内容不变、ACL 安全或旧写入者受到阻止，未接入应用。

写入门原型现在核对证据、日志和标记的事务 ID 与用户绑定，并要求调用方重新验证当前身份、屏障代次和旧根基线；测试覆盖错误用户、错误事务及标记写入期间身份或屏障变化。它仍只是抽象契约，没有真实写入权限或可证明持久的后端。

2026-12-01 [末级重解析点实验](https://github.com/SeptYagu/quota-maestro/actions/runs/46606303044)：两种架构的一次性运行器均创建了目录符号链接，单目录句柄原型拒绝该末级重解析点；不证明祖先路径或其他文件系统安全。

目录句柄原型现可相对持有的父句柄逐个打开子目录，并在子句柄存续时保留父句柄；非法路径片段和可识别的重解析点会被拒绝。[Microsoft 的接口说明](https://learn.microsoft.com/en-us/windows/win32/api/ntdef/ns-ntdef-_object_attributes)描述了相对于目录句柄的名称，[NtCreateFile 说明](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntcreatefile)描述了打开重解析点本身的选项。初始根目录的祖先、ACL、用户权限、文件内容、旧写入者和断电语义仍未验证；该原型不授权迁移，也未接入产品。

2026-12-01 [相对目录诊断](https://github.com/SeptYagu/quota-maestro/actions/runs/46630974657)：x64 和 ARM64 托管运行器均从持有的父句柄打开普通子目录，并拒绝打开测试用目录符号链接。本机另测包含中文和空格的目录名以及持有时的重命名；这些样本不能证明所有文件系统、标准用户权限或初始根路径安全。

交互式用户核对原型将进程令牌的会话与 Windows 会话账号解析得到的 SID 绑定进行比较，失败或不匹配时拒绝；不会输出账号名、SID 或路径。会话查询与账号解析的接口约束见 [Microsoft 会话查询](https://learn.microsoft.com/en-us/windows/desktop/api/wtsapi32/nf-wtsapi32-wtsquerysessioninformationa)及[账号 SID 解析](https://learn.microsoft.com/en-us/windows/desktop/api/winbase/nf-winbase-lookupaccountnamew)。账号解析可能访问域控制器且当前没有超时隔离；真实交互式多用户和异账号提权测试尚未完成，禁止直接接入启动流程。

[账号查询子进程原型](../src-tauri/crates/migration-policy/src/bounded_user_check.rs)把可能等待域控制器的查询放入自有 worker，并在等待超时后只终止该 worker；用户绑定通过私有标准输入传递，不输出到账户日志。本机测试覆盖超时及错误绑定。该调用目前仅限原型内部并拒绝悬浮窗文件名；它尚未证明 worker 可执行文件和父路径不可替换，也没有进程树作业对象；进程启动、初始握手和父进程再次读取上下文不受该原型的等待超时约束，因此未接入应用。真实交互式用户和不同提权账号测试按环境缺失跳过。

2026-12-01 [父目录改名诊断](https://github.com/SeptYagu/quota-maestro/actions/runs/46607878704)：x64 和 ARM64 一次性运行器中，持有子目录的 `DELETE` 访问且不共享删除时，尝试改名其父目录均返回 Windows 错误 5；末级符号链接均被拒绝。该结果仅覆盖测试目录和当前文件系统，不证明其他文件系统、祖先重解析点、现有句柄或权限不足时的行为。

[最早旧助手实验](../scripts/Test-PublishedLegacyUpdater.ps1)仅在一次性 x64 托管运行器执行：先使用冻结公钥验证 `v1.0.1` 便携包及签名版本，再以合成可执行文件和原三参数协议运行旧助手。该夹具不会启动悬浮窗，仅能证明旧助手的文件替换及参数行为，不能替代真实应用升级和数据连续性验收。

2026-12-01 [卷根句柄诊断](https://github.com/SeptYagu/quota-maestro/actions/runs/46608453392)：两种架构的托管运行器均能以 `DELETE` 访问打开其测试卷根。运行器的权限和文件系统不代表标准用户机器；该结果不证明用户目录全路径可稳定持有，也不能替代重解析点和断电验收。

2026-12-01 [最早旧助手实验结果](https://github.com/SeptYagu/quota-maestro/actions/runs/46609002589)：x64 一次性运行器验签 `v1.0.1` 便携 ZIP 及其签名版本，再以旧助手的三参数调用完成合成程序替换和重启；ZIP SHA-256 为 `a96c3b32dcbbeb162597f4f59706115b50e4266628de0f65719e442aecf74abb`。这不证明应用内发现、真实目标程序启动或数据连续性。

2026-12-01 [便携暂存兼容实验](https://github.com/SeptYagu/quota-maestro/actions/runs/46616176462)：源码 `3cf5270` 的提取组件在 x64 和 ARM64 托管运行器分别暂存验签后的 `v1.11.3` 便携 ZIP，旧主程序及助手条目非空；合成单元测试另覆盖新主程序名、双名一致或冲突、缺失条目及尺寸限制。实验未启动暂存程序或执行应用内更新，不证明实际程序改名、跳版或数据连续性。

便携助手的固定 `.exe.previous` 备份此前使用会替换目标的重命名；[Rust 文档](https://doc.rust-lang.org/std/fs/fn.rename.html)明确该操作可替换已有目标。当前源码使用不覆盖目标的 Windows 移动，为每次更新保留独立的 `.exe.previous-<UUID>` 程序备份，不以未重启、提前成功退出或等待超时充当健康确认。主程序仍拒绝覆盖已有的旧式 `.exe.previous`；新程序启动失败或非零退出时保留新程序、旧备份与暂存桥接，不自动重启旧版，并指向便携包 README 的恢复说明。独立程序备份会持续占用空间：当前没有经过验证的健康确认和安全清理机制，不能把这些备份当作数据备份或据此证明迁移后的数据恢复安全。

新版便携助手在替换前独占持有安装目录的 `.quota-maestro-portable-update.lock`，以协调使用同一文件的新版助手；锁文件保留供后续使用，内容不符合预期或锁无法取得时停止并保留暂存。测试覆盖不同进程持锁、释放后重试及未知文件不被覆盖。此机制不能约束已发布旧助手、不使用该锁的其他写入者、不同路径别名或被替换的祖先目录，也不保护数据根；它不是 3.4 的迁移屏障。锁初始化中断可留下无法识别的文件，需要保留并诊断，不能自动删除或猜测。

当前源码将新助手直接从每次更新的独立暂存目录启动，不再把它覆盖到共享的 `CodexUsageUpdater.next.exe`；启动失败也保留暂存。助手运行时其可执行文件及暂存目录会保留，尚无经过验证的自动清理机制，因此需要额外磁盘空间。已发布旧客户端仍使用自身既有暂存协议；此改动不改变它们的行为，也不证明从旧版首次跳版安全。

当前新版便携调用在启动助手前记录当前程序 SHA-256，并通过新的参数模式传给助手；助手取得新版协调锁后重新读取并比较，不一致时保留当前程序和暂存。旧参数模式继续兼容，但不能提供此证据。摘要只能发现两次读取之间的内容变化：它不证明准备前文件就是运行中映像，也不阻止不遵守锁的进程在比较之后修改文件，更不能替代路径身份检查或旧写入者屏障。新模式需要与支持该模式的助手一起发布；旧助手不会因源码更新而获得此能力。

[微软目录机会锁文档](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_request_oplock)指出，目录内容变化导致的锁失效是通知性的，变化不必等待确认；因此不能把该通知当作阻止旧写入者的屏障。

2026-12-01 [MSI 升级标识诊断](https://github.com/SeptYagu/quota-maestro/actions/runs/46611590496)：源码 `994bf32` 在 x64 和 ARM64 托管运行器分别生成未签名调试 MSI，只读检查其 `UpgradeCode` 与配置及旧样本一致；SHA-256 分别为 `f504621b9a05669accb0b01fb347b0005acdb644db01bd9e5e9f5fc3d53c2e4e`、`126a44a6e2b66bd1ab160ed889fa8d9961a1f67db3460e5f94bd440f37f55cc7`。这只验证生成产物的属性，不证明正式包、安装升级、回滚、修复或卸载行为。

路径层的后续候选是以已验证目录句柄逐个打开相对名称，并对每个打开的对象检查重解析点；[Microsoft 的 NtCreateFile 文档](https://learn.microsoft.com/windows/win32/api/winternl/nf-winternl-ntcreatefile)描述了相对于目录句柄的名称和打开重解析点的选项，但这些描述本身不能证明卷根初始化、祖先稳定、并发替换或断电行为。所需的调用组合和目标文件系统必须单独验证；在此之前保持失败关闭。

2026-12-01 本机未提权令牌的只读元数据实验中，申请共享 `C:\Users` 的 `DELETE` 访问被拒绝（Windows 错误 5）；通过卷根句柄相对打开该目录的只读引用则成功，未枚举用户目录。该结果只适用于本机和当前令牌，不能代表所有标准账号或文件系统。目录原型新增允许删除共享的祖先引用，并保留需要 `DELETE` 且不共享删除的受保护子目录句柄；只读引用允许目录改名，不能作为路径锁。卷映射、初始根身份、ACL、祖先路径绑定以及旧写入者屏障仍未证明，原型未接入产品，不能授权实际迁移。一次性托管运行器另设受控 ACL 诊断，结果以对应工作流日志为准。

2026-12-01 [受限 ACL 诊断](https://github.com/SeptYagu/quota-maestro/actions/runs/46633355906)：x64 和 ARM64 一次性托管运行器均能用卷根与相对只读引用打开测试路径；测试 ACL 拒绝 `DELETE` 时，只读子目录引用成功、需要 `DELETE` 的保护句柄失败。同一夹具中持有只读引用时改名仍成功。它不验证真实用户目录的权限、祖先身份、迁移期间的写入屏障或恢复。源码提交 `d9b6943` 的 [双架构 CI](https://github.com/SeptYagu/quota-maestro/actions/runs/46633344170)通过。

启动设置保护：原流程在设置文件损坏或不可读取时回退默认值，并尝试保存，再写保护配置；这可能覆盖现有设置或以默认值改变保护状态。当前源码在启动前区分文件不存在与已有文件读取 / 解析失败；非对象、无效或更高的模式版本、无法解析的设置和保存失败都会停止启动并显示提示，保存前也会重新检查磁盘文件。保存采用独立临时文件、刷盘后替换；发现旧式或新版未完成的暂存文件时暂停并保留，不能推断哪个版本最新。该检查不能阻止旧进程在检查后并发写入，也不能识别每一种语义损坏或保留未知字段；刷盘和替换没有经过断电验证，它不是迁移门、写入屏障或自动恢复。测试覆盖缺失、损坏、未来版本、旧版本与中断暂存，但真实交互界面、多进程竞态和断电仍未验收。

历史清理保护：原恢复逻辑看到原文件和 `.jsonl.backup` 同时存在时会删除备份，重试时也会覆盖 `.jsonl.rewrite`；这些文件可能含有尚未确认的历史。当前源码保留两者，暂停受影响月份的追加以及历史清理 / 清空，并通过设置的清理状态提示；若仅有备份，则只读展示备份中可解析的记录，不自动恢复或合并。临时文件以新建方式打开，Windows 文件移动不覆盖目标；失败时保留已有文件。中英文 README 说明如何保全文件和寻求恢复。该检查不协调旧版本或其他并发写入者，检查后仍可能发生竞争，也不能保证中断期间的读数完整；真实断电与恢复验收未执行，不能将其作为迁移屏障。

2026-12-01 历史清理保护提交 `17908ec` 的[双架构 CI](https://github.com/SeptYagu/quota-maestro/actions/runs/46661146256)通过；本机 13 项历史存储测试通过，覆盖冲突文件保留、只读备份、受影响月份暂停和目的文件不覆盖。这些是合成文件测试，未覆盖真实断电、旧版本并发写入或真实用户数据恢复。

当前源码将主程序的设置、保护配置、外部修复和 `AppState` 初始化移至单实例插件之后；回调在状态尚未就绪时不访问不存在的状态。插件的 Windows 实现遇到互斥对象存在但目标窗口不可用时可能继续启动；为该分支新增核验，在访问用户状态前检查通知窗口是否由当前进程和启动线程创建，失败则提示并退出。[Microsoft 的窗口 API 文档](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getwindowthreadprocessid)说明该查询返回窗口创建线程及进程。窗口核验不证明互斥对象所有权，也不能阻止旧 helper、不同会话或任意副本写入，不能替代 3.4 屏障或生产迁移门。一次性运行器回归另覆盖已存在互斥对象但无通知窗口的情况；实际结果以 CI 日志为准。

2026-12-01 [启动顺序回归](https://github.com/SeptYagu/quota-maestro/actions/runs/46639420073)：提交 `cb904ec` 的 x64 与 ARM64 CI 全部通过；两种架构的实际调试程序夹具中，第一个进程初始化后，第二个进程正常退出且没有创建其独立合成数据根。该样本不覆盖目标窗口不可用、旧版副本、不同会话或实际用户数据。

2026-12-01 [通知窗口缺失回归](https://github.com/SeptYagu/quota-maestro/actions/runs/46641312684)：提交 `068d2c0` 的 x64 与 ARM64 CI 全部通过。两种架构的一次性运行器先持有旧单实例互斥对象而不创建通知窗口，再启动调试程序；程序显示错误提示，退出码为 1，且没有创建合成数据根。正常的第二实例退出测试也通过；这些样本不证明互斥对象所有权、旧写入者屏障或多会话安全。
