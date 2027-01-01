# 06 Windows 窗口、贴边、置顶、轮播与托盘

基线为 `5c08d3a`。优先修复多屏接缝误收起和认证失败后仍参与轮播。两项都能用离线样本做验收。原生消息、焦点及 WebView2 故障路径另需 Windows 实机复核。

## 需求核对

| 依据 | 已实现行为与边界 |
| --- | --- |
| [README](../../../README.md) 第 45–47 行、[v1.12.6](../../releases/v1.12.6.md) | [`src-tauri/src/dock.rs:307–337`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dock.rs#L307-L337)、[`887–910`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dock.rs#L887-L910) 在开启自动隐藏时对可见浮窗立即判边，没有排除鼠标穿透。多屏有任务栏时见 06-01。 |
| [轮播发布说明](../../releases/v1.7.0.md) 第 19–22 行、当前 README | [`src-tauri/src/display.rs:184–216`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/display.rs#L184-L216)、[`285–328`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/display.rs#L285-L328)、[`365–403`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/display.rs#L365-L403) 区分隐藏、交互和新鲜度。以当前 README 为准，贴边收起继续轮播，旧说明中的收起暂停已被替代。认证和托盘菜单见 06-02、06-07。 |
| [置顶恢复方案](../../overlay-z-order-recovery-plan.md) | [`src-tauri/src/overlay_topmost.rs:19–114`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/overlay_topmost.rs#L19-L114) 对状态和窗口层级做检查，限制遍历，避开拖动和菜单操作。[`src-tauri/src/display.rs:460–485`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/display.rs#L460-L485) 复用现有调度。需验证原生拖动结束信号丢失时的恢复。 |
| [托盘首击方案](../../tray-menu-first-open-plan.md) | [`src-tauri/src/tray.rs:573–617`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/tray.rs#L573-L617)、[`709–750`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/tray.rs#L709-L750)、[`834–879`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/tray.rs#L834-L879) 以打开代次区分显示、失焦和隐藏回收，激活宽限结束后复查焦点。重载同一页面时的布局序号见 06-05。 |
| [可见性诊断](../../overlay-visibility-diagnosis.md) | [`src-tauri/src/lib.rs:224–244`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/lib.rs#L224-L244) 托盘初始化失败时撤销隐藏和穿透，主窗口安装恢复监听。核对了 [`src-tauri/src/presentation/availability.rs:35–95`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/presentation/availability.rs#L35-L95) 的连续缺失判定和 [`scripts/diagnose-overlay-visibility.py:357–375`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/scripts/diagnose-overlay-visibility.py#L357-L375) 的窗口诊断，未把旧文档中已修复的主窗口关闭问题列作现存缺陷。 |

<a id="r06-01"></a>

## 06-01 · P2 · 缺陷 · 任务栏使物理接缝被当成外边缘

**触发与证据**　上下两屏均为 1920×1080，缩放 100%，下屏从 y=1080 开始。取宽 300、高 70、x=700 的浮窗。离线抽取当前 Rust 判边函数实测，上屏工作区到底部 1080 时，浮窗底部为 1080 得到 `None`。上屏底部保留 40 像素任务栏，工作区止于 1040，同一浮窗底部为 1040 或 1080 都得到 `Some(Bottom)`。拖动到接缝或在这里开启自动隐藏均可能误收起，违背 README 第 46 行。

[`src-tauri/src/geometry.rs:86–97`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/geometry.rs#L86-L97) 的 `monitor_bounds` 取工作区。[`src-tauri/src/dock.rs:706–711`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dock.rs#L706-L711) 的 `available_work_areas` 把它传入判边逻辑。`is_external_boundary`、`detect_edge_multi_monitor`（478–551 行）只容许相邻边相差约 4 像素，同时允许窗口越过工作区。任务栏产生的 40 像素差使接缝保护失效。

**方案与验收**　同一显示器保留物理屏幕矩形、工作区和缩放。用物理矩形判断邻接，用工作区计算吸附距离和最终位置。让 `dock_on_enable` 与 `resolve_drag_outcome` 共用这套数据。覆盖上下、左右、负坐标、混合 DPI、任务栏换边和真实外边越界。上述两组接缝都应保持展开，真实外边仍可吸附。

<a id="r06-02"></a>

## 06-02 · P2 · 需求缺口 · DSH 认证失效后旧读数仍有轮播资格

**触发与证据**　选择 DSH 和另一个正常来源，先成功读取 DSH，然后让同一绑定的下一次请求返回 401 或 403。在连接重建或缓存过期前推进一次轮播。[v1.7.0](../../releases/v1.7.0.md) 第 20 行要求认证失效即排除来源，此时可能仍轮到旧额度。

[`src-tauri/src/dsh/mod.rs:382–402`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L382-L402)、[`742–745`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/mod.rs#L742-L745) 令连接失效并返回字符串。[`src-tauri/src/commands/usage.rs:274–284`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/usage.rs#L274-L284)、[`556–595`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/usage.rs#L556-L595) 的 `read_dsh_usage` 在错误时也清空 `reader.failure`，`process_usage_error` 保留缓存。[`src-tauri/src/commands/mod.rs:154–162`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/mod.rs#L154-L162)、[`208–210`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/mod.rs#L208-L210) 只看已发布数据和运行时撤销标志。[`src-tauri/src/display.rs:289–326`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/display.rs#L289-L326) 的 `inputs` 看不到认证错误，仍可选入近期成功样本。托盘已显示读取错误并不能撤销轮播资格。

**方案与验收**　将认证、连接失效、临时错误作为结构化结果传到候选筛选，按来源代次更新并唤醒轮播。保留历史，认证恢复后等新样本通过核验再入选。用手工绑定隔离自动重连，分别模拟 401、403、短时 502 及旧连接迟到结果。前两项应立即只剩一个候选并待机，临时错误允许保留新鲜值，旧结果不得污染新连接。

<a id="r06-03"></a>

## 06-03 · P2 · 缺陷 · 原生拖动监听安装失败后交互状态无法正常结束

**触发与证据**　让 [`src-tauri/src/lib.rs:231–233`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/lib.rs#L231-L233) 安装钩子失败，启动继续。随后拖动一次且窗口接受拖动请求。[`src-tauri/src/commands/mod.rs:507–517`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/mod.rs#L507-L517) 的 `start_dragging` 预置拖动态，仅在请求报错时取消。正常结束依赖 [`src-tauri/src/dock.rs:1596–1602`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dock.rs#L1596-L1602)、[`1634–1642`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dock.rs#L1634-L1642) 的窗口子类收到 `WM_EXITSIZEMOVE`，再由 [`src-tauri/src/lib.rs:247–262`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/lib.rs#L247-L262) 触发 `drag_ended`。监听缺失会跳过落点保存，[`dock.rs:243–246`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dock.rs#L243-L246)、[`1005–1012`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dock.rs#L1005-L1012) 持续视作操作中，导致轮播、回界及置顶恢复受阻。

**方案与验收**　记录窗口钩子安装结果，拖动前在主线程重试。仍不可用时取消预置状态、明确返回失败，或通过能确认原生拖动结束的备用路径收尾。按[技术规格](../../v1.1.0-technical-spec.md) 第 3.6 节保留真实结束事件。注入安装失败、请求失败、成功重装以及按住鼠标长时间静止，确认失败后无残留锁，成功拖动只在松手后保存一次。

<a id="r06-04"></a>

## 06-04 · P2 · 缺陷 · 拖动落位失败也会保存目标位置并切换贴边状态

**触发与证据**　在边缘释放浮窗，让设置尺寸失败，或让缩小成功后移动失败。[`src-tauri/src/dock.rs:786–806`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dock.rs#L786-L806) 的 `drag_ended` 记录错误后仍调用 `save_position`、`settle` 和 `emit_state`。真实窗口可能保持原尺寸或留在错误位置，前端与下次启动却按计划落点处理。与[技术规格](../../v1.1.0-technical-spec.md) 第 3.2 节对松手落点的约定不一致。

**方案与验收**　把调整尺寸和位置封装成同一个返回结果的操作，复用 `dock_on_enable` 的失败恢复处理。失败时尽力恢复原矩形，重新读取真实窗口并清理拖动态，只有成功落位才持久化目标。给两步分别注入错误，再覆盖回滚失败，断言没有虚假贴边事件、错误锚点或永久交互锁。

<a id="r06-05"></a>

## 06-05 · P2 · 缺陷 · 托盘页面恢复后布局序号回退

**触发与证据**　让已打开菜单多次测量，原生端已接受序号 10。此时渲染进程故障，[`src-tauri/src/webview_recovery.rs:116–153`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/webview_recovery.rs#L116-L153) 的 `reload` 重载原窗口。新页面从 [`src/components/TrayMenuView.tsx:181–182`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/TrayMenuView.tsx#L181-L182)、[`205–232`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/TrayMenuView.tsx#L205-L232)、[`250–266`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/TrayMenuView.tsx#L250-L266) 取得原打开代次，测量序号重新从 1 开始。[`src-tauri/src/tray.rs:646–654`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/tray.rs#L646-L654)、[`856–875`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/tray.rs#L856-L875) 只在新点击清零序号，同一代次的前 10 次测量都会被拒绝。错误处理仅清理测量键，菜单内容变高或变短时可能被裁切或留白，直至新点击或序号追上。

**方案与验收**　打开代次之外再标识页面实例，原生端在新实例握手时为其重置测量序号，并拒绝旧页面迟到请求。保持[托盘首击方案](../../tray-menu-first-open-plan.md) 的关闭保护。测试可见菜单重载后首次测量立即生效，旧页面高序号无效，已关闭菜单不被重载重新唤起。

<a id="r06-06"></a>

## 06-06 · P2 · 待验证 · 延迟收起可能覆盖关闭贴边后的窗口尺寸

**触发与证据**　[`src-tauri/src/dock.rs:382–398`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dock.rs#L382-L398)、[`863–885`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dock.rs#L863-L885) 的 `schedule_collapse` 先校验代次并设为收起，再等待设置锁。若此间 `auto_hide_changed(false)`（887–935 行）完成恢复全尺寸和解除贴边，旧任务仍可用先前的边调用 `apply_pill`（1119–1129 行）。随后发出的状态可能是自由浮窗，窗口却已变小。该交错需要调度屏障验证，持续时间还取决于后续前端尺寸同步。

**方案与验收**　按现有可见性锁顺序串行处理关闭和收起，等待完成后再核对代次、隐藏、拖动及自动隐藏设置。失败回滚也只作用于原代次。用屏障暂停收起任务，分别插入关闭贴边、隐藏、重新进入和开始拖动，恢复后核对实际矩形及最后状态符合[贴边状态机](../../v1.1.0-technical-spec.md) 第 3.1 节。

<a id="r06-07"></a>

## 06-07 · P2 · 需求缺口 · 打开托盘菜单期间轮播仍可切换

**触发与证据**　两个来源可用，设 3 秒轮播，指针离开浮窗后打开托盘菜单，等一个周期再点刷新。[`src/i18n.ts:486`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/i18n.ts#L486) 与 [v1.7.0](../../releases/v1.7.0.md) 第 21 行写明打开菜单暂停。[`src-tauri/src/display.rs:365–403`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/display.rs#L365-L403) 检查主窗与 `dock.is_interacting()`，[`src-tauri/src/lib.rs:264–273`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/lib.rs#L264-L273)、[`src-tauri/src/commands/mod.rs:581–583`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/mod.rs#L581-L583) 只接入浮窗菜单。[`src-tauri/src/tray.rs:909–915`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/tray.rs#L909-L915) 显示独立托盘窗口未登记暂停。[`src/components/TrayMenuView.tsx:482–485`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/TrayMenuView.tsx#L482-L485)、[`507`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/TrayMenuView.tsx#L507) 的来源提示会改变，[`commands/usage.rs:600–605`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/usage.rs#L600-L605) 刷新执行时的来源可能与打开时不同。

**方案与验收**　为可见托盘菜单按打开代次单独登记暂停，在隐藏、销毁和打开失败时清理并唤醒轮播。验证保持两个周期、点击刷新、快速重开、旧失焦回调和退出菜单后的完整间隔。若产品只要求浮窗右键菜单暂停，应同步收窄多语言说明。

<a id="r06-08"></a>

## 06-08 · P2 · 待验证 · 最小化后恢复入口可能按可见窗口处理

**触发与证据**　用 Windows 窗口工具将主窗最小化，确认系统同时返回可见和最小化，再试托盘左键或再次启动应用。[`src-tauri/src/display.rs:331–336`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/display.rs#L331-L336) 的 `native_visibility` 识别最小化，[`src-tauri/src/dock.rs:938–965`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dock.rs#L938-L965) 的切换和显示只查可见性。前者可能写入手动隐藏，后者可能提前返回。[`src-tauri/src/lib.rs:97–106`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/lib.rs#L97-L106) 随后只请求聚焦。该状态在 [`src-tauri/src/native_lifecycle.rs:49–50`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/native_lifecycle.rs#L49-L50) 涉及的设置窗可见，主浮窗的触发条件仍需实机确认。

**方案与验收**　统一恢复入口的可见性判定，最小化时先还原，参照 [`src-tauri/src/tray.rs:958`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/tray.rs#L958)、[`1014–1016`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/tray.rs#L1014-L1016) 的辅助窗口处理。借助[可见性诊断](../../overlay-visibility-diagnosis.md) 分别验证自由窗、贴边窗、真正手动隐藏、最小化和状态查询失败。一次恢复应能看到浮窗，最小化不应被写成手动隐藏。

<a id="r06-09"></a>

## 06-09 · P3 · 精简 · 手动切换来源一次可能重绘两次托盘

**证据与影响**　[`src-tauri/src/commands/settings.rs:1130–1155`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/settings.rs#L1130-L1155) 调用 `settings_committed` 后还会重绘。[`src-tauri/src/display.rs:414–449`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/display.rs#L414-L449) 在来源变化时已经重绘过。[`src-tauri/src/tray.rs:49–62`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/tray.rs#L49-L62)、[`265–283`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/tray.rs#L265-L283)、[`1194–1234`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/tray.rs#L1194-L1234) 涉及状态读取、图标生成和主线程更新。这里能论证重复调用，尚无整机性能收益数据。

**方案与验收**　设置提交只在读数投影和保护状态均更新后统一重绘，独立轮播切换保留即时刷新和当前来源检查。用计数型 `TrayPresentationSink` 验证无并发读数时手动切换只发布一次最终图标，自动切换、语言变化和保护状态变化仍正确。

## 验证边界与暂缓项

- Linux 下用临时 Rust 测试运行 06-01 的矩形样例及 `webview_recovery/policy.rs` 原有 7 个测试，均得到预期结果。另模拟两次重载失败、提示后无新页面回执，180 秒后再报渲染退出仍返回 `Ignore`。[`src-tauri/src/webview_recovery.rs:89–112`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/webview_recovery.rs#L89-L112) 与 [`webview_recovery/policy.rs:78–137`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/webview_recovery/policy.rs#L78-L137) 体现单次询问策略，暂保留避免反复打扰的行为。可另评估用户拒绝重启后的主动重试入口。
- [近期界面性能记录](../v1.12.6-ui-performance.md) 已评估延迟加载，暂不重复建议全局拆包。06-09 先用调用次数衡量，实际 CPU 和常驻内存需单独实测。
- 未运行 Windows 安装版、Explorer 溢出区、真实多屏、DPI 切换、WebView2 故障注入和桌面诊断脚本。以上回归步骤为待执行验收方案。设置持久化流程、退出和界面组件另见对应模块。
