# 代码侧已固化问题与技术负债账本

> 记录经源码与运行基线核实的代码问题、设计断层、占位逻辑及真实性校准偏差，防止上下文切换或长期迭代中遗漏。
> 能力级北极星与垂直切片规划见 [BASKETBALL_CAPABILITIES.md](BASKETBALL_CAPABILITIES.md)；修复完成后请更新对应条目状态。

## 总览

| ID | 领域 | 摘要 | 状态 |
| --- | --- | --- | --- |
| `ISS-001` | 引擎/争球 | 合法接触后拨球，实际控制才启动进攻；保留 NBA/FIBA 不同重启规则 | Fixed |
| `ISS-002` | 遥测/战报 | `PassKind` 保留既有编码，手递手 `5` 在事件、解码及中文战报一致，历史 `4` 保留 | Fixed |
| `ISS-003` | 物理/防守 | 抢断极低（`0.20/场`），缺持球压迫剥球、无球拨球与松球追抢 | Open |
| `ISS-004` | 物理/投篮 | 封盖与篮筐物理耦合不足、扣篮/上篮/底角三分弹道同质化、缺进攻干扰球路径 | Open |
| `ISS-005` | 战术/配置 | `pnr_read_branch` 语义窄化、`SwitchIso` 依赖清边启发、战术图谱 V2 尚未广泛启用 | Open |
| `ISS-006` | 防守/阵容 | `zone_2_3` 高低位轮转缺失；`mile_high_hub.toml` 末节阵容与攻防换人配对冲突 | Open |
| `ISS-007` | 规则/事件 | `VIO_JUMP_BALL` 与 `clear_path_qualifies` 缺少活球实时触发；`PossessionEstablished` 重复发射 | Open |
| `ISS-008` | 校准/决策 | NBA 50 场 `3PA` 与 `AST%` 超出上限；接投固定 10 拍、持球缺试探/后撤等中间动作 | Open |
| `ISS-009` | 服务端/存储 | `QuotaTracker.config_cache_pool` 零写入且单文件 `wal_log.bin` 无压实归档 | Open |
| `ISS-010` | 工具链/命令行 | 校验基准与高级自动调参需求分离，缺独立的成对回归调参工作流边界 | Open |
| `ISS-011` | 规则/罚球 | 卡位槽位 \|y\|=2.70 m 在限制区外，轻体重占位球员被判离位 → 双方同时违例 → 每次末罚变中圈争球且命中被取消 | Fixed |
| `ISS-012` | 规则/三秒 | 持球与无球在限制区内停滞、目标分离与避让拉回区内致大量进攻三秒（根因见 `ROOT_CAUSE_ISS-012.md`） | Fixed |
| `ISS-013` | 记录/事件 | 接球脱手后由目标回收走争板路径，重发同 `possession_id` 的 `PossessionEstablished(trig=4)` 且缺 `PassCompleted` | Fixed |
| `ISS-014` | 动作/节奏 | 接球余速被误作主动运球，令合格接投在常规决策节拍下延迟到 10 拍 | Fixed |
| `ISS-015` | 规则/回场 | 传球飞行擦中线提前置 `ball_in_frontcourt`、近中线 `Drive corridor=3` 倒退与末节 `endgame_wp` 传回后场致 `VIO_BACKCOURT` | Fixed |
| `ISS-016` | 呈现/UI | 球场 `Arch` 后缀、基础胶囊避让、死球/得分提示、长传插值、Sidecar 排版与播放竞态的首轮修复 | Fixed（剩余问题见 `ISS-017`） |
| `ISS-017` | 呈现/复盘 | 离散帧和 Sidecar 错拍/决策串台、客队传球候选丢弃、标签互遮、得分 FX 与播放时间同步修复（V1–V4） | Fixed |
| `ISS-018` | 物理/篮板 | E1 外围误起跳已修；E2 投篮后防守卡位目标过度集中，移至后续专项 | Open（E2） |
| `ISS-019` | 战术/导航 | E3 后场推进拖车与跑道锁定、E4 掩护生命周期与 `spread_pnr` 阶段交接已修复 | Fixed |
| `ISS-020` | 输出/战报 | 投失出界按同拍团队篮板及裁决链叙述，不把通用出界事件归为射手个人违例 | Fixed |
| `ISS-021` | 物理/CCD | 未收敛的局部约束会冻结全场位移，延误无关球员回场 | Open |

