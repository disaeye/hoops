# Hoops 文档导航与维护规范

> 本目录仅保留与当前代码一致的**最新可用文档**，遵循**单一事实来源（Single Source of Truth）**与**门禁防漂移**原则；已完成的修复历史归档于 Git 提交记录，不在文档目录保留过程流水账。

> **比赛逻辑的优先级**：[比赛逻辑架构审计](BASKETBALL_LOGIC_ARCHITECTURE_AUDIT.md)规定目标合同和推进顺序：先保证规则与比赛因果成立，再扩展内容。它不是现状声明；以 [ARCHITECTURE.md](ARCHITECTURE.md) 和[交付状态](DECISION_DELIVERY_STATUS.md)核对现状，以 [CODE_ISSUES.md](CODE_ISSUES.md#比赛链索引) 和 [DEC 延期账](DECISION_DEFERRED_ISSUES.md#比赛链索引)跟踪问题。比赛链分类、当前实施范围和验证结果各自记录。

## 1. 文档职责矩阵

| 文档 | 定位 | 单一事实来源内容 | 维护责任 |
| --- | --- | --- | --- |
| [ARCHITECTURE.md](ARCHITECTURE.md) | 当前系统架构 | Workspace 布局、工具链、配置 DSL 与 TOML 规范、仿真/物理/战术/规则流水线、服务端与审计结构 | 全仓结构变更 |
| [WIRE_PROTOCOL.md](WIRE_PROTOCOL.md) | 冻结线协议与二进制契约 | `WIRE_V2`、14 个 WASM ABI 导出、固定帧/遥测/Sidecar 字节布局、事件标签 `0x01..=0x1C`、`.hps1`/`.hck1`/`.hrw1`/`.hrpl`/WAL 格式 | 协议/归档/前端编解码变更 |
| [TESTING.md](TESTING.md) | 验证门禁与校准流程 | `scripts/check.sh` 四门禁、JS/浏览器验证、性能容量基准、NBA 50 场标定与 `#[ignore]` 规则 | 测试与 CI 变更 |
| [VIEWER.md](VIEWER.md) | Web 控制台操作说明 | `hoops-server` 启动、WebSocket/批量回放、临场执教面板与 P2.2 己方 Sidecar 图层 | 前端 UI 变更 |
| [CODE_ISSUES.md](CODE_ISSUES.md) | 未解决代码问题账本 | 当前仍处于 Open 状态的已知代码缺陷、占位逻辑与校准偏差 | 引擎/服务端/审计迭代 |
| [BASKETBALL_LOGIC_ARCHITECTURE_AUDIT.md](BASKETBALL_LOGIC_ARCHITECTURE_AUDIT.md) | 篮球比赛逻辑与架构边界审计 | 比赛逻辑的目标合同、P0–P2 推进顺序与验收优先级 | 比赛模拟与决策架构 |
| [FULL_GAME_ROOT_CAUSE_AUDIT.md](FULL_GAME_ROOT_CAUSE_AUDIT.md) | 整场异常的可重演证据 | NBA seed 42 的攻防决策、球物理、教练与查看器根因，以及统计口径修正 | 仿真真实性与回放诊断 |
| [DECISION_AND_POSSESSION_DESIGN.md](DECISION_AND_POSSESSION_DESIGN.md) | 决策解耦与单回合切片改造设计 | 球员局部感知契约、四维可切换配置化、三口径回合边界及双轨道切片串联设计 | 决策架构与回合切片改造 |
| [DECISION_CALLSITE_AUDIT.md](DECISION_CALLSITE_AUDIT.md) | 改造前源码核账 | 已实现选择、外部指令、内核边界及未实现能力的阶段/枚举映射 | 决策调用点、策略接口与回归测试 |
| [POSSESSION_RULES_AUDIT.md](POSSESSION_RULES_AUDIT.md) | 三口径规范核账 | NBA/FIBA 规则出处、三套统计投影的适用范围、拍间切片判例及 V1 证据边界 | 规则口径、切片边界与统计投影 |
| [DECISION_DEFERRED_ISSUES.md](DECISION_DEFERRED_ISSUES.md) | 本次改造延期问题 | 设计冲突、覆盖缺口与风险分级；与现有代码问题以 `ISS-*` 互引 | 改造验收与集中移交 |
| [DECISION_DELIVERY_STATUS.md](DECISION_DELIVERY_STATUS.md) | 改造交付与验证范围 | Phase 1–3 实际交付、部分验证和未跑门禁 | 决策架构与回放改造 |
| [START_PLAY_HANDOFF_CASES.md](START_PLAY_HANDOFF_CASES.md) | 控球交接过程判例 | 六类 `StartPlay` 调用实测、可重复入口与可见范围 | P0 控球交接与策略观察 |
| [CLUTCH_PROCESS_CASE.md](CLUTCH_PROCESS_CASE.md) | 末节持球过程判例 | #223 的真实换权锚、逐拍未询问/询问/选择/执行记录与证据边界 | P1 末节观察、开窗与意图 |
| [HOLD_COMMITMENT_CASES.md](HOLD_COMMITMENT_CASES.md) | Hold 持续与打断判例 | 持球承诺生命周期、不中断运动、V3/V4 恢复契约与定向测试 | P1 末节 Hold 执行与恢复 |
| [SLICE_GOLDEN.md](SLICE_GOLDEN.md) | 切片样本与定向实测 | 轨道 B 夹具、复现命令、短档耗时/体积及未覆盖矩阵 | 切片格式、恢复与审计 |
| [EXECUTION_PROTOCOL.md](EXECUTION_PROTOCOL.md) | 任务执行协议 | 改代码与跑验证的固定前置动作、编译/验证顺序、两次红灯上限与降级路径 | 执行比赛逻辑任务时的迭代方式 |

## 2. 防漂移约束（Anti-Drift Rules）

1. **只保留最新有效事实**
   - 严禁在文档中保留已完成修复的历史流水账、易失测试通过总数、临时待办编号（`#xx`）或临时目录输出；问题解决后直接从 [CODE_ISSUES.md](CODE_ISSUES.md) 移除。
   - 尚未实现的多节点/运维设想必须明确放入独立“未来演进”章节，不得写成已落地特性。
2. **代码与文档同提交更新矩阵**
   - 修改 `crates/hoops-core/src/wire_schema_v1/*`、`wasm_abi.rs`、`hoops-output/*`、`hoops-server/src/ws.rs` → 同步更新 [WIRE_PROTOCOL.md](WIRE_PROTOCOL.md)。
   - 修改 `crates/hoops-core/src/{tactics,engine,physics,rules}/*` 中的配置字段、`base_scheme` 或 CLI 子命令 → 同步更新 [ARCHITECTURE.md](ARCHITECTURE.md)。
   - 修改换权或重启提交点、决策观察/窗口、动作资格或可行性、攻向、意图生命周期 → 同步更新 [ARCHITECTURE.md](ARCHITECTURE.md#比赛逻辑合同)、涉及的[规则判例](POSSESSION_RULES_AUDIT.md)、[过程验收](TESTING.md#比赛过程验收)与对应 ISS/DEC；若改变公开含义，也同步 [WIRE_PROTOCOL.md](WIRE_PROTOCOL.md) 和 [VIEWER.md](VIEWER.md)。
   - 修改或新增测试门禁、`hoops-audit/src/calibrate.rs` 指标阈值 → 同步更新 [TESTING.md](TESTING.md) 与 [CODE_ISSUES.md](CODE_ISSUES.md)。
   - 发现新缺陷或修复现有 `ISS-xxx` → 同步更新 [CODE_ISSUES.md](CODE_ISSUES.md)。
   - 修改 `viewer/` 页签或图层交互 → 同步更新 [VIEWER.md](VIEWER.md)。
3. **自动化校验门禁**
   - [`scripts/verify_docs.mjs`](../scripts/verify_docs.mjs) 已接入 `npm test`（同时被 `bash scripts/check.sh lint` 调用），每次提交前自动校验：
     - `docs/*.md` 内所有相对链接有效且无指向已退役旧文档的悬空引用；
     - 比赛逻辑合同、过程验收、ISS/DEC 比赛链索引及展示边界保有对应章节与交叉引用；
   - [EXECUTION_PROTOCOL.md](EXECUTION_PROTOCOL.md) 保有前置动作、验证顺序、红灯上限与降级路径章节，且被本导航与 [TESTING.md](TESTING.md) 引用；
     - `rust-toolchain.toml`、`WIRE_V2`、`EngineTunables` 字段/标量计数、`RuleCode` / `CommandRejectReason` / `CommandAbortReason` 枚举总数、`SelfCoachFrameSidecar` 字节数、`PUBLIC_FRAME_BYTES` / `DEBUG_FRAME_BYTES`、`calibrate.rs` NBA 关键区间及 `viewer/index.html` 标签与文档一致。
