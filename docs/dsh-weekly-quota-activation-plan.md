# DeepSeek Harness 周额度激活接入方案

**状态**　已接入应用及 DSH 伴随桥 0.1.5，已通过本机官方 CLI 的隔离安装和隔离 Host 加载。正式 profile 的投递和订阅自然换周仍待验收。

**范围**　额度指挥家的 DSH Codex 订阅来源

## 本机接入基础

2026-12-05 核对，Windows 本机运行 DeepSeek Harness Desktop `0.2.2-rc.1`，默认 Desktop profile 安装了 Codex 订阅插件 `3.2.7` 和额度指挥家桥接 `0.1.3`。现有桥接已实现 DSH 发现、活动账号与配额读取、会话列表和固定暂停文本。最近一条本机 DSH 用量状态为 `error`，真实验收先确认活动账号能稳定返回新鲜额度。 [DSH 来源说明](dsh-subscription.md) · [订阅插件 3.2.7](https://github.com/WSL043/dsh-codex-subscription/releases/tag/v3.2.7) · [现有桥接协议](../integrations/dsh-bridge/README.md#native-http-协议)

2026-12-06 复测时，本机 Desktop 已运行 `0.2.2-rc.5`，默认 profile 选中 Codex 订阅插件 `3.2.36` 和伴随桥 `0.1.3`。该版本的会话控制器仍提供 `resolveAgent`、`modelCatalog` 和工作区归档名单。公开的 `session/selectModel` 仍会保存 profile 默认模型，因此伴随桥保持会话内模型选择。

用 GitHub Actions 编译的验证程序调用 `0.2.2-rc.5` 的官方 CLI，在全新的临时 Desktop profile 中安装了内嵌伴随桥 `0.1.5`。验证了安装退出码、profile 已选中伴随桥及其入口文件均符合预期。现有 Desktop profile 保持原版本。正式 profile 的桥接加载、目标会话投递及订阅自然换周仍待验收。 [隔离安装检查](../src-tauri/src/dsh/setup.rs) · [实测所用构建](https://github.com/SeptYagu/quota-maestro/actions/runs/47691963555)

另用同版官方 Host 启动独立的临时 profile。伴随桥使用 Host 内置连接服务，凭据服务使用内存测试件。它向临时应用数据目录发布了一条回环发现记录，profile 标识与启动目录匹配。Host 退出时正常删除了记录。测试 profile 未加载订阅插件。

## 接入步骤

1. **增加 DSH 激活投递路径。** 复用运行中 DSH 的现有本机配对桥。在 Host 插件中增加专用模型目录查询和固定 `hi` 投递操作。投递前核对活动 Codex 订阅账号与来源绑定，目标限定为由额度指挥家创建并记录的普通专用会话。首版的周额度激活设置选择一条投递路径「本机 Codex」或「DSH Codex 订阅」，避免两条路径向同一订阅重复发问候。 [桥接实现](../integrations/dsh-bridge/index.js)

2. **复用换周观测。** 从现有 DSH 读取路径取得活动账号、服务端采样时间、`codex` 额度池和七天窗口的截止时间；让换周观测器接收经校验的 DSH 样本。首次启用或切换账号只建立基线。确认一次新周窗口就发一次 `hi`，沿用现有 Codex 方案的周期去重和结果记录。去重按稳定账号、额度池及周窗口保存，DSH 重启后重新连接时继续使用原记录。 [DSH 样本校验](../src-tauri/src/dsh/parser.rs) · [换周观测器](../src-tauri/src/weekly_window.rs) · [Codex 实施方案](codex-weekly-quota-activation-plan.md)

3. **创建、复用和重建专用会话。** 首次触发时通过 DSH Host 的 `session/create` 创建会话，经 `session/rename` 命名为「DSH Codex 周额度激活」，记录 Host 返回的 `sessionId`、稳定 profile 和订阅账号。首次创建和后续复用均向绑定会话通过 `session/prompt` 的 `queue` 模式发送固定文本 `hi`。会话已归档、删除、确认失效或账号更换时，下一次触发自动创建新会话。每次投递使用并持久化同一个周期对应的 `requestId`，用它核对回执或会话记录。 [DSH 会话接口](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.2.2-rc.1/packages/api/session-controller/src/types.ts#L265-L335) · [Host 会话控制说明](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.2.2-rc.1/packages/api/session-controller/README.md)

4. **模型选择只作用于专用会话。** 通过 DSH 的 `session/modelCatalog` 读取 `openai-codex` 提供方的可用模型和思考档位。沿用低成本优先、成本未知时选目录第一项、用户可用下拉框改选的规则。每次用所选模型支持的最低档位。`0.2.2-rc.1` 的公开 `session/selectModel` 会同时保存 profile 默认模型。优先在 Host 插件中验证 `SessionController.resolveAgent` 加 `agent.model.select` 这条会话内路径，再开放自动投递。实测须核对目标轮次的模型和档位，以及 DSH 的全局默认模型与其他会话仍使用原设置。 [模型目录及会话接口](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.2.2-rc.1/packages/api/session-controller/src/index.ts#L263-L343) · [默认模型写入行为](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.2.2-rc.1/packages/api/session-controller/src/commands.ts#L144-L168)

## 验收

伴随桥用 Host 工作区注册表的归档名单核对专用会话，并在提交前再查一次。现有专用会话已归档时重建，准备期间刚归档时等待下一次尝试。 [DSH Host 归档判定](https://github.com/deepseek-ai/deepseek-harness/blob/dsh-v0.2.2-rc.1/packages/api/session-controller/src/archived-session-gate.ts#L39-L51)

- 先从本机已安装的 DSH 桌面取得当前账号的真实七天额度读数，并核对模型目录只列该 Codex 订阅的候选。
- 用授权测试确认首次创建、空闲专用会话复用、失效后重建，核对 `hi` 到达原目标及实际模型、最低档位。对比投递前后的 DSH 全局默认模型。
- 回放换周、重复采样、切换账号、Host 重启和提交后断线。每周期至多自动发送一条 `hi`，结果不确定时用原请求 ID 核对。再用一次真实换周完成端到端验收。

## Antigravity 状态

Antigravity 已接入原 CLI 会话投递。启用及自动提交均要求可核验的活动账号。额度回执缺少账号字段时，使用同一次原会话状态栏回调中的账号和周窗口，并用实时额度读数交叉核对。 [Antigravity 原需求与已有验证](weekly-reset-target-session-message-requirements.md#周窗口观测实现)
