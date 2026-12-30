# 05 DSH 订阅、发现、重连与伴随桥

基线为 `5c08d3a`，内嵌伴随桥版本为 `0.1.6`。本模块从 Host 发现记录追到应用设置、读数和界面。暂停的投递与回执见[模块 02](02-guard.md)，换周判定和应用侧请求 ID 见[模块 01](01-weekly.md)。

## 需求核对

| 需求 | 已实现行为与边界 |
| --- | --- |
| [订阅说明](../../dsh-subscription.md) 第 3–30 行 | [`src-tauri/src/dsh/mod.rs:370–408`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L370-L408) 的 `read_usage_inner` 在同一连接检查实例和地址，读取前后核对活动账号。普通读取只用三次 RPC，没有本机 Codex 回退。赋予暂停权限需另选目标。可选会话服务的隔离和手动刷新仍有缺口。 |
| [v1.12.8](../../releases/v1.12.8.md) 第 5–6 行 | [`src-tauri/src/dsh/auto.rs:514–542`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/auto.rs#L514-L542)、[`src-tauri/src/monitor.rs:182–196`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L182-L196)、[`221–224`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L221-L224) 和 [`src-tauri/src/config.rs:233–241`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L233-L241) 在成功核验同一配置与账号时保留基线，替换连接时清空暂停目标。手工链接没有已核验的配置标识，继续按实例隔离。状态暂时缺失的路径见 05-01。 |
| [订阅说明](../../dsh-subscription.md) 第 42–50 行和[桥协议](../../../integrations/dsh-bridge/README.md) | [`src-tauri/src/dsh/setup.rs:153–209`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/setup.rs#L153-L209)、[`304–324`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/setup.rs#L304-L324) 检查默认目录、禁用状态与受管安装包，调用官方 CLI。[`integrations/dsh-bridge/index.js:245–251`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/index.js#L245-L251)、[`267–286`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/index.js#L267-L286) 仅监听回环地址，校验请求来源、认证、路由及正文大小。文档列举的能力有遗漏，见 05-09。 |
| [周激活方案](../../dsh-weekly-quota-activation-plan.md) 第 19–33 行 | [`integrations/dsh-bridge/weekly-activation.js:59–72`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/weekly-activation.js#L59-L72)、[`114–133`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/weekly-activation.js#L114-L133) 在读模型和投递前核对账号，通过会话内模型选择和固定 `hi` 提交。专用会话初始化与超时处理见 05-05、05-06。 |

<a id="r05-01"></a>

## 05-01 · P1 · 缺陷 · 一次订阅状态错误会清空账号、暂停目标和周基线

**触发与影响**　已绑定账号 A 和目标 S，自动检查中仅让一次 `codex-subscription/status` 返回 HTTP 200 且 `result.ok=false`，会话列表正常，随后恢复 A。也可在同一配置的 Host 重启后首次握手时触发。此时并没有证据证明用户换号。已保存的周观测可能丢失，跨换周恢复时只会重新建基线。同一连接上的用户还会丢掉 S，保护开关即使仍开着也没有目标。

**证据**　[`src-tauri/src/dsh/mod.rs:514–549`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L514-L549)、[`742–775`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L742-L775) 的 `connection_status` 在业务错误时保留 `connected=true`，只设置 `error`，活动账号为空。[`src-tauri/src/dsh/auto.rs:423–456`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/auto.rs#L423-L456)、[`514–542`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/auto.rs#L514-L542) 的 `reconcile`、`commit` 把空值转成空字符串并保存，清除目标。[`src-tauri/src/monitor.rs:171–196`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L171-L196) 的 `synchronize` 将 A → 空视为换源并调用 [`src-tauri/src/weekly_window.rs:336–342`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_window.rs#L336-L342) 的 `reset`，删除本地周窗口证据文件。这与订阅说明第 30 行对同一配置和账号恢复的承诺冲突。历史文件仍在，不涉及删除历史。

**方案与验收**　将状态分为已核验、暂不可核验和明确退出或变更。暂不可核验时冻结投递、使展示失效，保留上次核验身份和历史观测，禁止把空值提交为新身份。恢复时复核连接代次、账号及新样本。换实例仍清除暂停授权，明确换号仍重建基线。用 `AutoRuntime` 覆盖 A → 错误 → A、A → 错误 → B、同配置重启后首读失败三组，检查磁盘设置、周窗口证据、保护目标以及无效期间零投递。

<a id="r05-02"></a>

## 05-02 · P2 · 需求缺口 · 会话列表响应慢会连带断开额度连接

**触发与证据**　订阅说明第 16 行要求会话服务故障仅影响选目标。让账号和额度立即响应，单独让 `session/list` 在返回响应头前等待 6 秒。[`src-tauri/src/dsh/mod.rs:47`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L47)、[`514–543`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L514-L543)、[`552–565`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L552-L565)、[`733–741`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L733-L741) 的 `rpc_if` 在 5 秒请求超时后把整条桥连接的 `alive` 清零。`connection_status` 先置 `sessions_error`，随后又将连接标为断开。首次配对被拒绝，已有连接重建还会清除暂停选择。只测即时业务错误无法覆盖该路径。

**方案与验收**　区分可选列表请求的超时与认证拒绝、记录消失等连接失效。列表超时单独标记并退避重查，不让慢列表持续占用额度读取的连接锁。用延迟响应、HTTP 502、401、发现记录撤销四组夹具，前两组仍能读额度且恢复后可选，后两组撤销连接。

<a id="r05-03"></a>

## 05-03 · P2 · 缺陷 · 手动连接后刷新只读旧缓存，首次列表失败还会卡住账号选择

**触发与证据**　高级链接配对时令 `session/list` 返回一次业务错误，随后恢复并新增普通会话。点击“刷新连接状态”或等待三秒。[`src-tauri/src/commands/providers.rs:179–180`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/providers.rs#L179-L180)、[`207–213`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/providers.rs#L207-L213)、[`229–231`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/providers.rs#L229-L231) 的 `dsh_connect` 暂停自动发现，清空已选账号，`manual_phase` 仅改阶段。[`src-tauri/src/dsh/auto.rs:93–100`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/auto.rs#L93-L100)、[`132–135`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/auto.rs#L132-L135)、[`163–170`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/auto.rs#L163-L170)、[`301–307`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/auto.rs#L301-L307) 不再执行自动刷新。[`src/components/DshConnection.tsx:75–108`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/DshConnection.tsx#L75-L108)、[`176–180`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/DshConnection.tsx#L176-L180)、[`232`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/DshConnection.tsx#L232)、[`275`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/DshConnection.tsx#L275) 定时器与按钮都只取缓存，`sessionsError` 同时禁用账号框。原生入口 [`commands/providers.rs:49–52`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/providers.rs#L49-L52) 无主动读取。用户无法选账号，而 [`dsh/mod.rs:382–391`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L382-L391) 的额度读取要求已选账号。与订阅说明第 12、16、26 行不符。

**方案与验收**　把手动连接的健康检查和自动发现分开。原生端刷新当前连接，按实例、修订和取消信号丢弃迟到结果。账号可用性独立于列表，仅禁止增加未验证目标。保留自动模式的被动轮询。配对后模拟列表失败再恢复、增加会话、切换账号与刷新中断开，检查实际 RPC 和可选项，确认没有另起发现或安装。

<a id="r05-04"></a>

## 05-04 · P2 · 需求缺口 · 自动发现冲突时没有选择伴随桥实例的界面

**触发与证据**　首次启动存在两个合格实例时，[`src-tauri/src/dsh/auto.rs:371–380`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/auto.rs#L371-L380) 进入 `ambiguous`，符合禁止任意选择的约束。[故障排查表](../../dsh-subscription.md) 第 61 行要求明确选择目标。[`src-tauri/src/lib.rs:143–145`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/lib.rs#L143-L145) 已注册 `dsh_discover` 和 `dsh_connect`，[`src-tauri/src/commands/providers.rs:19–45`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/providers.rs#L19-L45)、[`169–201`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/providers.rs#L169-L201) 接受桥 ID。但 [`src/components/DshConnection.tsx:123–142`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/DshConnection.tsx#L123-L142)、[`213–226`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/DshConnection.tsx#L213-L226)、[`258–278`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/DshConnection.tsx#L258-L278) 只有重试、配置和 CLI Web 链接，无法选择已发现的桥。已有连接再遇同配置双实例时，已连接文案还会遮住歧义提示。

**方案与验收**　仅在歧义或用户展开时提供已核验候选，显示公开标签、地址和短实例标识。点击后重新验证并绑定所选实例，单独确认配置记忆，禁止继承旧暂停目标。复用原生发现解析器并只向前端返回公开字段。测试两个同名实例、点击前失效、旧连接仍活跃和重新启动，核对无自动误选、无配对令牌进入界面。

<a id="r05-05"></a>

## 05-05 · P2 · 缺陷 · 模型目录或会话解析挂起后，同账号的激活一直无法重试

**触发与证据**　[桥协议](../../../integrations/dsh-bridge/README.md) 第 146 行承诺默认 15 秒超时。[`integrations/dsh-bridge/index.js:256–263`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/index.js#L256-L263)、[`288–294`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/index.js#L288-L294)、[`316–320`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/index.js#L316-L320) 到期仅触发取消。[`weekly-activation.js:59–65`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/weekly-activation.js#L59-L65)、[`75–81`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/weekly-activation.js#L75-L81)、[`114–116`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/weekly-activation.js#L114-L116)、[`134–138`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/weekly-activation.js#L134-L138) 直接等待 `modelCatalog()` 与 `resolveAgent()`，未观察取消，`running.delete` 要等它们返回。原生侧 [`src-tauri/src/dsh/mod.rs:48–50`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L48-L50)、[`423–436`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L423-L436) 的 17 秒截止不能替 Host 释放占用。

**局部实测与方案**　Node 22 直接调用生产 `createWeeklyActivation`，让模拟账号检查成功且 `modelCatalog` 永不完成。进入目录调用后取消，50 毫秒观察窗结束时首次激活仍未完成，同账号第二次立即返回 `unavailable`。复用 [`index.js:64–71`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/index.js#L64-L71) 的可取消等待，将检查置于每个后续副作用前，保证迟到结果不提交。分别挂起两处并取消，断言请求占用与账号锁释放、恢复后可重新准备、旧任务零发送。已进入提交阶段的未知结果仍禁止自动重发。

<a id="r05-06"></a>

## 05-06 · P2 · 缺陷 · 专用会话改名失败，后续尝试跳过命名直接发送

**触发与证据**　周激活方案第 23 行要求命名专用会话。[`integrations/dsh-bridge/weekly-activation.js:32–54`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/weekly-activation.js#L32-L54)、[`89–112`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/weekly-activation.js#L89-L112)、[`129–135`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/weekly-activation.js#L129-L135) 先持久化会话 ID 再改名。改名失败时留下普通绑定，后续只验证可复用性。用临时目录和模拟 Host [实测](verification.md)，令改名始终抛错，重新构造桥再调用，首次为 `unavailable`，第二次为 `sent`。累计创建一次、改名尝试一次、提交一次。用户难以识别自动产生的会话。此处没有证据表明发给了其他会话。

**方案与验收**　在绑定中记录创建后待命名状态。重启后先核对账号、会话及归档状态，补完命名才允许提交。已完成的旧绑定不强制修改用户后来改过的标题。分别测试创建后中断、改名失败、改名成功但落盘失败和重启复用，要求同一有效会话只创建一次，命名未完成时零提交。

<a id="r05-07"></a>

## 05-07 · P2 · 缺陷 · 发现目录中的非实例文件会耗尽候选上限

**触发与证据**　[`integrations/dsh-bridge/index.js:215`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/index.js#L215)、[`232–234`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/index.js#L232-L234)、[`246–251`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/index.js#L246-L251) 把同一目录交给发现和周激活。[`weekly-activation.js:86–91`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/weekly-activation.js#L86-L91) 按配置与账号保留 `weekly-*.json`。[`src-tauri/src/dsh/auto.rs:181–221`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/auto.rs#L181-L221)、[`309–318`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/auto.rs#L309-L318) 的 `discover` 在检查扩展名和记录类型前就对第 65 个目录项报错。64 份旧绑定、临时文件或其他非实例条目加一个健康实例即可使全部自动发现失败。订阅说明第 22、48 行允许异常退出时遗留临时文件。

**方案与验收**　将持久绑定与实例记录分目录，兼容读取旧位置。扫描先按 UUID 文件名筛选，再计候选上限，另设目录总量与耗时预算。禁止仅扫描前 64 项后自动选一项。用乱序的 64 份绑定加一个实例、两个活实例以及超过上限的真实候选验证唯一性与错误提示。不要清扫其他 Host 的记录。

<a id="r05-08"></a>

## 05-08 · P2 · 缺陷 · 自动升级失败会持续阻断仍可读取的旧桥

**触发与证据**　Windows 默认配置已选中受管旧包，旧桥在线，CLI 升级失败且清单未变。[`src-tauri/src/dsh/setup.rs:230–239`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/setup.rs#L230-L239)、[`398–429`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/setup.rs#L398-L429) 每轮仍返回需升级。[`src-tauri/src/dsh/auto.rs:408–428`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/auto.rs#L408-L428)、[`601–615`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/auto.rs#L601-L615)、[`657–693`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/auto.rs#L657-L693) 的 `reconcile` 每次调用 `setup` 后直接返回。首次失败已消耗本进程尝试，后续既不安装也不进入握手。启动时可能一直没有读数。升级检查自身报错时已有继续连接的分支，实际升级失败时缺少对应处理。

**方案与验收**　区分升级中、已失败、需要重启和可用能力。失败时仅在旧版本仍满足所需兼容与认证条件后继续只读连接，缺失能力保持禁用并告知用户。若某版本必须拒绝连接，明确其最低版本与处理入口。用可注入安装结果回放成功、失败且旧桥在线、已禁用和显式重试，确认没有循环安装、自动启用或误报激活可用。

<a id="r05-09"></a>

## 05-09 · P3 · 需求缺口 · 文档仍把六个固定入口写成四个

**证据与影响**　[`docs/dsh-subscription.md:46`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/docs/dsh-subscription.md#L46)、[`integrations/dsh-bridge/README.md:5`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/README.md#L5)、[`85–90`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/README.md#L85-L90) 只列四项。桥说明第 9 行已另述周激活。[`integrations/dsh-bridge/index.js:20–27`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/index.js#L20-L27)、[`288–295`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/index.js#L288-L295) 与 [`src-tauri/src/dsh/mod.rs:681–690`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L681-L690) 都有六项，包括查询周模型及提交固定问候。用户按表评估配对影响时会漏掉创建会话和发送问候的能力。桥说明第 153 行引用的历史核验报告在本基线也不存在。

**方案与验收**　按新专项方案修订两份文档，区分四个直连入口与两个桥内编排入口，补充参数、授权主体、固定消息、取消及未知回执行为。修正失效引用，对照 JS 路由、Rust 白名单和两份文档逐项核对。保留拒绝任意提示词的测试。[`src-tauri/src/dsh/setup.rs:26–51`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/setup.rs#L26-L51)、[`618–628`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/setup.rs#L618-L628) 将桥 README 一并编入包指纹，修改它会改变下次受管升级的判断。宜随桥修复一起验证打包与升级，先处理 05-08。

<a id="r05-10"></a>

## 05-10 · P3 · 精简 · 减少重复解析和无人接收的状态广播

**位置与方案**　[`src-tauri/src/dsh/parser.rs:93–145`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/parser.rs#L93-L145)、[`252–272`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/parser.rs#L252-L272) 先比较账号集合，再遍历同一数组校验重复项和取目标，最后再次查找毫秒时间。可一次校验并返回选中行与原始时间，保留账号集合一致、重复、倒序和跨请求时间校验。[`src-tauri/src/dsh/auto.rs:258–273`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/auto.rs#L258-L273)、[`465`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/auto.rs#L465) 每轮广播完整状态。仓库前端只有 [`src/components/DshConnection.tsx:75–108`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/DshConnection.tsx#L75-L108) 的可见时缓存轮询，未找到该事件监听。确认无外部消费者后取消无变化的广播，或改为修订变化通知并保留首次拉取。

**验收**　沿用 [`src-tauri/src/dsh/transport_tests.rs:1203–1245`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/transport_tests.rs#L1203-L1245) 的请求序列，正常读数维持三次 RPC，无额外会话查询。用大量会话记录对比同输入下的序列化次数及字节量，状态变化仍能及时显示，隐藏页不增加 IPC。本次未测 CPU 或内存收益。

## 验证范围

对照现有源码与测试断言审查。05-05、05-06 用隔离的 Node 夹具验证了桥内状态，未向真实 Host 发消息。其余触发过程为静态推演或建议测试。正式配置的热加载、订阅自然换周、原生权限与真实安装仍按专项方案和版本说明待验。
