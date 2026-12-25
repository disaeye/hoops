# Phase 4 机制设计：3v3 优势传递与协防轮转（低位 Tag、弱侧轮转 X-Out、Drive-and-Kick 与 0.5 秒多拍传导）

## 1. 篮球问题定义

在冻结基线 `dev_bos_den_s42`（`boston_five_out` vs `mile_high_hub`, seed=42）与 `reg_bos_gsw_s101`（`boston_five_out` vs `bay_motion_split`, seed=101）的前 4000 tick 五段诊断（HEAD `97c4564`）中，3v3 优势传递与协防轮转存在五类核心病灶：

- **0.5 秒二次传导（Extra Pass / One-More Swing）被硬性压制**：在 `dev_bos_den_s42` 中，前场刚接球决策窗口（`feet_set_ticks <= 5`）共 149 次，其中遭遇扑防（`closeout`）84 次，但仅触发 11 次传球（13.1%），高达 62 次（73.8%）选择 `Hold/FollowPlay` 停球重置；`reg_bos_gsw_s101` 同样在 91 次扑防接球窗口中仅 11 次传球（12.1%）、62 次（68.1%）停球。根因在于 `offense_scoring.rs` 对所有 `handler_feet_ticks < 6` 的传球统一施加 `-0.26` 惩罚，且缺乏“刚接球遇高速扑防 + 邻近队友因轮转迟滞更空”的公开几何评估。
- **突分（Drive-and-Kick）评估缺失协防放空量化并残留信息边界隐患**：`offense_scoring.rs` 既有的 `assess_advantage_transfer_pass` 直接读取了防守侧内部状态 `self.state.xout_timer_ds[ctx.def_idx] > 0`，违背进攻端严格公开信息边界；同时与旧 `Drive-and-kick / Post kick-out`（`+0.35`）直接叠加导致双重计分，且未量化各无球队友因协防收缩形成的净空位与传球通道安全性。基线中油漆区协防收缩窗口（`dist_to_rim < 5.0m && second_def_dist < 2.8m`）在 `dev_bos_den_s42`（89 次）与 `reg_bos_gsw_s101`（75 次）中仅 28.1% / 34.7% 触发分球。
- **防守 3v3 协防层次不完整且 X-Out 轮转目标写死底角**：`defense.rs` 中二层弱侧协防人（`second_help_def_pos`）仅抬高 `help_shrink` 向球/篮筐收缩，而非在 Low-Man 收缩 Tag 离位后下沉至“己方对位与底角放空射手之间”实施一防二（splitting two / sink）；`active_xout` 轮转目标被写死在固定底角坐标 `(rim_xy.0 - attack_dir * 1.35, b_side * (corner_three_dist_m - 0.3))`，无法跟踪翼侧分球或二次传导的实际接球点，且未联动 Low-Man 反向交叉补位翼侧（真实 X-Out）。
- **无球视线重定位（Relocate / Drift / Lift）未避开协防视线遮挡**：`offense_kinematics.rs` 的 `compute_drive_and_react_relocation` 仅按固定坐标轴给强弱侧分派目标，未检查是否有协防人挡在持球人→射手的传球视线上，也未在 `offball_intent.rs` 中将突破方向纳入无球落位评分。
- **五段诊断探针缺少 3v3 优势传递可观测量**：`DiagnosticPerceptionStage` 尚未记录 `help_pull_count`、`advantage_pass_target_open_cm` 与 `extra_pass_window`，无法在 `hoops-cli diagnose` 中直接定位突分与 0.5 秒传导链条。

Phase 4 仅在纯机制层（L3 攻防认知 + 纯战术几何模块 `tactics::advantage_3v3` + 只读探针）修复上述 3v3 因果链，**零修改 `configs/tunables/default_v1.toml`**。

## 2. 因果关系

1. **防守一层协防（Low-Man Tag / Nail Help）与二层下沉（Sink / Split Two）**：
   - 当持球人深突油漆区、突破过掉第一道防线或 PnR 顺下人直插篮下时，弱侧到达篮下保护点时间（TTA）最短的非球防守人（Low-Man）收缩至顺下通道或护框线执行 Tag；
   - 一旦 Low-Man 收缩离位，二层弱侧翼位防守人（`second_help_def_pos`）不再死贴 45°，而是下沉至己方对位与 Low-Man 所放空底角射手之间的加权中点（splitting two），保留真实奔跑速度与 `help_reaction_timer_ds` 反应延迟，绝不瞬移。
