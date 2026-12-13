# 篮球决策涌现：基于当前引擎实现的设计与落地路线

> 状态：设计提案，未实现。  
> 代码基线：`d498045`。  
> 目的：从当前 `hoops-core` 的真实执行路径出发，定义“避免硬编码球员决策逻辑”的工程含义、目标结构、阶段门禁和可检验行为。本文不把待验证的生理常数、战术阈值或启发式权重描述为篮球事实。

## 1. 核心决策

项目应继续保留规则裁决、确定性物理、可插拔策略和回放状态等现有底座，但把行为研发的中心从“增加更多动作 if/else”转向：

> **球员只能依据其可获得的信息，在规则许可且物理可行的行动中，评估短期与后续结果；行动提交后，物理、对手与队友响应共同改变下一拍局面。**

“决策涌现”不等于禁止一切分支，也不等于只用一个无结构的学习模型。规则资格、状态机、解析器、裁判条件和数值保护本来就需要明确代码分支。需要避免的是：**在球员意图选择路径中，直接写死“遇到某覆盖就突破”“准备掩护就等待”“某距离就投篮”等剧情式决策。**

目标是将策略结果由可审计的通用机制产生，而不是把决定藏进一个更大、更难解释的评分函数中。

## 2. 现有实现事实：不是目录推断

以下是基于 `d498045` 实际源代码路径的核查；行号可能随改动变化，符号及调用链才是定位依据。

### 2.1 单拍实际控制流

`SimulationEngine::step()` 处理活球的 `step_live_ball()` 之后，进入 `run_stage8()` 完成每拍哈希及输出。活球路径在 `crates/hoops-core/src/engine/mod.rs` 的实际顺序为：

```text
advance_shot_phase_before_vertical
→ step_player_vertical_kinematics
→ advance_clocks_sub_ds
→ 可能因比赛钟/进攻钟到期提前返回
→ loose-ball / pass-flight 等特殊路径可能提前返回
→ step_live_tactical_coordinator
→ step_player_kinematics_and_ccd
   └─ CCD 后 observe_screen_tick
→ commit_pending_play_phase
→ update_grounded_oob_tracking
→ step_live_ball_owner_rules_and_decision
   └─ evaluate_ball_handler_decision
→ run_stage8
   └─ RNG 计数器清零后，计算 state / event / rolling hashes
```

因此，掩护观察在持球决策之前发生；在该次持球决策中使用 `observe_screen_tick` 更新结果不等于读取未来。但阶段提交处于两者之间：阶段切换可能让之前的掩护配对失效，决策入口必须按当前球权、角色绑定和活动阶段重新验证。场钟到期、传球飞行和 loose-ball 等提前路径不会经过常规的全部步骤，不能假定每拍都会观测掩护。

### 2.2 当前持球人不是“无状态地每拍自由选动作”

`legal_actions_for_holder` 位于 `crates/hoops-core/src/tactics/mod.rs`。它依据脚步/运球状态过滤合法候选，再由 `evaluate_ball_handler_decision` 构建估值与请求 `OnBallAction` policy。当前候选主要包括 `Hold`、`Pass`、`Shoot`、`Drive`、`Pivot`、`FollowPlay`、`PumpFake`；`Dribbling` 状态下没有普通 Pivot/Fake 候选。这是规则资格掩码，不是“七个动作都对任意球员合法”。

普通 EPV 路径在 `score_regular_epv_actions` 逐候选计算估值，之后经 `decision::PolicyProfile` 选择已绑定策略；默认策略兼容路径可调用 `select_scored_on_ball`。终局 WP 有另一套 `score_endgame_wp_actions`。因此，任何新估值功能都必须盘点普通 EPV、终局 WP、注册 policy 与 LegacyCompat 的边界，不能只改一个评分函数就认为全引擎已采用新决策。

### 2.3 已经存在的非篮球型偏置，必须先审计而非继续叠加

普通 EPV 中能直接观察到若干特定候选修正，例如：

- 长时钟且未就绪掩护时，对某些突破候选减分；掩护 ready/used 后按覆盖类型给突破加分；
- 近篮、油漆区计时、转换阶段、三分区域分别对投篮/突破增加固定项；
- 传球价值中依照掩护覆盖、切入标签和活动 drive 给某些目标固定加值；
- 普通 `Hold` 价值与 `set_play_rhythm` 的较大者绑定。

这些修正并不自动错误：有些可能是为纠正原始模型缺项而加的策略先验。但它们是**硬编码在估值中的行为偏置**，必须登记为可消融的模型项，说明使用的观测、适用人群、量纲、依据和独立验证；不能再不经归因地层层堆叠。

另外，`execute_handler_drive` 不是只提交一个“Drive 意图”：它会检查 double-dribble，按持球人/防守人属性与 gamble 倾向抽取 strip/reach 风险，设置 `Drive` 状态，并按 corridor、screen readiness、PnR coverage 直接生成初速度和目标。此处包含执行模型及分支策略。未来应逐步拆清二者，但不能为了“无硬编码”而把规则/物理必须有的分支删掉。

### 2.4 防守策略是规则执行逻辑与选择逻辑的混合体

`engine/defense.rs::coordinate_defense` 根据配置覆盖类型、角色、球员属性、接触和当前状态，提交换防/预换防/scram/peel 等决策；`compute_defense_kinematic_target` 则按 Drop、Blitz、Switch、帮助责任等生成防守位置目标。它既包含明确的方案语义，也包含条件分支与几何启发式。

改进重点不是消灭这类代码，而是将“教练方案允许什么、球员看见什么、球员当前承诺什么、物理上如何执行”拆开。覆盖类型决定责任集合；它不应瞬间保证球员抵达位置，也不应让持球人直接读取全队隐藏防守方案后获得 perfect read。

### 2.5 当前空间和估值并非未来能力模型

持球防守压力主要基于当前距离；投篮 EPV 的 `c_geom` 主要由当前位置到防守人的距离推导；`EpvEvaluator::epv_shoot_at` 目前存在固定 `is_catch_and_shoot: true` 的调用语义；`epv_hold` 已包含一段持球 horizon 内的失窃风险和剩余 shot-clock 折减。将其直接作为另一个等待风险计算的“存活分支”会发生风险双计。

因此，未来可达性不是在现有分值上加一个 `advantage_bonus`。首先要明确预测的动作、动作耗时、所用信息、成功后续状态和风险时间窗；否则只是引入新的难以归因的 heuristic。

### 2.6 承诺与回放能力已经存在，应优先复用

`EngineIntentState` 已包括 `hold_commitments`、`follow_play_carry`、`decision_owner`、switch-iso 等连续意图；严格无球策略拥有 `MoveCommitment`。`SliceCheckpointV3` 位于 `crates/hoops-core/src/engine/checkpoint.rs`，可支撑拍间状态恢复及 What-if 分叉。

这些设施说明项目已经具备表达“选择后维持意图、被事件打断后重评估”的基础。新增方案应先回答现有 commitment 为什么不够，而不是默认再建一套状态机。

## 3. “避免硬编码决策”的严格定义

### 3.1 应该避免的硬编码

以下模式应列为策略逻辑债务：

```text
若 defense == Drop，则 Drive 加 0.26
若 ticks < 2，则不许走某条路线
若 shot_clock < 常数，则无条件 Shoot
若 target 是 Cutter，则 Pass 加固定常数
若 play 名称等于 spread_pnr，则执行特例
```

特别危险的情形包括：

1. 以离散标签替代真实状态，但没有几何、时间和不确定性基础；
2. 在 EPV 或 WP 值上加固定分，直接规定某动作偏好；
3. 同一篮球事实同时进入多个 bonuses，形成重复计分；
4. 政策 selector 和动作执行器各自硬编码一套策略；
5. 优势检测使用全局状态，动作执行却没有对应的可行性检验；
6. 只为命中目标统计而定向改变动作概率。

### 3.2 合法且不可避免的显式逻辑

