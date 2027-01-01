# Phase 5 机制设计：5v5 球队身份、攻防体系与轮换风格涌现

## 1. 篮球问题定义

在冻结的 4 支典型风格球队（`boston_five_out`、`mile_high_hub`、`bay_motion_split`、`twin_towers_grit`）基线勘察与跨风格对阵诊断（HEAD `1b1fa30`）中，引擎虽已具备完整的 L4 球队战术配置（`pace`、`transition_push`、`default_spacing`、`play_weights`、`primary_handlers`、`orb_crash_count`、`defensive_gameplan_id`、`rotation_script`），但在 L4 → L3 的传导链条上存在四类核心同质化病灶：

- **进攻体系策略参数在 L3 严重失消费或被固定常数淹没**：
  - `active_pace` 仅在 `offense_scoring.rs` 中微调一次 `pace_inv`，未传导至转换推进、早攻节奏与无球流动；
  - `transition_push` 仅通过 `execution_hooks::transition_window_ticks` 中极粗粒度的 `>= 45` 门槛（4 支冻结球队全部为 `46..72` 悉数越过），在 `offense_scoring.rs` 中转换突分与推反击加成被写死为常数（`+0.35` / `+0.26`）；
  - `default_spacing` 仅在 `offense_kinematics.rs` 提供 `±4%` 锚点微调，在 `offball_intent.rs` 与 `offense_scoring.rs` 中完全未被消费；
  - `offball_intent.rs` 的 `score_offball_candidates` 对全部球队使用同一套固定基础分（`SpaceToCorner=0.42`、`SpaceToWing=0.40`、`SpaceToDunker=0.36`、`CutToRim=0.40`、`BackdoorCut=0.38`），导致 5-Out 空间队、Motion 传切队、高位策应 Hub 队与双塔低位队在无球跑位与战术打断后的自由进攻阶段趋同；基线 `boston_five_out vs bay_motion_split (s101)` 中 `bay_motion_split` 的 3PA% 仅 `30.6%`，甚至低于 `twin_towers_grit`（`34.0%`）与 `mile_high_hub`（`34.5%`）。
- **防守体系身份在 `defense_intent.rs` 中完全脱节**：
  - `defense_intent.rs::score_defense_candidates` 未读取球队 `CompiledDefenseGameplan` 中的 `base_scheme`、`help_shrink_level` 与 `switch_max_height_diff_cm`。无论球队采用无限换防（`switch_all`，`base_scheme=1, help_shrink=42`）、沉退护框（`drop_base`，`base_scheme=0, help_shrink=55`）还是激进夹击收缩（`blitz_heavy`，`base_scheme=2, help_shrink=72`），5 名防守人在挡拆应对（`CallSwitch` vs `GoUnderScreen` vs `BlitzTrap`）、持球施压（`TightPressure` vs `SagContain`）与无球协防（`StayHome` vs `HelpRotate`）上均按同一常数评分，削弱了不同防守哲学对同一进攻队的差异化压制。
- **关键球（Clutch）核心收官层级与主力回归机制断裂**：
  - Q4 末段胶着比分（最后 5 分钟且分差 $\le 8$ 分）时，进攻端未基于己方场上球员公开属性建立关键球核心发起与收官层级，`preferred_handler_pos` 与 `offense_scoring.rs` 无法自然引导角色球员将球交由己方核心主导收官（同时保留大空位直投/传导）；
  - `rotation/mod.rs` 仅在 `defense_strategy.closing_lineup_ranks` 显式配置（4 队中仅 `mile_high_hub` 配置）且 `game_clock_ds <= 1200` 时触发收官阵容，且受 `rotation_sub_in_stamina` 高阈值阻挡，导致其他球队主力在 Q4 关键 5 分钟可能无法及时回归收官。
- **五段诊断探针缺少 5v5 球队身份与关键球层级可观测量**：
  - `DiagnosticPerceptionStage` 尚未记录 `team_identity_profile` 与 `clutch_hierarchy_active`，无法在 `hoops-cli diagnose` 中直接追踪球队体系与关键球收官机制是否生效。

Phase 5 仅在纯机制层（纯战术模块 `tactics::team_identity_5v5` + L4 轮换/控球发起 + L3 攻防认知 + 只读探针）建立通用的 5v5 球队身份涌现链路，**零修改 `configs/tunables/default_v1.toml`，严禁任何硬编码球队名特判**。

