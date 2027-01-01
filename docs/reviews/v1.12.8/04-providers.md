# 04 来源读取、监控与 CLI 桥接

基线为 `5c08d3a`。本节检查本机 Codex、Claude、Antigravity 的发现、采样、缓存、配置写回和轮询。只在读取结果会影响下游行为时追踪到保护入口。路径相对于仓库根目录。

## 需求核对

| 依据 | 实现与结论 |
| --- | --- |
| [README](../../../README.md) 第 93–97 行、[v1.12.6-preview.1](../../releases/v1.12.6-preview.1.md) | [`src-tauri/src/codex/finder.rs:5–109`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/codex/finder.rs#L5-L109) 覆盖环境变量、PATH、安装目录与商店。端到端读取经过 [`codex/client.rs:529–603`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/codex/client.rs#L529-L603)、[`747–818`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/codex/client.rs#L747-L818) 的 App Server 请求与窗口时长识别、[`codex/reader.rs:254–294`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/codex/reader.rs#L254-L294) 的限时重试。停用取消和代次校验见 [`commands/usage.rs:470–498`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/usage.rs#L470-L498)。 |
| [README](../../../README.md) 第 99–113 行、[v1.12.6](../../releases/v1.12.6.md) 第 8 行 | Claude 有状态栏和可选实时两条链路，支持终端登录与 `loginEnded` 提示。实时读取关闭期间的旧请求受代次约束。切换登录与切换读取模式的保护边界不同，见 04-04 至 04-06。 |
| [README](../../../README.md) 第 115–124 行及“数据与隐私”、[v1.12.3](../../releases/v1.12.3.md) | [`src-tauri/src/antigravity/discovery.rs:312–382`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/antigravity/discovery.rs#L312-L382) 跳过替换中和已知不兼容的副本，[`monitor.rs:177–181`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L177-L181)、[`290–309`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L290-L309) 改路径会清缓存并唤醒。显式安装命令与下载校验见 [`commands/providers.rs:616–630`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/providers.rs#L616-L630)、[`antigravity/cli_setup.rs:247–334`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/antigravity/cli_setup.rs#L247-L334)。自动选池仍有 04-01。 |
| [M5](../../implementation-plan.md) 与[缓存保持器需求](../../anthropic-cache-keeper-requirements.md) 第 55–62 行 | [`src-tauri/src/bin/claude_bridge.rs:100–124`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/bin/claude_bridge.rs#L100-L124) 在无额度时也可独立记录。按会话保存、到期计算、两小时内至多 12 条见 [`src-tauri/crates/agent-bridge/src/claude/cache.rs:67–103`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/claude/cache.rs#L67-L103)、[`111–196`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/claude/cache.rs#L111-L196)。设置显示后八位、时间和 token 计数。README 第 113 行只提开发版，实际 [`src/components/ClaudeConnection.tsx:79–118`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/ClaudeConnection.tsx#L79-L118) 没有构建模式限制，[v1.12.0](../../releases/v1.12.0.md) 已列为可选功能，建议按正式版说明同步。 |

<a id="r04-01"></a>

## 04-01 · P1 · 缺陷 · Antigravity 切换模型后可能使用上一个额度池

- **复现与影响**　README 要求自动模式跟随当前模型。用实际 `agent-bridge` 库构造 Claude Sonnet 快照，Gemini 周剩 60%，第三方周剩 8%，周阈值 10%。仅传入 `{"modelId":"gemini-3.1-pro"}` 后实测返回 `ThirdParty / Block`，再补 `modelName: Gemini` 才返回 `Gemini / Allow`。两池用量对调还可能放过本应拦截的请求。
- **定位**　[`src-tauri/crates/agent-bridge/src/antigravity.rs:233–258`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/antigravity.rs#L233-L258)、[`436–457`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/antigravity.rs#L436-L457) 的 `apply_hook_model` 接受仅 ID 更新，却留下旧名称。`detected_pool`（187–208 行）拼接两者，优先匹配 Argon 和第三方。[`src-tauri/src/bin/antigravity_bridge.rs:57–69`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/bin/antigravity_bridge.rs#L57-L69) 立即持久化并调用 `guard_decision`，自动展示也读同一快照。
- **方案与验收**　模型 ID 变化时成对替换 ID 和名称，缺失名称清空。同一 ID 的部分更新保留已知名称。覆盖仅 ID、仅名称、完整输入、占位值、Argon 共享和独立池，断言显示、文件与钩子决策一致。

<a id="r04-02"></a>

## 04-02 · P1 · 缺陷 · 用户自定义命令被当作内置桥接移除

- **复现与影响**　README 第 101 行承诺保留并恢复原状态栏。实测将 `node custom.js --style claude-usage-bridge-alt` 设为状态栏，`node my-claude-usage-bridge-stats.js` 设为已有提示钩子，连接后再断开，两个自定义项都消失。Antigravity 对应标记同样复现。首次备份可能帮助人工找回旧值，但不会自动恢复此后新增的配置。
- **定位**　[`src-tauri/crates/agent-bridge/src/claude.rs:161–165`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/claude.rs#L161-L165)、[`191–215`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/claude.rs#L191-L215)、[`227–263`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/claude.rs#L227-L263) 和 [`antigravity.rs:795–821`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/antigravity.rs#L795-L821)、[`851–879`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/antigravity.rs#L851-L879) 的 `is_ours` 对整条命令做子串检测。Antigravity 的 `connect_hooks/disconnect_hooks`（882–907 行）还会整组替换或删除同名键。
- **方案与验收**　识别桥接程序文件名和完整参数组合，兼容现存长路径、短路径、引号及已注册的 shim。不能明确归属时保留原项，遇到同名外部组提示冲突。新增仅目录、脚本名或参数含标记的用例，连续两次连接和断开后对比原 JSON。保留合法旧版命令修复用例。

<a id="r04-03"></a>

## 04-03 · P1 · 缺陷 · 多套 Claude 配置会串用和错误恢复原状态栏

- **触发与证据**　按 README 第 101 行分别以 `CLAUDE_CONFIG_DIR=A`、`B` 启动应用并依次连接，两边原有不同状态栏。路径由 [`src-tauri/src/claude/install.rs:35–40`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/claude/install.rs#L35-L40) 区分，但 `connect/disconnect`（83–110 行）共用 `claude-bridge.json`（[`src-tauri/crates/agent-bridge/src/claude.rs:19`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/claude.rs#L19)、[`lib.rs:36–49`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/lib.rs#L36-L49)）。第二次连接覆盖第一次的记录，两个终端的 [`src-tauri/src/bin/claude_bridge.rs:129–135`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/bin/claude_bridge.rs#L129-L135) 都读取 B 的命令。回到 A 断开，会恢复 B 的命令并删除共享记录。以共享记录最后一次写入值调用原库的 `disconnect`，实测 A 恢复为 B。未启动真实 CLI。
- **方案与验收**　按规范化配置目录隔离原状态栏记录，安装器与助手共用解析规则。旧记录仅在可确认归属时沿用，无法确认则提示核对。读取失败应单列，避免 [`lib.rs:146–148`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/lib.rs#L146-L148)、[`243–257`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/lib.rs#L243-L257) 把损坏的文件当作没有原状态栏。用两套临时目录交替连接、重启、逆序断开，核对命令、备份、残留文件及损坏记录处理。

<a id="r04-04"></a>

## 04-04 · P2 · 缺陷 · Claude 换号期间的实时响应仍可替换当前快照

- **触发与影响**　A 的请求发出后客户端切至 B，B 的状态栏写入新快照，再让 A 返回。文件读取会拒绝明确不一致的身份（[`src-tauri/src/claude/source.rs:21–33`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/claude/source.rs#L21-L33)），实时路径的 `fetch`（[`src-tauri/src/claude/live.rs:328–360`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/claude/live.rs#L328-L360)）只省略账号，仍返回成功。[`src-tauri/src/commands/usage.rs:321–326`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/usage.rs#L321-L326)、[`350–366`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/usage.rs#L350-L366) 写入缓存和共享文件，后续缓存命中也不复查账号。切换外部登录不会改变应用设置代次。此时旧额度会以身份未知的新读数展示，B 的快照可能被覆盖。
- **方案与验收**　区分身份不可得与已知账号切换。前后身份冲突时撤销结果并重读当前账号，已知冲突的缓存不复用。提交时比较同源采样时间，防止旧响应倒写。以可阻塞的假请求验证 A→B、A→未知、同账号新状态栏先到，以及两次都无身份的兼容行为。核对 UI、共享文件、缓存和后续重新读取。

<a id="r04-05"></a>

## 04-05 · P2 · 需求缺口 · 重开 Claude 实时读取会重置续期冷却时间

- **触发与影响**　README 第 103–105 行约定每分钟至多一次用量请求、每十分钟至多一轮 CLI 续期。[`src-tauri/src/claude/live.rs:35–42`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/claude/live.rs#L35-L42)、[`148–165`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/claude/live.rs#L148-L165) 将限频时间与缓存放在一个状态中，[`src-tauri/src/monitor.rs:177–178`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L177-L178)、[`284–289`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L284-L289)、[`304–312`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L304-L312) 开关变化时整份重置并立即唤醒。一次认证失败并尝试续期后，在 600 秒内关闭再开启实时读取，登录仍可续期且仍失效时，可再次启动续期。一般成功读数的 60 秒限制也可被重置。另外 [`commands/usage.rs:330–347`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/usage.rs#L330-L347) 在实际 HTTP 认证失败且续期成功时会立即重试，现有说明未列该例外。
- **方案与验收**　保留独立的续期冷却时间和普通请求最早时间，切换时只清除结果和旧授权状态。明确登录窗口关闭、认证续期后重读的允许条件，同步四种语言说明。用可控时钟和请求计数器覆盖 59/60 秒、599/600 秒、反复开关与认证成功后重读。保留停用后不得继续执行旧命令的测试。

<a id="r04-06"></a>

## 04-06 · P2 · 待验证 · 登录窗口关闭后可能只等到旧请求完成

- **证据与时序**　[登录刷新要求](../../../README.md)第 107 行。旧请求还在等待时关闭登录窗口，[`src-tauri/src/commands/providers.rs:502–516`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/providers.rs#L502-L516)、[`547–553`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/providers.rs#L547-L553) 的 `refresh_claude_connection` 清除缓存并请求立即轮询，以出现任意成功或失败作为完成条件。尚未返回的旧请求仍可提交，[`commands/usage.rs:350–353`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/usage.rs#L350-L353)、[`525–529`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/usage.rs#L525-L529)、[`559–568`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/usage.rs#L559-L568) 的完成操作会覆盖立即轮询期限。旧响应可满足等待条件，新登录一次也没被用来读数。此项涉及 Windows 调度，未做整机复现。
- **方案与验收**　将登录完成纳入读取代次，或保存单调的待刷新序号，刷新完成只消费启动前的序号。让旧请求停在屏障，关闭登录窗口后再分别返回旧 401 和成功，检查新登录必须触发一次新请求，超时后不报已完成，停用监控时不请求。

<a id="r04-07"></a>

## 04-07 · P2 · 缺陷 · 极端限流时间能中止 Claude 轮询任务

- **证据与影响**　[`src-tauri/src/claude/live.rs:315–325`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/claude/live.rs#L315-L325)、[`344–351`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/claude/live.rs#L344-L351) 接受任意可解析的 `u64` 秒数。[`src-tauri/src/live_poll.rs:47–62`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/live_poll.rs#L47-L62) 的 `record` 直接把时长加到 `Instant`。提取原状态机，以简化的失败结构传入 `u64::MAX`，Linux 下实测时间相加溢出并 panic。[`monitor.rs:510–524`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L510-L524) 的单来源循环没有自动重建路径。仅证实异常值下的行为，未见真实服务返回此值。
- **方案与验收**　使用 `checked_add` 并明确不可表示的延迟如何记录和回退，避免立即重试。校验缺失、正常 60/600 秒、非法值、极大值，保证无 panic、轮询可恢复并遵守有效延迟。

<a id="r04-08"></a>

## 04-08 · P2 · 待验证 · 本机 Codex 对冲突身份和额度池仍按成功处理

- **证据与影响**　[本机 Codex 方案](../../codex-weekly-quota-activation-plan.md)第 15 行要求同账号、同额度池。取 [`src-tauri/src/codex/client.rs:704–819`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/codex/client.rs#L704-L819) 原解析函数做离线回放。外层 `accountId=A`，`rateLimitsByLimitId.codex.accountId=B`，主窗口已用 99%，结果为 A 已用 99%。改为两处均为 A、内部 `limitId=different` 仍解析成功。`extract_account_id` 取首个非空值，`parse_usage_result` 只检查旧式单桶的内部标识。若上游返回这种冲突，读数可传给 [`src-tauri/src/commands/usage.rs:67–83`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/usage.rs#L67-L83)、[`513–550`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/usage.rs#L513-L550) 的采样与控制路径。尚未验证实际 App Server 会产生此类回包。
- **方案与验收**　先明确各兼容字段的身份语义，只在等价字段明确冲突或额度池不符时拒绝该样本，保留旧版缺字段的展示行为。补充一致、缺失、冲突、独立额度池和新旧格式并存的协议夹具，校验冲突既不建基线也不触发动作。

<a id="r04-09"></a>

## 04-09 · P2 · 需求缺口 · M5 自动保温仍在验证阶段

**规划中仍未交付**　M5 的自动保温未实现。当前无按原会话确认暂停与空闲、独立预算、续期调度及验证长前缀命中的闭环。按专项需求第 2–6 节，应先用独立测试会话对照第 55 分钟保温与第 65 分钟冷恢复的总消耗，验证无后续工具或任务、无预留额度消耗、切换与取消不补发。证据不足时维持只读，不将该阶段计入当前版回归。相关实现及缺失的动作入口可从 [`src/components/ClaudeConnection.tsx:79–118`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/ClaudeConnection.tsx#L79-L118)、[`src-tauri/src/commands/providers.rs:446–475`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/providers.rs#L446-L475) 和 [`src-tauri/src/bin/claude_bridge.rs:100–138`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/bin/claude_bridge.rs#L100-L138) 对照。若后续通过验证，按会话与到期事件去重，执行前复核会话、预算、额度、取消状态，结果未知时禁止自动重发。

<a id="r04-10"></a>

## 04-10 · P3 · 精简 · 区分长期单窗口与临时缺读，减少持续快轮询

- **依据与证据**　README 第 97 行说明近阈值加速。提取 [`src-tauri/src/polling.rs:43–106`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/polling.rs#L43-L106) 的原状态机，以最小偏好和读数结构回放。常规间隔 60 秒、保护开启、只有周额度，剩余依次为 2%、100%、100%、100%、100%，五次计算均为 15 秒。恢复条件要求两窗口均已远离阈值。短暂缺失时保持快轮询有现有测试保护，长期单窗口也会一直加速。实际外部请求次数还受各来源限频约束。
- **方案与验收**　仅在来源能明确表明长期只提供一个窗口时，按该窗口连续两份新鲜读数恢复。无法区分时保留现策略。不要用用户隐藏某窗口作为依据。比较单窗口、两个窗口暂缺其一和恢复途中再次低额的计时轨迹，同时记录实际 CLI 进程启动数。

<a id="r04-11"></a>

## 04-11 · P3 · 精简 · 减少无关设置提交引起的桥接文件写入

- **证据与影响**　[`src-tauri/src/commands/settings.rs:1122`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/settings.rs#L1122) 触发的 [`src-tauri/src/monitor.rs:19–37`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L19-L37)、[`148–169`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L148-L169)、[`233`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L233)、[`266–270`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L266-L270) 的 `synchronize` 即使偏好没变也执行 `sync_guard`。两个来源重新生成独立文件，[`src-tauri/crates/agent-bridge/src/lib.rs:159–184`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/lib.rs#L159-L184) 每次都要写临时文件、同步磁盘并替换。只改界面设置也会付出这部分开销。
- **方案与验收**　将两个来源的配置投影提取为纯函数。仅对上次同步成功、目标文件仍与目标内容相同的场景跳过重写，继续更新已应用修订。首次启动、文件丢失、外部修改、失败重试要重新校验。以写入计数和提交耗时比较连续调整透明度、切换语言、改变阈值、文件暂时被占用的场景。保留手动修复路径。

## 验证边界

04-01 至 04-03 的库级回放未使用真实设置文件或真实命令。04-07、04-08、04-10 以原函数配合隔离类型运行，未启动整个 Tauri 进程。其余为静态调用链检查，尚需 Windows x64 和 ARM64 上针对真实 CLI 版本、登录、换号、并发回调及文件占用复验。