以下逻辑不应被误称为要消灭的 hard coding：

- 规则资格与裁决（走步、二次运球、时钟、出界）；
- 固定时间步、碰撞与球轨迹数值求解；
- 资源、安全范围和格式校验；
- 战术配置声明的职责约束；
- 候选生成中的明确前提；
- 在可读配置/数据驱动规则下的状态转移。

验收标准不是“源码中没有 if”。验收标准是：**动作选择不能由与比赛局面无关的特例分支决定；每个行为偏好必须来自明确的目标、观测、能力、风险或教练策略。**

### 3.3 通用决策模型的最小定义

对于决策者 `i`、决策时刻 `t`、局部观测 `o_i(t)` 和合法候选 `a`：

```text
candidates = legal_and_feasible_actions(o_i, authoritative_rules, execution_model)
Q(a) = expected_return(a | o_i, model, policy, uncertainty)
a* = sample_or_select(Q, player_style, randomness)
commit(a*) until complete, invalidated, or explicit re-evaluation boundary
```

只有 `legal_and_feasible_actions` 可检查资格与不可执行条件；`player_style` 影响同价值候选的选择，不得使非法动作合法。`Q(a)` 必须计算明确的动作持续时间、过程风险和后续状态，不能将每个决策当成同一拍内瞬时的终局比较。

推荐先实现**可解释的确定性有限视野预测与候选评估**，而非直接引入深度 RL。关键是候选值来自共同的执行和回报语义，并且能用切片重放解释差异。

## 4. 目标设计：分开的权限与共享的因果语义

延续现有 PIM/PSM 分层，增加清楚的“谁有权做什么”合同。

| 子系统 | 权威输入 | 输出 | 明确禁止 |
|---|---|---|---|
| 规则与资格 (`rules`, legality) | authoritative GameState、RuleSet | 合法性/裁决 | 评价哪个选择更聪明 |
| 物理 (`physics`) | 状态、运动模式、动作输入 | 可执行轨迹与接触 | 选择战术、直接决定命中 |
| 动作执行 (`engine` action executor) | 已接受意图、资格、执行器状态 | 开始/继续/完成/中断 | 为了完成战术绕过物理、规则 |
| 感知 (`perception`) | 可公开/可见场上事实、观察记忆 | 带来源与新鲜度的观测 | 暴露对手隐藏策略或未发生的未来 |
| 候选预测 (`projection`) | 观测、公开能力、执行模型 | 候选的结果分布 | 改权威状态、消费真实结算 RNG |
| 决策 (`policy`) | 观测、合法候选、值和风格 | 候选意图 | 改位置/速度、伪造裁判结果 |
| 团队协调 (`playbook/coordinator`) | 战术声明、角色及场上反馈 | 协作任务/角色意图 | 强制指定动作成功 |
| 结算 (`resolution`, referee) | 实际释放/轨迹/接触和规则 | 确定性裁决结果 | 知道决策阶段未发生的未来 |
| 输出/Viewer | 权威投影 | 展示 | 创造模拟权威状态 |

**时间语义必须以真实执行顺序为准。** 不要把当前 `step_live_ball` 简化成“先全局决策再移动”：常规持球者本拍的运动先执行，CCD 后观测 screens，pending play phase 提交，再进入持球规则和决定。新预测/诊断接口需标记 `DecisionEntry`、`PreMovement`、`PostCCD` 等时刻，避免把时间错位误称为全知或无知。

## 5. 无硬编码剧情的决策涌现架构

### 5.1 将一回合表示为可中断的任务，而非预设动作序列

战术节点应提供**角色目标、可接受动作族、触发观察与退出条件**，而非规定球员必须依次执行某个动作。每个任务应包括：

```text
Task intent      例如：建立强侧持球掩护
Actor / receiver 谁承担该任务
Preconditions    前场、球权、角色绑定、路线与时钟条件
Observation cue  掩护已站稳、换防、夹击、离球、路线受阻
Allowed responses 使用、拒绝、滑顺、外弹、重掩护、取消
Deadline         失去价值或无法完成的最晚时刻
Commitment       是否已被接受、持续条件、取消原因
```

`active play phase` 仍可作为教练设计的共同意图，但不应直接指定 Handler 最终必须 Drive 或 Shooter 必须 Shoot。

### 5.2 以物理可行的未来窗口而不是球员间距离评估动作

建议新增只读预测组件（名称暂定 `reachability`、`action_projection`），不改权威状态、不消耗 RNG。

对于动作 `a`，估计：

```text
T_prepare(a)    准备/转向/收球所需时间
T_execute(a)    动作到达对应关键状态的时间
T_recovery(a)   动作后恢复/继续其他动作的时间
T_opponent(x)   对手到达并施加影响的时间
T_teammate(x)   队友/接应点准备时间
```

一个有用的信号是：

```text
window(a) = T_defender_effective - T_action_effective
```

它不是单独的“优势分”，也不是万能标量。`effective` 时间需按动作定义，计入转髋、制动、掩护绕行、投篮出手、协防恢复和动作重叠。预测应区分可见度/可信度，不允许用单一欧氏距离替代连续碰撞模型。

必须先以 `closeout`、`catch-and-shoot`、`drive`、`screen-navigation` 四类切片评估预测误差；预测误差过大时，先修模型，不要将预测值直接接入决策。

### 5.3 为投篮、突破、传球使用共同的动作执行含义

每种候选不能只对应一个静态分值，应由相同执行约定定义：

```text
ActionProjection:
  feasible / infeasibility reason
  preparation + execution duration
  possible outcomes and probabilities
  rule risks and transition risks
  post-action state features
  value horizon / terminal condition
```

对于投篮，预测端和结算端必须共享 C&S、`ShotForm`、投篮时序和释放上下文语义；v29 Phase B 正确地从这里开始。

对于 Drive，预测的驱动路径、可达时间与 `execute_handler_drive` 的实际目标和初速度必须有可测误差；否则“值最高的突破”可能不是实际执行的突破。

对于 Pass，候选价值应计入接球者当前的可观察准备状态和到达/调整成本，而不仅是持球人的目标点几何。

## 6. 直接针对当前代码的三条落地工程

### 工程 A：先让每个决策可复盘（Step 0.1）

建立 feature 默认关闭、运行期开关控制缓冲记录的只读因果探针。至少关联同一 `sim_tick`、possession、slot、movement pass 的阶段样本。目标：回答实际行为由哪条上层目标、哪次分离、哪个 steering/CCD 修改产生。

采样：

```text
Kinematic target source
Target separation
Local near-teammate avoidance
Steering / brake input & output
Velocity separation
Physical body-contact mechanics
Swept CCD subsegments and writeback
Handler candidate scores and policy proposal
Screen assignment / ready / contact / used / decision-time owner
Shot committed / GroundPrep / takeoff / release
```

`CcdSubSegment` 的子段审计需记录真实段起点和终点，不以 `p1 - v * dt` 反推贴边裁剪前起点。采集代码只记录现有事实，不增 RNG、不触碰权威缓冲。

**零扰动对照**需分别比较每拍状态、`EngineIntentState`、抽样计数清零前的 RNG 计数、事件序列、rolling hash、Box Score 和最终统计；只比较 `GameState` hash 不够。探针打开/关闭的成对进程或同进程执行必须遵守 Workspace feature-unification 约束，feature 不能冒充运行期开关。

### 工程 B：消除局部层间不一致（B–D）

1. B：拆出当前持球投篮、Drive finish、投影接球投篮输入；恢复真实 C&S 语义与 `ShotForm` 分层，保持 imbalance 关闭。
2. C：只改变 GroundPrep 的真实制动与转向初值；单独验证 `brake_player`、通用 facing 覆写和后续 contact/CCD。
3. D：在 GroundPrep→AirRise 权威转换处记录真实 takeoff snapshot；决策预测与释放惩罚分离。Floater 必须单独分桶；立即出手、Layup、Dunk 的例外要以实际动作路径测试。

