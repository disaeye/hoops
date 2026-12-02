# 未解决代码问题与技术负债账本

> 仅记录**当前仍未解决（Open）**的代码缺陷、架构占位符与真实性校准偏差。问题修复后请直接移除对应条目；已修复项的历史记录保留在 Git 提交历史中。

## 总览

| ID | 领域 | 摘要 | 状态 |
| --- | --- | --- | --- |
| `ISS-003` | 物理/防守 | 抢断极低，缺持球压迫剥球、无球拨球与松球追抢 | Open |
| `ISS-004` | 物理/投篮 | 封盖缺连续手-球轨迹扫描、底角三分弹道同质化、缺进攻干扰球路径 | Open |
| `ISS-005` | 战术/配置 | `pnr_read_branch` 语义窄化、`SwitchIso` 依赖清边启发、战术图谱 V2 尚未广泛启用 | Open |
| `ISS-006` | 防守/阵容 | `zone_2_3` 高低位轮转缺失；`mile_high_hub.toml` 末节阵容与攻防换人配对冲突 | Open |
| `ISS-007` | 规则/事件 | `VIO_JUMP_BALL` 与 `clear_path_qualifies` 缺少活球实时自然触发 | Open |
| `ISS-008` | 校准/决策 | NBA 50 场 `3PA` 与 `AST%` 偏高；持球缺试探/后撤等中间动作 | Open |
| `ISS-009` | 服务端/存储 | `QuotaTracker.config_cache_pool` 零写入且单文件 `wal_log.bin` 无压实归档 | Open |
| `ISS-010` | 工具链/命令行 | 校验基准与高级自动调参需求分离，缺独立的成对回归调参工作流边界 | Open |
| `ISS-018` | 物理/篮板 | 投篮飞行与打铁后防守卡位/冲板目标在限制区过度集中（E2） | Open |
| `ISS-021` | 物理/CCD | 未收敛的局部约束会冻结全场位移，延误无关球员回场 | Open |

---

## 详细条目

### `ISS-003`：抢断事件极稀少与松球争抢路径缺失

- **位置**：[`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)（`award_live_steal`）、[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（`step_live_ball`）。
- **现状**：抢断主要依赖合球瞬间剥球与传球走廊直接拦截，缺少运球压迫下的掏球/切球、无球贴防拨球（deflection → loose ball），且松球滚出界前周边防守人缺少积极追抢。
- **修复方向**：增加手部拨球接触模型与 `Deflection -> Loose -> Scramble` 过渡状态，区分合法切球与打手犯规，对松球激活无球球员的追抢目标。

### `ISS-004`：投篮封盖判定、底角弹道与进攻干扰球路径问题

- **位置**：[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（`step_shot_in_flight`）、[`crates/hoops-core/src/engine/shot_forms.rs`](../crates/hoops-core/src/engine/shot_forms.rs)、[`crates/hoops-core/src/physics/shot.rs`](../crates/hoops-core/src/physics/shot.rs)。
- **现状**：
  1. 封盖缺少完整的防守人起跳高度—臂展手部轨迹与球飞行轨线在亚拍上的几何交集验证。
  2. 扣篮与短板打板上篮弹道已通过 `shot_forms.rs` / `launch_field_goal` 拆出，但底角三分打铁弹筐分布与常规框碰撞模板仍同质化。
  3. 防守干扰球/goaltending 存在部分路径，进攻方干扰球（offensive basket interference）实时触发机制不完整。
- **修复方向**：建立连续手-球空间扫描替代粗粒度封盖抽签，对称补全攻防两端圆柱体干扰球判定，并完善底角三分弹道。

### `ISS-005`：`pnr_read_branch` 标记语义过窄、`SwitchIso` 启发式与 V2 战术图采用率低

- **位置**：
  - [`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)（`pnr_read_branch`、`SwitchIso`）
  - [`crates/hoops-config/tests/diag_offense_states.rs`](../crates/hoops-config/tests/diag_offense_states.rs)
  - [`configs/playbooks/spain_pnr.toml`](../configs/playbooks/spain_pnr.toml)
- **现状**：`pnr_read_branch == 5` 仅充当挡拆换防后发起突破的意图标记，而非场上清边单打状态的完整反映；`SwitchIso` 依赖简化清边移动；多数战术配置仍停留在早期阶段数组形式，尚未广泛启用 `CompiledPlayNodeV2`（`PlayActionKindV2`、`PredicateExpr`）图分支能力。
- **修复方向**：在确保回归测试稳定的前提下，将 V2 战术图分支扩展至主战战术集，使 `SelfCoachFrameSidecar.decision_action` 与无球清边站位由统一状态机驱动。

### `ISS-006`：`zone_2_3` 区域轮转盲区与丹佛球队配置冲突

- **位置**：[`crates/hoops-core/src/engine/defense.rs`](../crates/hoops-core/src/engine/defense.rs)（`zone_2_3`）、[`configs/teams/mile_high_hub.toml`](../configs/teams/mile_high_hub.toml)（`closing_lineup_ranks` 与 `possession_platoons`）。
- **现状**：
  1. `zone_2_3` 联防在球进入罚球线高位肘区或短角时，顶弧与底角/中锋协防交接滞后，容易形成高底位真空。
  2. `configs/teams/mile_high_hub.toml` 中，`closing_lineup_ranks = [0, 5, 6, 7, 8]` 同时配置了 `possession_platoons = [[1, 6]]`——第 `6` 顺位同时出现在收官阵容与攻防专职换人组，在末节死球换人逻辑下存在语义冲突。
