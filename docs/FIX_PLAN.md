# 修改方案：基于两场整场复盘与代码问题账本

> 对象：`docs/CODE_ISSUES.md` 的 `ISS-001`–`ISS-010`，加上两场整场复盘新定位的四个代码缺陷（`ISS-011`–`ISS-014`）。设计北极星见 [BASKETBALL_CAPABILITIES.md](BASKETBALL_CAPABILITIES.md)。补能力期间门禁与标定冻结：本方案不改 tunables、不调合格线、不为了恢复绿色改模拟。
> **文档定位**：本文件保留整场复盘后的初始修复设计；`ISS-012` 根因定位见 [ROOT_CAUSE_ISS-012.md](ROOT_CAUSE_ISS-012.md)，录像复盘专项见 [FILMROOM_FIX_PLAN.md](FILMROOM_FIX_PLAN.md)，各条目最新 `Fixed`/`Open` 状态以 [CODE_ISSUES.md](CODE_ISSUES.md) 为准。

## 0. 原则与交付物

- **结果由动作生成。** 先有可发生的动作与接触，再有裁决；禁止用属性概率跳过先决条件（封盖、抢断、争球、补篮都是如此）。RNG 只表达动作误差和裁判观察误差。
- **一项能力的最小交付物**：能自然触发的可复现场景（固定种子+拍号）、只改变关键条件的反例、物理/计时/规则三层证据、同时间轴的可读回放。选择频率与联盟统计留给解冻后的统一标定。
- **兼容边界**：`PublicFrameV1` 与事件布局不就地改；新增事实走带版本的可选轨或新事件码；旧录像仍可播放，旧版本重演不承诺用新引擎逐拍一致。`EngineTunables` 不新增字段；若必须，走修订 3 并保留修订 2 读写。
- **每一项都落到现有管线**：`观察 → 选择 → 动作 → 亚拍物理事实 → 初判/复核/提交 → 统计与画面`，不另造裁判或物理旁路。

## 1. 两场实证总表

| 场次 | 对阵 / 种子 | 比分 | 回合 | 投篮 | 三分 | 罚球 | 失误(抢断) | 封盖 | 干扰球 | 进攻三秒 | 出界(松球) | 跳球 |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 波士顿五外 vs 丹佛高位 / 42 | 117:107 | 197 | 179 | 84 中 31 (36.9%) | 57 中 43 | 26 (0) | 2 | 2 | 17 | 14 (11) | 3 |
| 2 | 湾区传切 vs 铁血双塔 / 7 | 92:131 | 236 | 206 | 83 中 23 (27.7%) | 68 中 38 | 37 (2) | 4 | 5 | 18 | 7 (7) | **19** |

两场共同复现：持球人原地运球直至进攻三秒或游走（场 1 第 56–84 拍、场 2 第 1785 拍）；无球进攻球员在三秒区慢跑绕行被吹三秒（场 2 的 18 次里 15 次为无球 `jog`，持球者在区内连续 29–37 拍）；松球无人追抢直接滚出界；接球→三分出手固定 10 拍；犯规只有投篮/伸手/阻挡三类，0 撞人、0 非法掩护、0 松球犯规；`PossessionEstablished` 重复发射；扣篮用跳投弹道、底角三分不中全是 RimOut。

场 2 新暴露：罚球卡位几何导致**每次末罚变中圈争球并取消命中**（19 次跳球里 18 次来自末罚，罚球命中率因此虚低到 55.9%）；双塔阵容干扰球 5 次、背打 77 次；传切阵容 180 次突破中 75%以传球结束、投篮命中率偏低。

## 2. 建议新增的代码问题

| ID | 领域 | 摘要 | 证据 |
| --- | --- | --- | --- |
| `ISS-011` | 规则/罚球 | 卡位槽位放在 \|y\| = 2.70 m，限制区边缘 2.438 m，碰撞半径 < 0.2616 m（体重 < 95 kg）的占位球员被判「离开槽位」→ 两队同时违例 → 中圈争球；命中被 `offense_violation` 取消 | 场 2 第 682 拍 Andrew Wiggins 罚球：Curry(84 kg)、McDaniels(84 kg)、Conley(79 kg) 均在槽位却被判违例；17/17 末罚→`ResumeJumpBall` |
| `ISS-012` | 规则/三秒 | 三秒「正在离区」判据 `vy·sign(y) > 1.0 \|\| −attack_dir·vx > 1.2` 对无球慢跑绕圈无效，无球球员在区内 29–37 拍后违例 | 场 2 第 1785/2478/7561 拍等 15 例，动作均为 `jog` |
| `ISS-013` | 记录/事件 | 接球脱手后由目标球员回收时，走 `ReboundScramble` 路径发射第二个同 `possession_id` 的 `PossessionEstablished(trig=4)`，且没有 `PassCompleted` | 场 1 第 1212–1222 拍；253 次事件 vs 197 回合 |
| `ISS-014` | 动作/节奏 | 接球后出手被决策节拍（7 拍）与固定前摇量化为 10 拍；Catch 固定 4 拍、C&S 前摇 2–3 拍、中间夹 1 拍 dribble | 场 1 74 次接投 47 次恰为 10 拍；场 2 二分接投峰值在 3–4 拍 |