## 2. 因果关系

1. **通用结构化进攻体系身份涌现（零硬编码球队名）**：
   - 纯模块 `tactics::team_identity_5v5` 仅依据己方 L4 战术参数（`active_pace`、`transition_push`、`default_spacing`、`orb_crash_count`、`play_weights` 的战术族权重分布）与己方在场球员公开属性结构（空间射手数量、高大内线/低位背打点、高位策应中枢大个），推导出连续体系亲和度（`five_out_affinity`、`motion_affinity`、`post_hub_affinity`、`grit_paint_affinity`）与简明身份标签 `TeamIdentityProfile`（`five_out` / `motion` / `post_hub` / `grit_paint` / `balanced`）。
   - **转换与节奏分化**：高 `transition_push` / 高 `active_pace` 球队在合法转换窗口（`in_transition`）内获得更高的推进突破与前插传球倾向、并缩短阵地早攻观望耐心；慢节奏阵地队则稳落半场执行战术。
   - **半场空间与终结层级分化**：
     - `FiveOut` / 高 `default_spacing` 体系：在 `offball_intent.rs` 强化外线底角/侧翼拉空间、抑制非必要蹲坑（`SpaceToDunker`），在 `offense_scoring.rs` 放大干净空位三分出手机会与突分外弹价值；
     - `GritPaint` / 低 `default_spacing` + 高 `post_iso` / 高 `orb_crash_count` 体系：在 `offball_intent.rs` 强化内线 Dunker Spot 落位与冲抢前场篮板（`CrashOffensiveGlass`），在 `offense_scoring.rs` 放大低位错位喂球（`post_feed_bias`）与篮下强攻偏好；
     - `PostHub` 体系：在 `offense_scoring.rs` 放大向肘区/高位策应中枢大个（高 `PassVision + PostControl`）的发牌入口传球，并放大中枢大个持球后向空切队友的分球奖励；
     - `Motion` 体系：在 `offball_intent.rs` 显著抬升无球空切（`CutToRim`）与反跑（`BackdoorCut`）活跃度，在 `offense_scoring.rs` 抬升对活跃空切队友的传球与连续无球传导评分。
2. **关键球（Clutch）核心收官层级与轮换联动**：
   - 当比赛进入关键球窗口（`quarter >= 4 && game_clock_ds <= 3000 && |own_score - opp_score| <= 8`）时，仅依据己方场上球员公开属性（`Clutch`、`BallHandle`、`ShotSelectionIq`、`max(ThreePoint, Layup)`、`PassVision`、`PostControl`）计算每名球员的 `closer_score`，确定场上主收官核心 `primary_closer_slot`：
     - 发球与回合发起（`preferred_handler_pos`）优先交由场上关键球核心；
     - 半场决策中，若当前持球人非主核心且自身无大空位终结窗口，主核心处于可接球的前场干净传球通道时获得温和的“交球给核心发起”加成，绝不破坏大空位上篮或空位三分；主核心持球时获得克制的自主终结信心，避免盲目甩锅；
     - L4 轮换引擎（`rotation/mod.rs`）在关键球窗口激活主力收官回归（尊重已配置的 `closing_lineup_ranks`；未配置时自动以公开属性选出主力收官五人），在严格遵守 `P0` stint lock、`P1` 强制换下、`stagger_groups` 与 FIBA 规则的前提下适度放宽关键球回场体能下限，避免核心在最后 5 分钟因普通体能阈值滞留板凳或产生换人抖动。
3. **防守体系全队一致执行（L4 Gameplan → L3 Defense Intent）**：
   - 纯函数 `evaluate_defensive_identity_modulation` 将己方 `CompiledDefenseGameplan` 的 `base_scheme`、`help_shrink_level` 与 `switch_max_height_diff_cm` 映射为有界评分调制并注入 `defense_intent.rs::score_defense_candidates`：
     - 无限换防（`base_scheme == 1`）抬升挡拆 `CallSwitch` 与外线 `TightPressure`/`StayHome`/`DenyPass`，抑制不必要协防放空射手；
     - 沉退护框（`base_scheme == 0`）抬升 `SagContain`/`GoUnderScreen` 与护框协防倾向；
     - 激进夹击（`base_scheme == 2`）抬升 `BlitzTrap`/`HedgeAndRecover` 与高收缩协防轮转；
     - `help_shrink_level` 连续调节无球 `HelpRotate`/`StuntAndRecover` 与 `StayHome` 之间的权衡，与 `defense.rs` 的二层下沉保持哲学一致。

