# Phase 3 机制设计：2v2 挡拆攻防博弈（掩护角度、追防路线与 Drop/Switch/Hedge/Under 涌现）

## 1. 篮球问题定义

在冻结基线 `dev_bos_den_s42`（`boston_five_out` vs `mile_high_hub`, seed=42）与 `reg_bos_gsw_s101`（`boston_five_out` vs `bay_motion_split`, seed=101）的前 4000 tick 五段诊断（HEAD `b58b391`）中，挡拆战术占比极高（`dev_bos_den_s42` 中 `spread_pnr` 833 tick、`horns_flare` 470 tick；`reg_bos_gsw_s101` 中 `spread_pnr` 954 tick、`spain_pnr` 293 tick），但 2v2 挡拆微观因果链存在五类核心病灶：

- **掩护角度未对齐追防切线与擦肩几何**：`offense_kinematics.rs` 在无显式 `screen_angle_rad` 时仅对追防人坐标做固定纵轴偏移（`sy = sdef_xy.1 + hip_side * 0.58`），未沿“追防人 → 持球人目标突破切线”的物理封堵法线落位与朝向；持球人擦肩过人目标 `(s_xy.0 + attack_dir * 0.65, s_xy.1 + rub_sign * 0.78)` 亦写死在球场坐标轴上，导致翼侧/45° 挡拆常出现偏斜掩护、追防人轻松滑过。
- **追防人 Over / Under 路线与物理代价失真**：`defense.rs` 的 `NavScreen` 无视绕上（Over）与绕下（Under）的区别，一律选择到目标点更短的垂直绕行侧并施加固定 `0.62` 速度缩放；`defense_intent.rs` 仅依据防守人自身属性给 `FightOverScreen` / `GoUnderScreen` 打分，未结合持球人公开外线投射威胁；且 `kinematics.rs` 在 `NavScreen` 状态下直接屏蔽了 L3 防守意图目标，导致“绕上吃掩护减速与重心延迟、绕下走短线但暴露上方干拔投篮窗口”的真实权衡缺失。
- **防守 2v2 覆盖协同存在瞬时换防与延误回位脱节**：`defense.rs` 在 `Switch` 覆盖下于 `play_screen_contact_ds == 2` 时无条件瞬间交换对位表（无距离门槛、无沟通/重心交接延迟）；`HighShowAndRecover` 的高延误目标侧写死 `ball_xy.1.signum() * 0.80`（可能偏离持球人实际借掩护方向），且缺少空间/状态退出的回位阶段（Recover）。
- **进攻 2v2 覆盖阅读粗糙且存在评分双重计分**：既有 `observe_pnr_coverage` 仅凭静态位置判断，完全无法识别 `Under`（追防绕下），对 `Switch` 硬性要求 `screen_gap >= 2.4m` 且不结合公开体型/速度错位；同时 `offense_scoring.rs` 在 `Drive` / `Pass` / `Shoot` 路径叠加了多重重复 PnR 加分，并在旧口袋传球分支残留了对私有 `active_pnr_cov` 的读取。
- **五段诊断探针缺少 2v2 挡拆因果可观测量**：`DiagnosticPerceptionStage` 尚未记录 `observed_pnr_coverage`、`pnr_screen_angle_quality` 与 `pnr_roller_advantage_cm`，无法在 `hoops-cli diagnose` 中直接追踪挡拆阅读链条。

Phase 3 仅在纯机制层（L1 物理几何 + L3 攻防认知 + 纯战术几何模块 `tactics::pnr_2v2`）修复上述 2v2 挡拆因果链，**零修改 `configs/tunables/default_v1.toml`**。

## 2. 因果关系