这一顺序很重要：先确保“预测的是什么”与“实际执行的是什么”一致，才有资格给预测结果加行为惩罚。

#### B 阶段详细设计与复盘修订（先定契约，不把未验证投影伪装成结算事实）

B 的原句“预测端和结算端必须共享 C&S、`ShotForm`、投篮时序和释放上下文语义”过于压缩，容易被误读成：所有候选分值都必须预测出与稍后真实 release 完全相同的概率。当前引擎并不支持这种保证。决策发生时，未来移动、CCD 接触、实际释放位置和防守者响应尚未发生；释放端必须继续用真实状态重算 `field_goal_form`、contest 和 `ShotEvalInputs`，并由规则/结算路径确定真实结果。B 不得锁定未来 ShotForm、复制决策时概率到 release，或为了让 A/B 数字好看而强行让两端数值相等。

B 的准确目标改为 **输入语义一致 + 投影边界诚实 + 结算权威不变**：同一个明确的“投篮候选”在评估时和释放时，对 C&S 资格、ShotForm 分类规则、时序单位及输入字段含义采用同一套定义；评估侧只可使用当时可见事实或明确标注的投影状态，释放侧使用实际状态。两端的状态可以因未来运动而不同，差值是 projection error / outcome uncertainty，不能用隐藏未来消掉。

##### B.1 固定真实调用链与字段责任

| 路径 | 当前源码事实 | B 的合同 |
|---|---|---|
| 普通持球 Shoot / EPV | `evaluate_ball_handler_decision` 先判 `is_catch_and_shoot`，以 `planned_field_goal_form`（立即出手时为 `field_goal_form`）选择 wind-up/action，再进入 `score_regular_epv_actions`。`EpvShotContext` 需带明确 origin、C&S 和 form；不得再把所有 EPV Shoot 默认为 C&S。 | 评估使用决策入口可见状态及选定的 shot-start/wind-up 语义；C&S 必须使用当前资格判定的同一来源，不能只由 `LiveTripleThreat` 这一个标记推断。记录选择形式与依据。 |
| 普通 Drive / EPV | `epv_drive_with_cached_best_pass` 当前用 corridor 构造名义终结点并评估 DriveFinish；执行器 `execute_handler_drive` 则依 screen readiness、screener 与 coverage 选择目标并写初速度。二者不是同一轨迹。 | 现有名义终结点只能称为 **EPV 的几何近似投影**，不得称作执行器预测或真实释放位置。明确其终结点假设、ShotForm 规则、非 C&S、风险/时间 horizon，并将这条分数标记为近似投影。精确匹配执行轨迹的要求属于后续统一 action-projection/reachability 阶段，不在 B 中臆造。 |
| Endgame WP Drive | `score_endgame_wp_actions` 对 Drive 使用假定 8/16 ds horizon 和单独 shot probabilities；实际 `execute_handler_drive` 只启动路线/初速度，不在该决策中完成投篮。旧实现复用持球点的 `shot_probs`，随后尝试按 corridor 指定 Jumper/Layup，仍没有相应终结状态或释放上下文。 | **禁止把“8/16 ds 后投篮”叙述为真实 Drive 执行。** B 先明确它是临时 action-value approximation，并与普通 EPV 的 DriveFinish 模型使用同一名义终结状态定义，或在没有相同状态定义时保留现有投影并标为未对齐、不得宣称 B 的 Drive 子项通过。不能仅用 corridor 硬指定 ShotForm；形式必须由名义投影释放状态按共用分类函数求得。不要改变实际执行器或让候选动作失去合法资格。 |
| 普通两步 EPV 的传球接球者 | `EpvEvaluator::epv_pass` 对目标位置投影接球后出手；它是明确的 projected catch-and-shoot 候选，不代表球已完成接球或一定能立即出手。 | 标为 `ProjectedCatchAndShoot`；C&S 依据该投影动作的明示假设，不复用 handler 状态；ShotForm 从相同的名义接球状态/几何确定。该值与传球拦截、接球失败、调整时间风险分层报告。 |
| Endgame WP 的接球者 | `endgame_wp_pass_value` 已扣除传球飞行钟，并从接球者 live state 算 receiver 形式/C&S，但直接用当前接球点与当前脚步状态近似 post-catch shot。 | 将“飞行后位置/脚步是否仍相同”列为近似边界；C&S 不得只凭 `dribble_status == LiveTripleThreat`。与普通两步 EPV 统一来源标签及语义，WP 继续使用自己的钟、contest 和风险模型。 |
| 实际释放 | `release_field_goal` 在实际释放入口重新调用 `field_goal_form`，计算真实 3D contest、assists/fatigue/rhythm 等输入，再计算概率并采样；windup 路径此前会清理 lifecycle，因此 release 只接收保留的 C&S/deferred-foul 信息。 | 释放仍是唯一权威结算入口。不得从 EPV/WP 传入概率或 RNG 结果；不得改 RNG 次数、规则裁决、shot schema、合法动作集。C&S 的既有 shot-start 属性必须能沿 pending-release 路径保留并在释放使用；若未来需固定预测中的其它字段，应走独立、显式的版本化设计，而不是偷偷扩展 B。 |

##### B.2 必须实现的语义对象与禁止的混用

先实现一个仅用于估值的、不可变的投篮评估输入（名称可调整，例如 `ShotEvaluationContext`），让普通 EPV、WP handler、Drive finish、投影 receiver 共享字段含义：

```text
ShotEvaluationContext {
  origin: CurrentHandler | DriveFinishProjection | ProjectedCatchAndShoot | ActualRelease,
  state_time: DecisionEntry | ProjectedTerminal | ActualRelease,
  position / height / facing: observed or explicitly projected,
  form: derived by shared form-selection rule from the above state,
  catch_and_shoot: explicit eligibility result + source,
  shot_clock / game_clock: horizon and exact sampling instant,
  contest / defender inputs: observed or projection method + provenance,
  fatigue / rhythm / assist / clutch: field-specific source and horizon,
}
```

此结构不是 authority state，不序列化、不加到公共帧、不写入 checkpoint，也不消费 RNG。不要再用含糊的 `form` 同时表示当前决定形式、名义 Drive finish 形式、Projected receiver 形式和真实 release 形式。可共享纯函数与类型语义，不代表决策阶段能知道未来实际值。

C&S 必须是一条可审计的 eligibility 结果，而非各调用点临时猜测：

- 当前持球出手沿用唯一的 handler eligibility 判定，明确直接接球、准备完成、未用运球资格和既有脚步条件；
- DriveFinish 固定为非 C&S；
- projected receiver 只有当候选定义明确为接球即投、且该投影状态满足准备条件时才为 C&S；否则按非 C&S；
- release 只使用实际 pending shot 的授权标志，不以“现在有球”或单独的脚步枚举重新猜测历史动作。

ShotForm 统一的是 **分类规则**，不是对未来状态的断言。普通 handler 候选若含 wind-up，决策端可用明确的名义 release state 估形式；释放端对实际状态重算，trace 同时保留 `decision_form`、`release_form` 和 `form_changed_reason`。若暂时没有可信的 terminal-state predictor，只能用明确命名的 heuristic form estimate，并给出分母/分布/误差；不能宣称与实际形式完全一致。

##### B.3 分层范围与单因素保护

B 仅改变 shot evaluation semantic plumbing 及其价值输入：

1. 第一层：普通 EPV 当前 handler 的 C&S/form 修正及 projected catch 的明确 origin；不引入 imbalance penalty。
2. 第二层：普通 EPV DriveFinish 的现有名义终结点输入显式化；保留它是启发式投影的标注。
3. 第三层：WP handler Shoot 与 Drive 的当前输入差异审计。Drive 如果尚无稳定终结状态定义，只能报告“估值近似未对齐”，不可通过选择一个固定 Layup/Jumper 形式伪造精度；是否统一其名义投影，应另开只改估值的子实验，实际 route executor 不动。
4. 第四层：普通 EPV 与 WP 的 post-pass receiver C&S 来源对齐；各自 horizon、risk 和时钟模型保持独立，不把 EPV 数值搬入 WP。
5. 最后：实际 release contract 审计。只确认实际 ShotEvalInputs 与输入来源对应；不人为让决定概率等于 release 概率。