## 3. 逐项修改方案

### ISS-001 跳球/争球：从抽签到可争抢的松球

**目标行为**：球被抛起到真实顶点；两名跳球者在顶点后可用手触及；拨球方向由触球点与手部相对位置决定；球成为松球飞向可预测落区；场上任意球员按位置与反应争抢；首个建立控制的球员决定球权，FIBA 箭头判给**没有**首次队控制的一方（Art. 12.6.2），NBA 的争球局面则由实际跳球恢复。

**改动设计**
1. `engine/mod.rs::step_jump_ball`：保留抛球与 `reach_score` 的起跳时机权重，但把「抽签选胜方 + 定向飞向 `preferred_handler_pos`」改为：在 `vz < 0` 且球进入跳球者可触及高度区间时，用双方 `standing_reach + vertical + 当前 z` 做可达性判断，仅可达者参与；触球结果采样为 `{拨球方向角、速度、是否漏拨}`，方向以两名跳球者连线为基准加误差；此后球为 `BallState::Loose`，由 `step_live_ball` 的松球分支自然推进（已有 `advance_ball_with_floor`），不再写 `possession_side`。
2. 首次控制：沿用 `step_live_ball` 第 5694–5760 拍的「无球权松球→建立控制」分支，但把「把球交到预设 PG 手里」改为「由实际触球并建立 `Held` 的球员控制」；`PossessionEstablished.trigger_kind=0` 的 `handler_roster_idx` 取实际控制者。
3. 箭头：`possession_arrow` 只在首次**队控制**建立时设置（FIBA 12.6.2：未获首次控制的一方）；NBA 开局不使用箭头，但保留 `opening_tip_winner` 用于第二节发球权（Rule 6 §I-2）。所有 `ResumeJumpBall`/争球局面统一走同一物理路径；FIBA 用箭头发球，NBA 实际跳球。
4. `HELD_BALL`（`offense.rs` 第 2086 拍附近的夹击分支）：增加「双方手部同时牢固接触球 ≥ N 拍」的物理条件，而不是夹击压力直接开哨。
5. 画面：跳球者在 `ReboundJump` 期间输出真实 `z_m`（公开帧已有腾空标志；增加可选表现轨提供高度），拨球瞬间产生事件 `JumpBallTapped{tapper, touch_xy}` 供战报与音效。

**验收**：种子 42/7 开局可复现「主队拨球、客队球员抓稳」或「拨球者自己控制」两种结果；反例：上升段触球为 `VIO_JUMP_BALL`、无人可及时球落地进入松球争抢。回放可逐步指出拨球者、抓球者、首次队控制时刻、箭头归属。
**依赖**：ISS-003 的松球追抢目标（跳球后的松球需要无球球员争抢）。

### ISS-002 `pass_kind` 编码统一

**改动**：在 `wire_schema_v1/enums.rs` 新增 `PassKind { Chest=0, Bounce=1, Lob=2, Outlet=3, Reserved=4, Handoff=5 }` 及 `from_u8/to_u8`，`physics/pass.rs` 常量改为引用该枚举；`select_pass_kind` 返回枚举；`shot_mix.rs::PASS_KIND_NAMES` 与 `pbp_zh.rs` 的文案表改为由枚举派生（`4` 显式为「保留」，战报不退化）。补 `pbp_zh` 与 `shot_mix` 的映射测试（每种 kind 一条）。事件布局不变（仍写 `u8`）。

### ISS-003 抢断与松球争抢

**目标行为**：持球压迫下可发生合法掏球/切球；无球贴防可绕前拨球；拨球后球为松球，附近球员按距离与反应追抢；合法切球（手先触球）与打手（手触手/臂）由接触点区分。

