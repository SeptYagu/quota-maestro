# 01 周窗口、自动激活与重置提醒

审查基线为 `5c08d3a`。本模块沿着配额读数检查到会话提交、设置页、Windows 通知和音频队列。优先处理两条可能在用户预期之外向 Antigravity 会话发消息的路径。以下代码位置相对仓库根目录。

## 需求边界与已实现行为

| 依据 | 核对结果 |
| --- | --- |
| [v1.12.8 发布说明](../../releases/v1.12.8.md)第 5–8 行 | [`src-tauri/src/weekly_window.rs:210–296`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_window.rs#L210-L296)、[`397–486`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_window.rs#L397-L486)、[`539–554`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_window.rs#L539-L554) 保留旧基线，提前重置要求用量下降和两次相符的低用量读数，空闲漂移沿用周期键。[`src/components/SettingsView.tsx:718–730`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SettingsView.tsx#L718-L730) 区分两次观测时间。独立的周通知仍有 01-03。 |
| [Codex 方案](../../codex-weekly-quota-activation-plan.md)与 [DSH 方案](../../dsh-weekly-quota-activation-plan.md) | 两者使用专用会话和固定 `hi`，启用时互斥，取支持的最低思考档。[`src-tauri/src/weekly_activation.rs:439–456`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L439-L456)、[`479–575`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L479-L575)、[`859–874`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L859-L874) 先落盘再投递，未知结果阻止自动重发。Codex 早期“手选原会话”的草案已被专用会话方案取代。 |
| [Antigravity 保留的原会话需求](../../weekly-reset-target-session-message-requirements.md)第 9、30–39、51–63 行 | [`src-tauri/src/weekly_activation/antigravity.rs:245–279`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation/antigravity.rs#L245-L279)、[`381–429`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation/antigravity.rs#L381-L429)、[`510–642`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation/antigravity.rs#L510-L642) 校验工作区、空闲原会话、账号、池、型号及结构化结果，禁用斜杠命令。手动重试核对规则摘要和精确变体。测试消息按钮为可选项，Desktop/IDE 原位投递仍未开放。 |
| [五小时重置通知方案](../../five-hour-reset-notification-plan.md)与 [v1.12.4 发布说明](../../releases/v1.12.4.md) | [`src-tauri/src/notify.rs:193–260`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/notify.rs#L193-L260)、[`289–358`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/notify.rs#L289-L358)、[`693–733`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/notify.rs#L693-L733) 对直接进入下个窗口的样本静默，先持久化再按独立开关通知，到期 30 秒后请求补读。Claude、Antigravity 将显示投影与五小时原始样本分开。 |

<a id="r01-01"></a>

## 01-01 · P1 · 缺陷 · 换周后修改消息，旧事件仍能自动发送新文案

[原会话需求第 46、59 行](../../weekly-reset-target-session-message-requirements.md)规定事件发生后修改消息不追发。此前[普通偏好编辑修复方案第 66 行](../v1.12.4-code-review-and-fix-plan.md)要求旧窗口最后一次采样后、确认换周前编辑仍有资格。需要同时覆盖两个时序。

- **触发与影响**　Antigravity 已启用消息 A，换周已确认，但目标忙或模型目录暂不可用，准备阶段未提交。用户在相同工作区和会话保存 B。随后同周的新鲜样本仍可让 B 进入自动发送流程。用户并未为这次已发生的换周配置 B。
- **证据**　[`src-tauri/src/weekly_activation.rs:421–438`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L421-L438) 的 `commit_configuration` 比较会话与工作区并保留旧 `enabled_at`，没有比较正文。`run` 在 902–936、951–958 行只检查旧观测时间和已认领的尝试。准备失败只经 `report` 写 `last`（577–605 行），不会创建 `attempts`。规则摘要只约束手动重试。[`src-tauri/src/weekly_window.rs:539–554`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_window.rs#L539-L554) 允许同一事件在后续读数上再次进入队列。
- **方案与验收**　在首次确认换周时保存当时规则的消息版本或摘要，自动投递前核对，正文已变时跳过该事件。保持按账号、池和周期去重，禁止把消息版本加入去重键。用模拟投递器分别验证换周前编辑、换周后准备失败再编辑、仅改模型、未知回执后改消息和重启，已确认换周后编辑及重启均不得使旧事件发出 B，下一周可正常发送。

<a id="r01-02"></a>

## 01-02 · P1 · 需求缺口 · 切换有效池后旧会话规则仍处于启用状态

[原会话需求第 37、43 行](../../weekly-reset-target-session-message-requirements.md)要求换账号或有效池使旧绑定失效，重新选择并启用。

- **触发与影响**　已启用池 A 的原会话，明确切到不同的有效池 B，再切回 A，建立基线并跨过下一次换周。若账号和目标仍可核验，旧规则无需重新确认就可能恢复自动投递。B 期间的投递有池检查，未发现直接跨池误投。
- **证据**　[`src-tauri/src/monitor.rs:170–195`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L170-L195)、[`208–224`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/monitor.rs#L208-L224) 的 `synchronize` 清除周窗口或替换运行时。[`src-tauri/src/weekly_window.rs:466–474`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_window.rs#L466-L474) 只重建身份基线。[`src-tauri/src/weekly_activation.rs:264–278`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L264-L278)、[`340–369`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L340-L369)、[`891–919`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L891-L919) 的持久化服务仍读取原启用规则。[`src-tauri/src/weekly_activation/antigravity.rs:522–536`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation/antigravity.rs#L522-L536) 的 `prepare` 只在本次身份不符时阻断。
- **方案与验收**　确认发生真实身份或有效池切换时，在同一来源提交锁内使旧绑定失效，保留草稿并提示重新选择。无账号、短时读取失败或 Auto 仍映射同一池时只暂停，避免无故清空。覆盖 A→B→A、重启、匿名后恢复、等价池映射，断言未重新启用时旧会话调用数为零。

<a id="r01-03"></a>

## 01-03 · P2 · 缺陷 · 周额度闪零后恢复，激活确认换周但周提醒漏报

[README 第 17 行](../../../README.md)承诺按额度独立提醒。[五小时方案第 36 行](../../five-hour-reset-notification-plan.md)保留原周通知判定。[v1.12.8 的抗闪零修复](../../releases/v1.12.8.md)范围是周激活，两个判定分支结果存在差异。

**离线复现**　令 T = 1800000000，W = 604800 秒，同一账号和池，每次读数时间等于当前时间。直接提取原 `Saved::observe`、`advance_weekly` 等纯逻辑，用最小输入结构和 rustc 1.101.0 独立运行，观察到下表结果。

| 采样时间 | 已用 | 来源截止时间 | 通知状态保存的截止时间 | 结果 |
| --- | ---: | --- | --- | --- |
| T−300 | 87% | T | T | 建立基线 |
| T−240 | 0% | T−240+W | T−240+W | 周提醒提前采用了候选边界 |
| T−180 | 87% | T | T−240+W | 拒绝回退 |
| T+30 | 0% | T+W | T+W | 激活记录旧边界 T，周提醒 `notify_boundary=None` |

[`src-tauri/src/notify.rs:102–134`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/notify.rs#L102-L134)、[`164–191`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/notify.rs#L164-L191) 的 `advance_cycle` 会先把任意更晚的边界写为基线，回退时一律忽略。原定 T+30 的补读也可能在 338–339、700–712 行被替换。[`src-tauri/src/weekly_window.rs:219–284`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_window.rs#L219-L284) 保留原基线，所以两者分歧。

**方案与验收**　对未到期且突然跨到下一周的候选边界延迟替换，若旧窗口恢复则丢弃候选。保留正常小幅校时、Claude 固定周期与通知开关的独立语义。把上表加入 `notify.rs` 的回放，断言旧定时器保留、T 后只提醒一次、重启不重复。关闭周激活也应得到相同提醒。

<a id="r01-04"></a>

## 01-04 · P2 · 缺陷 · 解析失败的五小时截止时间会被当成空闲恢复

[五小时方案第 20–30 行](../../five-hour-reset-notification-plan.md)要求有明确恢复证据。旧窗口已消耗且到期后，若同账号返回零用量和无法解析的非空时间值，例如 `resetsAt: "bad"`，当前实现会将其当作没有活动窗口，误报并将旧边界标为已处理。

- **证据**　[`src-tauri/src/codex/client.rs:704–721`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/codex/client.rs#L704-L721) 的 `parse_quota` 将非整数转成 `None`。类似转换见 [`src-tauri/src/claude/live.rs:292–303`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/claude/live.rs#L292-L303)、[`src-tauri/crates/agent-bridge/src/claude.rs:100–109`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/claude.rs#L100-L109) 和 [`src-tauri/crates/agent-bridge/src/antigravity.rs:651–663`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/crates/agent-bridge/src/antigravity.rs#L651-L663)。[`src-tauri/src/notify.rs:204–209`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/notify.rs#L204-L209)、[`249–257`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/notify.rs#L249-L257) 的 `advance_five_hour` 看到零用量加 `None` 即可通知。参考 [`src-tauri/src/dsh/parser.rs:198–207`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/dsh/parser.rs#L198-L207) 对非空无效时间的拒绝。
- **方案与验收**　解析时区分合法无活动窗口、时间有效和时间无效。坏字段不可参与恢复判定，保留其他可用读数。按来源注入合法空值、缺字段、坏字符串、越界数值、有效新边界和实际恢复，分别断言提醒次数与原定时器，确保仅对来源协议认可的空闲信号提醒一次。

<a id="r01-05"></a>

## 01-05 · P2 · 需求缺口 · 正式自定义音效播放失败对用户不可见

[音效规格第 625–626、835 行](../../v1.1.0-technical-spec.md)要求文件失效后保留路径、显示错误，另一额度仍可通知。保存有效音频后移走文件，触发一次正式重置，可能收到静音横幅，设置页无失败信息。

- **证据**　[`src-tauri/src/notify.rs:403–410`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/notify.rs#L403-L410) 的 `show_quota_reset` 先申请静音 toast，再异步入队。[`src-tauri/src/audio.rs:309–324`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/audio.rs#L309-L324)、[`341–343`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/audio.rs#L341-L343)、[`391–399`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/audio.rs#L391-L399) 的 `run_worker` 为正式播放设置空播放 ID，失败只发 `sound_playback_error`。[`src/components/SoundPicker.tsx:61–80`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SoundPicker.tsx#L61-L80)、[`107–119`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src/components/SoundPicker.tsx#L107-L119) 唯一监听器要求当前存在匹配的非空试听 UUID，正式错误会被忽略。
- **方案与验收**　按来源和额度记录最近的正式播放错误码，由设置页加载和订阅，成功播放或更换文件时清除对应记录。正式播放和试听使用明确的事件类型。覆盖设置窗关闭、打开、切页、双额度同时到期、设备不可用与恢复，确保试听状态与另一额度均不受影响。

<a id="r01-06"></a>

## 01-06 · P2 · 需求缺口 · DSH 明确未提交后的重试更换了周期请求 ID

[DSH 方案第 23、33 行](../../dsh-weekly-quota-activation-plan.md)要求以同一周期请求 ID 核对会话记录。若伴随桥先返回 `unavailable`，随后恢复，本周期的第二次尝试会使用新的 ID。结果未知时仍有自动重发保护，此项影响回执关联。

- **证据**　[`src-tauri/src/weekly_activation/dsh.rs:113–124`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation/dsh.rs#L113-L124) 将明确未提交映射为可重试。[`src-tauri/src/weekly_activation.rs:513–533`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L513-L533)、[`554–561`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L554-L561)、[`859–864`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L859-L864) 的 `finish` 删除该条尝试，`claim` 再生成 UUID。[`integrations/dsh-bridge/weekly-activation.js:128–135`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/weekly-activation.js#L128-L135) 把收到的 ID 传给 `session/prompt`。
- **方案与验收**　保留同周期可重试的尝试，并在确认未提交时复用其请求 ID。单次执行如需单独追踪，可在内存另记尝试序号。模拟未提交→重启→成功，核对两次请求 ID 相同，下一周不同，提交后超时不自动重试。

<a id="r01-07"></a>

## 01-07 · P2 · 缺陷 · 模型名单的默认排名会压过宿主提供的成本档

[Codex 方案第 17 行](../../codex-weekly-quota-activation-plan.md)要求先使用目录成本，缺少信息时再用低成本名单。一个带 `costRank=1` 的模型与一个未带成本的 `gpt-6-luna` 同时可用时，后者会得到合成的 0，自动选择会忽略目录给出的成本依据。实际费用差异尚未量测。

- **证据**　[`src-tauri/src/weekly_activation/codex.rs:34–66`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation/codex.rs#L34-L66) 的 `parse_models` 逐项混合目录和名单排名。[`src-tauri/src/weekly_activation.rs:180–201`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L180-L201) 的 `choose_model` 直接取最小值。[`src-tauri/src/weekly_activation/dsh.rs:59–68`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation/dsh.rs#L59-L68) 另有一份相同名单。
- **方案与验收**　保留原始成本字段，按显式选择、目录最低有效成本、共享低成本名单、首个可用模型依次选择。覆盖混合目录、全未知、并列、手选及只支持单一档位。若宿主定义允许跨排名来源比较，应先明确归一化规则。

<a id="r01-08"></a>

## 01-08 · P3 · 精简 · 简化正式音频任务构造并去掉无效参数

[`src-tauri/src/audio.rs:173–203`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/audio.rs#L173-L203)、[`341–343`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/audio.rs#L341-L343) 的 `push_notification` 先放入缺上下文的任务，随后再取队尾补来源。两种入队函数都始终写入 `Some(kind)`。结合 01-05，可直接由构造函数接收必需的额度类型和来源，仅试听持有播放 ID，删除反查队尾和无意义的可空分支。保留[音效规格第 204 行](../../v1.1.0-technical-spec.md)要求的正式队列优先与按 ID 停止试听，复用 [`audio.rs:469–557`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/audio.rs#L469-L557) 的顺序、超时和事件序列化测试。

另在 [`src-tauri/src/weekly_activation.rs:923–945`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation.rs#L923-L945) 仅为本机 Codex 查询并复制会话绑定，删除 [`src-tauri/src/weekly_activation/dsh.rs:90–96`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/src-tauri/src/weekly_activation/dsh.rs#L90-L96) 未读的 `_binding` 参数。DSH 的实际会话选择由伴随桥在 [`integrations/dsh-bridge/weekly-activation.js:86–111`](https://github.com/SeptYagu/quota-maestro/blob/5c08d3ab6666bf635da71f41a2ec06a67e2b717a/integrations/dsh-bridge/weekly-activation.js#L86-L111) 完成。保留设置页所需回执和专用会话 ID，回放首次创建、归档重建和重启复用。

## 验证范围

01-01、01-06、01-07 经[隔离回放](verification.md)核对了发送资格、请求 ID 和模型选择。01-03 已单独运行从原文件提取的判定函数，省略序列化属性并用最小读数结构替代上游。01-04 仅回放了到期后零用量加空边界的判定，畸形输入到空边界的转换经源码核对。其余为静态路径与现有测试核查。未发送真实消息，也未实测 Windows 通知、音频设备、自然换周或真实宿主采用的模型、思考档位和标准速度。上述真实环境验收应保留在实验性功能的交付清单中。