若要更改某一动作的 wind-up 时长、GroundPrep、真实路线/速度、释放形式、shot outcome、规则或 RNG，均超出 B，必须停止并放回对应阶段单独设计。legal action set 必须逐状态比较保持不变。

##### B.4 B 阶段新门禁（硬条件，缺样本即不足以验收）

**静态调用点闭环**：用测试或可审计的源码守卫枚举普通 Shoot EPV、DriveFinish EPV、普通 projected receiver EPV、handler WP Shoot、WP Drive、WP receiver projection 和 `release_field_goal`。每条路径断言 origin、C&S source、form source、状态时间、钟 horizon、风险来源；新调用点不允许继承静默默认值。

**纯语义差分测试**：固定所有其它投篮输入，只切换 C&S，命中概率/相关 badge hook 的差异必须来自 C&S 专属语义；固定 C&S 和所有其它字段，只切换 ShotForm，证明 selector 传入的 form 原样进入 `ShotEvalInputs`。覆盖 Jumper、Floater、Layup、Dunk，三分/两分边界及弱手。测试需证明合法候选集合完全不变。

**源到汇测试**：至少覆盖立即出手、wind-up 当前 handler、直接接球且确实准备好、移动/未准备好的直接接球、非直接 catch、DriveFinish 近似投影、普通 projected receiver、WP receiver、legacy pending release/checkpoint。对 wind-up 检查 C&S 标志从候选资格经 pending shot 到 release 一路不变；分别断言决策预测和真实 release 使用各自正确的 state-time，不要求其概率相等。

**Drive 诚实性门禁**：用固定场景对照实际 `execute_handler_drive` 目标/初速度、估值名义 endpoint、宣称的 horizon 和形式。若估值端无法对照其所宣称的预测，就将该分支列为近似/未覆盖，B 不得以“EPV/WP/执行语义全对齐”通过。不得因未建 reachability 模型而硬编码某 corridor 的终结动作。

**零行为/规则漂移门禁**：同场景改动前后对照合法动作集合、已接受/执行的 action、release 结算结果对相同输入的概率/RNG调用预算、裁判事件、checkpoint/replay 连续性。估值可按单因素发生变化，但不得脚本化选择某动作。C&S/form 修正需要具有决策行为变化的配对价值/候选分析；不能仅凭 compile 或单位测试推断篮球效果。

**动力学关闭组**：明确 `shot_kinematics=None`，在默认构建和 `baseline-probe` 构建分别运行；比较相同 seeds/config 下的 B 专属候选与行为变化，并确认无 GroundPrep、起跳快照或 imbalance 介入。这个组不是“feature probe off”，也不是跳过某个失败用例。

**失败分类与报告**：完整原命令必须报告；失败按“本轮新回归 / 改动前可复现基线失败 / 测试基础设施失败 / 未运行或超时”分类。允许登记基线失败继续诊断，不等于 B 全套通过；过滤失败用例后的通过只可作为部分证据。每条结果含 commit/tree id、配置 hash、seed、样本数和筛选条件。无充分合法样本时写“不足以验收”，不靠总体百分比补结论。

B 完成后才能以经验证的无动力学版本作为 C 的参照 R1；若 Drive 分支在 B 被明确标成未对齐，则 R1 报告必须带该限制，不得声称所有投影动作已统一。更完整的执行轨迹投影仍留待后续 reachability/action-projection 阶段，而不是把这项未来工作塞进 B 的单因素门禁。

### 工程 C：把队友分离视作约束冲突诊断（E–G）

Phase E 之前，先对移动链做归因。分开检验：

- `separate_offensive_targets`（目标级）；
- `enforce_offensive_separation` 活球调用；
- 发球阶段第二调用；
- `engine/mod.rs:8820+` handler 周边局部队友目标避让；
- body contact mechanics；
- CCD。

只在审计通过后逐个改变层级：

```text
E.1       teammate continuous-segment safety audit (fails => stop)
E.2a      target-level paired-edge relaxation
E.2b      velocity-level paired-edge relaxation
E.2c      local near-mate target avoidance (only if probe shows causal interference)
```

`ActiveTeammatePairs` 推荐无动态分配的 `u16` bitset；边必须来自当前 phase、role binding、球权和动作关系的明确配对。发球阶段传空集合，保持已有发球 separation 语义。

# E2c 决定：目前只有结构性风险证据，缺少可归因的运行时因果观测，因此**不改局部避让代码**。在 `engine/mod.rs` 的 `build_ccd_actors` 中，普通非 handler 的目标会在 CCD 前按当前位置相对队友目标施加 `avoid_x/y`，screen 参与者的 `sep_r` 为 `OFF_SCREEN_PAIR_MIN_SEP_M + 0.1`；该逻辑可能在局部上抵消 E2a 目标间距放宽，但“阈值可能重叠”不是探针证明。

当前 probe 的 MovementSample 只有 `target_source` 与 `peer_slot`；`record_pipeline` 无论调用点如何都将 `peer_slot: None`，没有记录避让前/后目标、具体邻居对、避让向量或目标位移是否沿离开协作路线方向。现有 Stage 0/1 只有整体目标，亦无局部避让独立开关的同场反事实。因此不能声称已有实验说明避让抵消路线。

E2b 后不添加额外改变。后续若需要重审，应先以 default-off probe 增加局部避让触发记录（slot/pair、distance、sep_r、avoid vector、pre/post target、显式协作边/任务来源），并用同一 checkpoint 和确定性输入比较 probe/fixture 中 local avoidance on/off 的目标差值；只有触发时目标被显著推离已选定协作方向，且该结果在 screen brush/DHO fixture 可复现时，才另行提出单因素实现与测试。



只有之后再单独启用 OSH1 自由空间稳定；再单独启用 SRP1 掩护归属/等待估值。不要一批同时改变分离、空间、持球等待和覆盖奖励。

## 7. v29 A1–A2 的实施级修正

下列细节来自对提供的 v29 及现有实现的对照；它们属于兼容/编码合同，不应与篮球行为优化混成一个变更。

### 7.1 SKC1 必须支持嵌套 ReplayManifest reader

`ReplayManifest::read_canonical_le` 在 `MatchInitSpecV2::read_canonical_le_compat(reader)` 后，继续从同一个 reader 读取 `applied_commands` 和 `verification`。

既有 `read_playbook_graphs_extension` 和 `read_defense_strategy_extension` 在剩余不足 4 字节时返回“没有扩展”，把最终 EOF 检查留给外层容器。新 SKC1 extension 应遵守相同的嵌套读取约定：

- `remaining < 4` 或非 SKC1 标签：恢复游标并返回 `None`；
- 匹配完整 SKC1 标签后，版本/载荷截断与非法值才返回错误；
- standalone Spec 和最外层兼容入口负责最终 `ensure_eof()`；
- `ReplayManifest` 内的后续字段由外层继续解析，禁止内部提前要求 EOF。

### 7.2 A2 的无 SHL legacy 路径不应验证一个不存在的 lifecycle identity

无 SHL 标签的历史 `ShotPhase::None + pending_release` 具有 legacy countdown 语义。它不会进入活跃生命周期的 owner/shooter 校验分支。

因此删掉“无标签但达 EOF 的 `shooter_owner_mismatch` 必须拒绝”的矛盾验收项。改为：

- SHL1/SHL2 活跃态必须有 pending、valid owner 和相同 shooter roster；
- 无 SHL 的旧 pending-release fixture 按历史行为兼容，并有专门 restore/countdown 测试；
- 若以后要校验 legacy pending identity，必须作为单独迁移策略提出，不能声称由当前 SHL validator 已做到。