1. **掩护封堵法线与擦肩几何（L3 落位 + L1 朝向/碰撞）**：掩护人根据公开的追防人位置与持球人目标突破切线计算物理封堵法线，落位于追防人外髋拦截点并将身体朝向优先对准距**持球人**最近的公开防守人（持球追防人，以最大肩宽封死追防路径）；持球人沿匹配该掩护角度的擦肩切线（shoulder-rub）借掩护切出。正确角度的高质量掩护产生显著更高的物理接触率与追防绕行减速；偏斜掩护则因封堵质量低无法阻挡追防人。
2. **追防人 Over vs Under 物理权衡（L3 防守意图 → L1 纯物理接触）**：防守人结合持球人公开三分威胁与自身绕掩护能力选择 `FightOverScreen`（绕上）或 `GoUnderScreen`（绕下）：
   - **绕上（Over）**：强制沿掩护体远离篮筐的外侧弧线绕行，承受与掩护角度质量 $q_{\text{angle}}$ 正相关的速度拖拽；L1 物理层在进入接触上升沿（`play_screen_contact_ds == 0`）仅凭纯物理几何与运动学（非篮筐侧绕过区、存在朝向掩护体的正法向接近速度且 $q_{\text{angle}} \ge 0.45$）单次写入重心恢复延迟 `contact_recovery_ticks`，绝不越界读取 L3 防守意图。
   - **绕下（Under）**：沿掩护体靠近篮筐的内侧短线滑过，保持 `0.86` 速度缩放与 `2.15m` 篮下侧缓冲（与 `Drop` 下弱三分持球人的绕下条件完全对称），守住突破路线但将掩护上方清晰投篮空间暴露给持球人。
3. **防守 2v2 覆盖协同与交接节奏（L3 防守协调）**：
   - **Drop**：大个沉退至护框纵深，保护篮下并压缩顺下通道，自然暴露罚球线/抛投区与外弹空间；
   - **Hedge / Blitz（`HighShowAndRecover`）**：大个上提至持球人借掩护一侧的高位肩线延误；一旦掩护人离开 `SetScreen` 拆出（距掩护锚点 $> 0.85\text{m}$）、持球人突破越过掩护体平面（$> 0.75\text{m}$）、球离手（`ball_state != Held`）或接触持续超过 `8ds`，立即单向转入 Recover 回位顺下人，杜绝接触归零后反向弹回延误；
   - **Switch**：前置校验 `dhr / dsr / tr / sr != ROSTER_IDX_NONE` 且大个处于沟通交接半径（$\le 4.5\text{m}$）内才触发对位交接，并对发生动量反折（`spd > 1.2 m/s, cos < 0.35`）的交接防守人施加单次 2-tick 重心交接停顿，杜绝零延迟瞬移换防与缺人越界风险。
4. **严格公开观测下的进攻 2v2 协同涌现（L1 公开态 → `tactics::pnr_2v2` → L3 进攻决策与掩护人拆出）**：
   - 持球人与掩护人**仅**通过公开球场物理状态（位置、速度、朝向、掩护体几何、双方公开身高/速度/横移/射程）实时推断 `ObservedPnrCoverage`（`Drop` / `Under` / `HedgeOrBlitz` / `Switch` / `FightOver` / `None`），结合 Phase 2 的 $\Delta T$ 与 $t_{\text{release}}$ 投篮窗口自然涌现应对：
     - 面对 **Under** → 掩护上方投篮窗口清晰时抬升干拔投篮（Pull-Up 3 / 中投）；
     - 面对 **Drop** → 借掩护切入抛投/中投窗口或顺下/外弹牵制；
     - 面对 **Hedge / Blitz** → 抑制盲目往夹击里硬突，显著抬升给短顺下掩护人的口袋传球（Pocket Pass），同时掩护人拆向短顺下接应点；
     - 面对 **Switch** → 凭公开位置与体型/速度差识别错位，外线小打大拉高突破优势、内线大打小要位喂球。

## 3. 输入与信息边界

- **严格公开信息边界（核心铁律）**：
  - `crates/hoops-core/src/tactics/pnr_2v2.rs` 与全部进攻侧模块（`offense*.rs`）**绝对禁止**读取防守方私有 `TeamDefensePlan`（`defense_plans`）、教练 `pnr_coverage` 枚举或私有对位表。
  - 进攻方仅读取公开场上物理状态（持球人/掩护人/防守人坐标 $\vec{p}$、速度 $\vec{v}$、身体朝向 $\theta$、动作状态 `SetScreen`、可见恢复标记 `contact_recovery_ticks`）、篮筐与三分线几何，以及公开球员体测与技术属性（身高 `height_cm`、速度 `TopSpeed`、横移 `LateralAgility`、三分/中投 `ThreePoint`/`MidRange`）。
  - 修改防守私有 `defense_plans`（包括 `pnr_rules` 覆盖策略与私有 `matchups` 对位表）而不改变场上公开站位/速度时，进攻方的 `ObservedPnrCoverage` 与候选动作评分必须**逐 bit 完全不变**。
