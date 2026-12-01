# 代码侧已固化问题与技术负债账本

> 记录经源码与运行基线核实的代码问题、设计断层、占位逻辑及真实性校准偏差，防止上下文切换或长期迭代中遗漏。
> 能力级北极星与垂直切片规划见 [BASKETBALL_CAPABILITIES.md](BASKETBALL_CAPABILITIES.md)；修复完成后请更新对应条目状态。

## 总览

| ID | 领域 | 摘要 | 状态 |
| --- | --- | --- | --- |
| `ISS-001` | 引擎/争球 | 跳球仍是评级加权抽签+直线飞向预设接球人，跳球者落地无争抢 | Open |
| `ISS-002` | 物理/遥测 | `PassKind` 编码在核心、审计与中文战报间存在断层（`HANDOFF=5`，槽位 `4` 空缺） | Open |
| `ISS-003` | 物理/防守 | 抢断极低（`0.20/场`），缺持球压迫剥球、无球拨球与松球追抢 | Open |
| `ISS-004` | 物理/投篮 | 封盖与篮筐物理耦合不足、扣篮/上篮/底角三分弹道同质化、缺进攻干扰球路径 | Open |
| `ISS-005` | 战术/配置 | `pnr_read_branch` 语义窄化、`SwitchIso` 依赖清边启发、战术图谱 V2 尚未广泛启用 | Open |
| `ISS-006` | 防守/阵容 | `zone_2_3` 高低位轮转缺失；`mile_high_hub.toml` 末节阵容与攻防换人配对冲突 | Open |
| `ISS-007` | 规则/事件 | `VIO_JUMP_BALL` 与 `clear_path_qualifies` 缺少活球实时触发；`PossessionEstablished` 重复发射 | Open |
| `ISS-008` | 校准/决策 | NBA 50 场 `3PA` 与 `AST%` 超出上限；接投固定 10 拍、持球缺试探/后撤等中间动作 | Open |
| `ISS-009` | 服务端/存储 | `QuotaTracker.config_cache_pool` 零写入且单文件 `wal_log.bin` 无压实归档 | Open |
| `ISS-010` | 工具链/命令行 | 校验基准与高级自动调参需求分离，缺独立的成对回归调参工作流边界 | Open |
| `ISS-011` | 规则/罚球 | 卡位槽位 \|y\|=2.70 m 在限制区外，轻体重占位球员被判离位 → 双方同时违例 → 每次末罚变中圈争球且命中被取消 | Fixed |
| `ISS-012` | 规则/三秒 | 「正在离区」判据对无球慢跑绕圈无效，无球球员在限制区内 29–37 拍后被吹进攻三秒；根因未定位，试做补丁已回退 | Open |
| `ISS-013` | 记录/事件 | 接球脱手后由目标回收走争板路径，重发同 `possession_id` 的 `PossessionEstablished(trig=4)` 且缺 `PassCompleted` | Fixed |
| `ISS-014` | 动作/节奏 | 接球→出手被 7 拍决策节拍与固定前摇量化为 10 拍（Catch 4 拍 + dribble 1 拍 + windup 3 拍） | Open |

---

## 详细条目

### `ISS-001`：跳球/争球物理路径脚本化与球权矢量化不足