### 7.3 兼容 trait 移除会同时影响读取端

`CanonicalLeBytes` 同时包含读写接口。若移除 `GameState`/`EngineCheckpointSnapshotV2` 对该 trait 的实现，必须同时提供明确的公开严格读取入口，而不只是写入 helper：

```rust
GameState::decode_canonical(...)
EngineCheckpointSnapshotV2::from_canonical_le_bytes_v2(...)
EngineCheckpointSnapshotV2::decode_compat(...)
```

入口要分别规定扩展校验、 EOF、历史版本 fallback 和 SRP1 legacy 豁免。集成测试不能依赖 library 内部的 `#[cfg(test)]` helper。

同时，若目标是消除未经验证的 production state hash，公开的 `compute_state_hash*` 同样必须收紧或进入经过实测的调用守卫范围。`run_stage8` 的热路径需要明确用同一 canonical/hash 底层实现，并在哈希之前维持状态屏障与不变量。

### 7.4 Slice v5 历史 payload 必须保留“原字节校验”语义

`SliceCheckpointV3` 实际定义于 `crates/hoops-core/src/engine/checkpoint.rs`。它的 `decode` 对当前 v5 做规范 payload 比较；历史无 SRP1 扩展、但 screen ticks 非零的状态只能在解码语境享有豁免，不能通过规范内存态 `enforce_srp1_ticks_binding=true` 重编码。

应区分：

- `payload_unchecked()`：只用于已解析历史 payload 的规范字节比较、legacy-aware container hashing；严格限制调用者，不能作为生产序列化入口；
- `try_payload()` / `encode()`：由规范内存状态校验，嵌入核心必须调用 fallible checkpoint writer；
- `capture_slice_checkpoint()`：捕获前校验；不再直接用 infallible `capture_checkpoint_snapshot()`。

历史 v5 `.hslice` fixture、解码、canonical byte comparison 和恢复后首拍迁移必须形成独立兼容测试。兼容 legacy bytes 与规范新写入是两个不同边界。

## 8. v29 的关键计算修正：EPV Hold 等待风险不能双计

实际 `EpvEvaluator::epv_hold(p_steal_per_ds)` 计算：

```text
p_steal over hold horizon
(1 - p_steal) * gamma_clk * epv_halfcourt_base
- p_steal * epv_opp_transition
```

因此它不是“无风险的存活延续基线”。如果 Phase G 再将整个 `epv_hold_base` 乘以等待 survival 并另扣等待 steal transition，等待区间内已计入的风险会重复扣除。

等待计算必须把时间和结果按不重叠窗口拆开：

```text
等待窗 [0, Δt_wait]：只计一次等待期间 steal / foul 风险
等待后状态 T1：使用剩余时钟和 shot clock
条件延续：不再包含等待窗风险
```

EPV 的存活 fallback 应依据 `sc_after_wait` 与现有时钟折减逻辑，计算**不含等待偷球风险的剩余持球延续值**，再与等待后突破值进行权衡。不能直接复用包含当前 hold-horizon steal penalty 的 `epv_hold_base`。WP 也要确认 `wp_surv_fallback` 和 `wp_screen_ready_after_wait` 使用同一个起始钟、同一个突破 horizon；`wp_ready.max(fallback)` 只是在策略上保留理性下界，并不自动证明时钟或犯规风险没有重复。

### Phase G 至少要报告的因果与副作用指标

- 有效 `(s,h)` 配对的样本数与可观测时间占比；
- `screen_ready_ticks` 在 HandlerDecision 入口的分布；
- ready 由 0/1 增至 2 的真实计数变化；
- `BorrowScreen`、`RejectScreen`、取消、未执行分类及分母；
- Wait 请求、实际等待时长、Wait→Drive 和 Wait→Pass 转换率；
- 等待后掩护实际就位兑现率；
- 等待期间球权风险、裁判暂停、时钟失误与失误率；
- 对 Hold、Drive、Pass、Shoot 价值与动作选择的单因素改变量；
- `wp_screen_ready_after_wait` 的条件 horizon、所用钟值以及 fallback 分布。

等待机会兑现率低，优先检查到达时间模型与路线执行，而不是直接提高等待奖励。

## 9. 真正实行非硬编码决策的开发流程

### 9.1 建立决策账本，而不是先建立一个总分

每个决策点采用有类型的 `DecisionRecord` 诊断（初期只读，不新增权威 wire）：

```text
DecisionPoint / tick / possession / player
Decision phase & authoritative owner
Observation timestamp / source / freshness / uncertainty
Legal candidates + removal reasons
Physical feasibility + estimate error class
Value components in defined units and horizons
Policy binding / proposal / RNG purpose and count
Accepted intent / commitment expiry
Executor start / progress / interruption / outcome
```

明确区分：

- candidate 不合法；
- 合法但动作当前不可行；
- 策略没有提出；
- 提案被验证层拒绝；
- 已接受但物理无法完成；
- 执行中被裁决/对手/新优势中断。

用 trace 定位“球员为什么这样选择”，而不是只打印排序分值。

### 9.2 将所有当前动作奖励转成“项账本”并做消融

对于 `score_regular_epv_actions` 与 `score_endgame_wp_actions`：

1. 记录基础概率/价值、时钟项、几何项、战术项、球员 style 项、动作风险；
2. 给每项命名唯一事实来源；
3. 确认量纲与有效 horizon 相同；
4. 查清是否重复进入同一项（例如 screen ready 既改 shots 又改 drives 又改 follow-play）；
5. 每次只开关一组项，并记录动作变化与最终结果。

硬编码 bonus 在得到可信候选投影模型之前，不是“涌现决策”的替代品；应先建立账本并逐项证明必要性，再迁移至共享价值模型或配置策略。

### 9.3 候选生成与选择保持分离

候选生成负责：

```text
法律资格
动作状态资格
场景必须停止的硬条件
物理上确实无执行解
```

策略负责：

```text
在有效候选里选择，并承担时间/风险/结果代价
```

例如，当前 `CandidateAction::Drive { corridor: 0..4 }` 在 `LiveTripleThreat`/`Dribbling` 阶段由资格掩码给出。某个 corridor 的价值很差，应由统一投影评分降低价值，不能因为教练喜欢打另一套战术就从法律候选中删除它；反之，被规则禁止的动作不能通过高 EPV 重新进入候选。

### 9.4 向前看而不偷看未来

短期只做一段动作 horizon 的确定性投影：每个候选模拟到一个明确里程碑或事件边界，并以该边界上的状态继续估值。第一阶段目标不是多层搜索，而是保证同一候选的 `estimate` 和实际 execution 在时间、运动目标和释放语义上对应。

预测读取仅使用：

- 权威的本队公开事实；
- policy 已获准看到的感知；
- 球员能力；
- 当前教练明确的战略约束。

不能读取：

- 对方的私有战术意图；
- 未执行的本拍决定；
- 未来 RNG 结果；
- 裁判尚未判定的结果。

如果现有 `LegacyCompatView` 会提供超出严格 `PlayerObservation` 的数据，默认 heuristic 与注册 policy 必须在 trace 中标出信息来源；局部感知扩展前先验证每个 decision point 的接口边界。

## 10. 单因素阶段与参照组必须独立冻结

建立四种不可混淆的参照：

| 名称 | 定义 | 用途 |
|---|---|---|
| R0 `d498045` archive baseline | 原始版本、原始配置与种子 | 总体兼容/整体差异参照，不代表各阶段可单因素归因 |
| R1 Phase B post / kinematics off | C&S 与 ShotForm 语义已修正，`shot_kinematics=None` | Phase C/D 动力学 A/B 基线 |
| Rn immediate predecessor | 每个独立实验前一提交，只改变一个功能因子 | 该功能的主要因果 A/B |
| Rfull | 所有获批阶段累加版本 | 总效应，不替代单因素实验 |