2. **弱侧 X-Out 交叉轮转（Help-the-Helper Rotation）**：
   - 当持球人分球或二次传导至被协防放空的外线射手时，处于下沉/轮转位置的弱侧防守人触发 `active_xout`，沿真实速度和 Closeout 动作高速扑向实际传球落点/接球人；原 Low-Man 同步反向交叉轮转补防轮转人离位后空出的侧翼对位，形成真实的 X-Out 轮转与可被二次传导惩罚的扑防时间差。
3. **进攻突分与 Tag 阅读（Drive-and-Kick / Skip Pass）**：
   - 进攻端仅依据公开场上位置与速度观测收缩协防人数 `help_pull_count`，量化每名无球队友因协防离位产生的净空位 `help_vacated_openness_m` 与传球通道净距 `lane_clearance_m`；当突破吸引协防且外线队友形成显著空位时，打破 `drive_continuation` 锁死并统一经由 `tactics::advantage_3v3` 抬升对应 `Pass` 评分（与旧突分奖励 `.max()` 去重），自然涌现突分底角/侧翼射手；若弱侧防守人死贴不协防（`help_pull_count == 0`），则不虚增传球分，持球人转向自主攻筐或 1v1 处理。
4. **0.5 秒二次传导（Extra Pass / One-More Swing）与 Closeout 攻击衔接**：
   - 当接球人处于刚接球窗口（`pass_age <= 5 || feet_set_ticks <= 5`）且遭遇防守人高速扑防（`facing_closeout`）压缩投篮窗口，同时邻近非回传队友处于因轮转迟滞形成的更大空位（`target_openness_m >= 2.25m` 且 `target_openness_m > self_openness_m + 0.75m`、传球线路干净）时，标记 `extra_pass_window = true`，豁免刚接球传球惩罚并显著抬升“多传一次（one-more）”评分；
   - 反之若邻近队友被贴防（`extra_pass_window = false`）而扑防人重心前冲，则不盲目倒球，自然衔接 Phase 2 的到达时间差 $\Delta T$ 攻击 closeout。
5. **无球视线重定位（Relocate / Drift / Lift）**：
   - 当持球人突破进入优势区时，外线无球射手沿三分线做 drift to corner / lift to wing 平衡空间，并基于公开防守人位置检测传球视线是否被协防人遮挡或挡住突破通道；若被遮挡则沿三分弧切线微调 `1.1–1.6m` 暴露清晰接球窗口。

## 3. 输入与信息边界

- **严格公开信息边界（核心铁律）**：
  - 新建纯模块 `crates/hoops-core/src/tactics/advantage_3v3.rs` 与全部进攻侧模块（`offense*.rs`、`offball_intent.rs`）**绝对禁止**读取对方私有 `defense_plans`、`matchups`、`defense_intents`、`xout_timer_ds` 或未来 RNG。
  - 进攻侧仅读取公开球场几何（双方位置 $\vec{p}$、速度 $\vec{v}$、朝向 $\theta$、动作状态 `Drive`/`Roll`、三分线与篮筐坐标）及公开球员属性（`ThreePoint`、`CatchAndShoot`、`PassVision`），移除 `offense_scoring.rs` 中对 `self.state.xout_timer_ds[ctx.def_idx]` 的旧读取。
  - 篡改防守私有 `defense_plans`（含 `pnr_rules` 与 `matchups`）而不改变场上公开坐标与速度时，进攻端 3v3 观测（`help_pull_count`、`advantage_pass_target_open_cm`、`extra_pass_window`）、全部候选评分（`to_bits()`）与最终动作必须**逐 bit 完全不变**。
- **L1/L2/L3 架构边界**：L1 物理层不读取任何 L3 意图；防守端协调与 X-Out 保留现有 `execution_hooks::LowMan`、`execution_hooks::XOut` 与 `decision_router` 协议兼容；诊断探针严格只读，关闭时 0 堆分配。

## 4. 数学与算法模型

全部纯数学模型实现在零分配、确定性（`libm`）模块 `crates/hoops-core/src/tactics/advantage_3v3.rs`。

### 4.1 公开协防收缩计数（`help_pull_count`）与扑防检测（`facing_closeout`）

记持球人 $\vec{h}$，公开最近防守人 $d_1$（间距 $s_0 = \|\vec{d}_1 - \vec{h}\|$，朝持球人接近速度 $v_{\text{close}} = \vec{v}_{d_1} \cdot \operatorname{unit}(\vec{h} - \vec{d}_1)$）：