- **位置**：[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（`step_jump_ball`、`step_live_ball` 拨球飞行分支）；实证见 [BASKETBALL_CAPABILITIES.md](BASKETBALL_CAPABILITIES.md) 附录 A（seed 42 全场 3 次跳球）。
- **现状**：开场/加时跳球按能力权重抽签决定拨球胜方，随后球沿预设直线飞向预设接球人并直接进入 `Held`，跳球者落地后不参与拨球区实时争抢；争球规则虽存在 `VIO_JUMP_BALL` 等枚举与 `PeriodStarted.arrow_side`，但真实物理争抢未闭环。
- **修复方向**：对应 [BASKETBALL_CAPABILITIES.md](BASKETBALL_CAPABILITIES.md) 纵切 1：让起跳高度、触球时机与拨球方向产生真实抛物线/自由球状态，跳球者与周围球员基于位置与反应参与接球或松球争抢，明确球权交替箭头（`possession_arrow`）在开球与所有争球回合后的翻转提交点。

### `ISS-002`：`pass_kind` 编码映射在核心、审计与战报间不一致

- **位置**：
  - [`crates/hoops-core/src/physics/pass.rs`](../crates/hoops-core/src/physics/pass.rs)（`CHEST=0`, `BOUNCE=1`, `LOB=2`, `OUTLET=3`, `HANDOFF=5`）
  - [`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)（`select_pass_kind`、`PassReleased` 构造）
  - [`crates/hoops-audit/src/shot_mix.rs`](../crates/hoops-audit/src/shot_mix.rs)（`PASS_KIND_NAMES`）
  - [`crates/hoops-output/src/pbp_zh.rs`](../crates/hoops-output/src/pbp_zh.rs)
- **现状**：`pass.rs` 跳过编码 `4` 并把手递手定义为 `HANDOFF=5`；而审计层 `shot_mix` 与中文战报按连续索引或默认回退处理，导致 `HANDOFF` 类型统计/文案脱节或退化为未知分类。
- **修复方向**：将传球类型收敛为 `wire_schema_v1/enums.rs` 共享枚举或统一常量表，显式定义 `4` 的用途或让 `shot_mix` 与 `pbp_zh` 严格按同源映射解码，并补全手递手传球遥测与战报测试。

### `ISS-003`：抢断事件极稀少与松球争抢路径缺失

- **位置**：[`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)（`award_live_steal`）、[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（`step_live_ball`）；基准数据见下文校准基线（`506008c` 场均抢断 `0.20`，seed 42 复盘全场 0 抢断）。
- **现状**：目前抢断主要依赖合球瞬间剥球与传球走廊直接拦截，缺少正常运球压迫下的掏球/切球、无球贴防抢前/绕前拨球（deflection→loose ball），且松球滚动出界前周边防守人很少产生追抢动作（seed 42 复盘中 14 次出界有 10 次为 `Loose` 滚出且最后触球在 12 拍前）。
- **修复方向**：对应 [BASKETBALL_CAPABILITIES.md](BASKETBALL_CAPABILITIES.md) 纵切 3 & 4：增加手部拨球接触模型与 `Deflection -> Loose -> Scramble` 过渡状态，区分合法切球与打手犯规，对松球激活无球球员的追抢目标。

### `ISS-004`：投篮封盖判定、弹道区分与进攻干扰球路径问题

- **位置**：[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（`step_shot_in_flight`）；实证见 [BASKETBALL_CAPABILITIES.md](BASKETBALL_CAPABILITIES.md) 附录 A。
- **现状**：
  1. 封盖缺少完整的防守人起跳高度—臂展手部轨迹与球飞行轨线在亚拍上的几何交集验证；`506008c` 50 场平均封盖仅 `1.5–1.65`/场。
  2. `launch_velocity` 与框碰撞模板对扣篮/上篮/底角三分区分不足：seed 42 复盘中 11 次扣篮仅中 4（包含 3.1 m 空位扣篮弹筐 8 拍 `RimOut`），10 次底角三分打铁全部落在 `rim_touched=1, class=3`。
  3. 防守干扰球/goaltending 存在部分路径，但进攻方干扰球（offensive basket interference）实时触发机制不完整。
- **修复方向**：对应纵切 3：按出手类型区分出手点高度、倾角与扣篮直接扣进路径；建立连续手-球空间扫描替代粗粒度封盖抽签，并对称补全攻防两端的圆柱体干扰球判定。

### `ISS-005`：`pnr_read_branch` 标记语义过窄、`SwitchIso` 启发式与 V2 战术图采用率低

- **位置**：
  - [`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)（`pnr_read_branch` 写入点 `1/2/5`、`SwitchIso`）
  - [`crates/hoops-config/tests/diag_offense_states.rs`](../crates/hoops-config/tests/diag_offense_states.rs)
  - [`configs/playbooks/spain_pnr.toml`](../configs/playbooks/spain_pnr.toml)
- **现状**：`pnr_read_branch == 5` 仅充当挡拆换防后发起突破的意图标记，而非场上真正拉开单打清边状态的完整反映；`SwitchIso` 依赖简化的清边移动；现有战术配置文件大多停留在早期阶段数组形式，尚未充分利用 `CompiledPlayNodeV2`（`PlayActionKindV2`、`PredicateExpr`）图分支能力。
- **修复方向**：在确保回归测试稳定的前提下，将 V2 战术图分支扩展至主战战术集，让 `SelfCoachFrameSidecar.decision_action` 与场上无球清边站位由统一状态机驱动，消除只写不消化的诊断标志位。

### `ISS-006`：`zone_2_3` 区域轮转盲区与丹佛球队配置冲突

- **位置**：[`crates/hoops-core/src/engine/defense.rs`](../crates/hoops-core/src/engine/defense.rs)（`zone_2_3`）、[`configs/teams/mile_high_hub.toml`](../configs/teams/mile_high_hub.toml)（L27 与 L31）。
- **现状**：
  1. `zone_2_3` 联防在球进入罚球线高位肘区或短角时，顶弧与底角/中锋协防交接滞后，容易形成高底位真空。
  2. `configs/teams/mile_high_hub.toml` 中，`closing_lineup_ranks = [0, 5, 6, 7, 8]` 同时又配置了 `possession_platoons = [[1, 6]]`——第 `6` 顺位球员同时出现在常规收官五人组和攻防专职换人组，在末节死球换人逻辑下存在语义冲突。
- **修复方向**：补充 `zone_2_3` 对高位接球人的弱侧/中路收缩与底角补位规则；清理或显式校验配置中 `closing_lineup_ranks` 与 `possession_platoons` 的交集约束，避免互相覆盖。

### `ISS-007`：长尾规则实时触发缺失与 `PossessionEstablished` 重复事件

- **位置**：[`crates/hoops-core/src/engine/rules_commit.rs`](../crates/hoops-core/src/engine/rules_commit.rs)（`VIO_JUMP_BALL` 处理、L178 `clear_path_qualifies`）、[`crates/hoops-core/tests/p2_long_tail_rules.rs`](../crates/hoops-core/tests/p2_long_tail_rules.rs)；实证见 [BASKETBALL_CAPABILITIES.md](BASKETBALL_CAPABILITIES.md) 附录 A。
- **现状**：
  1. `VIO_JUMP_BALL` 与 `clear_path_qualifies` 虽然在 `p2_long_tail_rules.rs` 中通过人工状态注测试了提交路径，但物理/规则评估链路在常规对局中极少自然生成对应初判。
  2. seed 42 复盘中观察到 `PossessionEstablished` 全场发射 `253` 次而实际进攻回合仅 `197` 个（防守篮板后首次接球会使用同 `possession_id` 复发 `trig=4`）。
- **修复方向**：对齐物理争球与快攻包夹/拉人路径的自然触发条件；审计 `PossessionEstablished` 发射点，区分“回合建立”与“球权控制人转移”，避免复发破坏回合计数统计。

### `ISS-008`：真实性校准长期超标项（`3PA%`、`AST%`）与决策中间动作缺失

- **位置**：[`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)（L343–L348 `SCREEN_OPEN_BONUS = 0.30`、`SCREEN_OPEN_DROP_SHOOTER_BONUS = 0.36`、`QUICK_LOOK_MAX_PASS_AGE_TICKS = 14`）、[`crates/hoops-audit/src/calibrate.rs`](../crates/hoops-audit/src/calibrate.rs)、[`crates/hoops-audit/src/shot_mix.rs`](../crates/hoops-audit/src/shot_mix.rs)。
- **最新基线实测（`506008c`，NBA 50 场，目标区间见 `calibrate.rs`）**：
  - `avg_tpa_share`：`0.4374`（贴近上限 `0.4400`；上一导航轮次快照 `707693a` 为 `0.4486` 超标红）
  - `ast_pct`：`0.7468`（显著高于上限 `0.6600`；`707693a` 为 `0.7517`）
  - 抢断约 `0.20`/场，封盖约 `1.5–1.65`/场；seed 42 单场持球违例 `VIO_OFF_3S` 17 次（含 7 次持球人原地运球 3 秒）、74/253 回合零出手、`接球 → 三分` 74 次中有 47 次固定 10 拍。
- **根因**：
  1. `offense.rs` 的 `quick_look` 仅凭传球时间差就对运球后的急停投篮也授予 `SCREEN_OPEN_BONUS`（注释已注明若仅限纯接投，虽能把三分降入区间却会把 `FTR`/`TOV`/`PPG` 拉偏）。
  2. 持球进攻候选集中缺少试探步、后撤步、护球转身等中间动作，且接球到出手使用固定节奏延迟替代动作过程。
  3. 防守 `low-man` 与 `closeout` 目标在接球前切换滞后，导致大量被记入“助攻窗口内”的强行空位外线出手。
- **修复方向**：按 [BASKETBALL_CAPABILITIES.md](BASKETBALL_CAPABILITIES.md) 纵切 2 与纵切 3 联动解决：先补足持球中间动作和合法急停/试探，再重构 `quick_look` 与助攻窗口归因条件，禁止靠盲调常量硬凑区间。

### `ISS-009`：`hoops-server` 配额计数器未接通与 WAL 无自动压实

- **位置**：[`crates/hoops-server/src/quota.rs`](../crates/hoops-server/src/quota.rs)（`QuotaTracker.config_cache_pool`）、[`crates/hoops-server/src/routes.rs`](../crates/hoops-server/src/routes.rs)（L187 `/health` 返回 `config_cache_used_bytes`）、[`crates/hoops-server/src/wal.rs`](../crates/hoops-server/src/wal.rs)。
- **现状**：
  1. `config_cache_pool` 被初始化并在 `/health` 暴露，但目前没有缓存写入路径向该配额池申请/释放配额（永远返回 `0`）。
  2. `wal_log.bin` 为单文件顺序追加模式，配合 `manifest_a.bin` / `manifest_b.bin` 双 JSON 清单检查点；进程长期运行只追加不截断/压缩。
- **修复方向**：短期可将缓存配置实际纳入 `config_cache_pool` 记账（或剔除死字段并移除虚假监控指标）；若后续演进为长驻服务，引入固定周期检查点裁剪与 WAL 轮转。

### `ISS-010`：`hoops-cli` 批量审计与自动化寻参边界

- **位置**：[`crates/hoops-cli/src/main.rs`](../crates/hoops-cli/src/main.rs)、[`crates/hoops-audit/src/calibrate.rs`](../crates/hoops-audit/src/calibrate.rs)、[`crates/hoops-audit/src/bisect.rs`](../crates/hoops-audit/src/bisect.rs)。
- **现状**：`hoops-cli` 已具备 `run`、`trace-hashes`、`bisect`、`lint`、`audit`、`calibrate`、`bench` 子命令，其中 `calibrate` 仅做固定基准线的真实性检查，尚不支持多组参数扰动搜索或自动 `A/B` 对比报告落盘。
- **修复方向**：保持 `calibrate` 作为只读门禁检查（避免用过拟合搜参掩盖引擎因果缺陷）；若需做敏感度实验，可在外部脚本或新增显式 `sweep` 子命令中隔离运行，并严格沿用 `assign_split_bucket` 留出验证集划分规则。

---

### `ISS-011`：罚球卡位几何导致末罚必为争球

- **位置**：[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（`step_free_throws` Stage 0 槽位坐标 `y = ±2.70`；`free_throw_lane_offenders` 用 `footprint_intersects_paint` 判占位合法性）。
- **现状**：限制区半宽 2.4384 m，槽位中心离边缘 0.2616 m；`collision_radius_m = (0.24 + (weight−75)·0.0014).clamp(0.22, 0.42)`，体重 < 95 kg 的球员足迹不与限制区相交，被判「离开槽位」。两队各有此类球员时 `double_violation` 成立 → `ResumeJumpBall`，且 `made` 被 `offense_violation` 取消。种子 7 全场 17/17 末罚→跳球，罚球命中率因此虚低到 55.9%。
- **修复方向**：见 [FIX_PLAN.md](FIX_PLAN.md) ISS-011——槽位移到限制区内侧并用槽位矩形判定。

### `ISS-012`：进攻三秒「正在离区」与无球跑位缺口

- **状态**：Open；根因定位部分完成，完整目标振荡来源待定位；本报告没有引擎改动。
- **位置**：[`crates/hoops-core/src/engine/rules_commit.rs`](../crates/hoops-core/src/engine/rules_commit.rs)（`check_paint_clocks` footprint 计时/速度 grace）；[`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)（`compute_offense_kinematic_target` 的 drive/cut/spacing 目标）；[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（个人计划、队友目标分离、运动执行）。
- **证据**：种子 7 的 18 次进攻三秒里只有 3 次 offender 是当拍持球人；种子 42 第 3996 拍 Jrue (#0) 无球三秒。该拍先前目标已在区外，但队友目标分离修改有效目标；第 3992 拍与 Jokic (#19) CCD 接触把离区速度从 `(-0.608,-3.716)` m/s 改为 `(0.459,0.425)`，paint timer 27→28、grace 5→4，随后 grace 用尽而足迹仍在区内。`handler_is_driving` 时 `compute_drive_and_react_relocation` 明确会给距筐 <3.8 m 的无球球员 dunker-spot 目标，且早返回绕过调用点较晚的 paint-timer exit override。
- **未定位**：其余回合里目标在 dunker spot、底角、spacing 之间切换的完整触发链，以及碰撞后的重规划/队友分离分别造成多少三秒。根因定位报告见 [`ROOT_CAUSE_ISS-012.md`](ROOT_CAUSE_ISS-012.md)。
- **下一步**：先经用户确认根因报告，再写可审阅的详细设计；不调 grace 常数、不以坐标夹制代替动作。


### `ISS-013`：接球脱手回收重复发射回合事件

- **位置**：[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（`step_rebound_scramble` 的 `PossessionEstablished{trigger_kind:4}` 发射点，`no_rebound_stat` 分支）。
- **现状**：传球在接球时变为松球、由目标球员回收，走争板路径发出同 `possession_id` 的第二个 `PossessionEstablished`，且该次接球没有 `PassCompleted`。种子 42：253 次事件 / 197 回合；种子 7：287 / 236。
- **修复方向**：见 [FIX_PLAN.md](FIX_PLAN.md) ISS-007 第 2 点——区分「回合建立」与「回合内控制人转移」。

### `ISS-014`：接球→出手固定 10 拍

- **位置**：[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（`Catch` 态固定 4 拍）、[`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)（`shot_windup_for`、决策节拍）。
- **现状**：种子 42 的 74 次接投三分里 47 次 lag 恰为 10 拍；节奏由节拍与前摇常数决定而非球员动作。
- **修复方向**：见 [FIX_PLAN.md](FIX_PLAN.md) ISS-008 第 2 点——传球离手时预计算接投意图，前摇随球员节奏。
