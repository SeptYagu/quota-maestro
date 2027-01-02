# 文档索引

此目录汇集产品设计、实施记录、评审和发布说明。历史方案与当时的版本对应，不应直接视为当前功能状态；请结合 [项目状态](../STATUS.md)、[更新日志](../CHANGELOG.md) 和对应发布说明核对。

## 产品与功能规划

- [QuotaMaestro 公开版实施计划](implementation-plan.md)，涵盖仓库迁移、旧用户升级、任务自动继续、周额度窗口和缓存保温的验收顺序。
- [数据目录与兼容身份决议（Option A）](data-root-decision.md)：确认永久沿用 `%LOCALAPPDATA%\CodexUsageOverlay`、Tauri `identifier` 与 MSI `UpgradeCode`。
- [Option A 清理与稳定化计划](option-a-stabilization-plan.md)：针对 `v1.12.0` 评审发现的运行时、更新器、功能与发布卫生修复清单。
- [测试套件审计与清理计划](test-suite-cleanup-plan.md)：基于 `v1.12.3`（`5ed09ee`）全量测试审计的修复与去重清单。
- [产品征名与改名规划](product-renaming-plan.md)：候选名称、仓库迁移选择与旧版升级兼容要求。
- 使用历史：[原始规划](usage-history-plan.md)、[剩余额度时间线](usage-history-remaining-chart-plan.md)、[显示模式选择](usage-history-display-mode-select-plan.md)、[统一实施方案](usage-history-unified-implementation-plan.md)。
- [五小时重置通知规划](five-hour-reset-notification-plan.md)；[Codex 周额度激活实施方案](codex-weekly-quota-activation-plan.md)；[DeepSeek Harness 周额度激活接入方案](dsh-weekly-quota-activation-plan.md)；[原周重置会话投递需求](weekly-reset-target-session-message-requirements.md)。
- [Anthropic cache keeper 需求](anthropic-cache-keeper-requirements.md)；[DSH 订阅说明](dsh-subscription.md)；[悬浮窗可见性排查](overlay-visibility-diagnosis.md)。

## 前后端审查与重构

- [v1.12.8 分模块代码审查与修复方案](reviews/v1.12.8/README.md)，含九个模块的需求对照、缺陷证据、精简建议、处理顺序与[离线验证记录](reviews/v1.12.8/verification.md)。
- [v1.12.9 修复方案](reviews/v1.12.8/fix-plan.md)、[三项新要求与原 79 项的处理结果](reviews/v1.12.8/fix-results.md)、[发布说明及升级影响](releases/v1.12.9.md)。
- [逐项交付与复审记录](reviews/v1.12.5-preview.1-execution.md)，跟踪实施、独立复审、双架构验证和仍需实测的范围。
- [性能实测与原始数据](reviews/v1.12.5-preview.1-measurements.md)，比较历史预览、采样等待、指针更新和隐藏附窗的开销。
- [v1.12.5-preview.1 前后端审查与优化建议](reviews/v1.12.5-preview.1-full-stack-review.md)，按监控、保护、周激活、设置、历史、桌面体验和发布列出证据、影响与验收方法。
- [过度工程与代码可维护性审查](reviews/v1.12.5-preview.1-maintainability-review.md)，按 15 项列出可删依赖和接口、重复状态、职责混杂、失效的检查与应保留的兼容行为。
- [分阶段重构与验收计划](reviews/v1.12.5-preview.1-refactoring-plan.md)，比较局部修复、模块重写和整体重写，给出迁移顺序、兼容约束、性能量测与回退条件。

## 历史设计与验证

- [v1.12.4 代码审查与修复方案](reviews/v1.12.4-code-review-and-fix-plan.md)，含换周设置自动保存、AI 软件工作区与会话列表、Antigravity 模型目录故障及整体验证。
- 早期 v1.1.0：[多阶段计划](v1.1.0-multistage-plan.md)、[技术规格](v1.1.0-technical-spec.md)、[预览记录](v1.1.0-preview-notes.md)。
- [阶段 0 验证](stage0-verification.md)。
- [v1.9.3-preview.1 代码评审](v1.9.3-preview.1-code-review-gpt6sol.md)；更多评审见 [reviews](reviews/)。

## 发布与资源

- [v1.13.0 发布说明](releases/v1.13.0.md)涵盖 MiniMax Code 国区桌面端的额度监控、自动暂停与验收范围。
- [各版本发布说明](releases/)：按版本查阅当时的变更和验收情况。
- [界面资源](assets/)；[发布流程](../RELEASING.md)；[项目协作规则](../AGENTS.md)。
