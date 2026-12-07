# 未解决代码问题与技术负债账本

> 仅记录**当前仍未解决（Open）**的代码缺陷、架构占位符与真实性校准偏差。问题修复后请直接移除对应条目；已修复项的历史记录保留在 Git 提交历史中。

## 总览

| ID | 领域 | 摘要 | 状态 |
| --- | --- | --- | --- |
| `ISS-003` | 物理/防守 | 抢断路径已接通，但线路触球和剥球机会偏少，散球回收不总是记抢断 | Open |
| `ISS-004` | 物理/投篮 | 离手后首拍飞行已纳入手-球扫掠（已修复）；底角三分弹道同质化、进攻干扰球路径不完整仍开放 | 部分修复 |
| `ISS-005` | 战术/配置 | `pnr_read_branch` 语义窄化、`SwitchIso` 依赖清边启发、战术图谱 V2 尚未广泛启用 | Open |
| `ISS-006` | 防守/阵容 | `zone_2_3` 高低位轮转缺失；`mile_high_hub.toml` 末节阵容与攻防换人配对冲突 | Open |
| `ISS-007` | 规则/事件 | `VIO_JUMP_BALL` 与 `clear_path_qualifies` 缺少活球实时自然触发 | Open |
| `ISS-008` | 校准/决策 | NBA 50 场 `3PA` 与 `AST%` 偏高；持球缺试探/后撤等中间动作 | Open |
| `ISS-009` | 服务端/存储 | `QuotaTracker.config_cache_pool` 零写入且单文件 `wal_log.bin` 无压实归档 | Open |
| `ISS-010` | 工具链/命令行 | 校验基准与高级自动调参需求分离，缺独立的成对回归调参工作流边界 | Open |
| `ISS-018` | 物理/篮板 | 反弹物理（未见机制错误）与攻防篮板职责已分别固定过程证据；飞行后错位对位的动态接手/预计落点职责仍开放（E2） | 部分验证 |
| `ISS-021` | 物理/CCD | 局部未收敛不再冻结无关球员；四场固定种子导航与冻结切片 Golden 已重录并通过 | 已修复 |
| `ISS-031` | 决策/末节 | WP 开窗已统一；传球现按 receiver shot/hold、可见通道与接球风险/时间/回传代价估值，duplicate pass mass 归一 | 部分修复 |
| `ISS-032` | 战术/运动 | 无球每拍重选局部目标，五外区域覆盖和掩护衔接不稳定 | Open |
| `ISS-033` | 规则/坐标 | 内核下半场与加时攻向已由规则单一来源决定；查看器特效仍假设固定攻向，公开投影待 `p2-direction-projection` | 部分修复 |
| `ISS-034` | 回放/显示 | 发球权与原球权未区分；密集号码、动作回退与终场状态不易读 | Open |
| `ISS-035` | 服务端/归档 | 网页对局无 Profile 选择与对应重演绑定 | Open |
| `ISS-036` | 教练/管理 | 轮换时段按整组配置，AI 暂停决策入口和条件较窄 | Open |
| `ISS-037` | 控制/决策 | 六类取控入口提交顺序不一致 | Open |
| `ISS-038` | 持球/资格 | 持球合法掩码已只含规则资格与执行可行性；偏好改由策略评分表达 | 已修复 |
| `ISS-039` | 持球/观察 | 持球策略已收到节次、比分、双表、攻向、本人脚步、可见接应与已提交动作；隐藏对手信息不影响输入 | 已修复 |
| `ISS-040` | 持球/执行 | `Hold` 与 `FollowPlay` 均有明确接受和持续语义；后者绑定当前有效战术任务 | 已修复 |
| `ISS-041` | 持球/节拍 | 常态与 WP 共用同一持球开窗；紧急机会即时重评，三种拒绝原因可区分 | 已修复 |
| `ISS-042` | 性能/步进 | 零分配步进探针在默认对局为新出现的 188 次/500 拍（各 1 字节）；逐拍输出未变，来源待定位 | Open |

---

## 比赛链索引