- **分层边界**：L1 物理与运动学（`screens.rs`、`kinematics.rs`）不读取任何 L3 `DefensiveIntent` 或 L3/L4 `DecisionProvider`/`DecisionRouter`；诊断探针严格只读，不消耗 RNG、不修改状态，关闭时 0 堆分配。

## 4. 数学与算法模型

全部纯数学模型实现在零分配、确定性（`libm`）模块 `crates/hoops-core/src/tactics/pnr_2v2.rs`。

### 4.1 掩护封堵法线、擦肩切线与角度质量 $q_{\text{angle}}$

给定持球人 $\vec{h}$、追防人 $\vec{d}$、篮筐 $\vec{r}$ 及选定的借掩护侧符号 $s \in \{-1, +1\}$：

1. **进攻指向与侧向法线**：令 $\hat{u}_{\text{rim}} = \frac{\vec{r} - \vec{h}}{\|\vec{r} - \vec{h}\|}$，侧向单位向量 $\hat{n}_\perp = (-u_{\text{rim},y}\cdot s,\; u_{\text{rim},x}\cdot s)$。持球人借掩护的预期突破切线方向为 $\hat{u}_{\text{drive}} = \operatorname{unit}(0.72\,\hat{u}_{\text{rim}} + 0.69\,\hat{n}_\perp)$。
2. **理想掩护落位与朝向**：设追防人相对持球人轴向单位向量 $\hat{v}_{hd} = \operatorname{unit}(\vec{d} - \vec{h})$，掩护人理想落位于追防人外髋封堵点：
   $$\vec{p}_{\text{anchor}} = \vec{d} + 0.66\,\hat{n}_\perp - 0.14\,\hat{v}_{hd}$$
   并强制与持球人保持 $\ge 1.28\text{m}$ 安全体距；理想掩护朝向对齐追防人来向法线 $\theta_{\text{ideal}} = \operatorname{atan2}(d_y - p_{\text{anchor},y},\; d_x - p_{\text{anchor},x})$。
3. **擦肩切线目标点**：给定实际掩护人位置 $\vec{s}$，持球人擦肩过人点沿该掩护体法线外侧：
   $$\vec{p}_{\text{rub}} = \vec{s} + 0.72\,\hat{u}_{\text{drive}} + 0.74\,\hat{n}_\perp$$
4. **掩护角度质量 $q_{\text{angle}} \in [0, 1]$**：记追防人拦截持球人借掩护出口点 $\vec{e} = \vec{h} + 1.35\,\hat{u}_{\text{drive}}$ 的追击线段 $\vec{p} = \vec{e} - \vec{d}$（长度 $L = \|\vec{p}\|$，单位向量 $\hat{p} = \vec{p}/L$）。计算掩护人 $\vec{s}$ 到线段 $(\vec{d}, \vec{e})$ 的纵向投影 $t = \frac{(\vec{s} - \vec{d})\cdot\hat{p}}{L}$ 与垂直偏距 $d_\perp = |(\vec{s} - \vec{d}) \times \hat{p}|$：
   - 位置封堵项：$q_{\text{pos}} = \operatorname{clamp}\!\left(1 - \frac{\max(0,\, d_\perp - 0.38)}{0.95},\; 0,\; 1\right) \cdot \operatorname{clamp}\!\left(1 - \frac{\max(0,\, 0.10 - t)}{0.35} - \frac{\max(0,\, t - 0.92)}{0.35},\; 0,\; 1\right)$；
   - 躯干肩宽对齐项：$q_{\text{face}} = 0.55 + 0.45\,|\cos\theta_s \cdot \hat{p}_x + \sin\theta_s \cdot \hat{p}_y|$；
   - 综合质量：$q_{\text{angle}} = \operatorname{clamp}\bigl(q_{\text{pos}} \cdot (0.65 + 0.35\,q_{\text{face}}),\; 0,\; 1\bigr)$。

### 4.2 追防人 Over / Under 路线与 L1 纯物理接触代价