- **修复方向**：补充 `zone_2_3` 对高位接球人的弱侧/中路收缩与底角补位规则；校验并清理 `closing_lineup_ranks` 与 `possession_platoons` 的交集冲突。

### `ISS-007`：长尾规则实时触发缺失

- **位置**：[`crates/hoops-core/src/engine/rules_commit.rs`](../crates/hoops-core/src/engine/rules_commit.rs)（`VIO_JUMP_BALL` 处理、`clear_path_qualifies`）、[`crates/hoops-core/tests/p2_long_tail_rules.rs`](../crates/hoops-core/tests/p2_long_tail_rules.rs)。
- **现状**：`VIO_JUMP_BALL` 与 `clear_path_qualifies` 虽然有人工状态注入的提交测试，但物理/规则评估链路在常规对局中极少自然生成对应初判。
- **修复方向**：对齐物理争球与快攻包夹/拉人路径的自然触发条件。

### `ISS-008`：真实性校准长期超标项（`3PA%`、`AST%`）与决策中间动作缺失

- **位置**：[`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)（`SCREEN_OPEN_BONUS`、`SCREEN_OPEN_DROP_SHOOTER_BONUS`、`QUICK_LOOK_MAX_PASS_AGE_TICKS`）、[`crates/hoops-audit/src/calibrate.rs`](../crates/hoops-audit/src/calibrate.rs)、[`crates/hoops-audit/src/shot_mix.rs`](../crates/hoops-audit/src/shot_mix.rs)。
- **根因**：
  1. `offense.rs` 的 `quick_look` 仅凭传球时间差就对运球后急停投篮授予 `SCREEN_OPEN_BONUS`（注释已注明若仅限纯接投，虽能把三分降入区间却会把 `FTR`/`TOV`/`PPG` 拉偏）。
  2. 持球进攻候选集中缺少试探步、后撤步、护球转身等中间动作。
  3. 防守 `low-man` 与 `closeout` 目标切换滞后，导致大量被记入“助攻窗口内”的外线空位出手。
- **修复方向**：补足持球中间动作与合法急停/试探，再重构 `quick_look` 与助攻窗口归因条件；禁止靠盲调常量硬凑 [TESTING.md](TESTING.md) 中的标定区间。

### `ISS-009`：`hoops-server` 配额计数器未接通与 WAL 无自动压实

- **位置**：[`crates/hoops-server/src/quota.rs`](../crates/hoops-server/src/quota.rs)（`QuotaTracker.config_cache_pool`）、[`crates/hoops-server/src/routes.rs`](../crates/hoops-server/src/routes.rs)（`/api/v1/health` 返回 `config_cache_used_bytes`）、[`crates/hoops-server/src/wal.rs`](../crates/hoops-server/src/wal.rs)。
- **现状**：
  1. `config_cache_pool` 已初始化并在健康检查暴露，但尚未接入实际缓存写入记账（始终为 `0`）。
  2. `wal_log.bin` 为单文件顺序追加模式，配合 `manifest_a.bin` / `manifest_b.bin` 双清单检查点，进程长期运行只追加不截断/压缩。
- **修复方向**：接入 `config_cache_pool` 记账（或剔除死指标），并按需引入检查点裁剪与 WAL 轮转。

### `ISS-010`：`hoops-cli` 批量审计与自动化寻参边界

- **位置**：[`crates/hoops-cli/src/main.rs`](../crates/hoops-cli/src/main.rs)、[`crates/hoops-audit/src/calibrate.rs`](../crates/hoops-audit/src/calibrate.rs)、[`crates/hoops-audit/src/bisect.rs`](../crates/hoops-audit/src/bisect.rs)。
- **现状**：`calibrate` 仅做固定基准线的只读真实性检查，尚不支持多组参数扰动搜索或自动 `A/B` 对比报告落盘。
- **修复方向**：保持 `calibrate` 作为只读门禁检查；敏感度实验应通过显式 `sweep` 命令或外部脚本隔离运行，并沿用 `assign_split_bucket` 留出集划分规则。

### `ISS-018`：投篮后篮板站位拥堵（E2）

- **位置**：[`crates/hoops-core/src/engine/physics.rs`](../crates/hoops-core/src/engine/physics.rs)（`step_shot_or_rebound_kinematics`）。
- **现状**：投篮飞行期间多名防守者向篮筐前内收、打铁后所有防守者和冲板人追同一点 `ball_xy`，导致限制区内多人拥堵（外围误起跳 E1 已独立修复，仅剩 E2 站位与跨阶段交接）。
- **修复方向**：分离常规卡位目标与真实可争抢路径，通过固定摆位、两联赛多种子限制区实际拥堵、活球收板结果与 50 场真实性校准共同验收。

### `ISS-021`：CCD 停位冻结无关球员

- **位置**：[`run_swept_ccd_step`](../crates/hoops-core/src/physics/mod.rs) 的剩余时间处理。
- **现状**：局部多体接触在子步耗尽未收敛时以当前坐标结束本拍，导致同一拍内非接触的无关球员也停止位移，在极端回合会阻塞正常回场（例如 NBA/77 `court_navigation` 越界时长超限）。
- **修复方向**：独立修复扫掠求解器，保持接触体不穿透与确定性的同时让无关球员继续按自身速度积分，并复验 `court_navigation`、规则、性能预算与 Native/WASM 一致性。
