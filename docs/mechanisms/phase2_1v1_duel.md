# Phase 2 机制设计：1v1 攻防博弈（突破时间差、防守制动与恢复、投篮窗口、假动作与贴防博弈）

## 1. 篮球问题定义

在冻结基线 `dev_bos_den_s42`（`boston_five_out` vs `mile_high_hub`, seed=42）与 `reg_bos_gsw_s101`（`boston_five_out` vs `bay_motion_split`, seed=101）的前 4000 tick 五段诊断（HEAD `fd90b2b`）中，暴露出四类核心 1v1 攻防博弈病灶：

- **突破评估缺少到达时间差 $\Delta T = T_{\text{def}} - T_{\text{atk}}$**：`EpvEvaluator::epv_drive_with_cached_best_pass` 仅采样起点/终点的静态几何干扰 `def_c_geom_fn`，`offense_scoring.rs` 对三条前场通道 `0..=2` 仅叠加相同的 `0.26 * closeout_blowby`。结果两场景前 4000 tick 中大量突破发生在紧密贴防下（`dev_bos_den_s42`: 24 次突破中 8 次 `def1 < 1.3m`；`reg_bos_gsw_s101`: 19 次突破中 7 次 `def1 < 1.3m`），且无法按防守人站位偏向与速度向量区分强/弱侧突破通道。
- **防守扑防与高速变向缺少真实制动过冲与恢复代价**：`kinematics.rs` 中旧 `closeout_slide` 仅在 `dist_to_ball <= 1.8m && cur_spd > 4.2m/s` 时触发，而 `physics.rs::steer_player_velocity` 制动上限高达 `1.05 * max_accel`（对位防守加速度可达 `11.5 m/s²`），导致扑防急停或大角度反向横移几乎无惯性滑步过冲与重心恢复延迟。
- **投篮窗口判定停留在静止当前距离**：`offense.rs` 仅依据当前静态 `min_def_d` 计算 `c_geom`，未沿出手准备耗时 $t_{\text{release}}$ 预测防守人扑防位移，也未结合防守人身高/臂展与出手点高度判断出手瞬间真实可及干扰，导致顶防强投偏多（`dev_bos_den_s42`: 27 次出手中 7 次 `def1 < 1.3m`，占比 25.9%；`reg_bos_gsw_s101`: 26 次出手中 4 次 `def1 < 1.3m`，占比 15.4%）。
- **假动作与扑防博弈因果链断裂（两场景前 4000 tick 共 0 次 PumpFake）**：`pump_fake_gain` 与 `react_to_shot_motion` 均将作用半径硬截断在 `shot_windup_params[3] = 1.30m`，使 1.4–2.8m 高速扑防中的防守人完全不会吃晃；同时假动作评分偏低，且假动作状态机与结束后重读链条不闭环，导致“扑防逼近 → 假动作晃飞/诱导过冲 → 突破/二次空位投篮”链条失效。

Phase 2 仅通过物理与决策机制层修复上述 1v1 因果链，**零修改 `configs/tunables/default_v1.toml`**。

## 2. 因果关系