- **L3 防守路线与缓冲（`defense.rs`）**：绕下条件统一为 `go_under = intent_under || (active_pnr_cov == Drop && handler_3pt < 72)`。
  - **Under**：贴防缓冲抬升至 `2.15m`（受 `vn * 0.68` 上限约束），`NavScreen` 选择距篮筐更近的内侧绕下点，速度缩放 `0.86`；
  - **Over**：`NavScreen` 选择距篮筐更远的外侧绕上点，速度缩放 `(0.78 - 0.26 * q_angle).clamp(0.48, 0.84)`。
- **L1 纯物理接触单次恢复（`screens.rs`）**：仅在进入持球掩护接触上升沿（`contact && play_screen_contact_ds[off] == 0 && defender.contact_recovery_ticks == 0`），且防守人**不**处于篮筐侧绕过区（`(def.x - scr.x) * attack_dir < 0.35`）、沿朝向掩护体法线存在正接近速度（`approach_speed > 0.15 m/s`）且 $q_{\text{angle}} \ge 0.45$ 时，单次写入 `contact_recovery_ticks = (2.0 + (2.0 * q_angle).round()).clamp(2.0, 4.0) as u8`（区间 `2..=4`），防止持续贴靠周期性自刷新。

### 4.3 基于公开观测的 `ObservedPnrCoverage` 推断

仅输入持球人 $\vec{h}$、掩护人 $\vec{s}$ 及场上公开防守人运动学与公开体测属性（最多 5 人），当掩护间距 $\|\vec{s}-\vec{h}\| \in [0.60, 4.80]\text{m}$ 时，按以下公开几何判据分类：

1. **`HedgeOrBlitz`**：满足双人夹击持球人（`d_h <= 1.85 && (d_s > 1.05 || d_h <= d_s + 0.60)` 的防守人数 $\ge 2$）；或最近追防人 $d_{h,1} \le 2.35\text{m}$ 且存在第二名防守人上提至掩护水平线以上（沿进攻方向深度 $\text{depth} = (x_d - s_x)\cdot\text{dir} \le 0.30\text{m}$、$d_h \le 2.35\text{m}$ 且满足 `d_s > 0.95 || d_h <= 1.85`）。
2. **`Under`**：最近追防人位于掩护体篮筐侧下方（$(d_x - s_x)\cdot\text{dir} \ge 0.25\text{m}$ 或距篮筐比掩护人更近 $\ge 0.35\text{m}$），且与持球人留出投篮间距 $d_{h,1} \ge 1.45\text{m}$（或 $d_{h,1} \ge 1.25\text{m}$ 且沿朝篮筐方向滑步速度 $> 0.8\text{m/s}$）。
3. **`Switch`**：最近防守人 $d_{h,1} \le 2.15\text{m}$、无深沉退护框（`!has_deep_drop`）、存在另一名防守人覆盖掩护人（`near_screen_count >= 1` 或第二近防守人距掩护人 $\le 2.40\text{m}$），且满足以下任一公开特征：(a) 最近防守人与持球人存在显著公开体型/速度错位（$|\Delta H| \ge 9\text{cm}$ 或综合速度横移差 $\ge 10$ 点）；(b) 持球人与掩护人间距 $\ge 2.05\text{m}$。
4. **`Drop`**：存在第二名防守人沉退于掩护后方护框纵深（$\text{depth} \in [1.45, 4.60]\text{m}$ 且横向偏离掩护 $\le 2.60\text{m}$）。
5. **`FightOver`**：存在活跃掩护且追防人紧贴上方绕行（$d_{h,1} \le 1.85\text{m}$），未落入上述四类。

### 4.4 进攻 2v2 单一归口评分（零双重计分）与掩护人拆出

所有 2v2 挡拆评分修正统一由 `evaluate_pnr_2v2_read` 产出单一结构 `Pnr2v2Read { shoot_bonus, drive_bonus, pocket_pass_bonus, roller_advantage_m, switch_mismatch_score }`：