按[比赛逻辑架构审计](BASKETBALL_LOGIC_ARCHITECTURE_AUDIT.md)分类；分类描述影响，不授权扩大本轮范围。只做表中所列的已确认行为，其余仍 Open。历史 DEC 主单和识别证据见 [DEC 比赛链索引](DECISION_DEFERRED_ISSUES.md#比赛链索引)。

| 比赛链 | 本轮认领的行为与证据 | 保留账本／延期 |
| --- | --- | --- |
| P0 控球、重启、攻向与稳定性 | `ISS-037` 六入口各自核对首次观察；`ISS-033` 固定半场和加时篮筐规则判例；`ISS-021` 单独复现 CCD 冻结 | `ISS-007` 长尾自然触发缺口另需规则与可达证据，不借交接改动一并修复 |
| P1 末节 | `ISS-038` 资格反例、`ISS-039` 观察隔离、`ISS-040` 持球/续战术各自的接受和失效、`ISS-041` 统一开窗；`ISS-031` WP 开窗与传球估值各做反事实 | `ISS-008` 校准异常是证据；新增持球动作待基本比赛链成立后另议；`ISS-042` 步进分配待定位，不当作已通过 |
| P1 阵地与掩护 | `ISS-032` 目标/区域/掩护各自取证；`ISS-006` 只验联防交接部分 | `ISS-005` V2 大范围采用和战术扩展不纳入，不用技术迁移代替挡拆过程判例 |
| P1 出手、争抢与转换 | `ISS-004` 离手后首拍扫掠已修；`ISS-018` 已拆开反弹物理（固定判例未发现机制错）与篮板职责（`CrashAssignments` / `ReboundTarget` / 对位卡位有局部证据）；`ISS-003` 仍以触碰/接管事实核对散球归责 | 弱侧卡位与冲板的全路径交接、转换跑道、底角弹道、进攻干扰球及归责统计仍开放 |
| P2 教练与权威投影 | `ISS-036` 暂停机会和轮换各有对照；`ISS-006` 丹佛收官冲突独立判例；`ISS-034` 区分资格/控制与终局，`ISS-033` 同步公开攻向 | `ISS-034` 剩余视觉可读性与氛围另议；`ISS-035` Web Profile 待绑定、授权和重演合同明确 |
| 支撑工具／不阻塞比赛链 | 本轮只补当前过程判例必需的证据 | `ISS-009` 配额与存储、`ISS-010` 寻参流程，不作为本轮前置 |

## 详细条目

### `ISS-003`：抢断事件极稀少与散球归责边界

- **位置**：[`crates/hoops-core/src/engine/offense.rs`](../crates/hoops-core/src/engine/offense.rs)（`award_live_steal`）、[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（`step_live_ball`）。
- **现状**：已有近防下的 Gathered / `Drive` 剥球、线路直接拦截和 `Deflection → Loose → Scramble`。直接拦截按真实接管提交抢断/失误和新控球；拨触只登记触球、清球权并进入 scramble，不提前判失误/抢断；落空/接球判失记录传球方 last touch，目标球员/同方队友救回不新建 possession，只有异方实际控制才提交传球失误与新 possession；出界归最后触球方/人。抢断尝试仍是纯物理概率/规则通道，不存在独立 wire 事件；仅 clean live control 会在 `TurnoverCommitted` 中写 live-steal，失手 attempt 不可从该事件估算。定位依据见[整场审计 §D](FULL_GAME_ROOT_CAUSE_AUDIT.md#d-球物理判罚与统计)。
- **定向证据**：`start_play_probe::{direct_pass_interception,deflected_pass_is_not_new_control,shot_interception}` 记录触碰事件先于控球提交、拨触不切换 possession、投篮拦截只在实际控制后通知；`fix_plan_sg1` 覆盖接球目标救回、同方非目标救回、异方回收与新增不可达终点/失控出界归责判例；`loose_pass_recovery_is_not_a_rebound_and_only_defensive_control_is_a_turnover` 明确接管事件不记篮板。暂未发现归责机制错误，无统计端改动。
- **剩余开放**：当前没有 `StealAttempt` 事件，因此“尝试数/合法触球数”无法由正式 V1 日志独立重建；新增日志/档案字段会触及冻结 ABI，本轮不加。测试以触碰→控制→裁决/统计链证明区别，不以增加抢断数取代机制校验。定位依据见[整场审计 §D](FULL_GAME_ROOT_CAUSE_AUDIT.md#d-球物理判罚与统计)。

### `ISS-004`：投篮封盖判定、底角弹道与进攻干扰球路径问题

- **位置**：[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)（`step_shot_in_flight`）、[`crates/hoops-core/src/engine/shot_forms.rs`](../crates/hoops-core/src/engine/shot_forms.rs)、[`crates/hoops-core/src/physics/shot.rs`](../crates/hoops-core/src/physics/shot.rs)。
- **现状**：
  1. 已修复：手轨采集原先被关在 `elapsed_ticks >= 2` 里，导致离手后**第一拍飞行完全没有手-球扫掠**（出手拍已触发防守起跳，但该拍接触永远无法判定）。现在手轨采集只受 `deferred_foul_call.is_none()` 约束，覆盖离手后的每一拍飞行；起跳触发节拍门限未改。定向判例见 `crates/hoops-core/tests/shot_release_contact.rs`（首拍合法封盖、框上下降球判干扰球、地面手不接触、起跳门限）。仍未改：离手阶段的独立概率粗判、哨响后死球飞行不评估触球、仅腾空防守人的手可触球。
  2. 扣篮与短板打板上篮弹道已通过 `shot_forms.rs` / `launch_field_goal` 拆出，但底角三分打铁弹筐分布与常规框碰撞模板仍同质化。
  3. 防守干扰球/goaltending 存在部分路径，进攻方干扰球（offensive basket interference）实时触发机制不完整。
- **修复方向**：底角三分弹道与进攻干扰球路径仍按原方向推进；离手阶段的概率粗判是否需要几何化另行立项，不为增加封盖次数调概率。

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
- **处置顺序**：先在已有动作下区分 `quick_look` 估值、真实出手机会、助攻归因和防守交接，用固定比赛事实与单因素判例验证，不凭录影或统计总量确认因果。禁止靠盲调常量硬凑 [TESTING.md](TESTING.md) 的标定区间。新增试探步、后撤步等持球动作是基本比赛链成立后的扩展，不是本轮修复或验收前置。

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
- **现状**：打铁反弹物理见上段固定判例；`step_shot_or_rebound_kinematics` 现有 `CrashAssignments` 限制配置最多 3 名冲板人，其他进攻人占外围安全位；防守人依据 matchup 在对手与篮筐之间卡位。定向判例证实不同 `orb_crash_count` 改变指定争抢责任，策略目标只影响球员移动、不影响球路；散球争抢已修复为冲板手按既有物理弹道预测球的首次落地点，非冲板者保持外围平衡位。合法边界拒绝越界 crash mask。待验：飞行中原对位变化（传球/错位）后的防守卡位接手；真实退防交接与完整多阶段控制仍未覆盖。外围误起跳 E1 已独立修复。
- **物理侧已隔离（`p1-carom-physics`，定向判例在 `physics::shot::tests`）**：
  1. 碰框：所有 `RimOut` 都瞄向**射手一侧篮圈边缘**（单一确定性接触族），碰框按环面法向反射（法向恢复系数 0.64、切向不衰减）；固定判例证实无能量增益、不穿入筐管、不穿透背板。
  2. 落点：飞行在离筐约 1.20–1.21 m 处结算为 `Missed`，此时球仍高于筐（z 3.38–4.12 m），之后按解析弹道进入散球阶段。
  3. 可接点：球降到 2.6 m 以下时离筐 1.90–4.20 m——中距离 1.90 m、底线中距离 2.53 m、弧顶三分 3.06 m、侧翼三分 3.93 m、底角三分 4.20 m；长出手对应长反弹，属自然长板。
  4. 无控出界：底角三分的反弹会横穿到球场另一侧（越边线样本的物理来源）；是否出界由争抢阶段的“完全越线”规则判定，不由物理单独决定。
- **未改物理的原因**：未发现机制性错误；改变接触点分布需要新的分布模型并重新验证命中率影响（与 `ISS-004` 第 2 条同源），不在本项内调参。
- **定向证据（`crates/hoops-core/tests/rebound_allocation.rs`）**：投篮飞行快照分别观察五名进攻人的 `ReboundTarget.assigned_to_crash`；`orb_crash_count=0/3` 与五人同事实观察相符，防守人从外线距离收至卡位点；散球同一球坐标快照对照 crash assignment 下的外线安全/冲板路径，球轨迹保持一致；对同一反弹起点，冲板手目标按解析首次落地位置，而非球当前空中位置；唯一在争抢 pocket 的实际接管人被 `ReboundSecured` 正确归属，owner 与事件中的球队/slot 一致；过界 crash 请求被 engine 拒绝并回退到配置的一人分配。以上不是全路径责任交接验收。
- **修复方向**：物理侧未发现机制错误，不改反弹参数。继续补飞行中 matcher 变化后的卡位责任接手、散球预计落点与争抢人数/退防职责的真实规则过程。通过固定摆位、两联赛多种子拥堵、活球收板、无控制出界和 50 场真实性校准共同验收。样本见[整场审计 §D](FULL_GAME_ROOT_CAUSE_AUDIT.md#d-球物理判罚与统计)。

### `ISS-021`：CCD 停位冻结无关球员

- **位置**：[`run_swept_ccd_step`](../crates/hoops-core/src/physics/mod.rs) 的 Step 33 剩余时间处理。
- **原状**：子步耗尽仍未收敛时整拍剩余时间对**所有**球员一并丢弃。实测四场固定种子共 1891 次丢弃，每次都有未接触且在移动的球员被冻结（常见为 2 人接触、8 人陪停），且多数丢弃发生在整拍尚未推进时。
- **修复**：只锁定仍在接触的连通分量，其余球员按自身速度积分完剩余时间并做一次联合去穿透与贴墙限速；接触体不穿透、预算常量与零分配不变。
- **验收**：[定向判例](START_PLAY_HANDOFF_CASES.md#ccd-未收敛不再冻结无关球员)修复前无关球员只移动 0.0016 m（应 0.3 m）；`court_navigation` NBA/77 最长活球越界 28→16 拍（阈值 20 未改），四场全部通过；默认 NBA/42、FIBA/7 整场 Native/WASM 一致。`m2_tactics_wp` 的 shooter gravity 断言改为比较角侧射手与最近防守人的距离：修复前突破持球人反而让角侧更拥挤（3.45 m 对 4.92 m），修复后方向正确（3.45 m 对 2.93 m）。冻结切片 Golden 因物理变化重录，见 [SLICE_GOLDEN](SLICE_GOLDEN.md)。

### `ISS-031` 至 `ISS-036`：整场回放新增定位

- **`ISS-031`**：原末节 WP 给每个安全传球目标 `0.98 × WP(Hold)`，遗漏实际接应、风险/推进价值，且多个近同值 `Pass` 候选分别参与 softmax，叠加传球概率质量。[#223 修复前逐拍证据](CLUTCH_PROCESS_CASE.md)；[既有统计/干预](FULL_GAME_ROOT_CAUSE_AUDIT.md#b-传球与末节)。**开窗部分已修复**：持球窗口在常态与 WP 下共用一个门，紧急机会仍即时重评。**估值改造**：WP 传球现消费场上 receiver 位置、最近防守距离、可见传球线距离、传球人准确度、接球人 HandsCatch/出手能力与双表；将通道拦截、拨球/接球失误、接球后持球风险、接投/持球 WP、飞行耗时、回传机会代价及后场推进纳入单目标 WP。可行传球 target 仍保留且按实际价值排行；WP softmax 先将所有合规传球的集合总权重归一到最优单一 Pass，不让接球人个数机械增加「传球」总权重。见 `evaluate_wp_pass`、`endgame_wp_pass_value` 与 `select_scored_on_ball`。不使用裁判 RNG、对手私有计划或策略侧可见性以外的信息，不锁动作次数/命中/比分。**验证**：`tactics::wp_pass_tests` 与 `engine::wp_pass_probe` 固定夹具逐项只改一个因素（领先/落后与双表、飞行耗时、通道内可见防守人、接球人出手质量、16 拍内回传代价、接球前进攻计时耗尽），均按预期方向变化；`decision::tests::wp_pass_candidates_share_probability_mass_without_losing_receiver_ranking` 固定「多目标不放大传球总质量且保留排序」；`cargo test -p hoops-core --test m2_tactics_wp live_pass_risk_responds_to_the_observed_defender` 在同一出球点上比较「通道有人/无人」的己方侧车风险与估值。整场旁观：`hoops-cli run --rule nba --seed 42 --max-ticks 60000` 自然完赛 114–124，末节最后 2:00 为 17 传 12 投（修复前 #223 窗口为 32 传 0 投），不是受控复现。**仍开放**：#223 录像在修复后不再按原种子复现（`GAIN` 拍已无预期换权），修复后的窗口对照需新的授权录像；离线逐请求再现与散球争抢价值仍未验收，不能以当前单测宣称整段录像已解释。
- **`ISS-032`**：无球逐人每拍重选局部目标，间距约束不等于区域覆盖；站定、接触、使用掩护是三种不同状态。测量区域真空、目标变更和掩护转化后分别归因。[证据](FULL_GAME_ROOT_CAUSE_AUDIT.md#a-站位跑动攻防节奏)
- **`ISS-033`**：内核已按 NBA Rule 4 §I-b 与 FIBA Art. 9.5/9.6 在下半场换篮、加时延续下半场，引擎运动、判罚、场区、发球落位、掩护意图与严格策略观察、审计 linter 均消费同一权威函数，不再按队索引推导；场地坐标与冻结线布局未镜像。[验收](START_PLAY_HANDOFF_CASES.md#半场换篮与加时攻向)。查看器得分特效仍假设主队始终攻右，属 `p2-direction-projection`，不在内核改动内。`p2_long_tail_rules` 另有三例基线既有溢出失败（`roster - 17` 在 15、16 上无符号下溢），在本项修改前的源码上同样失败，与攻向无关，见 `DEC-017` 记录的 Rust 门禁状态。
- **`ISS-034`**：公开帧只投影已建立的进攻方，查看器将其写成死球时的「球权」；球员标记和短标签会互相遮挡，Canvas 未呈现终场结果。归档时教练控件已禁用，不是权限漏洞。[证据](FULL_GAME_ROOT_CAUSE_AUDIT.md#f-回放与部署)
- **`ISS-035`**：显式策略绑定只接入原生 CLI/切片，不经过 Web 建局、live/batch 构造及服务器归档恢复。[证据](FULL_GAME_ROOT_CAUSE_AUDIT.md#f-回放与部署)
- **`ISS-036`**：两个样本队按固定整五人窗口、在同一死球时刻匹配多名球员，未主动错峰；AI 暂停只在失分后发球入口评估。暂停 `reason_tag` 是计费槽类型，不是主动/强制发起来源。[证据](FULL_GAME_ROOT_CAUSE_AUDIT.md#e-教练与轮换)

### `ISS-037`：控制交接时的策略观察时点

持球抢断、防守篮板、传球直接拦截、合法投篮空中拦截及跳球取控已在提交相关双表、控球人和场区后调用 `StartPlay`；发球易手／续发的定向判例确认既有接球提交顺序正确，未改运行时。供对手接管的漏传散球仍走旧调用时点，由后续散球归责判例核对，不因六类判例通过而标记完成。[六类交接过程判例](START_PLAY_HANDOFF_CASES.md)分开记录策略实收、诊断上下文与完成拍。修复时各验真实控制、场区与两表，区分已正确路径和反例；`DEC-048/072` 的切换通知分别认领。

### `ISS-038`：持球掩码混入策略偏好（已修复）

- **位置**：[`legal_actions_for_holder`](../crates/hoops-core/src/tactics/mod.rs) 与[持球决策](../crates/hoops-core/src/engine/offense.rs)。
- **原状**：掩码函数接收 WP 模式、比分差和进攻表余量，并据此删除 `FollowPlay`（短表或 WP 领先且表已关闭）和 `Hold`（WP 模式短表）。
- **修复**：掩码签名收窄为脚步、队友与是否有战术三项，只保留规则资格与执行可行性；`follow_play_late_penalty` 把短表偏好改为两条策略路径上的评分项，比分已通过 `evaluate_wp_hold` 的 `delta_s` 影响评分。引擎侧掩码之后的第二层过滤同样拆分：`pump_fake_is_legal` 只留后场几何、活球 0.3 秒规则、在途互斥和物理时间，`pump_fake_gain` 把「假投能否卖出」改为评分，不再以射程、贴身距离和防守人是否离地删除动作，也不再读防守人的精确内部高度。`EngineTunables` 线布局未改。
- **验收**：[定向判例](START_PLAY_HANDOFF_CASES.md#持球掩码只含规则资格)证明改变 WP 模式、比分与进攻表余量不改变合法集合，而脚步、在途互斥、无战术可续三类内核约束仍然移除动作；短表评分单调且阈值处起步；假投四项内核约束仍判不合法，不可卖出的假投保持合法且评分为负、可卖出的不罚分，射程方向单调。默认 NBA/42、FIBA/7 整场滚动哈希与修改前相同，Native/WASM 一致。
- **遗留**：无；`FollowPlay` 的有效对象、接受后延续、失效与恢复由 [ISS-040](#iss-040-holdfollowplay-执行为空已修复) 独立验收。

### `ISS-039`：持球观察无法解释末节取舍（已修复）

- **原状**：`OnBallAction` 的观察是与其余十个球员决策点共用的 `PlayerDecision`，只有节次以外的时钟、位置和朝向；比分、攻向、本人脚步/持球状态、可见接应和已提交动作都不在输入里。
- **修复**：新增专用 [`OnBallObservation`](../crates/hoops-core/src/decision.rs)，含 `HolderState` 与 `VisibleOutlet`；攻向取自 `rules::attack_direction`，比分与双表取自已提交状态，接应只含本队槽位、位置、间距与最近防守人距离，已提交动作取 `action_state`/`action_timer_ds`/`has_active_play`/`play_phase_idx`。其余决策点仍用 `PlayerDecision`，未改。
- **验收**：[定向判例](START_PLAY_HANDOFF_CASES.md#持球策略收到可解释的场况)锁定各字段与权威状态一致；扰动对手隐藏球探数据与私人计划后观察逐字段不变。默认 NBA/42、FIBA/7 整场滚动哈希与本项修改前相同，Native/WASM 一致。

### `ISS-041`：WP 绕过持球开窗（已修复）

- **原状**：WP 模式跳过 `OnBallCadence` 窗口，接球后每一拍都重新请求动作，导致接球后 0.1 秒再次传球；常规节拍的重评窗口在末节完全不存在。
- **现在**：常态与 WP 共用同一窗口契约（`CadenceObservation` 增加 `endgame_wp`，legacy 在 WP 下每拍可读、常态保持原节拍）。窗口策略说「不开」时动作策略不被请求；三个客观紧急情形（篮下机会、进攻计时不足、比分/球权紧迫）仍即时重评。`window_closed`、`no_feasible_candidate` 与策略拒绝分别记录，不合并为同一原因。
- **边界**：统一开窗不等于硬禁快传：开放窗口允许反复征询，`an_open_window_allows_repeated_quick_passes` 仍产生两次快传。证据见 `on_ball_policies` 与 `engine::hold_probe` 的固定场景。

### `ISS-042`：引擎步进的每拍分配回归（Open）

- **现象**：`cargo test -p hoops-core --test physics_budget representative_engine_steps_allocation_probe`（seed 11589351，500 拍）在基线 `ecb26f1` 为 0 次分配，当前为 188 次。每次都是 1 字节分配，集中在 live ball 的持球/运球拍：每拍 5 次（进攻方五名球员量级），传球飞行拍 11–12 次，散球/发球准备 8 次。由于本会话已改变整场轨迹（传球估值、Hold/FollowPlay 与切片重录），这不必然是新增分配点，也可能是同一比赛里新走到的既有 `Vec` 小推入；未定位前不把它归为某一次改动。
- **已定位范围**：逐步计数窗口显示分配发生在 `execute_stages_3_to_6a`（`step_live_ball`）内；`step_player_vertical_kinematics`、`cfg(test)` 的 clutch/start-play 探针和严格无球路径均未产生分配，尚未定位到具体调用点。
- **影响**：逐拍输出未变（冻结 Golden、两联赛重演与 `m3_m4` Native/WASM 等价均通过），但 `engine.step` 的零分配契约与实时帧预算证明当前不成立；该测试保持红色，不能用「输出没变」当作通过。
- **下一步**：以 `step_live_ball` 内的球员循环为二分对象（逐人计划、`offense_setup` 的持球分支、`pending_audit` 推入）定位后消除，或把该契约改为显式的「每拍 ≤N 次」并给出真实预算证据；在此之前不宣称零分配。

### `ISS-040`：`Hold`、`FollowPlay` 执行为空（已修复）

- **Hold 原状与修复**：`Hold` 原先被接受后没有生命周期；持球窗口下一拍重新开放。现由引擎私有的 `HoldCommitment` 保存 possession、持球槽、球员 roster 与接受 tick。只有相同球员仍持有活球、处于活 dribble 且意图未过期时才继续关闭普通重评窗口；它不冻结运动、不屏蔽既有抢断。窗口到期、接应确实开放、双人夹击、球权/持球人变化、合球或急迫局面会重新打开决策。选择其他执行动作会清除承诺。
- **恢复/兼容**：Native HSC3 编码升级为 V4，显式写入 Hold 语义世代及两侧可选承诺，并验证持球人/possession 连续性。V3 按原布局读取、承诺为空并固定旧一拍语义；其后再编码为 V4 仍保留旧语义标记，不会悄悄把历史片段升级。只有新开引擎采用持续 Hold。V1/V2/WASM 与 `GameState` 布局不变。
- **验证**：`engine::hold_probe` 固定场景覆盖不逐拍重询且球员继续移动、期限重评、出手截止/篮下机会、真实夹击、开放接应、合球、易手不继承及 V4 接受时点恢复/V3 无承诺恢复；`on_ball_policies` 与 `slice_checkpoint` 定向回归通过。防守篮板交接探针原观察窗 180 拍在默认策略改变后未触发；同时其首个匹配条件未区分篮板方，导致不能稳定等待预期的客队防守篮板。现改为只匹配客队防守篮板并允许搜索到 1800 拍；同种子复现并通过，只调整过程夹具，不改比赛逻辑。V3 恢复旧语义的事实由冻结 NBA/42 `.hslice` 重演和 V3→V4 lineage 单测补证。日志位于 `target/verify/onball-hold/`。
- **FollowPlay 原状与修复**：`FollowPlay` 原先也只是接受后空操作，且候选的可执行性只看是否有 play ID，无法说明持球人正负责哪段工作。现在仅当当前持球角色在现有 V1/V2 战术里有可由持球人继续的 `DribbleHold`、`RollToRim`、`Dho`（V2 另含 `FakeDhoKeep` 的 handler keep）时提供候选；静态的 `SetScreen`、无效阶段、转换窗口、正在执行的投篮/突破等持球打断，或不存在有效战术均不算继续对象。接受后 carry 保存精确 play、phase、handler 与任务角色/动作；同一任务仍有效且非紧急时继续执行并抑制重复抽选，阶段/动作/持球/阵地/转换发生变化或出现紧急局面则撤销并重评。审计只在接受拍和后续仍有效的完成拍标记实际延续对象；不改变 `GameState`、ABI、时钟或 WP 传球估值。checkpoint 保存 carry，使接受后的切片恢复保留原语义。延续语义不强制阶段间持续继承任务，阶段/任务变化即失效并重新评估。
- **验证**：`engine::hold_probe` 固定场景覆盖不逐拍重询且球员继续移动、期限重评、出手截止/篮下机会、真实夹击、开放接应、合球、易手不继承及 V4 接受时点恢复/V3 无承诺恢复；`engine::follow_play_probe` 固定场景区分有效当前 handler 任务、静态非持球工作、无战术/已结束阶段、转换期/进行中的持球动作、接受的精确目标、同任务延续、任务结束后重开策略决策、阶段/动作失效、accepted carry checkpoint 恢复。命令 `cargo test -p hoops-core --lib engine::follow_play_probe`、`cargo test -p hoops-core --test m2_tactics_wp playbook_graph_branches_on_public_screen_observations`、`cargo test -p hoops-core --test slice_checkpoint` 均通过。V3 Hold 恢复旧语义由冻结 NBA/42 `.hslice` 重演和 V3→V4 lineage 单测补证。既有 Hold 夹具的防守篮板搜索窗扩至 1800 拍仅为同种子过程夹具修正，不改比赛逻辑。日志位于 `target/verify/onball-hold/`。
- **边界**：`ISS-031` 的 WP 传球目标估值与回传代价不因本项改变。