## 3. 输入与信息边界

- **严格公开信息边界（核心铁律）**：
  - 新建纯模块 `crates/hoops-core/src/tactics/team_identity_5v5.rs` 与全部进攻侧调用点（`offense.rs`、`offense_scoring.rs`、`offense_possession.rs`、`offball_intent.rs`）**绝对禁止**读取对方私有 `defense_plans`、`matchups`、`defense_intents`、`xout_timer_ds` 或未来 RNG。
  - 进攻体系评估与关键球核心评估**仅**读取己方 L4 战术配置、己方在场球员公开属性、比分/节次/剩余时间及公开场上坐标与传球视野；篡改对手私有 `defense_plans`（含 `pnr_rules` 与 `matchups`）而不改变公开位置时，进攻端 5v5 体系评估、关键球评估、候选评分（`to_bits()`）与最终决策**逐 bit 完全不变**。
- **防守侧信息边界**：`defense_intent.rs` 仅读取己方 `CompiledDefenseGameplan`（`self.defenses` + `self.state.defense_plans[def_idx]`）与公开球场状态，不读取对方私有战术意图。
- **零硬编码球队名与零线缆破坏**：所有函数不接受 `team_id` / 球队名称字符串；不新增 `GameState` 或 `EngineIntentState` 持久化字段，`INT1`/`INT2` 与 `HSC3 v5/v6` 100% 向后兼容；探针关闭时 0 堆分配。

## 4. 数学与算法模型

全部纯数学模型实现于零分配、确定性（`libm`）模块 `crates/hoops-core/src/tactics/team_identity_5v5.rs`。

### 4.1 进攻体系亲和度与标签推导

对己方战术参数归一化：
$$f_{\text{pace}} = \operatorname{clamp}\!\left(\frac{\text{pace} - 50}{50}, -1, 1\right), \quad f_{\text{trans}} = \operatorname{clamp}\!\left(\frac{\text{transition\_push} - 50}{50}, -1, 1\right), \quad f_{\text{space}} = \operatorname{clamp}\!\left(\frac{\text{default\_spacing} - 75}{15}, -1, 1\right)$$

将己方 `play_weights` 按通用战术结构归类并归一化得到权重占比 $w_{\text{five\_out}}, w_{\text{motion}}, w_{\text{hub}}, w_{\text{post}} \in [0, 1]$，结合己方在场 5 人公开属性统计：空间射手比例 $r_{\text{spacer}} = \operatorname{clamp}(n_{\text{spacer}} / \max(n_{\text{active}}, 1), 0, 1)$（`ThreePoint >= 78`）、内线低位大个比例 $r_{\text{post\_big}} = \operatorname{clamp}(n_{\text{post\_big}} / 2, 0, 1)$（`height_cm >= 206.0 && (PostControl >= 70 || CloseTouch >= 80 || Dunk >= 82)`）、高位策应中枢存在度 $r_{\text{hub\_big}} \in \{0, 1\}$（场上存在满足 `height_cm >= 205.0 && PassVision >= 84 && PostControl >= 74` 的球员时为 `1`）以及冲板系数 $r_{\text{orb}} = \operatorname{clamp}((\text{orb\_crash\_count} - 1) / 2, 0, 1)$：

- $A_{\text{five\_out}} = \operatorname{clamp}(0.45\,w_{\text{five\_out}} + 0.30\,\max(f_{\text{space}}, 0) + 0.25\,r_{\text{spacer}} - 0.25\,w_{\text{post}}, 0, 1)$
- $A_{\text{motion}} = \operatorname{clamp}(0.55\,w_{\text{motion}} + 0.20\,\max(f_{\text{pace}}, 0) + 0.15\,\max(f_{\text{trans}}, 0) + 0.10\,\max(f_{\text{space}}, 0), 0, 1)$
- $A_{\text{post\_hub}} = \operatorname{clamp}(0.60\,w_{\text{hub}} + 0.40\,r_{\text{hub\_big}}, 0, 1)$
- $A_{\text{grit\_paint}} = \operatorname{clamp}(0.45\,w_{\text{post}} + 0.25\,\max(-f_{\text{space}}, 0) + 0.15\,r_{\text{orb}} + 0.15\,r_{\text{post\_big}}, 0, 1)$