1. **动态扑防判定（`facing_closeout`）**：满足 `defender_closeout_overshoot` 或（$v_{\text{close}} \ge 1.4\text{ m/s}$ 且 $s_0 \le 3.4\text{ m}$）时为真（严格区分动态扑防与静止紧逼，避免误触）。
2. **公开协防人数（`help_pull_count`）**：对每名非主防人 $d_k$（$k \ne 1$），记其到持球人距离 $d_{\text{ball}}$、到篮筐距离 $d_{\text{rim}}$、到最近无球进攻人距离 $d_{\text{off}} = \min_{o \ne h} \|\vec{d}_k - \vec{o}\|$、以及朝球或篮筐的最大接近速度 $v_{\text{help}}$。当满足以下任一公开几何条件时计为收缩协防人：
   - 油漆区/低位 Tag 收缩：$d_{\text{rim}} \le 3.65\text{ m}$ 且 $d_{\text{off}} \ge 1.95\text{ m}$；
   - 球侧协防/夹击抽离：$d_{\text{ball}} \le 2.85\text{ m}$ 且 $d_{\text{off}} \ge 1.80\text{ m}$；
   - 正在高速收缩补防：$d_{\text{rim}} \le 4.60\text{ m}$ 且 $d_{\text{off}} \ge 2.35\text{ m}$ 且 $v_{\text{help}} \ge 1.10\text{ m/s}$。

### 4.2 传球通道安全净距、协防放空度与 0.5 秒二次传导统一评分（零双重计分）

对前场每名无球队友 $t$，记其最近防守人距离 $d_t$、传球线段 $(\vec{h}, \vec{t})$ 的绝对端点豁免净距 $c_{\text{lane}}$（仅排除距传球人 $< 0.75\text{ m}$ 且不在前方传球锥角 `along >= 0.25m && perp <= 0.55m` 内的主防，以及距接球人 $< 0.75\text{ m}$ 且 `along >= seg_len - 0.35m` 位于身后的防守人，彻底消除长传比例盲区）。定义准入门槛 `ADVANTAGE_MIN_LANE_CLEARANCE_M = 1.15m`、`ADVANTAGE_MIN_SIGHT_QUALITY = 0.70`，线路安全度 $q_{\text{lane}} = \operatorname{clamp}((c_{\text{lane}} - 1.15) / 1.35, 0, 1)$，视野质量 $q_{\text{sight}} \in [0.25, 1]$（由 `handler.facing_rad` 与 `PassVision` 决定）：

- **协防放空净距**：当 `help_pull_count > 0` 或（`facing_closeout` 且 $d_t > s_0 + 0.65\text{ m}$）且 $d_t \ge 1.85\text{ m}$ 时，$o_t = \max(0, d_t - 1.20)$；所有满足 $c_{\text{lane}} \ge 1.15\text{ m}$ 且 $q_{\text{sight}} \ge 0.70$ 的非回传队友之最大 $o_t$ 量化为 `advantage_pass_target_open_cm`（cm）。
- **突分奖励（`kickout_pass_bonus`）**：当 `help_pull_count > 0`、`(is_driving_or_paint || help_pull_count >= 2)`、$d_t \ge 2.15\text{ m}$、$c_{\text{lane}} \ge 1.15\text{ m}$、$q_{\text{sight}} \ge 0.70$ 且非刚回传人时：
  $$B_{\text{kick}}(t) = \operatorname{clamp}\!\Bigl((0.20 + 0.30\,f_{\text{open}}) \cdot (0.65 + 0.35\,f_{\text{shoot}}) \cdot (0.45 + 0.55\,q_{\text{lane}}) \cdot q_{\text{sight}} \cdot k_{\text{pull}},\; 0,\; 0.50\Bigr)$$
  其中 $f_{\text{open}} = \operatorname{clamp}((d_t - 1.85)/2.20, 0, 1)$，$k_{\text{pull}} = 1.08$（若 `help_pull_count >= 2`）否则 `1.0`。
