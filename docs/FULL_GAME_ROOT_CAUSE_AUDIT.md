# 整场回放根因审计：湾区传切 120–123 波士顿五外

对象：NBA，seed 42，`ecb26f1`，完整批量录像 `sim_a51e1277ab01440bb47e80ad3d5032be`。本次只做诊断，未修改引擎、前端、配置或基线。

> 本页保留单场证据与局部机制，不作为产品优先级。关于规则、策略、意图和执行如何分工，以及先验证哪些比赛进程，见[比赛逻辑架构审计](BASKETBALL_LOGIC_ARCHITECTURE_AUDIT.md)。

## 证据与口径

- 精确复现：本地 CLI 导出和服务端现有录像逐项比较，30,569 个公开帧、2,737 个事件完全一致。战术归属和目标点取自同一场赛后 debug 流；关键回合从公开事件和球轨迹复核。
- 单场现象与稳定偏差分开。用同一对阵、seed 42–53 跑了 12 局 `audit`。平均每队 117.08 分、pace 92.27、三分出手占 52.48%、eFG 58.10%、TOV% 6.10%、FT 85.67%；本项目对应目标为 [110,118]、[96,102]、[36%,44%]、[52%,57%]、[12%,16%]、[66%,88%]。这是局部交叉验证，不是 50 场正式校准。[门禁口径](TESTING.md)
- 下文「确认」指源码路径与样本吻合；「机制已定位」指有明确代码机制，尚未对该现象的全部贡献做隔离试验；「不成立」指原观察口径有误或不能支持原结论。

