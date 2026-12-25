# Phase 6：NBA 宏观统计校准与 G3 `--strict` 验收台账（Round 2 终版）

- **基线提交**：`8099211`（分支 `decision_emergence`，Phase 0–5 纯机制已全部合入）
- **校准对象**：`configs/tunables/default_v1.toml`（仅修改 **11 项纯 C 类参数**；**0 项** A 类世界常数、**0 项** B 类物理/几何参数、**0 项** D 类球队身份配置改动、**0 行**仿真机制代码改动）
- **盲检纪律**：全部调参与微观健康度诊断严格限定于 `dev` / `regression` / `validation` 及非 holdout 种子（`4001..4005`）；参数完全冻结后，仅执行**唯一一次** `--dataset holdout --games 6 --strict` 盲检验收并如实记录结果。
- **复现命令说明**：`hoops-cli calibrate` 内部按 `eval_games = games.max(presets.len())` 执行（`dev`/`regression` 预设 2/4 场，`validation`/`holdout` 预设 6 场完整单循环），因此 `validation` 与 `holdout` 统一标注 `--games 6` 以与实际运行场次一致。

---

## 1. 基线（`8099211`）vs Round 2 校准后全量指标对照

复现命令（`exp_id = 11`，`league = nba_2023_24`）：
- `./target/release/hoops-cli calibrate --dataset dev --games 4 --strict`
- `./target/release/hoops-cli calibrate --dataset regression --games 4 --strict`
- `./target/release/hoops-cli calibrate --dataset validation --games 6 --strict`
- `./target/release/hoops-cli calibrate --dataset holdout --games 6 --strict`（参数冻结后唯一一次盲检）

| 指标 | NBA G3 目标区间 | `dev` (4g) 基线 → 校准后 | `regression` (4g) 基线 → 校准后 | `validation` (6g) 基线 → 校准后 | `holdout` (6g) 一次性盲检 |
| :--- | :---: | :---: | :---: | :---: | :---: |
| `avg_total_ppg` | `[110.0, 118.0]` | 125.50 → **110.25** | 136.50 → **114.62** | 128.08 → **112.00** | **111.42** |
| `pace_per_48` | `[96.0, 102.0]` | 112.48 → **98.18** | 116.36 → **100.05** | 112.42 → **101.18** | **99.41** |
| `ortg` | `[96.0, 130.0]` | 111.70 → **112.03** | 117.20 → **114.72** | 114.48 → **110.37** | **111.55** |
| `efg_pct` | `[0.520, 0.570]` | 0.5568 → **0.5428** | 0.5878 → **0.5620** | 0.5704 → **0.5327** | **0.5391** |
| `avg_tpa_share` | `[0.360, 0.440]` | 0.4695 → **0.4236** | 0.5004 → **0.4058** | 0.4844 → **0.4053** | **0.3951** |
| `avg_fta_per_fga` | `[0.230, 0.300]` | 0.3246 → **0.2335** | 0.3004 → **0.2484** | 0.2761 → **0.2467** | **0.2730** |
| `ft_pct` | `[0.660, 0.880]` | 0.8001 → **0.8427** | 0.8438 → **0.8253** | 0.8416 → **0.8047** | **0.8276** |
| `avg_orb_rate` | `[0.220, 0.280]` | 0.2619 → **0.2476** | 0.3037 → **0.2680** | 0.3120 → **0.2779** | **0.2785** |
| `avg_tov_rate` | `[0.120, 0.160]` | 0.1629 → **0.1282** | 0.1696 → **0.1373** | 0.1709 → **0.1391** | **0.1428** |
| `avg_pf_per_team` | `[17.0, 21.0]` | 24.38 → **17.25** | 24.25 → **18.88** | 21.75 → **19.42** | **18.50** |
| `ast_pct` | `[0.600, 0.660]` | 0.6580 → **0.6296** | 0.7257 → **0.6285** | 0.6828 → **0.6307** | **0.6371** |
| `crowding_ratio` | `[0.000, 0.030)` | 0.0238 → **0.0212** | 0.0215 → **0.0200** | 0.0241 → **0.0221** | **0.0197** |
| `median_min_off_pair_m` | `>= 2.150` | 2.377 → **2.385** | 2.442 → **2.353** | 2.362 → **2.374** | **2.379** |
| **G3 `--strict` 结果** | **13/13 全部达标** | FAIL (6) → **PASS (exit 0)** | FAIL (9) → **PASS (exit 0)** | FAIL (8) → **PASS (exit 0)** | **PASS (exit 0)** |

