# ISS-012 根因定位报告：NBA 进攻三秒与无球离区行为

> 状态：**部分根因已定位；目标振荡的完整来源仍未定位。没有引擎改动**。本报告把已经能由源代码、录像帧和事件相互印证的机制，与还不能下结论的部分分开，供用户审阅后再做详细设计。基线提交 `7b507b9`。
> 后续进展：`ISS-012` 已基于本定位完成修复（见 [CODE_ISSUES.md](CODE_ISSUES.md)），以下保留该阶段的根因定位原文。

## 1. 结论摘要

ISS-012 不是一个单独的「离区速度阈值不合适」问题，至少包含三种不同路径：

1. **目标偏向篮下的无球玩家**：当当前进攻者在 `Drive` 状态时，所有非持球者会优先调用 `compute_drive_and_react_relocation`。该函数会让距筐 <3.8 m 的球员去「Opposite Dunker Spot」，不看 `paint_timer_ds`；此前加入的 `paint_timer_ds >= 17` 退区覆盖只能落在这条分支之后，不能改变它已经 `return` 的路径。这解释了 dunker-spot 内线站桩三秒的一个明确机制。
2. **目标被下游队友分离器偏转**：即使包装层已经把目标设到罚球线外，`separate_offensive_targets` 仍可能在保持队友目标间距时把目标推回限制区；当前后者只约束目标间距，不知道进攻三秒计时。种子 42 的 Jrue 有逐拍证据：包装层目标 (11.03,-3.49) 在 `plans` 中变为 (11.03,-3.49)，队友分离后 effective target 被拉回至 (10.43,-3.70) 一带，方向仍不足以把足迹从限制区清出；第 3992 拍更发生与 Jokić 的 CCD 接触，把离区速度冲量改向。
3. **正常离区宽限被短时碰撞打断**：`check_paint_clocks` 用每拍碰撞后的速度判断离区宽限，但没有记住「当前退出承诺」或路径进度；速度低于阈值的一拍就不刷新 grace。种子 42 第 3992 拍为直接证据：Jrue (#0) 当时已从罚球线边缘沿目标向外移动，撞上 Jokić (#19) 后速度由 (-0.608,-3.716) 变为 (0.459,0.425) m/s；paint timer 从 27 继续加到 28，已有 grace 从 5 减到 4，之后几拍没有合适的出区速度，grace 归零；在第 3996 拍吹三秒。这里只能说这是**一例直接贡献因素**，不能把所有无球三秒都归因于碰撞。

另外，旧报告把剩余三秒案例归纳成「dunker spot 与底角之间逐拍交替」过于笼统。目标确有阶段性转移，但可能对应动作结束、持球人进入/退出 `Drive`、战术阶段推进、裁判把球判死等状态变化；不是已经证明的同一函数随机抖动。本报告不把它表述为已确诊的独立 bug。

**规则计时基本按设计工作**：进攻队控制且在前场时，球员身体足迹与限制区相交就累计个人 paint timer；球出前场、球员足迹离区、或投篮飞行时计时重置；超过 30 个 live 计时单位且没有 grace / 合法 finishing drive 才吹。错误主要在行为/接触层无法在计时到期前完成离区、目标被覆盖或接触后没有持续离区认定，而不是发现了“裁判在球员已经离区后仍吹”的证据。

## 2. 范围、基线、定义

### 2.1 基线数据

使用现成全场真值，未修改、未重跑引擎：

- 第一场：NBA，波士顿五外 vs 丹佛高位，种子 42；`target/filmroom/full42.json`（30,786 帧，117:107）。`VIO_OFF_3S` 17 次，其中 7 次当拍 offender 是 ball owner；有非持球球员的违规，也有 catch/pass 交接时立即违例。
- 第二场：NBA，湾区传切 vs 铁血双塔，种子 7；`target/filmroom/game2.json`（30,983 帧，92:131）。`VIO_OFF_3S` 18 次，只有 3 次 offender 是当拍 ball owner；第 1785、1959、2478 等拍可见无球者在限制区内慢跑后被吹。
- 电影室数据为旧引擎版本。`target/filmroom/full42-after.json`、`game2-after.json` 是 ISS-011/013 暂时包含 ISS-012 试做补丁时的诊断输出，不能作为当前实现的基线，也没有被本报告用于声称修复效果。

### 2.2 本报告使用的三秒含义

限制区不是「圆点的中心落在矩形内」：引擎当前用 `CourtGeometry::footprint_intersects_paint(x,y,attack_dir,0,radius)`，按足迹与限制区交叠计算。计时只对进攻方 active lineup 中球员进行；NBA offensive three-second clock 一旦在前场团队控制下满足区域条件便逐 tick 推进。

## 3. 代码因果链（当前实现，未改）

### 3.1 规则计时与判罚

1. `SimulationEngine::step_live_ball` 中，在运球 / 持球决策、live contact 处理之后调用 `check_paint_clocks(off_side)`；传球分支在每拍落点/接球处理、CCD 后也调用该函数。见 `crates/hoops-core/src/engine/mod.rs` 约 6335、6707 行。
2. `SimulationEngine::check_paint_clocks`，`crates/hoops-core/src/engine/rules_commit.rs:1756`：
   - 仅 `LiveBall | ShotInFlight` 且 `game_clock_ticked_this_step` 时执行；
   - 不在前场时所有人的 timer 清零；
   - 对进攻球员，如果 shot in flight 或 footprint 不与限制区相交，`paint_timer_ds=0`；否则累计；
   - `vy·sign(y)>1.0` 或 `−attack_dir·vx>1.2` 时设置 `exiting_paint_grace_ticks=5`；
   - 计时 >30、grace=0 且不满足 finishing drive 时，发 `VIO_OFF_3S` 并进入 turnover/ruling 管线。
3. `step_live_ball` 每 tick 尾部推进 `exiting_paint_grace_ticks`，见 `crates/hoops-core/src/engine/mod.rs:7285`。它是短暂倒计时，不保存进度，也不校验当前跑位目标是否在限制区外。
4. 三秒裁决由 `trigger_turnover_stoppage` 转入 pending-ruling/commit 流；没有证据显示它使用错队、错位置或错误地把进攻三秒当成防守三秒。

### 3.2 无球目标生成

`step_player_kinematics_and_ccd`，`mod.rs:6687` 起：逐人调用 `compute_offense_kinematic_target` (`offense.rs:1076`) 得到 `(tx,ty,action_override,speed_scale,cut_trigger)`，随后有以下优先级：

1. 传球接球人必须走到传球落点。
2. transition 推进 / transition lanes。
3. 当前持球人正在 drive 时沿动态 drive target 移动。
4. playbook phase 的实际动作（V1 action 或 V2 投影） + stateful off-ball cut。
5. 对非持球球员：若 handler is driving，直接调用 `compute_drive_and_react_relocation` 并 **立即 return**。
6. 否则，根据 defender 距离、空切条件、playbook action、spacing potential field 计算目标。

`compute_drive_and_react_relocation` 在 `crates/hoops-core/src/tactics/mod.rs:1772`：若球员距筐 <3.8 m 或三分能力 <74，返回篮筐另一侧 dunker spot `(rim−1.45, opposite_drive_side*2.05)`；否则按强弱侧、持球方向、距离等选 lift/wing/corner/slot。它没有读取 `paint_timer_ds`。

**关键优先级发现**：引擎循环中 `handler_is_driving` 基于本拍持球人的 `action_state == Drive && timer > 0` (`mod.rs:6720`)；上面的 `compute_offense_kinematic_target` 在这个分支返回后，调用处较晚的 `paint_timer_ds >=17` 离区目标才会执行。因此在实际路径中，“当前 handler 正 drive”时，后续 exit override 并没有机会执行。

### 3.3 目标从 intent 到身体运动

目标不是一条不可变直通线：

1. 每个进攻球员先有个人 `OffensePlan`。
2. `separate_offensive_targets` (`offense.rs:802`) 对队友预测目标做 3 遍分离，普通目标间距约 2.5 m，掩护/DHO 另有阈值；按 handler/receiver/screen 优先级选谁移动，边线附近还可能改为切向解冲突。它可能改写 `plans` 中的 `x/y`，但不考虑 paint timer。
3. 计划生效时 `step_player_kinematics_and_ccd` 对 player spacing potential 再推 `eff_tx/eff_ty`，有时还由 `NavigationVelocity::reentry_target` 覆盖目标；随后 `steer_player_velocity` 将目标、速度 cap、加速度、急停距离、导航速度状态转为期望速度。
4. `enforce_offensive_separation` (`engine/offense.rs:912`) 会再依据队友短时预测间距调整 actor 的速度；体–体接触再由 `apply_physical_body_contact_mechanics` (`engine/physics.rs:540`) 和 `run_swept_ccd_step` (`physics/mod.rs:841`) 修改速度/位置。
5. 因而规则层读到的是当前 tick 已经完成碰撞处理后的真实位置/速度；策略计划的“目标在区外”不能当作已离区的规则事实。

## 4. 拍号级证据

### 4.1 反例：正确离区目标被队友分离器偏回限制区，且后续被碰撞打断

种子 42 第 3996 拍 Jrue Holiday（roster 0，Home）的进攻三秒：

- 第 3976 拍传球由 Jayson Tatum (#3) 向 Derrick White (#1) 释放；第 3987 拍 White 接球。Jrue #0 是无球球员，并非 offender 的持球计时误判。
- 对 #0 的 trace：第 3982 拍 paint timer=17，原 playbook 目标 `(13.12, 6.77)`；随计时越过 17，`step_player_kinematics_and_ccd` 的出口覆盖目标变为 `(11.03, -3.49)`，`speed_scale=0.78`。这个目标位于区外，说明出口覆盖本身确实执行了。
- 同拍在 `separate_offensive_targets` 前，`plan=(11.03,-3.49)`；进入运动执行时，有效目标开始偏移：第 3991 `(10.91,-3.48)`、第 3992 `(10.73,-3.51)`、第 3993 `(10.52,-3.61)`、第 3995 `(10.53,-3.71)`。球员身体半径约 0.25 m；第 3995 位置 `(9.197,-2.602)`，足迹仍交叠限制区。`separate_offensive_targets` 的 `min_sep` 冲突推力持续作用，生成的有效目标把运动轨迹朝限制区边缘横向挤压，而非确保快速越过 footprint 边界。
- **亚拍物理反例**：第 3991 Jrue 速度 `(-0.608,-3.716)m/s`，确实以向外分量跑出；第 3992 Jrue 与 Jokić (#19) 的 Swept CCD 接触距离约 0.596 m，接触前法向 closing speed 7.276 m/s。接触后速度变为 `(0.459,0.425)m/s`；规则路径记录 paint timer 27→28，grace 5→4。后续有效目标/碰撞没有在 grace 到期前把足迹带离区；第 3996 footprint 仍在区内，timer 到 31，grace=0，吹哨。
- 最小反例范围：将第 3992 拍这次单一跨队 CCD 接触移除，Jrue 在第 3996 拍时仍持球方传球后在罚球区内，但**不会**在原第 3996 拍吹哨（会继续移动；此后比赛轨迹分叉，不能用后续全场事件数量做单变量结论）。这表明接触是该次 grace 归零的直接促成条件，不代表所有三秒案例都由接触引起。

这是机制已定位的一个案例：**离区意图在速度约束/队友分离/接触反冲下没有变成成功离区的物理事实，规则正确继续计时**。不能只通过把 5-tick grace 变长来解决，否则只是给接触无限续时。

### 4.2 接球当拍被吹：状态变化后，传球已完成但脚已在限制区

种子 42 第 19988 拍 Derrick White (#1) 接到 Horford (#7) 的传球，同时被吹进攻三秒：

- tick 19980 `PassReleased`，19988 同拍先发 `PassCompleted{passer:7, catcher:1}`，再发 `ViolationTriggered{offender:1, VIO_OFF_3S}`。
- 前 10 拍 White 在限制区边缘/以内（tick 19978–19988 由 `full42.json` 帧对齐），不是持球后控球了 3 秒。这是一个**到达传球落点时已经累计达到 3 秒**的实时状态问题。
- 物理记录与事件顺序表明：接球成功并不会给限制区时钟宽限；篮球规则的 3 秒也不因接球而重置。要避免这一情形，进攻无球队员必须在队友传球前就完成区域清理，或者传球选择不应把落点设在持续占区者的脚下。

### 4.3 驱动/挡拆分支下计时逻辑豁免对象不一致

种子 7 在 1785、1959、2478 拍等可复现：

- 这些事件 offender 都不是当拍球员；ball state 为 live dribble，offender action 为 Jog，位置在进攻端的 paint。
- 这证明不仅是「持球人停球不动」；无球的 roll、掩护、低位或重新定位行为也可能让足迹在 paint 内累计到 31 拍。
- 候选返回路径中特别需要审查：`handler_is_driving` relocation 对 paint 占位者优先 `DunkerSpot`；活跃 roll (`akind=3`) 的 handler-drive 分支有另一组 Roll/DunkerSpot 返回；状态式 Pass&Cut 的前 6 拍继续 dive，之后才 clear。它们都是动作设计路径，不能由规则层 grace 参数来修复。

### 4.4 接触不可当成「规则允许永久驻留」

`exiting_paint_grace_ticks` 每次被命中离区速度条件就重置为 5，本身最多表示一个短暂离区动作。如果球员碰撞后静止、向内或平行侧滑，继续在区内，规则停止续 grace 是合理的；此次问题是**战术出口路径与碰撞反应没有维持离区目的**。保持规则层对实际足迹的判定，修复方向应该是在决策/导航/接触后动作层表达并兑现离区，而不是宽免三秒或空气墙。

## 5. 已证实与未证实

### 已证实

- footprint 判定、30 tick 规则阈值、边缘速度 grace 与事件触发链在 Jrue 案例中按代码执行。
- 无球三秒并非少数；两场全场都出现，种子 7 只有 3/18 offender 当拍是 owner，种子 42 7/17。
- 当前 handler-drive 的无球 relocation 明确有 dunker-spot 目标分支；固定 `paint_timer_ds` exit override 在其早返回之后，不能修这一分支。
- 目标层和身体执行层不是同一层；计划目标仍在区外，并不保证最终 actor 速度/位移沿该方向。
- 至少 Jrue 的一个无球三秒，接触冲量直接打断离区速度和 grace。

### 未证实 / 不写成根因

- 两场中“dunker spot 和底角反复变化”是不是多个不同分支（drive read、playbook phase、角色/目标重绑定、screen/cut 状态）导致，还没有用同一球员单一回合从生成函数返回值逐拍完整记录。当前只能说每拍 `action_kind` / phase 会变化；不能断言为某单一功能振荡。
- `separate_offensive_targets` 的队友分离是否是所有三秒的主因：只在 Jrue 案例检测到它修改目标；其他场景尚未量化。
- contact 后是否因为 contact recovery braking、`enforce_offensive_separation`、intent replan、或下一拍 playbook action 导致目标反转：已证明 `apply_physical_body_contact_mechanics` 能造成速度突变，但哪个下游分支造成后续路径仍未完全剥离。
- 所有非持球三秒是否该靠提前跑出 paint：需要逐条 rulebook 场景分类；例如合法掩护触碰、投篮/进攻篮板、持球 drive、队友意外传球可能需要不同处理。

## 6. 下一阶段的详细设计输入（本报告不是设计批准）

详细设计前先需要确认这份根因报告。候选设计约束（非参数方案，不是实施决定）：

1. **动作语义**：当球员因 screen/roll/cut/spacing 进入 paint，动作计划必须具备明确终态（finish / screen seal / rebound / clear），不是在持球人 drive 时无条件送进 dunker spot。
2. **离区意图持久性**：离区不是每 tick 重新由一组静态目标覆盖；在真实接触/避碰后保留当前承诺，直到 footprint 真正离区、角色被明确动作取代、球死/投篮重置 timer。不能只是加长 grace。
3. **全链路约束**：目标分离、接球目标优先、团队 spacing、re-entry 与 CCD 速度修正都应该知晓「此球员必须退出限制区」的有效意图；若别的合法动作优先级更高，应由动作语义明确授权，而不是隐式写目标覆盖。
4. **规则维持现状**：裁判仍按当前 footprint 与计时判罚；3-second timer 不因为玩家速度朝某方向就预先暂停，只有 NBA 规则明确允许的情形才暂停/重置。
5. **验证**：固定种子中自然触发和只改变一个触发条件的反例；同时覆盖正在 drive 的 handler、space anchor roll、non-handler catch/pass 同拍违例、screen/putback/shot-flight 重置；重放片段能看到目标与动作意图状态。

## 7. 临时诊断的清理

为定位使用的 `HOOPS_ROOT_TRACE`、接触单拍反事实、`HOOPS_TRACE_*` 临时输出全部在报告落盘前清除。只读原始证据仍在 `target/filmroom/full42.json`、`game2.json`、`/tmp/rootcause42.json`；无引擎源代码变更随报告提交。