---

## 详细条目

### `ISS-001`：跳球/争球物理路径脚本化与球权矢量化不足

- **位置**：[`crates/hoops-core/src/engine/jump_ball.rs`](../crates/hoops-core/src/engine/jump_ball.rs)；旧行为见 [BASKETBALL_CAPABILITIES.md](BASKETBALL_CAPABILITIES.md) 附录 A。
- **修复**：只在最高点之后由能够够到球的跳球者拨球；随后是双方均可争抢的自由球，不再向预设后卫传球。拨球启动比赛钟，实际控制才确认球权、启动进攻钟；NBA 加时与 FIBA 交替球权分别沿用既有规则。证据见 [录像复盘计划](FILMROOM_FIX_PLAN.md)。

### `ISS-002`：`pass_kind` 编码映射在核心、审计与战报间不一致

- **位置**：
  - [`crates/hoops-core/src/physics/pass.rs`](../crates/hoops-core/src/physics/pass.rs)（`CHEST=0`, `BOUNCE=1`, `LOB=2`, `OUTLET=3`, `HANDOFF=5`）
  - [`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)（`select_pass_kind`、`PassReleased` 构造）
  - [`crates/hoops-audit/src/shot_mix.rs`](../crates/hoops-audit/src/shot_mix.rs)（`PASS_KIND_NAMES`）
  - [`crates/hoops-output/src/pbp_zh.rs`](../crates/hoops-output/src/pbp_zh.rs)
- **修复**：共享 `PassKind` 定义现行击地 `1`、手递手 `5`。生成事件沿用传球上下文的类型，不把手递手伪装成胸前直传；Rust 和 Viewer 解码器接受 `5`。`4` 只保留历史读取，战报不再猜成界外发球，审计保留既有 `kind4` 键。早期写为 `1` 的递手事件无法事后辨识，原档不重编号。当前改动不证明递手接触，战术执行另验。

### `ISS-003`：抢断事件极稀少与松球争抢路径缺失

- **位置**：[`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)（`award_live_steal`）、[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（`step_live_ball`）；基准数据见下文校准基线（`506008c` 场均抢断 `0.20`，seed 42 复盘全场 0 抢断）。
- **现状**：目前抢断主要依赖合球瞬间剥球与传球走廊直接拦截，缺少正常运球压迫下的掏球/切球、无球贴防抢前/绕前拨球（deflection→loose ball），且松球滚动出界前周边防守人很少产生追抢动作（seed 42 复盘中 14 次出界有 10 次为 `Loose` 滚出且最后触球在 12 拍前）。
- **修复方向**：对应 [BASKETBALL_CAPABILITIES.md](BASKETBALL_CAPABILITIES.md) 纵切 3 & 4：增加手部拨球接触模型与 `Deflection -> Loose -> Scramble` 过渡状态，区分合法切球与打手犯规，对松球激活无球球员的追抢目标。

### `ISS-004`：投篮封盖判定、弹道区分与进攻干扰球路径问题

- **位置**：[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（`step_shot_in_flight`）、[`crates/hoops-core/src/engine/shot_forms.rs`](../crates/hoops-core/src/engine/shot_forms.rs)、[`crates/hoops-core/src/physics/shot.rs`](../crates/hoops-core/src/physics/shot.rs)；实证见 [BASKETBALL_CAPABILITIES.md](BASKETBALL_CAPABILITIES.md) 附录 A 与 [FILMROOM_FIX_PLAN.md](FILMROOM_FIX_PLAN.md) E8。
- **现状**：
  1. 封盖缺少完整的防守人起跳高度—臂展手部轨迹与球飞行轨线在亚拍上的几何交集验证；`506008c` 50 场平均封盖仅 `1.5–1.65`/场。
  2. E8 已拆出 `shot_forms.rs` 与 `launch_field_goal`，按释放位置/净空校验扣篮与短板打板上篮弹道；但底角三分打铁弹筐分布与常规投篮框碰撞模板仍未关闭。
  3. 防守干扰球/goaltending 存在部分路径，但进攻方干扰球（offensive basket interference）实时触发机制不完整。
- **修复方向**：对应纵切 3：补全连续手-球空间扫描替代粗粒度封盖抽签，对称补全攻防两端的圆柱体干扰球判定，并继续完善底角三分弹道。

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
  1. `VIO_JUMP_BALL` 与 `clear_path_qualifies` 虽然在 `p2_long_tail_rules.rs` 中通过人工状态注入测试了提交路径，但物理/规则评估链路在常规对局中极少自然生成对应初判。
  2. 接球脱手回收重复发射 `PossessionEstablished(trig=4)` 的子问题已于 `ISS-013`（`7b507b9`）修复；此处仅保留第 1 项活球实时触发缺口。
- **修复方向**：对齐物理争球与快攻包夹/拉人路径的自然触发条件。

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

- **状态**：Fixed（`7b507b9`）。
- **位置**：[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（`step_free_throws` 槽位坐标 `free_throw_lane_slot_y`）、[`crates/hoops-core/src/physics/mod.rs`](../crates/hoops-core/src/physics/mod.rs)（`lane_space_contains` 槽位带判定）。
- **修复与验证**：将卡位槽位移到限制区内侧并用槽位带判定合法占位，不再按体重半径误判轻体重球员离位；`seed 7` 全场跳球 **19 → 2**、罚球命中率 **55.9% → 84.6%**，测试 `light_players_in_free_throw_lane_slots_are_not_violators` 通过。

### `ISS-012`：进攻三秒「正在离区」与持球/无球离区路径修复

- **状态**：Fixed（2026-12-01）。
- **位置**：[`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)（`evaluate_ball_handler_decision` 禁区耗时惩罚与决策即时触发、`nearest_paint_exit_target`、`separate_offensive_targets` 与 `enforce_offensive_separation` 的 `must_exit_paint` 优先保护）；[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（`step_player_kinematics_and_ccd` 纳入非强行突分的持球人与无球退区目标，并禁止下游 `avoid_x/y` 把退区目标拉回限制区）。
- **验证对照**（`filmroom_scan.mjs` 全场实测）：`seed 42` `VIO_OFF_3S` **19 → 0**、`seed 7` `VIO_OFF_3S` **17 → 0**；`court_navigation` 与 `m1_fsm_physics::ball_handler_in_paint_early_in_shot_clock_clears_before_three_seconds` 通过。

### `ISS-013`：接球脱手回收重复发射回合事件

- **状态**：Fixed（`7b507b9`）。
- **位置**：[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（`step_rebound_scramble` 结算处、`loose_pass_target_roster`）。
- **修复与验证**：进攻方重获控制（进攻篮板或救回散球）不再重发同 `possession_id` 的 `PossessionEstablished`；救回者正是传球目标时发射 `PassCompleted{bobbled_recovered: 1}`。`seed 42` 事件/唯一回合 **253/197 → 209/209**、`seed 7` **287/236 → 223/223**，`trigger_kind: 4` 不再出现（测试 `fix_plan_sg1.rs`）。

### `ISS-014`：接球误运球与接投延迟

- **状态**：Fixed（2026-12-01）。
- **位置**：[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（接球检查与持球移动）、[`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)（决策节拍、投篮准备与 `shot_windup_for`）。
- **修复与验证**：只为已经站稳且符合接球高度、朝向和防守距离的球员保持快投姿态；移动接球者继续调整，而不是因余速启动运球。保留正常决策节拍和原生前摇。NBA/FIBA 固定摆位由 10 拍缩至 9 拍且无误运球；两赛制各 50 场校准无新增越界。参见 [录像复盘修复方案](FILMROOM_FIX_PLAN.md) E5。

### `ISS-015`：传球擦中线误吹回场、近中线回撤运球与末节回传后场

- **状态**：Fixed（2026-12-01）。
- **位置**：[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（移除传球飞行阶段擦过中线即提前置 `ball_in_frontcourt = true` 的逻辑；前场持球人在 `compute_offense_kinematic_target` 返回处与 `NavigationVelocity::for_player` 启用中线前场边界）；[`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)（禁止 `ox * attack_dir < 4.5` 时发起后撤运球 `Drive { corridor: 3 }`；末节 `endgame_wp` 过滤回传后场或未回场/边线危险目标）；[`crates/hoops-output/src/pbp_zh.rs`](../crates/hoops-output/src/pbp_zh.rs)（非抢断 `RuleCode::NONE` 失误改为渲染“传球/丢球失误”）。
- **验证对照**：`seed 7` `VIO_BACKCOURT` **3 → 0**、`seed 42` 维持 **0**；`m1_fsm_physics::backcourt_to_frontcourt_pass_grazing_midcourt_does_not_flip_frontcourt_before_catch` 通过。

### `ISS-016`：Web 控制台画面渲染与回放交互修复

- **状态**：Fixed（2026-12-01）。
- **位置**：[`viewer/renderer.js`](../viewer/renderer.js)、[`viewer/app.js`](../viewer/app.js)、[`viewer/styles.css`](../viewer/styles.css)。
- **修复内容**：剥离球员展示名末尾 `Arch` 后缀以恢复球场真实姓氏；改为“圆点先绘 + 二遍碰撞避让排布胶囊标签”缓解篮下互遮；补足鸣哨/挑战冻结与进球飘字反馈并放宽长传插值门限至 `22 m`；修复 `#tick-slider` 80 ms 防抖覆盖点击播放的竞态，并为 `.sidecar-grid` 增加纵向排版及己方无球过期提示。

### `ISS-017`：观战/战术叠层同步、标签布局、动效与标签映射（V1–V4）

- **状态**：Fixed（2026-12-01）。
- **位置**：[`viewer/app.js`](../viewer/app.js)、[`viewer/renderer.js`](../viewer/renderer.js)、[`viewer/codec.js`](../viewer/codec.js)、[`viewer/replay-state.js`](../viewer/replay-state.js)、[`viewer/court-labels.js`](../viewer/court-labels.js)、[`viewer/playback-fx.js`](../viewer/playback-fx.js)、[`viewer/motion-projection.js`](../viewer/motion-projection.js)、[`viewer/defense-labels.js`](../viewer/defense-labels.js)、[`viewer/display-name.js`](../viewer/display-name.js)、[`crates/hoops-core/src/wire_schema_v1/sidecar.rs`](../crates/hoops-core/src/wire_schema_v1/sidecar.rs)。
- **修复内容**：V1 统一单拍离散采样与持球决策绑定（修复 45 B `SCD1` 跨持球人串台与客队全场槽候选丢失）；V2 统一球场胶囊标签避让、`drawTextPill` 与按 `roster_idx` 隔离轨迹；V3 得分动效前景绘制/播放时间轴同步及离地视觉映射；V4 覆盖 9 个防守规则 HUD 标签、展示层去 `Arch` 与 `PassKind` 编码统一。详见 [FILMROOM_FIX_PLAN.md](FILMROOM_FIX_PLAN.md) 与 [FILMROOM_REGRESSION.md](FILMROOM_REGRESSION.md)。

### `ISS-018`：外围误跳抢（E1）与投篮后篮板站位拥堵（E2）

- **状态**：Open（E1 Fixed；E2 移至后续专项）。
- **位置**：[`crates/hoops-core/src/engine/physics.rs`](../crates/hoops-core/src/engine/physics.rs)（`step_shot_or_rebound_kinematics`）。
- **说明**：E1 已分离 `dist_to_nav_target` 与真实可触球距，修复距球 5–7 m 外围平衡点误起跳；E2 投篮飞行与打铁后防守卡位/冲板拥堵经多轮对照均未通过实际拥堵验收，候选已撤出并归档至 `target/filmroom/rebound-spacing/`，详见 [FILMROOM_FIX_PLAN.md](FILMROOM_FIX_PLAN.md) E2 与 [FILMROOM_REGRESSION.md](FILMROOM_REGRESSION.md)。

### `ISS-019`：后场推进落位交接（E3）与掩护生命周期/阶段交接（E4）

- **状态**：Fixed（2026-12-01）。
- **位置**：[`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)、[`crates/hoops-core/src/engine/screens.rs`](../crates/hoops-core/src/engine/screens.rs)、[`crates/hoops-core/src/engine/play_handoff.rs`](../crates/hoops-core/src/engine/play_handoff.rs)、[`crates/hoops-core/src/wire_schema_v1/state.rs`](../crates/hoops-core/src/wire_schema_v1/state.rs)（`TransitionLanes` / `TRL1`）。
- **修复内容**：E3 锁定快攻跑道并保留常规推进接应点与半场入场交接；E4 统一掩护站稳/接触/受益人使用生命周期（移动掩护不再误画成站稳，邻居不计接触），并修复 `spread_pnr` 阶段切换无条件把持球人拉回无球锚点的问题。详见 [FILMROOM_FIX_PLAN.md](FILMROOM_FIX_PLAN.md) E3/E4。

### `ISS-020`：失投出界中文战报归因语义（E6）

- **状态**：Fixed（2026-12-01）。
- **位置**：[`crates/hoops-output/src/pbp_zh.rs`](../crates/hoops-output/src/pbp_zh.rs)（`PbpZhContext`）、[`crates/hoops-cli/src/main.rs`](../crates/hoops-cli/src/main.rs)、[`crates/hoops-server/src/live_actor.rs`](../crates/hoops-server/src/live_actor.rs)、[`crates/hoops-server/src/batch_scheduler.rs`](../crates/hoops-server/src/batch_scheduler.rs)、[`crates/hoops-server/src/whatif.rs`](../crates/hoops-server/src/whatif.rs)。
- **修复内容**：按同拍防守死球团队篮板 + `VIO_OOB` 及 `ruling_id` 裁决链渲染“投篮不中，球出界；……获团队篮板并发球”，单条缺失上下文时保守渲染“球出界”，不把 `offender_roster_idx` 误归为个人违例。

### `ISS-021`：CCD 停位冻结无关球员（独立于 E2）

- **位置**：[`run_swept_ccd_step`](../crates/hoops-core/src/physics/mod.rs) 的剩余时间处理。未收敛时以当前坐标结束本拍，非接触球员也不再位移。
- **复现**：NBA seed 42（湾区传切 vs 波士顿五外）第 22428–22430 拍的争板；`target/filmroom/rebound-spacing/reproduce-ccd-freeze.rs` 以两名相切队友和一名无关球员复现，后者每拍位移约 0.559 m→0。NBA seed 77（波士顿五外 vs 高原中枢）第 11679–11706 拍的活球越界停留也有同类症状；回场目标已经在界内，11684–11706 拍所有球员坐标不动，第 11707 拍恢复。当前版本与此前已验收二进制的该场公开流逐字节相同；CCD 探针开关的公开帧、Debug、哈希一致。证据见 `target/filmroom/deviation-review/navigation-ccd.txt`。
- **后续验收**：独立修复求解器；在两段同状态重放和三人摆位验证无关球员持续积分、接触体不穿透，并复验原 `court_navigation` 20 拍上限、规则、热路径及 Native/WASM 确定性。不修改站位参数或放宽阈值来规避。