四套不相交数据集（共 20 场完整 48 分钟比赛、40 队次）**52/52 项门禁全绿通过**，`validation` 的 `avg_total_ppg = 112.00`（下界安全裕度 `+2.00`），`holdout` 一次性盲检 `avg_total_ppg = 111.42`、`pace_per_48 = 99.41`、`avg_tov_rate = 0.1428`，无过拟合迹象。

---

## 2. 参数变更治理台账（Round 2 最终冻结版）

全部 11 项改动均严格限定于 `configs/tunables/default_v1.toml` 的 **C 类参数**（`DecisionPrefs`、`ResolutionTunables`、`RefereeTunables`）。`PhysicsTunables`（B 类）包括 `pass_intercept_cone_rad = 0.26` 全量保持原值；`steal_hazard_base = 0.012` 保持原值。

| # | 参数名 | 所属结构 / 类别 | 基线值 → 冻结值 | 篮球/物理因果依据 | 影响链路 | 回滚路径 |
| :-: | :--- | :---: | :---: | :--- | :--- | :--- |
| 1 | `pace_tempo_scale` | `DecisionPrefs` / **C 类** | `1.19` → `1.325` | 延长半场阵地起手节奏，消除基线 `pace ~ 112–116` 的过度快节奏倾向 | `pace_per_48` ↓、`avg_total_ppg` ↓、24s 出手分布回中 | 恢复 `1.19` |
| 2 | `decision_softmax_temp_base` | `DecisionPrefs` / **C 类** | `0.14` → `0.092` | 降低决策 Softmax 探索温度，减少高风险/低 EPV 鲁莽传球与丢球，而非压低防守抢断 | 非抢断失误（传球/丢球/3秒/回场）↓、`avg_tov_rate` ↓、保持健康 `STL` | 恢复 `0.14` |
| 3 | `epv_opp_transition` | `DecisionPrefs` / **C 类** | `1.22` → `1.75` | 提高活球失误引发对手反击的预期失分代价，抑制持球人强行穿越人缝传球 | 鲁莽传球失误 ↓、`avg_tov_rate` 回落至 `0.128–0.143`、`STL/TOV` ↑ | 恢复 `1.22` |
| 4 | `shot_zone_bias_3` | `ResolutionTunables` / **C 类** | `[1.05, -0.10, -0.50]` → `[1.11, 0.06, -0.635]` | 温和校准篮下/中距离/三分三区投篮偏好与命中偏置，修正基线 `3PA% ~ 47%–50%` 偏高 | `avg_tpa_share` 回归 `39.5%–42.4%`、`efg_pct` 回归 `53.3%–56.2%` | 恢复 `[1.05, -0.10, -0.50]` |
| 5 | `epv_gamma_extra` | `DecisionPrefs` / **C 类** | `0.92` → `0.905` | 轻微提高额外传导折现，防止过度倒球推高 `ast_pct`（基线 `68%–73%`） | `ast_pct` 回归 `62.9%–63.7%` | 恢复 `0.92` |
| 6 | `boxout_disadvantage_factor` | `ResolutionTunables` / **C 类** | `0.35` → `0.16` | 适度强化卡位劣势衰减（叠乘 `rebound.rs` 硬编码 `0.40` 后有效因子 `0.064`，位于温和区间） | `avg_orb_rate` 压回 `24.8%–27.8%` 且保留健康卡位对抗 | 恢复 `0.35` |
| 7 | `rebound_sigma_m` | `ResolutionTunables` / **C 类** | `1.85` → `2.80` | 放宽篮板落点空间衰减半径，使后场防守站位优势正常兑现 | `DREB` 提升、`avg_orb_rate` ↓ | 恢复 `1.85` |
| 8 | `rebound_attr_weights` | `ResolutionTunables` / **C 类** | `[0.05, 0.45, 0.30, 0.25]` → `[0.01, 0.88, 0.06, 0.05]` | 权重严格归一化（和 = `1.00`，修正基线和为 `1.05`），突出卡位位置与防守篮板归属权重 | 篮板归属稳定、配合温和 `boxout` 稳定 `avg_orb_rate` | 恢复 `[0.05, 0.45, 0.30, 0.25]` |
| 9 | `rebound_tip_continue_prob` | `ResolutionTunables` / **C 类** | `0.20` → `0.10` | 保持 `10%` 的二次点抢触发概率（较 Round 1 的 `0.04` 回调 2.5×），避免长串点抢拉高 ORB% 同时保留二次点抢机制 | 防止连续点抢畸变、维持真实二次拼抢 | 恢复 `0.20` |
| 10 | `shooting_foul_contact_base` | `RefereeTunables` / **C 类** | `0.16` → `0.175` | 随节奏回落微调投篮犯规基础灵敏度，维持合理罚球比 | `avg_fta_per_fga` 稳定在 `0.234–0.273` | 恢复 `0.16` |
| 11 | `reach_foul_contact_base` | `RefereeTunables` / **C 类** | `0.11` → `0.074` | 降低无球/持球切球打手犯规率，压回基线偏高的场均犯规（`24.3/队`） | `avg_pf_per_team` 回归 `17.25–19.42` | 恢复 `0.11` |