**改动设计**
1. **手部可达模型**（复用 ISS-004 的手轨迹）：防守人对持球人的「球」做扫掠可达判断；每拍对可及的持球人以 `steal_hazard_base × 属性 × 球暴露度`（运球高度/合球/护球）采样抢夺结果：`干净切球`（球 Loose，初速由手与球相对位置给出）、`打手`（走 `FOUL_REACH_COMMON`）、`无效果`。替换现有「启动突破时 `p_strip` 抽签直接换手」的两处（`offense.rs` 2141–2157、2861–2905），`award_live_steal` 只在防守人实际建立控制后触发。
2. **无球拨球**：对传球走廊已有 `interception_sample` 与 `compute_pass_intercept_prob`（`mod.rs` 5768–6060），增加「拨球不控制」结果：`p_defl` 命中时球变 Loose 并计入 `deflection`，不直接 `is_live_steal`；抢断归因延后到控制建立时按「令对方失去控制」的统计规则记给拨球者。
3. **松球追抢目标**：`compute_offense_kinematic_target` / 防守目标在 `ball_state == Loose` 时，对球落点预测（抛物线落地 + 滚动衰减，`ball_ground_params`）最近的 2–3 名球员给追抢目标；其余球员按战术回位。`step_rebound_scramble` 的候选集不再只按「距球 ≤ reach」筛选，而是按「预测落点 + 可达时间」排序。
4. **规则**：`clear_path_qualifies`/transition take 的「不打球」判定从这里的事实派生：有向球伸手且手先触球 → 打球；否则为 take foul。这样 ISS-007 的自然触发条件随本项一起成立。
5. **统计**：`TurnoverCommitted.is_live_steal` 只在防守方控制后置位；`PassIntercepted` 增加 `deflected_only` 标志。

**验收**：种子 42 全场抢断从 0 升到与压迫次数成比例；拨球→己队回收不计抢断；松球出界前至少有一名球员朝落点移动（第 8839 拍反例变成正例）；打手与切球在同一接触点可区分。
**风险**：抢断过频会拉高失误率——解冻后再看分布，不在本项调常量。

### ISS-004 投篮：封盖、弹道、干扰球

**改动设计**
1. **按出手形式定义出手点与初速**：`launch_velocity` 增加 `ShotForm` 维度——扣篮：从手到筐口的直线段（无抛物线，`flight_s ≤ 3` 拍，出手高度随 `vertical`/`standing_reach`）、上篮：低弧线、擦板点由 `attack_dir` 与角度决定、跳投：现弧线；底角三分的擦板/不擦板由 `release_y` 决定。`IntendedOutcomeClass` 继续决定「进/不进」，但**物理路径**由形式决定；RimOut 的弹向由触筐点法线给出，不再固定模板。
2. **封盖改为手–球扫掠**：删除 `compute_shot_probabilities` 里离手前抽样的 `p_blk_tov`（`resolve/mod.rs` 177、246–262），封盖只在 `step_shot_in_flight` 的 `shot_hand_contacts` 得到亚拍接触时成立（已有 Blocked 路径），并把接触时的手位置/速度写入 `ShotTelemetryPublic` 新字段（走版本化表现轨）。起跳时机沿用 `shot_windup_params[3]` 的防守起跳距离，但起跳后必须有真实 `z_m` 轨迹参与可达判断。
3. **干扰球对称**：`evaluate_flight_touch` 的进攻分支（`BasketInterferenceOffenseCancel`）当前在 `step_shot_in_flight` 中 `unreachable!`（第 3785 拍）——补齐：进攻球员手部触及下落中的球/筐时按 NBA Rule 11 / FIBA Art. 31 判进攻干扰，取消得分或判违例；FIBA 触圈后可打球的规则用同一接触事实。
4. **扣篮命中率**：扣篮的「进」仍由 `IntendedOutcomeClass` 决定，但物理上扣飞只能是「手未及筐」的情况，不能再出现 3.1 m 空位弹筐 8 拍。

**验收**：扣篮 11 次命中 ≥ 9（种子 42）；底角三分不中出现 Airball/短投/长投；出现一次进攻干扰球；封盖事件带接触点。
**依赖**：ISS-003 共用手部模型；表现轨见 §4 呈现。

### ISS-005 战术图采用与 `pnr_read_branch`

**改动**：`pnr_read_branch == 5` 改为派生量（由 `SwitchIsoState` 的清边状态机计算），`SelfCoachFrameSidecar.decision_action` 与无球清边站位由同一状态机驱动；主战战术（`spread_pnr`、`spain_pnr`、`horns_flare`、`split_action`）迁移到 `CompiledPlayNodeV2` 的图分支，并以 `diag_offense_states` 的诊断断言改为「每场至少自然走过一次分支 X」。本项缺少两场之外的实证，放在 ISS-003/004 之后做，避免与动作模型互相拉扯。