- **`Shoot`**：
  - `Under`：窗口清晰时 `0.30 + 0.20 * shoot_skill`（即 `+0.30..+0.50`），否则 `0.10 * shoot_skill`；
  - `Drop`：窗口清晰时抛投区 `0.26 + 0.14 * shoot_skill`（`+0.26..+0.40`），其余区 `0.22 + 0.18 * shoot_skill`（`+0.22..+0.40`）；
  - `HedgeOrBlitz`：`-0.14`；
  - `Switch`：大打小（`big_vs_small > 0.15 && projected_c_geom < 0.42`）时 `0.18 * big_vs_small`；
  - `FightOver`：窗口清晰时 `0.12 * shoot_skill`。
  - **去重**：与非 PnR 的 `quick_look` 奖励取 `.max()`；在 `Switch` 覆盖下与 `ctx.switch_iso_shot_bonus` 取 `.max()` 杜绝叠加。
- **`Drive`**：
  - `Under`：`+0.05`；
  - `Drop`：`0.22 + 0.10 * q_angle`（`+0.22..+0.32`）；
  - `HedgeOrBlitz`：`-0.18`；
  - `Switch`：`0.18 + 0.26 * small_vs_big`（`+0.18..+0.44`）；
  - `FightOver`：`0.14 + 0.18 * q_angle`（`+0.14..+0.32`）。
  - **去重**：替代旧 `screen_adv` 与 `screen_drive_attack`；在 `Switch` 覆盖下与同源外线错位项 `mm.perimeter_drive_edge` 及 `ctx.switch_iso_drive_bonus` 取 `.max()` 杜绝叠加。
- **`Pass`（给掩护人/顺下人）**：
  - `HedgeOrBlitz`：`roller_advantage_m > 0.15` 时 `0.44 + 0.20 * roller_open_factor`（`+0.44..+0.64`），否则 `+0.24`；
  - `Switch`：`0.24 * screener_size_edge + 0.10 * roller_open_factor`；
  - `Drop`：`0.18 * roller_open_factor`；`FightOver`：`0.14 * roller_open_factor`；`Under`：`0.10 * roller_open_factor`。
  - **去重**：与旧顺下传球加分（`0.38`）取 `.max()`，完全移除对私有 `active_pnr_cov` 的读取。
- **掩护人拆出（Roll / Short-Roll / Pop / Switch-Seal）**：`compute_screener_release_target` 基于 `ObservedPnrCoverage`、公开射程与油漆区拥挤度自动选择：`HedgeOrBlitz` → 短顺下口袋点（距筐 `4.35m` 罚球线附近）；`Drop` 且 `three_point >= 76` → 外弹三分线（距筐 `7.45m`）；`Switch` 且体型优势 $\ge 8\text{cm}$ → 低位卡位要球；其余 → 持球人突破反侧弧线顺下。

## 5. 输出定义

- **纯机制计算输出（`crates/hoops-core/src/tactics/pnr_2v2.rs`）**：
  - `ObservedPnrCoverage { None, Drop, Under, HedgeOrBlitz, Switch, FightOver }`
  - `PnrScreenGeometry { anchor_xy, blocking_normal, ideal_facing_rad, shoulder_rub_xy, angle_quality }`
  - `Pnr2v2Read { observed_coverage, screener_roster, screen_angle_quality, roller_advantage_m, roller_advantage_cm, switch_mismatch_score, shoot_bonus, drive_bonus, pocket_pass_bonus }`
- **零破坏线缆/检查点兼容**：不新增 `GameState` 或 `EngineIntentState` 持久化字段，完全复用既有状态与公开物理观测，`INT1`/`INT2` 与 `HSC3 v3..v6` 100% 向后兼容。
- **五段诊断探针扩展（`decision_diagnostic_probe.rs` & `hoops-cli diagnose`）**：
  - `DiagnosticPerceptionStage` 新增 `observed_pnr_coverage: String`、`pnr_screen_angle_quality: f64`、`pnr_roller_advantage_cm: i16`。
  - 探针关闭时仅在栈上传输 `Copy` 枚举与标量，零堆分配，开关 `rolling_hash` 逐 bit 一致。

## 6. 明确禁止的实现方式

- 禁止修改 `configs/tunables/default_v1.toml`。
- 禁止任何进攻侧代码或 `tactics::pnr_2v2` 读取对方私有 `defense_plans`、教练 `pnr_coverage` 枚举或私有对位表。
- 禁止 L1 物理层（`screens.rs`、`kinematics.rs`）读取 L3 `DefensiveIntent` 或其他认知私有状态。
- 禁止在 `Shoot` / `Drive` / `Pass` 中叠加新旧两套 PnR 奖励导致双重计分，禁止污染共享 `ctx.c_geom` 或在无球切入人上误写 `contact_recovery_ticks`。
- 禁止为特定球队、战术名或球员 ID 写特判；禁止热路径堆分配或使用 `HashMap` / 非确定性浮点。
- 禁止修改顶层 `docs/*.md`（防止触发 `verify_docs.mjs` 字节上限）。

