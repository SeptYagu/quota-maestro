# 09 更新器、便携回滚、构建与发布

基线为 `5c08d3a`。优先解决手动安装时可能丢失设置的问题。以下按源码和锁定依赖推演，触发步骤是回归用例设计。未访问远端、安装程序、实际升级或发布。本次离线检查的结果见[验证记录](verification.md)。

## 需求核对

| 依据 | 已实现行为与边界 |
| --- | --- |
| [数据目录决议](../../data-root-decision.md) 第 7 行、[迁移验收](../../migration-acceptance.md) 第 3 行 | [`src-tauri/tauri.conf.json:6`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/tauri.conf.json#L6)、[`69`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/tauri.conf.json#L69)、[`79–80`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/tauri.conf.json#L79-L80) 保留既有应用标识、MSI UpgradeCode，并要求签名版本。沿用既有数据目录符合 Option A。历史 M / M′ 迁移计划已撤销。 |
| [README](../../../README.md) 第 22–35 行、[v1.12.5](../../releases/v1.12.5.md) 第 6、10 行 | [`src-tauri/src/config.rs:1461–1473`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/config.rs#L1461-L1473) 按编译架构选包。[`src-tauri/src/commands/updater/state.rs:98–117`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/updater/state.rs#L98-L117) 切换渠道会作废缓存与旧候选。[`src-tauri/src/commands/updater.rs:379–405`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/updater.rs#L379-L405) 在交付前复查目标及 MSI 归属，便携助手在 [`src-tauri/src/bin/portable_updater.rs:334–344`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/bin/portable_updater.rs#L334-L344) 再检查。[`src-tauri/crates/legacy-msi-owner/src/lib.rs:94–109`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/legacy-msi-owner/src/lib.rs#L94-L109) 限时探测并阻止已知 MSI，未知归属仍放行。 |
| [发布流程](../../../RELEASING.md) 第 14–23 行 | [`scripts/ReleaseDraftPolicy.ps1:1–21`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/scripts/ReleaseDraftPolicy.ps1#L1-L21)、[`79–137`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/scripts/ReleaseDraftPolicy.ps1#L79-L137) 约束仓库、标签和主分支 CI 提交。[`.github/workflows/release.yml:138–193`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/.github/workflows/release.yml#L138-L193) 分架构打包、合并及验签，上传到已有草稿，发布仍由操作员执行。草稿属性及资产清单还有检查空缺。 |

<a id="r09-01"></a>

## 09-01 · P1 · 缺陷 · 手动安装更新绕过退出前保存

**触发与影响**　更新已下载，在设置窗口保留一次尚未提交或保存失败的修改，然后从托盘点击立即安装。安装程序成功启动后应用会退出，用户可能丢失修改，也无法像[普通退出](../../releases/v1.12.5.md)一样重试、放弃或取消。[退出协调器](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/exit.rs#L1-L2) 明确将安装、系统关机和恢复排除在等待范围外。这里的问题发生在用户点击安装后、交付安装器前仍可编辑的阶段。

**证据**　[`src/components/TrayMenuView.tsx:436–447`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/TrayMenuView.tsx#L436-L447) 的 `installUpdate` 直接调用 `install_update`。[`src-tauri/src/commands/updater.rs:309–344`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/updater.rs#L309-L344)、[`372–410`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/updater.rs#L372-L410) 拿到包后立即交付，便携路径调用 `app.exit(0)`，安装版调用 `Update::install`。锁定的 `tauri-plugin-updater 2.13.0` 在 Windows 启动安装器后直接退出进程（依赖 `src/updater.rs:944–979`）。两条路径都未经过 [`src-tauri/src/exit.rs:280–330`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/exit.rs#L280-L330) 的 `request` 广播和等待。[`src-tauri/src/lib.rs:345–353`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/lib.rs#L345-L353)、[`498–521`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/lib.rs#L498-L521) 的退出收尾会停止协调器、保存窗口几何信息，无法补齐前端写入。

**方案与验收**　把退出协调器的保存确认与最终动作分离。手动安装在下载验签完成后暂停新编辑，请求所有设置写入端完成保存，经确认才复核渠道、当前候选及目标并交付安装，取消或安装启动失败时解除退出状态、恢复编辑。模拟三种安装器，覆盖延迟保存、失败重试、放弃、取消，以及保存期间改变渠道。未确认前安装器调用数应为零，确认且候选仍有效时仅交付一次，普通退出自动安装不应重复执行。

<a id="r09-02"></a>

## 09-02 · P2 · 缺陷 · 更新包下载停滞会长期占用更新锁

**触发与影响**　服务已响应并传回部分数据，随后连接保持但再无进度。手动安装持续显示下载中，自动预下载也能使后续检查在等待 5 秒后报忙。切换渠道会作废旧结果，却不能释放老下载持有的锁。影响 [README](../../../README.md) 第 33 行的手动和自动更新。

**证据**　[`src-tauri/src/commands/updater.rs:49–58`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/updater.rs#L49-L58)、[`199–210`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/updater.rs#L199-L210) 的 30 秒超时仅覆盖发现与检查。`install_update` 和 `prepare_update` 在同文件第 315–336、455–475 行持锁等待 `package.download`。依赖 `tauri-plugin-updater 2.13.0/src/updater.rs:688,795–796` 下载超时默认为空，`reqwest 0.13.5/src/async_impl/client.rs:300–315` 也没有默认读取或总超时。后台循环在 [`src-tauri/src/lib.rs:488–493`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/lib.rs#L488-L493) 等本轮完成才调度下一轮。

**方案与验收**　让两处下载复用带无进度超时和总时限的封装。切换渠道时取消旧任务，关闭自动安装时取消后台预下载。沿用原验签及失败状态转换，释放锁并允许重试。用可控时钟和模拟数据流验证首块后停滞、低速持续前进、用户切换渠道、重试成功，确保旧任务不能覆盖新快照。

<a id="r09-03"></a>

## 09-03 · P2 · 缺陷 · 手动检查失败后托盘隐藏了仍会在退出时安装的包

**触发与影响**　开启退出自动安装，等版本 A 下载完毕，再断网手动检查。重新打开托盘只见错误，无法点击已就绪版本。保持原渠道和自动安装设置，正常退出时仍可能安装 A。自动安装已有授权，但托盘状态与实际待执行动作不一致，偏离 [README](../../../README.md) 第 33 行。

**证据**　[`src-tauri/src/commands/updater.rs:211–224`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/updater.rs#L211-L224) 发布手动检查失败。[`src-tauri/src/commands/updater/state.rs:139–147`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/updater/state.rs#L139-L147)、[`175–182`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/updater/state.rs#L175-L182)、[`227–245`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/updater/state.rs#L227-L245) 的 `check_failed` 清除已检查标记，保留候选与缓存，此时 `ready=true`、`checked=false`。[`src/components/TrayMenuView.tsx:121–128`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/TrayMenuView.tsx#L121-L128)、[`493–495`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/TrayMenuView.tsx#L493-L495)、[`525–530`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/TrayMenuView.tsx#L525-L530) 的 `updateFromSnapshot` 优先返回不带候选的错误。[`src-tauri/src/commands/updater.rs:488–505`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/commands/updater.rs#L488-L505) 的 `install_prepared_update_on_exit` 在锁可用时仍能通过 `begin(None, true)`。

**方案与验收**　单独呈现最近一次检查错误和当前已验签包的就绪状态。保留可用版本、立即安装入口及退出安装提示。用同一快照测试托盘初次打开和重新打开，确认网络错误不隐藏缓存，切换渠道或 MSI 阻断则移除入口并禁止旧包交付。

<a id="r09-04"></a>

## 09-04 · P2 · 待验证 · 回滚不完整时旧程序再次启动可能删除唯一的桥接备份

**触发与影响**　便携更新替换桥接程序后重启失败，回滚已把新桥接移回暂存目录，恢复旧桥接时文件暂时被占用，主程序回滚成功。解除占用后启动旧主程序，清理流程可能将缺失桥接对应的旧备份和暂存副本一起移除。[README](../../../README.md) 第 35 行将清理条件限定在新版本成功启动后。此组合故障仍需 Windows 文件占用实验。

**证据**　[`src-tauri/src/bin/portable_updater.rs:84–101`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/bin/portable_updater.rs#L84-L101)、[`112–130`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/bin/portable_updater.rs#L112-L130)、[`418–467`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/bin/portable_updater.rs#L418-L467) 的 `rollback` 先移走新文件再恢复备份，单项失败后继续其他文件。启动时 [`src-tauri/src/lib.rs:470–486`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/lib.rs#L470-L486) 的 `start_update_task` 在通过便携和 MSI 检查后执行清理。[`src-tauri/src/portable_update.rs:103–155`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/portable_update.rs#L103-L155) 的 `cleanup_while_locked` 依据文件名和文件类型清理，没有核实原目标是否存在、当前进程是否为此次更新的新程序。

**方案与验收**　最小修复是目标缺失时保留备份和关联暂存目录并记录恢复提示。进一步按更新批次记录目标摘要及提交状态，仅在新程序启动确认且目标集完整后回收。注入桥接恢复重命名失败，启动旧版两次仍能恢复原文件。补测正常重启和退出安装后首次启动可以清理、重复清理无副作用。

<a id="r09-05"></a>

## 09-05 · P2 · 需求缺口 · 正式版误标为预览版能通过草稿检查

**触发与影响**　准备正式标签的草稿，误选 prerelease。预检和上传都可接受此属性。若操作员保持该标记发布，最新正式版端点不会选中它，正式用户无法正常发现该版本。发布后才有自动检查机会。对照 [发布流程](../../../RELEASING.md) 第 3、21–23 行。

**证据**　[`scripts/ReleaseDraftPolicy.ps1:23–36`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/scripts/ReleaseDraftPolicy.ps1#L23-L36)、[`67–76`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/scripts/ReleaseDraftPolicy.ps1#L67-L76) 的 `Assert-ReleaseDraft` 只要求预览标签对应布尔真。[`scripts/Upload-ReleaseDraft.ps1:9–26`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/scripts/Upload-ReleaseDraft.ps1#L9-L26) 复用这一判断。发布后 [`src-tauri/crates/release-verifier/src/discovery.rs:53–60`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/release-verifier/src/discovery.rs#L53-L60)、[`73–108`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/release-verifier/src/discovery.rs#L73-L108) 的 `release_version` 和 `plan` 要求版本与标记双向一致，并检查正式端点是否落后。

**方案与验收**　预检、上传共用同一条双向判断，要求字段为布尔值且等于标签是否含有效预览后缀。在 [`scripts/Test-ReleaseDraftPolicy.ps1:56–61`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/scripts/Test-ReleaseDraftPolicy.ps1#L56-L61) 现有预览样例旁补齐正式版真、假、缺失和字符串值，确认仅布尔假通过正式版检查，上传前改标也会中止。

<a id="r09-06"></a>

## 09-06 · P3 · 精简 · 由一份预期资产清单驱动合并和上传检查

**证据与影响**　[发布流程](../../../RELEASING.md) 第 21–23 行要求单独检查完整资产，包括 DSH 伴随包。[`scripts/Package-DshCompanion.ps1:15–39`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/scripts/Package-DshCompanion.ps1#L15-L39) 在 x64 任务生成并校验包。[`scripts/Merge-TauriRelease.ps1:48–95`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/scripts/Merge-TauriRelease.ps1#L48-L95) 复制输入文件、校验六个平台和已有摘要，[`src-tauri/crates/release-verifier/src/main.rs:88–136`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/release-verifier/src/main.rs#L88-L136) 的 `verify_release_assets` 复核六份更新包。[`scripts/ReleaseDraftPolicy.ps1:38–65`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/scripts/ReleaseDraftPolicy.ps1#L38-L65) 将本地文件集合视为预期集合。若合并输入同时漏掉伴随包及其摘要行，或者额外混入无关本地文件，下游缺少独立的完整集合断言。正常工作流已有打包步骤，未发现实际发布缺件的证据。

**方案与验收**　从标签、架构、安装格式和伴随包自身元数据生成一份预期列表，合并及上传共用集合比对，继续保留独立验签与发布后人工检查。现行格式应有六份安装或便携包、六份签名、一份伴随包及两个清单。以合成目录验证伴随包和摘要同时缺失、额外文件、签名缺失各自失败，完整集及摘要一致的重跑通过。

<a id="r09-07"></a>

## 09-07 · P3 · 精简 · 共用更新发现的输入样例，保留独立验证

**证据与影响**　[`src-tauri/src/update_channel.rs:28–33`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/update_channel.rs#L28-L33)、[`50–70`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/update_channel.rs#L50-L70) 的 `newest_manifest_url_for` 和 [`src-tauri/crates/release-verifier/src/discovery.rs:29–51`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/release-verifier/src/discovery.rs#L29-L51) 的 `selected_preview` 分别实现版本排序、排除草稿和检查下载地址。后者还模拟旧仓库客户端的前缀规则。修改任一侧时容易遗漏对照条件，当前未确认两者对新仓库产生不同结果。

**方案与验收**　用一组离线 JSON 输入和预期结果替代两处重复造数，两个实现各自断言，避免验证器直接调用客户端逻辑。覆盖 preview.10 与 preview.2、同版正式优先、最高版本无清单、草稿、地址跨标签及旧仓库例外。保留验证器对分页和最新版本回退的额外检查。

<a id="r09-08"></a>

## 09-08 · P2 · 缺陷 · 便携包中的桥接程序写入失败仍可报告暂存成功

**触发与影响**　[迁移矩阵](../../migration-acceptance.md) 第 37 行以主程序、助手及两个桥接的实际摘要核对更新结果。[`scripts/Build-TauriRelease.ps1:69–70`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/scripts/Build-TauriRelease.ps1#L69-L70) 会打入两个桥接。若主程序、助手已写好，写入其中一个桥接时磁盘空间不足，已写部分文件能被删除，暂存仍可成功。助手跳过缺失的文件，主程序升级后目录中可能残留旧桥接。是否影响特定版本的上报需要另测。

**证据**　[`src-tauri/crates/portable-update-archive/src/lib.rs:80–126`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/portable-update-archive/src/lib.rs#L80-L126) 的 `stage` 对主程序双名称做一致性检查，但遇到桥接条目打开失败会直接跳过，写入失败且清理成功也会继续。第 243–260 行测试约定旧包可以缺少桥接。[`src-tauri/src/bin/portable_updater.rs:422–435`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/bin/portable_updater.rs#L422-L435) 对不存在的暂存桥接执行 `continue`，无法区分包中原本缺少和本次解压失败。

**方案与验收**　仅在 ZIP 确实没有对应条目时走兼容分支。条目已存在但读取、大小检查或写入失败时保留原始错误，清理本次写入的残片并停止交付。用仅带一个桥接的旧包验证兼容，用含两个桥接的模拟包注入第二个写入错误，验证不启动助手、原目录文件摘要不变。正常包升级后两份桥接均与包内一致。

## 验收边界与暂缓项

- [v1.12.8 发布说明](../../releases/v1.12.8.md) 第 8 行及[迁移矩阵](../../migration-acceptance.md) 第 22–37 行仍将 Windows 原生验收列为待测。按 x64、ARM64 各自回放 NSIS、MSI、便携 ZIP 的安装或首次启动、升级、重启、数据连续性、恢复和卸载。历史两跳助手回放不能替代实际桌面升级。
- 暂缓删除旧文件名兼容、MSI 归属复查和旧仓库发现分支。它们对应现有升级路径，代码相似不足以证明可以合并。PowerShell 发布脚本、签名产物及 GitHub Actions 只核对了源码，以上故障用例未作为线上发布结论。