1. **一阶运动学突破时间差（L1 状态 → L3 进攻通道评估）**：防守人重心前冲、侧身背向、起跳滞空或处于制动恢复期时，其到达目标通道髋部过人拦截点 $\vec{p}^*$ 的时间 $T_{\text{def}}$ 显著增大，$\Delta T = T_{\text{def}} - T_{\text{atk}} > 0$ 自然涌现；进攻方在强/弱侧与中路通道间选择 $\Delta T$ 最大的真实过人窗口，而在防守人站稳正对（$\Delta T < 0$）时抑制盲目强突。
2. **防守扑防制动、过冲与恢复代价（L1 运动学）**：全员通用转向层仅对高速大角度反折施加温和的地面摩擦制动上限（不污染进攻无球切入/接球人的 `contact_recovery_ticks`）；防守人在高速扑防（closeout）抵近持球人或对球防守高速冲向持球人并遭遇大角度反折时，受地面最大制动摩擦力与重心惯性约束，无法瞬间反向贴死，必须沿原动量方向产生真实过冲滑步并单次进入 `contact_recovery_ticks` 恢复窗口（杜绝逐拍自刷新死循环）。
3. **出手瞬间投篮窗口预测（L1 状态 → L3 投篮与假动作决策）**：共享 `ctx.c_geom` 保持当前静态几何干扰语义（供传球/突破/门控使用）；仅在 `Shoot` 评估路径中，持球人基于公开可见的防守位置、扑防径向速度、朝向与身高/臂展，沿自身出手耗时 $t_{\text{release}}$ 外推出手瞬间的防守间距 $d_{\text{rel}}$ 与干扰度 $c_{\text{rel}}$（保留扑飞过冲带来的空位窗口，不与静态值做 `.max()` 吞并，也不重复叠加额外惩罚项）。同样初始距离下，高速扑近的防守人显著压缩投篮窗口（降低顶投意愿、抬升假动作/顺步突破价值），而原地不动或背向防守人则保留清晰投篮窗口。
4. **假动作诱导与即时重读闭环（L3 进攻 ↔ L3 防守 ↔ L1 物理）**：面对激进扑防或紧逼封锁投篮窗口的贴防，具备投篮威胁的持球人执行 `PumpFake`（常规 EPV 与末节 WP 模式统一由 `evaluate_pump_fake_duel` 驱动）；防守人在高速扑防扩展可达距离内响应投篮假动作（近距通过契约一致的 `strict_shot_motion` / `choose_contest` 决定是否起跳 `ContestJump`，中距高速扑防直接单次急刹滑步并进入恢复延迟）；假动作计时归零后持球人立即获得重读窗口，并在执行任意非 `PumpFake` 后续动作或被抢断时完整复位 `PlayerActionState::PumpFake`。

## 3. 输入与信息边界

- **严格公开球场观测边界**：所有 1v1 评估函数仅读取公开场上物理状态（双方位置 $\vec{p}$、速度 $\vec{v}$、身体朝向 $\theta$、高度/垂直速度 $(z, v_z)$、可见失衡恢复状态 `contact_recovery_ticks`、动作状态 `action_state`）、篮筐与三分线几何、比赛/进攻时间、以及公开球员体测与能力属性（身高、速度、加速度、敏捷、弹跳、投篮/控球）。
- **严禁越界**：进攻决策不读取对方私有 `TeamDefensePlan` 或未来随机判定结果；L1 运动学与物理制动层严禁引用任何 L3/L4 战术、EPV 或球队特判；诊断探针严格只读，不消耗 RNG、不修改 `GameState` 或 `EngineIntentState`。

## 4. 数学与算法模型

全部纯数学模型集中在零堆分配、确定性（`libm`）模块 `crates/hoops-core/src/tactics/duel_1v1.rs`。

### 4.1 突破到达时间差 $\Delta T = T_{\text{def}} - T_{\text{atk}}$

对前场突破通道 $c \in \{0, 1, 2, 3\}$（`0` 强/右侧篮下、`1` 弱/左侧篮下、`2` 中路急停、`3` 外线撤步），记终点 $\vec{e}_c$、单位通道方向 $\hat{u}_c = \frac{\vec{e}_c - \vec{p}_a}{\|\vec{e}_c - \vec{p}_a\|}$。将防守人相对位移 $\vec{\delta} = \vec{p}_d - \vec{p}_a$ 投影到通道轴 $s_\parallel = \vec{\delta}\cdot\hat{u}_c$，定义**髋部过人拦截点**：

$$\vec{p}^* = \vec{p}_a + L_{\text{hip}}\,\hat{u}_c, \qquad L_{\text{hip}} = \operatorname{clamp}\bigl(s_\parallel + 0.55,\; 1.10,\; \min(3.20,\; \|\vec{e}_c - \vec{p}_a\|)\bigr)$$

对任意地面球员 $(\vec{p}, \vec{v}, \theta, v_{\max}, a_{\max})$ 到达目标点 $\vec{p}^*$（进攻人目标距为 $d_a = L_{\text{hip}}$，防守人考虑身体拦截半径 $0.55\text{m}$ 故有效距 $d_d = \max(0, \|\vec{p}^* - \vec{p}_d\| - 0.55)$），令方向 $\hat{w} = (\vec{p}^* - \vec{p})/\|\vec{p}^* - \vec{p}\|$、沿 $\hat{w}$ 的初速度 $v_0 = \vec{v}\cdot\hat{w}$、垂直于 $\hat{w}$ 的横向速度 $v_\perp = |\vec{v}\times\hat{w}|$、朝向余弦 $c_\theta = \hat{w}\cdot(\cos\theta, \sin\theta)$：