---

## 3. Round 1 → Round 2 独立审查回调历史

Round 1 方案虽通过宏观测评，但独立审查指出 5 项实质缺陷（`REQUEST_CHANGES`）。Round 2 严格逐项根治：

1. **`[BLOCKER] #1` B 类参数零改动**：Round 1 将 `PhysicsTunables::pass_intercept_cone_rad` 由 `0.26` 砍至 `0.115`（-55.8%），属于越界改动 B 类物理几何参数。Round 2 **完全还原为 `0.26`**，实现 B 类参数零修改。
2. **`[BLOCKER] #2` 恢复健康抢断、从决策源头治理非抢断失误**：Round 1 将 `steal_hazard_base` 由 `0.012` 砍至 `0.0030`（-75%），导致 `STL` 崩塌至 `0.75–0.83/队`（`STL/TOV = 4.7%–5.2%`，`validation` 4/12 队次全场 0 抢断）。Round 2 **完全还原 `steal_hazard_base = 0.012`**，改用纯 C 类认知决策参数 `decision_softmax_temp_base`（`0.14 → 0.092`）与 `epv_opp_transition`（`1.22 → 1.75`）压制鲁莽传球与非抢断失误：`validation` 场均抢断回升至 **`4.42/队`**（`STL/TOV = 28.2%`，0 抢断队次 **`0/12`**），跨风格对阵达 **`4.20/队`**（`STL/TOV = 25.6%`，0 抢断队次 **`0/10`**）。
3. **`[MAJOR] #3` 回调极端篮板卡位与二次点抢压制**：Round 1 的 `boxout_disadvantage_factor = 0.04`（叠乘 `0.40` 为 `0.016`，62.5× 压制）与 `rebound_tip_continue_prob = 0.04` 过于极端。Round 2 回调至温和区间 `boxout_disadvantage_factor = 0.16`（有效 `0.064`）与 `rebound_tip_continue_prob = 0.10`，配合 `rebound_sigma_m = 2.80` 与归一化 `rebound_attr_weights = [0.01, 0.88, 0.06, 0.05]`，全集 `avg_orb_rate` 稳落 `24.8%–27.8%`。
4. **`[MINOR] #4` 修正复现命令场次标注**：本台账统一对 `validation` / `holdout` 使用 `--games 6`，并注明 `games.max(presets.len())`。
5. **`[MINOR] #5` 拉开 `validation` 得分下界安全裕度**：通过微调 `pace_tempo_scale = 1.325` 与 `shot_zone_bias_3`，`validation` `avg_total_ppg` 由 Round 1 的 `110.00`（裕度 `0.00`）回升至 **`112.00`**（下界裕度 `+2.00`）。

---

## 4. 微观篮球健康度审计表（Round 2 冻结版）

使用与 `hoops-cli calibrate` 完全一致的确定性种子公式 `seed = (base_seed ^ 11) + round`，以及 5 场非 holdout 跨风格对阵（种子 `4001..4005`），通过 `hoops-cli run` 导出每场 `boxscore.json` 与 `pbp_zh.txt` 进行逐事件核查：

