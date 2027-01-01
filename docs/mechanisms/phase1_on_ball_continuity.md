# Phase 1 机制设计：持球决策与行为连续性（On-Ball Decision Continuity & Play Lifecycle）

## 1. 篮球问题定义

在 `dev_bos_den_s42`（`boston_five_out` vs `mile_high_hub`, seed=42）与 `reg_bos_gsw_s101`（`boston_five_out` vs `bay_motion_split`, seed=101）的前 4000 tick 基线五段诊断中，暴露出四类持球连续性病灶：

- **战术终态停滞与超长持球**：战术图到达无出边终态节点（或旧式战术尾阶段循环）后，战术约束永不退出，导致两场景非第四节 `>= 4.0s` 持球达 12 / 17 次（最长 15.4s / 15.6s），单阶段滞留 `>= 4.0s` 达 29 / 30 次。
- **固定节拍压制空位接球出手**：旧默认门控硬编码 `feet_set_ticks == 7`（0.7s）与 `12`（1.2s）固定周期，忽略球员个体认知属性与传球飞行中的提前阅读；导致空位接球（`def1 >= 1.8m`, `rim <= 8.5m`）被 `window_closed` 冻结达 187 / 190 tick（其中接球瞬间 152 / 136 tick）。
- **意图抖动与机械倒球**：`HoldCommitment` 与 `FollowPlay` 缺乏条件稳定边界，在无实质局面变化时频繁切换（两场景分别出现 132 / 120 次 `Hold/FollowPlay` 抖动）。

Phase 1 仅以机制层修复上述因果链路，不调整全局投篮/得分参数。

## 2. 因果关系

1. **战术生命周期闭环（L4 → L3）**：`PlayStatus` 由客观球场事实驱动（成型 → 执行 → 创造优势 → 完成/破坏/过期）。一旦进入终态（`Completed | Broken | Expired`），立即释放过时的战术图/旧式战术站位、`FollowPlay` 与掩护覆盖约束，并中断非压时间 `Hold`，使进攻方自然回归自主阅读反应（Read-and-React）。
2. **传球飞行预读（L2 → L3）**：球处于 `BallState::PassFlight` 时，目标接球人仅基于当前可见球场状态持续感知最近防守人距离与逼近速度（不偷看未来接球脱手结果）；若落地时具备清晰空位窗口且未在接球瞬间脱手，则立即打开首次决策窗口并保留接球即投准备度，消除接球僵直。
3. **个体反应节拍与条件中断（L3）**：持球常规重评估周期由 `PlayerDecisionClock` 按球员 `PassVision`、`ShotSelectionIq`、`BallHandle` 及体能/对抗恢复/关键时刻计算，并在接球首次锁存、到点刷新，避免逐拍抖动跳过首次窗口；无实质局面变化时维持当前承诺，仅在客观篮球事件（战术终态、新打开的空位窗口、包夹、进攻时间 `<= 4.5s`、掩护就位/接触）触发时立即中断重读；合法长持球（第四节领先压时间、等待 `Forming | Executing` 中正在成型的持球掩护）被保留。

## 3. 输入与信息边界

- **严格遵守公开球场观测边界**：所有判定仅读取双方场上公开位置/速度/朝向、球状态（`BallState::PassFlight` 与 `PassFlightContext` 可见轨迹）、比赛与进攻时钟、本队战术图/阶段计时器、以及持球人自身公开能力值与 `PlayerDecisionClock`。
- **禁止越界**：不读取对方私有防守计划（`defense_plans`）或未来随机结果（如传球飞行中的 `will_bobble`）；五段诊断探针严格只读，不消耗 RNG、不修改 `GameState` 或 `EngineIntentState`。

## 4. 数学与算法模型

### 4.1 通用战术生命周期 `PlayStatus`

状态集：`{ Forming, Executing, AdvantageCreated, Completed, Broken, Expired }`，存放于 `EngineIntentState`（`Copy`、零堆分配、随 `INT2` 与 `HSC3 v6` 持久化）。