每份报告记录：commit、Spec/config hash、Ruleset、球队阵容、seed、feature/runtime switch、匹配种子、暂停/回合筛选方式和样本分母。

统计结果应区分随机结果和机制变化。用同种子配对改善方差，但不要把不同策略下所有随机调用强行共享为同一随机事件：行动分叉后事件空间可能已改变。报告 RNG 调用差异，不能为了“CRN 好看”而改变 RNG 顺序。

## 11. 实施与验收路线

严格保留你已设定的版本化/兼容护栏，但第一批之前加上因果探针。不要先大改决策策略。

### 第一批：观察、协议、投篮一致性与投篮物理

```text
0      守卫和生产调用盘点
0.1    probe default-off、运行期开关、零扰动配对验证
A1     SKC1 配置链，嵌套 ReplayManifest 读取兼容
A2     SHL2、有序扩展、严格/兼容 decode、fallible checkpoint/slice
B      C&S / ShotForm 决策—释放一致性
C      GroundPrep 制动与 turn，真实 CCD 输入验证
D      真实起跳快照和失衡估值；Floater 单独审计
```

A2 无标签 legacy pending-release 的 shooter-owner 测试只允许按旧兼容语义测试；不要断言现有 SHL 活跃态 validator 会验证它。

Plan A 移除 `CanonicalLeBytes` 时，迁移 **read 与 write 两侧**及外部 integration tests；公开 strict decode 不能依赖 `#[cfg(test)]` 内部 helper。未校验的公开 state hash 要么收紧，要么纳入实测守卫。Slice v5 的解码 raw-payload 比较与新规范态 fallible 写入分开。

### 第二批：运动归因后再调整协作间距

```text
E.1    CCD 队友连续子段硬门禁；任何违反即停止
E.2a   target separation edge relaxation
E.2b   velocity separation edge relaxation（活球与发球双调用）
E.2c   局部 handler-near-mate avoidance，仅探针证实抵消时才改
F      OSH1，仅用于自由空间站位
G      SRP1 更新时序 + 无风险双计的等待估值
```

E.1 子段审计记录真实 `p0`、`p1`；明确 CCD 子段是在端点裁剪前还是裁剪后采样。若碰边路径不是线性插值路径，按物理积分事件拆段。入口静态注入重叠只允许从 depenetration 返回后开始检验。赛场阶段不得豁免基线穿透。

### 第三批启动条件

开始新 `reachability` / `advantage` 设计之前，先选取 5–8 个有效 `SliceCheckpointV3` 场上反事实锚点，例如：

1. 攻方持球掩护已分配但未 ready；
2. 进攻人被 Drop 防守；
3. 同一状态切换至 Switch；
4. 换防刚发生且小个防大个；
5. 弱侧协防者处于油漆区但射手在底角；
6. 投篮准备中接近扑防者；
7. 持球人高速进入急停可选区域；
8. 弱侧射手出球线路被遮挡/开放。

每个锚点固定 lineup、球权、比赛钟、shot-clock、policy profile、验证点和预期方向；改变一个明确因素，比较可观测行为、候选、接触和价值分布。锚点应从正常 checkpoint capture 产生，不能只靠容易失真的手写字段拼装。每个锚点另有合理失败区域，防止将“应有方向”硬编码成固定动作。

## 12. 阶段门禁与停止条件

### Step 0.1：探针有效性停止条件

不允许依赖指标做策略修改，直到：

- 同一随机场景 probe on/off 不影响权威状态、意图、RNG 计数、事件、输出与 box score；
- 所需样本实际非空；
- 阶段 ID、决策时刻和 movement pass 能无歧义关联；
- 对 2–3 个已知手工场景，trace 能解释从目标到最终状态的差异。

### 投篮阶段停止条件

C/D 分阶段报告 C&S 与 jumper/floater/layup/dunk，包含实际分母。缺少合法样本时报告“不足以验收”，不得从总体比例推出结论。起跳快照的采集 tick 应严格与实际运动/CCD 顺序对应。

### E.1 硬熔断

保持 v29 合同：任何有效队友对在定义的严格检查区间出现一条穿透，即暂停 Phase E。先输出完整位置、半径、子段、`tau*` 和修正阶段；不放宽容差、不顺便修物理。

**执行状态（2026-12-12，工作树实验，未提交）：PASS（限已审计范围）— E2 可以按阶段单因素推进。** CCD diagnostics 已改为记录每个实际线性推进子段的起点与终点，不用积分后速度回推；TOI 和 wall crossing 分段；静态注入的审计区间从 Step-0 depenetration 后开始；fallback 中连续积分终点在 post-integration depenetration 之前记录，solver correction 作为零时长边界处理。解析审计只检查 active mask 中同队 pair，在每个线性段内求相对轨迹解析最近点，并报告 `tick/segment/slots/tau*/d_min/r_sum`。边界、解析最近点、静态重叠恢复、head-on、wall-chain、corner/fallback 和 planted-screen brush fixtures 均无有效 breach。

集成 fail-fast 硬门在每拍捕获期间验证阈值 1 mm；全场 seed 33/34/35 均自然达到 GameEnded，逐拍捕获有效 CCD 子段并检查同队 pair：seed 33 30,578 ticks / 44,781 segments，seed 34 30,213 / 43,535，seed 35 30,645 / 43,805；三个种子报告有效 CCD breaches=0。第一次 seed 33 tick 788 的 1.098 mm 报告来自 fallback post-projection 伪连续终点；修正起终点/零时长投影边界后，同一 full-game hard gate 重跑已无 breach。该旧结果保留为采样缺陷历史，不记为物理违例。上述 PASS 仅针对这三个规则/配置/种子的 CCD 路径，不宣称所有球队与所有可能路径均经校准；任何后续 E2 改动必须重新运行同一硬门。


### Phase G 双计停止条件

如果 Hold 基线已经计了某风险，wait projection 不得再次计算同一风险或同一时间窗。先把 `epv_hold` 分解为纯 continuation 和 risk charge；对同一末端钟下的互斥结果进行单测，再接入生产调用点。

### 全阶段真实性停止条件

以下任一情况出现时，停止调策略常数并回到因果诊断：

- 总统计变好但反事实方向错误；
- 预测窗口与实际执行时间误差无法解释；
- 只报告百分比、不报告事件分母；
- 一个场景组显著变好、另一个风格遭到系统性破坏；
- Viewer 视觉结果与权威连续运动状态相反；
- 新 hard bonus 与既有 bonus 重叠却无消融证据。

## 12. 门禁审计修订：跨阶段一致性、可实现性与证据分级

本节优先于后续章节中较笼统的验收措辞；它不改变目标路线或阶段顺序，而是统一“什么能通过、什么只能算部分证据、什么必须停止”。数值配置范围、单测通过、模拟样本量和真实行为效果是四类不同证据，禁止相互替代。

### 12.1 门禁分级与统一结果状态

| 级别 | 用途 | 通过条件 | 未通过时 |
|---|---|---|---|
| G0 安全/兼容硬门 | 规则、确定性、冻结 ABI/wire、checkpoint/replay、CCD 安全 | 所有契约测试通过；不可用总体均值抵销单个确定性违例 | 停止当前阶段；不可进入依赖阶段 |
| G1 语义正确性门 | 候选来源、动作时间、字段来源、预测/执行边界 | 静态调用点盘点 + 逐路径测试；未覆盖明确标记 | 只允许继续补证据或收窄声明，不得报完整通过 |
| G2 单因素机制门 | 新 helper/物理或估值因子是否按预期起作用 | helper/集成测试及有明确参照的配对对照；无因子串扰 | 若信号不足，标“未定”，不得把趋势称效果 |
| G3 校准/普适性门 | 多队、多风格、多种子外部有效性 | 预先定义样本框、独立验证集、区间/分布与过程指标 | 不阻塞一个已限定范围的工程正确性，但阻塞普适性/最终真实性声明 |