| 数据集（场次 / 队次） | `STL/队` (min–max) | 0 抢断队次 | `TOV/队` | `STL/TOV` | 破坏传球/队 | `OREB / DREB` (`ORB%`) | 24s 回合出手时间分布 (`0-6s / 6-12s / 12-18s / 18-24s`，均值) |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| `dev` (4g / 8队次) | **3.38** (1–5) | **0/8** | 14.00 | **24.1%** | 1.88 | 10.38 / 32.25 (24.3%) | 4.6% / 30.5% / 50.3% / 14.6% (**13.48s**) |
| `regression` (4g / 8队次) | **3.50** (1–5) | **0/8** | 15.25 | **23.0%** | 1.75 | 11.38 / 30.25 (27.3%) | 5.8% / 35.8% / 44.6% / 13.8% (**13.12s**) |
| `validation` (6g / 12队次) | **4.42** (1–7) | **0/12** | 15.67 | **28.2%** | 1.42 | 12.50 / 32.42 (27.8%) | 8.3% / 29.9% / 46.3% / 15.5% (**13.20s**) |
| 跨风格 `4001..4005` (5g / 10队次) | **4.20** (1–7) | **0/10** | 16.40 | **25.6%** | 1.00 | 13.80 / 28.00 (33.0%) | 6.8% / 30.9% / 45.6% / 16.8% (**13.45s**) |

### 失误结构拆分（每队场均，精确统计 `TurnoverCommitted` 事件）

| 失误类型 | `dev` (8队次) | `regression` (8队次) | `validation` (12队次) | 跨风格 `4001..4005` (10队次) |
| :--- | :---: | :---: | :---: | :---: |
| 传球/丢球失误 | 7.50 (53.6%) | 8.50 (55.7%) | 8.17 (52.1%) | 9.90 (60.4%) |
| **被抢断失误 (Steal)** | **3.38 (24.1%)** | **3.50 (23.0%)** | **4.42 (28.2%)** | **4.20 (25.6%)** |
| 出界违例 | 2.38 (17.0%) | 1.62 (10.7%) | 1.75 (11.2%) | 1.40 (8.5%) |
| 进攻 3 秒违例 | 0.62 (4.5%) | 0.75 (4.9%) | 0.42 (2.7%) | 0.40 (2.4%) |
| 回场违例 | 0.00 (0.0%) | 0.25 (1.6%) | 0.33 (2.1%) | 0.40 (2.4%) |
| 24 秒 / 8 秒 / 非法掩护 | 0.12 (0.9%) | 0.62 (4.1%) | 0.58 (3.7%) | 0.10 (0.6%) |

- **失误健康度结论**：与基线相比（传球/丢球失误 `14.25/队`、3秒 `2.81/队`、回场 `2.50/队`），Round 2 仅凭 C 类决策温度与转换代价参数便将传球/丢球失误压降约 **42.7%**（`validation` 降至 `8.17/队`），3 秒与回场违例降至 `0.33–0.42/队`；同时全部 38 个非 holdout 队次中**无一队出现全场 0 抢断**（`0/38`），`STL/TOV` 稳定在 `23.0%–28.2%`。
- **篮板与二次点抢健康度**：`boxout_disadvantage_factor = 0.16`（叠乘硬编码 `0.40` 后有效因子 `0.064`）与 `rebound_tip_continue_prob = 0.10` 保持了温和卡位与正常 10% 二次点抢概率，24s 出手时间呈标准单峰分布（均值 `13.12s–13.48s`，近半数阵地战在 `12–18s` 终结）。

---

## 5. 四支球队风格分化复核（Phase 5 身份保留验证）

### 5.1 `validation` 完整单循环（6 场，每队各对阵其余 3 队 1 次）

| 球队 | 场次 | `PPG` | `3PA%` | `eFG%` | `AST%` | `OREB/g` | `STL/g` | `TOV/g` | `PF/g` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| `boston_five_out` | 3 | 101.0 | **54.5%** | 52.7% | 66.7% | 12.0 | 5.33 | 16.33 | 18.3 |
| `twin_towers_grit` | 3 | 112.3 | **35.7%** | 52.2% | 56.0% | **15.3** | 5.33 | 14.67 | 18.3 |
| `mile_high_hub` | 3 | 125.3 | 33.3% | 56.1% | **68.6%** | **15.0** | 2.67 | 13.67 | 14.7 |
| `bay_motion_split` | 3 | 109.3 | 38.7% | 51.9% | 61.0% | 7.7 | 4.33 | 18.00 | 26.3 |