- **初始化/重置**：新回合、节末结束或新叫战术置 `Forming`。
- **`Broken`**：死球失误、活球变为 `BallState::Loose` 破坏控球、进攻方救回被拨/脱手的散球传球（`FromLoosePass`）、或当前战术 ID 缺失对应战术定义（`update_play_status` 在战术本与前场守卫之外运行）。
- **`AdvantageCreated`**：前场半场进攻中出现掩护接触（`play_screen_contact_ds >= 1` 或 `screen_used_this_tick`）、错位单打窗口（`switch_iso.ticks_left > 0`）、持球深度突入油漆区（`dist_rim <= 3.2m`）或防守收缩包夹（`second_def_d <= 1.85m`）。
- **`Forming` → `Executing`**：过半场且转换窗口结束，初始阶段超过 0.6s 且无正在成型的持球掩护时进入 `Executing`。
- **`Completed` / `Expired`**：终态节点或尾阶段触发客观完成条件（或已处于 `AdvantageCreated` 时计时结束）→ `Completed`；超期（`elapsed >= max_duration_ds`）且未创造优势且无有效后继/回退节点 → `Expired`。
- **终态约束释放**：`play_status.is_terminal()` 为真时，`active_play_graph_node`、`active_play_phase`、`executable_follow_play_target` 及旧式掩护覆盖观察均返回 `None`，自动释放战术站位与 `FollowPlay`，并向持球承诺发出终态中断信号。

### 4.2 个体反应节拍与飞行预读（Pre-Catch Scan）

- **个体节拍**：采用 `PlayerDecisionClock::compute_cadence(OnBall, jitter=0.5)` 产出的 `cadence_ticks`（高球商 2–5 tick，低球商 6–11 tick），于接球（`feet_set_ticks == 1`）锁存并在 `sim_tick >= next_eval_tick` 边界刷新，保证首次常规窗口 `first_eval = cadence_ticks` 单调可达；后续常规周期 `reeval_period = (2 * cadence_ticks).clamp(6, 16)`。
- **飞行预读**：在 `BallState::PassFlight` 每 tick 计算目标接球人最近防守人距离 $d_{\min}$ 与径向逼近速度 $v_{\text{close}} = \frac{(\vec{v}_d - \vec{v}_r)\cdot(\vec{p}_r - \vec{p}_d)}{d_{\min}}$，估计接球瞬间剩余间距 $d_{\text{proj}} = d_{\min} - \max(0, v_{\text{close}})\cdot t_{\text{rem}}$。若在前场且 $d_{\text{rim}} \le 9.2\text{m}$，且满足 $(d_{\min} \ge 2.0\text{m} \land d_{\text{proj}} \ge 1.65\text{m}) \lor d_{\min} \ge 2.6\text{m}$，标记 `PreCatchScan { open_read: true }`。传球被干扰、出界、落空或在接球到达拍发生脱手（`will_bobble`）时清除 `pre_catch_scan`。干净接球后 `pass_age <= 2` 且满足安全距离时立即打开首次决策窗口（`pre_catch_open_read`）。

### 4.3 条件意图连续性与中断

- **Hold 接受基线**：接受 `HoldCommitment` 时同步记录 `hold_accepted_min_def_cm`（当时最近防守距离）与 `hold_accepted_open_outlet`（当时是否已有空位出球点），仅在防守距离显著拉开或出现**新打开**的出球点时才触发 `OpenWindow` 中断，防止在原本就空位的持球承诺上立即抖动。
- **合法长持球保护**：
  - 末节压时间：`quarter >= 4 && score_diff > 0 && game_clock_ds <= 1200 && shot_clock_ds > 65` 时，将持球重评间隔翻倍，且不因战术过期或普通外线空位打断 `Hold`（仍响应包夹、收球、篮下 2.45m 与进攻时间 `<= 4.5s`）。
  - 掩护成型等待：`PlayStatus::Forming | PlayStatus::Executing` 且存在持球掩护人正在接近（`< 7.0m`）时保持耐心，直到掩护就位/接触立即触发 `screen_ready_or_contact` 中断。
