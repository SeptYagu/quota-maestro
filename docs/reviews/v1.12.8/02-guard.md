# 02 低额度保护、会话定位与继续

基线为 `5c08d3a`。本模块沿“读数 → 目标 → 写入 → 回执 → 设置页”核对实际行为。优先修复两种会直接影响用户任务的情况，即暂停消息重复写入和 Claude 换号后沿用旧账号的拦截决定。

## 需求核对

| 依据 | 当前实现与结论 |
| --- | --- |
| [使用指南](../../../README.md#codex) 第 97、109、124、128 行和[迁移验收](../../migration-acceptance.md) 第 54–59 行 | 已区分 Codex、DSH 协作暂停和 Claude、Antigravity 请求钩子。前两者的接收数与中断数分列。见 [`src-tauri/src/pause_control/status.rs:110–147`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/status.rs#L110-L147)、[`286–299`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/status.rs#L286-L299) 和 [`src/components/ProtectionStatus.tsx:122–128`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/ProtectionStatus.tsx#L122-L128)。异常边界见 02-01 至 02-05。 |
| [v1.12.5 发布说明](../../releases/v1.12.5.md) 工作区与目标 | [`src-tauri/src/pause_control/workspace.rs:19–44`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/workspace.rs#L19-L44)、[`46–169`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/workspace.rs#L46-L169)、[`240–282`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/workspace.rs#L240-L282) 在同一连接读取项目、最近会话和分页历史，区分无项目与未解析，限制时长和页数。[`src-tauri/src/workspace.rs:70–91`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/workspace.rs#L70-L91) 拒绝相对路径和上级目录。[`src/components/WorkspaceSessions.tsx:68–108`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/WorkspaceSessions.tsx#L68-L108) 分组显示并按需展开。浏览用的宿主身份没有完整沿用到暂停路径，见 02-03。 |
| [M3 实施计划](../../implementation-plan.md) 第 59–72 行 | 已有 Codex 手动继续。刷新额度、拒绝并发点击、清除后取消、写入后结果不明时保留目标等分支见 [`src-tauri/src/commands/providers.rs:345–425`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/providers.rs#L345-L425)、[`src-tauri/src/pause_control/transport.rs:800–818`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/transport.rs#L800-L818)。原任务自动继续仍属规划，见 02-06。 |
| [DSH 耗尽保护](../../dsh-subscription.md#耗尽保护) 和 [v1.12.8](../../releases/v1.12.8.md) | [`src-tauri/src/dsh_control.rs:172–228`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh_control.rs#L172-L228) 核对绑定、原始百分比、新鲜度和当前连接。[`src-tauri/src/dsh/mod.rs:793–823`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L793-L823) 在会话列表前后核对活动账号。[`integrations/dsh-bridge/index.js:37–47`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/index.js#L37-L47) 限制固定文案和 steer 模式。历史跨重启接续不应复用暂停授权。 |

<a id="r02-01"></a>

## 02-01 · P1 · 缺陷 · Codex 缺少重置时间时，丢失回执会重复提交暂停

**依据与触发**　[`src-tauri/src/commands/providers.rs:1358–1388`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/providers.rs#L1358-L1388)、[`1511–1583`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/providers.rs#L1511-L1583) 分别要求无重置时间时同一活动期只请求一次、提交后超时不盲重发。组合两种条件即可触发。五小时余量低，周额度充足，五小时 `resetsAt` 缺失。命名管道开始写入，随后读回执超时。同一账号、同一会话、同一活动期再次采到低额度。

**原因与影响**　[`src-tauri/src/pause_control/transport.rs:449–457`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/transport.rs#L449-L457) 在写前置位 `started`。[`src-tauri/src/pause_control/mod.rs:476–510`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/mod.rs#L476-L510)、[`892–893`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/mod.rs#L892-L893)、[`1020–1040`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/mod.rs#L1020-L1040) 的 `cycle_keys` 过滤无截止时间的窗口，`ReservationGuard::drop` 只记有截止时间的尝试，然后释放活动期预约。此时没有成功键也没有尝试键，下一次 `reserve_target` 重新返回 `Send`。桥端可能收到多条暂停或自定义指令。回执明确成功时已有活动期去重。

**方案与验收**　为无截止时间且已开始写入的请求保留有界的活动期尝试键，按账号、线程、活动期和额度类型隔离。明确拒绝或写前失败可以释放，未知结果不得冒充已接受或产生继续记录。用现有 `ScriptedTransport` 合并上述两例，覆盖单窗口、双窗口中一个缺失、写后断开、写前取消及空闲后再次活动。未知时同活动期只写一次，新活动期按既有规则重新评估。

<a id="r02-02"></a>

## 02-02 · P1 · 缺陷 · Claude 钩子可用旧账号快照拦截新账号

**依据与触发**　[更新日志](../../../CHANGELOG.md) 第 329 行要求 Claude 额度不确定时放行。A 账号尚未重置且低于阈值，在状态栏或实时读取覆盖快照前切换到 B，让 B 发出第一条提问或工具调用。

**原因与影响**　[`src-tauri/src/claude/source.rs:21–33`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/claude/source.rs#L21-L33) 的界面读取会拒绝已知账号不符的快照，但 [`src-tauri/src/bin/claude_bridge.rs:155–165`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/bin/claude_bridge.rs#L155-L165) 的 `hook` 直接读取共享文件。[`src-tauri/crates/agent-bridge/src/claude.rs:112–117`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/claude.rs#L112-L117)、[`140–155`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/claude.rs#L140-L155) 仅验证快照版本并传入额度和时间，未使用已记录的 `account_id`。[`src-tauri/crates/agent-bridge/src/lib.rs:345–359`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/lib.rs#L345-L359) 对截止时间在未来的低额窗口仍会返回拦截。B 可能因 A 的余额被拒绝，尤其在实时读取关闭时。

**方案与验收**　在共享库封装快照归属判断，复用已有 `account_identity` 的账号与组织标识。已知不匹配时拒绝使用旧快照做决定，钩子放行且不累计拦截数，界面提示等待新数据。身份未知和旧格式快照需单列兼容策略。用临时配置分别模拟 A→A、A→B、同账号换组织、旧格式、过期窗口，在 prompt/tool 两个入口检查标准输出、退出状态与计数，不使用真实凭据。

<a id="r02-03"></a>

## 02-03 · P2 · 需求缺口 · 同一线程出现两个明确宿主时，手动继续的歧义检查不完整

**依据与触发**　[M3](../../implementation-plan.md) 第 59 行要求同一会话 ID 对应多个宿主时停止投递。让同一次列表含 `(T,H1)` 和 `(T,H2)` 两个活动条目，交换返回顺序。两次选出的暂停宿主不同。

**原因与影响**　[`src-tauri/src/pause_control/transport.rs:45–100`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/transport.rs#L45-L100)、[`750–764`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/transport.rs#L750-L764) 先按宿主与 ID 区分，再由 `session_targets` 按 ID 折叠，两个非空宿主保留首项。[`src-tauri/src/pause_control/mod.rs:261–293`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/mod.rs#L261-L293)、[`962–971`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/mod.rs#L962-L971) 只为获回执的路由建立记录，继续时只检查已记录集合的唯一性。[`src-tauri/src/pause_control/transport.rs:800–818`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/transport.rs#L800-L818) 直接发往原路由。因此能拒绝多条历史记录的歧义，却识别不了列表阶段已丢弃的冲突。现有 [`src-tauri/src/commands/providers.rs:1305–1353`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/providers.rs#L1305-L1353) 用例只覆盖“缺宿主 + 一个明确宿主”。

**方案与验收**　按线程收集不同的明确宿主，有冲突时跳过自动暂停、提示用户并阻止生成可直接继续的目标。手动继续前通过原连接只读核对当前归属，核对需能覆盖空闲会话。无法确认时保留记录供核对。测试两种排列、同宿主重复、缺宿主加单一宿主、暂停后新增第二宿主和清空列表竞态。冲突时实际写入数应为零。

<a id="r02-04"></a>

## 02-04 · P2 · 缺陷 · DSH 一次读数错误可让未知投递重新显示为保护就绪

**依据与触发**　[v1.12.5](../../releases/v1.12.5.md) 要求按目标区分结果并防止未知请求自动重发。单个目标已提交但未获可信回执，随后一次额度读取失败，再次成功时仍是原实例、账号、目标及低额度窗口。

**原因与影响**　[`src-tauri/src/commands/usage.rs:581–588`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/usage.rs#L581-L588) 的 `process_usage_error` 调用 `invalidate`。[`src-tauri/src/dsh_control.rs:61–95`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh_control.rs#L61-L95)、[`100–134`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh_control.rs#L100-L134)、[`159–164`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh_control.rs#L159-L164) 会清除 `recent`，保留 `attempted=Final`。读取恢复时不会重发，也没有回执可展示。[`src-tauri/src/pause_control/status.rs:305–318`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/status.rs#L305-L318) 在绑定有效、健康、没有运行任务和目标记录时返回 `armed`。用户无法从详情确认此前的未知结果。

**方案与验收**　区分“取消待发批次”和“解除绑定”。临时读错仅使旧任务失效，回执按来源、会话和有效周期保存。健康恢复时只恢复仍匹配的记录。回放未知、拒绝和已接受各一次，插入一次读取失败，断言恢复后状态与原回执一致且提交数仍为一。换账号、解绑、额度恢复后不能沿用旧活动状态。

<a id="r02-05"></a>

## 02-05 · P2 · 待验证 · DSH 会话结束与 steer 提交之间存在竞态

[耗尽保护说明](../../dsh-subscription.md#耗尽保护) 约定检查运行中的普通会话。[桥接协议说明](../../../integrations/dsh-bridge/README.md) 第 132 行和 [`src-tauri/src/dsh/mod.rs:10–17`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L10-L17)、[`799–823`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L799-L823) 明确列出限制。会话在 `pause_target` 通过后结束，后续账号校验仍可能成功，Host 可能因 steer 重新启动空闲会话。现有 [`src/i18n.ts:693–695`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/i18n.ts#L693-L695) 描述投递和停止的区别，未说明这一时序。

优先在设置和使用指南注明风险。若 Host 支持按活动轮次条件提交，绑定检查时的轮次并拒绝过期请求。单纯再查一次列表只能缩短竞态窗口。用隔离 Host 在列表返回后结束轮次，记录是否开启新轮次及实际消耗。此处未对真实 Host 作结论。

<a id="r02-06"></a>

## 02-06 · P2 · 需求缺口 · M3 原任务自动继续仍缺宿主侧停止证据

[M3](../../implementation-plan.md) 第 49–72 行把人工停止、待审批、切换账号与重复触发列为验收条件。[`src-tauri/src/pause_message.rs:25–54`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_message.rs#L25-L54) 可渲染让对端安排唤醒的模板，[`src/components/ProtectionStatus.tsx:77–99`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/ProtectionStatus.tsx#L77-L99)、[`129–145`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/ProtectionStatus.tsx#L129-L145) 提供手动继续。两条路径均不能证明某一轮任务因额度保护中断。Claude 与 Antigravity 钩子只能证明请求被拦截，DSH 只能证明接收。该项属于规划中的能力，当前默认保持关闭是合理边界。

先用授权的独立 Codex 宿主验证能否区分用户停止与额度中断，再按账号、宿主、会话、轮次关联事件。只有归因明确、原任务仍空闲、无审批或用户输入等待、恢复读数新鲜且用户明确开启时才允许一次接续。并发人工停止、手动抢先继续、睡眠重启、断连、取消及换号都要验证零误发。缺少可靠信号的来源保留手动操作。

<a id="r02-07"></a>

## 02-07 · P3 · 精简 · 集中处理活动目标，消除重复扫描和重复失效

[`src-tauri/src/pause_control/mod.rs:381–410`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/mod.rs#L381-L410)、[`845–855`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/mod.rs#L845-L855) 对同一列表执行两次 `session_targets`，该函数每次在结果向量中线性寻找重复 ID。配合 02-03 一次构建保序目标与冲突集合，再传给活动期维护和发送循环。保留轮转游标与顺序，冲突筛选后若为空应在取模前返回。对空列表、50 项重复列表及慢目标超时后第二批次校验调用顺序。

[`src-tauri/src/monitor.rs:489–502`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L489-L502) 的 `revoke` 先调用 `invalidate_pending`，又调用 `clear_active_periods`，后者在 [`src-tauri/src/pause_control/mod.rs:371–379`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/mod.rs#L371-L379)、[`647–649`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/pause_control/mod.rs#L647-L649) 内部再次作废队列。合并到第一次获取控制器锁时一次完成，保留 DSH 独立撤销。断言一次撤销使旧批次失效、已接受的手动继续列表和去重记录不丢失。

<a id="r02-08"></a>

## 02-08 · P3 · 缺陷 · 禁用钩子的集成测试实际走了配置读取失败分支

**触发与影响**　[原生桥接用例](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/tests/bridge_hooks.rs#L5-L31)写入 `{"enabled":false}`，没有写入可触发拦截的额度快照。用与桥接相同的类型解析该输入，Claude 和 Antigravity 均返回失败。[Claude 配置](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/claude.rs#L129-L155)与 [Antigravity 配置](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/antigravity.rs#L691-L709)均需要两个阈值和语言字段。配置缺失或快照缺失会放行请求，因此即使未来忽略合法配置的关闭开关，这个用例也能通过。原用例仍覆盖无关目录未被改写。

**方案与验收**　保留目录断言，并用真实类型序列化合法配置及同账号、未到期、低于阈值的快照。先证明启用时 prompt、tool 和 invocation 都会拦截，再只切换 `enabled`，断言三者全部放行且计数不增。损坏配置另设一例验证放行，避免混淆不同分支。

## 验证范围

用 Rust 1.101.0 在仓库外临时编译基线函数，保留决定分支，使用最小字段结构和固定来源键，无实际 IPC、网络或会话写入。下表是局部回放结果，不代表完整应用实测。另用原始 Claude 桥接入口在两个临时账号间切换，02-02 的两类误拦截均已复现，详见[验证记录](verification.md)。02-08 单独验证了两个配置类型的反序列化结果。其余结论来自静态调用链，验收步骤均为后续回归建议。

| 案例 | 回放方式 | 观察 |
| --- | --- | --- |
| 02-01 | `reserve_target` 后给 `ReservationGuard` 填入 `cycle_keys`，置 `started=true` 后直接析构，再预约相同活动期 | 无截止时间返回 `Send`，固定截止时间返回 `Nothing` |
| 02-03 | 调用 `session_targets`，相同线程依次输入 H1/H2 和 H2/H1 | 分别选择 H1 和 H2 |
| 02-04 | 固定来源，依次执行 `plan → begin_attempt → finish(Unknown) → invalidate → plan` | 回执数从 1 降到 0，新计划为空且 `running=false`。最终 `armed` 由状态分支静态推导 |
