# 07 配置持久化、跨窗口编辑与退出保存

审查基线为 `5c08d3a`。建议先处理退出重试把周激活切回旧来源的问题，再处理跨窗口冲突与配置迁移。下列保存失败均可用测试替身注入，无需修改用户现有配置。

## 需求核对

| 依据 | 已实现行为与边界 |
| --- | --- |
| [README 第 37–39 行](../../../README.md)和[数据目录决策](../../data-root-decision.md) | [`src-tauri/src/lib.rs:43–50`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/lib.rs#L43-L50)、[`src-tauri/src/lib.rs:97–123`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/lib.rs#L97-L123) 先注册单实例，再从原运行目录加载。[`src-tauri/src/config.rs:839–910`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L839-L910) 拒绝非对象、不可解析和未来架构的配置，保留扩展字段，写临时文件、同步后替换。可解析的局部异常见 07-03 至 07-05。 |
| [v1.12.5 第 6 行](../../releases/v1.12.5.md)与[预览版 S1–S4](../v1.12.5-preview.1-execution.md) | [`src/settingsQueue.ts:25–30`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/settingsQueue.ts#L25-L30) 分层合并快照、未决编辑与草稿。[`src-tauri/src/commands/settings.rs:1016–1076`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/settings.rs#L1016-L1076) 的 `apply_settings_patch` 串行处理写入，保存后递增修订。[`src/components/SettingsView.tsx:138–190`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SettingsView.tsx#L138-L190) 普通关窗等待通用和周设置。[`src-tauri/src/exit.rs:17–18`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/exit.rs#L17-L18)、[`src-tauri/src/exit.rs:234–330`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/exit.rs#L234-L330) 主动退出等待现存的设置、托盘和历史窗口，校验回执来源，超时可重试、放弃或取消。 |
| [v1.12.6](../../releases/v1.12.6.md)、[v1.12.7](../../releases/v1.12.7.md)与[v1.12.8](../../releases/v1.12.8.md) | [`src-tauri/src/config.rs:171–187`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L171-L187)、[`src-tauri/src/config.rs:575–590`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L575-L590) 新来源默认自动，老配置缺少显示模式时继承原偏好，保留已有独立模式。沿用架构 v5。最新周窗口判定、投递及 DSH 重新绑定分别见 [01](01-weekly.md) 和 [05](05-dsh.md)。本模块只检查编辑与保存。 |

<a id="r07-01"></a>

## 07-01 · P1 · 缺陷 · 退出重试可能把周激活切回已被替代的来源

- **触发与影响**　Codex、DSH 都关闭时，开启 Codex 并让第一次配置落盘失败。切到 DSH 页成功开启 DSH。主动退出并选择重试，若 Codex 已恢复可用，旧草稿会重新启用 Codex、关闭刚保存的 DSH。下一次符合激活条件时可能在用户已放弃的来源发送消息。退出对话框只提示失败窗口，未说明会切换来源。此处重试的是设置保存，与手动重发消息无关。
- **证据**　[`src/components/SettingsView.tsx:117–150`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SettingsView.tsx#L117-L150)、[`src/components/SettingsView.tsx:192–200`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SettingsView.tsx#L192-L200) 各来源独立保存，切页不丢草稿，重试调用全部编辑器。[`src/hooks/useWeeklyActivationEditor.ts:84–101`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/hooks/useWeeklyActivationEditor.ts#L84-L101)、[`src/hooks/useWeeklyActivationEditor.ts:117–173`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/hooks/useWeeklyActivationEditor.ts#L117-L173) 的 `read` 只更新确认值，失败保留 `pending`，`retry` 按旧值重新申请意图。[`src-tauri/src/weekly_activation.rs:256–262`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L256-L262)、[`src-tauri/src/weekly_activation.rs:309–319`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L309-L319)、[`src-tauri/src/weekly_activation.rs:439–456`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L439-L456) 撤销的是先前的互斥请求，新申请仍可覆盖另一来源。该路径违背 v1.12.5 保留最新编辑的要求，即使最终仍只有一个来源启用。
- **方案与验收**　让 Codex 与 DSH 的启用操作共享递增序号。另一来源成功启用后将旧的启用草稿标为已替代，批量重试跳过它，用户明确再次切换才发新请求。保留独立模型编辑及关闭失败。双向模拟以上时序，检查退出重试和重启后都保留最后选中的来源，Antigravity 独立失败仍能重试。

<a id="r07-02"></a>

## 07-02 · P2 · 缺陷 · 其他窗口已保存新值，旧失败仍可覆盖它

- **触发与实测**　设置页改语言失败，随后从托盘成功改成另一语言，再退出并重试。用原 `SettingsQueue` 注入失败回执和广播，初始 `en-US` 修订 1，`zh-CN` 写失败，`drain()` 返回 false。收到修订 2 的 `ru-RU` 后界面已显示俄语，失败数仍为 1。恢复写入并调用 `drain(true)` 返回 true，修订 3 又变成 `zh-CN`。
- **证据**　[`src/components/SettingsView.tsx:302–308`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SettingsView.tsx#L302-L308)、[`src/components/TrayMenuView.tsx:457–459`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/TrayMenuView.tsx#L457-L459) 均写 `language`。[`src/settingsQueue.ts:63–73`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/settingsQueue.ts#L63-L73)、[`src/settingsQueue.ts:107–119`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/settingsQueue.ts#L107-L119)、[`src/settingsQueue.ts:137–155`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/settingsQueue.ts#L137-L155)、[`src/settingsQueue.ts:166–191`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/settingsQueue.ts#L166-L191) 的 `receive` 不核对失败字段，本地 `edit` 才删除同名失败。[`src/hooks/useExitDrain.ts:21–38`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/hooks/useExitDrain.ts#L21-L38) 和 [`src-tauri/src/exit.rs:280–330`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/exit.rs#L280-L330) 把重试传给各窗口，旧字段会作为新操作提交。v1.12.5 的跨窗口同步仅在正常保存时满足这组操作。
- **方案与验收**　记录每个失败字段编辑前的值和修订。较新快照已等于目标时清除失败，变成第三个值时标记冲突并展示新旧值，批量重试不得自动覆盖。保存端也核对该字段基值，避免最后一次广播与重试间的竞态。覆盖广播先于失败回执、迟到旧回执、无关字段更新、其他来源嵌套字段和自启专用命令。

<a id="r07-03"></a>

## 07-03 · P2 · 缺陷 · 旧配置一个坏字段会让有效的保护设置一起丢失

- **触发与实测**　用 `{"schemaVersion":2,"autoPauseOnLowQuota":true,"autoPauseFiveHourThresholdPercent":10,"fiveHourResetNotification":false,"refreshIntervalSeconds":50}` 调用 `from_json_migrated`，Codex 得到开启保护、10%、关闭通知。仅把 50 改为字符串 `"50"`，结果变成关闭保护、5%、开启通知。只影响需要继承旧顶层字段的配置，完整的 v5 嵌套配置不走此继承路径。
- **证据**　[`src-tauri/src/config.rs:474–491`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L474-L491)、[`src-tauri/src/config.rs:555–559`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L555-L559) 对整个 `LegacyTopLevelFields` 使用 `unwrap_or_default`。[`src-tauri/src/config.rs:592–653`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L592-L653) 从整组默认值继承，[`src-tauri/src/config.rs:853–879`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L853-L879) 的 `initialize_settings` 可将错误的嵌套值写回。即使旧顶层键仍保留，下次启动也会优先读新值。与 README 异常配置保护及原偏好延续要求有偏差。
- **方案与验收**　按字段读取旧值，只让无效刷新间隔回退。保护字段本身歧义时报告错误并保留原文件。逐个破坏旧字段并连续启动两次，确认其余有效值、显式嵌套覆盖和未知扩展均保留。

<a id="r07-04"></a>

## 07-04 · P2 · 需求缺口 · DSH 配置只缺部分字段时误用本机保护阈值

- **触发与实测**　[DSH 订阅说明第 34 行](../../dsh-subscription.md)约定两个默认阈值均为 0%。`{"schemaVersion":5,"providerPreferences":{"dsh":{"protectionEnabled":true}}}` 实测得到五小时 5%、每周 2%。分别填字符串 `"0"` 和负数 `-1` 也得到 5%、2%。正常全新配置没有此问题。重新选定保护目标且读数有效时，恢复出的较高阈值可能提前触发暂停。
- **证据**　[`src-tauri/src/config.rs:147–150`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L147-L150) 的 Serde 通用默认值与 [`src-tauri/src/config.rs:171–187`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L171-L187) 的 `default_for(Dsh)` 不同。[`src-tauri/src/config.rs:499–526`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L499-L526) 先剔除坏字段，[`src-tauri/src/config.rs:597–618`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L597-L618) 对 v4、v5 已存在的 DSH 子对象不再按来源补缺。
- **方案与验收**　每个缺失阈值从该来源的默认对象补齐，仅旧版允许继承时读取对应旧字段。覆盖整项缺失、单阈值缺失、非法类型、有效零值和显式非零值，验证本机阈值与 DSH 相互独立，保存再读结果不变。

<a id="r07-05"></a>

## 07-05 · P2 · 缺陷 · 启动加载接受界面禁止的零缩放

- **触发与实测**　手工编辑或恢复异常文件后，`{"scalePercent":0,"backgroundTransparencyPercent":129}` 经迁移仍为 0 和 129。[`src/components/OverlayView.tsx:119–120`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/OverlayView.tsx#L119-L120)、[`src/components/OverlayView.tsx:322–323`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/OverlayView.tsx#L322-L323)、[`src/components/OverlayView.tsx:387–388`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/OverlayView.tsx#L387-L388) 直接生成零倍变换和负背景系数，胶囊可能不可见。正常滑块不会产生该输入。
- **证据**　[README 第 49 行](../../../README.md)规定缩放范围。[`src/components/SettingsView.tsx:358–361`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SettingsView.tsx#L358-L361)、[`src-tauri/src/commands/settings.rs:471–485`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/settings.rs#L471-L485) 限定 100–250、步长 5 和透明度 0–80。[`src-tauri/src/config.rs:362–365`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L362-L365)、[`src-tauri/src/config.rs:659–699`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L659-L699) 读入无符号数后未复用约束。
- **方案与验收**　复用范围和步长判定。加载异常时保留原文件，提示用户并提供恢复为 175%、23% 的选项。覆盖零、边界、非整步、极大值和合法的 1% 透明度，验证界面预览与重启一致。

<a id="r07-06"></a>

## 07-06 · P2 · 缺陷 · 自启写入失败时可能回滚到错误的系统状态

- **触发与影响**　安装版设置记录关闭，但同名 Windows 启动项已被外部恢复。用户点开启，系统操作成功、配置保存失败，此时补偿会删除原本存在的启动项。[改名方案第 99、120 行](../../product-renaming-plan.md)要求升级后维持单一有效入口。
- **证据**　[`src-tauri/src/lib.rs:119–123`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/lib.rs#L119-L123) 注册旧名称，[`src/components/SettingsView.tsx:310–311`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SettingsView.tsx#L310-L311) 和 [`src/components/TrayMenuView.tsx:581–587`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/TrayMenuView.tsx#L581-L587) 使用配置值。[`src-tauri/src/commands/mod.rs:478–504`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/mod.rs#L478-L504) 的 `set_autostart` 加锁后取内存 `auto_start` 作旧值，未读取插件实际状态。
- **方案与验收**　在同一锁内读取系统项，已达目标则跳过系统写入。保存失败只还原实际变更，读取或补偿失败时提示并重新同步。用模拟插件覆盖配置与真实状态四种组合，再用隔离 Windows 用户验证 MSI、NSIS 升级，便携版仍不开放该操作。

<a id="r07-07"></a>

## 07-07 · P2 · 待验证 · 普通关闭历史窗口可能丢掉排在后面的编辑

- **触发与影响**　[统一历史方案第 8、19 行](../../usage-history-unified-implementation-plan.md)要求两处共用显示方式。让首次保存延迟，依次选择“已用额度”“剩余额度”，立即关闭历史窗口。若 WebView 在首个回执前销毁，第二次写入尚未发送，下次打开可能看到第一次选择。
- **证据**　[`src/App.tsx:126–129`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/App.tsx#L126-L129)、[`src/components/HistoryView.tsx:256–268`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/HistoryView.tsx#L256-L268) 调用 `queue.edit`。[`src/settingsQueue.ts:122–138`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/settingsQueue.ts#L122-L138) 的 `enqueue` 串行等待，[`src/hooks/useSettingsQueue.ts:53–60`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/hooks/useSettingsQueue.ts#L53-L60) 的 `pagehide` 仅调用 `flush`。[`src-tauri/src/lib.rs:389–395`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/lib.rs#L389-L395) 仅在全局退出保护期阻止历史窗口关闭。[`src-tauri/src/exit.rs:244–250`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/exit.rs#L244-L250) 的 `writers` 无法再枚举已销毁窗口。
- **方案与验收**　在 Windows 用受控延迟记录两次 IPC 和窗口销毁顺序。正常关窗先等待 `drain(false)`，失败保留窗口供选择。与全局退出共用等待过程。覆盖首写成功、失败、连按关闭及同时退出，校验重开后的值和提示。

<a id="r07-08"></a>

## 07-08 · P3 · 精简 · 普通保存重复构造完整的合并文档

[`src-tauri/src/config.rs:853–862`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L853-L862) 的 `load_settings_document` 序列化旧配置、合并扩展、比较是否需要迁移。[`src-tauri/src/config.rs:888–900`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L888-L900) 的 `save_settings_checked` 丢弃比较结果，再用新配置执行同样的合并。[`src-tauri/src/commands/settings.rs:1024–1066`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/settings.rs#L1024-L1066) 在设置锁内执行此路径。

将读取及合法性校验与构造合并文档分开，只有初始化才比较迁移前后差异。普通保存仍在替换前复查现有文件，复用一个扩展合并函数。验收覆盖无变化启动不写盘、未知字段保留、未来版本和损坏文件拒写、临时文件清理。用连续滑块保存计数序列化次数和锁等待时间，未测量前不预估收益。

## 验证边界

07-01 通过原设置组件与模拟 IPC 复现，详见[验证记录](verification.md#周激活保存重试)。07-02 在 Node 中以 esbuild 加载原队列，模拟 IPC。07-03 至 07-05 在仓库外临时 Rust 工程抽取 `config.rs` 第 1–25、38–713 行，复用 `agent-bridge` 类型，用替身隔离无关暂停文案逻辑，仅回放迁移结果。落盘、开机项、窗口销毁及原生退出协调按源码追踪，未执行 Windows 实机操作。系统关机、安装和恢复的交互等待不在 [`src-tauri/src/exit.rs:1–2`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/exit.rs#L1-L2) 的普通退出范围，更新安装前的保存另见 [09-01](09-release.md#r09-01)。