| 原观察 | 复算结果 |
| --- | --- |
| 进攻面积 44/26 m²；#5 仅 12 m² | 本地 `data/recordings/possessions.mjs:15–23` 的凸包链拼接少了一个端点且鞋带公式没闭合，误差随攻向变化。按原筛选（`LiveBall`、进攻方、球在进攻半场）重算：主/客每个片段等权 40.0/40.4 m²；按拍加权 38.1/39.0 m²；#5 为 26.0 m²，仍有 24 拍出现 3–4 人距篮筐不足 4 m。没有同口径的真实五外面积对照。 |
| 62% 贴身、53% 无球防守贴身；从未低于 0.3 m | 15,346/24,733 拍最近一对中心距离 <0.75 m；其中跨队占全部拍 53.4%，排除持球者后是 44.4%；最近一对为同队占 8.7%。以真正有持球者的帧为分母，其最近防守人 <0.75 m 占 16.5%。有 1 拍低于 0.3 m（tick 8130，0.286 m），不是 62% 发生身体穿透。 |
| 三分 44/103、两分 34/84 | 这是出手事件口径，含被犯规且未进的 16 次。`boxscore` 口径为三分 **44/96（45.8%，出手占 56.1%）**、两分 **34/75（45.3%）**、罚球 43/46；Q2 共 80 分，前 6 分钟是 44 分，不是 52 分。[正式统计代码](../crates/hoops-output/src/boxscore.rs#L190) |
| 无上篮、全部跳投 | 按 `ShotReleased` 对齐同拍出手者，49 次 `Layup`、138 次 `ShootJumper` 标签、0 次 `Dunk`。只统计 `LiveBall` 的动作占比会漏掉投篮飞行期；抛投与跳投本来就共享公开动作，并非 138 次都是真跳投。 |
| 全场回合过快，关键时刻 31 传/分钟 | 195 是 `PossessionEstablished` 事件数，不是独立 NBA pace 口径；其中连续同队建立 16 次。11.3/14.1 秒仅 `LiveBall` 累积时间；篮板后过中线 2.41 秒来自 56 个能识别过线的防守篮板片段，用球坐标代理，不是合法前场控制用时。传球 856 次，按 48 分钟为 17.8 次/比赛分钟、按 `LiveBall` 为 20.8 次/活球进攻分钟；Q4 全节 28.5，末 2 分钟分差 ≤5 为 126 次/99.7 秒（75.8 次/该口径分钟）。不能混用真实 NBA 的分母。 |

## A. 站位、跑动、攻防节奏

| 现象 | 根因与证据 |
| --- | --- |
| 「五外」局部堆人 | **确认：队名不约束战术或站位。** 波士顿 `five_out_delay` 配置权重 0.30；兼容抽签遍历全部战术，未列项目默认 0.05、上一战术降权，还受时钟及 ATO 影响。赛后 debug 显示客队 97 个建立点仅 21 个是 `five_out_delay`，27 个 `spread_pnr`、7 个 `high_post_hub`；#5（tick 587）实际是 `high_post_hub`。`five_out_delay` 自身也会进高位策应、递手和切入，并非五个人永久外站；其客队前场帧均面积 37.9 m²。运动层对逐位角色先走接球、转换、顺下、切入等分支，只有部分动作落入局部空间场；后置分离保证的是局部目标间距，不保证五人占不同战略区域。[抽签](../crates/hoops-core/src/engine/offense.rs#L145) · [球队权重](../configs/teams/boston_five_out.toml#L3) · [五外脚本](../configs/playbooks/five_out_delay.toml#L57) · [运动目标](../crates/hoops-core/src/engine/offense.rs#L1357) · [目标分离](../crates/hoops-core/src/engine/offense.rs#L990) |
| 无球一直跑 | **机制已定位：目标频繁变动，标签进一步放大观感。** 无球空间场每拍从锚点周围 13 点重选，按当拍队友、对手和球重计分；采用加速度、动量和近点减速，没有为这个目标选择保留跨拍承诺。仅在客队相邻、同战术且双方帧均非持球的前场比较中，不同战术约 12–15% 的目标改变量超过 1 m。无球进攻位置采样有 76.5% 标作 `Jog`、9.9% `Idle`；`Jog` 是 >0.55 m/s 且不满足冲刺等条件的通用标签，不是已经执行了某种跑位战术。[空间场](../crates/hoops-core/src/tactics/mod.rs#L1652) · [速度执行](../crates/hoops-core/src/engine/physics.rs#L368) · [动作归类](../crates/hoops-core/src/engine/mod.rs#L8005) |
| 贴无球人、协防慢 | **确认有协防，不是缺实现。** 这场 `drop_base` / `switch_all` 都以人盯人为底；常态目标是「对位人 → 护筐点」插值，射手越危险偏移越小，切入篮下时对位人和护筐点又可能本来就很近；低位协防另有突破/指定挡拆条件，人盯人换帮助目标还可能等 1–4 拍。前场持球帧中，实际 <0.75 m 的无球对位组合，其防守目标离被防者中位约 0.59 m（同口径所有无球盯防约 1.47 m）。Podziemski–White 的 2329 拍是两人距离阈值累计，不是连续重叠 39 秒。应区分战术距离、实际碰撞与 UI 遮挡。[协防目标](../crates/hoops-core/src/engine/defense.rs#L1960) · [插值](../crates/hoops-core/src/tactics/mod.rs#L724) · [反应延迟](../crates/hoops-core/src/engine/mod.rs#L7705) |
| 掩护、递手少 | **机制已定位。** 当前战术阶段先得有 `SetScreen`；持球掩护还要在前场、持球人离筐 >3.6 m、有实际控制且未起跳/出手前摇。目标追防守者外胯，到 0.70 m 内才请求站定；公开帧还要求着地且速度 ≤0.75 m/s。传球或开始出手时撤销原持球掩护；真正「用到」还需发生接触及使用者借掩护移动，不能把 130 拍 / 42 个片段当 130 次有效掩护。递手仅为战术目标和 ≤2.45 m 等条件都满足时的短传，不是始终开放的动作。未用逐拍内部观测拆出指派、到位和有效使用各自丢失多少。[指派](../crates/hoops-core/src/engine/mod.rs#L7094) · [就位](../crates/hoops-core/src/engine/offense.rs#L1772) · [撤销](../crates/hoops-core/src/engine/mod.rs#L6934) · [使用判定](../crates/hoops-core/src/engine/screens.rs#L124) · [递手](../crates/hoops-core/src/engine/offense.rs#L3555) |
| 突破少、没有扣篮 | **不是没有能力。** `Drive` 是合法候选中的一项，和传球、出手竞争；早钟、有防守且无转换或掩护优势时还扣分。0.4% 用了十名球员的动作拍作分母，不能当突破选择率。扣篮先要求 Dunk ≥75 且距筐 ≤1.3 m，再要求距筐 ≤0.90 m、前方深度 0.10–0.90 m、面向及出手高度达标，不满足会回落为上篮。本场距筐 ≤0.90 m 的 5 次出手均未同时满足属性及位置的初筛，Porzingis 的最近一次前向深度约 0.01 m。不是动画漏播。[突破评分](../crates/hoops-core/src/engine/offense.rs#L3104) · [终结初筛](../crates/hoops-core/src/resolve/mod.rs#L60) · [扣篮几何](../crates/hoops-core/src/engine/shot_forms.rs#L29) |
| 推进快，整场是否过快 | **快推机制确认，整场过快不成立。** 防板触发转换窗口；持球人朝过中线目标以 0.88 速度系数推进（非转换 0.42），队友跑转换道；向前传有额外价值。球队 `pace` 在半场评分中主要调走战术/持球权重，并非全局控速器。12 局的项目 pace 反而低于目标，说明画面里动作密、推进快与比赛回合总数是两件事。[转换窗口](../crates/hoops-core/src/engine/offense.rs#L680) · [推进](../crates/hoops-core/src/engine/offense.rs#L1397) · [节奏](../crates/hoops-core/src/engine/offense.rs#L2880) |

## B. 传球与末节

- **关键回合 #223 的连传来自关键时刻决策分支。** Q4 1:40.0、客队 120–117 领先，tick 29486 取得防守篮板，到 1:24.9（29637）失误。32 次传球中，可配对的 31 次再传全部在接球后 ≤0.3 秒，且中位仅 0.1 秒。Q1–Q3 同口径的快传只有 18/416，中位 0.7 秒。
- **代码因果链：** Q4/加时最后 120 秒、分差 ≤8（或进攻计时关闭）切到 WP；绕过常态接球后第 7 拍/后续每 12 拍的决策节拍。WP 给每个安全接应人同样的 `0.98 * WP(Hold)`，不计实际接球人价值、传球失误、接球间隔和回传冷却；常态分支的短回传惩罚在这里不执行。默认还对每个候选独立 softmax，四个近似同分的 `Pass` 会叠加采样质量；仅最后 ≤24 秒改取最高分。原始 `Hold` 与 `FollowPlay` 都是空操作；后续 `Hold` 已由 `ISS-040` 改为可打断的承诺，`FollowPlay` 则只绑定并延续当前有效的持球任务。WP 传球候选估值与回传代价现由 `ISS-031` 单因素判例修订；独立只读的 #223 全片重跑未包含在本项，也不据此把整片连传归因关闭。**不是没算时钟，而是估值/采样/执行不一致。** [WP 启用](../crates/hoops-core/src/engine/offense.rs#L2358) · [常态节拍](../crates/hoops-core/src/engine/offense.rs#L2490) · [同质传球估值](../crates/hoops-core/src/engine/offense.rs#L2756) · [候选采样](../crates/hoops-core/src/decision.rs#L522) · [Hold 执行](../crates/hoops-core/src/engine/offense.rs#L3308) · [持球估算](../crates/hoops-core/src/tactics/mod.rs#L1185)
- **已做单因素干预。** 仅在 `/tmp` 的配置副本把 `wp_mode_max_abs_score_diff` 从 8 改成 0（平分或进攻计时关闭仍可用 WP）。同种子首次帧差异是 tick 29245，恰好进入 Q4 2:00 且分差为 3；窄口径末段传球从 126/99.7 秒降至 92/94.6 秒。后续比分和路径一起变化，不能把降幅全部归到某个评分项；仍残留 0.1 秒再传，不能声称只改开关就修好。
- **该回合最后一传并非抢断。** tick 29633 Brown 击地传 Holiday；29635 球到目标且接球人就在约 0.12 m 内，但球以接球判失后的降速模式进入散球，29637 Looney 收回，Brown 计失误。事件无 `PassIntercepted`。源码中接球判失受球速、接球能力、近防等影响；该球约 3 m 的击地传球只给两拍，轨迹后段垂直速度也进入接球球速计算。[出手及飞行时长](../crates/hoops-core/src/engine/offense.rs#L3628) · [接球失败](../crates/hoops-core/src/engine/mod.rs#L6281) · [判失公式](../crates/hoops-core/src/physics/pass.rs#L209) · [失误归责](../crates/hoops-core/src/engine/mod.rs#L5036)
- **常态传球多与 Lob 多是两层。** 常态 EPV 把接球后的最佳投/突/再传作为潜在回报，传球有固定/距离摩擦，但没有跨回合内多次传导累积成本；近时回传只有限时扣分，接应人还得到场上目标跟随，传球失败风险偏低。选人后才选球路；对手距传球线 <0.85 m、距离 ≥7 m、传球能力 ≥0.68 直接优先判 `Lob`，排在击地与长传前，不是专为顺下/空接。248/856 是普通高弧传球代码，不等于 248 次空接。[传球 EPV](../crates/hoops-core/src/tactics/mod.rs#L1402) · [回传惩罚](../crates/hoops-core/src/engine/offense.rs#L2995) · [球路顺序](../crates/hoops-core/src/engine/offense.rs#L216)

## C. 投篮与比分

| 现象 | 根因与证据 |
| --- | --- |
| 三分出手多、外线收益高 | **跨种子成立。** 兼容持球评估按 2/3 分计回报、把其他球员的投/突纳入传球价值；`quick_look` 只需开阔且距前传 ≤14 拍就加约 0.30 EPV，不要求纯接投或实际掩护；部分无球空间场偏爱三分落点。同时，选择时干扰主要按地面距离，实际离手干扰按三维手位与朝向；防守协防/收回有局部条件和延迟。命中由区域/动作属性、干扰、疲劳、节奏等和 RNG 决定，实际弹道还会修正结果。不能把 43%/46% 全归因于一个投篮常量。[快读加分](../crates/hoops-core/src/engine/offense.rs#L357) · [选投](../crates/hoops-core/src/engine/offense.rs#L2899) · [离手干扰](../crates/hoops-core/src/engine/offense.rs#L4143) · [概率](../crates/hoops-core/src/resolve/mod.rs#L106) · [既有 ISS-008](CODE_ISSUES.md#iss-008真实性校准长期超标项3paast与决策中间动作缺失) |
| Q2 80 分、单节命中率起伏 | **单场结果，不是已证实的节次 bug。** Q2 = 14 个两分 + 13 个三分 + 13 个罚球；单节三分正式分母只有 20–29 次。本场 2P/3P 受到选球、此局的干扰/罚球机会及随机结果影响。12 局均值不是整场普遍高分或整体提速的证据；稳定偏差是三分占比/eFG 高与失误低。 |
| 罚球 93.5% | 结算只按 `0.50 + 0.42 × 罚球属性/99` 与随机数比较，不使用本场疲劳或压力。按这 46 次实际罚球者属性估算，期望约 39.6/46（86.1%）；43 中及以上的概率约一成（以这组出手为固定条件的近似），12 局为 85.67%。原结论不应视为独立 bug；属性到命中率的标定仍可单独审计。[罚球实现](../crates/hoops-core/src/engine/mod.rs#L3208) |
| Curry 41、Klay 34，Payton 0/7 | **集中属可解释，不是比分归责错误。** Curry 27 次、Klay 17 次原始出手，合计 75/120 分；球员属性、角色/阵容、出手位置和现有 EPV 共同决定球权与得分。代码没有按球员强制均分的环节。Payton 是运动战 0/7，罚球得 2 分。本场不足以证明角色份额长期失真。[阵容及球员档案](../configs/teams/bay_motion_split.toml) · [投篮/突破/传球倾向](../crates/hoops-core/src/engine/offense.rs#L3202) |

## D. 球物理、判罚与统计

| 现象 | 根因与证据 |
| --- | --- |
| 1 抢断、9 失误 | **失误偏少跨种子成立。** 传球线路必须同时落入触球距离、手高和 ±0.26 rad 的面朝锥，且干净拦截以 0.012 基础 hazard 计，按 `0.85/飞行拍数` 分摊。持球扒球又有 Gathered/近防、或选 `Drive` + 1.5 m 近防等门槛。直接接管才记抢断，`FromLoosePass` 的防板式回收仅记传球失误；本场唯一活球抢断在 tick 23118，无飞行拦截事件。不能用 9 次失误再加 24 次违例来补统计。[拦截几何](../crates/hoops-core/src/physics/pass.rs#L139) · [拦截概率](../crates/hoops-core/src/resolve/mod.rs#L375) · [逐拍缩放](../crates/hoops-core/src/engine/mod.rs#L6069) · [扒球](../crates/hoops-core/src/engine/offense.rs#L2467) · [统计](../crates/hoops-output/src/boxscore.rs#L292) |
| 1 盖帽，另有 2 干扰球和 2 篮筐干扰 | **是两套判定链，不是少记同一种事件。** 离手盖帽先过 0.85 m / `c_geom ≥0.35` 门槛，才给盖帽属性概率；按公开量化值只有约 25/187 达到门槛，唯一盖帽出手与结算同 tick 7336。飞行期手部扫掠从离手后第 2 拍起、无延后犯规才启用；legacy `Contest` 默认对符合几何入口的机会跳，并不预判会不会触及受保护球。触球后由 NBA 圆柱、篮板触及、有无命中可能及下降段规则判盖帽/干扰。四次干扰发生于 6701 / 11452 / 25719 / 27925；画面把球放进篮下是判罚成功后写入的球坐标，不是触球位置。四次频率是否普遍偏高还未跨种子统计。[离手盖帽](../crates/hoops-core/src/engine/offense.rs#L4217) · [飞行扫掠](../crates/hoops-core/src/engine/mod.rs#L3631) · [Contest 默认](../crates/hoops-core/src/engine/defense.rs#L143) · [判罚分类](../crates/hoops-core/src/physics/mod.rs#L1122) · [判罚后画面](../crates/hoops-core/src/engine/mod.rs#L3887) |
| 16 次打铁后出界、长篮板 | **球物理和抢板目标共同作用。** 16 次无控制就出界：13 次越边线（全部碰框）、3 次终线/背板方向；13 个边线样本的碰框后早期水平速度约 4.5–5.5 m/s。篮圈按法向反射（系数写成 `1.64 × approach`），背板保留法向反弹 0.82；飞行结束后原速度直接进入散球，地板系数只在落地处理。防守投篮飞行阶段的目标有 75% 权重拉向篮前，打铁后才齐追当前球坐标，不提前分工抢预计落点，且接管受可达性限制。按 69 个运动战/罚球失手后的活球拿板算，接管时离筐中位 3.95 m、p90 7.62 m；不是第一落点。两条贡献各占多少仍需隔离。**归责规则与物理分开：** 16 球都记死球团队篮板、不记球员失误；界外归最后触球人（14 次是射手、2 次是其他触球者）。[碰框和背板](../crates/hoops-core/src/physics/shot.rs#L341) · [地板](../crates/hoops-core/src/engine/physics.rs#L216) · [卡位/追球](../crates/hoops-core/src/engine/physics.rs#L1078) · [可达性](../crates/hoops-core/src/engine/mod.rs#L4570) · [归责](../crates/hoops-core/src/engine/mod.rs#L4382) · [既有 ISS-018](CODE_ISSUES.md#iss-018投篮后篮板站位拥堵e2) |
| 脚踢球、攻防三秒、末段争球 | 两次脚踢球来自低于 0.65 m、0.38 m 内的地面轨迹采样与概率判定；代码把它当故意踢球，并没有独立「伸脚」意图可从录像确认。攻三秒/防三秒各一次来自前场禁区计时器，防守距任意进攻人 ≤1.05 m 时重置；不足以判定规则频率异常。末段 6.3 秒是 `HELD_BALL`：夹击几何、持球时间及概率触发，NBA 分支恢复跳球；这套近似触发不等于真的模拟双手握球，但跳球恢复方式符合 [NBA Rule 6](https://official.nba.com/rule-no-6-putting-ball-in-play-live-dead-ball/)。Tatum 是 1.7 秒出手、0.5 秒命中；主队随后 0.1 秒有合法最后一投，不是终场提前结束。[脚踢采样](../crates/hoops-core/src/physics/pass.rs#L165) · [脚踢判定](../crates/hoops-core/src/engine/mod.rs#L6242) · [禁区时钟](../crates/hoops-core/src/engine/rules_commit.rs#L1817) · [争球触发](../crates/hoops-core/src/engine/offense.rs#L2400) · [恢复](../crates/hoops-core/src/engine/rules_commit.rs#L1159) |
| 下半场不换篮 | **内核已修复，公开投影仍待处理。** 原缺口是攻守方向从队索引计算（主 `+1`、客 `−1`），节间进 Q3 时不换篮；现由 [`rules::attack_direction`](../crates/hoops-core/src/rules/mod.rs) 按节次统一给出，引擎运动、判罚、场区、发球、掩护意图与严格策略观察、审计 linter 均消费它。按 [NBA Rule 4 §I-b](https://official.nba.com/rule-no-4-definitions/) 下半场交换、OT 延续下半场，FIBA Art. 9.5/9.6 相同；不是翻转 Canvas。[验收](START_PLAY_HANDOFF_CASES.md#半场换篮与加时攻向)。查看器得分特效仍用绝对方向假设（[playback-fx.js](../viewer/playback-fx.js#L51)），由 `p2-direction-projection` 处理。 |

## E. 教练与轮换

- **成组换人来自配置与执行方式。** 两队配置相同的整五人目标时段（12:00–6:00 首发、6:00–2:00 替补组合、Q4 4:00–0 首发）；窗口重叠按 `.find()` 首项匹配。死球窗口一次提交多个满足条件的目标球员，无主动错峰目标。71 次换人中 55 次为第 4 档，12 次第 2 档，4 次第 3 档。Q4 1:04.9 暂停，同一拍双方各换三人，恰是第 4 档；并非把场上五人全部换掉。精确相同的分钟数可由成组进出自然产生。[配置](../configs/teams/boston_five_out.toml#L22) · [脚本优先级](../crates/hoops-core/src/rotation/mod.rs#L624) · [提交窗口](../crates/hoops-core/src/engine/rotation.rs#L282)
- **暂停确实少，但 `reason_tag=1` 不能逆推出全是强制发起。** `CallTimeout` 只在对手运动战/末罚命中后的发球入口调用，还受权限、配额、上次后 1200 仿真拍冷却约束。legacy 只在对手连续拿 ≥8 分，或 Q4/OT 剩 ≤90 秒、落后 1–6 且对手连得 ≥2 分时叫停；没有对于合法的其他时机（比如己方活球受困、末段控球需设计进攻）的自动评估。本场 8 个强制槽标签，其中至少 Q4 8:21.6（25324）和 3:17.4（28445）在命中后下一拍发起、发生于对应强制时点之前，是主动暂停抵扣强制槽；另有 Q4 1:04.9（29419）普通暂停。故不是「只有一次主动叫停」，按本场事件路径可分 6 次自动强制、3 次教练策略触发。[调用入口](../crates/hoops-core/src/engine/mod.rs#L2458) · [教练阈值](../crates/hoops-core/src/engine/mod.rs#L2214) · [槽位归类及自动触发](../crates/hoops-core/src/rules/mod.rs#L229) |

## F. 回放与部署

| 现象 | 根因与证据 |
| --- | --- |
| 得分不醒目、没有终场横幅 | 得分不是漏播：`PlaybackEffects` 从已提交 `ShotResolved` / 帧分差生成约 8.5 仿真拍的 `swish`，Canvas 叠层主要是篮圈效果及 13/16 px 的 `+分` 标签；顶栏数字直接更新。`GameOver` 顶栏已有文字，Canvas 状态条只处理鸣哨/复核/暂停，未使用 `GameEnded` 渲染终场结果。[得分特效](../viewer/playback-fx.js#L1) · [画面表现](../viewer/renderer.js#L556) · [状态条](../viewer/renderer.js#L603) |
| 终场教练按钮「还能点」 | **不成立（该录像）。** `liveRunning()` 要求是运行中的直播且非存档，`updateCoachControls()` 禁用整个 `fieldset`。浏览器对已归档回放验证三按钮均 `matches(':disabled') === true`，即使暂停、弃权的按钮自身 `.disabled` 可为 false（继承禁用）。CSS 仅降到 0.48 透明度、保留彩色，产生看似可用的视觉误导。直播最后一帧到 WebSocket 关闭/状态刷新另有短暂状态同步风险，但不等于该归档页面可发指令。[查看器禁用条件](../viewer/app.js#L175) · [fieldset](../viewer/index.html#L199) · [样式](../viewer/styles.css#L288) · [WS 关闭](../viewer/app.js#L611) |
| 号码遮挡、动作后缀忽隐忽现、终结视觉相似 | 球员圆使用世界位置、统一最小半径与固定绘制顺序，球衣号画在圆中央；相邻圆重叠时不避让。只对标签尝试避碰，挤时回退成「仅姓氏」或不画；动作字段按离散帧更新。公开帧还把假投映射到 `ShootJumper`、移动掩护尝试映射到慢跑/站位；抛投和跳投同码，Canvas 只画标记式起跳，不画人体动作。[号码和文本回退](../viewer/renderer.js#L383) · [标签布局](../viewer/court-labels.js#L21) · [公开动作映射](../crates/hoops-core/src/engine/frames.rs#L288) · [起跳投影](../viewer/motion-projection.js#L64) |
| 死球「球权」滞后，缺攻向 | **显示语义错位，不是发球队算错。** 公开帧发已建立的 `possession_side`，UI 无条件写「球权」。`InboundContext.side` 与之不同，直到合法恢复时才提交；例如 Q2/Q3 `PeriodStarted` 的发球方是客队，但 7928–7933 / 15608–15613 的公开字段仍是原主队，随后正确变更。回放没有把发球权/原球权分开，也没有攻向字段或指示器。[阶段恢复](../crates/hoops-core/src/engine/mod.rs#L2830) · [公开字段](../crates/hoops-core/src/engine/frames.rs#L373) · [显示](../viewer/app.js#L153) |
| 场地与人物太小；总体流畅 | 桌面双栏占掉 290–360 px，画布再把全场及外沿等比容纳、固定中圈为中心，无半场跟随/放大模式；不是 860×458 的硬编码。渲染对连续拍插值、碰撞/阶段变化不造过渡，球轨迹另有高度投影。复核覆盖是整场档案数据 + 抽帧/关键片段，不能用局部录像抽样声称整个播放链永远不卡顿。[双栏](../viewer/styles.css#L160) · [几何映射](../viewer/renderer.js#L86) · [插值](../viewer/replay-state.js#L1) · [球投影](../viewer/motion-projection.js#L11) |
| 网页不能做 Profile A/B | **独立的接入缺口。** `CreateSimulationRequest` 无策略字段，server batch/live 都调用默认 `SimulationEngine::new()`；CLI `run` 和切片工具有显式 Profile 入口。服务器接入还需把实际策略绑定纳入归档与重演，不能只加前端选项，更不能用 Profile 规避物理/规则问题。[请求](../crates/hoops-server/src/routes.rs#L278) · [batch](../crates/hoops-server/src/batch_scheduler.rs#L83) · [live](../crates/hoops-server/src/live_actor.rs#L309) · [CLI](../crates/hoops-cli/src/main.rs#L184) |

## 录像样本的定向验证建议

1. **决策层：** 先用 #223 固定切片分离「决策节拍」「每个传球目标的估值/候选数量」「持球动作是否持续生效」。以接球后再传分布、保领先时到出手所耗钟、合法出手和失误率验收，不以终场比分当成单项因果证据。
2. **战术运动层：** 用 #5 和确实处于 `five_out_delay` 的同种子片段分别量化目标变更、区域覆盖、真实空切及「指派 → 就位 → 接触 → 使用」。防守独立检查无球距离、协防触发与回收；需区分战术目标与显示上的身体遮挡。
3. **物理、规则及产品各自验收：** 打铁后一条时间线分离出射、反弹速度、第一可接点、卡位和出界；在线路层验证抢断、盖帽、干扰的机会数而非盲调最终总数。换篮独立覆盖各规则和回放方向，UI 独立验收发球标签、终场及可读性。最后把单回合复现、同种子 A/B 与多种子校准串起来，再评估是否值得替换为学习策略。

复现入口：`target/release/hoops-cli run --rule nba --home bay_motion_split --away boston_five_out --seed 42 --out-dir /tmp/hoops-root-seed42`，然后 `node scripts/filmroom_dump.mjs /tmp/hoops-root-seed42 /tmp/hoops-root-seed42/full.json`。12 局证据用同 `--rule/--home/--away/--seed` 的 `audit --games 12` 取得。原视频与旧统计在 `data/recordings/fullgame/`，不作为正式统计口径。
