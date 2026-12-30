# 03 用量历史、图表与消耗速率

审查基线为 `5c08d3a`。优先处理采样失真、文件损坏与删除语义，再修正展示和计算。以下路径均相对于仓库根目录。已对读写、估算和图表的部分函数进行[隔离回放](verification.md)，其余结论来自静态调用链与现有测试。

## 需求核对

| 依据 | 当前实现与判断 |
| --- | --- |
| [统一实施方案](../../usage-history-unified-implementation-plan.md) 第 7–11、15–19 行 | [`src/components/HistoryView.tsx:256–268`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/HistoryView.tsx#L256-L268) 与 [`src/components/SettingsView.tsx:540–552`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SettingsView.tsx#L540-L552) 共用 `historyShowUsed` 和翻译。四档查询范围在 [`src/history.ts:6–13`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/history.ts#L6-L13)，后端 [`src-tauri/src/commands/history.rs:65–69`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/history.rs#L65-L69) 限制最长 90 天。阶段一有实现。 |
| [统一实施方案](../../usage-history-unified-implementation-plan.md) 第 25–37 行及 [v1.11.0-preview.2](../../releases/v1.11.0-preview.2.md) | [`src-tauri/src/config.rs:48–68`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L48-L68)、[`399–400`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L399-L400)、[`468`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L468) 缺省和未知保留值保护全部历史。[`src-tauri/src/commands/mod.rs:231–234`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/mod.rs#L231-L234) 启动应用已保存期限，[`commands/settings.rs:1062–1069`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/settings.rs#L1062-L1069)、[`1111–1116`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/settings.rs#L1111-L1116) 先保存再清理。UTC 日历月截止、缩短预览和确认已实现。阶段二仍有下列损坏行、停录、清理及文案偏差。 |
| [v1.12.8 发布说明](../../releases/v1.12.8.md) 第 6 行 | [`src-tauri/src/history/mod.rs:154–167`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/mod.rs#L154-L167)、[`386–411`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/mod.rs#L386-L411) 按已核验配置与账号组合划分 DSH 历史，保留旧键读取，未见主动合并。此处检查身份传入后的分组，不代表已在真实 Host 重启环境验收。 |
| [README](../../../README.md) 第 72、130–142 行 | [`src-tauri/src/commands/usage.rs:491–539`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/usage.rs#L491-L539) 同一次读取更新估算与本地历史，读数提交前检查代次。[`src-tauri/src/presentation.rs:37–49`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/presentation.rs#L37-L49) 实现个性化、加权和经典的逐级回退。校准与图表读取分离。重复样本处理见 03-04。 |

原始方案中固定保留 90 天、只画已用量已由统一方案取代。原方案开头已注明历史窗口不记忆位置。旧预测数据导入仍属统一方案第三阶段待评审事项，不能用插值补造正式读数。以上均不列作漏实现。

<a id="r03-01"></a>

## 03-01 · P2 · 缺陷 · 缓存过期后的显示值会被写回过去的采集时刻

- **依据与触发**　统一方案第 11 行限定为真实读数。[`src-tauri/crates/agent-bridge/src/lib.rs:58–69`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/lib.rs#L58-L69) 的 `WindowSnapshot::at` 在重置后返回已用 0、无重置时间。[`src-tauri/src/antigravity/source.rs:44–98`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/antigravity/source.rs#L44-L98)、[`185–203`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/antigravity/source.rs#L185-L203) 已有夹具在 t 采集已用 20%、t+5 重置，t+6 读取时显示 0%。此时若历史还没有该样本，[`src-tauri/src/history/mod.rs:210–237`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/mod.rs#L210-L237) 的 `record_for` 用 t 作时间戳，却把 0% 写入五小时历史。Claude 五小时已取原值，但 [`src-tauri/src/claude/source.rs:45–70`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/claude/source.rs#L45-L70) 的周窗口和 Antigravity 的周窗口同样经过投影。
- **影响**　首次加载缓存、离线回退或重启恰逢重置时，图表可能丢失峰值并提前标记重置。已保存同一时间戳的记录由 `should_record` 拦截，不会被覆盖。
- **方案与验收**　适配器分开传递采集时的窗口与当前显示窗口，历史只使用采集值。不能把通知专用的身份校验当成原始数据是否存在的判据。沿用上述夹具验证浮窗仍显示 0%，历史在 t 仍是 20% 且保留 t+5。再覆盖 Claude 周额度、旧 Argon、重复读取与超过 10 分钟的缓存。

<a id="r03-02"></a>

## 03-02 · P2 · 需求缺口 · 完整坏行被静默过滤，边界月重写会丢弃原行

- **依据与触发**　统一方案第 37 行要求报告损坏行，[README](../../../README.md) 第 37 行允许跳过中断的尾行。在临时月文件中插入以换行结尾且无法解码的记录。[`src-tauri/src/history/store.rs:71–80`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/store.rs#L71-L80)、[`387–409`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/store.rs#L387-L409) 的 `read_month`、`scan_preview` 都跳过解码失败。`with_visible_rows`（496 行）只以目录或 I/O 失败决定 `partial`。整月均损坏时 [`src-tauri/src/commands/history.rs:43–47`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/history.rs#L43-L47) 会隐藏该来源。边界月 `rewrite_boundary`（store.rs:328–349）还会删除无法判断日期的行，即使预览没有统计到这些行。
- **方案与验收**　共用按行解码器，区分未完成尾行、完整坏行和 I/O 错误。对完整坏行返回部分读取警告与数量，边界月遇未知日期应保留原行或中止替换并报错。覆盖中间损坏、全文件损坏、未换行尾部和重试恢复，检查原文件字节、预览与列表提示。保留 store.rs:870–885 对中断尾行的兼容行为。

<a id="r03-03"></a>

## 03-03 · P2 · 需求缺口 · 停录后长期运行可能不再执行到期清理

- **依据与触发**　统一方案第 9、32 行要求停录后仍受所选期限约束。启动选三个月并关闭记录，保持运行数天且不开历史窗口。[`src-tauri/src/history/mod.rs:253–259`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/mod.rs#L253-L259) 在调用存储层前直接返回。[`src-tauri/src/history/store.rs:286–309`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/store.rs#L286-L309)、[`352–369`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/store.rs#L352-L369)、[`452`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/store.rs#L452)、[`491`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/store.rs#L491) 的 `prune_if_due` 依赖设置、追加、查询或已有错误时的预览触发。24 小时常量仅限频，没有独立唤醒。过期行将继续留在磁盘，直至下次触发或重启。
- **方案与验收**　在现有维护任务中按到期时间触发一次受锁保护的清理，复用修订事件、失败退避和休眠恢复，避免每次轮询扫描文件。临时目录和可控时钟跨过整月与边界月，停录且不查询，直接核对磁盘。再测全部保留、重启与暂时锁定文件。

<a id="r03-04"></a>

## 03-04 · P2 · 缺陷 · 同一低读数重放会确认用量回落

- **依据与触发**　README 第 72 行要求新鲜、连续样本。[`src-tauri/src/codex/burn_rate.rs:878–899`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/codex/burn_rate.rs#L878-L899) 的测试约定单次回落待确认。固定账号、重置时间不变，按（秒，已用百分比）传入 (1000,20)、(1060,21)、(1120,18)、(1120,18)。`accept_quota_sample`（564–619 行）首次仅记候选，第二次只检查候选存在，未比较候选时间，直接清除跨越事件并以 18% 重建基线。[`src-tauri/src/claude/source.rs:16–34`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/claude/source.rs#L16-L34)、[`62`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/claude/source.rs#L62) 允许重复读同一文件。
- **影响与方案**　一次异常读数就可能重置速率和学习区间。普通回落确认需严格晚于候选及已接受样本，重复或倒序候选保持原状态，真实周期切换单独处理。重放上述序列应保留 21% 基线，随后 (1180,22) 应正常增长。另一路 (1180,19) 才确认回落。覆盖序列化重启、迟到样本与周窗口共用逻辑。

<a id="r03-05"></a>

## 03-05 · P2 · 缺陷 · 降采样后可能跨缺失窗口连线

- **依据与触发**　[剩余额度时间线方案](../../usage-history-remaining-chart-plan.md) 第 11、20 行要求保留缺失和断线。[`src-tauri/src/history/query.rs:328–381`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/query.rs#L328-L381)、[`395–419`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/query.rs#L395-L419) 的 `sample_mask` 在超过 1,200 行后保留桶首尾、极值、账号或池切换、长间隔及重置边界，未保留单项从有值到无值的变化。构造 2,400 条每分钟采样，同一桶内五小时值递增、中间一条为 null，周额度持续递增，重置时间不变。中间行不是任何极值，掩码可能跳过它，保留点仍属同一段。
- **影响与方案**　[`src/history.ts:172–199`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/history.ts#L172-L199) 的 `linePath` 与 `isolatedPoints` 无法还原缺失。实测前端函数，35、缺失、37 生成两次 M，移除中间点后变成 M 加 L。建议保留每类窗口可用性切换的两侧，或按窗口返回分段标识，不打断连续的周曲线。
- **验收**　同组数据在 1,200 行上下和 90 天视图均保持相同断线与孤立点，周线连续。测量高频交替缺失时的返回点数与 IPC 大小。

<a id="r03-06"></a>

## 03-06 · P2 · 需求缺口 · 手动清空失败与按期限清理失败共用重试状态

- **依据与触发**　统一方案第 33 行明确两项操作独立。设为全部保留，先访问历史完成一次自动清理，随后让一个正常可读的文件暂时无法删除。[`src-tauri/src/history/store.rs:534–557`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/store.rs#L534-L557) 的 `clear` 将错误写入 `cleanup_error`。操作后一分钟内重取统计时，若未到退避时间，[`src/components/SettingsView.tsx:438–456`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SettingsView.tsx#L438-L456)、[`479–493`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SettingsView.tsx#L479-L493)、[`533–539`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SettingsView.tsx#L533-L539)、[`564–565`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SettingsView.tsx#L564-L565) 可同时显示清空失败和清理重试。后者调用 [`src-tauri/src/commands/history.rs:80–91`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/history.rs#L80-L91) 的 `retry_cleanup`，只重新应用期限。即使解除占用也不会再清空该文件，且通用清理错误可能消失。
- **方案与验收**　分开记录清空与保留策略错误，清空失败提示部分文件可能已删，并引导用户重新确认清空。避免自动重做手动清空而误删新读数。期限清理应显示经过脱敏的错误原因，现有界面只判断错误是否存在。用临时目录模拟部分失败、解除占用、新增读数及两类重试，核对按钮语义、文件和修订事件。

<a id="r03-07"></a>

## 03-07 · P3 · 缺陷 · 窗口峰值显示 100% 却显示未触顶

- **依据与触发**　[原始规划](../../usage-history-plan.md) 第 64 行定义触顶为达到 100%。[`src-tauri/src/history/query.rs:15`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/query.rs#L15)、[`268–286`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/query.rs#L268-L286) 使用 99.95 判断，[`src/history.ts:120–123`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/history.ts#L120-L123) 对大于等于 10 的值取整，[`src/components/history/WindowTable.tsx:59–62`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/history/WindowTable.tsx#L59-L62) 分别显示两者。从 `src/history.ts` 通过 esbuild 内存打包后调用 `formatPercent`，99.60 得到 100%，按后端常量判断仍为未触顶，剩余显示 0.4%。99.95 则已算触顶，表中未用量显示 0.1%。
- **方案与验收**　窗口峰值与未用额度采用时间线已有的两位小数上限，按保存精度判断是否达到 100%。若产品需要容差，应明示“接近触顶”的含义。覆盖 99.50、99.60、99.94、99.95、99.99、100，核对峰值、触顶、首次触顶时间与剩余量，不改保护判断。

<a id="r03-08"></a>

## 03-08 · P3 · 需求缺口 · 界面混淆查询起点和实际记录起点

- **依据与触发**　统一方案第 10、27 行区分查询范围与磁盘保留，要求解释旧记录无法补齐。保留全部且连续记录超过 90 天，[`src-tauri/src/history/store.rs:67–69`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/store.rs#L67-L69)、[`492–497`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/store.rs#L492-L497) 先过滤，再由 [`src-tauri/src/history/query.rs:433`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/query.rs#L433) 取首行作为 `recording_since`。[`src/components/HistoryView.tsx:161–162`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/HistoryView.tsx#L161-L162)、[`182`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/HistoryView.tsx#L182) 和 [`src/i18n.ts:857`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/i18n.ts#L857) 仍显示“自某日起记录”。只有更早文件时会显示“暂无用量历史”（i18n.ts:855），与设置中磁盘统计并存。设置提示（914 行）未说明已清除读数无法补回。
- **方案与验收**　改为“近 90 天内最早可见读数”，空态说明查询上限。在保留期限旁说明只保留现存和今后读数。四种语言分别覆盖新用户、停录、仅有旧文件和跨 90 天数据，无需每次扫描全部历史。

<a id="r03-09"></a>

## 03-09 · P3 · 精简 · 统一展示模式选择与估算样本过滤

- **依据与位置**　统一方案第 15–19 行要求两入口使用同一契约。[`src/components/HistoryView.tsx:256–268`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/HistoryView.tsx#L256-L268) 与 [`src/components/SettingsView.tsx:540–546`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SettingsView.tsx#L540-L546) 重复维护选项和布尔映射。[`src-tauri/src/codex/burn_rate.rs:685–715`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/codex/burn_rate.rs#L685-L715) 的 `estimate_rate` 和 [`src-tauri/src/codex/burn_rate/weighted.rs:42–96`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/codex/burn_rate/weighted.rs#L42-L96) 的 `weighted_fit` 重复按分段、时间上界、证据期限筛选，后者依次生成三个临时向量。
- **方案与验收**　将两处选择框的标签、选项和变更判定提取为受控组件，外层保留各自布局及只读规则。估算器仅共享合格事件迭代器，保留加权局部窗口与经典算法不同的跨度判断。对照现有用例验证无回调、设置回滚、零值、过期边界、跨段和 64 个事件的输出一致。样本本已有界，未测得性能瓶颈，不建议为此重写算法。

<a id="r03-10"></a>

## 03-10 · P2 · 需求缺口 · 已知的额度重置仍被画成连续折线

- **依据与实测**　[剩余额度时间线验收标准](../../usage-history-remaining-chart-plan.md)第 25 行要求重置前后不连成连续消耗。向原 `query::view` 传入相隔 60 秒的两条读数，五小时已用从 90% 降到 1%，旧截止时间在两点之间的第 30 秒，新截止时间向后推 18,000 秒。周已用一直是 20%。结果含一条正确的五小时重置标记，但两点均为段 0。把结果传给原 `linePath`，以相对秒数和剩余百分比为坐标，得到 `M0.0,10.0L60.0,99.0`，将瞬时重置表现成了 60 秒连续上升。该问题在两点数据下即可复现，与 03-05 的降采样无关。
- **定位与方案**　[`src-tauri/src/history/query.rs:328–330`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/query.rs#L328-L330)、[`400–417`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/query.rs#L400-L417)、[`426`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/history/query.rs#L426) 仅按时间缺口、账号和池更新公共段号。[`src/components/history/TimelineChart.tsx:33–37`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/history/TimelineChart.tsx#L33-L37)、[`100–115`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/history/TimelineChart.tsx#L100-L115) 单独绘制重置竖线，[`src/history.ts:176–199`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/history.ts#L176-L199) 生成曲线和孤点时没有读取重置标记。让各窗口在其重置标记两侧各起新段，曲线与孤点共用一次判定。可在线性遍历已排序的点和标记时处理，避免把五小时重置误用于周曲线。
- **验收**　上述输入应生成两个五小时孤点、一条周线及一条竖线。覆盖重置恰落在采样时刻、已用与剩余两种模式、缺读与重置重叠、多个窗口同时重置。统计值与磁盘记录不变。

## 验证边界

本次未读写用户历史，未在 Windows 上执行文件占用、休眠或实际订阅切换。03-02、03-04、03-05 的 Rust 回放输入及结果见[验证记录](verification.md)。03-10 串联了真实 Rust 查询和前端路径函数，未渲染桌面。历史刷新仍有全量重查，已有[空闲与历史页评审](../v1.12.6-idle-history.md)第 46–47 行给出测量及合并建议，沿用原计划，不重复计入缺陷。