按 `FiveOut → Motion → PostHub → GritPaint` 确定性顺序比较，当且仅当亲和度严格大于当前最优值 $+ 10^{-6}$（初值 `0.36`）时更新为对应 `TeamIdentityProfile`，否则归类为 `Balanced`。

### 4.2 进攻体系有界调制量

所有调制量严格有界，保证不压过 Phase 1–4 物理/几何主信号：
- 转换推反击加成：$B_{\text{trans}} = \operatorname{clamp}(0.12\,f_{\text{trans}} + 0.06\,f_{\text{pace}}, -0.14, 0.20)$
- 早攻节奏耐心修正：$\Delta_{\text{patience}} = \operatorname{clamp}(-0.10\,f_{\text{pace}} - 0.04\,f_{\text{trans}}, -0.14, 0.16)$
- 干净空位三分偏好：$\Delta_{3\text{pt}} = \operatorname{clamp}(0.12\,A_{\text{five\_out}} + 0.04\,A_{\text{motion}} - 0.10\,A_{\text{grit\_paint}}, -0.10, 0.14)$
- 低位/内线喂球偏好：$B_{\text{post\_feed}} = \operatorname{clamp}(0.20\,A_{\text{grit\_paint}} + 0.08\,A_{\text{post\_hub}}, 0, 0.24)$
- 高位策应中枢入口/发牌偏好：$B_{\text{hub}} = \operatorname{clamp}(0.22\,A_{\text{post\_hub}}, 0, 0.22)$
- 无球空切传球偏好：$B_{\text{cut\_pass}} = \operatorname{clamp}(0.16\,A_{\text{motion}} + 0.12\,A_{\text{post\_hub}}, 0, 0.20)$
- 无球意图调制（`offball_intent.rs`）：
  - 外线拉空间 $\Delta_{\text{space}} = \operatorname{clamp}(0.12\,A_{\text{five\_out}} + 0.05\,A_{\text{motion}} - 0.08\,A_{\text{grit\_paint}}, -0.10, 0.14)$
  - 篮下 Dunker Spot $\Delta_{\text{dunker}} = \operatorname{clamp}(0.16\,A_{\text{grit\_paint}} - 0.12\,A_{\text{five\_out}}, -0.14, 0.18)$
  - 无球空切/反跑活跃度 $\Delta_{\text{cut}} = \operatorname{clamp}(0.16\,A_{\text{motion}} + 0.10\,A_{\text{post\_hub}} - 0.05\,A_{\text{grit\_paint}}, -0.08, 0.18)$
  - 冲抢前板 vs 退防 $\Delta_{\text{orb}} = \operatorname{clamp}(0.12\,r_{\text{orb}} - 0.06\,\max(f_{\text{trans}}, 0), -0.08, 0.14)$

### 4.3 关键球（Clutch）收官核心评分

关键球窗口判定：`quarter >= 4 && game_clock_ds <= 3000 && |own_score - opp_score| <= 8`。
对己方场上每名球员 $i$ 计算公开收官核心评分：
$$C_i = 0.30\,\text{Clutch}_i + 0.22\,\text{BallHandle}_i + 0.16\,\text{ShotSelectionIq}_i + 0.14\,\max(\text{ThreePoint}_i, \text{Layup}_i) + 0.10\,\text{PassVision}_i + 0.08\,\text{PostControl}_i$$
其中各项属性均除以 `99.0` 归一化至 $[0, 1]$。取最大 $C_i$ 为主核心 `primary_closer_slot`，并记核心领先幅度 $m = \max(C_{\text{best}} - C_{\text{second}}, 0)$。在关键球窗口下（均施加几何空位/包夹门控，绝不破坏大空位直投或诱发盲目强突）：
- **投篮调制（`offense_scoring.rs`）**：主核心面对干净/中等干扰窗口（`shoot_c_geom < 0.36`）获得 $\operatorname{clamp}(0.06 + 0.32\,m, 0.06, 0.14)$；非核心在进攻时钟充裕（`sc_ds > 50`）且存在明显干扰（`shoot_c_geom >= 0.20`）时施加 $-0.10$ 强投抑制（大空位 `shoot_c_geom < 0.20` 不受抑制）。
- **交球给核心发起（`offense_scoring.rs`）**：非核心持球且进攻时钟 `sc_ds > 35`、自身无大空位直投窗口（`c_geom >= 0.18`）时，向主核心的干净传球（`target_c < 0.36`）获得 $B_{\text{closer\_feed}} = \operatorname{clamp}(0.14 + 0.40\,m, 0.14, 0.28)$。
- **核心自主突破（`offense_scoring.rs`）**：主核心在前场沿主走廊（`corridor <= 2`）且未遭严密包夹（`c_geom < 0.55`）时获得 $B_{\text{closer\_drive}} = \operatorname{clamp}(0.08 + 0.30\,m, 0.08, 0.18)$。
- **L4 关键球收官轮换（`rotation/mod.rs`）**：当 `closing_window_active && derived_closing_ranks.is_some()` 时，收官五人逻辑**前置并唯一主导 P4 换人（跳过 `rotation_script`）**，消除与替补段脚本的换人拉锯，同时经 `is_player_eligible_for_sub_in` 严格拦截 6 犯离场与驱逐球员。

