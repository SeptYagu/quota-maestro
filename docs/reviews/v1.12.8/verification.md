# v1.12.8 审查验证记录

基线为 [5c08d3a](https://github.com/SeptYagu/quota-maestro/commit/5c08d3ab6666bf635da71f41a2ec06a67e2b717a)。2026-12-30，Linux x86_64、Node.js 22.24.0、npm 10.9.9、Rust 1.101.0。使用工作区已有依赖。仓库只新增或更新 Markdown，局部实验使用仓库外的临时工程和合成数据，未向供应商发送消息，也未读写真实用户的配置、历史或会话。

## 仓库检查

| 命令 | 本次结果 | 能证明的范围 |
| --- | --- | --- |
| `npm run build` | 通过，Vite 6.4.3 转换 109 个模块 | TypeScript 和生产构建。JS 主包 538.13 kB，gzip 164.96 kB，有大于 500 kB 警告 |
| `npm test -- --maxWorkers=2 --minWorkers=1` | 24 个文件，354 项全部通过 | Vitest 的 Node 和 jsdom 测试 |
| `node --test integrations/dsh-bridge/test/*.test.js` | 23 项全部通过 | Node 伴随桥离线测试，使用模拟 Host |
| `cargo check --manifest-path src-tauri/Cargo.toml --workspace --locked --all-targets --target x86_64-pc-windows-gnu --offline` | 通过 | 含测试目标的 Windows x64 类型与编译检查，未链接或运行 Windows 产物 |
| `cargo test --manifest-path src-tauri/Cargo.toml --workspace --exclude codex-usage-overlay --locked --offline --no-fail-fast` | 50 项通过，1 项失败 | Linux 上单独运行四个子库。agent-bridge 29/30、legacy-msi-owner 4/4、portable-update-archive 5/5、release-verifier 12/12 |
| `python3 -B scripts/test_overlay_diagnostics.py` | 导入阶段退出，未运行用例 | 诊断模块只支持 Windows，当前主机无法执行 |

**短路径用例**　`antigravity::tests::recognizes_unquoted_windows_short_path_and_quoted_legacy_commands` 在 [antigravity.rs 第 1185 行](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/antigravity.rs#L1185) 失败。第 808–820 行在 Windows 上会尝试展开短路径，再用当前平台的 `Path::file_name` 取文件名。Linux 将反斜线视为普通字符，取到的名称以盘符开头，无法匹配 `antigr` 前缀。这说明用例依赖平台。建议把 Windows 路径展开断言留在原生 CI，把命令拆分、参数与文件名判断抽成跨平台用例，保留误匹配的反例。完整 Windows 路径契约不能靠改用正斜线来代替。

**构建体积**　[此前 WebView2 实验](../v1.12.6-ui-performance.md)拆分设置和历史后的私有工作集中位数改善约 4.34%，低于当次实验的 5% 门槛。先记录本版体积和附窗首次打开耗时，在同机同负载复测后再决定是否拆包。保留就绪回执、加载失败重试、退出时保存草稿，以免为消除构建警告而引入白窗或丢失编辑。

## 交叉复核用例

下面列出可改写为仓内回归测试的输入和实际观测。临时工程只用于调用原函数或运行原入口。局部回放不能证明完整桌面流程。周提醒、暂停预约与宿主歧义的独立回放另见 [01](01-weekly.md) 和 [02](02-guard.md)。

### 周激活保存、提交资格与选模

临时 Rust 工程提取 [weekly_activation.rs](../../../src-tauri/src/weekly_activation.rs) 第 27–625、859–874 行以及 [Codex 模型解析](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation/codex.rs#L34-L70)，沿用原始配置枚举、工作区规范化、时间函数和 `agent-bridge` 的文件写入。在临时目录重建服务来模拟重启，不调用真实 CLI、Tauri 或会话接口。

| 编号 | 注入状态 | 实际结果与解释 |
| --- | --- | --- |
| [01-01](01-weekly.md#r01-01) | 规则已启用一小时，旧周最后读数为 60 秒前。模拟已确认事件，准备失败后调用 `report(TargetUnavailable)`。同账号、池、工作区与会话，将消息 A 改成 B，保存并重建服务 | `enabled_at` 未变，时间条件成立，B 的 `claim` 返回有效请求 ID。确认旧事件可以取得新文案的提交资格。实际发送还要通过来源和目标复核 |
| [01-06](01-weekly.md#r01-06) | DSH 同账号同池，第一次 `claim` 后以 `Unavailable` 调用 `finish`。重建服务，在相同周期再次 `claim` | 两次 ID 不同。没有用未知回执重试，也未观察到重复投递 |
| [01-07](01-weekly.md#r01-07) | 第一项显式 `costRank=1`，第二项 `gpt-6-luna` 无排名，均支持 low | `parse_models` 后自动选择第二项。这里只测了优先级，未比较实际计费 |

### Claude 切换账号后的两种钩子

对应 [02-02](02-guard.md#r02-02)。在临时 Cargo 工程将二进制入口指向原 [claude_bridge.rs](../../../src-tauri/src/bin/claude_bridge.rs)，依赖仓库 `agent-bridge`。使用 debug 构建，将 `CODEX_OVERLAY_TEST_RUNTIME_DIR`、`CLAUDE_CONFIG_DIR` 及用户目录指向空的临时目录。以下操作只调用本地桥接可执行文件。

1. 在 `claude-guard.json` 启用保护，五小时和每周阈值分别为 5 和 2，语言为 `en`。在 `.claude.json` 的 `oauthAccount.accountUuid` 写入模拟 UUID A。
2. 调用 `statusline`，输入 `rate_limits.five_hour.used_percentage=99` 和未来 1,800 秒的 Unix 截止时间 `resets_at`。确认快照写入账号 A，输出 `5h 1%`。
3. 仅将配置切到模拟 UUID B，分别向 `hook prompt` 和 `hook tool` 输入 `{}`。实测返回 `block`、`deny`，拦截累计数变为 2。
4. 让 B 的状态栏上报已用 30%，随后两个钩子都无输出。修复后第 3 步就应放行且计数不增，A 的同账号低额拦截仍须生效。

### 历史文件、图表与估算

对应 [03](03-history.md)。临时工程直接引用 [history/mod.rs](../../../src-tauri/src/history/mod.rs) 及原 `store.rs`、`query.rs`，用最小配置与读数类型替代桌面依赖。估算回放抽取 [burn_rate.rs](../../../src-tauri/src/codex/burn_rate.rs) 第 22、24–25、179–204、544–546、564–683 行，保留状态、常量与判定函数。

| 编号 | 输入与调用 | 实测 | 修复后的断言 |
| --- | --- | --- | --- |
| 03-02 | 模拟当前 UTC 时间为 2026-06-15 零点。在 `codex-2026-03.jsonl` 写入 88 天前已用 20%、完整坏行 `invalid`、一小时后已用 21%，三行均换行结束。读取、预览三个月保留、设置期限 | 读到两条，`partial=false`，预计删除 0 条。重写后坏行已消失 | 报告损坏并保护无法判断时间的行，仍能处理真正的未完成尾行 |
| 03-04 | 重置时间固定为 3000，向 `accept_quota_sample` 传入 (1000,20)、(1060,21)、(1120,18)、(1120,18) | 第三步仍以 21 为基线，第四步变为 18，分段 0→1，跨越事件 1→0 | 同一份读数重放不确认回落，等待更晚有效样本 |
| 03-05 | `query::view` 输入 2,400 行，从 0 编号，每分钟一条，五小时与周已用均为 `5+i/100`，无截止时间，索引 6 处的五小时值缺失 | 输出 367 点，五小时空点数为 0，首两点索引 0 和 13 都在段 0 | 五小时曲线保留断点，周曲线连续，检查交替缺失时的返回体积 |

### CLI 连接与断开

对应 [04-02](04-providers.md#r04-02)。直接调用仓库 `agent-bridge` 的公开函数，配置仅在内存里构造。未执行这些自定义命令。

| 入口 | 原始自定义命令 | 连接后再断开的结果 |
| --- | --- | --- |
| [Claude](../../../src-tauri/crates/agent-bridge/src/claude.rs) 的 `connect` 和 `disconnect` | 状态栏为 `node custom.js --style claude-usage-bridge-alt`，UserPromptSubmit 钩子为 `node my-claude-usage-bridge-stats.js` | 原有两项都消失，结果为 `{}` |
| [Antigravity](../../../src-tauri/crates/agent-bridge/src/antigravity.rs) 的 `connect_settings` 和 `disconnect_settings` | 状态栏为 `node custom.js --style antigravity-usage-bridge-alt` | 原状态栏消失，结果为 `{}` |

将连接函数返回的原状态栏传回断开函数即可复现。修复应保留用户条目，仍能正确替换旧版桥接命令。这里证明的是配置变换结果，未测试安装流程的一次性备份能否手工恢复。

### DSH 专用会话改名失败

对应 [05-06](05-dsh.md#r05-06)。使用 [weekly-activation.js](../../../integrations/dsh-bridge/weekly-activation.js) 的 `createWeeklyActivation`。参考[原有夹具](../../../integrations/dsh-bridge/test/weekly-activation.test.js)，保持相同临时目录、profile、活动账号与可用模型。创建返回合法会话，列表报告空闲且未归档，改名固定抛错，模拟的 prompt 返回已接收。重建桥实例后再尝试一次。

| 尝试 | 返回状态 | 累计创建 | 累计改名 | 累计模拟 prompt |
| --- | --- | ---: | ---: | ---: |
| 首次 | `unavailable` | 1 | 1 | 0 |
| 重建后 | `sent` | 1 | 1 | 1 |

第二次调用直接复用了尚未命名成功的会话。应能区分待命名与已就绪的绑定，验证恢复时不会反复创建无名会话。这个用例未向真实订阅提交请求。

### 周激活保存重试

对应 [07-01](07-settings.md#r07-01)。在临时副本为 [SettingsView 测试](../../../src/components/SettingsView.test.tsx) 增加一个 jsdom 用例，通过现有的退出保存接口驱动真实组件。模拟 IPC 首次启用 Codex 失败，随后启用 DSH 成功，模拟后端按两个来源互斥的规则返回状态。该用例单独运行，不计入前述 354 项。

| 步骤 | 累计配置请求 | Codex | DSH | 保存结果 |
| --- | --- | --- | --- | --- |
| 正常等待保存 | Codex → DSH | 关 | 开 | 返回失败 |
| 主动重试 | Codex → DSH → Codex | 开 | 关 | 返回成功 |

第三次调用来自第一次的失败草稿。修复后，旧的启用请求应随新来源确认成功而失效，退出时保持 DSH 开启。这里验证了前端发出的请求顺序，未运行 Windows 退出窗口或实际读写设置文件。

## 仍需 Windows 或真实宿主的验收

- 在 Windows x64、ARM64 分别执行 [CI](../../../.github/workflows/ci.yml) 的完整工作区测试、原生窗口与通知回放、PowerShell 及打包回归。交叉检查无法覆盖 WebView2、系统音频、托盘、混合 DPI、进程树与安装器。
- 按[迁移验收矩阵](../../migration-acceptance.md)分别核实 NSIS、MSI、便携包在两种架构下的升级、故障恢复、设置与历史连续性、卸载。旧版两跳记录和本次代码阅读不能替代这六组安装结果。
- 使用获授权的测试账号与隔离宿主，先验证换号、原会话、活动轮次、人工停止、无重复发送，再核实三来源自然换周、五小时恢复、Claude 缓存命中和成本。未获确定回执的场景只查记录，避免通过再次投递推断第一次的结果。
