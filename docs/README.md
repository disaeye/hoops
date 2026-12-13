# Hoops 文档导航与维护规范

> 本目录仅保留与当前代码及产品规划一致的**最新有效文档**，遵循**单一事实来源（Single Source of Truth）**与**自动化防漂移**原则；不在文档目录保留历史过程流水账。

> **架构与演进优先级**：[ARCHITECTURE.md](ARCHITECTURE.md) 按 OMG MDA（CIM → PIM → PSM）描述当前系统架构与业务逻辑，其中[比赛逻辑合同](ARCHITECTURE.md#比赛逻辑合同)规定引擎红线；[BASKETBALL_REALISM_PLAN.md](BASKETBALL_REALISM_PLAN.md) 梳理现存物理、决策、战术、感知与观赛硬缺口及 M1–M4 演进路线；[BASKETBALL_DECISION_EMERGENCE.md](BASKETBALL_DECISION_EMERGENCE.md) 是基于 `d498045` 源码的决策逻辑代码审计与无剧情硬编码实施合同；[CODE_ISSUES.md](CODE_ISSUES.md#比赛链索引) 统一追踪全部 Open 缺陷与延期项；[STEP1_BASELINE_STATUS.md](STEP1_BASELINE_STATUS.md) 记录只读基线及其未完成项；[PHASE1_PROBE_CONTRACT.md](PHASE1_PROBE_CONTRACT.md) 记录当前探针实现、门禁结果与未完成的全场配对验证；[TESTING.md](TESTING.md#比赛过程验收) 规定验证层次与 CI 门禁。

## 1. 文档职责矩阵（13 份核心文档）

| 文档 | MDA 层次 / 定位 | 单一事实来源内容 | 维护责任 |
| --- | --- | --- | --- |
| [ARCHITECTURE.md](ARCHITECTURE.md) | **CIM + PIM + PSM 总纲** | 产品业务模型、11 阶段生命周期、4 项逻辑合同、PIM/PSM 依赖边界、10 Hz 流水线、配置所有权、Crate 拓扑与部署形态 | 全仓架构与业务模型变更 |
| [BASKETBALL_REALISM_PLAN.md](BASKETBALL_REALISM_PLAN.md) | **目标演进规划** | 12 场审计基线、5 维硬缺口分析、OMG MDA 18 项能力建设映射、工程前提与 M1–M4 里程碑路线 | 篮球机制演进与路线调整 |
| [STEP1_BASELINE_STATUS.md](STEP1_BASELINE_STATUS.md) | **只读篮球行为基线** | 当前已测配置/种子、有限探针覆盖、结果及明确未完成项；不把旧基线冒充当前 HEAD 证据 | 运行新的只读基线或改变探针覆盖时 |
| [BASKETBALL_DECISION_EMERGENCE.md](BASKETBALL_DECISION_EMERGENCE.md) | **源码审计与决策设计合同** | `d498045` 持球/防守/物理/时序代码依据、无硬编码决策定义、因果探针、单因素 A/B、反事实设计和阶段门禁 | 决策结构、篮球行为因果与可达性模型变更 |
| [WIRE_PROTOCOL.md](WIRE_PROTOCOL.md) | **PSM 冻结线协议与格式** | `WIRE_V2`、14 个 WASM ABI 导出、固定帧/遥测/Sidecar 字节布局、28 项事件标签、`.hps1`/`.hck1`/`.hrpl`/`.hpsx`/`.hslice`/`HSC3`/`INT1`/WAL 格式 | 线协议、检查点与归档编码变更 |
| [POSSESSION_RULES_AUDIT.md](POSSESSION_RULES_AUDIT.md) | **CIM 规则与三口径规范** | NBA 2023–24 / FIBA 2024 / PBPStats 1.3.11 规范出处、规则控制/重演切片/统计投影三口径分离与判例表 | 规则口径、切片边界与统计投影 |
| [CODE_ISSUES.md](CODE_ISSUES.md) | **统一 Open 问题与债务账本** | 当前全部 Open 的代码缺陷（`ISS-*`）、延期边界与在途门禁失败（`DEC-*`）及 M1–M4 索引（已关闭项直接移除） | 引擎/服务端/工具链缺陷迭代 |
| [TESTING.md](TESTING.md) | **六 Gate 与 telemetry** | Gate tier 边界、tier2:: 选择、独立 Tier 3 遥测与 Merge Queue 保证 | 测试门禁、预算与 CI 变更 |
| [PERFORMANCE_PLAN.md](PERFORMANCE_PLAN.md) | **性能排期与 A/B 口径** | 八域分期、可复现基线、改动验收与退出条件 | 性能基准、调优排期与独立迁移评审 |
| [IMPLEMENTATION_STATUS.md](IMPLEMENTATION_STATUS.md) | **八域 Goal 收尾状态** | P2 子项准入/未准入决定、最终本地验证与批准项边界 | 更新目标状态、性能验收和路线取舍时同步 |
| [SLICE_GOLDEN.md](SLICE_GOLDEN.md) | **切片样本与覆盖矩阵** | NBA/FIBA 短切片夹具哈希、复现命令、体积参考及未覆盖矩阵 | 切片夹具与重演工具链变更 |
| [VIEWER.md](VIEWER.md) | **PSM-6 前端观赛与执教说明** | `hoops-server` 启动、直播/批量回放、权威状态展示边界、临场执教面板与己方 Sidecar 6 战术图层 | 前端 UI 与交互变更 |
| [EXECUTION_PROTOCOL.md](EXECUTION_PROTOCOL.md) | **任务执行工作协议** | 任务前置动作、编译与单测过滤顺序、两次红灯上限与降级挂账约束 | 比赛逻辑任务迭代流程 |

| [PR4_EXPERIMENT.md](PR4_EXPERIMENT.md) | **PR-4 实测准入结论** | 串并行实验日志位置、门禁失败与 profile 拒绝结论 |

1. **只保留最新有效事实**
   - 严禁在文档中保留已完成修复的历史流水账或已退役文档链接；问题解决后直接从 [CODE_ISSUES.md](CODE_ISSUES.md) 移除。
   - 尚未落地的多节点设想或演进特性必须明确标注归属阶段，不得写成已上线能力。
2. **代码与文档同提交更新矩阵**
   - 修改 `crates/hoops-core/src/{tunables,enums,events,state,intent_state}.rs`、`wire_schema_v1/*`、`wasm_abi.rs`、`hoops-output/*`、`hoops-server/src/ws.rs` → 同步更新 [WIRE_PROTOCOL.md](WIRE_PROTOCOL.md) 与 [ARCHITECTURE.md](ARCHITECTURE.md)。
   - 修改策略接口、决策观察、物理/战术/规则流水线或切片执行器 → 同步更新 [ARCHITECTURE.md](ARCHITECTURE.md)、[BASKETBALL_REALISM_PLAN.md](BASKETBALL_REALISM_PLAN.md)、[BASKETBALL_DECISION_EMERGENCE.md](BASKETBALL_DECISION_EMERGENCE.md) 与 [CODE_ISSUES.md](CODE_ISSUES.md)。
   - 修改测试门禁、`target_guard.sh` 预算或 `hoops-audit/src/calibrate.rs` 阈值 → 同步更新 [TESTING.md](TESTING.md)。
   - 修改 `viewer/` 页签或图层交互 → 同步更新 [VIEWER.md](VIEWER.md)。
3. **自动化校验门禁**
   - [`scripts/verify_docs.mjs`](../scripts/verify_docs.mjs) 已接入 `npm test`（同时被 `bash scripts/check.sh lint` 调用），每次提交前自动校验：
     - `docs/*.md` 内所有相对链接有效、全部文档均被本导航索引，且无任何已退役文档的悬空引用；
     - `rust-toolchain.toml`、`base_scheme 0..=3`、`WIRE_V2`、`EngineTunables` 字段/标量计数、`RuleCode` / `CommandRejectReason` / `CommandAbortReason` 枚举总数、`SelfCoachFrameSidecar` / `PUBLIC_FRAME_BYTES` / `DEBUG_FRAME_BYTES`、14 个 WASM 导出名、`calibrate.rs` 关键区间及 `viewer/index.html` 标签与文档一致；
     - MDA 三层（CIM/PIM/PSM）、M1–M4 规划章节、`CODE_ISSUES.md` 索引完备性及 [EXECUTION_PROTOCOL.md](EXECUTION_PROTOCOL.md) 硬约束章节均齐全。