1. **反向制动与过冲代价**：若 $v_0 < 0$（球员正背离拦截点运动，如高速扑防重心前冲），需先按 $a_{\text{brake}} = \max(2.5,\; 0.78\, a_{\max}\, \eta_{\text{rec}})$ 制动归零：
   $$t_{\text{brake}} = \frac{|v_0|}{a_{\text{brake}}}, \qquad d_{\text{eff}} = d + \frac{v_0^2}{2 a_{\text{brake}}}, \qquad v_0^+ = 0$$
   否则 $t_{\text{brake}} = 0, d_{\text{eff}} = d, v_0^+ = \min(v_0, v_{\text{eff}})$；若 $v_\perp > 1.8\text{ m/s}$，额外计入垂直动量变向延迟 $t_{\text{redirect}} = \frac{v_\perp - 1.8}{a_{\text{brake}}}\cdot 0.35$。
2. **朝向各向异性与转身延迟**：依据 `LocomotionProfile` 的前进/横移/后退缩放得到 $(v_{\text{eff}}, a_{\text{eff}})$，并计入大角度转身时间 $t_{\text{turn}} = \frac{\max(0, \arccos(c_\theta) - 0.35)}{\omega_{\text{turn}}}\cdot 0.45$。
3. **一阶加速-匀速冲刺时间**：
   $$d_{\text{acc}} = \frac{v_{\text{eff}}^2 - (v_0^+)^2}{2 a_{\text{eff}}}, \qquad t_{\text{run}} = \begin{cases} \dfrac{\sqrt{(v_0^+)^2 + 2 a_{\text{eff}} d_{\text{eff}}} - v_0^+}{a_{\text{eff}}}, & d_{\text{eff}} \le d_{\text{acc}} \\[6pt] \dfrac{v_{\text{eff}} - v_0^+}{a_{\text{eff}}} + \dfrac{d_{\text{eff}} - d_{\text{acc}}}{v_{\text{eff}}}, & d_{\text{eff}} > d_{\text{acc}} \end{cases}$$
4. **防守人滞空与失衡恢复附加时间**：
   $$t_{\text{air}} = \begin{cases} \dfrac{v_{z,d} + \sqrt{v_{z,d}^2 + 2 g z_d}}{g} + 0.18, & z_d > 0.02 \lor v_{z,d} > 0.05 \\ 0, & \text{otherwise} \end{cases}, \qquad t_{\text{rec}} = 0.075 \cdot r_d$$
5. **到达时间差**：
   $$T_{\text{atk}} = t_{\text{brake},a} + t_{\text{redirect},a} + t_{\text{turn},a} + t_{\text{run},a}, \qquad T_{\text{def}} = t_{\text{brake},d} + t_{\text{redirect},d} + t_{\text{turn},d} + t_{\text{run},d} + t_{\text{air}} + t_{\text{rec}}, \qquad \Delta T = T_{\text{def}} - T_{\text{atk}}$$

在 `offense_scoring.rs` 中，每个前场通道 $c \in \{0, 1, 2\}$ 的突破评分修正**仅**由 $\Delta T$ 驱动（不与旧 `closeout_blowby` 重复计分）：

$$\Delta V_{\text{drive}}(c) = \begin{cases} +0.36 \cdot \operatorname{clamp}\!\left(\dfrac{\Delta T}{0.55},\; 0,\; 1\right), & \Delta T \ge 0 \\[8pt] -0.22 \cdot \operatorname{clamp}\!\left(\dfrac{\max(0,\; -\Delta T - 0.08)}{0.45},\; 0,\; 1\right), & \Delta T < 0 \end{cases}$$

### 4.2 L1 防守制动减速、过冲与恢复代价

在 `physics.rs::steer_player_velocity` 与 `kinematics.rs` 中实施分层清晰的物理约束：