### 4.4 防守体系调制模型

由己方防守配置 `(base_scheme, help_shrink_level, switch_max_height_diff_cm)`（`0`=Drop/Base、`1`=Switch-All、`2`=Blitz-Heavy、`3`=Zone）定义连续收缩因子 $h = \operatorname{clamp}((\text{help\_shrink\_level} - 50) / 50, -1, 1)$ 与换防高度容差因子 $s_h = \operatorname{clamp}((\text{switch\_max\_height\_diff\_cm} - 12) / 12, -0.5, 1)$：
- `switch_bias`：$\operatorname{clamp}(\text{base}, -0.14, 0.28)$，其中 `base_scheme == 1` 为 $+0.20 + 0.06\,s_h$、`2` 为 $-0.06$、`3`（Zone）为 $-0.10$、`0`/默认 为 $-0.08$；
- `drop_contain_bias`：$\operatorname{clamp}(\text{base}, -0.16, 0.20)$，其中 `base_scheme == 0`/默认 为 $+0.16$、`1` 为 $-0.10$、`2` 为 $-0.12$、`3`（Zone）为 $+0.10$；
- `blitz_hedge_bias`：$\operatorname{clamp}(\text{base}, -0.14, 0.28)$，其中 `base_scheme == 2` 为 $+0.24$、`1` 为 $-0.04$、`3`（Zone）为 $-0.08$、`0`/默认 为 $-0.08$；
- `tight_perimeter_bias`：$\operatorname{clamp}(\text{tight\_base} - 0.06\,h, -0.14, 0.22)$，其中 `tight_base` 在 `base_scheme == 1` 为 $+0.14$、`2` 为 $+0.04$、`3`（Zone）为 $-0.08$、`0`/默认 为 $0.0$；
- `help_rotate_bias`：$\operatorname{clamp}(0.20\,h + \text{help\_scheme\_offset}, -0.22, 0.24)$，其中 `help_scheme_offset` 在 `base_scheme == 1` 为 $-0.06$、`2` 为 $+0.06$、`3`（Zone）为 $+0.10$、`0`/默认 为 $0.0$。

## 5. 输出定义

- **纯机制模块（`crates/hoops-core/src/tactics/team_identity_5v5.rs`）**：
  - `TeamIdentityProfile`（`FiveOut`、`Motion`、`PostHub`、`GritPaint`、`Balanced`，含 `as_str()`）
  - `OffensiveIdentityModulation`、`OffBallIdentityModulation`、`ClutchHierarchyRead`、`DefensiveIdentityModulation`
  - 纯函数：`evaluate_offensive_identity(...)`、`evaluate_clutch_hierarchy(...)`、`evaluate_defensive_identity_modulation(...)`、`compute_closer_score(...)`
- **零破坏线缆/检查点兼容**：不修改 `GameState` 或 `EngineIntentState` 持久化布局，`INT1`/`INT2` 与 `HSC3 v5/v6` 100% 向后兼容。
- **五段诊断探针扩展（`decision_diagnostic_probe.rs` & `hoops-cli diagnose`）**：
  - `DiagnosticPerceptionStage` 新增 `team_identity_profile: String` 与 `clutch_hierarchy_active: bool`，覆盖 `offense.rs` 全部 `HandlerDiagnosticSnapshot` 分支并在 `hoops-cli diagnose` 文本与 JSON 中输出。