每项结果只能是 `PASS`、`FAIL`、`PARTIAL`、`NOT RUN`、`INCONCLUSIVE`、`BASELINE FAILURE` 之一，并带命令/代码树、feature、配置与样本范围。过滤失败测试后通过只能记 `PARTIAL`。改动前失败须在相同 tree/config 下复现才可标 `BASELINE FAILURE`，该标签不是整体门禁豁免。`complete` tracker 标记不是证据；历史任务的 evidence 若自称有未解决缺口，应按缺口处理，不能靠状态标签关账。

### 12.2 修正发现的前后矛盾

1. **probe 全维零扰动 vs 历史 2000-tick 样本**：逐拍比较 state/intent/RNG/events/hash 是必要的局部证据，但没跑到完整比赛终局、Box Score 的历史结果不得称“全维验收”。应把 probe 工具正确性和完整比赛零扰动拆为 G1 与 G0 两个结果；完整 gate 使用相同 spec/seed 分别新建 OFF/ON 引擎，不要求不同状态轨迹在分叉后强行共用 RNG 事件；在任何因探针输入导致的分叉前，权威字段、计数和输出必须相等，终局比较仅在逐拍轨迹保持相同时成立。
2. **A2 兼容全闭环 vs 当前未解的黄金/回退/广域 replay 缺口**：这些都属 A2 G0，不应以 focused tests 或 workspace compile 替代。若当前路线先继续 C，A2 应明确标为“历史实现阶段待补证据”，不得据不完整记录宣称版本/档案兼容全部通过；重新触碰 codec 前补齐 golden fixture、V1/V2 fallback 矩阵与真实 replay/hash continuation。
3. **B 动力学关闭 vs probe feature 开关**：两者正交。`shot_kinematics=None` 才是动力学关闭；`baseline-probe` 只开启观测编译面。focused EPV/WP/catch/shot suites 两个 probe 配置均通过，可支撑局部语义测试；若无固定配置/seed 的 B-only 价值/候选配对报告，仍不支撑“行为收益已证实”。
4. **“同一候选估值与实际执行完全相同” vs 未发生未来**：估值只能共享分类规则/单位/字段语义；决策态 estimate 与真实 release 可因移动、CCD、朝向、对手响应变化。任何门禁不得要求未来状态 bit-equal。要声称预测有效，必须有独立误差报告；不能把语义 plumbing 通过冒充物理预测已通过。
5. **E1 任一穿透熔断 vs 注入静态重叠测试**：静态注入案例只从 depenetration 阶段结束后定义审计起点，明确该 fixture 是安全恢复测试；动态对向、掩护绕行和全场案例则从各自真实 CCD 子段开始审计。任何之后的有效队友对子段若 `min_distance < radius_sum - 0.001 m` 即为 G0 失败；不得让两种起点定义互相矛盾，也不得豁免自然全场穿透。
6. **三个固定种子 vs 统计显著/普适真实性**：seeds 33/34/35 是可复现诊断集，不是显著性保证。工程门可用它们验证 deterministic regression 和粗粒度方向，但不能用“显著改善”或“校准成功”措辞。多队多种子和 held-out validation 留到 calibration gate，样本框/停止规则/效果量区间须在运行前登记。
7. **阶段严序 vs E1 失败后的路线**：E1 失败只熔断 E2a/b/c 及依赖主动队友边的 F/G；允许继续只读诊断、编写报告和与 E2 无关的兼容/决策账本工作。不得把熔断解释为全目标永久终止，也不得绕过它进入依赖 E1 的更改。

### 12.3 各当前阶段可执行的最小闭环

| 阶段 | 可行的硬验收 | 可接受的统计/行为证据 | 不合理或禁止的通过条件 |
|---|---|---|---|
| B | 当前决策与实际 release 的 C&S 来源路径一致；ShotForm selector 接收明确来源；release 继续基于实际状态重算；legal mask、RNG、wire/checkpoint 无改变 | 正常 EPV/WP 候选输入差分；`shot_kinematics=None` 默认/feature 构建均运行；候选变化按 origin 分组报告 | 要求 estimate 与 actual release 概率完全相等；用 probe feature 代替 kinematics off；把单测概率差当作真实篮球效果 |
| C | `None` 路径对受影响 shooter 的运动写入逐字段 bit-equal legacy；纯函数用合法配置和边界初值验证；真实 pass 只影响 GroundPrep owner；helper 在常规目标 steering/facing 位置实际执行；后续 contact/CCD 仍运行 | 隔离无接触场验证预期减速/转角；接触/CCD 场分别记录 helper 前、helper 后、CCD entry/exit 与最终状态；无样本时标不足 | 要求接触后的最终速度等于 helper 输出（CCD 有权继续改）；要求全场每名 GroundPrep 都恰好达到自由速度/朝向阈值；把配置范围本身当效果门 |
| D | 唯一 GroundPrep→AirRise 采样锚点与实际 tick 顺序一致；snapshot 仅用于估值，release 仍重算实际 form/contest；立即 shot、Layup/Dunk、Floater 分类各有明确路径 | 每 cohort 报 n、speed/facing/form 分布及预测误差；无合法 Floater/其它样本时记不足，不强制产生 | 要求所有起跳都改善或惩罚后命中下降；让 helper 预测覆盖 CCD/接触却没有误差定义；把模型 logit 数字当物理事实 |
| E1 | 真实 CCD 子段端点与有效队友对齐，按解析最近距离算安全性；静态起点按 12.2 规则；阈值统一 1 mm | 注入、对向、screen brush、种子全场分别报告 violating pairs/ticks 与距离分布 | 用平均距离抵销一次穿透；在全场审计给“预期接触”自动豁免；子段起点从裁剪后速度反推 |

C 的零漂移门必须用 `shot_kinematics=None` 和相同输入的 before/after 参考；R0/R1 为历史参照不是同一代码树双配置时，需声明比较范围。`None` 的 bit-equality 可以用纯函数分支对照或基于前一实现的固定 fixture 完成，不必强迫模拟器维护两套并行动态系统。参数合法范围只控制输入拒绝，不代表推荐点估计或篮球标定值。

### 12.5 全路线依赖与门槛现实性审计

必须按阶段的风险类型选 gate，不再把“每阶段全套 A/B + 反事实 + 多队统计”作为统一硬门。将其统一为下面的分流矩阵：

| 风险类别 | 适用阶段 | 必须项 | 不应要求/可延后项 |
|---|---|---|---|
| 编码与兼容 | A1/A2、wire/checkpoint/replay | 黄金字节、严格/兼容 decode 矩阵、旧 fixture、hash/replay 连续性、边界与静态守卫 | 统计 A/B、篮球反事实和多场比赛；它们不能证明 byte compatibility |
| 只读工具 | Step 0.1 | feature-off/on 不改变权威结果；采样对准实际时点；被声称的 trace coverage 实际非空 | 为了让 buffer 非空而要求每种边缘事件必定出现；低频分支可以用可控 fixture 单独覆盖 |
| 单纯估值语义 | B | 纯输入差分、动作 mask 不变、release/RNG 不变；普通及 `baseline-probe` 两构建；固定 spec/seed 的候选分数与接受/执行分布对照 | 没有预测器时要求 drive terminal form 与真实未来一致；把进球率短样本显著性当硬 gate |
| 动力学/接触 | C/D | 纯函数边界、真实运动分支集成、helper pre/post、CCD entry/exit；`None` 精确 legacy 对照；碰撞后接受下游修正 | 要求 post-CCD 状态等于 pre-CCD helper 输出；要求所有 cohort 每个 seed 都单调改善 |
| 安全熔断 | E1 | 几何/连续路径的确定性阈值检查；逐段 worst-case 和 breach 归因；任何实际 breach 保持 fail | 以样本平均、命中统计或多 seed 显著性抵销确定性安全违例 |
| 行为/校准 | E2–H 及后续真实感结论 | 变更前登记反事实方向、对照、过程指标、分母、效应区间和不利结果 | 三个诊断 seed 宣称统计显著/联盟普适；要求每个切片都产生预设动作 |