- **客观中断原因**：`PlayCompleted`、`PlayBroken`、`PlayExpired`、`OpenWindow`、`DoubleTeamTrap`、`ShotClockUrgency`、`GameClockUrgency`、`ScreenReadyOrContact`、`PreCatchOpenRead`、`HoldIntervalElapsed`、`DribbleGatheredOrPaint`、`HolderChanged`。

## 5. 输出定义

- **引擎意图状态**：`EngineIntentState` 新增 `play_status: [PlayStatus; 2]`、`pre_catch_scan: [Option<PreCatchScan>; 2]`、`hold_accepted_min_def_cm: [u16; 2]`、`hold_accepted_open_outlet: [bool; 2]`，经 `wire_schema_v1::intent_state` 以 `INT2` 尾块与 `HSC3 v6` 切片编解码，同时保持 `INT1` 与 `HSC3 v3/v4/v5` 向后兼容解码。
- **五段诊断扩展**：`DecisionDiagnosticRecord` 新增 `intent.play_status`、`perception.pre_catch_scanned`、`intent.intent_interrupt_reason`，同步在 `hoops-cli diagnose` 文本与 JSON 输出中展示。

## 6. 明确禁止的实现方式

- 禁止在 `PlayStatus::Expired` 时强制执行传球、突破或投篮脚本；终态只释放战术约束并交还自主决策。
- 禁止为修复节奏或出手占比而修改 `default_v1.toml` 中的投篮/得分全局参数，或在 EPV 中堆叠无依据 magic bonus。
- 禁止在热路径引入 `Vec` / `String` 等堆分配（探针关闭时必须保持 `physics_budget` 零堆分配）。
- 禁止引入任何非确定性来源（`HashMap`、系统时间、额外 RNG 消费导致探针开关哈希漂移）。

## 7. 正反场景验证方案（G2 反事实测试）

1. **战术过期 + 空位队友（A/B 对照）**：终态节点超时进入 `PlayStatus::Expired` 对比未过期对照，验证战术约束释放、`FollowPlay` 移除与自主重评估。
2. **战术过期 + 防守人失位（A/B 对照）**：终态超时且防守人失位触发进攻重评估，对比未过期对照。
3. **末节领先压时间（A/B 反例）**：Q4 领先压时间保留长持球，对比 Q4 落后对照立即被 `PlayStatus::Expired` 中断。
4. **持球掩护成型中（A/B 反例）**：第 1 拍防守紧贴（`hold_accepted_open_outlet == false`）、第 2 拍拉空翼侧制造新空位，验证 `Forming | Executing` 掩护接近抑制 `OpenWindow`，无掩护对照立即中断。
5. **飞行预读、脱手边界与个体节拍**：对比空位/贴身/脱手接球（飞行中不泄露 `will_bobble`）；端到端 `SimulationEngine` 验证高/低球商首次常规开窗确定性分化；验证 `PlayStatus::Broken` 在散球传球救回与缺失战术本下可达。
6. **确定性与检查点向后兼容**：完整比赛 + 传球飞行中/持球中检查点往返 + 探针开关零漂移 + 历史 `INT1` 快照与 `HSC3 v5` 切片解码回归。

## 8. 性能预算与降级策略

- **性能预算**：新增状态均为定长 `Copy` 类型（`< 64` 字节），每 tick 仅做 $O(5)$ 场上防守人扫描与常量级状态转移，探针关闭时严格 **0 堆分配**（`physics_budget` 硬门禁）。
- **降级策略**：历史 `INT1` 快照、缺失意图尾块的快照与 `HSC3 v3/v4/v5` 切片解码时安全降级为 `play_status = [PlayStatus::Forming; 2]`、`pre_catch_scan = [None; 2]`、`hold_accepted_min_def_cm = [0; 2]`、`hold_accepted_open_outlet = [false; 2]`，不破坏既有兼容路径。