- **0.5 秒二次传导窗口与奖励（`extra_pass_window`、`extra_pass_clean_window`、`extra_pass_bonus`）**：当处于刚接球窗口（`pass_age <= 5 || feet_set_ticks <= 5`）且 `facing_closeout` 为真时，若存在非刚回传队友满足 $d_t \ge 2.25\text{ m}$、空位增量 $\Delta o = d_t - s_0 \ge 0.75\text{ m}$、$c_{\text{lane}} \ge 1.15\text{ m}$、$q_{\text{sight}} \ge 0.70$ 且传球距离 $\le 11.5\text{ m}$，则触发 `extra_pass_window = true`，该队友获得：
  $$B_{\text{extra}}(t) = \operatorname{clamp}\!\Bigl((0.20 + 0.22\,f_{\Delta o}) \cdot (0.65 + 0.35\,f_{\text{shoot}}) \cdot (0.45 + 0.55\,q_{\text{lane}}) \cdot q_{\text{sight}},\; 0,\; 0.42\Bigr)$$
  并豁免 `offense_scoring.rs` 中 `handler_feet_ticks < 6` 的 `-0.26` 惩罚与外线连传衰减；仅当同时满足 $q_{\text{lane}} \ge 0.45$ 且 $q_{\text{sight}} \ge 0.75$（`extra_pass_clean_window = true`）且 `!shot_window_clear` 时，才对 `Hold`/`FollowPlay` 施加温和急迫性扣分 `-0.12`，避免压过 `epv_pass` 真实抢断风险。
- **去重**：`Pass` 评分取 `legacy_kickout.max(kickout_pass_bonus).max(extra_pass_bonus)`，杜绝与旧突分奖励双重计分。

### 4.3 防守二层下沉（Sink）与 X-Out 交叉轮转几何与退出条件

- **二层弱侧下沉（`second_help_def_pos`）**：受球队策略 `gp_shrink = help_shrink_level >= 35.0` 门控并连续插值 $t_{\text{sink}} = \operatorname{clamp}((g_{\text{shrink}} - 35)/55, 0, 1)$、$\alpha = 0.25 + 0.75\,t_{\text{sink}}$，将己方对位 $\vec{m}_2$ 与一防二下沉点 $\vec{p}_{\text{split}} = 0.86\,(0.52\,\vec{m}_2 + 0.48\,\vec{m}_{\text{vac}}) + 0.14\,\vec{r}$ 线性插值：
  $$\vec{p}_{\text{sink}} = \vec{m}_2 + \alpha\,(\vec{p}_{\text{split}} - \vec{m}_2)$$
  确保死贴射手策略（`help_shrink_level < 35`）与收缩协防策略保持清晰区分度。
- **X-Out 触发门控、交叉补位与干净退出**：
  - 仅在油漆区突分、活跃掩护后分球、或防守已处于轮转/放空状态（`xout_timer_ds > 0 || receiver_min_def_d >= 2.2m`）的二次传导时激活 `xout_timer_ds = 14`，禁止普通无优势外线倒球滥触发 X-Out；
  - `xout_rotator_slot` 以 `Closeout` 扑向传球落点（飞行中）或接球人（接球后）的护框侧 `0.90m`；交叉补位人选定位于油漆区协防深度（$d_{\text{rim}} \le 4.8\text{ m}$ 且 $d_{\text{own}} \ge 1.85\text{ m}$）且最靠近轮转人空出对位 $\vec{m}_{\text{rot}}$ 的非主防实际协防人（不绑定易跨 `y=0` 翻转的动态 `low_man_def_pos`）；
  - 一旦球进入 `ShotFlight`/`Loose`/`Dead`、轮转人已贴近持球人（$\le 1.15\text{ m}$）或再传离开外线翼角（$d_{\text{rim}} \le 5.6\text{ m} \lor |y| \le 3.0\text{ m}$），立即清零 `xout_timer_ds = 0` 与 `xout_rotator_slot = None` 并退出 `Closeout`。

### 4.4 无球视线重定位（`compute_offball_sightline_relocation`）

基于基础 drive-and-react 落位点 $\vec{p}_0$，检查是否存在公开防守人距传球线段 $(\vec{h}, \vec{p}_0)$ 小于 `0.95m`（且位于持球人与射手之间）或射手距突破路径小于 `2.2m`。若受阻，则沿三分弧外侧切线方向（朝向更远离阻挡防守人的一侧）平移 `1.25m` 并约束在三分线外与场内安全边界内。

## 5. 输出定义

- **纯机制计算输出（`crates/hoops-core/src/tactics/advantage_3v3.rs`）**：
  - `Public3v3Player`、`TeammateAdvantageRead`、`Advantage3v3Read`
  - `evaluate_advantage_3v3_read(...) -> Advantage3v3Read`
  - `compute_offball_sightline_relocation(...) -> (f64, f64, f64)`
- **零破坏线缆/检查点兼容**：不新增 `GameState` 或 `EngineIntentState` 持久化字段，复用既有 `xout_rotator_slot`、`xout_timer_ds` 与公开物理态，`INT1`/`INT2` 与 `HSC3 v3..v6` 100% 向后兼容。
- **五段诊断探针扩展（`decision_diagnostic_probe.rs` & `hoops-cli diagnose`）**：
  - `DiagnosticPerceptionStage` 新增 `help_pull_count: u8`、`advantage_pass_target_open_cm: u16`、`extra_pass_window: bool`。
  - 探针关闭时零堆分配，开关 `rolling_hash` 逐 bit 一致。