**停止/继续规则：**G0 兼容/规则硬门失败，或 E1 报告有效 CCD breach，阻塞所有依赖该契约的行为变更；单测/编译失败先修。G1 源语义失败，阻塞该路径，不要求放弃无关路径。G2 因样本不足只能 `INCONCLUSIVE`，可继续不依赖该效果结论的工作，但不得宣称因果效果通过。G3 未做多队 held-out 时只能声明工程/有限场景验证，不能宣称普适真实性。只读分析、修测试、写报告均可继续，除非它会改变被门禁冻结的行为。

**对先前门槛的具体裁定：**

- “无样本即不足以验收”仅适用于声称的 cohort/行为路径；它不能要求随机跑满比赛碰巧出现 Floater、扣篮、犯规等低频样本。对可构造的语义/边界情况用确定 fixture，对真实频率用实际 sample denominator 并允许 `INCONCLUSIVE`。
- `seeds 33/34/35` 是 smoke/regression anchors，不是充分的 paired-effect 样本量。H 需要预先选定更大的 seeds/config 计划或清楚限定为 exploratory；不临时加 seed 直到显著。
- “任何一条 CCD breach 即停止”是安全 invariant，可以严格；其适用区间必须是源实际积分段、队友配对和分离约束真正适用的时刻，不包括 depenetration 前故意注入的重叠。1 mm 是检查裕度，不是容许物理穿透 1 mm；数值容差只用于浮点比较，并需给出解析最小距离误差上界。
- “R1/无动力学 baseline”是实验配置，不是新 commit 的必要条件；在同一 tree 下用相同 `MatchInitSpecV2`、显式 `shot_kinematics=None`，另跑 baseline-probe 构建即可。对本地未提交开发，要记录 tree diff/hash，不能伪造一个 commit ref。
- “每阶段都至少配对 A/B against predecessor”只用于会改变可观测/权威行为的阶段。A1/A2 用零漂移/旧档兼容测试替代行为 A/B；只读探针用 on/off 等价；纯测试/文档阶段不得被迫跑 full matches。
- “合法动作集合不变”限于仅改评分/运动学参数的阶段；明确要改变资格规则的后续授权阶段必须有单独规则评审，不可拿此不变量悄悄阻止设计目标。
- 现有 goal tracker 中 A2、Step 0.1 的 evidence 本身写明广域兼容/完整 Box Score 等缺口，虽然状态为 complete。它们的状态不能满足本章 G0；继续 C 前需将缺口列入风险登记并确认它们是否确实阻塞 C。默认原则：对 C 的 state/wire 不触碰时，A2 遗留 replay gate 可并行补证，但不能宣称整个前置链全部闭合；若 C 要读写受 A2 影响的 lifecycle/state 字段，则先闭合对应子集。

当前 C 的具体 gate 应只验用户/工程合同需要的三个场景： (a) 无接触、地面、真实 GroundPrep owner，验证配置 helper 的速度和 bearing；(b) 有队友/防守接触，记录 helper→contact→CCD 每阶段，确认 CCD 仍是最终位置/速度权威；(c) `shot_kinematics=None` 对同一 GroundPrep fixture 逐字段保留旧 helper 路径。配置值须取合法范围内明确的测试值，不得把范围上下限都当生产推荐值。C 不应要求篮赛命中率变化或全场“零碰撞”；这些不是 GroundPrep helper 的可识别因果终点。

## 13. 真实性指标与反事实验收

### 指标分层

1. **约束层**：规则、CCD、确定性、有效性、无越权观察。
2. **过程层**：出手前速度/朝向、实际路线、到位时间、拦截窗口、掩护被真正利用的比例、补防与回位时间。
3. **结果层**：各类出手质量与命中、TOV、犯规、篮板、效率和节奏。
4. **因果层**：同一 Slice 上的局部变化是否按对应机制改变候选、可行性、空间和结果。

每项报告必须给分母、`n`、分位数和筛选条件。Seeds `[33,34,35]` 是重现实验锚点，不足以单独承担联盟级标定。此前 12 场篮球统计和三个 seeds 的 motion audit 是不同历史基线，不能混用或声称代表当前新版本。

### 反事实方向，不是动作脚本

| 干预 | 应验证的篮球机制 | 不应强制的结果 |
|---|---|---|
| 换防 Drop → Switch | 切入路线、错位、顺下与外线窗口的分布改变 | 每次都强制投小防大 |
| 射手提升 | 防守放空/帮助/回位的分布发生变化 | 直接给全队固定分值奖励 |
| 掩护人移远 | 掩护抵达更晚、等待成本增加 | 持球人必须等或必须拒绝 |
| 扑防者起始朝向变化 | 有效到达时间和出手窗口变化 | 用距离阈值强制空位 |
| 弱侧协防位置变化 | 突破与外线优势之间发生转移 | 直接给某个传球候选加常数 |
| 球员疲劳变化 | 可持续速度、执行与恢复成本变化 | 只扣静态命中率而不改运动 |

## 14. 明确反对的“快速修复”

在有可靠因果证据前，不建议：

- 为达到现实三分比例而直接降 `3PA%`；
- 为提高失误而全局上调传球/运球失误概率；
- 因“0 扣篮”直接放宽所有球员、所有角度的扣篮阈值；
- 因“希望每个战术多打”强制主战战术动作脚本；
- 因“静站不够篮球”让所有无球球员固定等待 2–3 拍；
- 用统一 reward bonus 代替动作可行性与风险模型；
- 把默认全局观察换成局部视野后，不经信息边界与行为影响测试就宣称更真实；
- 在未知队友 CCD 是否违反距离约束时先放松队友分离；
- 把视觉平滑当成权威运动改善。

这些操作可能短期改善一项汇总数字，却会让决策更容易脚本化、更难解释。

## 15. 新增文档与维护方式

建议本设计文档作为新的实施指导，链接自 `docs/ARCHITECTURE.md` 和 `docs/BASKETBALL_REALISM_PLAN.md`。每进入一个阶段，只把**已核实源代码现状、测试实际结论、未解决矛盾**更新进文档。设计假设与已交付事实要使用不同的状态标签。

每一阶段至少交付：

```text
Design contract
Changed symbols and state ownership
Decision / movement causal traces
Single-factor paired A/B against immediate predecessor
Rule and checkpoint regression tests
Counterfactual slice regression set
Metrics with denominators and seeds
Decision on continue / revise / stop
```

实现后的文档应记录哪些 if/else 是规则、哪些是候选生成、哪些是政策偏好、哪些是数值安全边界。这样“避免硬编码球员决策逻辑”才能成为可审计工程标准，而不是一句无法验收的口号。

## 16. 当前可执行建议

1. **先暂停继续扩写 v30+ 的全量合同。** v29 保留为 `A1–D + E.1` 的底层工程合同，但并不等于全面篮球决策方案。
2. **先将 0.1 探针交付并验证零扰动。** 当前已存在的 `motion_baseline` 只能提供有限历史场次聚合；其 screen-readiness 读数不能当作决策入口因果证据。
3. **以只读决策账本核查候选、估值与执行路径，特别核对 bonus 堆叠和预测/执行偏差。**
4. **按 v29 推进 A1–D；E 只先做硬审计，再按 E.2a/b/c 单独变更。**
5. **G 以真实 `step_live_ball` 时序实施，修复 EPV Hold 风险双计后再做等待收益。**
6. **完成一组可靠 Slice 反事实锚点后，才设计可达性与优势投影层。**
7. **所有行为修改按“规则判例 → 单因素 A/B → 反事实方向 → 多队多 seed 标定”推进；统计区间是验收结果，不是逐动作决策脚本。**

最终成功标准不是球员执行了更多不同动作，而是相同的规则、物理、战术任务和局部信息，在防守选择、身体状态、时间压力和球员能力改变时，能够自然地产生可解释、可复现、具有篮球因果关系的不同比赛过程。