## 7. 验收测试与反事实矩阵（G2 配对反事实测试）

测试文件 `crates/hoops-core/tests/phase3_2v2_pnr.rs` 覆盖 5 组严格单变量正反配对（paired A/B）反事实测试：

1. **对照 1（掩护角度与追防绕行：正确封堵法线 vs 偏斜无效角度）**：同 seed、同初始持球人与追防人，仅改变掩护人站位/朝向（正确封堵追防切线 vs 偏斜侧方），验证正确角度组 `pnr_screen_angle_quality` 显著更高，并在 10 拍完整引擎推演中产生更高的掩护接触恢复或更大的持球人突破分离位移。
2. **对照 2（Under vs Over 追防路线与多拍出手闭环）**：固定持球人与掩护人，仅改变追防人位置/速度（绕下 Under 留出掩护上方投篮空间 vs 紧贴绕上 Over 封锁投篮），验证进攻方仅凭公开物理状态观测到 `Under` vs 非 `Under`、`shot_window_clear` 与干拔 `Shoot` 评分显著抬升，并在 10 拍完整引擎推演中验证 Under 组实际触发干拔 `Shoot`、Over 组转向 `Drive`/`Pass`。
3. **对照 3（Drop vs Hedge/Blitz 大个站位、顺下优势与多拍短顺下闭环）**：固定外线持球人、追防人与掩护人，仅改变大个防守人站位（沉退护框 Drop vs 上提高延误/夹击 Hedge/Blitz），验证 Drop 与 Hedge/Blitz 覆盖识别与口袋传球 `Pass(slot=4)` 评分显著分化、`compute_screener_release_target` 短顺下 vs 外弹分化，并在 8 拍 `RollToRim` 完整引擎推演中验证 Hedge/Blitz 组 `pnr_roller_advantage_cm` 更大、掩护人真实向短顺下口袋推进且口袋传球评分显著领先。
4. **对照 4（Switch 错位识别与公开信息边界硬证）**：
   - (a) 大个换防外线持球人 vs 原对位未换防（完全相同坐标仅互换防守人），验证进攻方仅凭公开位置与公开身高/速度属性识别出 `Switch` 并显著抬升突破评分；
   - (b) **信息边界硬证**：通过 `DefenseTarget` 保持防守人公开坐标完全一致，穷举篡改防守私有 `pnr_rules`（`Drop`/`Blitz`/`Switch`/`Ice`）及经 `SetDefensiveGameplan` 篡改私有 `defense_plans[1].matchups()` 对位表，断言进攻方 `observed_pnr_coverage`、`pnr_screen_angle_quality`、`pnr_roller_advantage_cm`、全部候选动作评分与最终动作选择**逐 bit 完全一致**。
5. **对照 5（确定性、探针零副作用 & `INT1` + `HSC3 v5/v6` 兼容回归）**：400 拍实时推演验证探针开关逐 tick `rolling_hash` 逐 bit 一致，以及历史 `INT1` 与 `HSC3 v5`/`v6` 检查点往返解码与恢复后 30 拍逐 bit 一致。

## 8. 对后续阶段接口

- **对 Phase 4（协防轮转与突破分球）**：当 2v2 挡拆经由 Drop 突破、Switch 小打大或 Hedge 短顺下口袋传球吸引底角/弱侧低位协防（Low-Man Tag）时，Phase 3 产出的 `ObservedPnrCoverage` 与 `pnr_roller_advantage_cm` 为 Phase 4 的“短顺下 4 打 3 二次传导（skip pass / corner kick-out）”提供直接空间前因。
- **对统计校准阶段**：`observed_pnr_coverage`、`pnr_screen_angle_quality` 与 `pnr_roller_advantage_cm` 已接入五段诊断探针与 JSON 导出，后续可在不改动机制代码的前提下，基于不同覆盖下的干拔三分、抛投与口袋传球分布进行系统调参。