### ISS-006 联防轮转与配置冲突

1. `defense.rs` 的 `zone_2_3`（第 1458 拍附近）：增加高位肘区接球（`x` 在罚球线 ±1 m、\|y\| < 2.5）时的轮转链——中锋上提顶防、弱侧翼下沉护筐、底角由同侧翼补位；短角接球时同侧翼封底角、中锋横移；用现有 `xout_timer_ds`/`xout_rotator_slot` 走多米诺链，避免另起计时器。
2. `hoops-config` 编译期校验：`closing_lineup_ranks ∩ possession_platoons` 非空且该顺位同时出现在攻防两组时报错；修正 `mile_high_hub.toml` 第 27/31 行（第 6 顺位双登记）。

### ISS-007 长尾规则自然触发与回合事件

1. `VIO_JUMP_BALL` 自然触发随 ISS-001 的上升段触球/双拍成立；`clear_path_qualifies` 的「不打球」条件随 ISS-003 的手部事实成立；补 `transition_take` 对非持球人的路径（NBA Rule 12B §V(6)-(i) 对任何进攻球员）。
2. `PossessionEstablished` 语义拆分：新增 `ControlEstablished` 事件（或在该事件加 `reestablished: u8` 字段，走新事件码）表示同一回合内控制人转移；`PassCompleted{bobbled_recovered=1}` 必须在脱手回收时发射；`possession_id` 只在真正换权或死球后重新开始时递增（`reset_possession_epoch` 已如此）。`filmroom_scan`/`shot_mix`/`LiveBoxScoreState` 按新语义统计。

### ISS-008 持球中间动作与节奏

1. `CandidateAction` 增加 `JabStep{dir}`、`StepBack{dir}`、`ProtectTurn{dir}`：各有承诺期（2–4 拍）、取消条件与 EPV 代价；`EPV` 对贴身防守（`min_def_d < 0.9`）下「原地持球」给负项，使持球人不会在禁区附近画圈到三秒。
2. 接球→出手节奏：去掉固定 10 拍——传球离手时接球人已计算接投意图（`pending_catch_and_shoot`），接球落地即进入前摇，前摇由 `shot_release_duration_ds × 球员节奏系数` 决定；Catch 态 4 拍改为「接球稳定时间」由 `hands`/传球速度决定。
3. `quick_look` 的 `SCREEN_OPEN_BONUS` 仅对纯接投生效（注释已说明），助攻归因窗口保持不动（数据已证明它不是杠杆）。
4. 协防/扑防目标切换（第 326–365 拍 White 反向扑防）：`compute_defense_kinematic_target` 中 low-man 与 closeout 目标在同一拍只能二选一，优先级由「球是否已离手」决定：传球飞行中盯人者先回到接球人路线，再考虑护筐。

### ISS-009 服务端配额与 WAL

- `config_cache_pool`：让配置缓存（`ConfigBundle` 的驻留副本）按实际字节 `acquire/release`，否则从 `/health` 删除该字段（避免虚假监控）。二选一，建议前者。
- WAL：在检查点提交后裁剪已提交段（保留最近 2 段与当前段），`manifest_a/b` 记录 `min_retained_seq`；接管恢复按段扫描。先做「按段轮转」，压实留给长驻需求明确后。

### ISS-010 CLI 边界

- `calibrate` 保持只读门禁；新增 `sweep` 子命令做参数敏感度（显式 `--holdout-bucket` 沿用 `assign_split_bucket`），输出 JSON 报告落盘，不进入 CI。

### ISS-011 罚球卡位几何

**改动（已实现）**：`CourtGeometry::free_throw_lane_slot_y = paint_half − 0.45`，`step_free_throws` Stage 0 的五个卡位槽位（进攻 2、防守 3）都移到限制区内侧；`free_throw_lane_offenders` 的占位合法性改用 `CourtGeometry::lane_space_contains`（限制区两侧沿边缘向外 0.45 m 的带状区、罚球线含 0.15 m 踩线容差到端线），不再依赖 `collision_radius`。测试 `light_players_in_free_throw_lane_slots_are_not_violators`：79 kg 球员站满五个槽位不判违例、命中照常计分并由对方发球；真正退到罚球线之后仍判防守方进线。

### ISS-012 三秒「正在离区」

**原方案**：`check_paint_clocks` 的离区判据改为「本拍到禁区外缘的单调进度」；无球跑位目标增加「禁区内停留 ≤ 2 s」约束。

