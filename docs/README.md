# Hoops 文档导航与维护规范

> 文档基线：`506008c`（clean refactor）。本目录遵循**单一事实来源（Single Source of Truth）**与**门禁防漂移**原则。

## 1. 文档职责矩阵

| 文档 | 定位 | 单一事实来源内容 | 维护责任 |
| --- | --- | --- | --- |
| [BASKETBALL_CAPABILITIES.md](BASKETBALL_CAPABILITIES.md) | 未来能力与设计北极星 | 核心设计目标、统一因果链、规则/物理边界、纵切计划 1–5、seed 42 复盘实证 | 产品/引擎规划 |
| [CODE_ISSUES.md](CODE_ISSUES.md) | 代码侧问题与负债账本 | 已识别代码缺陷、架构占位符、真实性校准结构性偏差（`ISS-001`..`ISS-010`）及当前数值基线 | 引擎/服务端/审计迭代 |
| [ARCHITECTURE.md](ARCHITECTURE.md) | 当前已实现系统架构 | Workspace 布局、工具链、配置 IR 与 TOML 规范、仿真/物理/战术/规则流水线、服务端与 CLI 结构、远期多节点演进区 | 全仓结构变更 |
| [WIRE_PROTOCOL.md](WIRE_PROTOCOL.md) | 冻结线协议与二进制契约 | `WIRE_V2`、14 个 WASM ABI 导出、固定帧/遥测/Sidecar 字节布局、事件标签 `0x01..=0x1C`、`.hps1`/`.hck1`/`.hrw1`/`.hrpl`/WAL 格式 | 协议/归档/前端编解码变更 |
| [TESTING.md](TESTING.md) | 验证门禁与校准流程 | `scripts/check.sh` 四门禁、JS/浏览器验证、性能容量基准、NBA 50 场标定与 `#[ignore]` 规则 | 测试与 CI 变更 |
| [VIEWER.md](VIEWER.md) | Web 控制台操作说明 | `hoops-server` 启动、WebSocket/批量回放、临场执教面板与 P2.2 己方 Sidecar 图层 | 前端 UI 变更 |
| [COURT_NAVIGATION.md](COURT_NAVIGATION.md) | 专题排查历史记录 | 两轮球场导航/界外回场/防守三秒根因排查实录（附 `707693a` 当期快照标记） | 只读历史专题（新问题记入 `CODE_ISSUES.md`） |

## 2. 防漂移约束（Anti-Drift Rules）

为避免文档随迭代再次与代码脱节，遵循以下规则：

1. **禁止写入易失瞬时信息**
   - 严禁在长期文档中记录总通过测试条数（如“共 N 项通过”——除 [COURT_NAVIGATION.md](COURT_NAVIGATION.md) 已标注为历史快照的段落外）、临时待办编号（`#xx`）、临时目录输出或未提交草稿声明。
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
