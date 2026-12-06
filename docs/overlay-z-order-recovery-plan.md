# Windows 悬浮窗置顶恢复方案

**状态**　代码已实现。在 Windows 10 21H2 上，隔离探针已验证新开照片窗口后的真实遮挡恢复，以及退出照片全屏后切回 Discord 时的置顶状态。安装版的完整交互验收待补。

## 故障与复现

在 Windows 10 21H2 上，打开 Windows「照片」后切回最大化的 Discord，可以复现普通窗口盖住额度指挥家悬浮窗。悬浮窗仍有 `WS_EX_TOPMOST` 标记。临时隐藏 BongoCat 后，同一操作也盖住了独立创建的 Win32 置顶测试窗口。重新调用 `SetWindowPos` 可立即恢复显示。更早的悬浮窗可见性问题见[排查记录](overlay-visibility-diagnosis.md)。[Microsoft WinUI 窗口层级问题](https://github.com/microsoft/microsoft-ui-xaml/issues/9990)

## 实现与性能

1. 复用 Windows 上现有的 250 ms 显示循环，用单调时钟把置顶检查限制为每秒最多一次。检查放在额度读取和设置锁之外，只处理主悬浮窗。窗口已隐藏、最小化、被 DWM 隐藏，或正在拖动、操作菜单时，立即结束本轮检查。[显示循环](../src-tauri/src/display.rs) · [窗口交互状态](../src-tauri/src/dock.rs)
2. 只检查当前前台窗口。确认它在其他进程中、可见且没有置顶标记后，再检查其窗口矩形是否与悬浮窗相交。仅在相交时沿 Z 序向上查找该前台窗口，并限制遍历次数。顺序无法确认时，等待下一轮检查。
3. 确认普通前台窗口排在悬浮窗上方后，在窗口线程校验前台窗口与悬浮窗状态仍符合条件，再调用一次 `SetWindowPos(HWND_TOPMOST)`。使用 `SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE` 保留焦点、位置和尺寸。其他置顶窗口继续由 Windows 排序。[Microsoft Win32 API](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-setwindowpos)

## 验收

- 在本机打开「照片」后切回 Discord，确认额度卡片约 1 秒内恢复且键盘焦点仍在 Discord。记录恢复前后的实际 Z 序和一次原生置顶调用。
- 在 Discord 和其他普通窗口之间正常切换时，原生置顶调用次数为零。BongoCat 等置顶窗口位于上方时同样保持零次。前台窗口与悬浮窗不相交时，跳过 Z 序查找。
- 验证手动隐藏、最小化、鼠标穿透、贴边折叠、拖动、托盘菜单和全屏切换。确认退出全屏并切回普通窗口后，检查可以正常恢复。
- 实现完成后，通过本机复现验收和 Windows CI，再按[发布流程](../RELEASING.md)发补丁版。

## Windows 实测记录

2026-12-06，在 Windows 10 21H2（19044）上，用新窗口打开仓库图标，在照片应用中进入和退出全屏。探针检测到置顶标记仍在，但前台照片窗口挡住了探针。调用恢复逻辑后，探针重新排在照片窗口上方，键盘焦点仍由照片窗口持有。检测后的恢复和复核耗时约 2 毫秒。退出全屏再切回 Discord 后，探针仍在 Discord 上方。

此前从已打开的照片窗口切回最大化 Discord 四次，每次两个窗口都相交，探针始终在前，因此没有触发恢复。恢复成功的记录来自新打开的照片窗口。

在 GitHub 手动运行 CI，可从 x64 作业下载 `windows-z-order-probe`。解压后在 Windows PowerShell 运行以下命令，探针会记录 90 秒的窗口顺序、相交状态，以及发生遮挡时的恢复结果。探针使用独立的 WebView 和临时配置。 [实测所用构建](https://github.com/SeptYagu/quota-maestro/actions/runs/47687660165)

```powershell
.\quota-windows-z-order-probe.exe --ignored --exact overlay_topmost::tests::native_photos_discord_probe --nocapture
```