## 6. 明确禁止的实现方式

- 禁止修改 `configs/tunables/default_v1.toml`。
- 禁止进攻侧代码或 `tactics::advantage_3v3` 读取对方私有 `defense_plans`、`matchups`、`defense_intents` 或 `xout_timer_ds`。
- 禁止协防与 X-Out 轮转瞬间传送球员或绕过真实加减速/反应延迟。
- 禁止在 `Pass` 评分中将新 3v3 突分/二次传导奖励与旧突分奖励叠加造成双重计分，禁止污染共享 `ctx.c_geom` 或 `contact_recovery_ticks`。
- 禁止修改顶层 `docs/*.md`；禁止热路径堆分配、`HashMap` 或非确定性浮点。

## 7. 验收测试与反事实矩阵（G2 配对反事实测试）

测试文件 `crates/hoops-core/tests/phase4_3v3_advantage_transfer.rs` 覆盖 6 组严格单变量正反配对（paired A/B）且含多拍完整引擎推演的反事实测试：

1. **对照 1（Low-Man Tag 与二层下沉因果）**：持球人深突油漆区/顺下威胁 vs 持球人停在外线弧顶（同 seed、同防守初始站位），验证弱侧低位防守人多拍后显著向油漆区收缩 Tag，且二层弱侧防守人同步向底角与 45° 中间下沉（sink）。
2. **对照 2（Drive-and-Kick 突分涌现）**：弱侧防守人收缩协防放空底角射手 vs 弱侧防守人死贴底角不协防（严格单变量），验证收缩协防时探针 `help_pull_count` 与 `advantage_pass_target_open_cm` 显著上升，持球人多拍推演中转向分球给底角射手，而不协防时转向自主攻筐/处理。
3. **对照 3（0.5 秒二次传导 Extra Pass / Swing）**：刚接球遭遇高速 closeout 扑防且邻近底角队友大空位 vs 邻近底角队友被贴防（严格单变量），验证前者触发 `extra_pass_window == true` 并在多拍推演中显著提升向大空位队友的二次传导（one-more pass），而后者不盲目倒球、转向攻击 closeout 或持球处理。
4. **对照 4（无球重定位 & 公开信息边界硬证）**：
   - (a) 持球突破时无球射手多拍沿三分线向清晰视线空当重定位拉开间距；
   - (b) **信息边界硬证**：保持防守人公开坐标与速度完全一致，穷举篡改防守私有 `defense_plans`（含 `pnr_rules` 与 `matchups`），断言进攻端 `help_pull_count`、`advantage_pass_target_open_cm`、`extra_pass_window`、全部候选评分（`to_bits()`）与最终决策**逐 bit 完全一致**。
5. **对照 5（确定性、探针零副作用 & `INT1`/`HSC3 v5/v6` 兼容回归）**：400 拍实时推演验证探针开关逐 tick `rolling_hash` 逐 bit 一致，以及当前快照与历史 `INT1` 快照经 `from_checkpoint_snapshot` 恢复后多拍确定性续跑与 `HSC3 v5`/`v6` 兼容解码。
6. **对照 6（X-Out 轮转扑防、投篮干净退出 & 禁止普通外线倒球滥触发）**：验证油漆区突分触发 X-Out 后轮转人进入 `Closeout` 扑向翼角接球点，球进入 `ShotFlight` 后下一拍立即清零 `xout_timer_ds`/`xout_rotator_slot` 并退出 `Closeout`；配对反例验证无突破/无掩护且接球人被贴防（`< 2.2m`）的普通外线倒球不滥触发 X-Out。

## 8. 对后续阶段接口

- **对 Phase 5（5v5 团队进攻流与无球联动）**：`Advantage3v3Read` 提供的 `help_pull_count`、`advantage_pass_target_open_cm`、`extra_pass_window` 与 `compute_offball_sightline_relocation` 为后续 5v5 连续空切（45° Cut）、强弱侧联动与二次掩护重整提供标准化的公开空间优势信号。
- **对统计校准阶段**：新增的 3v3 诊断探针字段已接入 `hoops-cli diagnose` 文本与 JSON 输出，后续可在零修改机制代码的前提下，基于突分比例、0.5 秒二次传导率与底角三分空位分布进行系统参数校准。