## 6. 明确禁止的实现方式

- 禁止修改 `configs/tunables/default_v1.toml`。
- 禁止任何基于 `team_id` / 球队名 / 球员名的硬编码特判（如 `if team_name == "boston"`）。
- 禁止进攻侧或 `team_identity_5v5.rs` 读取对方私有 `defense_plans`、`matchups`、`defense_intents` 或 `xout_timer_ds`。
- 禁止关键球收官机制绕过 `P0` stint lock、`P1` 强制换下、`stagger_groups` 或 FIBA 重入锁，禁止在关键球强迫球员放弃大空位上篮/空位三分。
- 禁止修改顶层 `docs/*.md`；禁止热路径堆分配、`HashMap` 或非确定性浮点。

## 7. 验收测试与反事实矩阵（G2 配对反事实测试）

测试文件 `crates/hoops-core/tests/phase5_5v5_team_identity.rs` 覆盖 5 组严格控制变量正反配对（paired A/B）且含多拍/整节完整引擎推演的反事实测试：

1. **对照 1（进攻体系风格分化）**：同对手同 seed 下，5-Out 外扩体系 vs 内线双塔沉稳体系（均仅通过结构化 L4 战术参数/冻结配置驱动），验证完整多回合推演中 3PA 占比与内线喂球/篮下分布出现显著、方向正确的可复现分化，且探针正确反映 `team_identity_profile`（`five_out` vs `grit_paint`）。
2. **对照 2（防守体系身份因果）**：面对完全相同的进攻队与相同 seed，固定 `pnr_rules`、仅切换 `base_scheme` + `help_shrink_level`（`Switch` vs `Drop` vs `Blitz`），在完整多回合推演中统计防守端 `DefensiveIntent` 分布，分别独立断言 `Switch`（`CallSwitch`/`StayHome`/`TightPressure`）、`Drop`（`SagContain`/`GoUnderScreen`）与 `Blitz`（`BlitzTrap`/`HedgeAndRecover`/`HelpRotate`）各自呈现方向正确的显著分化。
3. **对照 3（无球传切 Motion & 高位 Hub 体系因果）**：仅提高己方 `motion` / 无球切入与高位策应倾向 vs 静态低传切体系，验证无球空切活跃度（`CutToRim`/`BackdoorCut`）与空切/策应传导评分显著提升，且不破坏 Phase 1–4 机制。
4. **对照 4（关键球 Clutch 收官机制 & 公开信息边界硬证）**：
   - Part A：Q4 末段胶着比分（Clutch）vs Q1 大比分差，验证关键球窗口下探针 `clutch_hierarchy_active == true`、主力收官轮换正确触发；同时验证携带 `3600..1200` 替补 `rotation_script` 时关键球窗口不会将主力核心换下，且 6 犯离场（`foul_out_seq.is_some()`）或驱逐（`ejected == true`）的主力绝不会被换回场上；
   - Part B：保持防守人公开位置与速度完全一致，同步篡改对手私有 `defense_plans`（含 `base_scheme`、`help_shrink_level`、`pnr_rules[*].coverage` 与 `matchups`），断言进攻端 `team_identity_profile`、`clutch_hierarchy_active`、全部候选评分（`to_bits()`）与最终决策**逐 bit 完全不变**。
5. **对照 5（确定性、探针零副作用 & `INT1`/`HSC3 v5/v6` 兼容回归）**：多拍完整引擎推演验证探针开关逐 tick `rolling_hash` 逐 bit 一致，以及当前快照与历史 `INT1` 快照经 `from_checkpoint_snapshot` 恢复后多拍确定性续跑与 `HSC3 v5`/`v6` 兼容解码。

## 8. 对后续阶段接口

- **对宏观统计校准阶段（G3 Calibration）**：4 支冻结球队的 5v5 体系分化、防守哲学一致执行与关键球收官层级已完全打通并接入 `hoops-cli diagnose`（文本 + JSON），后续可在零修改机制代码的前提下，基于跨风格对阵的 Pace、3PA%、篮下占比、AST% 与关键球使用率开展系统 C 类权重校准。
- **对未来教练 AI / 策略外部化（Policy Provider）**：`team_identity_5v5` 提供的纯函数接口与结构化调制量可直接作为 L4 教练策略与外部 AI 决策观测的高层战术摘要。
