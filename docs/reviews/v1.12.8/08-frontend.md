# 08 React 展示、交互、多语言与可访问性

基线为 `5c08d3a`。建议先补齐 Antigravity 投递确认和失败恢复，再修复订阅中断后浮窗没有读数的问题。这里审查界面和它依赖的数据契约。周期去重见[模块 01](01-weekly.md)，原生窗口与轮播调度见[模块 06](06-desktop.md)。

## 需求核对

| 依据 | 已实现行为与边界 |
| --- | --- |
| [v1.12.5](../../releases/v1.12.5.md) 与[指定会话需求](../../weekly-reset-target-session-message-requirements.md)第 9、30–39、59–63 行 | Antigravity 已按工作区筛选会话，展示标题、ID 尾号，支持多行消息及模型、思考档位。未知结果有二次确认并核对规则。该专项保留草案标记，但第 9 行指明 Antigravity 沿用它。Codex 的专用会话和可选的测试发送按钮不计缺口。 |
| [README](../../../README.md)第 79–89 行、[v1.12.6](../../releases/v1.12.6.md) | [`src/components/OverlayView.tsx:59–84`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/OverlayView.tsx#L59-L84) 的 `quotaReadings` 按当前来源及模式筛选。空读数与 0 分开判断。覆盖四种模式的模拟场景见 [`scripts/display-controls-qa/multi-provider.cjs:13–26`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/scripts/display-controls-qa/multi-provider.cjs#L13-L26)。 |
| [v1.12.7](../../releases/v1.12.7.md) 与[窗口布局](../../../DESIGN.md)第 17–19 行 | [`src/components/SettingsView.tsx:192–204`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SettingsView.tsx#L192-L204)、[`src/components/SettingsView.tsx:218–245`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SettingsView.tsx#L218-L245) 的侧栏和窄窗选择框共用 `navigate`。分区跳转聚焦标题，见第 666–679 行。[`src/styles/settings.css:245–277`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/styles/settings.css#L245-L277) 包含 720 和 480 像素以下的重排及强制色分支，[`src/styles/window.css:66–71`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/styles/window.css#L66-L71) 定义可见焦点。托盘状态在菜单外，键盘范围见 08-04。 |
| [布局检查](../../../scripts/layout-review/README.md)与语言资源 | 对 `src/i18n.ts` 加载的四语资源递归比较，每种语言均有 617 个字符串，键集合和双花括号插值参数一致。第 1403 行同步文档语言。[`scripts/layout-review/interactions.cjs:50–62`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/scripts/layout-review/interactions.cjs#L50-L62) 覆盖切换俄语与窄窗导航。未评估译文准确性。 |

<a id="r08-01"></a>

## 08-01 · P2 · 需求缺口 · Antigravity 目标确认缺少账号，最近投递缺少当时的目标

- **触发与影响**　按指定会话需求第 37、61 行，在工作区内选择会话时应能确认账号，投递后应能核对本次目标与最近重置检测。先向 A 投递，再在同一工作区改选 B，当前下拉框和上次结果可能指向不同会话。读者无法从结果行分辨那次投给谁，也无法区分何时发现换周、何时完成投递。
- **证据**　[`src/components/WeeklyActivation.tsx:140–158`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/WeeklyActivation.tsx#L140-L158) 与 [`src/components/WeeklyActivation.tsx:191–199`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/WeeklyActivation.tsx#L191-L199) 分别呈现当前选择和最近状态、时间、模型与档位。[`src/hooks/useWeeklyActivationEditor.ts:21–27`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/hooks/useWeeklyActivationEditor.ts#L21-L27) 的 `WeeklyState` 未提供账号或历史目标。[`src-tauri/src/weekly_activation.rs:81–99`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L81-L99) 的 `Attempt` 没有目标标签及检测时间，[`src-tauri/src/weekly_activation.rs:340–369`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L340-L369) 的 `view` 分别读取当前规则和最近记录。第 814 行已有账号核验，缺口在用户能看到的信息。
- **方案与验收**　目标确认区展示经核验的脱敏账号、来源、规范路径、标题和会话尾号。检测换周时保存检测时间及最少量脱敏目标标识，结果卡使用当次记录，旧数据明确标记未知。以同名会话、切账号、改选及重启验证新旧目标不混用，记录不含消息正文、凭据或完整 CLI 输出。

<a id="r08-02"></a>

## 08-02 · P2 · 需求缺口 · 明确未提交时缺少手动重试入口

- **触发与影响**　让模型目录暂时不可用，恢复后打开设置。指定会话需求第 59–61 行要求失败或不确定时可手动重试。当前 `modelUnavailable`、`unavailable` 可显示原因，用户只能等待后续自动处理。界面中的“重试保存”只重试配置写入。
- **证据**　[`src/components/WeeklyActivation.tsx:65–83`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/WeeklyActivation.tsx#L65-L83)、[`src/components/WeeklyActivation.tsx:181–209`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/WeeklyActivation.tsx#L181-L209) 仅对 `unknown` 且符合条件的回执开放投递重试。[`src-tauri/src/weekly_activation.rs:73–76`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L73-L76) 定义明确未提交的两类结果，第 554–561 行释放其认领，准备失败的 `report` 在第 593–597 行使用空 UUID。[`src-tauri/src/weekly_activation.rs:859–874`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L859-L874) 的 `can_claim` 只允许原请求处于 Submitted 或 Unknown 时带请求 ID 重试。仅放开按钮会被拒绝。
- **方案与验收**　后端按当次事件返回可执行动作。明确未提交的失败提供重新核验并重试，重新检查周期、账号、有效池、目标和规则版本，与自动处理共用认领锁。未知结果保留重复风险确认，失效目标提示重新选择并启用。模拟目录恢复、按钮连击、自动处理并发、改规则及跨周，确认同一事件最多一次有效提交，过期事件不会追发。

<a id="r08-03"></a>

## 08-03 · P2 · 缺陷 · 启动时订阅失败会跳过首份显示或监控快照

- **触发与影响**　[README](../../../README.md)第 45、79 行要求随当前来源显示读数。用 jsdom 挂载两个钩子，只让事件注册拒绝，快照命令保持可用。观察到两个事件均尝试注册，快照调用为零，结果为 `null` 和 `{}`。单独缺少显示状态时可能退回手动来源，缺少监控数据时浮窗无读数。
- **证据**　[`src/hooks/useDisplayState.ts:15–28`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/hooks/useDisplayState.ts#L15-L28) 与 [`src/hooks/useProviderMonitors.ts:42–60`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/hooks/useProviderMonitors.ts#L42-L60) 将首读放在注册成功分支，失败被静默吞掉。依赖只有 `enabled`。[`src/App.tsx:27–29`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/App.tsx#L27-L29)、[`src/App.tsx:138–157`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/App.tsx#L138-L157) 与 [`src/hooks/useWindowActivity.ts:13–18`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/hooks/useWindowActivity.ts#L13-L18) 表明主窗的显示状态订阅不会随可见性重建，监控订阅要等隐藏再显示才会重建。
- **方案与验收**　注册失败仍读取快照，按有限退避重订阅，成功后再补读一次。保留版本与来源代次校验，停用或卸载时取消重试、释放晚到的监听。分别注入订阅失败、首读失败、旧快照晚到以及恢复前隐藏，验证读数恢复、事件只消费一次、隐藏时停止轮询。

<a id="r08-04"></a>

## 08-04 · P3 · 缺陷 · 托盘菜单的 Home 和方向键会跳到菜单外的提示按钮

- **触发与影响**　[窗口布局](../../../DESIGN.md)第 18 行区分状态提示与菜单操作。在 `TrayMenuView` 注入带重试按钮的 `notices`，jsdom 实测按 End 聚焦退出，随后 Home 落到菜单外的重试按钮，打断菜单内的键盘导航。
- **证据**　[`src/App.tsx:79–91`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/App.tsx#L79-L91) 的提示含重试和放弃按钮。[`src/components/TrayMenuView.tsx:471–499`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/TrayMenuView.tsx#L471-L499) 的 `menuRef` 包含提示和菜单两部分，[`src/components/TrayMenuView.tsx:375–395`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/TrayMenuView.tsx#L375-L395) 的 `onKeyDown` 搜索其中所有可用按钮。[`scripts/layout-review/interactions.cjs:209–217`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/scripts/layout-review/interactions.cjs#L209-L217) 现有断言要求 Home 聚焦第一项，常规场景没有覆盖交互式提示。
- **方案与验收**　保留外层测量，键盘导航另用菜单节点，只查询可用菜单项。提示区保留 Tab 访问，焦点在该区时避免截获其方向键。扩充含保存失败提示、恢复菜单和语言展开的用例，验证首尾、循环、禁用项跳过及 Escape。

<a id="r08-05"></a>

## 08-05 · P3 · 缺陷 · Claude 登录过期会丢失另一项可用额度提示

- **触发与影响**　按 [README](../../../README.md) 第 87 行选择仅 5 小时，缓存中只有每周 62%。用 React 静态渲染 `OverlayView`，正常时标题含 `5 HOUR unavailable · WK 62%`，仅将登录状态设为 `expired` 后只剩过期警告与时间。用户无法从悬停提示读取最后的周额度。
- **证据**　[`src/components/OverlayView.tsx:74–85`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/OverlayView.tsx#L74-L85) 的 `availabilityHint` 已生成替代读数，第 129–142 行 `OverlayCapsule` 仅在未过期分支拼接此提示。
- **方案与验收**　先组装登录状态和最后读取时间，再追加缺失说明及缓存读数，明确其时效。交换两个固定单项模式，交叉测试正常、即将过期、过期与另一项为零、非零或未知，保留过期警告和 0%。

<a id="r08-06"></a>

## 08-06 · P2 · 待验证 · 跨屏时托盘可能持续沿用旧的显示缩放比例

- **触发与影响**　[托盘验收方案](../../tray-menu-first-open-plan.md)第 15 行要求核对不同 DPI。用 jsdom 模拟原生缩放从 1 先变为 1.5，WebView 的 `devicePixelRatio` 稍后才从 1 变为 1.5。随后改变内容高度并触发尺寸观察回调。模拟内容高 310 CSS px，外边距共 20 px，提交的逻辑高度仍为 220，预期为 330。该时序可造成多余滚动，反向切换可能出现留白。实际 WebView2 的事件顺序待验证。
- **证据**　[`src/components/TrayMenuView.tsx:235–281`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/TrayMenuView.tsx#L235-L281) 的 `updateScale` 只在挂载或原生缩放事件更新比值。`measureMenu` 在第 205–226 行复用缓存。第 278 行尺寸回调没有重算比值。浮窗已在 [`src/components/OverlayView.tsx:157–189`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/OverlayView.tsx#L157-L189) 使用分辨率媒体查询补偿延迟。
- **方案与验收**　两处共用缩放订阅，原生缩放和网页分辨率任一变化都触发重算，忽略迟到的旧查询。用模拟时序检查最终布局值，再在 Windows 双屏 100% 与 150% 间双向打开托盘、展开语言列表和改变文字缩放，核对尺寸、滚动与末项可达性。

<a id="r08-07"></a>

## 08-07 · P3 · 精简 · 统一悬浮提示的时间格式与界面语言

- **现状与影响**　当 Windows 使用英语区域、应用选择中文或俄语时，[`src/components/OverlayView.tsx:132–139`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/OverlayView.tsx#L132-L139) 的读取时间和到期时间都使用宿主默认区域。[`src/components/WeeklyActivation.tsx:195–198`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/WeeklyActivation.tsx#L195-L198) 却传入应用语言。同一应用可能同时出现两套日期顺序和时制。四语资源键一致性检查无法发现这种差异。这是显示一致性建议，需求没有指定时制。
- **方案与验收**　抽取基于当前语言的本地时间格式函数，接受秒级时间戳和仅时间、日期时间两种格式，保留系统时区及未知值占位。切换四种界面语言并模拟跨时区，核对同一读数的提示、到期时间与投递记录。将本次插值参数集合比较并入 [`src/i18n.test.ts:4–14`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/i18n.test.ts#L4-L14)，避免只校验键名。

## 验证边界与暂缓项

本模块使用代码走查、内存打包、React 静态渲染和 jsdom 模拟，未改生产代码。08-03 至 08-06 的输入与观测值列在对应条目，模拟替代了原生 IPC、布局或设备事件。QA 与布局脚本按源码核对覆盖范围。Windows 讲述人、强制色、中文输入法、混合 DPI、真实登录与投递仍需实机验收。未将这些验证空白单独计作已确认缺陷。