### 5.2 跨风格专项对阵（非 holdout 种子 `4001..4005`）

| 球队 | 对阵场次 | `PPG` | `3PA%` | `eFG%` | `AST%` | `OREB/g` | `STL/g` | `TOV/g` | `PF/g` |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| `boston_five_out` (vs `twin_towers_grit`) | 3 | 104.0 | **56.3%** | 54.2% | 60.7% | 12.7 | 3.67 | 15.00 | 20.7 |
| `twin_towers_grit` (vs `boston_five_out`) | 3 | 108.7 | **28.3%** | 52.4% | 56.5% | 12.7 | 4.33 | 13.67 | 15.7 |
| `bay_motion_split` (vs `mile_high_hub`) | 2 | 121.5 | 35.6% | 56.6% | **74.7%** | 13.0 | 6.00 | 19.50 | 23.5 |
| `mile_high_hub` (vs `bay_motion_split`) | 2 | 121.5 | 39.1% | 49.2% | 62.9% | **18.0** | 3.00 | 19.50 | 15.0 |

- **5-Out vs 双塔三分占比差**：`validation` 单循环达 **+18.8 pp**（`54.5%` vs `35.7%`），直接对话达 **+28.0 pp**（`56.3%` vs `28.3%`）。
- **传切/高位策应助攻分化**：`mile_high_hub` 在单循环中保持最高助攻率（`68.6%`）与高前场板（`15.0/g`），`bay_motion_split` 在对位战中助攻率达 `74.7%`（高于 `mile_high_hub` +11.8 pp），`twin_towers_grit` 保持最低助攻率（`56.0%–56.5%`）与高前场篮板。校准完全保留了 Phase 5 的球队风格分化。

---

## 6. G0 / G1 / G2 / G3 全量验证记录

所有 `cargo` 命令均带 `CARGO_INCREMENTAL=0`：

| 门禁 | 验证命令 | 结果 |
| :---: | :--- | :--- |
| **G0** | `cargo clippy -p hoops-core -p hoops-cli --all-targets -- -D warnings` | **PASS**（0 warnings） |
| **G0** | `node scripts/verify_docs.mjs` | **PASS**（文档契约校验通过） |
| **G1** | `cargo test -p hoops-core --test physics_budget --release -- --nocapture` | **PASS**（4/4，全部 `allocations=0`） |
| **G1** | `cargo test -p hoops-config --test config_tests` | **PASS**（11/11） |
| **G1/G2** | `cargo test -p hoops-core --lib` | **PASS**（193 passed, 1 ignored, 0 failed） |
| **G2** | `cargo test -p hoops-core --test phase5_5v5_team_identity --test phase4_3v3_advantage_transfer --test phase3_2v2_pnr --test phase2_1v1_duel --test phase1_on_ball_continuity --test coach_policies --test screen_intents --test defense_policies --test decision_diagnostic_probe --test slice_checkpoint --test shot_lifecycle --test m0_core --test architecture_boundaries` | **PASS**（Phase 1–5 全部 28/28 + 核心回归全绿，0 failed） |
| **G3** | `./target/release/hoops-cli calibrate --dataset dev --games 4 --strict` | **PASS**（exit 0，13/13） |
| **G3** | `./target/release/hoops-cli calibrate --dataset regression --games 4 --strict` | **PASS**（exit 0，13/13） |
| **G3** | `./target/release/hoops-cli calibrate --dataset validation --games 6 --strict` | **PASS**（exit 0，13/13） |
| **G3** | `./target/release/hoops-cli calibrate --dataset holdout --games 6 --strict`（唯一一次盲检） | **PASS**（exit 0，13/13） |
| **G3 附注** | `HOOPS_STRICT_G3=1 cargo test -p hoops-core --test basketball_realism_invariants -- --nocapture` | 基线与校准后**位级一致**（`I-04=18.48%`, `I-05=2 PASS`, `I-07 lowman=86.7% PASS`, `I-07 help=47.3%`, exit 101）。原因：`basketball_realism_invariants.rs` 通过 `common::make_init_spec_with_ruleset` 使用代码硬编码的 `EngineTunables::default()` 与合成测试阵容，**不读取** `configs/tunables/default_v1.toml`。按 Phase 6 红线要求，严禁修改 `hoops-spec` 默认值或测试阈值，如实记录。 |