- **通用高速反折制动上限（`physics.rs::steer_player_velocity`，不写入 `contact_recovery_ticks`）**：当非边线附近球员以 $v > 3.2\text{ m/s}$ 移动、期望速度 $> 0.5\text{ m/s}$、速度与目标夹角余弦 $\cos\alpha < 0.20$ 且当前 `contact_recovery_ticks == 0` 时，单拍速度变化上限为 $0.80 \cdot a_{\max} \cdot \Delta t$（避免与 `recovery_scale` 叠乘过慢，且严禁污染进攻无球切入/反跑接球人的 `contact_recovery_ticks`）；普通制动上限保持 $1.05 \cdot a_{\max} \cdot \Delta t$。
- **防守扑防收尾过冲（`kinematics.rs::closeout_slide`）**：仅作用于防守球员（`!is_off`），满足以下二选一条件时触发：
  1. 处于 `Closeout` 状态，距球 $\le 2.05\text{m}$、速率 $> 3.3\text{ m/s}$ 且径向扑球速度 $v_{\text{close,ball}} > 2.5\text{ m/s}$；
  2. 对球防守人（`is_on_ball_def_slot`），距球 $\le 2.30\text{m}$、速率 $> 3.2\text{ m/s}$、径向扑球速度 $v_{\text{close,ball}} > 2.6\text{ m/s}$ 且当前速度与期望目标发生大角度反折（$\cos(\vec{v}, \vec{d}_{\text{target}}) < 0.25$）。
  触发时调用 `brake_player(p, max_acc * 0.78)` 产生真实惯性滑步，并仅在 `p.contact_recovery_ticks == 0` 时**单次**写入恢复延迟（$v > 4.4\text{ m/s}$ 写 `4`，否则写 `3`），避免逐拍自刷新死循环。

### 4.3 投篮窗口与出手瞬间可达干扰（$t_{\text{release}}$ 预测）

记出手准备耗时 $t_{\text{rel}} = \operatorname{clamp}(\text{windup\_ticks} \times 0.1,\; 0.15,\; 0.60)$（单位秒），当前防守人距持球人 $d_0$，径向扑近速度 $v_{\text{close}} = \frac{\vec{v}_d \cdot (\vec{p}_a - \vec{p}_d)}{d_0}$：

1. **水平扑防位移预测**：在 $t_{\text{rel}}$ 内，地面防守人以朝向因子 $\eta_{\text{face}} \in \{1.0, 0.55, 0.20\}$ 与恢复缩放 $\eta_{\text{rec}}$ 加速缩近：
   $$\Delta d_{\text{close}} = \min\!\Bigl(v_{d,\max}\, t_{\text{rel}}\, \max(\eta_{\text{face}}, 0.35),\; \max(0, v_{\text{close}})\, t_{\text{rel}} + 0.5\, a_{\text{close}}\, \max(0, t_{\text{rel}} - 0.14)^2\Bigr)$$
   若防守人已起跳滞空则仅沿既有水平速度弹道滑行；若近距高速飞扑过冲（`airborne && d0 < 1.35 && closing_speed > 2.2`）则记 `flyby_overshoot = true` 并外推 $d_{\text{rel}} = \min(3.5, d_0 + 0.45)$，否则 $d_{\text{rel}} = \max(0, d_0 - \Delta d_{\text{close}})$（探针记为 `contest_at_release_cm = round(d_rel * 100)`）。
2. **垂直高度与臂展可达性**：估算防守人站立摸高、臂展加成与 $t_{\text{rel}}$ 内可达成起跳摸高 $h_{\text{reach}}$，与出手点高度 $z_{\text{rel}}$ 比较得到垂直干扰系数 $\eta_z = \operatorname{clamp}(1.0 - 0.55 \max(0, z_{\text{rel}} - h_{\text{reach}}),\; 0.45,\; 1.12)$。
3. **出手瞬间预测干扰与窗口判定**：
   $$c_{\text{rel}} = \operatorname{clamp}\!\left(\left(1 - \frac{d_{\text{rel}}}{2.6}\right)\cdot \eta_{\text{align}} \cdot \eta_z \cdot \eta_{\text{overshoot}},\; 0,\; 1\right), \qquad \text{shot\_window\_clear} \iff (d_{\text{rel}} \ge 1.55\text{m} \land c_{\text{rel}} < 0.34)$$
   其中 $\eta_{\text{overshoot}}$ 在 `flyby_overshoot` 时为 `0.55`、`contact_recovery_ticks >= 3` 时为 `0.78`、否则为 `1.0`。

在 `offense.rs` 与 `offense_scoring.rs` 中，共享 `ctx.c_geom = (base_primary_c + rim_help).clamp(0.0, 1.0)` 保持纯粹当前静态干扰语义；**仅** `CandidateAction::Shoot` 路径使用 `shoot_c_geom = (ctx.shot_window.projected_c_geom + ctx.rim_help).clamp(0.0, 1.0)`（既在高速扑近时压低顶投分，又在防守飞扑过冲时完整保留空位投篮窗口，不叠乘额外惩罚）。

