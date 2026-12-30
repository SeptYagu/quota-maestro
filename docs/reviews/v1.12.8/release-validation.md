# v1.12.9 发布验收记录

2026-12-30 · [九模块审查](README.md) · [修复方案](fix-plan.md) · [逐项结果](fix-results.md) · [升级说明](../../releases/v1.12.9.md)

原版 [v1.12.8](https://github.com/SeptYagu/quota-maestro/tree/5c08d3ab6666bf635da71f41a2ec06a67e2b717a) 与新版 [v1.12.9](https://github.com/SeptYagu/quota-maestro/tree/075161c021a1faee44c7d8062031ac421c7647f0) 均按标签指向的提交核对。本记录补充发版后的证据，不改变已签名的软件包。

## 三项反馈

### 低额度自动保护活动会话

同一个已连接的 DSH 账户下有两个活动会话，旧配置仅选中“整理文档”。新版保留总开关，移除逐个勾选的步骤。触及阈值时会重新核实活动目标，适用范围包括后来启动的“运行测试”。若只希望监控，请关闭 DSH 的低额度暂停。

| v1.12.8 | v1.12.9 |
| --- | --- |
| ![旧版 DSH 有两个会话勾选框，仅勾选了整理文档](settings-comparison/dsh-1128.png) | ![新版 DSH 保留订阅账户，直接显示来源保护开关](settings-comparison/dsh-1129.png) |

界面回放核对了设置行为。[模拟宿主回归](../../../src-tauri/src/dsh/transport_tests.rs)和[伴随桥回归](../../../integrations/dsh-bridge/test/bridge.test.js)另行核对请求目标、失效和重试。旧兼容连接只有原生端的检查。伴随桥 0.1.7 再做宿主侧复核。宿主缺少原子暂停能力，最后一次检查和实际发送之间仍可能发生状态变化。接收请求不保证任务已停止，暂停去重限当前浮窗进程。

### 套餐信号和单周额度

![单周额度的本机 Codex 设置页仅显示每周阈值，状态为保护已就绪](settings-comparison/codex-weekly-only.png)

- 本机 Codex 与 DSH 使用当前额度窗口、套餐类型、名称和显示名。DSH 用量没有套餐字段时，还核对读取前后的同一活动账户。单周有效且 5 小时窗口缺席，或 Pro 套餐出现空占位时，保护正常就绪。真实的 0% 仍为有效读数。
- 通过[本机输入](../../../src-tauri/src/codex/client.rs)、[订阅输入](../../../src-tauri/src/dsh/parser.rs)和[保护状态](../../../src-tauri/src/pause_control/status.rs)测试区分空占位、损坏数据、过期、低周额度和消息失败。已存在的 5 小时暂停不能仅凭周额度恢复。
- 该截图使用模拟的单周数据。即使原偏好是“仅 5 小时”，本次界面仍呈现周额度，未改写偏好。真实付费账号返回字段仍需实测。

### 设置页精简

| v1.12.8 | v1.12.9 |
| --- | --- |
| ![旧版的本机 Codex 设置页，常驻提示较多，两个阈值竖排](settings-comparison/codex-1128.png) | ![新版的本机 Codex 设置页，常用开关、并排阈值和保护状态在一屏内](settings-comparison/codex-1129.png) |

在两份源码中使用同一套输入，运行[界面回放](../../../scripts/layout-review/README.md)。固定简体中文、浅色、设备像素比 1、刷新周期 60 秒，启用 Codex 与 DSH 保护。DSH 使用合成实例和账户，含两个运行中的 Codex 会话。依次打开各页，保持折叠项默认状态，等待字体和布局稳定后，从页面顶部记录 `.settings-content.scrollHeight`。单位为 CSS 像素，变化比例以旧版为分母。所有截图均为浏览器运行应用前端所得。

| 来源 | 960 × 700 旧版 → 新版 | 减少 | 360 × 780 旧版 → 新版 | 减少 |
| --- | ---: | ---: | ---: | ---: |
| 本机 Codex | 1,495 → 1,186 | 20.7% | 1,671 → 1,320 | 21.0% |
| DSH | 1,679 → 1,307 | 22.2% | 1,909 → 1,441 | 24.5% |
| Claude | 1,508 → 1,220 | 19.1% | 1,783 → 1,348 | 24.4% |
| Antigravity | 1,691 → 1,423 | 15.8% | 1,950 → 1,577 | 19.1% |

两种尺寸的八个设置页均无横向溢出。对照实验没有保存设置或连接真实服务。页面高度受字体和窗口尺寸影响，以上结果限此次固定输入。

## 自动化检查与差异

- [Windows CI](https://github.com/SeptYagu/quota-maestro/actions/runs/52684431931) 在创建标签前通过。[x64](https://github.com/SeptYagu/quota-maestro/actions/runs/52684431931/job/163046058291) 和 [ARM64](https://github.com/SeptYagu/quota-maestro/actions/runs/52684431931/job/163046058682) 每种架构的常规测试均为前端 394 项、DSH 伴随桥 29 项、Rust 工作区 773 项通过。Rust 常规命令有 18 项标记为忽略，包含需要真实设备或账号的测试和专项入口。
- 两种架构另行运行了 Windows 原生设置与浮窗恢复、最小化退出和恢复重启、5 小时通知回放。便携更新保留、Claude 续期进程树、单实例启动、打包脚本、发布草稿和离线更新发现检查均通过。历史计时步骤按文件变动条件跳过。没有将专项检查重复计入常规测试。
- Chromium 156 的[全量界面回放](../../../scripts/layout-review/README.md)生成 67 份截图，完成 24 项交互、968 种布局、88 次 axe-core 扫描，未报告错误。90 天图表的独立模拟指针测试在 90 帧中没有重建路径。自动扫描无法涵盖全部辅助功能。
- [显示控件回放](../../../scripts/display-controls-qa/README.md)共运行 3,950 个场景。448 个多来源、672 个轮播、1,152 个贴边刻度、192 个设置导航和 6 个托盘视口场景通过。基础脚本的 1,480 个场景没有报告裁切或交互错误。它另对照了 Windows 的尺寸基准，其中 45 组不同，导致脚本退出非零。同机复跑 v1.12.8 得到完全相同的差异，保留仓内基准，待 Windows Edge 原生复测。

## 发布包与升级兼容性

[Release overlay](https://github.com/SeptYagu/quota-maestro/actions/runs/52685235501) 完成两种架构的原生构建、清单合并、更新验签和草稿上传。独立复核通过后，[v1.12.9](https://github.com/SeptYagu/quota-maestro/releases/tag/v1.12.9) 于 2026-12-30 05:35:49 UTC 公开发布为最新稳定版。标签指向通过 CI 的 `075161c021a1faee44c7d8062031ac421c7647f0`。

| 检查对象 | 结果 |
| --- | --- |
| 公开页面与附件 | 公开页面和附件列表均可访问。下载到本地的 15 个文件逐一匹配 GitHub 的文件长度与 SHA-256。含六个软件包、六份更新签名、DSH 伴随桥、[六平台清单](https://github.com/SeptYagu/quota-maestro/releases/download/v1.12.9/latest.json)与[校验文件](https://github.com/SeptYagu/quota-maestro/releases/download/v1.12.9/SHA256SUMS.txt)。 |
| 更新签名 | 分别用 v1.12.8 和 v1.12.9 的发布验证器及配置公钥校验新版六个包。平台、下载地址、版本、清单签名和对应的 `.sig` 文件均匹配。该项验证应用更新签名。 |
| 安装类型与架构 | 解包检查 x64 和 ARM64 的主程序、更新助手和两个桥接程序，PE 架构正确。同架构 MSI 与 NSIS 的主程序和便携版逐字节比较，差异仅在 Tauri 安装类型标识。两个安装包内的更新助手一致。便携助手另行构建。 |
| MSI 升级 | 两种架构的产品版本均为 1.12.9。对照 1.12.8 实际 MSI，升级标识均为 `11409595-8169-536D-B99D-59B7831A5755`，升级检测条目存在。 |
| 便携版兼容性 | 两个 ZIP 都有七个预期条目。新旧名称的主程序内容一致，两个说明文件匹配对应标签。分别用 1.12.8 和 1.12.9 的暂存代码读取两代、两种架构的 ZIP，四个输出程序均与原包对应。模拟桥接文件已存在时，1.12.9 中止暂存并保留旧文件。未运行下载的 Windows 程序。 |
| DSH 伴随桥 | `0.1.7` 压缩包的六个文件与标签源码对应，包含插件入口、周激活、权限处理、补丁、元数据和使用说明。公开下载的压缩包与草稿字节一致。 |
| 公开更新发现 | 独立使用未登录的公开接口，1.12.8 和 1.12.9 两版发布验证器都在稳定和包含预览的通道选出 1.12.9。稳定入口的清单与标签下载地址一致。[发布后的 Windows 更新发现检查](https://github.com/SeptYagu/quota-maestro/actions/runs/52687950294)和独立执行的 `Test-UpdateDiscovery.ps1` 均通过，两个通道都选中 1.12.9，六个公开下载包全部验签通过。 |

### 七个发布文件的 SHA-256

| 文件 | SHA-256 |
| --- | --- |
| [QuotaMaestro-v1.12.9-Windows-arm64.zip](https://github.com/SeptYagu/quota-maestro/releases/download/v1.12.9/QuotaMaestro-v1.12.9-Windows-arm64.zip) | `d1ec88a20bfcebfd44451cfa8d4020bd03d5eb6437b8242ab09875e6a17725f2` |
| [QuotaMaestro-v1.12.9-Windows-x64.zip](https://github.com/SeptYagu/quota-maestro/releases/download/v1.12.9/QuotaMaestro-v1.12.9-Windows-x64.zip) | `21bbbccb053295299e6c2fdbea33cfcea0fab672e25d2159fbf5f2e966996dd6` |
| [QuotaMaestro_1.12.9_arm64-setup.exe](https://github.com/SeptYagu/quota-maestro/releases/download/v1.12.9/QuotaMaestro_1.12.9_arm64-setup.exe) | `59839d87ed4b89c901860e542cf2bf322dd470cd017bf810b35b529b27f0d278` |
| [QuotaMaestro_1.12.9_arm64_en-US.msi](https://github.com/SeptYagu/quota-maestro/releases/download/v1.12.9/QuotaMaestro_1.12.9_arm64_en-US.msi) | `54fdb892338e8493ecdaa299af16691a9256a8633aa34082e5e31a312da0b93b` |
| [QuotaMaestro_1.12.9_x64-setup.exe](https://github.com/SeptYagu/quota-maestro/releases/download/v1.12.9/QuotaMaestro_1.12.9_x64-setup.exe) | `db5ab6a26b5f9885fc61f03471f34b80d629d2968f7fefcf08f44988b3860149` |
| [QuotaMaestro_1.12.9_x64_en-US.msi](https://github.com/SeptYagu/quota-maestro/releases/download/v1.12.9/QuotaMaestro_1.12.9_x64_en-US.msi) | `30332ccc73407c1769a9500180fea082a9d4792ceef8af8d1453ff25d56b71e1` |
| [dsh-codex-usage-overlay-bridge-0.1.7.tgz](https://github.com/SeptYagu/quota-maestro/releases/download/v1.12.9/dsh-codex-usage-overlay-bridge-0.1.7.tgz) | `9bd3945da73cf5b61395a952ca3c0e1533927a038358cfa15be06472e1772dfb` |

## 待实机核验

- Windows 10/11 上的六种包仍需逐一完成安装或首次启动、旧版升级、用户数据保留、回滚恢复及卸载。以上静态检查仅确认包内容与兼容条件。
- 多屏混合缩放、任务栏、交互式 WebView、真实音频输出和 Edge 基准尺寸需在目标设备复核。
- 真实 GPT Pro 账号、DSH 与其他宿主的会话变化、登录续期、自然换周、投递和实际费用仍待验证。本次没有对真实账户发消息或产生测试消费。
- 原任务自动继续与自动保温暂缓，具体依赖和验收条件见[逐项记录](fix-results.md)中的 02-06 与 04-09。
