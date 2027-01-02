# QuotaMaestro 窗口布局

## 1. 使用场景与选型

使用者在 Windows 上写代码时，通常只看悬浮窗里的剩余额度与重置时间。需要处理异常时，先从托盘进入设置，确认当前显示的来源，再调整该来源的监控、保护或通知。历史窗口用来区分短时的消耗高峰与一周的总量变化。鼠标和键盘是主要输入方式。

沿用来源图标、读数语义、保护提示、历史图表和已有设置队列。原版在 360 CSS px 的模拟窗口内，设置内容可视宽度只有 214 px，内容宽度为 380 px。右侧开关落在可视区外。原生设置窗口下限是 760 × 500，窄窗测试用于检验放大与重排，不改变原生窗口限制。

**唯一主体系为 Fluent 2**。其相邻元素分组、按可用宽度重排和 Web 字阶适合 Windows 的密集设置项，也能直接映射到项目现有的 HTML 控件。2026-12-28 核对了 [Layout 的间距与响应布局](https://fluent2.microsoft.design/layout) 和 [Typography 的 Web 字阶](https://fluent2.microsoft.design/typography)。对照了 [Apple](https://developer.apple.com/design/human-interface-guidelines/layout)、[Material](https://m3.material.io/foundations/layout/canonical-examples/overview)、[Carbon](https://www.carbondesignsystem.com/building-blocks/foundations/spacing/overview)、[Atlassian](https://atlassian.design/foundations/spacing) 和 [Ant Design](https://ant.design/docs/spec/layout/) 的适用范围。各窗口断点、配色、列宽、图表比例均为本项目决定。没有引入第二套栅格或将 pt、dp 换算为 CSS px。

## 2. 页面骨架与阅读顺序

实际入口在 `src/main.tsx` 与 `src/App.tsx`。Tauri 标签及相应哈希路由不变。以下尺寸均为 CSS px，不含原生标题栏。

| 入口 | 先读什么、如何操作 | 对齐与留白 | 内容变窄时 |
|---|---|---|---|
| 主窗 `main` | 来源、5H / WK 数值、重置时间与速率，再看余额。图标切换来源，空白处拖动，右键打开菜单 | `OverlayView.tsx` 沿用并排及堆叠尺寸。2 px 读数条绝对定位在已有 5 px 间隔内，不参与测量和鼠标命中。缺失显示断线与 `--%`，耗尽显示空轨与 `0%`。DSH 有多个账户时逐个轮播，来源图标下标出 A1、A2 等编号，卡片高度不变 | 四边缩起保留 46 × 100 或 100 × 46 的宿主、72 px 轨道和可选十等分网格，账户编号排在来源图标旁。由原生缩放与 DPI 补偿定位 |
| `#tray-menu` | 只列操作。保护需要处理时，菜单上方显示一行状态。更新、恢复与错误提示保持可见。语言和开机自启只在设置中 | `TrayMenuView.tsx` 一起测量提示与菜单，只将操作纳入 ARIA 菜单。保留内外各 10 px 补白、最长净文字宽度向上取整加 40 后限于 280–500 的约定 | 工作区高度不足时滚动整个托盘视口，End 可到退出项，Escape 隐藏菜单 |
| `#settings` | 四个通用页面和各来源共用一个内容区。来源标题同时显示保护标记和显示操作。开关靠右，说明与标签同组，危险操作单独分隔 | `SettingsView.tsx` 标题、分区和设置组共左边。主操作实色，普通操作描边，跳转用文字，状态不单靠颜色。内容容器最多 960 px，页脚保留反馈与项目版本 | 宽度小于 720 时改用同一状态驱动的原生分组选择框，仍调用 `navigate` 保存编辑。小于 480 时长选项移到标签下一行。来源分区跳转聚焦标题，滚动内边距跟随实际标题高度 |
| `#history` | 先选时间和来源，再读最近样本、走势、每日消耗和额度窗口。最近样本保留时间、缺值和原有百分比精度 | `HistoryView.tsx` 页头与图表、明细区对齐，内容最多 1440 px。图表间隔 16 px，绘图区上下限对齐。图例、读数与表格共用序列含义 | 小于 720 或有 5 个以上来源时改用原生选择框，保留当前序列。小于 1024 或展开每日数表时单列，其余为 7∶6 双列。明细独立滚动，固定表头与首列，横向提示只在溢出时出现 |

- 900 及以上且高度大于 560 时，侧栏宽 224。否则侧栏宽 200。低于 720 时移至顶部。短窗收紧侧栏的入口间隔，高度不超过 440 时取消来源栏吸顶，避免遮住输入位置。
- 1024 的选择依据是扣掉两个 24 px 页边距和 16 px 间隔后，每日图仍能分得约 443 px。较长译文、说明、图例、筛选项允许换行。滚动长表时保留日期或窗口类型，表格控件接受方向键。
- **设置与托盘的文字**。标签能说清的不加说明，只写不看就可能做错的事。一切正常时不显示状态。出问题时，在最近的位置用一句话写明原因和能做的事，同一问题只说一次。折叠区只放不常用的控件，不放说明、诊断数据或内部机制。
- 记录关闭、数据为空、读取中、部分读取与重试沿用各自状态。历史可视化只表达已返回的样本，刷新、分段、来源身份与保留策略由现有数据层决定。
- [Auto 可见性规则](src-tauri/src/presentation/availability.rs) 仅由原生层维护。首次有效读数按实有额度窗口显示。此前已显示的某项缺失而另一项可用时，前两次新鲜观测保留位置，第三次隐藏。重复时间、过期样本及双缺失不累计。恢复立即显示，0% 仍是有效值。失败刷新沿用上次已发布的读数。
- [DSH 连接与暂停边界](docs/dsh-subscription.md) 贯穿悬浮窗、托盘和设置。无法连接时显示 DSH 未知值和配置提示。已接收的协作请求只提示确认任务是否停止，不写成已停止。DSH 不出现本机恢复控件。

## 3. 项目 tokens 与可追踪映射

窗口语义值统一定义在 [window.css](src/styles/window.css) 的 `.window-ui` 中，设置与历史分别在 [settings.css](src/styles/settings.css) 和 [history.css](src/styles/history.css) 消费。[index.css](src/index.css) 导入这三份样式，保留悬浮窗独立的尺寸与透明度变量。主题继续读取 WebView 的 `prefers-color-scheme`。

| 语义 | 真实标识符 | 解析与依据 | 使用位置 |
|---|---|---|---|
| 小间隙 | `--space-xxs`、`--space-xs`、`--space-sm` | Fluent size20 / 40 / 80 → 2 / 4 / 8 px | 短窗标签间隔、说明到标签、分区标题到内容 |
| 常规间隔 | `--space-md`、`--space-lg`、`--space-xl`、`--space-xxl` | Fluent size120 / 160 / 200 / 240 → 12 / 16 / 20 / 24 px | 行内图标、图表列间隔、卡片内边距、跨组留白 |
| 页面节奏 | `--gutter` / `--panel-inset` / `--group-gap` | 项目映射。常规 24 / 20 / 24 px，紧凑 16 / 16 / 20 px，宽度小于 480 为 12 / 12 / 16 px | `.settings-page`、`.settings-surface`、`.viz-card` |
| 字阶 | `--title`、`--heading`、`--body`、`--caption` | Fluent Web Title 3、Subtitle 2、Body 1、Caption 1。字号/行高依次 24/32、16/22、14/20、12/16 px，字重 600、600、400、400 | Segoe UI Variable Text 优先，回退系统无衬线。项目长说明行高 1.5，紧凑来源标题 20/28 px |
| 操作与焦点 | `--control-height`、`--accent`、`--on-accent` | 项目决定。标准窗口按钮与选择框最小高度 32 px，粗指针 44 px。浅色 #006b7c / #fff，深色 #6ed6e3 / #082a34 | 按钮、下拉、焦点轮廓及选中状态。开关整行可点，强制颜色模式回退原生复选框 |
| 背景与表面 | `--canvas`、`--surface`、`--line` | 项目浅色 #f4f6f9 / #fff / #dce2e9，深色 #131b26 / #1c2735 / #364456 | 内容区、表面与行分隔线。托盘外层沿用白色和 slate-900 的原生填充约定 |
| 前景 | `--ink`、`--secondary` | 项目浅色 #182533 / #536578，深色 #f2f6fc / #bbc9da | 标题与正文、辅助信息、`--viz-muted` 刻度 |
| 读数 | `--viz-series-1`、`--viz-series-2`、`--viz-series-3` | 保留历史 5 小时 / 周 / Argon 周的顺序。浅色 #146ac5 / #c45017 / #09865f，深色 #73b9ff / #ff9968 / #54d8a7 | `src/history.ts` 的 `KIND_COLOR` 映射图例、曲线、柱形与窗口记录。悬浮窗另沿用 `--overlay-healthy`、`--overlay-warning`、`--overlay-low` 表达剩余额度等级 |

## 4. 组件复用与依赖决策

沿用现有/原生控件。项目锁定 React 与 React DOM 18.3.1、Tauri API 2.12.0、i18next 26.4.2、Tailwind 3.4.19 和 Vite 6.4.3。未改包清单及锁文件。测试工具使用项目外的 Playwright 和可选的 axe-core。

| 实际交互 | 沿用与调整 | 依赖判断与验证 |
|---|---|---|
| 页面选择、设置提交、失败重试 | 原生 select、checkbox、range、details 与 `SettingsView` 及 `useSettingsQueue`。两种导航共用页面状态，失败原因和重试保留在原位置 | 无新增。不存在跨页命令搜索、验证码或通知队列需求。验证了键盘、触控模拟、取消危险操作与读失败重试 |
| 时间与来源筛选、表格、读数提示 | 原有 `TimelineChart`、`DailyBars`、`Legend`、`WindowTable`、`useChartWidth` 和原生 table。新增 `HistoryTable` 只处理滚动区与可访问提示 | 四档时间范围与单条件过滤已足够。表格保留语义结构，浮层固定在自身绘图区内。验证 90 天、三序列、箭头键、Escape 与数据表切换 |
| 来源、额度和窗口操作 | 复用 `ProviderLogo`、现有 SVG、`usageTone`、系统窗口拖动和原生轮播事件。新增 `WindowIcon` 提供小型线框图标 | 额度不做数字过渡。原生来源切换无需滑动轮播、列表排序或拖入文件。验证左键拖动、来源切换和右键菜单的桥接命令 |

截至 2026-12-28，核对过的十类候选均未引入。涉及表格和提示的两个候选为 [TanStack Table](https://github.com/TanStack/table) 与 [Floating UI](https://github.com/floating-ui/floating-ui)。当前没有多列排序、分页或跨容器浮层定位的需求。各候选公开仓库和 npm 包的 MIT 声明、版本、默认分支活动仅作为调研快照，不构成后续引入许可或安全审计。

同一机器上执行 `npm run build`，Vite 报告的主 JS 从 531.48 增至 537.53 kB，gzip 从 162.37 增至 164.80 kB。CSS 从 28.82 增至 43.47 kB，gzip 从 6.48 增至 9.55 kB。基线与候选均触发 500 kB 单包提示。保留项目现有打包策略及提示阈值。

## 5. 实际渲染验收

基线为 `main` 的 `e210a027d96af1e3df707bd99c35c7a77b0c8549`。复测命令与夹具见 [scripts/layout-review](scripts/layout-review/README.md)。2026-12-28 在 Linux Chromium 156.0.8078.79、100% 浏览器缩放、固定时间 18:00（上海）运行。下表默认简体中文、浅色、DPR 1。测试入口为实际 App 与项目样式，数据、通知、桥接和窗口事件为合成输入。截图路径相对 `output/layout-review/`，不纳入 Git。

| 路由、状态 | 视口与截图 | 观察 |
|---|---|---|
| 设置通用 | 960 × 700，`settings-general.png` | 侧栏 224，标题与表面左边 x=249，标题下边到表面 8 px，组间 24 px |
| 设置窄窗 | 360 × 780，`settings-narrow-general.png`、`settings-narrow-codex.png` | 主区从 214 增到 360 px。主区横溢从 166 降到 0 px，组左边 x=12，组间 16 px。来源标题高 129 px，焦点落在其下 |
| 来源最小窗口 | 760 × 500，俄语深色，`settings-min-ru-codex.png` | 标题与设置组左边 x=217。压缩侧栏留白后能看到八个入口，长标签可换行 |
| 设置重排边界 | `general-zh-CN-light-{479,480,719,720,899,900}.png` | 479/480 边距 12/16 px。719/720 主区可用宽度 719/519 px。899/900 组间距 20/24 px |
| 历史双列 | 1040 × 760，`history.png` 和 1440 × 900 深色 `history-wide-dark.png` | 两图基线同为 y=572，表格与首图左边 x=24。1023/1024 见 `history-view-zh-CN-light-{1023,1024}.png`，第二条基线从 y=1000 移到 572 |
| 历史单列 | 360 × 780，`history-narrow.png`。320 × 690，`history-90-days.png`、`history-window-filter.png` | 窄窗主区横溢 0。宽度切换到 360 的布局测试中，表内横向滚动范围 225 px，方向键滚动不影响主区。320 下核对日期分组、数表、筛选和末日提示 |
| 主窗与托盘 | `overlay.png`、`overlay-stacks.png`、`overlay-missing-zero.png`、`edge-left.png`、`tray.png`、`tray-dark-update.png` | 展开默认比例 175%，基线与候选测量均为 663.93 × 119 px。贴边图按应用比例 100%、模拟 DPR 2 截图。短托盘可滚动至末项 |
| 读数变化 | `auto-miss-two.png`、`auto-miss-three.png`、`auto-restored-zero.png` | 合成 IPC 回放中，第二次仍有两项，第三次只剩周额度，同秒恢复为 0% 时重新显示两项。两次读取失败事件均保留上次读数 |
| DSH 隔离与协作请求 | `dsh-unavailable-overlay.png`、`dsh-unavailable-settings.png`、`dsh-pause-requested.png`、`dsh-pause-tray.png` | 同时收到本机 Codex 新数据时，未连接的 DSH 仍显示未知。暂停请求已接收但未确认停止时，设置与托盘文案一致 |
| 设置异常 | 390 × 650，`settings-read-error.png`、`settings-write-error.png` | 初始读取重试没有写入。保存失败回到已确认值，重试只提交原字段，放弃不触发写入 |
| 强制颜色 | `settings-contrast.png`、`history-contrast-dark.png`、`edge-contrast-left.png`、`edge-contrast-right.png`、`edge-contrast-missing-zero.png` | 发现浏览器将贴边轨道和填充都改为同一底色。局部改用系统前景色与画布色后，浅底和深底均可辨认填充、分格、斜纹和耗尽端点 |

四种语言与明暗主题的 968 个窗口状态中，根节点及主区横向溢出均为 0。设置检查实际展开高级分区。使用元素中心命中检查滚动后的可操作性，另用真实浏览器点击、按键与触控模拟验证关键任务。88 个页面状态经 axe-core 扫描，修正了菜单与状态混排、表格区域重名及深色小字对比度。透明悬浮窗的最终桌面背景、极高透明度和读屏体验仍需真机核对。

Windows Edge 尺寸基准未改。Linux Chromium 与仓库 Edge 参考有 45 组尺寸差异。原版与候选在同环境的全部 48 组最大尺寸完全相同。Windows WebView2 原生窗口、跨屏 DPI、置顶、贴边唤醒、鼠标穿透、托盘工作区压缩、系统主题与高对比度、键盘和讲述人、安装版及便携版的旧配置升级与保留仍需 Windows 验收。原生 CI 与发布要求遵循 [AGENTS.md](AGENTS.md)。
