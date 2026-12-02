# Hoops 文档导航与维护规范

> 本目录遵循**单一事实来源（Single Source of Truth）**与**门禁防漂移**原则。

## 1. 文档职责矩阵

| 文档 | 定位 | 单一事实来源内容 | 维护责任 |
| --- | --- | --- | --- |
| [BASKETBALL_CAPABILITIES.md](BASKETBALL_CAPABILITIES.md) | 未来能力与设计北极星 | 核心设计目标、统一因果链、规则/物理边界、纵切计划 1–5、seed 42 复盘实证 | 产品/引擎规划 |
| [CODE_ISSUES.md](CODE_ISSUES.md) | 代码侧问题与负债账本 | 已识别代码缺陷、架构占位符、真实性校准结构性偏差（`ISS-001`..`ISS-021`）及当前状态 | 引擎/服务端/审计迭代 |
| [FIX_PLAN.md](FIX_PLAN.md) | 整场缺陷修复初始设计 | 早期基于两场整场复盘的 `ISS-001`..`ISS-014` 改动设计与实施顺序（后续状态见 `CODE_ISSUES.md`） | 历史设计参考 |
| [FILMROOM_FIX_PLAN.md](FILMROOM_FIX_PLAN.md) | 开场录屏专项修复方案 | 录像与逐拍数据的对照、观战叠层、跑动和战术根因、提交及验收顺序 | Viewer / 引擎迭代 |
| [FILMROOM_REGRESSION.md](FILMROOM_REGRESSION.md) | 已验收修复的集成回归快照 | 当轮门禁、双速实录、未解决项与复现入口；数字仅代表记录时的快照 | Viewer / 引擎回归 |
| [ROOT_CAUSE_ISS-012.md](ROOT_CAUSE_ISS-012.md) | `ISS-012` 专题根因报告 | NBA 进攻三秒与无球离区路径、目标分离器与接触宽限逐拍实证分析 | 三秒/无球导航定位 |
| [ARCHITECTURE.md](ARCHITECTURE.md) | 当前已实现系统架构 | Workspace 布局、工具链、配置 IR 与 TOML 规范、仿真/物理/战术/规则流水线、服务端与 CLI 结构、远期多节点演进区 | 全仓结构变更 |
| [WIRE_PROTOCOL.md](WIRE_PROTOCOL.md) | 冻结线协议与二进制契约 | `WIRE_V2`、14 个 WASM ABI 导出、固定帧/遥测/Sidecar 字节布局、事件标签 `0x01..=0x1C`、`.hps1`/`.hck1`/`.hrw1`/`.hrpl`/WAL 格式 | 协议/归档/前端编解码变更 |
| [TESTING.md](TESTING.md) | 验证门禁与校准流程 | `scripts/check.sh` 四门禁、JS/浏览器验证、性能容量基准、NBA 50 场标定与 `#[ignore]` 规则 | 测试与 CI 变更 |
| [VIEWER.md](VIEWER.md) | Web 控制台操作说明 | `hoops-server` 启动、WebSocket/批量回放、临场执教面板与 P2.2 己方 Sidecar 图层 | 前端 UI 变更 |
| [COURT_NAVIGATION.md](COURT_NAVIGATION.md) | 专题排查历史记录 | 两轮球场导航/界外回场/防守三秒根因排查实录（附 `707693a` 当期快照标记） | 只读历史专题（新问题记入 `CODE_ISSUES.md`） |

## 2. 防漂移约束（Anti-Drift Rules）

为避免文档随迭代再次与代码脱节，遵循以下规则：

1. **禁止写入易失瞬时信息**
   - 严禁在长期文档中记录总通过测试条数（如“共 N 项通过”——除 [COURT_NAVIGATION.md](COURT_NAVIGATION.md) 和 [FILMROOM_REGRESSION.md](FILMROOM_REGRESSION.md) 明确标注为回归快照的记录外）、临时待办编号（`#xx`）、临时目录输出或未提交草稿声明。
   - 尚未实现的多节点/运维设想必须明确放入独立“未来演进”章节，不得写成已落地特性。
2. **代码与文档同提交更新矩阵**
   - 修改 `crates/hoops-core/src/wire_schema_v1/*`、`wasm_abi.rs`、`hoops-output/*`、`hoops-server/src/ws.rs` → 同步更新 [WIRE_PROTOCOL.md](WIRE_PROTOCOL.md)。
   - 修改 `crates/hoops-core/src/{tactics,engine,physics,rules}/*` 中的配置字段、`base_scheme` 或 CLI 子命令 → 同步更新 [ARCHITECTURE.md](ARCHITECTURE.md)。
   - 修改或新增测试门禁、`hoops-audit/src/calibrate.rs` 指标阈值 → 同步更新 [TESTING.md](TESTING.md) 与 [CODE_ISSUES.md](CODE_ISSUES.md)。
   - 发现新代码缺陷或完成修复某项 `ISS-xxx` → 同步更新 [CODE_ISSUES.md](CODE_ISSUES.md) 状态及定位行号。
   - 修改 `viewer/` 页签或图层交互 → 同步更新 [VIEWER.md](VIEWER.md)。
3. **自动化校验门禁**
   - [`scripts/verify_docs.mjs`](../scripts/verify_docs.mjs) 已接入 `npm test`（同时被 `bash scripts/check.sh lint` 调用），每次提交前自动校验：
     - `docs/*.md` 内所有相对链接有效且无指向已删除旧文档的悬空引用；
     - `rust-toolchain.toml`、`WIRE_V2`、`EngineTunables` 字段/标量计数、`RuleCode` / `CommandRejectReason` / `CommandAbortReason` 枚举总数、`SelfCoachFrameSidecar` 字节数、`PUBLIC_FRAME_BYTES` / `DEBUG_FRAME_BYTES`、`calibrate.rs` NBA 关键区间与文档一致。