**状态：未实施，已回退，待根因定位。** 2026-12-01 试做了三版补丁（更严的离区判据、包装层「最近出口」目标、按足迹半径判定区外并取消无球背身豁免），两场的无球三秒从 7/14 只降到 6/3，而机制并未定位：调试输出显示包装层给出的区外目标没有驱动球员移动（速度仍朝篮下，下游有别的目标改写路径未查清），且无球内线的跑位目标在「篮下 dunker spot」与「底角」之间逐拍交替，来源未查清。剩余无球违例者几乎全是站在 (±12–14, 0–2.7) 超过 3 s 的内线。先做根因定位（无球内线为何拿到 dunker spot 目标、三秒计时启动后为何目标不生效），再写设计。

### ISS-013 回合事件重复

**改动（已实现）**：`step_rebound_scramble` 结算处，进攻方重新拿到控制——进攻篮板或救回散球（`is_off`）——不再发射 `PossessionEstablished`（同一回合的继续，新的进攻计时由 `ReboundSecured.new_shot_clock_ds` 携带）；若救回者正是该传球的接球目标（`SimulationEngine::loose_pass_target_roster`，非规范状态，在三个 `FromLoosePass` 起点记录），发射 `PassCompleted{bobbled_recovered: 1}`。防守方拿到控制仍发射 `PossessionEstablished{trigger_kind: 2/3}`，`trigger_kind: 4` 不再出现。`filmroom_scan.mjs` 按 `possession_id` 去重并单独统计 `reestablishedPossessions`，旧 dump 也能对照。测试 `fix_plan_sg1.rs` 三例：目标救回 / 队友救回 / 防守救回。

### ISS-014 接投节奏常数

见 ISS-008 第 2 点。

## 4. 呈现层与事件输出

场 2 整场录屏（8.5 分钟，1500×1180，每 15 s 抽一帧共 34 帧）看到的最突出画面问题不是单个动作，而是**空间形态**：超过一半的抽样帧里有 ≥ 6 名球员挤在同一侧限制区及附近，弱侧常常空无一人；罚球站位队列在一场里反复出现（第 1 节的 19 次跳球）；球员都是同尺寸圆点，球在人群中不可见。这些首先是引擎问题（三秒区站桩 ISS-012、罚球几何 ISS-011、协防收缩 ISS-008），画面只是把它放大；呈现层的改动要跟着对应能力一起做，不能单独靠画法掩盖。

两场录屏共同可见：球员为同尺寸圆点、速度与腾空不可辨、球高度只靠偏移、回合切换瞬移、标签文字占画面。随上述能力补齐同步做：

1. **可选表现轨**（带版本、同源拍号）：球员离地高度、手部接触点、球旋转/滚动状态；直播与回放用同一解释器，缺数据退回现有顶视。不发送对方意图或未公布的裁判真值。
2. **身体与动作**：按身高/体重给出半径与肩宽，跑/滑步/跳/卡位用不同轮廓；腾空用影子与高度；运球时球在手与地之间往返。
3. **回合衔接**：死球→发球→活球的站位变化按真实位移播放，不瞬移；接触、换人、跳转为插值边界。
4. **观众模式**：默认只保留比分、两钟、球权、篮架与裁判状态；战术图层与 Sidecar 仅教练视角。

## 5. 实施顺序

1. **ISS-011 + ISS-012 + ISS-013**（小改、立刻纠正错误结果）：罚球槽位、三秒离区判据、回合事件语义。
2. **ISS-001 + ISS-003 的松球部分**：开场跳球纵切——抛起、拨球、松球、首次控制、箭头。
3. **ISS-003 手部模型 + ISS-004**：抢断/拨球/封盖/干扰球共用一条手–球扫掠；扣篮与底角弹道按形式分流；take foul/clear path 自然触发。
4. **ISS-008 + ISS-014**：持球中间动作、接投节奏、协防目标切换。
5. **ISS-006 + ISS-005**：联防轮转、配置校验、战术图迁移。
6. **ISS-002 + ISS-009 + ISS-010**：编码统一、服务端与 CLI 卫生。
7. **呈现层** 随每一步交付可读回放，不单独成阶段。

每步完成后用 `scripts/filmroom_dump.mjs`/`filmroom_scan.mjs` 在种子 42 与 7 上重跑对照表（第 1 节），记录前后差异；解冻门禁后统一做一次标定。

## 6. 明确不做

- 不调 `steal_hazard_base`、`lambda_help_params`、`shot_zone_bias_3` 等常量去凑 3PA/AST% 区间；不在能力补齐前跑校准。
- 不给球场加空气墙，不夹坐标，不用概率替代接触。
- 不在本轮改 `PublicFrameV1` 布局与 `EngineTunables` 字段集。
