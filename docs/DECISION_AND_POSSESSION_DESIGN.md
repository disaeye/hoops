# Hoops 决策点解耦与单回合切片改造设计规范

> **状态声明**：本文档保留最初的设计、示例接口与预期验收标准，不是已实现能力清单。Phase 1–3 的实际交付、局部验证和未跑门禁以[交付状态](DECISION_DELIVERY_STATUS.md)为准；当前接口、编码和问题分别见 [ARCHITECTURE.md](ARCHITECTURE.md)、[WIRE_PROTOCOL.md](WIRE_PROTOCOL.md) 和[延期问题账](DECISION_DEFERRED_ISSUES.md)。规则与统计口径以[三口径规范核账](POSSESSION_RULES_AUDIT.md)的版本和适用说明为准。后续实施按[比赛逻辑架构审计](BASKETBALL_LOGIC_ARCHITECTURE_AUDIT.md)的 P0–P2 因果顺序和[过程验收](TESTING.md#比赛过程验收)，不以本文的历史 Phase 顺序自动扩项。

---

## 目标与工程红线

本轮架构改造围绕三条明确且互不混淆的目标展开：

1. **逐调用点建立全量决策台账并收紧感知边界**：先对 `crates/hoops-core` 现有代码做源码级逐调用点核账，区分**“已实现可替换的选择点”**、**“保留在物理/规则/执行层的约束”**与**“引擎尚未执行的未实现能力”**（绝不以预留枚举充数）；同步明确“触发—感知—执行”三层隔离与球员局部感知契约。
2. **解耦已实现的决策点并支持四维可配置切换**：将台账中归属策略层的调用点全部收口至统一纯 Rust 决策接口与 `PolicyRegistry` 注册中心，支持**赛前配置、切片覆写、赛中动态切换、多实现透明替换**。**“替换策略”不改动引擎内核；“新增引擎从未执行过的动作能力”必须独立走完内核执行与规则验证后再开放掩码，不与解耦门禁混为一谈。**
3. **分离回合三口径并实现逐字节可验证的切片恢复与串联**：严格区分**规则控制权**、**精确重演切片边界**与**统计回合口径**（NBA Stats / FIBA / PBPStats），补全检查点连续性与按接受时点切分命令的恢复契约，采用**双轨道哈希验收**保证旧版零回归与新版切片串联逐字节等价（性能与存储开销将在 Phase 2 落地后以实测基准建档，不在改造前写死未实测数字）。

---

## 一、决策调用点台账与感知契约

### 1.1 触发、感知、执行三层分离架构

**球员决策器拿到的是“该球员此刻知道什么”，而不是“引擎此刻知道什么”。** 这比简单的“公开球场 + 己方全队私有”更严格一层——观众能看清全场、教练掌握全队安排，都不代表场上某一名球员能同时拥有全知情报。

| 架构层次 | 允许读取的数据范围 | 职责边界 |
| --- | --- | --- |
| **引擎触发与执行层** | 权威 `GameState`、物理与规则上下文 | 判断合法决策窗口与事件，生成局部感知视图与合法掩码 `ActionMask`；校验动作并执行物理推进、碰撞与裁判裁决 |
| **感知投影层（只读视图）** | 从 `GameState` 按决策主体视角投影生成的只读结构 | • **`CoachObservation`**：公开场况 + **己方全队**私有状态（体能、战术图进度、对位锁、暂停/挑战余量），**严禁读取对手 `active_play_id`、`defense_plans` 或未来 RNG**<br>• **`PlayerObservation`**：**单名球员**私有视角（自身位置/速度/朝向/脚步/体能/犯规 + **明确收到的教练战术与本方角色指派** + 基于自身朝向夹角与距离的可见场况线索 + 最近一次观测记忆）；不可见或超时的信息显式标为 `Unknown` / `Stale` |
| **策略决策层** | 仅限自身 `Observation`、`ActionMask`、已接受的个人意图、`DecisionRng` | 做出动作或跑位决策；**禁止反向读取 `GameState`、对手私有策略或队友未公开的私有计划** |

#### 关键契约细则

1. **防泄密触发契约（Anti-Leak Trigger）**：
   - 触发原因本身绝不泄露对手隐藏意图。例如：进攻人无论是真实投篮起手还是做假动作，防守人收到的触发只叫 **`OpponentShotMotionObserved`**（观察到对手举球/起身），绝不分别触发 `PumpFake` 和 `RealShot`，也不在候选掩码或拒绝码里透传对手私有意图。
   - 反之，对球员可明确感知的客观事实（发球死球、换人上场、球已接到手、身体掩护接触发生），可以直接作为明确触发事件。
2. **用挡拆顺下举例**：
   - 中锋掩护后可以知道：自己的位置、是否感觉到掩护身体接触、持球人启动方向、眼前两步内防守人的反应（是否上提夹击），以及教练开回合布置的战术模板。
   - **他不能直接读取**：对手内部字段 `active_pnr_cov = Blitz`、弱侧协防者下一拍的计算目标点、或底角队友刚产生但尚未移动显露的私有意图。他根据眼前两名防守人同时夹击的可见线索选择 `ShortRoll`；看不清弱侧时先按战术约定走，待下一次可见线索刷新后再调整。跑位解算器仍可用真实坐标处理队友碰撞避让——那是**执行物理约束**，不是给球员提前补发全场情报。
3. **第一版务实边界与兼容隔离（分步验收）**：
   - 第一版**不做精确射线视野、眼动或身高遮挡仿真**；基于现有球员朝向 `facing_rad`、相对距离、明确下达的战术指令以及最近一次观察缓存构建最小可用 `PlayerObservation`。
   - **严格隔离兼容迁移与感知收紧**：当前默认启发式（如 [`evaluate_ball_handler_decision`](../crates/hoops-core/src/engine/offense.rs#L1936) 中使用全队实时位置算全局 `best_pass_all`、[`compute_offense_kinematic_target`](../crates/hoops-core/src/engine/offense.rs#L1162) 直接读取队友下一拍规划坐标 `planned_off_xy`）如果依赖超出单人视角的信息，在解耦初期显式标注并通过独立只读结构 `LegacyCompatView` 接入 `heuristic_v1`，**保证先零回归抽离决策，再在 Phase 3 收紧为严格 `PlayerObservation`（绝不把两件事混在同一个变更里验收）**。
4. **信息隔离不变性验收标准**：
   - 保持某一球员视角下可见场面不变，仅修改对手私有防守方案、对手未显现的战术或未来 RNG 采样序列，该球员收到的**触发事件、`PlayerObservation` 与 `ActionMask` 必须逐字节一致**；只有当对手实际行为在球场上显露出来，观察才允许变化。

---

### 1.2 全量现有代码决策调用点台账（源码级核账）

下表保留 25 条设计索引，方便对照后续槽位。**改造前实际调用点、触发、枚举和内核排除项，以[源码核账](DECISION_CALLSITE_AUDIT.md)为准**；原索引会合并多个调用点，也有尚未实现的策略，不用作覆盖率分母。核账发现的差异[统一登记](DECISION_DEFERRED_ISSUES.md)，不在这一阶段改变行为。

#### A. 教练侧已实现调用点台账（CS-C01 – CS-C10）

| 台账 ID | 源码入口 | 当前真实触发时机 | 决策主体 | 感知契约（当前 vs 收紧目标） | 当前输出 | 执行入口 | 归属决策槽位 / 保留理由 | 验收测试 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `CS-C01` | [`engine/mod.rs#L1165`](../crates/hoops-core/src/engine/mod.rs#L1165) (`pick_initial_play`) | 比赛初始化 tick 0（仅一次） | 双方教练 | 己方 `play_weights` 与战术库 | 初始 `PlayId` | 写入 `GameState.active_play_id` | 归入 **`coach.offense_strategy`** | 初始状态与哈希一致性单测 |
| `CS-C02` | [`offense.rs#L602`](../crates/hoops-core/src/engine/offense.rs#L602) (`start_offensive_possession`) → [`select_offensive_play`](../crates/hoops-core/src/engine/offense.rs#L129) | **当前真实触发点**：跳球获球（`jump_ball.rs#L358`）、发球入场（`mod.rs#L2542`）、飞身/空中拦截（`mod.rs#L3622`）、防板（`mod.rs#L4588`）、传球拦截（`mod.rs#L5720`）、抢断（`offense.rs#L3592`）**同拍立即调用**（注：并非仅在新统计回合开始，例如进攻后普通犯规重新发球也会触发） | 进攻方教练 | `CoachObservation`（公开场况 + 己方 `pending_next_play_id` / `play_weights` / `shot_clock_ds` / ATO 窗） | `(PlayId, play_mirrored, transition_window_ds)` | 写入 `active_play_id`、`play_mirrored`、`play_phase_idx` | 归入 **`coach.offense_strategy`**（保留原真实触发点做零回归迁移） | `SetOffensivePlay` 与 ATO 权重单测 |
| `CS-C03` | [`commands.rs#L1053`](../crates/hoops-core/src/engine/commands.rs#L1053) (`execute_pretick_command`) & [`defense.rs#L347`](../crates/hoops-core/src/engine/defense.rs#L347) | 人工/外部 `PlayerCoachCommand` 到达执行拍 `PreTick` | 对应方教练 | 人工指令流 / 外部 `CoachObservation` | 9 项 `PlayerCoachCommand`（暂停/挑战/换人/选战术/切防/对位锁/节奏紧逼/推进/认输） | `execute_pretick_command` / `apply_defensive_gameplan_patch` | 经 **`HumanOverrideAdapter`** 接入对应教练槽位（`ForfeitMatch` 属管理命令直通内核） | `commands.rs` 与 `server_integration.rs` |
| `CS-C04` | [`defense.rs#L204`](../crates/hoops-core/src/engine/defense.rs#L204) (`assign_team_matchups_for_defense`) | 每次 `start_offensive_possession` 转入防守时 | 防守方教练 | 双方在场 5 人公开身型/位置 + 己方 `gameplan` / `matchup_overrides` / `manual_matchup_lock` | 初始 `[u8; 5]` 对位表 | 写入 `defense_plans[def].matchups` | 归入 **`coach.defense_strategy`**（或独立初始对位子决策） | `m2_tactics_wp.rs` 对位单测 |
| `CS-C05` | [`defense.rs#L313`](../crates/hoops-core/src/engine/defense.rs#L313) (`record_defense_possession_outcome`) | 得分/失误/抢断/防板/罚球结算点 | 防守方教练（自适应） | 对方过去几回合公开投篮结果与己方 `adaptive_coverage` | 更新档拆自适应覆盖计数/偏置 | 写入 `defense_plans[def].adaptive_coverage` | 归入 **`coach.defense_strategy`** | `m2_tactics_wp.rs` 自适应覆盖测试 |
| `CS-C06` | [`rotation.rs#L125`](../crates/hoops-core/src/engine/rotation.rs#L125) → [`plan_ai_substitutions`](../crates/hoops-core/src/rotation/mod.rs#L407) & [`replace_disqualified_player`](../crates/hoops-core/src/engine/rotation.rs#L82) | Stage 2（非 Q1 开场首跳球前的 `Timeout` / `PeriodBreak` / `WhistlePendingCommit` / 合法 `InboundSetup` 窗） | 双方教练 | `CoachObservation`（15 人体能/犯规/FIBA 锁 + 公开即将攻防方） | 最多 5 对换人 `(out_r, in_r, tier)` | [`apply_substitution`](../crates/hoops-core/src/engine/rotation.rs#L13) | 归入 **`coach.rotation`** | `m3_m4_rules_rotation.rs` |
| `CS-C07` | [`engine/mod.rs#L2104`](../crates/hoops-core/src/engine/mod.rs#L2104)（被得分发球前自动暂停） | `InboundSetup` 阶段 `inbound_stage_ticks == 0` 且球未交发球人、`post_made_fg \|\| post_made_last_ft` | 发球方教练 | 比分、对方 `scoring_run_pts`、暂停余量、冷却拍数、窗口权限 | 触发 `CallTimeout` 或无操作 | `enter_timeout_state` | 归入 **`coach.timeout_advance`** | 暂停窗口与冷却单测 |
| `CS-C08` | [`engine/mod.rs#L7394`](../crates/hoops-core/src/engine/mod.rs#L7394) (`step_with_batch_ai`) & `commands.rs#L985` | `PausedInPostWhistle`（裁判挑战窗打开时） | 双方教练 | `ChallengeWindowSnapshotV1`（公开判罚码/比分/时钟/余量，禁读真实误判结果） | Batch 模式目前恒发 `CloseChallengeWindow`（无挑战） | `SystemCommand` / `ChallengeCall` | 归入 **`coach.challenge`** | `p2_long_tail_rules.rs` 挑战窗测试 |
| `CS-C09` | [`rotation.rs#L233`](../crates/hoops-core/src/engine/rotation.rs#L233) → [`update_clutch_coaching_flags`](../crates/hoops-core/src/rotation/mod.rs#L896) & [`engine/mod.rs#L6557`](../crates/hoops-core/src/engine/mod.rs#L6557) | 每拍 Stage 2（末节/加时分差与时钟判断）；活球每拍判断是否开紧逼 | 防守方教练 | 比分差、时钟、进攻时钟、对方加罚状态、静态策略枚举 | `intentional_foul_mode`、`full_press` 布尔标志 | `offense.rs#L1968` 造犯规、`defense.rs` 紧逼 | 归入 **`coach.special_situation`** / **`coach.defense_strategy`** | `m3_m4_rules_rotation.rs` 末节犯规测试 |
| `CS-C10` | [`rules_commit.rs#L892`](../crates/hoops-core/src/engine/rules_commit.rs#L892) / [`L998`](../crates/hoops-core/src/engine/rules_commit.rs#L998) & [`engine/mod.rs#L1269`](../crates/hoops-core/src/engine/mod.rs#L1269) | 技犯/防三秒罚球入队时；开场/加时跳球创建时 | 对应方教练 | 场上 5 人公开名单及己方罚球/身高数据 | 当前硬编码：`slots[0]` 罚球、`slots[4]` 跳球 | 写入 `FtSeriesSpec.shooter_roster_idx` / `JumpBallContext.jumpers` | 归入 **`coach.special_situation`** | 技犯罚球与跳球测试 |

#### B. 球员侧与战术图已实现调用点台账（CS-P01 – CS-P15）

| 台账 ID | 源码入口 | 当前真实触发时机 | 决策主体 | 感知契约（当前 vs 收紧目标） | 当前输出 | 执行入口 | 归属决策槽位 / 保留理由 | 验收测试 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `CS-P01` | [`offense.rs#L1936`](../crates/hoops-core/src/engine/offense.rs#L1936) (`evaluate_ball_handler_decision`) & [`tactics/mod.rs#L249`](../crates/hoops-core/src/tactics/mod.rs#L249) | 活球持球人：常规按 `feet_set_ticks==7` 或之后每 12 拍、篮下 `<=2.45m`、低时钟、合球、`PumpFake` 或三秒紧迫；末节 WP 模式每拍评估 | 持球进攻球员 | **旧实现依赖 `LegacyCompatView`（读全部队友坐标算 `pass_cache`）**；**目标 `PlayerObservation`**：自身脚步/体力 + 朝向内队友线索与近期记忆 + 对位防守距与协防线索 + 教练战术节点；禁读对方防阵 | [`CandidateAction`](../crates/hoops-core/src/tactics/mod.rs#L11) 7 项（含 `Hold`..`PumpFake`） | `offense.rs#L3070+` 状态切换与出手/传球启动 | 归入 **`player.onball_action`**（触发节拍策略可配） | `m1_fsm_physics.rs`, `m2_tactics_wp.rs`, `catch_shoot.rs` |
| `CS-P02` | [`offense.rs#L200`](../crates/hoops-core/src/engine/offense.rs#L200) (`select_pass_kind`) & [`offense.rs#L3353`](../crates/hoops-core/src/engine/offense.rs#L3353) | 持球人选择 `CandidateAction::Pass` 的当拍 | 持球进攻球员 | 持球人与目标队友距离、前方深度、传球走廊最近防守距离、是否 DHO / `FakeDhoKeep` | `PassKind`（`Chest/Bounce/Lob/Outlet/Handoff`）及提前量 | 生成 `PassContext` 发射传球 | 归入 **`player.onball_action`** 的附属选项（传球方式可选覆写，默认几何派生） | `pass_kind.test.mjs`, `m1_fsm_physics.rs` |
| `CS-P03` | [`shot_forms.rs#L29`](../crates/hoops-core/src/engine/shot_forms.rs#L29) (`field_goal_form`) | 持球人选择 `Shoot` 与起跳释放时 | **执行层物理派生**（非玩家策略） | 球员距筐几何、朝向、起跳高度与属性 | `ShotForm`（`Jumper/Layup/Dunk/Floater`） | 设定出手动作与飞行弹道 | **明确保留在执行层**：扣篮/上篮可达性属物理与人体工程约束，不作为策略分支 | `shot_forms.rs` 单测 |
| `CS-P04` | [`offense.rs#L261`](../crates/hoops-core/src/engine/offense.rs#L261) (`update_switch_iso`) & [`play_handoff.rs#L67`](../crates/hoops-core/src/engine/play_handoff.rs#L67) | 持球人每拍观察最近防守人变更；战术阶段切换时（目前硬编码 `"spread_pnr"`） | 持球人阅读（现状散落） | 公开身高差、最近防守人变化、自身是否刚经历掩护、短传出球路线 | `SwitchIsoState`（+0.10 EPV 偏置）与 `PlayHandoffMode`（`Continue/ShortReset/Release`） | 影响 `CS-P01` 候选集与无球目标 | `SwitchIsoState` 公开线索留内核状态，阅读决策收口进 **`player.onball_action`**；`play_handoff` 合入战术协调 | `play_handoff.rs` 单测与 `diag_offense_states.rs` |
| `CS-P05` | [`engine/mod.rs#L5424`](../crates/hoops-core/src/engine/mod.rs#L5424) (`advance_playbook_graph`) & [`L5473`](../crates/hoops-core/src/engine/mod.rs#L5473) (`advance_legacy_playbook_phase`) | 活球前场且非快攻转换窗时每拍 Step 3 | 进攻战术协调器（全队公开场况驱动） | 仅公开场况（`PlayEdgeConditionV2`：时间、掩护就绪、传球完成、公开 `ObservedCoverage`、分离度、防守挤过投影），禁读对手私有计划 | **选定下一节点 `node_id` / `phase_idx`**（多边同时满足时按 `edge.priority` 最小者） | 更新 `play_phase_idx[off]` 与重设节点计时 | **明确补齐**：归入 **`coach.offense_strategy` 的活球战术推进回调**（或专用 `PlayGraphTransitionSelector`），可替换“选下一条边”策略 | `config_tests.rs`, `diag_offense_states.rs` |
| `CS-P06` | [`offense.rs#L475`](../crates/hoops-core/src/engine/offense.rs#L475) (`make_transition_lanes`) & `L552` | 快攻转换窗口开启后首个持球人/传球人确认时锁定 5 跑道 | 进攻战术协调 / 快攻推进规则 | 场上 5 名攻方球员当前位置与预设角色 | `TransitionLanes`（分配 0..=5 号快攻跑道） | `transition_lane_target` 驱动无球快攻落位 | 归入 **`player.offball_movement`**（快攻跑道意图） | `transition_spacing.rs` |
| `CS-P07` | [`engine/mod.rs#L6066`](../crates/hoops-core/src/engine/mod.rs#L6066)（`PassCompleted` 传切）& [`offense.rs#L1162`](../crates/hoops-core/src/engine/offense.rs#L1162) (`compute_offense_kinematic_target`) | 传球完成触发传切；活球每拍计算无球目标（V2 动作 / 顺下 Roll·ShortRoll·Pop·GortatSeal / 空切 / Drive&React / ZoneHighLow / 空间势场） | 无球进攻球员 | **旧实现 `LegacyCompatView` 按槽位顺序读 `planned_off_xy`**；**目标 `PlayerObservation`**：自身战术角色与当前节点指令 + 持球人位置/突破动作 + 对位防守位置 + 掩护状态 | `(tx, ty, PlayerActionState?, tempo, cut_trigger)` | Step 7 运动学 + CCD + 3秒退区保护 | **解耦为两层**：决策选择归入 **`player.offball_movement`**（承诺窗口 + 事件打断），几何/防撞/3秒合规留 **`OffBallLocomotionResolver`** | `diag_offense_states.rs`, `court_navigation.rs` |
| `CS-P08` | [`defense.rs#L750`](../crates/hoops-core/src/engine/defense.rs#L750) (`coordinate_defense`) & [`apply_domino_rotation`](../crates/hoops-core/src/engine/defense.rs#L693) | 活球前场每拍（挡拆覆盖判定、Pre-Switch、Scram-Switch、Peel-Switch、DoubleOnCatch）；传球完成时 Domino 轮转（`mod.rs#L6048`）；突分底角时 X-Out（`offense.rs#L3410`） | 防守球员协同 / 防守规则 | 公开攻防球员位置、掩护接触状态、己方 `gameplan` / `matchups` / `manual_matchup_lock` / `protect_targets` | 动态交换 `matchups`、指派 `low_man_def_pos` / `double_team_def_pos` / `xout_rotator_slot` 与 `active_pnr_cov` | 修改 `defense_plans[def].matchups` 并传入单人站位解算 | 归入 **`player.defense_positioning`**（球队级防阵调度留在 `coach.defense_strategy`，单人执行掩护/换防/协防归球员） | `m2_tactics_wp.rs`, `fix_plan_sg1.rs` |
| `CS-P09` | [`defense.rs#L1397`](../crates/hoops-core/src/engine/defense.rs#L1397) (`compute_defense_kinematic_target`) & [`paint_tap_out_override`](../crates/hoops-core/src/engine/defense.rs#L1303) | 活球每拍计算每名防守人移动目标与行为状态 | 防守球员 | **目标 `PlayerObservation`**：自身对位目标、球位置、协防/轮转指派、眼前掩护人坐标、自身 `paint_timer_ds` | 贴防/Ice/Blitz/Show/Drop/ZoneAnchor/LowMan/HelpTriangle/绕掩护/Closeout 目标与速度 | Step 7 运动学 + CCD + 3秒合规退区 | 站位意图归入 **`player.defense_positioning`**；防三秒紧急避让 `tap_out_exit_target` 作为规则合规护栏留内核 | `defensive_three_seconds.rs` |
| `CS-P10` | [`offense.rs#L3790`](../crates/hoops-core/src/engine/offense.rs#L3790) (`react_to_shot_motion`) | 持球人做 `PumpFake`（`offense.rs#L3125`）或开始 `Shoot` 前摇瞬间 | 最近对位防守球员 | **防泄密触发**：仅统一接收 `OpponentShotMotionObserved`（只含对方朝向/举球可见线索，绝不区分真投或假投） | 当前硬编码：距离和朝向满足即 `ContestJump` 起跳 | 写入 `action_state = ContestJump` 与 `vz_m_s` | 归入 **`player.defense_action`**（`ShotReaction`） | 假投骗跳与投篮干扰单测 |
| `CS-P11` | [`offense.rs#L2280,L3150`](../crates/hoops-core/src/engine/offense.rs#L2280) & [`mod.rs#L5701,L5915`](../crates/hoops-core/src/engine/mod.rs#L5701) | 进攻突破/合球近身接触、传球走廊靠近瞬间 | **当前为被动概率结算**（非主动决策） | 距离、防守人 `Steal` / `gamble_steal`、持球人 `BallHandle` | 通过 `RngPurpose::StealRoll` 掷出抢断/拦截/掏球犯规 | `award_live_steal` / `PassIntercepted` / `FOUL_REACH_COMMON` | **现阶段保留为被动物理风险结算**；若后续实现主动掏球决策再开放 **`player.defense_action`** 掩码 | `m1_fsm_physics.rs` |
| `CS-P12` | [`physics.rs#L990`](../crates/hoops-core/src/engine/physics.rs#L990) (`step_shot_or_rebound_kinematics`) | `ShotInFlight` 飞行中与 `ReboundScramble` 争抢中每拍 | 场上 10 名球员 | 球当前位置与速度（空中飞行段）、自身位置/角色、己方 `orb_crash_count` | 攻方冲板 vs 退防平衡；防方卡位 `BoxOut` vs 追球 | CCD 移动 + 起跳抢板 `ReboundJump` | 归入 **`player.rebound_and_loose`**（先封装现有 `orb_crash_count` 排序与卡位选位逻辑） | `m1_fsm_physics.rs`, `ISS-018` 拥堵场景 |
| `CS-P13` | [`engine/mod.rs#L4455`](../crates/hoops-core/src/engine/mod.rs#L4455)（篮板二次点拨 `u_tip`） | 篮板争抢触球点高度满足空中拨球时 | **当前为随机环境物理判定** | 候选跳抢者位置与随机样本 `u_tip` | 决定控制收板还是随机拨出延续争抢 | `ReboundBounce` | **明确保留在物理/随机结算内核**（非可控战术决策） | 篮板物理单测 |
| `CS-P14` | [`engine/mod.rs#L2052`](../crates/hoops-core/src/engine/mod.rs#L2052) (`step_inbound_setup`) & [`preferred_handler_pos`](../crates/hoops-core/src/engine/offense.rs#L750) | `GamePhase::InboundSetup` 期间 | 发球方球员 + 防守发球人 | 发球点位置、5 秒计数、场上队友摆脱距离与对位防守位置 | 当前固定 `4/3` 号位发球、`preferred_handler_pos` 接球、固定 5 人站位 | 发球传送与进入活球 | 归入 **`player.set_piece`** | 发球 5 秒违例与前场发球测试 |
| `CS-P15` | [`jump_ball.rs#L11`](../crates/hoops-core/src/engine/jump_ball.rs#L11) (`step_jump_ball`) & [`L103`](../crates/hoops-core/src/engine/jump_ball.rs#L103) | `GamePhase::JumpBall` 抛球到最高点瞬间 | 两名跳球员 | 球高度、双方跳球员摸高（拍球方向当前按 `(possession_id + quarter) % 2` 写死） | 跳起触球判定与拍向正/负半边方向 | `JumpBallTapped` 与 `PossessionEstablished` | 跳球成功概率**保留在物理结算**；拍球目标方向归入 **`player.set_piece`** | [`jump_ball.rs`](../crates/hoops-core/tests/jump_ball.rs) |

> **覆盖验收**：设计索引与实际入口按源码核账逐项对照。已实现选择必须有策略归属或内核保留证据；外部命令、规则/物理结算、尚未接通的声明不计作自动决策。实现覆盖率待 Phase 1 验收。

---

### 1.3 未实现决策与动作能力独立清单（Out of Scope for Decoupling）

以下能力当前引擎**尚未实现物理执行路径、规则结算或 AI 决策逻辑**。在架构上预留清晰扩展口，但**绝不将其算作“已完成覆盖”，也不纳入本轮零回归解耦验收**：

| 分类 | 未实现能力清单 | 当前阻塞 / 缺口原因 | 对应已知问题 |
| --- | --- | --- | --- |
| **教练 AI 缺失** | • 活球临场 `force_immediate` 变阵与克制选战术<br>• 动态切换防守体系 `gameplan_id` / 对位锁 / 包夹 / 紧逼<br>• 临场调整 `pace`、`transition_push`、`orb_crash_count`（缺教练指令字段）<br>• AI 主动呼叫死球/活球/险情暂停与 `SetTimeoutAdvance` 推进选择<br>• AI 判罚挑战 / FIBA HCC（`ChallengeCall` / `WithdrawChallenge`）<br>• 技犯 / 防三秒 / 伤退罚球主罚人指派（目前写死 `slots[0]`） | 需新建策略实现（前 5 项已有执行底座；`orb_crash_count` 临场调节与特殊罚球指派需补少量指令/字段） | — |
| **球员未实现动作能力** | • 持球中间动作：`JabStep`（试探步）、`StepBack`（后撤步）、自主 `PostBackdown`（不依赖低位战术节点）<br>• 防守主动交互动作：`AttemptSteal`（主动下手掏球）、`JumpPassLane`（赌博断球线）、连续手-球封盖路径<br>• 篮板/松球动作：`HustleDive`（`PlayerActionState=18`，当前 0 写入）、`Fallen`（`=19`，当前 0 写入）、可控 `TipBall`<br>• 定位球战术动作：罚球末球 `IntentionalMiss`（故意罚丢抢前板）、发球目标动态选择 | **引擎从未执行过这些动作的物理轨迹、身体状态转换与犯规判定**——必须先在内核补全物理与规则测试，才能开放策略 `ActionMask` | `ISS-003`, `ISS-004`, `ISS-008`, `ISS-018` |
| **战术配置采用率** | • 8 套战术中仅 `ato_quick_three.toml` 启用了 V2 图分支，其余 7 套仍为阶段数组 | 属战术数据迁移工作，与接口解耦正交 | `ISS-005` |

---

## 二、动作与跑位分层、掩护四阶段与同队协调

### 2.1 动作（Action）vs 跑位（Movement）正交划分准则

| 维度 | 跑位（Movement / Positioning Intent） | 动作（Action / Skill Interaction） |
| --- | --- | --- |
| **核心本质** | **空间位移动机与路线**：“去哪儿、走哪条路径、什么节奏” | **改变球态或触发身体/规则交互的原子行为** |
| **判定标准** | 持续改变坐标、牵扯防守重心与传球通道，**不直接改变球权/飞行态，也不直接触发身体犯规结算** | 直接触发**球态变化、身体对抗判定、起跳离地、或犯规/违例裁决** |
| **时间特征** | **持续型（0.5s – 2.5s 承诺窗口）**，防止 10 Hz 高频折返抖动；遇高优先级事件可打断重评 | **离散/事件触发型**，具备明确起手、前摇、生效点与恢复期 |
| **典型范围** | • 无球进攻：拉开底角、上提（Lift）、空切/反跑、绕掩护（Curl/Flare）、**接近掩护点、掩护后拆开（Roll/ShortRoll/Pop/Slip/GortatSeal 路线）**、快攻跑道<br>• 持球进攻：突破路线（Drive corridor）<br>• 防守：盯防站位、绕掩护路线（Over/Under/Top-lock）、协防收缩、扑防（Closeout）、联防锚点 | • 持球动作：`Shoot`, `Pass`, `PumpFake`, `Pivot`, `FakeDhoKeep`（及未来开放的 `JabStep`, `StepBack`, `PostBackdown`）<br>• 无球/防守交互动作：`SetScreen`（站定建立掩护）、`SealDefender`（Gortat Seal 侧翼阻挡）、`BoxOut`（篮板卡位）、`ShotReaction`（`HandsUpStayDown` / `ContestJump`）、`ReboundJump`（及未来 `AttemptSteal`, `HustleDive`） |

### 2.2 修正：挡拆掩护四阶段生命周期与顺下（Roll）模型

掩护与顺下不能在“刚建立接触”就过早拆开，真实篮球中必须显式区分 **4 个状态阶段**：

```
[1. 到位前 Approaching] ──(提前拆开 Slip)──────────────────┐
         │ (抵达掩护点并停稳)                                │
         ▼                                                  │
[2. 站定建立 Planted: 动作 SetScreen] ──(非法移动触发犯规)     │
         │ (持球人借掩护启动 或 发生有效掩护阻挡)               │
         ▼                                                  │
[3. 掩护被使用 Engaged / Used]                              │
         │ (持球人突破切过掩护肩位 / 防守人挤过或换防已明朗)     │
         ▼                                                  ▼
[4. 解除拆开 Released: 跑位意图决策 PostScreenBreak]
    ├─ RollToRim   （深顺下直插篮下终结）
    ├─ ShortRoll   （短顺下停肘区/罚球线策应，应对高压延误/夹击）
    ├─ PopOut      （外弹至三分线拉空间）
    ├─ Slip        （阶段 1 未站定即提前切出，破提前换防）
    └─ GortatSeal  （进入禁区侧翼路线，随后转入独立动作 SealDefender 封挡协防人）
```

> **重要纠偏**：
> 1. **禁止复借篮板 `BoxOut` 表达 Gortat Seal**：进攻掩护人在禁区侧翼挡住护筐人的阻挡动作单独定义为 **`SealDefender`**（或延续掩护封挡属性），与投篮后的篮板卡位 **`BoxOut`**（由投篮命中/打铁规则与篮板位置判定驱动）完全隔离，防止污染篮板和犯规逻辑。
> 2. **防泄密顺下决策**：在阶段 4 触发 `PostScreenBreak` 决策时，掩护人只拿到自己的 `PlayerObservation`（自身与持球人/眼前防守人的可见线索），不读取对手私有 `active_pnr_cov`。

---

### 2.3 无球跑位三层模型、同队意图仲裁与零回归隔离

```
┌────────────────────────────────────────────────────────────────────────────┐
│ 第 1 层：单人无球跑位决策器（player.offball_movement）                      │
│   输入：该球员自己的 PlayerObservation（含接收到的战术节点、承诺状态）       │
│   输出：OffBallMoveIntent + 承诺时长 commit_ds（含可选 CustomSpot 扩展）   │
└────────────────────────────────────┬───────────────────────────────────────┘
                                     ▼
┌────────────────────────────────────────────────────────────────────────────┐
│ 第 1.5 层：同队无球意图仲裁器 OffBallIntentArbiter（仅新策略轨道启用）      │
│   职责：汇集同队 4 名无球球员本拍提出的意图与通道：                         │
│   • 检测通道冲突（如中锋正深顺下 RollToRim，弱侧翼同时切向同一禁区通道）    │
│   • 基于场上公开优先级仲裁碰撞方退让或切换次优替代通道（Relocate）          │
│   • **严禁将其他球员未执行的私有意图回发给任何单人的 PlayerObservation**    │
└────────────────────────────────────┬───────────────────────────────────────┘
                                     ▼
┌────────────────────────────────────────────────────────────────────────────┐
│ 第 2 层：内核跑位解算器 OffBallLocomotionResolver（留在内核，稳定复用）      │
│   将仲裁后的语义意图解算为目标坐标 (tx, ty) 与速度节拍；处理到达站定 SetScreen、 │
│   separate_offensive_targets 队友分离、以及进攻三秒超时前合规退出            │
└────────────────────────────────────┬───────────────────────────────────────┘
                                     ▼
┌────────────────────────────────────────────────────────────────────────────┐
│ 第 3 层：物理移动与 CCD 内核（绝不随决策器改动）                             │
│   转向角速度 · 加减速包络 · 界外刹车 · 扫掠碰撞 CCD                          │
└────────────────────────────────────────────────────────────────────────────┘
```

#### 零回归重构的严格隔离

- 在 **Phase 1（默认策略 `heuristic_v1` 零回归迁移）** 中，必须严格保持 [`engine/mod.rs#L6768`](../crates/hoops-core/src/engine/mod.rs#L6768) 现有的**按 `p_pos = 0..5` 顺序逐人更新 `planned_off_xy`** 的执行顺序与逻辑。
- 第 1.5 层的**“同队先各自独立决策 → 再统一仲裁通道”**机制作为新协同管道在 **Phase 3**（收紧感知后）开启，绝不把新仲裁逻辑混入零回归重构里破坏既有哈希链。

---

## 三、回合三口径分离与权威边界判例

### 3.1 必须严格拆分的三个回合口径

不能把 NBA 官方规则、NBA Stats、FIBA 统计手册和 PBPStats 混写成单一概念。三者各自服务不同目的，在架构上分层解耦：

| 口径层 | 依据规范 | 核心定义与用途 |
| --- | --- | --- |
| **A. 规则球队控制权**<br>（`RuleTeamControl`） | [NBA Rule 4 §§XV–XVII](https://official.nba.com/wp-content/uploads/sites/4/2023/10/2023-24-NBA-Season-Official-Playing-Rules.pdf) / FIBA 2024 Art. 14 | **裁判与规则判定专用**。持球/运球/传球或发球可支配时建立控制权；**投篮出手离开手（NBA 触筐或投篮飞行、对方拨球破坏）即失去控制权**。仅用于回场、8/24 秒时钟、抢断/进攻犯规与暂停许可判定。 |
| **B. 精确重演切片边界**<br>（`ReplaySliceBoundary`） | 本项目确定性内核状态机契约 | **测试、门禁与单回合重演专用**。必须落在**下一待执行拍 `next_tick_to_execute`** 且 `cursor == ReadyForPreTick \| GameFinished`（详见第四章）。主推按统计回合终结切分，但受单拍粒度和节间转换约束。 |
| **C. 统计回合计数**<br>（`StatisticalPossession`） | NBA Stats / [FIBA Statisticians' Manual 2024](https://assets.fiba.basketball/image/upload/documents-corporate-fiba-statisticians-manual-2024-v2.pdf) / PBPStats | **数据分析与真实性标定专用**。由引擎产出的结构化旁路日记 `PossessionJournal` 投影计算，按联赛/分析配置显式支持 3 套投影规则：<br>1) **NBA Stats 投影**：常规回合不因 ORB 终结；<br>2) **FIBA 2024 投影**：区分常规完整回合与 §1.2 **Mini-possessions**（如短暂控制易手）；<br>3) **PBPStats 效率投影**：在常规统计回合之上，支持过滤节末剩 `<= 2.0s` 启动且未得分的压哨孤立回合（避免拉偏 ORtg/DRtg）。 |

---

### 3.2 按联赛与规则版本的边界判例表

决定**一次事件是否结束当前统计回合（从而触发下一切片切分）**，必须逐项查实裁决结果，尤其**罚球是否延续原回合取决于裁决最终 `PostFtOutcome` 赋予的下一球权归属方，绝不能一概而论**：

| 赛场事件 | NBA (2023–24) | FIBA (2024) | 切片与统计归属处理 |
| --- | --- | --- | --- |
| **运动战命中（无加罚）** | 回合终结（对手底线发球） | 回合终结（对手底线发球） | 本拍终结当前回合；下一拍进入对手发球的新回合 |
| **And-1（命中 + 加罚）** | 加罚命中 → 终结；加罚不中被防板 → 终结；加罚不中被攻板 → **延续** | 同 NBA | 在当前回合内执行加罚，直到 `PostFtOutcome` 确定易边或被防板时终结 |
| **普通投篮/团队奖罚末罚** | 末罚命中或末罚被防板 → **终结**；末罚不中被攻板 → **延续** | 同 NBA | 同上 |
| **技术犯规罚球**（`TECH_CONDUCT` / `TECH_FLOPPING`） | 1 次罚球后回到**中断点（Point of Interruption）**，**原控球方不变则延续原回合** | 1 次罚球后**按 FIBA Art. 36.3.2 由原被犯规方控制球权或判给对方发球（按规则由 `PostFtOutcome` 决定）**——**若判给对方发球则切分结束原回合** | **统一判定铁律**：不按“是否技犯”硬写死，一律检查 `FtSeriesSpec.on_complete`（`PostFtOutcome`）：**若下一发球/中断恢复方 == 原进攻方则延续；若易边给对方发球则终结原回合** |
| **防守三秒 / 恶意 / 违体 / 清道夫 / 远离球权** | 判罚方罚球后保留球权（`RetainedInbound`）：若原本由犯规方进攻中发生犯规（如 `FOUL_FLAGRANT` 发生于对方进攻球权时），罚毕发球方归被犯规方即易边；若本就归进攻方被恶意犯规，罚毕仍归原进攻方发球则延续 | 违体/取消比赛资格罚毕由被犯规方前场发球 | **统一遵循 `PostFtOutcome` 下一球权方是否易边** |
| **进攻篮板（ORB）** | **延续**同一统计回合（规则控制权曾短暂中断后重建） | **延续**同一统计回合 | 不切切片、不加回合数；记录 `orb_count += 1` |
| **防守篮板（DRB / 死球防守方球队板）** | **终结**进攻方回合，开启防方新回合 | 同 NBA | 终结当前回合（见 4.1 节同拍换权归属说明） |
| **活球/死球失误（含抢断/违例）** | **终结**当前回合 | 同 NBA | 终结当前回合 |
| **暂停（Timeout）** | **延续**（除非在易边发球窗口前由新获球权方叫暂停——此时原回合已在进球/失误瞬间终结） | 同 NBA | 停表拍归属当前控制/发球方所属回合 |
| **非投篮普通防守犯规 / 脚踢球 / 防守破坏出界** | 原攻方继续发球 → **延续** | 同 NBA | 延续同一回合（注：当前 `start_offensive_possession` 会在重新发球入场时运行，属战术重开而非统计新回合） |
| **跳球（非开节，如争球 Held Ball）** | 若跳球方仍由原攻方赢得 → **延续**；若被原守方赢得 → **在跳球易主时终结** | 交替球权箭头发球（`PossessionArrow`）：若归原攻方则延续，归对方则终结 | 在跳球/交替箭头结果确定球权归属时决定延续或终结 |
| **单节 / 加时结束（`PeriodEnded`）** | **立即终结**（压哨球在空中完成结算后终结）；`PeriodBreak`（1 tick）做节间过渡，不计入回合数 | 同 NBA | `end_reason = PeriodEnded`；下节以 `run_period_transition` 衔接 |

### 3.3 跨回合改判修订规范（Challenge / FIBA HCC）

当裁判挑战或 FIBA 赛场评分复核（[`consume_fiba_scoring_reviews`](../crates/hoops-core/src/engine/commands.rs#L985)）触发 [`ScoringEventAmended`](../crates/hoops-core/src/wire_schema_v1/events.rs#L252) 并修改某次历史出手的得分/三分判定（甚至可能在跨小死球或挑战窗后才提交修订）时：
- **禁止回头篡改已经落盘的历史切片帧与二进制事件流**（保证已执行历史与哈希链不可变）。
- 在旁路统计账本 `PossessionJournal` 中新增修订记录 `PossessionStatsAmended { target_official_possession_id, amended_at_tick, pts_delta, new_end_reason, fga_delta, fgm_delta, tpa_delta, tpm_delta, ast_delta }`。所有回合级统计投影（ORtg / DRtg / PlaybookCard / DefenseCard）在聚合时叠加该修订记录，与 [`analytics.rs`](../crates/hoops-output/src/analytics.rs) 现有的 `ScoringEventAmended` 事后修补逻辑保持完全一致。

---

## 四、检查点完整恢复契约、策略切换语义与双轨道哈希验收

### 4.1 完整检查点与逐字节恢复契约

#### 1. 切片边界的精确定义
一个合法切片边界 `SliceBoundary` **有且仅有以下严格前提**：
- 边界指向**下一待执行拍 `next_tick_to_execute == boundary.state.sim_tick`**；
- `boundary.state.cursor` 必须为 `EngineCursor::ReadyForPreTick` 或 `EngineCursor::GameFinished`（**绝不在 `PausedInPostWhistle` 半拍暂停态切分**——挑战窗打开期间先完成 `PostWhistle` 指令并推进 Stage 6c–8 回到 `ReadyForPreTick` 后再判定边界）。

#### 2. 引擎非 `GameState` 字段全量核查表（解决 `from_checkpoint_snapshot` 缺口）

经逐字段核查 [`SimulationEngine`](../crates/hoops-core/src/engine/mod.rs#L1040)，现有 [`capture_checkpoint_snapshot`](../crates/hoops-core/src/engine/mod.rs#L1444) / [`from_checkpoint_snapshot`](../crates/hoops-core/src/engine/mod.rs#L1457) 存在未覆盖的状态，处置规则如下：

| `SimulationEngine` 非 `GameState` 字段 | `ReadyForPreTick` 时是否清零/重写 | 是否影响后续物理、决策或输出帧 | 新版边界恢复契约 |
| --- | --- | --- | --- |
| `transient_target_xy: [(f64, f64); 10]` | **不清零！**（[`engine/mod.rs#L1867`](../crates/hoops-core/src/engine/mod.rs#L1867) 未重置） | **是**：[`frames.rs#L301`](../crates/hoops-core/src/engine/frames.rs#L301) 直接读取它填充 `DebugOverlayFrameV1`；遇到不重算移动目标的暂停拍时，不清零与清零的调试帧字节**不相等** | **必须随 `SliceContinuity` 保存与恢复** |
| `switch_iso: [SwitchIsoState; 2]` | 不清零 | **是**：直接影响持球 EPV、动作掩码和 `pnr_read_branch` | 迁入 `SliceCheckpointV3` 扩展规范状态（纳入新版状态哈希） |
| `loose_pass_target_roster: Option<u8>` | 不清零 | **是**：影响传球散球救回归属与 `PossessionEstablished` 发射 | 迁入 `SliceCheckpointV3` 扩展规范状态（纳入新版状态哈希） |
| `self_coach` / `self_coach_decision_owner` / `self_coach_pnr_cov` | 不清零（仅在失配时清除决策字段） | **是**：决定逐拍发给 `SimSink` 的 45B `SelfCoachFrameSidecar` 字节流 | **必须随 `SliceContinuity` 保存与恢复**，保证 Sidecar 逐字节一致 |
| `transient_epv_centi`、`transient_debug_flags`、`transient_def_rule_idx`、`screen_observations`、`screen_used_this_tick` | **在 `ReadyForPreTick` 全部清零** | 无跨拍残留 | 无需保存，恢复时保持零值 |
| `body_screen_contacts`、`moving_screen_attempt`、`transient_contact_closing_m_s` | **在每拍物理/CCD 阶段入口重置/覆写** | 无跨拍残留 | 无需保存 |

#### 3. 命令重放精确契约（按接受时点，绝不按执行 tick 切）

依据 [`commit_prepared_command`](../crates/hoops-core/src/engine/commands.rs#L497) 与 [`replay_anchored_command`](../crates/hoops-core/src/engine/commands.rs#L544)：
- 任何一条命令在**被引擎接受的瞬间（`enqueued_at_tick`, `enqueued_phase`, `ingress_seq`）**就已经修改了 `next_ingress_seq`、`player/system_commands_accepted_count`、`highest_client_request_id`、`client_dedup_ring`、以及 `command_queue`。
- 提前预约的 `PreTick` 命令（`resolved_tick > enqueued_at_tick`）在等待期间一直躺在 `boundary.state.command_queue` 中；到 `resolved_tick` 时由 Stage 1 出队执行。

因此切片重放强制遵循以下**三条铁律**：
1. **已接受命令绝不重复注入**：凡 `cmd.ingress_seq < boundary.state.next_ingress_seq` 的命令，**已经在边界快照的 `state.command_queue`、去重环和配额计数中**，启动切片时只从快照恢复，严禁再次调用 `replay_anchored_command`。
2. **新命令严格按接受点归片**：切片输入携带的 `commands_to_ingress` **仅包含在本切片覆盖期间新进入系统的命令**（`cmd.ingress_seq >= boundary.state.next_ingress_seq`），并严格按 `(enqueued_at_tick, enqueued_phase, ingress_seq)` 顺序在对应时刻与阶段调用 `replay_anchored_command`（覆盖 `PreTick` 与 `PostWhistle` 两种接受阶段）。
3. **跨切片策略覆写时的未执行预排命令处理**：在同一个未改命令流的确定性重放中，上述规则保证 `next_ingress_seq` 零错位；若在调优测试中主动替换人工命令流，则必须重新锚定或走 `enqueue_command` 验证路径。

#### 4. 换权同拍（Same-Tick Turnover / Rebound）归属与覆写限制（诚实声明）

实查源码确认以下 **5 处换权动作发生在同一拍（Tick `T`）的 Stage 3–5 内，当拍就已调用 `start_offensive_possession`**：
- 活球抢断：[`offense.rs#L3592`](../crates/hoops-core/src/engine/offense.rs#L3592)
- 传球直接拦截：[`engine/mod.rs#L5720`](../crates/hoops-core/src/engine/mod.rs#L5720)
- 投篮空中拦截：[`engine/mod.rs#L3622`](../crates/hoops-core/src/engine/mod.rs#L3622)
- 防守篮板建立控球：[`engine/mod.rs#L4588`](../crates/hoops-core/src/engine/mod.rs#L4588)
- 跳球首次控球：[`jump_ball.rs#L358`](../crates/hoops-core/src/engine/jump_ball.rs#L358)

**明确的工程界限（不夸大承诺）**：
- 因为 Tick `T` 是原子步进，`run_slice` 只支持拍间切片：Tick `T` 归属于**旧回合切片的最后一拍**，新进攻方的下一切片从 **Tick `T+1`** 开始。
- **这意味着**：仅在 Tick `T+1` 入口的切片传入 `policy_override`，**无法改写 Tick `T` 当拍已经执行过的那一次 `start_offensive_possession`（开回合选战术与初始对位）**；`policy_override` 能接管的是 Tick `T+1` 及之后发生的所有决策。
- **工程应对方案**：若测试或调优确实需要覆写换权当拍的选战术，提供明确的两条显式做法，二选一并在文档如实注明：
  1. 从发生换权前 1 拍（Pre-Turnover Slice，或上一拍边界）开始重放该片段并带上新策略；
  2. 在后续可选演进中（非本轮零回归迁移），支持攻方在转换后下拍 `PreTick` 或首次入前场时再按新策略触发重选。

---

### 4.2 双轨道哈希验收（消除新状态与旧哈希的自相矛盾）

当前 [`engine/mod.rs#L1695`](../crates/hoops-core/src/engine/mod.rs#L1695) 直接对 `GameState` 规范小端字节与 `current_tick_events` 字节做 SHA-256。如果一边改动 `GameState` 和事件字节，一边要求“旧哈希逐拍零漂移”，在数学上不可能同时成立。因此拆分为**两条正交、独立验收的轨道**：

| 验收轨道 | 适用阶段 | 状态/事件布局约束 | 哈希验收标准 |
| --- | --- | --- | --- |
| **轨道 A：零回归解耦基线** | Phase 1（仅做已有决策点逻辑抽取） | **严禁修改 `GameState` 冻结字段与 `GameRecordEventV1` 线协议**：`ActiveMoveIntent` 等新特性暂不写入主 `GameState`；仅用旧字段驱动 `heuristic_v1` | 与改造前基线相比，NBA & FIBA 全场跑完后的**每一拍 `state_hash`、`event_hash`、`rolling_hash`（Native 与 `wasm32`）100% 逐位一致** |
| **轨道 B：新版切片串联等价** | Phase 2（切片与多口径回合落地） | 启用版本化检查点扩展 **`SliceCheckpointV3`**（含 `switch_iso`、`loose_pass_target_roster`、`ActiveMoveIntent`）与旁路 **`PossessionJournal`**（记录统计回合起止与改判，**不污染 `GameRecordEventV1` 线协议事件哈希**） | 在**同一新版内核与配置**下，验证 **“连续整场跑完 ≡ 通过切片循环跑完”** 的公开帧、调试帧、45B Sidecar、事件流及**新版状态/事件/滚动哈希链 100% 逐字节等价** |

---

### 4.3 12 策略槽位、四维可切换与精确生命周期契约

#### 1. 12 个拟定策略槽位（按源码核账验收调用点）

- **教练层（6 槽）**：`coach.offense_strategy` (`CS-C01, C02, P05`)、`coach.defense_strategy` (`CS-C04, C05, C09紧逼`)、`coach.rotation` (`CS-C06`)、`coach.timeout_advance` (`CS-C07`)、`coach.challenge` (`CS-C08`)、`coach.special_situation` (`CS-C09关键犯规, C10`)，人工指令统一通过 `HumanOverrideAdapter` (`CS-C03`) 融合。
- **球员层（6 槽）**：`player.onball_action` (`CS-P01, P02, P04`)、`player.offball_movement` (`CS-P06, P07`)、`player.defense_positioning` (`CS-P08, P09`)、`player.defense_action` (`CS-P10`)、`player.rebound_and_loose` (`CS-P12`)、`player.set_piece` (`CS-P14, P15`)。
- *(注：当前尚未实现的扩展动作在台账 §1.3 单列，不纳入现阶段“已覆盖”统计。)*

#### 2. 四维可切换机制

1. **赛前配置 / Profile 切换**：`configs/policies/<profile>.toml` 支持四级继承覆写（`global_default -> team_default -> decision_point -> player_id / slot`）。
2. **切片级切换**：`run_slice` 接收可选 `policy_override`，在指定切片内覆写部分或全部槽位。
3. **赛中运行时切换**：通过确定性控制指令 `SwitchPolicyBinding { side, point_id, target_ref }` 在死球或回合边界切换绑定（如人工 ↔ AI 托管、策略 A ↔ 策略 B）。
4. **实现形态透明切换**：所有策略均通过 `PolicyRegistry` 按字符串 ID（如 `heuristic_v1`、`scripted`、参数变体或新实现 `onball_v2`）注册与解析，**非法 ID、槽位不匹配或越界参数直接报错拒绝，绝不静默回落**。

#### 3. 策略生命周期与切换仲裁精确契约（纠偏：`restore` ≠ `reset` ≠ `switch`）

不再把所有场景混塞进一个 `on_possession_reset`，严格拆分为 **3 个独立语义方法**：

| 场景 | 调用方法 | 行为契约 |
| --- | --- | --- |
| **① 从切片/检查点恢复原局** | `restore_policy_state(&[u8])` | **恢复原策略当时序列化的私有记忆**（若有），确保恢复后推演与连续运行完全一致；**绝不重置清空记忆** |
| **② 进入新统计回合 / 新战术阶段** | `on_possession_boundary(ctx)` | 通知策略回合切换（按需清理单回合缓存） |
| **③ 切换为另一个新策略实例** | `on_policy_activated(ctx)` | 仅初始化新切入的策略实例，**绝不清空 `GameState` 中已接受的 `ActiveMoveIntent` 承诺或已在前摇/飞行中的动作** |

**补充三条切换护栏：**
- **默认无状态原则**：本期内建策略（包括 `heuristic_v1`）**默认全部设计为无状态**（所有跨拍状态全部存于 `GameState`）；若未来确实需要有状态策略，必须显式实现确定性的 `snapshot_policy_state() -> Vec<u8>` 与 `restore_policy_state(&[u8])`，随 `SliceBoundary` 一起持久化。
- **确定性生效时序**：运行时切换指令 `SwitchPolicyBinding` 作为预排命令在 `resolved_tick` 的 **Stage 1 最先原子生效**，之后再执行同拍其他 `PreTick` 人工命令；人工命令通过 `HumanOverrideAdapter` 优先于任何 AI 策略；**切换策略绑定不会清除 `command_queue` 中已接受未到期的历史人工命令**。
- **实际生效版本审计**：在旁路审计日志记录 `PolicyBindingApplied { tick, side, point_id, policy_id, params_hash }`，任何一拍实际生效的策略版本均 100% 可回溯验证。

---

## 五、切片接口契约与离线工具链

```rust
/// 切片输入边界 ≡ 上一切片输出边界
#[derive(Debug, Clone, PartialEq)]
pub struct SliceBoundary {
    pub schema_version: u16,
    pub init_spec_sha256: [u8; 32],
    pub policy_binding_sha256: [u8; 32],

    /// 精确恢复锚点：边界永远位于下一待执行拍的 ReadyForPreTick（或 GameFinished）
    pub next_tick_to_execute: u32,
    pub quarter: u8,
    pub game_clock_ds: u16,
    pub official_possession_id: u32,
    pub offense_side: Option<CommandSide>,

    /// 1. 完整核心状态（SliceCheckpointV3 含 switch_iso, loose_pass_target_roster, ActiveMoveIntent 等）
    pub state: GameState,
    /// 2. 保证调试帧与 Sidecar 逐字节一致的连续性状态（显式包含 transient_target_xy[10] 与 self_coach_carry）
    pub slice_continuity: SliceContinuity,
    /// 3. 有状态策略的可选确定性快照（无状态策略为空）
    pub policy_state_snapshots: BTreeMap<(u8, DecisionPointId), Vec<u8>>,

    /// 4. 哈希链锚点
    pub state_hash: [u8; 32],
    pub prev_rolling_hash: [u8; 32],
}

/// 待在切片执行期间新注入的命令条目（严格按接受时点排序）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngressRecordAtAccept {
    pub accepted_at_tick: u32,
    pub accepted_phase: CommandPhase, // PreTick 或 PostWhistle
    pub anchored: AnchoredCommand,    // 必满足 anchored.ingress_seq >= boundary.state.next_ingress_seq
}

pub struct SliceRunInput<'a> {
    pub init_spec: &'a MatchInitSpecV2,
    pub boundary: SliceBoundary,
    /// 仅包含本切片期间新被接受的命令，按 (accepted_at_tick, accepted_phase, ingress_seq) 有序
    pub commands_to_ingress: Vec<IngressRecordAtAccept>,
    /// 可选：单切片覆写策略（不改变 boundary.state.command_queue 中已接受指令）
    pub policy_override: Option<PolicyBundle>,
}

pub struct SliceRunOutput {
    pub start_tick: u32,
    pub end_tick: u32,                    // next_tick_to_execute of next_boundary
    pub official_possession_id: u32,
    pub stop_reason: SliceStopReason,     // PossessionEnded | PeriodEnded | GameOver
    pub next_boundary: SliceBoundary,

    pub public_frames: Vec<PublicFrameV1>,
    pub debug_frames: Vec<DebugOverlayFrameV1>,
    pub self_coach_frames: [Vec<SelfCoachFrameSidecar>; 2],
    pub events: Vec<GameRecordEventV1>,
    pub tick_hashes: Vec<(u32, [u8; 32], [u8; 32], [u8; 32])>,
    pub journal_entries: Vec<PossessionJournalEntry>, // 旁路统计回合记录与改判修订
}

/// 从边界执行一个切片（遇到权威回合结束、节末或完赛，在回到 ReadyForPreTick 后停止）
pub fn run_slice(input: SliceRunInput<'_>) -> Result<SliceRunOutput, SliceRunError>;

/// 执行两节之间的 1-tick 节间转换（PeriodBreak，不计入统计回合）
pub fn run_period_transition(
    init_spec: &MatchInitSpecV2,
    boundary: SliceBoundary,
    commands_to_ingress: &[IngressRecordAtAccept],
) -> Result<SliceRunOutput, SliceRunError>;
```

### 工具链与门禁落地

- **`hoops-output` 新增 `.hpsx`（整场切片索引归档）与 `.hslice`（自包含单回合用例）**：保存压缩后的 `SliceBoundary`、按接受时点切分的 `commands_to_ingress`、以及旁路 `PossessionJournal`。实际文件体积与单回合重放耗时将在 Phase 2 实测后写入基准报告。
- **`hoops-cli` 新增子命令**：
  - `slice-export`：导出整场 `.hpsx` 或指定回合 `.hslice`；
  - `slice-replay --possession <k> [--policy <toml>]`：单回合重放与策略热切换；
  - `slice-diff`：批量对比两份策略配置在同一批切片上的表现（共享起点和种子，CRN 配对减方差）；
  - `verify-chain`：自动化执行“首尾字节咬合 + 串联 ≡ 整场逐字节一致 + 孤立重演等价”三项门禁校验。
- **`hoops-audit` Golden `.hslice` 回归集**：固化典型问题回合用于秒级单元测试与修复验证。

---

## 六、分期实施计划（解耦与新增能力严格分离）

| 阶段 | 核心交付内容 | 涉及 Crate | 门禁与完成标准（严格对应） |
| --- | --- | --- | --- |
| **Phase 1：零回归决策解耦基线（轨道 A）** | 1. 按[源码核账](DECISION_CALLSITE_AUDIT.md)逐项抽离已实现的可替换选择，接入拟定的 12 槽位策略 Trait + `PolicyRegistry`；<br>2. 默认策略 `heuristic_v1`（通过显式标注的 `LegacyCompatView` 保持原有输入、槽位顺序执行与采样序列，**不修改 `GameState` 冻结字段与 `GameRecordEventV1`**）；<br>3. `hoops-config` 实现 `configs/policies/*.toml` 四级配置与运行时 `SwitchPolicyBinding` 切换契约 | `hoops-core`, `hoops-config`, `configs/policies/` | 1. **轨道 A 门禁**：全槽位挂 `heuristic_v1` 时，NBA & FIBA Native/WASM **旧版哈希逐拍 100% 零漂移**；<br>2. **台账验收**：按源码逐调用点验证策略映射、外部命令处理或内核保留理由；<br>3. **切换验收**：赛前/切片/赛中/多实现切换与 `scripted` 注入单测通过 |
| **Phase 2：完整检查点、三口径回合与切片串联（轨道 B）** | 1. 实现 `SliceContinuity`（含 `transient_target_xy`、`self_coach_carry`）与版本化 `SliceCheckpointV3`（纳入 `switch_iso`、`loose_pass_target_roster`）；<br>2. 实现按接受时点重放命令的 `run_slice` / `run_period_transition`；<br>3. 实现旁路 `PossessionJournal`（支持 NBA Stats / FIBA 2024 / PBPStats 三种投影 + `PossessionStatsAmended` 跨回合改判修订）；<br>4. 落地 `.hpsx`/`.hslice` 与 `hoops-cli slice-* / verify-chain` | `hoops-core`, `hoops-output`, `hoops-cli`, `hoops-audit` | 1. **轨道 B 门禁**：新版引擎内 NBA & FIBA 多种子（含人工 `PreTick`/`PostWhistle` 命令、挑战、加时）**整场连续 ≡ 切片串联逐字节等价**；<br>2. **孤立重演验收**：任意切片脱离整场独立运行逐字节一致；<br>3. 实测并记录 `.hpsx` 体积与单回合重放耗时基准 |
| **Phase 3：收紧球员局部感知与同队无球意图仲裁** | 1. 将球员策略视角从 `LegacyCompatView` 迁至严格 `PlayerObservation`（含统一防泄密触发 `OpponentShotMotionObserved` 与阶段四态掩护）；<br>2. 在独立协同轨道实现 `ActiveMoveIntent` + 第 1.5 层 `OffBallIntentArbiter` + 第 2 层 `OffBallLocomotionResolver`；<br>3. 迁移或新写纯局部感知策略替代旧全局依赖策略 | `hoops-core`, `configs/policies/` | 1. **信息隔离不变性单测**：只改对手私有策略或未来 RNG，该球员的 `Trigger` / `PlayerObservation` / `ActionMask` 逐字节不变；<br>2. 保持 `heuristic_v1` 兼容轨迹与新感知轨迹可配置对比 |
| **Phase 4：独立特性迭代（补齐未实现动作与新能力）** | 按“**先补内核物理与规则验证 → 再开放掩码与策略**”的原则分项立项，互不捆绑：<br>• 补齐 AI 挑战、AI 暂停推进、动态切防与特殊罚球选人；<br>• 补齐主动抢断/断球线与连续手-球封盖路径（`ISS-003`/`ISS-004`）；<br>• 补齐持球试探步/后撤步（`ISS-008`）、松球扑抢/卡位优化（`ISS-018`）；<br>• 按需扩展 `hoops-server` / [`whatif.rs`](../crates/hoops-server/src/whatif.rs) / `viewer/` 单回合回放 UI 及同步更新 `docs/` | 按单议题独立修改对应模块 | 每项先过物理/规则/L1–L3 真实性标定与 Golden `.hslice` 回归，再通过 `scripts/verify_docs.mjs` 与 `scripts/check.sh` |