### 4.4 假动作与贴防/扑防博弈响应

- **防守人扑防吃晃响应（`offense_shooting.rs::react_to_shot_motion`）**：令 `is_fast_closeout = closing_spd >= 1.6`。仅当 `is_fast_closeout` 成立时，将有效响应距离由 `base_reach = shot_windup_params[3]` 扩展为 $R_{\text{eff}} = R_{\text{base}} + \operatorname{clamp}((v_{\text{close}} - 1.2)\cdot 0.42,\; 0.25,\; 1.50)$，起跳半径扩展为 $R_{\text{jump}} = R_{\text{base}} + 0.35$（否则二者均严格等于 `base_reach`，彻底消除低速死区与慢步误起跳）：
  - 若 $d_0 \le R_{\text{jump}}$：严格通过 `strict_shot_motion` / `choose_contest(..., ShotCue::MotionObserved)` 契约决策起跳 `ContestJump` 或 `StayDown`；
  - 若 $R_{\text{jump}} < d_0 \le R_{\text{eff}}$ 且 `is_fast_closeout`：不消耗仅含 `[StayDown, Jump]` 的起跳策略，直接单次写入 `contact_recovery_ticks = 4`（仅在原值为 `0` 时写入），模拟中距高速扑防吃晃急刹过冲。
- **进攻假动作价值评估（`evaluate_pump_fake_duel`）**：常规 EPV 与末节 WP 模式均统一使用 `pump_fake_duel.duel_bonus`（消除与 `ctx.c_geom` 的双重计分与重复计算），仅在**激进扑防**或**紧逼封窗且突破尚未打开**时产出正向诱导收益；在保守沉退防守（$d_0 > 1.75\text{m} \land v_{\text{close}} < 0.6\text{ m/s}$）、投篮窗口已清晰或防守人已滞空/失衡时给予负向抑制。
- **假动作状态机闭环与即时重读**：当 `pump_fake_ticks > 0` 时，五段诊断探针在早返回路径（含 rip-through 犯规与常规持续分支）完整记录 `window_state = "pump_fake_active"`, `mode = "skipped"`, `pump_fake_active = true`；当 `pump_fake_ticks` 归零且 `action_state == PlayerActionState::PumpFake` 时，立即打开持球决策重读窗口；并在执行任何 `chosen != CandidateAction::PumpFake`（覆盖 `Hold` / `FollowPlay` / `Pivot` 及全部 veto 分支）或 `award_live_steal` 失球时，统一清理 `pump_fake_ticks = 0` 并将 `PlayerActionState::PumpFake` 复位为 `Idle`。

## 5. 输出定义

- **纯机制计算输出（`crates/hoops-core/src/tactics/duel_1v1.rs`）**：
  - `DriveArrivalAdvantage { delta_t_s, t_atk_s, t_def_s, defender_closing_speed_m_s, defender_overshoot_risk }`
  - `ShotWindowAssessment { contest_at_release_m, contest_at_release_cm, projected_c_geom, shot_window_clear, closing_speed_m_s, defender_closeout_overshoot }`
  - `PumpFakeDuelAssessment { bait_prob, duel_bonus, is_aggressive_closeout }`
- **状态持久化**：L1 制动与过冲恢复复用既有 `PlayerRuntimeState::contact_recovery_ticks` 与 `pump_fake_ticks`，不破坏 `INT1`/`INT2` 与 `HSC3 v3..v6` 线缆与检查点格式，保持 100% 向后兼容并在死球/球权转换/抢断/节末路径完整清理。
- **五段诊断探针扩展（`decision_diagnostic_probe.rs` & `hoops-cli diagnose`）**：
  - `DiagnosticPerceptionStage` 新增 `drive_delta_t_ms: i16`、`contest_at_release_cm: u16`、`shot_window_clear: bool`、`defender_closeout_overshoot: bool`。
  - `DiagnosticIntentStage` 新增 `pump_fake_active: bool`。
  - `hoops-cli diagnose` 文本与 JSON 输出同步呈现上述字段；探针关闭时 0-alloc、开关 `rolling_hash` 逐 bit 一致。

## 6. 明确禁止的实现方式

