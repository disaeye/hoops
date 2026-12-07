# 决策调用点源码核账

> Goal `mx5td3ow-nbdv2b` / `p1-inventory` · 基线 `d9acc83edef8045caf9dcbe8d835aae78ea9db5f`。本表记的是改造前行为，不代表已实现可插拔接口。原设计的 25 条是对照索引，不是分母。发现的问题单列于[延期问题账](DECISION_DEFERRED_ISSUES.md)，后续归属看[比赛链索引](DECISION_DEFERRED_ISSUES.md#比赛链索引)。改造后应按[比赛逻辑合同](ARCHITECTURE.md#比赛逻辑合同)验证实际触发、观察、执行和交接，不以本表列出调用点证明该行为已成立。

## 范围和判据

- 输入：设计 §1、§2、§4.3，`hoops-core` 从初始化和公开命令进到每个 `GamePhase` 的生产路径，并反查配置、动作枚举、状态写入和 RNG。外层驱动只核对谁触发入站命令或默认裁判操作，不把 API 包装重复计数。
- **S（策略选择）**：相同可用信息与合法候选下，替换启发式可以合理给出不同输出。**E（外部指令）**：人或外部程序已选，内核只验证、路由与提交。**K（内核）**：规则资格、时钟、物理与概率结算，以及仅投影/记录的分支。混合函数按子分支拆分；调用同一个选择函数的每条实际入口单列或在同一行逐条给出。**N（未实现）**不计入现有选择。
- 表中槽位是提议归属，不意味着该槽位已有实现；测试名是源码中找到的证据候选，待补时明确注明，不等于已经运行通过。

## 教练、外部命令与战术协同

| ID／原设计 | 源码入口和真实触发 | 主体、当前输入 → 输出 / 提交 | 归类与建议槽位 | 测试证据候选 |
| --- | --- | --- | --- | --- |
| C01 / CS-C01 | [初始化](../crates/hoops-core/src/engine/mod.rs#L1165)，双方各调用一次 | 教练默认；战术权重、已加载战术 → 首个有效正权重战术，缺失则库首项或 freelance；写 `active_play_id` | S `coach.offense_strategy` | 待补优先顺序和空库单测；由旧基线保护 |
| C02 / CS-C02 | [`start_offensive_possession`](../crates/hoops-core/src/engine/offense.rs#L602)：[发球](../crates/hoops-core/src/engine/mod.rs#L2542)、[投篮空中拦截](../crates/hoops-core/src/engine/mod.rs#L3622)、[防板](../crates/hoops-core/src/engine/mod.rs#L4588)、[传球拦截](../crates/hoops-core/src/engine/mod.rs#L5720)、[近身抢断](../crates/hoops-core/src/engine/offense.rs#L3592)、[跳球取控](../crates/hoops-core/src/engine/jump_ball.rs#L358)；均在触发当拍 | 进攻教练；预设下一战术优先，否则按权重、当前战术、ATO 和时钟、双 Philox 样本分支 → `PlayId`、镜像；内核重置节点、计时和计数。无战术库时跳过选择 | S `coach.offense_strategy`；`pending_next_play_id` 是已接受命令，不交给随机策略覆盖；快攻计时初始化与 C03 分开 | `m2_tactics_wp::ato_window_shifts_play_selection_toward_the_quick_three`；待补 6 路命中及无库分支 |
| C03 / CS-C02 | [快攻窗口初始化](../crates/hoops-core/src/engine/offense.rs#L619)、[前场提前结束](../crates/hoops-core/src/engine/mod.rs#L6190)、[逐拍递减](../crates/hoops-core/src/engine/mod.rs#L6508) | 进攻教练或战术协调；是否快攻、`transition_push`、调参 → 初始时长；前场人数/球权满足时清空快攻线路 | 初始战术时长/是否结束为 S `coach.offense_strategy` 子回调；递减、清理 K。单人跑道另核 | `transition_spacing`；待补时长及前场提前收束 |
| C04 / CS-C04 | [`assign_team_matchups_for_defense`](../crates/hoops-core/src/engine/defense.rs#L204)，[攻方战术启动](../crates/hoops-core/src/engine/offense.rs#L617)、[结果后条件重置](../crates/hoops-core/src/engine/defense.rs#L309)、[手动改防阵](../crates/hoops-core/src/engine/defense.rs#L386) | 防守教练；双方名单及编译属性、己方防阵/静态对位/人工锁、按对手球队 ID 的 MismatchHunt → 5 人对位；失效锁清除，锁优先于常规对位 | S `coach.defense_strategy`；锁有效性与强制约束 K | `m2_tactics_wp::test_m2_hide_on_weakest_shooter_matchups`；`m3_m4_rules_rotation::manual_matchup_lock_holds_until_clear_or_either_player_leaves` |
| C05 / CS-C05 | [`record_defense_possession_outcome`](../crates/hoops-core/src/engine/defense.rs#L313)，[防守干扰球判得分](../crates/hoops-core/src/engine/mod.rs#L3508)、[空中拦截](../crates/hoops-core/src/engine/mod.rs#L3621)、[普通命中](../crates/hoops-core/src/engine/mod.rs#L3801)、[出界易手](../crates/hoops-core/src/engine/mod.rs#L4045)、[防板](../crates/hoops-core/src/engine/mod.rs#L4587)、[非法掩护](../crates/hoops-core/src/engine/mod.rs#L4979)、[带球撞人](../crates/hoops-core/src/engine/mod.rs#L5122)、[传球拦截](../crates/hoops-core/src/engine/mod.rs#L5719)、[通用失误](../crates/hoops-core/src/engine/rules_commit.rs#L623)、[近身抢断](../crates/hoops-core/src/engine/offense.rs#L3591) | 防守教练；本次 `points_allowed`、对方在场 `ThreePoint>=78` 条件、现有覆盖状态、己方防阵 → 自适应覆盖更新，随后可能重置对位；不是统计回合 API | S `coach.defense_strategy`；不得用统计回合重写调用时机 | `m2_tactics_wp` 挡拆测试；待补各触发来源和结果不应误驱动场景 |
| C06 / 新增 | [`assign_playbook_roles` 调用](../crates/hoops-core/src/engine/mod.rs#L6185)，无待处理传球的活球常规路径，有匹配战术时 | 战术协调器；在场进攻球员快照、战术角色要求 → role→slot 绑定，写 `slot_bindings`；发生在图/阶段推进之前 | S `coach.offense_strategy`；单人观察只收到自己的授权指派 | 待补角色重分配、短阵容、同分稳定性 |
| C07 / CS-P05 | [V2 图推进](../crates/hoops-core/src/engine/mod.rs#L5424)、[legacy 相邻阶段推进](../crates/hoops-core/src/engine/mod.rs#L5473)；[前场持球/快攻已结束/达到门槛](../crates/hoops-core/src/engine/mod.rs#L6210) | 战术协调器；计时、掩护、传球、对手已显现几何/分离度 → 最低 priority 的满足边或超时 fallback；旧版到下一阶段/循环并可镜像；写节点并清计时器 | S `coach.offense_strategy`；边条件、已加载节点和触发资格留校验 | `m2_tactics_wp::playbook_graph_branches_on_public_screen_observations`；待补并列边与 fallback |
| C08 / CS-C06 | [`plan_ai_substitutions`](../crates/hoops-core/src/engine/rotation.rs#L184)，[每拍 Stage 2](../crates/hoops-core/src/engine/mod.rs#L1940)，[暂停](../crates/hoops-core/src/engine/rules_commit.rs#L381)、[节间](../crates/hoops-core/src/engine/rules_commit.rs#L513)中另调用；各队分别检查窗口，Q1 时钟首次启动前跳过常规轮换 | 教练；球队配置/体能/犯规/在场双方/即将攻防 → 有序 `(out,in,tier)`，`apply_substitution` 提交 | S `coach.rotation`；窗口、FIBA re-entry 和阵容锁约束 K | `m3_m4_rules_rotation::lineup_constraints_drive_the_p5_rotation_tier`、`closing_lineup_stagger_groups_and_guard_tier_coverage_shape_the_rotation` |
| C09 / CS-C06 | [Stage 2 强制离场](../crates/hoops-core/src/engine/rotation.rs#L145)（时钟已启动后的罚球/发球/跳球）及[裁决提交的强制离场](../crates/hoops-core/src/engine/rules_commit.rs#L1388)（本拍时钟未跑才就地替补） | 教练；合格替补、FIBA 锁、体能、功能属性与稳定 roster 次序 → 替补。特例：Stage 2 若替下待罚者，待罚人改为同槽替补；NBA 强制留场/按规则恢复上一位罚出替补先由内核处理 | 替补选择 S `coach.rotation`；强制离场/短阵容例外及待罚归属 K | `m1_fsm_physics::foul_commit_substitutes_sixth_fouled_player_before_enqueuing_free_throws`；`p2_long_tail_rules::nba_retains_a_sixth_fouled_player_when_every_substitute_is_disqualified` |
| C10 / CS-C07 | [被得分后首个发球准备拍](../crates/hoops-core/src/engine/mod.rs#L2104)，发球尚未可支配，常规开场前不触发 | 发球队教练；对方连续得分、分差、末节/加时时钟、余量、冷却和规则权限 → 暂停/继续；内核收费、进入暂停 | S `coach.timeout_advance`；收费、强制暂停、排队消费和推进合法性 K | `m1_fsm_physics` 有窗口/收费边界；待补自动叫停阈值和 1200 拍冷却 |
| C11 / CS-C09 | [每次 Stage 2 更新犯规标志](../crates/hoops-core/src/engine/rotation.rs#L223)；[活球持球分支应用](../crates/hoops-core/src/engine/offense.rs#L1968) | 防守教练；主动犯规政策、比分、时钟、加罚等 → `intentional_foul_mode`；具体犯规生成、规则升级与裁决不由教练提交 | S `coach.special_situation`；犯规机会识别与判罚保留 K | `m3_m4_rules_rotation` 查末节犯规测试；待补标志与执行独立注入 |
| C12 / CS-C09 | [活球运动规划决定是否紧逼](../crates/hoops-core/src/engine/mod.rs#L6557) | 防守教练；手动状态，或配置标志和末节/加时分差、时钟 → `full_press` 模式，传给防守站位解算 | S `coach.defense_strategy`；玩家站位另核 | `m3_m4_rules_rotation::clutch_full_court_press_changes_backcourt_defensive_positioning` |
| C13 / CS-C10 | [一般犯规/部分技犯](../crates/hoops-core/src/engine/rules_commit.rs#L883)、[防三秒](../crates/hoops-core/src/engine/rules_commit.rs#L990)、[短阵容技犯](../crates/hoops-core/src/engine/rules_commit.rs#L1482) | 对应球队；前两处优先有效场上 victim，否则非犯规队的 `[0]`；短阵容技犯固定 `[0]`。写 `FtSeriesSpec`；实际是否存在教练选择资格要按产生原因分开 | 当前是固定默认，不是自动选人；规则指定者 K；允许可选人选的默认才进入 `coach.special_situation`，详见 `DEC-004` | `p2_long_tail_rules::technical_foul_awards_one_shot_and_restores_the_original_possession`；待补默认/资格 |
| C14 / CS-C10 | [开场](../crates/hoops-core/src/engine/mod.rs#L1267)、[NBA 加时](../crates/hoops-core/src/engine/rules_commit.rs#L538)、[NBA 争球/无控制权复赛](../crates/hoops-core/src/engine/rules_commit.rs#L1133)、[罚球后恢复跳球](../crates/hoops-core/src/engine/mod.rs#L3176) | 跳球人初始化；开场 `[4,19]`，加时/恢复取两侧在场槽 `[4]`，裁决路径以涉及球员优先再做 `[4]`/`[0]` fallback；写跳球上下文 | 真正允许自由人选的 fallback 才是 `coach.special_situation` 默认；涉及球员/规则重启 K，不能一律用同一策略改写 | `jump_ball`、`p2_long_tail_rules::jump_ball_violation_and_inadvertent_whistle_resume_with_the_rulebook_restart`；待补各自初始化 |
| C15 / CS-C08 | [batch 挑战窗驱动](../crates/hoops-core/src/engine/mod.rs#L7394)、[NBA/FIBA 复核](../crates/hoops-core/src/engine/commands.rs#L835)、[FIBA 评分请求消费](../crates/hoops-core/src/engine/commands.rs#L985) | 系统；`PendingRefereeGrant` 确认，其他情况关闭窗口；请求一旦成立，以裁判真实状态结算，不是教练策略 | K 保留系统/裁判管理；`coach.challenge` 的当前兼容行为是“不主动提出”，不是自动发裁判系统命令 | `m1_fsm_physics::nba_excessive_timeout_challenge_books_exactly_one_retained_technical_free_throw`；待补 batch grant/close 独立测试 |

### 外部命令枚举（CS-C03 / CS-C08）

权威枚举为 [`PlayerCoachCommand`](../crates/hoops-core/src/wire_schema_v1/commands.rs#L278) 9 项。所有命令的入站锚定、执行时间、拒绝及去重属 K；表中 E 只描述外部主体在合法窗口表达的意图。

| 枚举 | 当前触发和执行 | 主体输出 / 拟接入口 | 测试证据候选 |
| --- | --- | --- | --- |
| `CallTimeout` | [PreTick](../crates/hoops-core/src/engine/commands.rs#L1087)可执行或排队；[PostWhistle](../crates/hoops-core/src/engine/commands.rs#L778)按窗排队；[提交/发球](../crates/hoops-core/src/engine/rules_commit.rs#L1501)再消费 | E 教练提交暂停与推进选择，`coach.timeout_advance`，内核收费 | `m1_fsm_physics::timeout_called_during_open_whistle_is_consumed_once_after_ruling_commit` |
| `ChallengeCall` / `WithdrawChallenge` | [Ruling：PostWhistle](../crates/hoops-core/src/engine/commands.rs#L669)；[RecentScoringOrClockEvent：PreTick](../crates/hoops-core/src/engine/commands.rs#L1173)，两者各有锚点/代次 | E 教练提交/撤回目标，`coach.challenge`；真实判罚/资源消耗不下放 | `m1_fsm_physics` 挑战测试；FIBA 两类目标验收待补证据 |
| `Substitute` | [PreTick](../crates/hoops-core/src/engine/commands.rs#L1061)再次检查资格 → `apply_substitution` | E 教练给出人对，`coach.rotation` | `m3_m4_rules_rotation`；待补和自动轮换同拍优先证据 |
| `SetOffensivePlay` | [PreTick](../crates/hoops-core/src/engine/commands.rs#L1128)，立即写入或下次启用 | E 教练指定 PlayID，`coach.offense_strategy` | `m2_tactics_wp` 战术图及 ATO 相邻测试；指令独立用例待补定位 |
| `SetDefensiveGameplan` | [PreTick](../crates/hoops-core/src/engine/commands.rs#L1140)，套用防阵/保护目标/挡拆覆盖 override/对位 lock | E 教练指定补丁，`coach.defense_strategy` | `m3_m4_rules_rotation::manual_matchup_lock_holds_until_clear_or_either_player_leaves` |
| `SetPaceAndPressure` | [PreTick](../crates/hoops-core/src/engine/commands.rs#L1154)，更新 `active_pace` / `full_court_press` | E 教练设定节奏和全场紧逼，`coach.offense_strategy` / `coach.defense_strategy` | `m3_m4_rules_rotation::clutch_full_court_press_changes_backcourt_defensive_positioning` 仅相邻行为；命令端到端待补 |
| `SetTimeoutAdvance` | [PreTick](../crates/hoops-core/src/engine/commands.rs#L1165)可应用发球点或延后，[PostWhistle](../crates/hoops-core/src/engine/commands.rs#L800)暂存；[内核验证](../crates/hoops-core/src/engine/rules_commit.rs#L234) | E 教练选 `AdvanceOption`，`coach.timeout_advance` | `m1_fsm_physics` NBA/FIBA 窗口边界；待补两路执行对比 |
| `ForfeitMatch` | [单独的锚定路由/终局](../crates/hoops-core/src/engine/commands.rs#L595)与 [PostWhistle](../crates/hoops-core/src/engine/commands.rs#L669) | K 管理命令，不设策略槽位 | 待补核对终局回归；不是教练行为覆盖分母 |

## 球员与定位球

下表拆开同一阶段内的战术选择、动作选择与执行边界。内部用的真实坐标、属性、未提交意图可以是兼容实现的输入，不应自动成为将来的球员观察。

| ID／原设计 | 源码入口和真实触发 | 主体、当前输入 → 输出 / 提交 | 归类与建议槽位 | 测试证据候选 |
| --- | --- | --- | --- | --- |
| P01 / CS-P01 | [活球持球阶段](../crates/hoops-core/src/engine/mod.rs#L6464)调用[持球评估](../crates/hoops-core/src/engine/offense.rs#L1936)，已有前摇先处理；调用不等于每拍都会重评 | 持球者；脚步/球态、时间、接球准备、队友及防守位置、战术与属性 → [合法候选](../crates/hoops-core/src/tactics/mod.rs#L249)、EPV/WP、[softmax/末节 argmax](../crates/hoops-core/src/engine/offense.rs#L3011) → [动作提交](../crates/hoops-core/src/engine/offense.rs#L3087) | S `player.onball_action`：选何时评估/如何评分；K：前摇、合法性、动作提交与物理。现有旁路决策记录不是额外选择 | `catch_shoot::planted_open_catch_can_release_before_legacy_ten_ticks`、`moving_bobbled_and_pressured_catches_do_not_take_the_planted_read`；`m2_tactics_wp` |
| P02 / CS-P02 | [选择 Pass 后](../crates/hoops-core/src/engine/offense.rs#L3289)按与目标的战术关系、距离和防守走廊调用 [`select_pass_kind`](../crates/hoops-core/src/engine/offense.rs#L200) | 传球人；DHO/FakeDhoKeep、传球距离/角度、后场推进、精度 → 胸传/击地/高吊/推进/递手类别；内核算飞行拍数、提前量与 `PassContext` | S `player.onball_action` 子选择；K 接球物理、路径和球态 | `m2_tactics_wp::ghost_screen_gortat_seal_and_fake_dho_keep_change_behavior`；待补各传球类别的直接提交证据 |
| P03 / CS-P03 | [投篮选择前估算投篮形态](../crates/hoops-core/src/engine/offense.rs#L2414)，[选择 Shoot 时进入起手](../crates/hoops-core/src/engine/offense.rs#L3498)，随后释放结算 | 当前固定几何和运动学分支；距离、属性、朝向和脚步 → [`ShotForm`](../crates/hoops-core/src/resolve/mod.rs#L53) 与前摇/弹道；没有独立的可选出手形态 API | K 当前保持执行分支，不承诺已有玩家单独选扣篮/抛投 | `m1_fsm_physics` 投篮轨迹用例；待补形态细分定位 |
| P04 / CS-P04 | [持球对位变化读数](../crates/hoops-core/src/engine/offense.rs#L2071)、[战术交接选择](../crates/hoops-core/src/engine/play_handoff.rs#L67)，后者分别从[持球评估](../crates/hoops-core/src/engine/offense.rs#L2643)与[移动目标](../crates/hoops-core/src/engine/offense.rs#L1572)消费 | 持球阅读与战术协调；对位变化、身高和当前掩护/战术阶段 → EPV 偏置或 Continue/ShortReset/Release；影响动作/空间 | S `player.onball_action` 阅读与 `coach.offense_strategy` 交接子选择；观察原始事实和实际节点提交 K | `m2_tactics_wp`、`diag_offense_states`；待补交接两个调用者一致性 |
| P05 / CS-P06 | [运动规划](../crates/hoops-core/src/engine/mod.rs#L6551)从持球人/传球人锁定[快攻跑道](../crates/hoops-core/src/engine/offense.rs#L475)，使用[锁的有效性](../crates/hoops-core/src/engine/offense.rs#L523) | 进攻队协调；快攻窗口、当前人员相对位置和角色 → 跑道分配 → 单人目标 | S 组级路由先处理（`player.offball_movement` 的团队输入/输出契约），单人不读取他人私有意图；窗口倒计时另见 C03 | `transition_spacing::regular_advance_keeps_a_moving_nearby_option_and_one_deep_runner` |
| P06 / CS-P07 | [传球完成后即时传切](../crates/hoops-core/src/engine/mod.rs#L6050)，以及[每拍进攻目标计算](../crates/hoops-core/src/engine/mod.rs#L6802) | 无球者；传球、属性、禁区可用、既有 cutter 状态；或战术节点、掩护、驱动方向与几何 → Cut/Backdoor/Curl/Flare/弱侧补位等目标和 `cut_kind/timer/side`；旧规划按槽位读取已更新的 `planned_off_xy` | S `player.offball_movement`；成功到位、几何边界、分离、三秒护栏 K；现有回合保持原槽位顺序 | `m2_tactics_wp::test_m2_drive_and_react_and_offball_screen_reads`、`concurrent_offball_screens_are_detected_in_the_live_play` |
| P07 / CS-P07 | [运行态筛选本拍可用掩护](../crates/hoops-core/src/engine/mod.rs#L6610)，[持球处理掩护接近/拒绝/借用](../crates/hoops-core/src/engine/offense.rs#L1544)，[到位/请求站定](../crates/hoops-core/src/engine/offense.rs#L1620)，[顺下/短顺下/外弹/Gortat](../crates/hoops-core/src/engine/offense.rs#L1685) | 战术协调/球员；战术角色、持球人、站定及几何观察到的覆盖、三分属性与倾向 → 掩护指派或跑位目标；站定意图转 `SetScreen`，目前 Gortat 只给路线 | S 组级掩护分配 `coach.offense_strategy`；持球路径 `player.onball_action` 子选择、无球路线 `player.offball_movement`。K 掩护接触/使用观测与移动掩护犯规 | `engine::screens` 的三组测试; `m2_tactics_wp::ghost_screen_gortat_seal_and_fake_dho_keep_change_behavior` |
| P08 / CS-P08 | [运动规划调用防守协同](../crates/hoops-core/src/engine/mod.rs#L6693)；[挡拆覆盖及换防](../crates/hoops-core/src/engine/defense.rs#L750)、[低位协防/各类 switch](../crates/hoops-core/src/engine/defense.rs#L941)、[DoubleOnCatch/边线夹击/对手 sag](../crates/hoops-core/src/engine/defense.rs#L1149)；[前场传球完成 Domino](../crates/hoops-core/src/engine/mod.rs#L6048)、[传球发出时 X-Out 指派](../crates/hoops-core/src/engine/offense.rs#L3404) | 防守队协调；位置、掩护、配置与锁、最近传球 → 覆盖、换防、协防/夹击/轮转指派，提交对位和计时 | S 组级协调 `coach.defense_strategy`，单人消费指派的站位见 P09；持续锁约束/计时 K；归属冲突见延期账 | `m3_m4_rules_rotation::domino_rotation_follows_a_real_frontcourt_pass_completion`、`manual_matchup_lock_holds_until_clear_or_either_player_leaves`；`m2_tactics_wp` |
| P09 / CS-P09 | [每防守槽生成目标](../crates/hoops-core/src/engine/mod.rs#L6852)；[区域角色排序](../crates/hoops-core/src/engine/defense.rs#L1233)、[盯防/联防/挡拆覆盖/绕掩护](../crates/hoops-core/src/engine/defense.rs#L1397)、[三秒退区](../crates/hoops-core/src/engine/defense.rs#L1303) | 防守者；协调分配、球位置、自身和对位位置 → 贴防、绕行、协防或扑防目标及活动状态；为到达所需速度/转向由内核给出 | S `player.defense_positioning`；团队联防角色排序是策略子选择，三秒退区与导航运动硬约束 K | `defensive_three_seconds`；`m3_m4_rules_rotation::clutch_full_court_press_changes_backcourt_defensive_positioning` |
| P10a / CS-P10 | [假投触发](../crates/hoops-core/src/engine/offense.rs#L3120)、[出手前摇触发](../crates/hoops-core/src/engine/offense.rs#L3566)共用[起手反应](../crates/hoops-core/src/engine/offense.rs#L3790) | 最近防守者；姿态/朝向、距离、是否已经离地 → 起跳或保持；设置 `ContestJump`、垂直速度 | S `player.defense_action`；以后必须统一可见起手机制，不暴露真假状态；K 验证可起跳、推进身体 | `m1_fsm_physics` 有投篮前摇；待补等可见真/假起手与不跳分支 |
| P10b / 新增 | [释放时近防分支](../crates/hoops-core/src/engine/offense.rs#L4180)，以及[投篮飞行中尚在禁区上升段附近的防守者](../crates/hoops-core/src/engine/mod.rs#L3243) | 防守者；已释放的球和离位几何 → 近身/护筐起跳。与[概率盖帽后的动作标签](../crates/hoops-core/src/engine/offense.rs#L4087)分开 | S `player.defense_action` 两独立真实触发；K 手-球扫掠、封盖、干扰球裁决和结果标签，见 `DEC-006/007` | `m1_fsm_physics`、内置手轨测试；待补按触发独立替换 |
| P11 / CS-P11 | [持球合球/驱车风险](../crates/hoops-core/src/engine/offense.rs#L2300)、[突破](../crates/hoops-core/src/engine/offense.rs#L3157)、[传球发出](../crates/hoops-core/src/engine/offense.rs#L3329)、[飞行路径](../crates/hoops-core/src/engine/mod.rs#L5701)及[接近接球](../crates/hoops-core/src/engine/mod.rs#L5915) | 不是防守者独立选 `AttemptSteal`；距离/能力/倾向与 `StealRoll` → 拦截、散球、犯规或无事 → 状态提交 | K 被动抢断/拦截模拟，新增主动动作另立项 | `m1_fsm_physics::loose_pass_recovery_is_not_a_rebound_and_only_defensive_control_is_a_turnover`；`ISS-003` |
| P12a / CS-P12 | [投篮飞行](../crates/hoops-core/src/engine/mod.rs#L3293)、[篮板/松球争抢](../crates/hoops-core/src/engine/mod.rs#L4221)均进入[排序与站位](../crates/hoops-core/src/engine/physics.rs#L990) | 两队；冲板上限、球位置、倾向/属性、距离、对位 → 进攻冲板/外围平衡、防守卡位/追球、目标 | S `player.rebound_and_loose`（组级排序及个人选择分开）；实际身体卡位力度/导航 K | `m2_tactics_wp::physics_attributes_badges_fatigue_and_rebound_tunables_change_outputs`；`ISS-018` |
| P12b / CS-P12 | [争抢动作生成](../crates/hoops-core/src/engine/physics.rs#L1152)：地面、无动作锁且可触及篮板轨迹；散传球起源禁跳板路径 | 球员；轨迹、可达性、动作锁 → 自动 `ReboundJump`、`BoxOut`、`Jog` 或 `Idle`；垂直运动和卡位接触由内核执行 | S `player.rebound_and_loose` 跳/不跳；K 可达性、结算及仅表示移动速度的状态 | `m1_fsm_physics::rebound_jump_depends_on_ball_reach_not_perimeter_balance_point`、`perimeter_player_recovers_low_carom_without_jumping` |
| P13 / CS-P13 | [争抢候选与接触判决](../crates/hoops-core/src/engine/mod.rs#L4256)、[二次拨球](../crates/hoops-core/src/engine/mod.rs#L4455) | 无选择主体；可达/卡位接触、RNG 和球轨迹 → 真实控制者、无控拨球或犯规 | K；不能将 RNG 当作 `TipBall` 指令 | `m1_fsm_physics` 板/散球/出界用例 |
| P14a / CS-P14 | [发球人/接球人选择](../crates/hoops-core/src/engine/mod.rs#L2070)，同一[角色函数](../crates/hoops-core/src/engine/offense.rs#L750)另由[死球列阵](../crates/hoops-core/src/engine/offense.rs#L772)与[接近走位](../crates/hoops-core/src/engine/physics.rs#L820)使用；[防守列阵](../crates/hoops-core/src/engine/defense.rs#L153)独立 | 发球队及防守队；发球点固定取 4/3 槽、首个合适回合组织者、攻守列阵 → 目标 roster/布局。不是在摆脱者中实时选择 | S `player.set_piece` 固定默认和组级角色选择；K 发球点合法性，三路径务必共用已接受的角色以避免重演漂移 | `m1_fsm_physics::nba_l2m_inbound_pass_target_respects_quarter_clock_and_inbound_half`；待补发球布局三路的一致性 |
| P14b / CS-P14 | [发球时机](../crates/hoops-core/src/engine/mod.rs#L2344)；球已可支配、离线合法及准备计时满足时发出 | 发球人；时间阈值和接球目标站位 → 立即传或等待；写发球飞行起终点 | S `player.set_piece` 时机默认；K 五秒违例、可支配、触球、飞行与回合启动 | `m1_fsm_physics::test_oob_and_backcourt_and_5s_inbound_rules` |
| P15a / CS-P15 | [跳球列阵](../crates/hoops-core/src/engine/jump_ball.rs#L167)、[抛球下方的起跳条件](../crates/hoops-core/src/engine/jump_ball.rs#L65)、[合法触球者的拍向](../crates/hoops-core/src/engine/jump_ball.rs#L101) | 参与球员；预设几何、抛球上升速度 → 起跳，获得合法触球者按节次+回合 ID 奇偶向一侧拨球；不指名接球人 | S `player.set_piece` 起跳时机、拍向及列阵默认；K 合法抛球/触球、可达、随机胜者及出界 | `p2_long_tail_rules::jump_ball_taps_only_after_the_apex_so_the_violation_cannot_occur`；`jump_ball` |
| P15b / 新增 | [活球无主的跳球飞行入口](../crates/hoops-core/src/engine/mod.rs#L5563) → [各队选最近追球人](../crates/hoops-core/src/engine/jump_ball.rs#L260) | 两队；球速度预测落点、位置与可合法触球者 → 各队一人追球，其余留列阵；谁真正控制由时空/接触及稳定排序结算 | S `player.set_piece`（或同一组级合同复用 `player.rebound_and_loose`）；K 跳球队员再触球限制、控制与出界 | `jump_ball::a_jumper_needs_another_touch_or_floor_and_retained_clock_is_exact` |
| P16 / 新增 | [罚球准备或补投首拍](../crates/hoops-core/src/engine/mod.rs#L2700)、[罚球释放](../crates/hoops-core/src/engine/mod.rs#L2795) | 组级站位默认；以 `FtSeriesSpec`、槽位及合法占位判断分配抢板位，Shooter 固定准备后瞄筐；`ShotOutcome` 决定命中，非故意罚丢 | S `player.set_piece` 只允许合法站位区之间的当前默认分配；K 罚球动作例程、计时、命中、罚球结果和裁决；没有 `IntentionalMiss` | `m1_fsm_physics::free_throw_timeout_window_tracks_release_and_league_rules`；`engine` lane 单测，待补站位分配可替换 |
| P17 / CS-C09 补充 | [防守目标与犯规人选择](../crates/hoops-core/src/engine/offense.rs#L1968)，持球评估先消费 C11 标志和按对手配置的 HackTarget | 防守队；指定目标持球时选实际防守者，无指定则按持球防守距离和最近可犯规对选 → `(offender,victim)`；内核生成接触裁决、末节非持球犯规规则及重开手段 | S `coach.special_situation` 子选择，不归给持球进攻策略；裁决 K | `m3_m4_rules_rotation::hack_target_fouls_only_the_configured_target_and_charges_its_guard`；待补未指定目标分支及合法性 |

### 枚举范围与可达性

- [`CandidateAction`](../crates/hoops-core/src/tactics/mod.rs#L11) 的 7 项均有 P01 提交分支：`Hold` 接受为带有效期及实战打断的持球承诺；`FollowPlay` 绑定当前持球角色实际可继续的战术任务并抑制重复询问，见 `engine::follow_play_probe` / ISS-040；`Pass { target_slot, receiver_cid }` 启动飞行；`Shoot` 启动出手；`Drive { corridor }` 写入突破路径；`Pivot { dir_idx }` 固定两方向并更新脚步；`PumpFake` 写定时器并诱发防守起手反应。方向/队友参数按 [候选生成](../crates/hoops-core/src/tactics/mod.rs#L249) 和 [二次过滤](../crates/hoops-core/src/engine/offense.rs#L2424) 为准，不对全场球员开放。
- [`PlayActionKindV2`](../crates/hoops-core/src/wire_schema_v1/config_ir.rs#L651) 12 项是**战术输入**，不是 12 个独立玩家决策：`SpaceAnchor`、`DribbleHold`、`SetScreen`、`RollToRim`、`HoverPaint`、`Dho` 进入 [legacy 目标分派](../crates/hoops-core/src/engine/offense.rs#L1598)；`OffballCut`/`Backdoor` 写 cut 状态，`GhostScreen` 走调整后的掩护目标，`GortatSeal` 走短路线但未提交独立封挡，`FakeDhoKeep` 影响递手判定和传球类别，`ZoneHighLow` 依据防守形状选槽位/锚点。测试参见 P02、P06、P07。
- [`PlayerActionState`](../crates/hoops-core/src/wire_schema_v1/enums.rs#L622) 21 项是动作/运动标签：`Idle/Jog/Sprint/Dribble` 为执行标签；`Drive/PostBackdown/SetScreen/NavScreen` 由动作/战术/接触求解写入（`PostBackdown` 有低位战术路径但非自主候选）；`Pass/Catch` 为发射、接球结果；`ShootJumper/Layup/Dunk` 为投篮形态标签（Floater 非独立标签）；`DefSlide/Closeout/ContestJump/BoxOut/ReboundJump/PumpFake` 有已实现写入；`HustleDive/Fallen` 未发现生产写入，不作能力计数。
- [`PassKind`](../crates/hoops-core/src/wire_schema_v1/enums.rs#L12) 是 P02 结果类别；只有存在选择分支且提交路径不同才纳入策略。`ShotForm` 的选择当前为执行层固定形态，参见 P03。`PlayEdgeConditionV2` 是节点准入事实，不等同于战术图选择结果（C07）。

## 全阶段反查及内核排除

阶段依据 [`SimulationEngine::step`](../crates/hoops-core/src/engine/mod.rs#L1828) 和 [`execute_stages_3_to_6a`](../crates/hoops-core/src/engine/mod.rs#L2002)，不是以事件名或内核用的 `possession_id` 反推策略。`GamePhase` 的 11 个值逐一覆盖如下。

| 阶段或入口 | 选择的去向 | 明确保留或排除的工作 |
| --- | --- | --- |
| 初始化 / `ReadyForPreTick` | C01、C14、外部命令、C08–C09、C11 | 初始阵容与站位来自已编译名单及开场列阵默认；抽样键、输入校验、命令去重/排序及配额不由策略修改。`ForfeitMatch` 独立终止 |
| `JumpBall` | C14、P15a | 抛球是否完成、可以接触的顶点、可达/触球资格，`ReboundBounce` 解决合法触球竞争 |
| `LiveBall` | C06–C07、C12、P01–P11、P15b、P17，换权走 C02/C04 | 防守压力的抢断抽样、实际传球轨迹和接触、不受控的散球/飞行，不是替代选择；违例裁决、时钟和物理推进 K |
| `ShotInFlight` | P10b、P12a，易手/结果走 C02、C05 | 手轨扫掠、触碰排序、封盖/得分/出界、改权、延后犯规及统计更新 K |
| `ReboundScramble` | P12a/b，易手/结果走 C02、C05 | P13：是否触球、控球和争抢犯规由几何/抽样决定；追球并不等于实际控球 |
| `WhistlePendingCommit` / `PausedInPostWhistle` | 已开放的外部挑战/撤回和暂停选择、C09/C13/C14 默认分支 | 内核 `execute_commit_point`、`perform_stage6b_review`、`consume_fiba_scoring_reviews`，结果及消耗不能由教练替换；系统负责挑战确认/关闭（C15） |
| `CoachChallengeReview` | 未发现核心生产执行路径 | 编解码枚举值；当前执行落在上行的游标与复核调用，不重复计作可替换阶段 |
| `FreeThrows` | C09/C13 入队与替补；P16 场上站位 | 实际主罚资格、计时、固定例程、命中、违例与 `PostFtOutcome`；不把执行例程冒充主罚策略 |
| `InboundSetup` | C02/C04/C10、P14a/b、外部命令 | 发球点与推进地点资格、5 秒计时、触球、场内控制及特殊计时规则 K |
| `Timeout` | C08/C11；外部 `SetTimeoutAdvance` | [`step_deadtime_timeout`](../crates/hoops-core/src/engine/rules_commit.rs#L351) 负责恢复原状态/执行通过校验的推进、死球耗时和体能恢复；没有自主 `AdvanceOption` 选择 |
| `PeriodBreak` | C08/C11/C14 | [`step_deadtime_period_break`](../crates/hoops-core/src/engine/rules_commit.rs#L449) 负责节次/时钟/暂停配额、交替球权和规则重启；不能由教练选择下一节归属 |
| `GameOver` | 无 | 比赛结束、认输、超限、确定性失败、输出帧与事件，不是策略 |

### 按副模块、写入和 RNG 反查

- **`tactics/`、`rotation/`**：角色、对位、挡拆覆盖、协防、空间与 EPV/WP 计算，沿调用者归入 C04–C09、C11/P01–P09；换人合法性和 NBA 短阵容顺序独立留 K；`PlayerActionState` 写入反查见上。`resolve_safe_playbook_action` 中实际禁止自掩护等硬约束不下放，非硬约束的修正仍由 P06/P07 审查。
- **`resolve/`、`physics/`、`engine/physics.rs`、`engine/shot_forms.rs`、`engine/screens.rs`**：可替换的目标/时机见 P03、P07、P12、P14。运动学/CCD、落地恢复与动作计时、掩护接触、投篮概率、篮板权重与法定触球资格 K；`frames.rs` / Stage 8 的同名覆盖、投篮侧车和帧只消费结果，不产生新选择。
- **`rules/`、`engine/rules_commit.rs`**：发球点、规则重开、升级/补偿、球队控制、伤病触发/恢复、强制暂停及轮换资格 K；主罚人/跳球者的默认选择只在规则留有自由度时进入 C13/C14。伤退重选的辅助函数无调用，见下表。
- **`rng.rs`**：[9 个用途](../crates/hoops-core/src/rng.rs#L14)中 `DecisionSoftmax` 是 P01；C02 使用独立的 Philox 取样。`ShotOutcome`、`ReboundBounce`、`StealRoll`、`ContactAndFoulRoll`、`RefereeNoise`、`InjuryAndMomentumRoll` 属 K；`ShotScatterAndReboundVec`、`SymmetricPerturbation` 在核心生产路径未找到当前采样入口，冻结标签本身不算决策。
- **`wire_schema_v1/`、`canonical_le_bytes.rs`、`model.rs`、`hash.rs`、`lib.rs`**：编解码、配置、类型、几何与哈希不生产新的策略；反查枚举值须找到引擎执行或验收路径，不以声明作证。WASM [`host_engine_step`](../crates/hoops-core/src/wasm_abi.rs#L242) 调核心步进，[入站入口](../crates/hoops-core/src/wasm_abi.rs#L161)只转发。CLI/Audit/Server batch 用 `step_with_batch_ai`，Server [live](../crates/hoops-server/src/live_actor.rs#L1028) / [what-if](../crates/hoops-server/src/whatif.rs#L1145)另发系统确认/关闭，不是教练本人决定是否挑战。

### 未实现、部分实现或仍需单列的能力

| 能力 | 源码反证及范围 | 后续账项 |
| --- | --- | --- |
| 教练自动挑战、主动改防阵/战术、动态推进暂停 | C15 是系统窗；外部命令已能执行相应合法配置，不存在对应自动选值入口；自动暂停仅 C10 窄窗 | `DEC-001/002/011`，Phase 4 另立项 |
| 自动 `transition_push` 和 `orb_crash_count` 调节 | C03、P12a 消费球队初始配置；不能把拥有字段当做赛中教练已能选值；手动 `pace` 不同 | `DEC-001` |
| 伤退专项罚球替代 | [`select_injury_ft_replacement`](../crates/hoops-core/src/rules/mod.rs#L843) 只有声明；C09 的通用撤换待罚者路径不是这个功能 | `DEC-009` |
| 自主试探步/后撤步、独立低位背打 | P01 候选没有这些；战术 `PostBackdown` 标签有实际运动路径，不等于球员可自行发起背打 | `ISS-008` |
| 主动掏球、跃入传球线或主动扑球 | P11/P13 为被动结算；没有 `AttemptSteal`/`JumpPassLane`/`HustleDive` 执行入口 | `ISS-003` |
| 封盖的完整连续扫掠 | P10b 已有特定飞行段扫掠；粗判路径仍存在；禁止把物理当作待替换策略 | `DEC-007` / `ISS-004` |
| 可控篮板拨球、故意罚丢 | P13 拨球是概率结果；P16 投中或失手由 `ShotOutcome` 处理；只有跳球拍向在 P15a 可用已有默认语义 | 不属 Phase 1–3，统一延期 |
| 严格的局部观察、意图承诺、可感知顺下打断、独立 Gortat 封挡 | P06/P07 当前是规划结果及掩护事实；局部观察和承诺待 Phase 3，独立身体交互不能凭文档增加为已实现能力 | `DEC-008/010` |

## 核账证据进度

- 反查可复现：`rg -n 'start_offensive_possession|record_defense_possession_outcome|assign_team_matchups_for_defense' crates/hoops-core/src/engine`；`rg -n 'select_injury_ft_replacement|HustleDive|Fallen|CoachChallengeReview' crates/hoops-core/src`。C02 的六处另经 Rust AST 调用查询核对。
- 上文源码行号指向页首注明的改造前基线；它们不是当前工作树的行号。各子目标的测试结果与迁移情况见下方 Phase 1 复核。

## Phase 1 实现复核

| 台账 | 当前可执行决策点或保留边界 | 复核结果 |
| --- | --- | --- |
| C01–C03 | `InitialPlay`、`StartPlay`、`TransitionWindow`、`EndTransition` | 默认初始化及换权策略、快攻启停接入；待执行的人工战术仍优先，快攻时钟推进不下放 |
| C04–C07 | `AssignMatchups`、`AdaptCoverage`、`AssignRoles`、`AdvancePlay` | 基础对位及覆盖可替换；图边条件、资格及提交由内核处理 |
| C08–C09 | `PlanRotation`、`ReplaceDisqualified` | 常规轮换和显式强制补位接入；仅覆盖 `ReplaceDisqualified` 时，旧轮换计划内部的强制换人排序仍绕过该点，见 `DEC-015` |
| C10–C12 | `CallTimeout`、`IntentionalFoulMode`、`FullCourtPress` | 只迁移已有自动选项；规则授权、资源消耗及手动优先保留 |
| C13–C15 | `FreeThrowShooter`、`Jumper`、`ChallengeWindow` | 固定规则指定的选人不下放；教练挑战只表达 `NoRequest`，系统窗确认/关闭不算策略 |
| P01–P04 | `OnBallCadence`、`OnBallAction`、`PassStyle`、`OnBallRead`、`PlayHandoff` | 选值与提交分离；P03 出手可达性和弹道仍在执行层 |
| P05–P07 | `TransitionLaneAssignment`、`PassAndCut`、`OnBallMovement`、`OffBallTarget`、`AssignScreens` | 快攻角色、个人提案和球队掩护分开；仍按旧槽位顺序，不引入新仲裁 |
| P08–P09 | `PnrCoverage`、`SwitchAssignment`、`LowMan`、`CoordinateDefense`、`DominoRotation`、`XOut`、`ZoneRoles`、`DefenseTarget` | 队伍协同与单人站位分开；三秒退出、碰撞与合法性留内核 |
| P10a–P11 | `Contest` 的起手、释放、飞行触发；抢断与拦截结果留内核 | 三类起跳入口均接入；不以被动抢断冒充主动选择 |
| P12a–P13 | `CrashAssignments`、`ReboundTarget`、`ReboundJump` | 是否冲板、落位和可达时是否跳可替换；篮板归属与随机点拨留内核 |
| P14a–P16 | `InboundRoles`、`InboundRelease`、`SetPieceAlignment`、`JumpTiming`、`JumpTap`、`TipRecovery` | 发球双方角色和释放、攻方死球列阵、跳球及罚球列阵接入；防守发球站位和发球接近队形分配仍未接入，见 `DEC-016` |
| P17 | `SelectFoulActors` | 只从合法的既有犯规机会选人；裁决留内核 |
| 外部命令 | 旧 `PlayerCoachCommand` 与定锚提交；原生策略切换使用独立控制序列 | 不把外部已作出的选择计为自动策略；旧协议不能保存新控制输入，见 `DEC-012/014` |

**验收区分**：每个已声明的 `DecisionPointId` 都能在现有引擎找到调用，但一个决策点可能有多条触发分支。`DEC-015/016` 未解决前不能据此宣称覆盖闭环；整场旧策略轨迹一致也不能证明这些入口可独立替换。
