# StartPlay 控球交接过程判例

本页记录 [`ISS-037`](CODE_ISSUES.md#比赛链索引) 的修复前基线：六类交接究竟在什么状态下把哪些值送入 `StartPlay`。比赛逻辑预期见[架构合同](ARCHITECTURE.md#比赛逻辑合同)。表中旧行为是诊断证据，不是必须保留的行为，也不证明全部相关规则已验收。

## 复现入口

```bash
cargo test --locked -p hoops-core --lib engine::start_play_probe -- --nocapture
```

可把过滤词改为表中的完整名称（例如 `engine::start_play_probe::live_strip`），独立重跑一条交接。开场、发球和防板从正常开场推进；其余三条设置同一测试阵容的接触前状态，再由正常步进执行，未注入取控、事件或随机结果。每条固定种子，不在测试里搜索，而且以实际球权和事件区别同类路径。投篮拦截用 `ShotResolved(InterceptedLive)` 加当拍真实持球确认，**不要求**现有实现发出 `PossessionEstablished`；漏通知是独立的 `DEC-048`。

| 交接 / 测试后缀 | seed / 拍 | 调用前一整拍进攻表（ds） | 送入调度器的 `TeamDecision` 进攻表（ds） | 调用时内核相位 / 持球槽 → 完成拍相位 / 持球槽 | 完成拍进攻表（ds） |
| --- | --- | --- | --- | --- | --- |
| 活球持球抢断 / `live_strip` | 43 / 1 | 73 | 72 | `LiveBall / 0` → `LiveBall / 5` | 240 |
| 发球接球（易手）/ `inbound_catch` | 42 / 367 | 51 | 240 | `InboundSetup / 0` → `LiveBall / 0` | 240 |
| 防守篮板（碰框）/ `defensive_rebound` | 42 / 165 | 无 | 240 | `ReboundScramble / 无` → `LiveBall / 7` | 240 |
| 传球直接拦截 / `direct_pass_interception` | 89 / 1 | 73 | 72 | `LiveBall / 无`（`PassFlight`）→ `LiveBall / 5` | 240 |
| 投篮空中拦截 / `shot_interception` | 42 / 5 | 73 | 73 | `ShotInFlight / 5` → `LiveBall / 5` | 240 |
| 跳球实际取控 / `tip_control` | 42 / 15 | 无 | 无 | `LiveBall / 无`（`Loose`）→ `LiveBall / 2` | 240 |

探针在 [StartPlay 调度点](../crates/hoops-core/src/engine/offense.rs)读取实际 `TeamDecision`、候选、默认路径选战术所用的表与 ATO 窗口。开场跳球实测 `TeamDecision.shot_clock_ds = None`，但默认路径的选战术兜底值是 `240`；二者不可混称。持球抢断和两种拦截则不仅观察进攻表旧，默认选择也据 72 或 73 ds 开启短表 ATO 窗口。持球槽、球态、历史控制方、精确两表、场区标记另作**诊断旁证**，不是此政策已收到的字段。仅拨球尚未取控的拍不应发出 `StartPlay`，开场用例同时验证此前没有调用。其余规则对照由对应 P0 独立验收。

## 持球抢断修复后的定向验收

`live_strip` 使用原 seed 43 和同一场景。`award_live_steal` 先按现有规则落定双表、控球人和场区，再调用 `StartPlay`；没有给策略加字段，也没有改时钟重置公式。实测 `TeamDecision` 看到 24.0 s 而非 7.2 s，短表 ATO 窗口关闭；调用时已是客队槽 5 在其后场持球。旧方 `TurnoverCommitted` 仍携带 7.2 s；新方 `PossessionEstablished` 仍在同一拍、按原顺序携带 24.0 s。其他取控入口不随此项调整。

**重演与工程证据**：冻结短切片照跑通过；当前树的整场 Native/WASM NBA/42 与 FIBA/7 三哈希一致。对修复前同配置轨迹，默认 NBA/42 最早在第 16557 拍已确认的持球抢断产生状态和滚动哈希差异，该拍事件与公开控球及两表未变；后续轨迹和批量教练输入可能随决策分流。默认 FIBA/7 对照整场一致。这不是旧轨迹逐拍兼容承诺：旧档字节格式未动，有该行为的旧轨迹应以旧引擎复算，不刷新 Golden 代替核对。[#223 录像窗口](CLUTCH_PROCESS_CASE.md)用当前树再次复现一致。

## 发球接球：保留已有顺序

`inbound_after_turnover_oob` 与 `inbound_after_retained_oob` 都从同一条主队后场出界散球开始，仅改变最后触球方；由出界判罚产生真实发球资格，而非直接注入接球。资格确定和发球在途期间均无 `StartPlay`、无 `PossessionEstablished`，两表停止。接球人合法触场并取得控制后，`StartPlay` 看到已提交的持球人和场区，比赛表为 499.9 s；接球拍剩余半拍随后才计入双表。

- **易手**：客队在其前场接球，进攻表 24.0 s，旧后场八秒计数归零。切片可在更早的判罚完成拍观察到发球资格；活球控制通知等到接球。
- **续发**：主队在其后场接球，保留 7.2 s 进攻表和已有 1.9 s 后场计数。`trigger_kind=1` 仍记录发球接续，但没有新换方切片边界或活球控制通知。

两个 NBA 判例与原进球后发球基线均通过。没有改发球运行时、未调整 `InboundSetup` 相位到拍尾的既有顺序，也未扩大到发球位置、角色锁定或节首计时问题。

## 防守篮板修复后的定向验收

`defensive_rebound` 仍用 NBA seed 42 的第 165 拍。修复前虽然已把进攻表设到 24.0 s，`StartPlay` 调用时仍处在 `ReboundScramble`、无人持球，场区也仍是旧方的；新增断言先在旧行为失败。修复后调用前已进入 `LiveBall`：客队槽 7 在己方后场持球，两表为 704.7 s / 24.0 s，后场计数归零。`ReboundSecured` 仍先于同拍 `PossessionEstablished(trigger_kind=2)`，球路、篮板竞争、时钟算法和事件归属不改。

`same_side_or_unreachable_carom_does_not_start_a_new_offense` 对照同一篮板站位：可达的低球由原进攻方收下并重置至 14.0 s；够不到的高球仍为散球。两者都无新的 `StartPlay`、无 `PossessionEstablished`、无换方切片边界。对手接管漏传散球仍沿原调用顺序，本项不并入其归责修正。

防板判例启停探针一致；冻结切片和 [#223 窗口](CLUTCH_PROCESS_CASE.md) 原样通过。相对本项修改前的默认 NBA/42 和 FIBA/7，整场 HTR1 逐字节相同，新树 Native/WASM 整场一致。

## 传球直接拦截修复后的定向验收

`direct_pass_interception` 沿用 seed 89 的同一条胸前传球。原断言在 `StartPlay` 读到旧攻方 7.2 s 时失败。修复后，落定客队槽 5 后场持球、控制方、新进攻表 24.0 s 和已清零的后场计数，再选择战术；旧短表不再误开 ATO 窗口。原拍仍按 `PassIntercepted` → `TurnoverCommitted` → `PossessionEstablished(trigger_kind=3)` 输出；前两事件携带旧表 7.2 s，最后一个携带新表 24.0 s。原有接管后的运动及出界检查仍在原顺序。

`deflected_pass_is_not_new_control` 用同一摆位、球路和概率，固定 seed 2 触发拨球。最后触球已归客队，但仍无人控制、原攻方球权记录和 7.2 s 进攻表没有被重置；只有拨球事件，没有新攻方 `StartPlay`、失误提交、控球通知或换方切片。本项不改散球之后的接管或归责。

冻结切片和 [#223 窗口](CLUTCH_PROCESS_CASE.md) 原样通过；默认 NBA/42、FIBA/7 整场 HTR1 与本项修改前逐字节相同，新树通过 Native/WASM 整场一致性。

## 投篮空中拦截修复后的定向验收

`shot_interception` 沿用 NBA seed 42 的下降无望进球场景。旧路径向 `StartPlay` 提供 7.3 s 和未提交完整的控制事实；修复后，在新攻方槽 5 前场取控、`LiveBall`、双表 400.0 s / 24.0 s 与后场计数落定后才询问。仍发原 `ShotResolved(InterceptedLive)`，不补造公开控球事件。切换见下节。

两个裁决对照沿实际飞行扫掠运行：有得分可能的下落球被防守触及，判干扰球、判给原攻方 3 分；NBA 无望进球且进攻表到期的空中触球判进攻计时违例，转入发球。两者均无新活球控制或 `StartPlay`，未改出手、球路或判罚公式。

默认 NBA/42、FIBA/7 整场 HTR1 与本项修改前逐字节相同，新树通过 Native/WASM 整场一致性。

## 跳球取控修复后的定向验收

`tip_control` 沿用 NBA seed 42：拨球后无人取控时不询问策略；第 15 拍真正取控后才调用 `StartPlay`。旧请求的进攻表为 `None`，只是默认战术估值用了 24.0 s 兜底；新请求实际收到 **24.0 s**。调用时已登记持球人、场区、开场获控方和箭头，原跳球与取控事件不变。

`held_ball_tip_keeps_exact_clock_for_the_same_team` 验证非开场争球：拨球后无人可达的拍只走比赛表，进攻表不动。原队接回时，`StartPlay` 读到的进攻表显示为 7.3 s，内核已恢复走表且仍保留 **727690 个 10 µs 单位（7.27690 s）**，没有取整回写或重置为 24.0 s；既有开场获控方和箭头不变。

跳球、定位球和切片测试通过，冻结 Golden 与 [#223 窗口](CLUTCH_PROCESS_CASE.md) 原样重演；默认 NBA/42 和 FIBA/7 前后整场 HTR1 逐字节相同，当前树 Native/WASM 同样一致。

## 空中拦截后的策略切换

`shot_interception_switches_only_on_the_next_pre_tick_after_restore` 固定第 5 拍已到期的请求：空中拦截触发旧绑定的 `StartPlay`，原切片只输出原有的 `ShotResolved(InterceptedLive)`。整拍结束时，以该结算及相符的已提交活球持球人确认新控方，通知一次 `ControlBoundary`；裁决转发球的反例不通知。首个安全 `PreTick`（第 6 拍）才激活新绑定。

交接检查点已有待切换和序列水位，下一段不再接收同一输入，也不重做换权拍。独立解码恢复只发 `Restored`，随后与连续运行同拍应用同一序列，帧、事件、己方侧车与三哈希一致。没有更改 `HSC3` 布局或承诺旧引擎的含策略切换轨迹逐拍相同；切片覆写通知仍由 `DEC-070` 跟踪。

## 新节首次取控的策略通知

`same_side_first_control_of_new_period_notifies` 与 `changed_side_first_control_of_new_period_notifies_once` 使用 NBA seed 42 的同一个节末判例：主队赢得开场跳球，Q2 按原规则由客队发球，仅改变 Q1 最后一持球队。旧实现只在主队结束 Q1 时通知；修复后两例都在客队合法接球并实际取控的第 8 拍发出一次 `ControlBoundary`，节末、发球资格落定及球在途都不通知。`inbound_after_retained_oob` 独立验证同节普通同方续发仍不会触发控球边界。

`PeriodStarted` 只清掉策略生命周期中上一节的控方去重记录，不改规则控制、发球资格、两表、切片路由或公开事件。连续运行及从节末和开节发球准备分别解码 `HSC3` 后恢复，得到相同的通知、帧、事件、己方侧车与三哈希；恢复只发 `Restored`，不重放之前的通知。现有 `HSC3` 字段和编码不变。旧检查点仍可读，但若旧引擎已执行开节转换并留下上一节的控方，读取时不猜测、不补发历史通知；上述一致性针对修复后产出的开节锚。

策略生命周期、切片、旁路统计和冻结 Golden 均通过；默认 NBA/42、FIBA/7 整场 HTR1 与本项修改前逐字节相同，Native/WASM 一致。

## 发球角色首次走位后锁定

`inbound_role_probe` 三条判例都从 NBA seed 42 自然推进到命中后的底线发球，再完成一拍落网。`switch_after_net_drop_preserves_the_pair` 在旧实现下失败：落网已让默认发球人（第 4 位）走位，随后到期的切换仍把释放者改成第 2 位、接球者改成第 1 位。修复后绑定照常在第 2 拍生效，但本次发球保持默认组合，输出与未切换的对照逐哈希相同；独立解码恢复运行得到同一结果，旧版无角色记录的检查点按原规则补记默认组合后也一致。该队下一次命中后发球才使用新策略选出的组合。

`switch_before_first_walk_chooses_the_new_pair` 确认首次走位前安装的策略仍可选出不同组合。`slice_override_after_net_drop_preserves_the_pair` 确认从落网锚启动的单片覆写不再重新选人，输出与无覆写相同；旧版无记录的同一年锚仍按原口径拒绝该覆写，不借用旧锚推断。判例只用发球推进和一次主动认输收尾，不改发球规则、时钟或走位。现有 `HSC3` 字段保存该记录，编码与版本不变。

发球角色策略、原生切换、FSM 物理、轮换与切片回归通过；`m3_m4_10` 的 Native/WASM 整场等价单独运行通过（约 18 分钟，本次总时限内未跑完组合批次后单独补跑）。默认 NBA/42、FIBA/7 整场 HTR1 与本项修改前逐字节相同，当前树 Native/WASM 一致。

## 节间暂停的资格与作废

`nba_intermission_timeout_is_refused_and_the_next_period_starts_normally` 与 FIBA 对应判例从 NBA/FIBA seed 42 的真实节末进入节间锚。旧实现在该锚上接受并收费即时 `CallTimeout`，随后把节间走回同一节的发球准备；修复后准入直接返回 `InvalidPhase`，队列仍为空，暂停数不变。FIBA 不允许活球暂停，节间前唯一合法的先行输入是哨响窗口内的请求，它已由裁决提交层丢弃，节间拍只发出 `DeadTime` 与 `PeriodStarted`。

NBA 另验证提前预约：在合法活球持球、节间尚差两拍时预约到节间拍的暂停，节间锚上仍在队列；执行层发 `PrerequisiteTimeoutUnavailable` 作废，不扣暂停、不进暂停，该拍只多一条作废记录，之后的 `DeadTime` 与 `PeriodStarted` 与无输入的对照一致。下一节按规则发球并进入活球，两队暂停数完整；从节间后锚解码恢复的引擎得到同样结果。该预约尚不能由原生切片执行器重演：它只在接受点重准入，在节间锚会拒绝更早接受的记录（`DEC-050`），这是执行器限制，不是本项的内核缺口。没有新增线事件或改枚举。

节间暂停、发球角色、哨响暂停等命令与 FSM 回归，教练控制策略、原生切换、切片与冻结 Golden 通过；默认 NBA/42、FIBA/7 整场 HTR1 与本项修改前逐字节相同，当前树 Native/WASM 一致。

## 半场换篮与加时攻向

`attack_direction(quarter, team)` 是唯一来源：上半场主队攻 `+x`，下半场两队换篮，每个加时延续下半场。规则边界判例固定 NBA/FIBA 在 Q1–Q2、Q3–Q4 与 Q5–Q8 的两队方向，并要求两队始终相反。`attack_direction_probe` 从 NBA/FIBA seed 42 的短节比赛真实推进到 Q2 与 Q3 的开节发球：修复前 NBA Q3 仍由客队从 −x 底线发球（继续攻 `+x`），修复后发球点、接球球队与接球时的后场/前场分类都跟随新篮筐；NBA 加时以中圈跳球开场，取控后的前场分类与权威方向一致。

引擎约 30 处按队索引的推算（含 `CommandSide` 分支、掩护意图的 `view.quarter`、无球仲裁的 `plan_offball` 新增节次参数）和审计 linter 均改为调用该函数，未镜像场地或改线布局。`m1_fsm_physics` 的 NBA 最后两分钟发球判例与 `p2_long_tail_rules` 的 clear-path 判例改为按权威方向表达坐标，断言的规则不变。

默认 NBA/42 与 FIBA/7 整场：上半场逐拍状态、事件与滚动哈希与本项修改前完全一致（首次差异分别在第 15096 与第 12560 拍，即各自中场），下半场随之改变；当前树 Native/WASM 整场一致，冻结 WASM ABI 与 27 页内存不变。规则、物理、战术、掩护、切片、轮换与冻结 Golden 回归通过。`p2_long_tail_rules` 另有三例 `roster - 17` 无符号下溢的基线既有失败，修改前同样失败，未在本项处理。

## 短阵容未分配角色

`shorthanded_probe` 用 `assign_playbook_roles` 的真实四人绑定（一个角色为 `0xFF`）驱动三条路径。旧实现下：线性阶段退出在 `advance_legacy_playbook_phase` 直接 `index out of bounds: the len is 5 but the index is 255`；V2 掩护边对未分配掩护者返回与持球人重合的错误位置；`TargetAdvantage` 因 `.min(4)` 折叠对未分配角色误判成立。修复后线性退出继续推演并在时间回退处换阶段，掩护边与两条角色条件在未分配角色处跳过（`graph_screen_positions` 为 `None`、条件为假），五人绑定的掩护仍正常解析。

新增 `bound_role_slot` 作为唯一解析入口，未改角色优先级、时间回退或五人战术。默认 NBA/42、FIBA/7 整场 HTR1 与本项修改前逐字节相同，当前树 Native/WASM 一致；战术、掩护、无球仲裁、切片、物理回归与冻结 Golden、`lint` 通过。

## CCD 未收敛不再冻结无关球员

`an_unconverged_component_does_not_freeze_an_unrelated_player` 构造十人向心挤压的局部未收敛分量，另放一名远离且沿 x 移动的球员。旧实现下该球员只移动 0.0016 m（应 0.3 m），因为 Step 33 的尾部把整拍剩余时间对所有人一并丢弃；修复后它按自身速度走完，并检查拥挤分量内任意两人不穿透。四场固定种子整场实测共 1891 次剩余时间丢弃，每次都有未接触球员在移动，验证了「局部未收敛冻结无关球员」这一机制，而非推测。

`court_navigation` 阈值未改：NBA/77 最长活球越界由 28 拍降为 16 拍（上限 20），四场固定种子全部通过；`physics_budget` 的预算常量与零分配断言不变。默认 NBA/42、FIBA/7 整场 Native/WASM 一致。`m2_tactics_wp` 的 shooter gravity 断言改为比较角侧射手与最近防守人的距离：修复前突破持球人反而让角侧更拥挤（3.45 m 对 4.92 m），修复后方向正确（3.45 m 对 2.93 m），新断言在修复前失败、修复后通过。

冻结切片 Golden 因物理变化重录：旧夹具固化的是冻结状态下的轨迹，第一回合只持续 44 拍并含一次位置与出手判定不符的「篮下出手」。重录前已核对差异来源，未调整阈值；见 [SLICE_GOLDEN](SLICE_GOLDEN.md)。

## 持球掩码只含规则资格

`strategy_preferences_do_not_change_the_legal_action_set` 对三威胁、运球、合球三种脚步状态各取参考集合，再分别传入 WP 模式领先、短进攻表、落后三种偏好组合。旧实现下短表会从合法集合删掉 `FollowPlay`；修复后三组与参考集合逐项相同。`kernel_constraints_still_remove_actions` 固定内核仍拥有的三类约束：抬起的枢轴脚只能出手或传球、跳停锁双脚后没有枢轴、空中持球只能出手或传球，以及没有战术可续时不提供 `FollowPlay`。

`late_shot_clock_scores_follow_play_down_without_removing_it` 证明短表偏好以评分保留：掩码已无时钟入参，`follow_play_late_penalty` 在进攻表健康或未知时为 0，在阈值处起步，并随表走完单调上升。WP 领先不再删除 `FollowPlay`，比分通过 `evaluate_wp_hold` 的 `delta_s` 影响评分。

`pump_fake_legality_and_value_are_separated` 处理掩码之后的第二层过滤：`pump_fake_is_legal` 只保留后场几何、活球 0.3 秒规则、在途互斥与物理时间，四种情形仍判不合法；`pump_fake_gain` 把「能否卖出假投」变成分数——没有近身防守人、超出射程、对位人已离地三类都保持合法但评分为负，可卖出的不罚分，并在射程方向上单调。该层原实现按射程 8 m、贴身距离和防守人 `z_m`/`vz_m_s` 精确为零删除动作，既不属规则资格，也把对手内部精度带进了候选。

掩码签名由八个参数收窄为脚步、队友与是否有战术三项，五个调用点同步更新；`EngineTunables` 线布局未改。默认 NBA/42、FIBA/7 整场滚动哈希与本项修改前相同，当前树 Native/WASM 一致；核心库、持球、末节、战术、切片回归与冻结 Golden、`lint` 通过。FollowPlay 的具体可继续对象及接受后承诺由 `ISS-040` 单独验收，不随资格掩码一并宣称。

## 持球策略收到可解释的场况

`on_ball_policy_observes_the_facts_needed_to_explain_its_choice` 注册一个只记录观察的持球策略，锁定 `OnBallObservation` 的每一类字段：我方球员身份与位置、节次与已提交比分、两张表（与引擎当前值一致）、由 `rules::attack_direction` 给出的攻向、本人持有活运球（`LiveTripleThreat` 或 `Dribbling`）、双脚未锁且未离地、以及可见接应——只含本队槽位、间距与最近防守人距离。

`hidden_opponent_information_does_not_change_the_on_ball_observation` 在同一场景下翻转对手球探倾向（`pass_vs_shoot`、`gamble_steal`、`pnr_roll_vs_pop`）并改动对手私人计时，两次捕获的观察逐字段相同：对手未显露的信息既不进入窗口也不进入候选。

`OnBallAction` 改为使用专用观察类型，其余十个球员决策点仍用 `PlayerDecision`；`at_player` 的绑定查询仍按 `observation.player` 解析，未改注册语义。默认 NBA/42、FIBA/7 整场滚动哈希与本项修改前相同，当前树 Native/WASM 一致；持球、防守、教练、战术、物理、切片与冻结 Golden、`lint` 通过。

## 持球开窗在末节同样生效

`win_probability_mode_still_honours_a_closed_on_ball_window` 在第四节、比分持平、剩 1:00 的 WP 场景注册一个只答「不开」的窗口策略：旧实现下持球动作策略照常每拍被询问（`cadence` 一次未被调用），修复后窗口被征询且动作策略不被调用。

`objective_urgency_reopens_a_closed_on_ball_window` 对三种客观紧急情形（比赛表 3 秒、进攻表 4 秒、篮下 1.8 m 出手机会）验证即使窗口策略说「不开」也立即重评，统一开窗不会变成硬锁。`an_open_window_allows_repeated_quick_passes` 验证窗口开放时可被反复征询且两次快传都能发生，不是硬禁快传。`a_closed_window_is_not_reported_as_a_rejection` 区分「没开窗」与「策略拒绝」：前者不产生 `first_policy_rejection`，后者对未在候选中的接球人提案产生 `OnBallAction` 拒绝。

窗口观察新增 `endgame_wp`，让策略知道自己在哪种频率下作答；legacy 默认在 WP 下为「每拍可读」、在常态下保持原节拍，因此默认整场行为不变：NBA/42、FIBA/7 滚动哈希与本项修改前相同，Native/WASM 一致。持球、防守、教练、战术、物理、切片与冻结 Golden、`lint` 通过。

## 证据边界

[夹具](../crates/hoops-core/src/engine/start_play_probe.rs)及记录钩子只在 Rust `cfg(test)` 下存在；启停各跑同一确定性输入，逐拍核对事件和 RNG 计数，核对帧、己方侧车、命令、规范状态和三条哈希的输出。本页不是部署、对外遥测、归档追溯或跨平台一致性的证明，不替代[冻结切片 Golden](SLICE_GOLDEN.md)，不修改已有测试入口。