- 禁止修改 `configs/tunables/default_v1.toml`（严守机制与统计校准分离）。
- 禁止为特定球队、特定战术名或特定球员 ID 编写 1v1 特判逻辑；所有运动学与制动规律必须全员通用。
- 禁止在进攻决策中偷看对方私有 `defense_plans` 或未来随机骰点结果。
- 禁止在通用 `steer_player_velocity` 中写入 `contact_recovery_ticks` 污染无球切入/接球人物理语义，或在 `closeout_slide` 中逐拍自刷新恢复计时。
- 禁止用 `projected_c_geom` 覆盖共享 `ctx.c_geom` 或在 `Shoot` / `Drive` / `PumpFake` 中引入双重计分。
- 禁止在热路径分配 `Vec`/`String` 或使用 `HashMap` / 平台相关非确定性浮点；探针关闭时 `physics_budget --release` 必须保持 `allocations=0`。
- 禁止修改既有 `pump_fake_gain` 函数签名破坏既有单测契约。

## 7. 验收测试与反事实矩阵（G2 配对反事实测试）

测试文件 `crates/hoops-core/tests/phase2_1v1_duel.rs` 覆盖 5 组正反配对（paired A/B）反事实测试：

1. **对照 1（静止正对 vs 高速扑防重心前冲，含多拍端到端突破推演）**：同初始位置、朝向与 seed，对比防守人静止正对与高速扑防前冲，验证前冲组 `drive_delta_t_ms`（$\Delta T$）与突破评分显著更高、强/弱侧护筐站位分化通道 0/1，并在多拍完整引擎推演中验证持球人对高速扑防防守人取得显著更大的过人位移（blow-by separation）。
2. **对照 2（高速 Closeout 急停变向 vs 稳态低速横移 + 无球切入负向对照）**：验证 L1 运动学在高速扑防遭遇驱动/反向时产生真实过冲滑步位移与 `contact_recovery_ticks` 恢复延迟，显著大于低速稳态横移对照；同时设置无球进攻切入人高速反跑的负向对照，验证其 `contact_recovery_ticks` 始终为 `0`（无误伤污染）。
3. **对照 3（投篮窗口 $t_{\text{release}}$ 预测：严格单变量 `vx_m_s` 对照）**：固定完全相同的初始位置、身体朝向与动作状态，**仅**改变防守人径向扑近速度 `vx_m_s`（`-4.6 m/s` vs `0.0 m/s`），验证高速扑近组 `contest_at_release_cm` 显著缩小、`shot_window_clear == false` 且 `Shoot` 评分显著下降。
4. **对照 4（假动作诱导：激进扑防 vs 保守沉退 + 全链路多拍闭环）**：验证激进扑防下 `PumpFake` 评分显著高于保守沉退（保守沉退下被压制低于 `Hold`）；在完整多拍引擎推演中验证 `PumpFake` 诱导激进扑防防守人起跳或过冲恢复、假动作持续拍探针完整记录 `window_state == "pump_fake_active"`、`pump_fake_ticks` 归零后触发二次重读并干净退出 `PlayerActionState::PumpFake`。
5. **对照 5（确定性、探针零副作用与 `INT1` + `HSC3 v5` 双重向后兼容）**：验证 Phase 2 场景下探针开/关 `rolling_hash` 逐 bit 一致，当前 `HSC3 v6` 检查点往返逐 bit 确定性，以及历史 `INT1` 快照与 `HSC3 v5` `SliceCheckpointV3` 双重向后兼容解码无损通过。

## 8. 对后续阶段接口

- **对 Phase 3（挡拆与掩护后阅读）**：`evaluate_drive_arrival_advantage` 与 `evaluate_shot_window_at_release` 为掩护挤过（fight-over）、绕防（under）与沉退（drop）后的持球人提供统一的 $\Delta T$ 与 $d_{\text{rel}}$ 接口，使“绕防 → 清晰投篮窗口”“挤过落后 → 正 $\Delta T$ 顺下/突破”共享同一套物理几何语言。
- **对 Phase 4（协防轮转与突破分球）**：当 1v1 突破因 $\Delta T > 0$ 过掉首防人并触发次防协防收缩时，L1 的高速制动过冲与恢复窗口同样适用于轮转扑防（closeout on kick-out），自然涌现“突破分球 → 轮转扑防 → 假动作二次突破（attack the closeout）”的连续链条。
- **对统计校准阶段**：所有 1v1 因果量已接入五段诊断探针与 JSON 导出，后续校准阶段可直接基于 `drive_delta_t_ms`、`contest_at_release_cm` 与 `pump_fake_active` 分布调参，无需修改机制代码。
