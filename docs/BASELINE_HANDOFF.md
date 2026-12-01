# Hoops 执行交接记录（基线恢复）

本文件记录 2026-11-28 纠偏后的可复现基线与后续执行约束，供跨模型交接使用。
**任何接手的模型必须先读本文件、`goal` 的 objective 与任务树，再动手。**

---

## 1. 为什么有这份文件

上一阶段（约 60 小时）把「NBA 校准指标达标」当成了主线，反复扫参数而没有推进原目标里
P1 的战术 DAG、防守轮转与 V2 状态隔离；同时工作树被留在**无法编译**的半应用状态。
纠偏后的执行顺序是：**先恢复可验证基线 → P0 地基 → P1 功能 → 最后一次正式校准 → P2**。

---

## 2. 当前基线（已实测）

工作目录：`/home/ubuntu/workspace/code/hoops`（分支无提交，全部为未提交工作树改动）

| 项目 | 命令 | 结果 |
| --- | --- | --- |
| 编译 | `cargo check --locked --offline -j 2 --workspace --all-targets` | ✅ 通过（22.63 s） |
| 全量测试 | `cargo test --locked --offline --release -j 2 --workspace --all-targets` | ✅ **99 passed / 0 failed / 1 ignored** |
| ignored 项 | `bench_live_100_concurrent_memory_footprint` | 长跑内存基准，**未执行**，需在最终验收补跑 |
| 格式 | `cargo fmt --all -- --check` | ❌ 166 处 diff / 31 文件（HEAD 基线本身就有 554 处，**非本次引入**，留待专项） |

ignored 仅 1 项，其余 99 项全部通过。

### 2.1 本轮修复内容（最小改动）

1. `crates/hoops-core/src/engine/mod.rs`
   - 删除**重复定义**的 `DRIBBLE_BOUNCE_PHASE_RAD_PER_TICK`（原 E0428，编译直接失败）
     与半应用的 `dribble_bounce_trough_at_tick` 辅助函数及其单元测试。
   - **保留**原「移动拍计数」语义：`dribbles_since_catch` 在速度 > 0.7 m/s 或
     `PlayerActionState::Drive | PostBackdown` 时自增。
   - 已核对：当前计数块与 `HEAD` 的 `git show HEAD:...` **逐字一致**，
     助攻门槛仍为 `dribbles_since_catch <= 8 && pass_age <= 25 ticks`。

2. 删除两个 **scratch 诊断 harness**（非生产代码，归属已确认）：
   - `crates/hoops-cli/examples/pace_gate.rs`
   - `crates/hoops-cli/examples/court_time_diag.rs`

### 2.2 改动归属（`git status --short`）

**已跟踪且修改（34 个）** — 属本轮之前累计的正式实现，**不要回滚**：

```text
configs/teams/boston_five_out.toml        configs/tunables/default_v1.toml
crates/hoops-audit/src/linter.rs           crates/hoops-config/src/compiler.rs
crates/hoops-config/tests/config_tests.rs  crates/hoops-core/src/engine/{commands,defense,frames,mod,physics,rotation,rules_commit}.rs
crates/hoops-core/src/physics/mod.rs       crates/hoops-core/src/resolve/mod.rs
crates/hoops-core/src/rotation/mod.rs      crates/hoops-core/src/rules/mod.rs
crates/hoops-core/src/tactics/mod.rs       crates/hoops-core/src/wire_schema_v1/{commands,config_ir,enums,events,frames,state,tunables}.rs
crates/hoops-core/tests/{common/mod,m0_core,m1_fsm_physics,m2_tactics_wp}.rs
crates/hoops-output/tests/fixtures/*        docs/ARCHITECTURE.md  docs/IMPLEMENTATION_PLAN.md
```text

**未跟踪（5 个）** — 均为**正式实现**（已被 `mod` 声明引用），必须一并保留：

```text
crates/hoops-core/src/engine/offense.rs     crates/hoops-core/src/physics/pass.rs
crates/hoops-core/src/physics/projectile.rs crates/hoops-core/src/physics/shot.rs
crates/hoops-audit/tests/spacing_diag.rs    # 已升级为门禁测试（median >= 2.15 m、<1.8 m 占比 < 3%）
```text

### 2.3 两个未提交的调参改动（尚未定稿）

```text
configs/teams/boston_five_out.toml : pace 58 -> 12
configs/tunables/default_v1.toml    : shot_zone_bias_3 [0.55,-0.30,-0.52] -> [0.45,-0.25,-0.26]
```

这两个值属于**校准实验**，尚未证明达标，**在正式校准阶段可自由重调**，
但当前基线依赖它们，复现基线时必须带上。

---

## 3. 当前未通过的 NBA 门禁（10 场实测，**不是**最终结论）

命令：`cargo run --locked --offline --release -q -p hoops-cli -- calibrate --rule nba --games 10 --seed 42`

> ⚠️ `run_calibration_check` 用 `spec_template.seed ^ exp_id` 作为批次种子，
> 所以 `--seed 42` + `exp_id 11` ⇒ **实际批次种子为 33**。解释结果时别记成 42。

| 指标 | 实测 | 门禁 | 状态 |
| --- | --- | --- | --- |
| PPG | 121.15 | 110–118 | ❌ |
| pace / 48 | 111.9957 | 96–102 | ❌ |
| TOV rate | 0.18066 | 0.12–0.16 | ❌ |
| fouls / team | 15.10 | 17–21 | ❌ |
| AST/FGM | 0.51170 | 0.60–0.66 | ❌ |
| eFG | 0.56168 | 0.52–0.57 | ✅ |
| 3PA share | 0.40915 | 0.36–0.44 | ✅ |
| FTA/FGA | 0.25536 | 0.23–0.30 | ✅ |
| ORB rate | 0.27147 | 0.22–0.28 | ✅ |
| FT% | 0.73984 | — | ✅ |
| crowding | 0.01888 | < 0.03 | ✅ |
| median min pair | 2.362 m | >= 2.15 | ✅ |

历史 30 场最佳近似（pace 0/13、`decision_softmax_temp_base` 0.20、`transition_push_scale` 0.10、
`shot_zone_bias_3` [0.51,-0.19,-0.20]、foul 0.13/0.06）曾达到 pace 102.85 / AST 0.6677，
**两项仍越界**，且不是当前基线的实测值，只能当参考。

---

## 4. 执行纪律（纠偏后的硬约束）

1. **禁止在 P1 功能未完成前反复扫参**。校准只在 `p1-calibration` 任务里做一次正式轮。
2. **不放宽门禁、不挑样本**。越界就是越界，失败要写清是哪个机制、代价是什么。
3. **同根种子、留出种子**：正式验收用与调参不同的种子集合。
4. **V1 兼容性按发布阻塞处理**：新黄金向量 / 同构 round-trip / 固定帧长**都不**证明旧数据可读。
5. **每轮都要落交接**：命令、输入（配置 / 匹配 / 种子 / exp_id）、实测数字、未通过项、下一动作。
6. `cargo fmt` 未清零是**历史遗留**，不阻塞功能任务，但最终验收前必须专项处理。

---

## 5. P0-v1 兼容性修复（已完成，2026-11-28）

### 5.1 实测到的真实断裂

用 HEAD 构建导出**修改前的真实字节**（`git worktree add /tmp/hoops-head HEAD` + 临时 example），
再用当前代码解码，结果：

| 旧 V1 工件 | 修复前 | 修复后 |
| --- | --- | --- |
| `MatchInitSpec` | ❌ `identifier length 0 out of range` | ✅ OK |
| `EngineCheckpoint` | ❌ `invalid enum value 158 for bool` | ✅ OK |
| `PublicFrame` 124 B | ✅ OK | ✅ OK |
| `DebugFrame` 118 B | ✅ OK（需正确的 `play_dict`/`def_dict` 计数） | ✅ OK |

**根因**：`EngineTunables` 在 V1 canonical 载荷**尾部追加**了 4 组物理参数数组（20 个 f64 = 160 B），
`PlayerRuntimeState` 追加 4 个 u8，`BallRuntimeState` 追加 `pending_release`（`Option`）。
这些字段被**直接塞进名为 V1 的结构**，导致旧字节整体错位。

### 5.2 修复方式（显式修订，不是「伪装成 V1」）

1. **`EngineTunables` 修订门控**：`tunables_schema_version` 冻结 `1`（旧）与 `2`（当前）。
   写出的恒为修订 2；读修订 1 时用**文档化默认值**补齐四组数组并**保留修订标记**，
   以保证旧载荷逐字节往返。
2. **`MatchInitSpecV1` / `MatchInitSpecV2`**：V1 为冻结旧布局（`schema_version = 1`），
   V2 为当前（`schema_version = 2`）。`MatchInitSpecV2::decode_compat` 先试 V2、失败回落 V1
   并经 `from_legacy` 升级；`read_canonical_le_compat` 提供流内同语义读取，
   供 `ReplayManifest` 使用（**V2 之前写出的 `.hreplay` 仍可重演**）。
3. **`EngineCheckpointSnapshotV1` / `V2`**：同理。V1 是**冻结旧布局**（无 V2 字段），
   V2 是当前。`EngineCheckpointSnapshotV2::decode_compat` 读两者，写恒为 V2。
4. **`GameState` / `PlayerRuntimeState` / `BallRuntimeState`**：新增
   `write_fields(out, include_new_fields)` / `read_canonical_le_with_new_fields(reader, include_new_fields)`，
   是**唯一**的布局分支点。
5. **WAL 落盘文件名按修订区分**：当前写 `init_spec_v2.bin`；接管读取**同时接受**
   `init_spec_v2.bin` 与旧的 `init_spec_v1.bin`（`wal.rs::read_init_spec_bytes`）。
6. **Serde 回退**：V2 新字段加 `#[serde(default)]`，旧 WAL JSON 检查点仍可读。

### 5.3 回归证据

- 旧字节样本入库：`crates/hoops-core/tests/fixtures/legacy_v1/`
  （`match_init_spec_v1.bin` / `engine_checkpoint_v1.bin` / `public_frame_v1.bin` /
  `debug_frame_v1.bin` / `events_v1.bin` / `events_count.txt` / `player_slot_v1.bin`）
- 新增回归 `m0_core.rs::legacy_v1_artifacts_still_decode`：
  旧 spec / checkpoint / public frame / debug frame / player slot / **106 条旧事件逐条按序解码**
  全部通过，并断言旧 spec 以 V1 读取后**逐字节往返**。
- 新增回归 `m0_core.rs::current_v2_artifacts_round_trip`。
- `cargo test --locked --offline --release -j 2 --workspace --all-targets`：
  **101 passed / 0 failed / 1 ignored**（ignored 仍为长跑内存基准）。
- `node scripts/verify_wasm.mjs`：**14 个冻结导出齐全、memory = 27 pages ≤ 64、
  初始化后 0 次 `memory.grow`、rolling_hash[0..200] 与 Native 逐位一致**。
- WASM C-ABI 导出符号与 HEAD **完全一致**（14 个，逐一核对）。
- `FootworkRecord` canonical 与 HEAD **零差异**；`Public 124 B` / `Debug 118 B` /
  `FootworkTelemetry 16 B` 常量未变。

### 5.4 校准口径未变（3 场，仅供参考）

`--games 3 --seed 42`（实际批次种子 33）：PPG 121.67、pace 113.5、TOV 0.1787、
fouls 15.17、AST 0.5424 仍越界；eFG 0.5595、3PA 0.4123、FTA/FGA 0.2748、
ORB 0.2472、crowding 0.0188、间距 2.365 m 在带内。**门禁仍开着，留到 `p1-calibration`。**

---

## 6. 下一个动作

按任务树顺序：**P0（`p0-v1` → `p0-rules` → `p0-observe`）完成后进入 P1**；NBA 指标正式达标继续留到 P1 校准阶段。

`p0-rules` 要按原目标 P0.1–4 **逐项**映射源码 / 配置 / 测试：38 项 `AttrIdx`、
`SlotMetricKey`、时钟与出场分钟、强制换人与联防三秒、战术配置与公开观测隔离、
NBA/FIBA 争球 / 计时 / 暂停 / 罚球 / 改判。**缺项要补齐，并以整场与边界回归证明，
不能只证明字段存在。**

### 7. P0.1–P0.4 行为审计交接（2026-11-28）

这部分只记录 P0.1–P0.4，不代表整个 P0 已结束；P0.5 另由 `p0-observe` 验收。
证据名称以当前源码和实际测试为准，不把“字段存在”当成行为证明。

| Objective | 实现 / 配置锚点 | 行为证据 |
| --- | --- | --- |
| P0.1 属性索引与 metric key | `wire_schema_v1/config_ir.rs` 的 `AttrIdx::ALL` 固定 38 项，metric key 为 7..=44；`hoops-config/src/functional.rs` 派生功能分；`hoops-config/src/compiler.rs` 解析 key 名、编号与物理维度 | `config_tests::attribute_keys_follow_wire_order_and_bind_real_playbook_roles`；`slot_metric_keys_use_single_wire_namespace_and_normalize_physical_roles` 覆盖 38 项名字/编号绑定、无效 key 拒绝与物理指标端点归一化；全量 config TOML 编译测试通过 |
| P0.2 clocks/minutes/mandatory-out/zone | `engine/mod.rs` 每个 pre-tick 复位 `game_clock_ticked_this_step`，`engine/rules_commit.rs` dead-time 复位；`engine/rotation.rs::execute_stage2_coach_and_rotation` 在罚球、发球和跳球前执行 mandatory-out；NBA zone 配置 `configs/defenses/zone_2_3.toml` | `m1_fsm_physics::test_m1_shot_clock_matrix_and_sub_ds_arith` 和 `backcourt_clock_runs_during_pass_flight`；`config_tests::full_games_count_minutes_once_and_replace_disqualified_players` 对完整 NBA/FIBA 比赛以 PublicFrame 出场时长、clock adjustment、终场时长和犯满换人交叉核算；`nba_zone_defense_clears_the_lane` 完整比赛检查防守三秒 |
| P0.3 tactics & private-plan boundary | `engine/offense.rs` 消费 `default_spacing`、`primary_handlers`，进攻用 `observe_pnr_coverage` 基于场上球员位置推断覆盖；`engine/defense.rs::TeamDefensePlan` 字段私有，私有计划的访问和换防留在 defense 模块；pace 节奏公式不再设置 75 下限 | `m3_m4_rules_rotation::team_default_spacing_changes_live_offball_formation`、`configured_primary_handler_receives_dead_ball_inbound`（两种配置使真实发球接球人不同）、`configured_matchup_override_and_protect_targets_reach_defense_runtime`（对位覆盖改变真实 matchups，保护名单阻止真实掩护换防）、`clutch_full_court_press_changes_backcourt_defensive_positioning`、`manual_matchup_lock_holds_until_clear_or_either_player_leaves`；audit `paired_complete_games_expose_effect_of_pace_below_75` |
| P0.4 FIBA/NBA possession, clock, timeout, FT, review | 规则表在 `rules/mod.rs`；周期开始、入界时钟、罚球和判罚提交在 `engine/mod.rs` / `engine/rules_commit.rs` / `engine/commands.rs`；FIBA recent-event review 使用有界 review ring | FIBA Q1 中圈跳球、Q3 possession-arrow 发球、H2 配额、箭头反转和确切 inbound offender：`m1_fsm_physics::fiba_opening_tip_period_arrow_and_half_timeout_quotas`；Q4 timeout caps 与完成边界：`nba_and_fiba_q4_timeout_caps_obey_exact_clock_and_completion_boundaries`；NBA L2M 1200 ds 前后、后场八秒传球延续、发球推进和持球时钟：`nba_l2m_team_foul_accumulator_has_exact_1200_ds_boundary`、`backcourt_clock_runs_during_pass_flight`、`nba_l2m_inbound_pass_target_respects_quarter_clock_and_inbound_half`、`held_ball_commit_preserves_current_shot_clock_for_retained_control`；强制罚球人替换、防守三秒罚球与进攻时钟、超额暂停单罚、吹哨后暂停只扣一次：`mandatory_free_throw_shooter_is_replaced_and_kept_as_shooter`、`defensive_three_seconds_awards_one_free_throw_with_frontcourt_reset_clock`、`nba_excessive_timeout_challenge_books_exactly_one_retained_technical_free_throw`、`timeout_called_during_open_whistle_is_consumed_once_after_ruling_commit`；NBA Rule 14 和 FIBA scoring/clock review、改判得分及 boxscore：`m3_m4_rules_rotation` 的 Rule 14、`nba_review_uses_scoring_side_to_award_endline_throw_in`、`fiba_scoring_review_corrects_booked_points_before_throw_in`、`fiba_recent_shot_clock_review_waves_off_pre_expiry_release_same_tick`，以及 `output_tests::same_tick_scoring_amendment_matches_projected_boxscore`；裁判误差 tunable：`engine::offense::p0_referee_tunable_tests::referee_noise_probability_uses_error_rate_and_home_bias` |

P0.3 的 protected-target 测试原先只确认名单存入运行态；本轮把它改为确实制造 compiled ball-screen，比较同 seed 的真实换防与保护换防，防守方 protected defender 不发生交换而未保护情形发生交换。FIBA 交替球权五秒测试也恢复为核对具体 `offender_roster_idx`，不再只看规则码。

验证命令：`cargo test --locked --offline --release -j 2 --workspace --all-targets` → **123 passed / 0 failed / 1 ignored**；`cargo check --locked --offline -j 2 --workspace --all-targets` 与 `git diff --check` 通过。ignored 仍是 `bench_live_100_concurrent_memory_footprint`；格式检查的历史遗留问题仍未处理。该结果支持 P0.1–P0.4 的本次行为审计，但不替代 P0.5 门禁，也不表示 NBA 校准指标通过。

### 8. P0.5 Debug / audit / calibration / Live chunk 审计（2026-11-28）

- **V1 Debug 投影与 PnrRuleId 字典**：新增 `m3_m4_rules_rotation::v1_debug_frame_projects_epv_matchups_defensive_flags_and_pnr_rule`，同一 live possession 检查非零 `epv_centi`、真实 blitz `debug_flags`、Home/Away 两向 `defender_slot` 与实时防守 matchups 一致，并以两套 defense plan 验证第二套 plan 的规则 ID 编成全局字典 index 1（不是错误的本地 index 0）。帧仍为 `DEBUG_FRAME_BYTES`（118 B）；旧 Public/Debug/Legacy V1 字节读写另由 `m0_core::legacy_v1_artifacts_still_decode` 和固定 fixtures 保护。
- **完整比赛 / M0–M5**：`hoops-audit::test_audit_linter_full_game_nba_and_fiba` 完整跑 NBA 和 FIBA 并要求 Linter 通过、比分合理；`paired_complete_games_expose_effect_of_pace_below_75` 用相同种子成对跑完并证明 pace 改动造成非零分差差异；全 workspace 包含 `m0_core`、`m1_fsm_physics`、`m2_tactics_wp`、`m3_m4_rules_rotation`、`hoops-output` archive/boxscore tests、`hoops-audit` realism/A-B 和 `hoops-server` live/archive tests。没有独立命名为 `m5` 的 Rust test target，M5 行为在 audit/output/server 测试中覆盖。
- **CLI 校准门禁与指标口径**：`avg_tov_rate` 定义为 Four Factors `TOV / (FGA + 0.44*FTA + TOV)`，不把进攻篮板或 `PossessionEstablished` 事件计数塞进分母；新增 `turnover_percentage_uses_four_factors_plays_denominator` 用公开示例 `1125 / (7018 + .44*2080 + 1125) = .124` 锁住口径。实跑 `cargo run --locked --offline --release -q -p hoops-cli -- calibrate --rule nba --home boston_five_out --away mile_high_hub --games 10 --seed 42 --exp-id 11`，退出码为 **1**（预期 gate failure，不是执行故障），10/10 场完整、`within_targets=false`；PPG 121.15、pace 111.9957、TOV 0.180678、犯规 15.10/队、AST 0.511697 失败，eFG 0.561678、3PA 0.409147、FTA/FGA 0.255356、ORB 0.271474、crowding 0.018879、最小间距中位数 2.36216 m 通过。批次基种仍按 CLI 规则是 `42 XOR 11 = 33`。NBA 指标正式达标不属于 P0，留给 P1 校准。
- **CRN A/B**：实跑 `hoops-cli audit --rule nba --home boston_five_out --away mile_high_hub --games 1 --seed 42 --exp-id 11`，结果 `completed_pairs=1`、共同样本 seed `166455094591689319`，A/B 分差分别 `-2` 与 `-27`，`mean_delta_margin=-25`；A/B 机制测试还用 baseline-vs-baseline 成对对照断言共同 seed 下结果完全相等。CLI 的 `--seed`、`--exp-id`、`--variant-home-pace` 可配置实验种子和实际干预；当前因果证明覆盖 pace 干预，不代表所有战术参数都已逐一验证。
- **Live 600 帧 Debug Chunk**：强化 `test_live_sealed_chunks_stream_into_final_archives`，越过边界后读入压缩 debug 分块并解压，断言恰为 `600 * DEBUG_FRAME_BYTES`，逐帧 tick 连续覆盖 0..599；封口前后 `tail_frames` 与 `tail_debug_frames` 均受 601 帧上界约束，终场 archive 全量 Public/Debug 帧 tick 对齐且可解码。运行态只保留当前未封口尾段；压缩 chunk 写盘后从尾段 drain，路径仅保留元数据。

本轮最终复验 `cargo test --locked --offline --release -j 2 --workspace --all-targets`：**124 passed / 0 failed / 1 ignored**；`cargo check --locked --offline -j 2 --workspace --all-targets` 和 `git diff --check` 均通过。唯一 ignored 仍为 100 场并发 Live 内存基准，须在最终内存验收补跑。LSP 对 Rust 文件未提供 server，按命令行编译/测试验证，不能声称 LSP clean。

### 9. P1.1–P1.3 物理实现与预算复核（2026-11-29）

**范围说明：**本节关闭当前 `p1-physics` / P1.1–P1.3 物理核验，不代表 P1 完成。Footwork/FIBA-NBA 边界、CompiledActionV2/条件 DAG、防守轮换、完整 V2/Native-WASM 验证及最终校准仍须按 goal 顺序执行；本轮没有做参数扫参。

- **职责边界与物理路径：**`engine/mod.rs` 保留主状态机、tick 编排和快照/哈希边界；`engine/physics.rs` 负责玩家运动、身体接触、CCD、发球/篮板运动学；`engine/offense.rs` 负责决策、投篮放出和传球初始化；`physics/projectile.rs`、`shot.rs`、`pass.rs` 分别承载解析重力/触地、篮圈/篮板/手部 sweep、三维传球轨迹/拦截采样。防守计划私有状态仍封装于 `engine/defense.rs`，进攻用公开场上位置推断覆盖。本轮保持现有分工，没有改 wire 布局或 WASM 导出。
- **圆对/迭代上界：**新增 `MAX_PLAYER_CIRCLE_PAIRS = 10×9/2 = 45` 并替代 Dykstra 静态数组中的魔数 45；`MAX_CONTACT_PAIRS_PER_TICK = 25` 是另外一个量（仅 5×5 跨队犯规候选，不等于 45 个几何约束）。`physics_budget::normal_ten_actor_ccd_tick_has_no_heap_allocations` 固定断言 45 / 25 以及 SOR 128、Dykstra 内层 128、TOI 32、surface-lock 64。`m1_fsm_physics::test_m1_swept_ccd_9_scenarios_and_fallback` 通过，含五组 16.8 m/s 相对迎面对冲、全十人靠墙链、角隅楔锁与显式 fallback/轨迹 capture；该案例验证接触分离与边界，但不覆盖每种可构造 CCD 状态。
- **精确积分、终端预算、热路径分配：**`projectile::advance_exact` 在常重力下按闭式位置/速度推进，解析 `time_to_land` 控制球员着地及球地面反弹；ShotBasket 的终端窗使用 2 ms quanta、每拍至多 50 次，开阔球场一步 100 ms。新增 50 组（5 高度 × 10 竖直速度、含恢复系数/切向保留率为 1）抛体参数回归，最大观测 `substeps=3`，全数有限且 <=50。代表性 live 引擎步进的 CountingAllocator probe 使用收集 shot/PnR audit 长度的自定义 `SimSink`，连续完成 500 ticks、确实观察到 shot 与 PnR 样本、共 **0 次引擎步进分配**。探针前的临时定位曾测得仅有的两次扩容分别来自 audit `shots` 和 `pnr_events`；构造 `SimulationEngine` 时预留每通道 1 个样本容量后回归归零。外部生产/录制 Sink 自身的存储分配不在这个引擎内分配数字范围内。`run_swept_ccd_step` 单独也实测 0 分配，默认不捕获 CCD 子段。
- **10 Hz 单拍 / 终端 2 ms 实测边界：**`physics_budget::representative_engine_steps_allocation_probe` 在 500 个代表性 step 上计时并探测分配，release 重复运行观测 `p99≈194–304 μs`、单拍 max `0.220–2.532 ms`、`allocations=0`；这些样本均低于 100 ms 帧预算，但不是全部状态/环境的硬实时证明。`ShotBasket::terminal_sweep_with_five_hand_contact_queries_stays_within_two_milliseconds` 对 2,000 次 near-rim、每子段 5 次手部球体相交查询强制走满 50 quanta，targeted run 反复通过。宿主竞争影响明显：最慢样本曾达 **1,931.638 μs**，最近重测约 30.920–779.679 μs，不能宣称任意负载/调度下保证 2 ms。同期 `hoops-cli bench --rule nba --ticks 30000` 重复实测约 `0.929–0.937 s`（`32.0–32.3k ticks/s`），仅为平均全引擎吞吐，不是 worst-case 或 100 场并发保证。
- **ContactAndFoulRoll/RNG：**本次运动/物理和测试没有增加随机抽样；`m0_core::test_rng_budget_saturated_65th_call_aborts_debug_and_release` 通过，64 个样本后第 65 个触发确定性 abort，预算仍为 64。
- **行为/参数消费：**新增 `engine::physics::footwork_landing_tests::locomotion_tunables_change_lateral_speed_and_contact_recovery_acceleration` 验证横移比例和接触恢复期改变实际速度；`contact_recovery_tunable_caps_the_physical_recovery_window` 断言 contact tunable 改变实际恢复拍数，`body_facing_has_a_per_tick_angular_limit` 锁定身体转向惯性。`m2_tactics_wp::physics_attributes_badges_fatigue_and_rebound_tunables_change_outputs` 验证投篮属性、dominant-hand 弱手判定、Dunk 选择、shot/rebound tunables 方向性作用，以及真实急性/慢性 player_fatigue 对命中和篮板权重的消费；`all_eight_badge_hook_channels_apply_only_to_the_matching_event` 覆盖八个徽章 hook 各自生效且不串 hook。传球已有 chest/bounce/lob/outlet/handoff 路径解析、视锥/高度/距离拦截、偏转和 hands/speed/pressure/bobble 正反例；手部扫掠补充了纯垂直接近、远离与垂直超距三维正反例。
- **配置安全门：**新增 `EngineTunables::physics_parameters_are_safe`；`hoops-config::validate_tunables` 和 `SimulationEngine::new` 均在 V2 物理参数到 solver 前拒绝非有限/越界参数及被 f64 表示的非整数帧数；测试覆盖恢复率/系数/重力反弹/前摇的越界例。真实旧 V1 fixtures 仍通过 `m0_core::legacy_v1_artifacts_still_decode`，V1 tunables 编码不追加字段，兼容读取使用文档化默认物理参数。
- **空间实测：**配置驱动的完整 NBA `spacing_diagnostic_offensive_closest_pairs` 完赛并通过门限，24,603 live frames：最小队友距离中位数 **2.36 m**，`<1.8 m` 帧 **1.9%**（要求 median >=2.15 m、crowding <3%）。

本轮命令与结果：`cargo check --locked --offline -j 2 --workspace --all-targets` 通过；`cargo test --locked --offline --release -j 2 --workspace --all-targets` **138 passed / 0 failed / 1 ignored**；其后单独复跑 `spacing_diag` 通过；目标 Rust 文件 `rustfmt --edition 2021 --check ...` 和 `git diff --check` 通过；30,000-tick release bench 为上述吞吐。唯一 ignored 仍是 100 场 Live 内存脚本。Rust LSP 在此 workspace 未启动可用 server，诊断结果不可确认；通过 cargo 编译/测试验证，不标记 LSP clean。

### 10. P1.4 脚步与篮球规则边界核验（2026-11-29）

**范围说明：**本节记录 P1.4 的脚步、活球边界、LGP/身体接触、罚球与同拍例外证据，不代表 P1 总体完成。除新增的两个最小引擎回归外，本轮未改比赛行为、wire 布局或规则码。

- **Footwork / wire 与 gather phase：**`FootworkRecord` canonical codec 与 `HEAD` 零差异，旧 `FootworkRecord` 仍由旧 V1 bytes 兼容；`FootworkTelemetryPublic` 固定 16 B。`engine::frames::footwork_telemetry_tests::footwork_telemetry_encodes_gather_pivot_and_release_flags` 验证地面接球零步、16 B 写读 round-trip、pivot 哨兵、air catch/gather/release flags；`register_gather_latches_the_exact_pickup_tick_and_resets_pivot_phase` 锁定 gather tick/时钟并重置脚步 phase。`m2_tactics_wp::test_m2_footwork_action_mask_and_2ply_epv` 覆盖第 1/2/第 3 步、pivot 锁、抬 pivot 的两步限制、离手前落地及 legal action mask。
- **引擎脚步 / carry / OOB / double dribble：**`m1_fsm_physics::airborne_holder_landing_before_release_triggers_travel` 和 `airborne_holder_crosses_endline_and_is_called_out_at_touchdown` 分别验证离手前触地走步及滞空持球出界；`live_dribbler_carrying_ball_above_bounce_arc_is_whistled` 验证活运球贴地高球在真实 step 内被吹 VIO_TRAVEL。新增 `gathered_live_handler_cannot_resume_a_dribble` 以 gathered 活球持球人为初态推进真实 step，确认候选 mask 不会重启运球/进入 Drive，也不会生成二运 turnover；它证明正常决策路径阻止二运，并非人为注入非法 Drive 后的违规路径测试（该 illegal action 不由公开玩家命令直接指定）。V1 frozen `RuleCode::VIO_DOUBLE_DRIBBLE = 0x000C` 未变。
- **前场越线 / NBA 后场例外：**`physics::frontcourt_control_tests::frontcourt_control_requires_both_feet_and_ball_clear_of_midcourt` 锁定两脚与球均越中线的控制规则及球心 `-BALL_RADIUS_M` 严格边界；`m1_fsm_physics::backcourt_violation_is_symmetric_for_home_and_away_attack_directions`、`backcourt_clock_runs_during_pass_flight` 和 `nba_l2m_frontcourt_inbound_backcourt_exception_is_limited_to_eligible_cases` 覆盖双向回场、传球中八秒、NBA Q4/OT <=1200 ds 前场/中线发球后场例外和无例外对照。
- **LGP、圆柱体、连续动作 / Rip-Through / landing zone：**`engine::shot_contact_tests::charge_requires_preexisting_facing_guarding_position_and_attacker_closure` 和 `restricted_area_and_fiba_ncsc_require_the_league_specific_conditions` 覆盖合法防守位置建立时间、面向/攻防闭合、NBA restricted area 与 FIBA NCSC；新增 `m1_fsm_physics::live_charge_requires_preexisting_legal_guarding_position` 以真实 Drive CCD 接触和确定性成功概率验证持有至少两拍 LGP 的 defender 可产生 offensive charge/turnover，并以没有 LGP 的同场景作负例。`fiba_closely_guarded_five_second_timer_requires_a_live_hold_and_active_guard` 在真实 engine tick 验证 50 ds 违例、合法 LGP、垂直起跳维持、横向超阈值/非 contest 失效，以及同拍已起 shot windup 后不吹五秒。`rip_through_requires_frontcourt_proximity_and_a_committed_defender` 锁定前场、1.05 m 严格半开区间和防守人 committed 条件。
- **新增长区侵犯行为回归：**`m1_fsm_physics::live_shot_windup_calls_grounded_landing_zone_intrusion` 驱动真实 Shot windup tick，验证 grounded defender 侵入预测落地点时产生 `FOUL_BLOCKING`、犯规人/受害人、最近中断点与非投篮防守犯规重置时钟，并提交裁决确认防守方犯规事件/进攻方恢复发球且投篮不再释放；同一夹具对 airborne defender 和 shooter 主动跳向 defender 做负例。几何 strict-radius/grounded/主动跳入边界另由 `physics::projectile::landing_spot_and_zone_intrusion_follow_analytic_flight` 覆盖。
- **罚球、时钟与末端空中例外：**`m1_fsm_physics::free_throw_lane_violation_outcomes_follow_league_rules` 在实时 free-throw 状态覆盖 NBA/FIBA 进攻/防守/双重 lane violation、罚球命中/失手、非末罚补罚与复位差异；`free_throw_rebound_starts_game_clock_and_three_tenths_at_first_control` 在 2 ds vs 3 ds 验证末罚篮板首次控球的时钟/限制，并确认未控制球的 first tip 不套用限制；`engine::shot_contact_tests::three_tenths_rule_has_league_specific_rebound_scope_and_exact_boundary`、`three_tenths_restriction_allows_only_aerial_taps_and_direct_dunks` 验证 NBA/FIBA 活球篮板范围、<=2 ds 边界、空中篮板点拨和直扣豁免，以及 layup/floater/jumper 对照。

验证命令：新增/目标回归 `cargo test --locked --offline --release -j 2 -p hoops-core --tests` 通过（49 core unit + 9 m0 + 36 m1 + 9 m2 + 12 m3/m4 + 4 physics-budget，合计 **119 passed / 0 failed / 0 ignored**）。随后 workspace all-targets check 与 release suite 已通过；全 workspace **142 passed / 0 failed / 1 ignored**（ignored 为 `bench_live_100_concurrent_memory_footprint`），目标 Rust 文件 rustfmt 与 `git diff --check` 通过。LSP 对 `m1_fsm_physics.rs` 不可用；未声称诊断 clean。此批回归覆盖记录范围，不代表 P1.5/P1.6、V2 全套 WASM/确定性与最终校准完成。
### 11. P1.5 CompiledActionV2、战术条件 DAG 与进攻决策（2026-11-29）

**范围说明：**本节记录 P1.5 的实现与证据。P1.5 已交付：版本化的 `CompiledActionV2` 动作词汇、条件边 DAG、并发掩护、公开侦察分支、动态五跑道快攻与 ATO 选择，以及 2-Ply / 传球风险 / 扑防 / 牵制 / 收官决策的运行时效果。**这不代表 P1 完成**：P1.6 防守轮转、P1.7 版本隔离与最终校准仍未执行。V1 `CompiledPlaybook` / `CompiledPlayPhase` 的字节布局未改动。

- **版本化载体（PGB2 后缀，附加式）：**新增 `CompiledActionV2`（`action_kind` / `anchor_kind` / `side_tag` / `target_role` / `dx_m` / `dy_m` / `tempo` / `screen_angle_rad` / `cut_kind`）、`CompiledPlayNodeV2`、`CompiledPlayEdgeV2`、`PlayEdgeConditionV2` 与 `CompiledPlaybookGraphV2`。图以 **magic `PGB2` + version + count** 的**后缀**写入 `MatchInitSpecV2`，**空列表时字节完全不变**；读取时后缀不存在即回落为空图，旧 V2 与 V1 载荷均不受影响。`m0_core::v2_play_graph_extension_is_additive_and_round_trips` 锁定：无图 spec 字节不变、旧 V1 bytes 解出空图、带图 spec 经 `from_canonical_le_bytes` 与 `decode_compat` 双向 round-trip。
- **动作词汇与 tempo / screen angle 分离：**`PlayActionKindV2` 覆盖 `SpaceAnchor` / `DribbleHold` / `SetScreen` / `RollToRim` / `HoverPaint` / `Dho`，并新增 `OffballCut` / `GhostScreen` / `GortatSeal` / `FakeDhoKeep` / `Backdoor` / `ZoneHighLow`；`screen_angle_rad` 为**独立于 tempo 的可调字段**，在掩护落位时按角度旋转（不再与 `dy_m` 混用）。`CompiledActionV2::as_legacy_action` 提供到 V1 七元组的确定性映射，使既有进攻运动学与决策路径可直接消费新词汇。每个新动作都有**真实运行时语义**：`GhostScreen` 掩护点外移 0.55 m 离开防守人换防通道；`GortatSeal` 顺下停在离篮 2.85 m 处封堵协防通道（与普通顺下位置不同）；`FakeDhoKeep` 使同一近距离传球**不再**成为手递手；`Backdoor` 触发内切（cut_kind 2）；`ZoneHighLow` 依据**公开球场观测**（协防人是否在高位）选择低线或高位。`m2_tactics_wp::ghost_screen_gortat_seal_and_fake_dho_keep_change_behavior` 在同一实况场景对比普通掩护与 Ghost Screen 的指令落点、对比 Gortat Seal 与普通顺下的指令落点，并锁定 Fake DHO Keep 不产生手递手；`zone_high_low_reads_the_public_defense_shape` 验证同一场景下协防人高低位置改变进攻落点。
- **条件边与非法图：**`CompiledPlaybookGraphV2::validate` 强制：节点 <= 12、边 <= 32、每节点恰好 5 个动作、单节点并发掩护 <= 4、角色/锚点/侧向/tempo/角度取值域、fallback 目标存在且非自环、边端点存在且优先级唯一、**无环（拓扑序检查）**、**所有节点从入口可达**。`hoops-config::compiler::playbook_graph_validation_tests` 覆盖合法图、环、不可达节点、未知边目标、重复优先级、非法入口节点、自环 fallback 与非有限参数，全部按预期拒收。
- **条件边条件集（仅公开球场观测）：**`Always` / `AfterDs` / `ScreenReady` / `PassCompletedToRole` / `ObservedCoverage`（公开 `observe_pnr_coverage` 结果）/ `TargetAdvantage` / `DefenderOverplaysScreen`。**进攻侧不读对方私有防守计划**：覆盖类型由 `observe_pnr_coverage`（场上坐标）与 `screen_ready_ticks` / `play_screen_contact_ds`（公开状态）提供。
- **真实分支与反制（运行时）：**`m2_tactics_wp::playbook_graph_branches_on_public_screen_observations` 证明同一张图在**公开观测到 Blitz** 时走 counter 分支（node 2）、在无 Blitz 时走 continuation 分支（node 3），两者在同一时钟边之后分叉。`configs/playbooks/ato_quick_three.toml` 落地 `ato_quick_three` 图：timer 边进入双掩护节点，再按 `defender_overplays_screen` 与 `observed_coverage = Blitz` 分叉到 slip counter 与兜底节点。
- **并发掩护（最多 4）：**原实现只保留 1 个持球掩护 + 1 个无球掩护；现改为 `MAX_CONCURRENT_OFFBALL_SCREENS = 3` 的定容数组，可同时存在 **1 个持球掩护 + 3 个无球掩护 = 4 个并发掩护**，重复的 screener/cutter 对被去重。防守侧与进攻侧同步消费该列表（Top-lock / Go Under / V-Cut / Flare / Curl 读取与 `compute_offball_screen_read`）。`m2_tactics_wp::concurrent_offball_screens_are_detected_in_the_live_play` 用真实引擎 tick 验证 1 个持球掩护与 3 个互异 cutter 的无球掩护同时被观测到。
- **二次掩护（stagger）：**同一目标的第二个掩护者会被沿掩护线**后推**，使两道掩护串联而不是重叠。掩护角色表在 V2 图中直接取自节点动作（V1 剧本回落取相位动作），`m2_tactics_wp::secondary_stagger_screen_pushes_the_second_screener_back` 在同一实况场景对比「两个掩护者对同一目标」与「第二人非掩护者」的指令落点，证明错位来自动作图本身。
- **公开侦察 / 动态五跑道快攻 / ATO：**`transition_lane_target` 改为**由实时几何推导**的动态五跑道分配（最前冲者占篮下线，其余按相对持球人的横向次序填两翼两底角），不再是固定 role 表；`SimulationEngine::transition_lane_targets` 暴露只读视图，`m2_tactics_wp::transition_uses_dynamic_five_lane_assignment` 验证五条线互不相同（间距 > 1 m）、最前冲者占据篮下线、球换边时篮下线随之翻转。ATO 选择抽出为纯函数 `select_offensive_play` + `ato_window_is_open`（短进攻时钟 <= 105 ds 或 ATO 发球开门，ATO 快攻权重 ×2.8），`m2_tactics_wp::ato_window_shifts_play_selection_toward_the_quick_three` 验证窗口内 ATO 快攻命中率显著高于窗口外、同一抽样在窗口内外结论相反，并锁定窗口边界。
- **决策运行时效果：**`m2_tactics_wp::live_offense_consumes_the_two_ply_model_and_the_endgame_branch` 证明 2-Ply EPV 在真实引擎里被消费并发布到 debug 帧（`epv_centi`），且**同一几何下空位 EPV 严格高于被贴防**；同一场景在 Q4 收官窗口（<= 1200 ds 且分差 <= 8）改走 WP 分支，`epv_centi` 全程为 0，证明收官决策**替换**而非叠加 EPV。`live_pass_risk_changes_the_pass_geometry` 证明**实时传球走廊风险改变实际传球几何**（`PassReleased` 的 `pass_kind` / `flight_ticks`）。`live_closeout_and_shooter_gravity_move_defenders` 证明持球人突破时无球防守人被牵制拉离原位（debug 帧目标位置改变），并证明**弱侧扑防轮转**成立：被指定为轮转者的防守人必须切到 `Closeout` 动作并被指令到篮下底角（约 8 m 以上纵深），未被指定者不得扑防。
- **配置消费闭环：**`hoops-config::compiled_play_graph_reaches_the_init_spec_and_the_engine` 证明 `ato_quick_three` 图从 TOML 编译 → 进入 `ConfigBundle.playbook_graphs` → 进入 `MatchInitSpecV2.playbook_graphs` → 经 canonical 编码 round-trip → 被 `SimulationEngine` 接受并跑满 50 tick。`compute_config_hashes` 已把图字节并入 `playbooks_sha256`，图变更即配置哈希变更。
- **热路径分配修复（附带发现）：**本轮行为改动使 `rotation::plan_ai_substitutions` 的**既有**堆分配在 tick 195 被触发（原 500-tick 探针恰好未覆盖到该换人拍）。已把轮换规划改为**定容零分配**：`SubstitutionPlan`（<= 15 条）+ 定容 `on_court` 缓冲 + 原地删除。`physics_budget::representative_engine_steps_allocation_probe` 恢复为 **500 ticks / 0 次引擎步进分配**。
- **WASM 兼容：**`cargo build --target wasm32-unknown-unknown` 通过；导出仍为**冻结的 15 项**（`memory` + 14 个 C-ABI 函数），无新增/删除导出，`imports` 为空。

验证命令：`cargo check --locked --offline -j 2 --workspace --all-targets` 通过；`cargo test --locked --offline --release -j 2 --workspace --all-targets` **161 passed / 0 failed / 1 ignored**（ignored 仍为 `bench_live_100_concurrent_memory_footprint`）；目标 Rust 文件 `rustfmt --edition 2021 --check` 与 `git diff --check` 通过；wasm32 release 构建通过、导出清单未变。Rust LSP 在此 workspace 仍无可用 server，诊断结果不可确认，不标记 LSP clean。

**尚未覆盖（留待后续任务，不得据此宣称 P1.5 全量完成）：**`GhostScreen` / `GortatSeal` / `FakeDhoKeep` / `Backdoor` / `ZoneHighLow` 均已实现运行时语义并有行为回归，但**只通过合成夹具验证，尚未写入 `configs/playbooks/*.toml` 的真实战术图**（只有 `ato_quick_three` 落了一张真实图）；区域联防高低位切换目前是**进攻端读取公开防守形状**，`zone high-low` 的**防守端联防高低位轮转**仍属 P1.6 范围；P1.6 的防守多米诺与轮换、P1.7 的 V2 隔离与 Native/WASM 逐位一致、以及最终 NBA 校准仍未执行。

---

### 12. P1.6 对手指定防守策略扩展（DEF2）、协同轮转、紧逼与收官轮换（2026-11-30）

**范围说明：**本节记录 P1.6 的实现与证据，按纠偏后的方法执行：进入任务前先建 todo 详细清单（#76–#86，11 条，审计→分片实现→实况回归→门禁→文档），逐条关闭。P1.6 已交付：DEF2 附加式后缀承载的对手指定防守策略、协同轮转、四项对手调整、边线双人紧逼、Peel Switch 实况验证、技能派生联防角色、P5/配额/guard tiers/末节 Stagger/Closing 与攻防换人。**这不代表 P1 完成**：P1.7 版本隔离与最终校准仍未执行。`TeamTacticsConfig` / `CompiledDefenseGameplan` / `TeamDefensePlan` 与 V1/V2 init-spec、checkpoint 冻结字节**均未改动**，未新增任何 `GameState` 字段。线上布局与运行时语义已写入 `docs/ARCHITECTURE.md` §2.4（DEF2 后缀）与 §9（策略语义）。

- **版本化载体（DEF2 后缀，附加式）：**`MatchInitSpecV2` 在冻结主体后依次链接 `PGB2` 与 `DEF2` 两个带魔数的后缀，读取器窥 `4 B` 魔数不匹配即回退，历史 V2 字节不变。`DEF2 = { magic "DEF2" (0x3246_4544), version = 2, CompiledDefenseStrategyV2 { teams: [Option<CompiledTeamDefenseStrategyV2>; 2] } }`（`teams[0]` Home / `teams[1]` Away），仅 `Some` 时写出。修订 `2` 字段序：`domino_rotation [u8;5]`、`opponent_adjustments`（≤ 8）、`lineup_constraints`（四项下限 + `closing_five_small_ball_exempt`）、`closing_lineup_ranks Option<[u8;5]>`、`stagger_groups Vec<[u8;2]>`（≤ 5）、`sideline_trap_enabled`、`possession_platoons Vec<[u8;2]>`（≤ 5）。`validate()` 拒收非置换的 domino、非法/重复收官名次、畸形同组对、非有限或越界的 `strength`、配额下限 > 5、自配对或重复入对的 platoon。**修订 `1` 兼容读取**：逐队读原三字段并补 `closing_lineup_ranks = None`、`stagger_groups = []`、`sideline_trap_enabled = false`、`possession_platoons = []`。DEF2 规范字节并入 `defenses_sha256`。`config_ir::defense_strategy_extension_tests` 3/3：v2 往返携带 version 2、v1 旧字节按默认值解码、拒收 version 99 / 重复收官名次 / 自配对同组 / 重复入对与自配对 platoon。
  **版本纪律（开放项）：**DEF2 v2 在本轮内两次**就地扩展**（`sideline_trap_enabled`、`possession_platoons`）而未升版——当前安全，因为仓库内没有任何黄金向量、fixture 或已发布工件依赖 DEF2 v2 字节（grep 仅命中 loader / config_ir / 测试）；**今后的规则**：一旦任何 fixture 或发布工件依赖 DEF2 v2，再改字段必须升版并为旧版保留读取器。
- **配置消费闭环：**球队 TOML `[tactics.defense_strategy]` → `RawDefenseStrategy`（`domino_rotation` 缺省为恒等，不再因全零数组被校验拒收）→ `compile_team_defense_strategy`（`validate()` 失败即 `ConfigError::Validation`）→ `ConfigBundle.team_defense_strategies`（按 `team_id` 键）→ `build_match_init_spec` 按 Home/Away 落入 `teams[0]/[1]` → canonical round-trip → 引擎跑 50 tick。`config_tests::compiled_defense_strategy_reaches_the_init_spec_and_the_engine` 断言 domino `[1,2,3,4,0]`、4 条调整、收官 `[0,5,6,7,8]`、同组 `[[0,1],[5,6]]`、边线紧逼开启、platoon `[[1,6]]`、DoubleOnCatch 目标 0 与 HackTarget；config 套件 9/9。
- **协同轮转（Domino）：**真实前场 `PassCompleted` 后以“看管新持球人”的防守槽为锚点，沿 `domino_rotation` 置换中含锚点的循环行走，`after[d] == before[domino_rotation[d]]`；恒等/无策略/教练锁为空操作；对位图恒为置换，**仅经 `defense_plans.matchups` 可观测，不占用 `debug_flags` bit 5（SagOff）**——早前误用 bit 5 的实现已撤销。回归：`domino_rotation_shifts_the_defense_when_the_ball_changes_hands`（helper 级）与 `domino_rotation_follows_a_real_frontcourt_pass_completion`（真实前场胸部传球在 `step_live_ball` 完成，5-循环按 `after[d]==before[(d+1)%5]` 精确轮转，恒等/无策略不动）。
- **对手调整每回合一次：**在 `assign_team_matchups_for_defense`（球权开始与教练清除对位覆盖时）末尾按对手 id 与种类应用，**绝不逐拍重算**（逐拍曾导致对位振荡并触发 `LooseBallFloorOOB`）；分配时 `handler_pos_idx = usize::MAX`，故“目标即持球人则跳过”的短路在回合开始处不生效（MismatchHunt 可能在回合开始把最强 POA 派到持球的弱投手身上，已记录为已知语义）。`MismatchHunt` 对调最强 `point_of_attack` 与最弱 `ThreePoint` 的看守；`PerOppSag` 把目标看守的 `help_shrink` 抬至 `max(·, min(72+20·strength, 92))` 并置 SagOff 位；`DoubleOnCatch`（Catch 态 + 弧顶以上三分点 + `strength>0` + 目标为空或持球人）与**边线双人紧逼**（`full_court_press && sideline_trap_enabled` 且 `|y| >= half_width-2.8`）均取“除持球人看守者与教练锁外最近者”为第二人，站位于持球人异侧髋部、不改对位、置 Blitz bit 6（与真实 Blitz 在 debug 帧不可区分，已记录）。`HackTarget`：`intentional_foul_mode` 且 `possession_tick >= 4` 时仅当目标（配置槽位或最高 `primary_creator`）持球才犯规，`FOUL_REACH_COMMON`，受害人为持球人。**全局行为变更（需知悉）：**凡 `intentional_foul_mode` 生效，犯规人恒为“当前看管持球人的防守人”（回退防守槽 0），不再固定为槽 0；此前没有任何测试断言旧归属。回归：`opponent_adjustments_react_to_the_observed_opponent_lineup`（helper 级）、`mismatch_hunt_lands_at_the_real_possession_start_and_stays_put`（自然开局含发球，回合开始处不变量成立，之后 10 tick 对位图逐 tick 不动）、`per_opp_sag_pulls_the_targets_defender_toward_the_paint`（位置位且协防目标更靠近护筐点 > 0.3 m；高于阈值 65 时该位仅来自调整）、`double_on_catch_sends_a_second_defender_at_a_catch_above_the_break`、`sideline_trap_commits_a_second_defender_when_the_handler_is_pinned_to_the_sideline`、`hack_target_fouls_only_the_configured_target_and_charges_its_guard`（目标不持球不开判罚；持球则开判罚且犯规人 = 看守者；夹具必须用比赛级 `intentional_foul_policy = ForceEnabled`，因为 Stage 2 每拍按策略重推 `intentional_foul_mode`，直接写 state 会被覆盖）。
- **Peel Switch（既有实现，本轮首次有针对性模拟）：**`peel_switch_swaps_the_beaten_guard_with_the_low_man_on_a_drive`：突破者距筐 3.0 m、领防人落后 1.2 m、低位护筐人距突破者 1.5 m，一步后被过者与低位人对位互换、保持置换、两者 bit2（PeelSwitch）置位；开关关闭时无换位无标记。
- **联防 2-3 技能派生角色：**`zone_roles_follow_skill_so_the_best_rim_protector_anchors_the_paint`：互换阵容槽位顺序后，最强护筐者仍锚定油漆区、原中锋落在外围，角色由 `rim_protection`/`point_of_attack` 派生而非槽位顺序。
- **轮换消费（P5/配额/guard tiers/末节 Stagger/Closing）：**`lineup_constraints_drive_the_p5_rotation_tier`（helper 级：违规计数、五小豁免、零下限无违规）与 `closing_lineup_stagger_groups_and_guard_tier_coverage_shape_the_rotation`（规划器级：收官名次在 Q4 1100 ds 恰产生 5 条 tier-4 换人、Q3 3000 ds 为零；同组搭档在场规则；五外线阵容对双塔对手恰产生 1 条 tier-5 换人且换入者 `guard_tiers[4]`，无对手上下文则不动）。
- **攻防换人（语义解读，供纠正）：**原目标中的“攻防换人”在 ARCHITECTURE.md 中没有设计定义，本轮按**按球权侧的进攻/防守专家轮换**实现：`possession_platoons = [[进攻专家名次, 防守专家名次], ...]`，仅在 Q4/OT 且 `game_clock_ds <= 1200` 且“即将进攻方”已知时生效——`upcoming_offense_side(&GameState)` 在 `InboundSetup` 取活动 `inbound_context.side`、在 `Timeout` 取挂起栈最近一条 `SuspendedGameState::Inbound`，裁决待提交/节间/活球返回 `None`（**绝不猜测**）；本方即将防守且进攻专家在场 → 换上防守专家，本方即将进攻且防守专家在场 → 换回；tier 5 上报，受 P0 保护锁、同组搭档规则与 FIBA 再入场锁约束。未配置时零影响。**若原意是别的含义（例如仅指 P5 两端功能配额），此项需要改向。**回归：`possession_platoons_follow_the_upcoming_possession_side_in_the_clutch`（即将防守 → 1 条 (0→10, tier 5)；即将进攻/未知/窗口外/未配置 → 空；镜像换回；P0 锁否决）与 `upcoming_offense_side_reads_the_live_or_suspended_inbound`（`step_with_batch_ai` 跑到真实发球 → 活动发球方；暂停挂起 → 同一方；裁决待提交 → `None`）。
- **门禁与证据：**`cargo check --locked --offline -j 2 --workspace --all-targets` 0 error / 0 warning；`m3_m4_rules_rotation` **26/26**（P1.6 相关 11 条：domino ×2、adjustments ×2、constraints、closing/stagger/tier、double、sideline、hack、zone、peel、platoon、upcoming）；DEF2 单测 3/3；config 9/9；`physics_budget` 4/4（500 步分配探针零分配、50 子步上限）；`verify_wasm`：**15 个冻结导出**（`memory` + 14 个 C-ABI，imports 为空）、27 pages ≤ 64、初始化后 0 次 `memory.grow`、`rolling_hash[0..200]` 与 Native 逐位一致——且对等用的 spec **带完整 P1.6 策略块**（17496 B，native 参照由 `hoops-cli trace-hashes --rule nba --home boston_five_out --away mile_high_hub --seed 42 --ticks 200` 重生成，wasm 由当前树重建），即新防守数学在 wasm32 下与原生确定性一致；`cargo fmt --all -- --check` 0 差异（`hoops-server` 的 `archive_store.rs` / `live_actor.rs` 存在 P1.6 之前遗留的排版漂移，已由 `cargo fmt` 归一，纯空白）；`git diff --check` 干净；全量 `cargo test --locked --offline --release -j 2 --workspace --all-targets` **179 passed / 0 failed / 1 ignored**（ignored 仍为 `bench_live_100_concurrent_memory_footprint`）。Rust LSP 仍无可用 server；lens 诊断仅为 advisory（测试内 `unwrap` 与全套惯例一致；`plan_ai_substitutions` 圈复杂度 62→137，规划器本就是单体，未在本轮重构）。

**尚未覆盖 / 风险（不得据此宣称 P1.6 之外的事项完成）：**
- `configs/teams/mile_high_hub.toml` 内部张力：`closing_lineup_ranks [0,5,6,7,8]` 与 Q4 轮换节段目标 `[0,1,2,3,4]`（2400→0 ds）相左，Q4 ≤1200 ds 时 P4 节段块与收官块会计划相反的换人，仅靠 P0 保护锁抑制；1000 tick 的审计跑不到 Q4，**该交互未经实测**。platoon `[[1,6]]` 与同组对 `[[0,1],[5,6]]` 共享名次 1/6，同组规则会按设计否决部分攻防换人，同样未经整场实测。
- 攻防换人与收官/同组逻辑只有规划器级与派生函数级回归，**没有驱动到真实 Q4 死球的整场回归**。
- 联防 2-3 有技能派生角色与随球平移锚点，但**没有独立的球侧高低位防守轮转规则**（§11 已列为 P1.6 待办，仍未做）。
- 对手调整在回合开始处不做“目标即持球人”短路、DoubleOnCatch/边线紧逼与 Blitz 共用 bit 6、犯规人归属全局变更——均为已记录的语义，若需改变须有明确要求。
- DEF2 v2 就地扩展的版本纪律见上。

验证命令：`cargo check --locked --offline -j 2 --workspace --all-targets`；`cargo test --locked --offline --release -j 2 -p hoops-core --lib defense_strategy_extension`；`cargo test --locked --offline --release -j 2 -p hoops-config --test config_tests`；`cargo test --locked --offline --release -j 2 -p hoops-core --test m3_m4_rules_rotation`；`cargo test --locked --offline --release -j 2 -p hoops-core --test physics_budget`；`cargo build --locked --offline --release -j 2 -p hoops-cli && target/release/hoops-cli trace-hashes --rule nba --home boston_five_out --away mile_high_hub --seed 42 --ticks 200 --out-htr target/verify/hoops_native.htr --out-spec target/verify/hoops_wasm_spec.bin && cargo build --locked --offline --release -j 2 --target wasm32-unknown-unknown -p hoops-core && node scripts/verify_wasm.mjs`；`cargo fmt --all -- --check && git diff --check`；`cargo test --locked --offline --release -j 2 --workspace --all-targets`（输出重定向到文件后按 `test result` 行求和）。

**下一个动作：**`p1-verification`（P1.7：V2 版本路由、新旧黄金向量、Linter Layer 1–3、NBA/FIBA 完赛与 240/200 分钟及加时、Native/WASM 逐位一致、内核硬限制）。按契约**先建 todo 详细清单（≥5 条，带命令与验收）再 `start`**。

---

### 13. P1.7 核验：V2 隔离、黄金向量、Linter 1–3、完赛与分钟、Native/WASM 对等、硬限制（2026-11-30）

**方法：**todo #87–#95（只读审计 → V2 路由回归 → 冻结 V2 黄金向量 → Linter 三层整场 → 完赛+加时 → 240/200 分钟 → 整场 Native/WASM 对等 → 硬限制实测 → 门禁/交接/关闭），依赖链于审计之后。原目标 P1.7 中的 **NBA 指标区间归 `p1-calibration`**（任务树契约明确“最后做”），本节不将其标绿。

#### 13.1 审计矩阵（#87，只读，2026-11-30）

| 子项 | 已有证据 | 缺口 | 处置 |
|---|---|---|---|
| V2 版本路由 | `MatchInitSpecV2::decode_compat` / `read_canonical_le_compat` / `from_legacy`（`config_ir.rs` 2377/2397/2414）、`EngineCheckpointSnapshotV2::decode_compat`（`state.rs` 2032）、`wal.rs` 双文件名读取；`m0_core::legacy_v1_artifacts_still_decode`（旧 spec / checkpoint / Public / Debug / player slot / 106 条旧事件解码 + 旧 spec 逐字节往返）、`current_v2_artifacts_round_trip`、`v2_play_graph_extension_is_additive_and_round_trips` | 未知版本拒收的显式断言；内嵌 V1 spec 的旧 `.hreplay` 经 compat 重演无回归（`hoops-output` 仅有 `test_self_contained_hreplay_independent_of_disk_configs`） | #88 |
| 黄金向量 | 仅 `crates/hoops-core/tests/fixtures/legacy_v1/`（旧字节）与 `rng_philox_v1_golden.json` | **没有冻结的当前 V2 字节**（`current_v2_artifacts_round_trip` 只是往返，不是冻结样本） | #89 |
| Linter Layer 1–3 | §12.2：L1 = 过程审计 `lint_match`（`audit_tests::test_audit_linter_full_game_nba_and_fiba` 整场两规则集；CLI `lint`）；L2 = CRN 配对 A/B（`ab.rs`，`paired_complete_games_expose_effect_of_pace_below_75`；CLI `audit`）；L3 = 留出验收集 Metrics 1–6（`calibrate.rs` / `realism.rs`；CLI `calibrate`） | 本轮尚未整场实跑三层并记录；L3 的 NBA 指标区间属 `p1-calibration` | #90 实跑记录；L3 红则如实记红，不弱化 |
| 完赛 + 加时 | `config_tests::full_games_count_minutes_once_and_replace_disqualified_players`：NBA seed 42 + FIBA seeds 1–12（vs `twin_towers_grit`）共 13 场到 `Finished`，`end_reason == Normal` | 显式加时完赛：分钟公式随实际节数走，这些种子是否进入加时未知 | #91 强制常规赛打平进加时 |
| 240/200 分钟 | 同上测试：每队 Σ分钟 == `(quarter_sec×40 + OT 数×ot_sec×10)×5`，含 `clock_adjustments_ds`；NBA 144 000 ds = 240 min，FIBA 120 000 ds = 200 min，每加时 +25 min | 加时路径的显式验证 | #92 复用 #91 夹具 |
| Native/WASM 对等 | `scripts/verify_wasm.mjs`（200 tick；仅回放 PostWhistle Confirm/Close）与 `step_with_batch_ai` 发出的唯一指令种类一致，故整场对等无需指令回放工具；`compare_wasm_engines.mjs` 为 wasm 对 wasm（默认 200k tick） | 从未跑整场；整场 WASM 是否仍 ≤ 64 pages 且初始化后 0 次 `memory.grow` 未知 | #93 NBA + FIBA 整场 |
| 硬限制 | `physics_budget`：`representative_engine_steps_allocation_probe`（500 步零分配）、`bounded_projectile_parameter_sweep_stays_within_fifty_arithmetic_steps`、`normal_ten_actor_ccd_tick_has_no_heap_allocations`；lib `shot_sweep_respects_terminal_substep_count_and_duration_budget`（终端 2 ms / 子步）；`MAX_HREPLAY_MANIFEST_BYTES = 2_097_152`（编解码强制）；`LIVE_POOL_CAP_BYTES = 64 MiB`；`bench_live_100_concurrent_memory_footprint`（`server_integration.rs:771`，`#[ignore]`，约数分钟） | 100 场 VmHWM 从未在 goal 内实跑；整场 `.hreplay` 实际大小未测；45 对 / `ContactAndFoulRoll <= 64` 的显式断言未定位；bench 吞吐未在本轮记录 | #94 逐门实跑，未跑不标绿 |

#### 13.2 V2 版本路由回归（#88）

- 新增 `m0_core::unknown_spec_revision_is_rejected_not_guessed`：`schema_version = 99` 的 spec 被 `decode_compat`、`read_canonical_le_compat` 以及内嵌它的 `ReplayManifest::read_canonical_le` 一致拒收（`UnsupportedVersion { 99 }`——V1 读取器同样校验版本，不存在“猜读”）；截断 1 B 的 checkpoint `decode_compat` 报错而非半读。
- 新增 `m0_core::legacy_hreplay_manifest_with_v1_spec_still_decodes_and_replays`：手工拼装 `[legacy V1 spec][空指令][None verification]` 的旧 `.hreplay` manifest，经 `read_canonical_le_compat` 升级为 V2（tunables 修订 2 + 默认物理数组），指令与校验段为空，并能构造引擎跑 50 tick。
- 新增 `wal.rs` 单元测试 `read_init_spec_bytes_prefers_v2_then_accepts_v1_archive_name`：仅 `init_spec_v1.bin` 可读、两者并存 V2 优先、皆无则 `WalError::Io`。
- 命令/结果：`cargo test --release -p hoops-core --test m0_core` **13 passed / 0 failed / 1 ignored**（ignored = 13.3 的生成器）；`cargo test --release -p hoops-server --lib read_init_spec_bytes` 1/1。

#### 13.3 冻结当前 V2 黄金向量（#89）

- `crates/hoops-core/tests/fixtures/current_v2/`：`match_init_spec_v2.bin`（9 159 B；合成 spec + 一张 PGB2 图 + 一份全字段 DEF2 策略，使两个附加后缀的布局一并冻结）、`engine_checkpoint_v2.bin`（5 853 B，200 tick 后）、`public_frame_v2.bin`（124 B）、`debug_frame_v2.bin`（118 B）、`player_slot_v2.bin`（10 B）、`events_v2.bin`（16 条，452 B）+ `events_count.txt`。
- 生成器 `m0_core::write_current_v2_golden_vectors`（`#[ignore]`，`HOOPS_WRITE_GOLDEN_V2=1` 门控，只写 `current_v2/`）；回归 `current_v2_golden_vectors_decode_byte_exact`：全部用**严格 V2 读取器**解码并逐字节再编码一致，事件序号连续且流无尾随字节。
- `legacy_v1/` 七个文件 mtime 仍为 11-28，未被触碰；`legacy_v1_artifacts_still_decode` 原样通过。
- **风险：`fixtures/legacy_v1/` 与 `fixtures/current_v2/` 均为未跟踪文件（`git status` 显示 `??`），必须提交，否则黄金向量不随仓库持久。**规则：`current_v2/` 只允许因有意的、写入文档的布局变更而重生成，绝不为让测试通过而刷新。
- 套件 ignored 计数自此为 **2**（`bench_live_100_concurrent_memory_footprint` 与生成器）。

#### 13.4 Linter Layer 1–3 整场实测（#90）

- **L1**（`hoops-cli lint --max-ticks 600000`）：NBA seed 42：30 245 tick，116–113，违规 0，passed；FIBA seed 7：25 022 tick，102–98，违规 0，passed。套件回归 `audit_tests::test_audit_linter_full_game_nba_and_fiba` 同口径通过。
- **L2**（`hoops-cli audit --games 10 --exp-id 11 --seed 42`，pace 12→18 的 CRN 配对）：10/10 对完赛，`mean_delta_margin = −0.2`，CI95 [−15.8, +12.5]——该微小节奏差对分差无可判定效应（CI 跨 0）；机制本身（CRN 种子表、完赛配对、CI）正常，可判定因果由套件回归 `paired_complete_games_expose_effect_of_pace_below_75`（更大对比度）覆盖。
- **L3**（`hoops-cli calibrate --games 50 --exp-id 11 --seed 42`）：`within_targets = false`，**5 项红**：PPG 124.63（带 110–118）、pace 113.13（96–102）、FTA/FGA 0.201（0.23–0.30）、PF 12.51（17–21）、AST% 0.527（0.60–0.66）；**6 项绿**：3PA 0.410、ORB 0.272、TOV 0.141、eFG 0.545、拥堵 0.020、最小间距中位数 2.42 m。按任务树契约，L3 的 NBA 区间归 `p1-calibration`，此处如实记红，不改门槛、不弱化 lint。与 11-28 的 50 场相比：TOV 0.170→0.141（进带内）、PF 14.13→12.51、pace 110.05→113.13、PPG 115.92→124.63——这些漂移是校准任务的起点数据。

#### 13.5 显式加时完赛与 240/200(+OT) 分钟核算（#91、#92）

- 新增 `config_tests::tied_regulation_goes_to_overtime_and_minutes_follow`：NBA seed 42 与 FIBA seed 7（vs `twin_towers_grit`）整场跑动，**Q4 每个 tick 把两队 `score_on_court` 强制为相同**（取较大者、清官方覆写），终场哨响必为平局进入加时；加时期间不干预。断言 `Finished`、`end_reason == Normal`、`quarter >= 5`、加时 tick > 0，并对两队断言 `GameEnded.final_court_time_ds` 之和与逐帧走表分钟（含 `ClockAdjusted` 修正）均等于 `(quarter_sec×40 + OT 数×ot_sec×10)×5`。
- 实测：NBA 1 个加时（3 396 tick），每队 159 000 ds = 240 + 25 min；FIBA 1 个加时（3 276 tick），每队 135 000 ds = 200 + 25 min。原有 13 场回归 `full_games_count_minutes_once_and_replace_disqualified_players` 继续覆盖常规时间的 240/200。
- 命令：`cargo test --release -p hoops-config --test config_tests tied_regulation_goes_to_overtime -- --nocapture` → 1 passed（约 2 s）。

#### 13.6 Native/WASM 整场逐位一致（#93）

- 参照：`hoops-cli trace-hashes --rule nba|fiba --home boston_five_out --away mile_high_hub --seed 42|7 --ticks 600000`（完赛即停）：NBA 30 245 条记录（终值 `c109a538…`）、FIBA 25 022 条（终值 `b0f2ec4c…`）；spec 为当前配置（含 mile_high_hub 的完整 P1.6 DEF2 策略块）。
- `node scripts/verify_wasm.mjs <spec> <htr>`：**两规则集整场 `rolling_hash[0..30244]` / `[0..25021]` 与 Native 逐位一致**；15 个冻结导出（`memory` + 14 C-ABI，imports 为空）；初始 17 pages、初始化后 27 pages（≤ 64），**整场 0 次 `memory.grow`**；`0xFFFF_FFFE` 容量探测与幂等重试通过。Node 侧耗时 5.04 s / 4.27 s。
- 结论：`step_with_batch_ai` 发出的唯一外部指令是 PostWhistle 的 Confirm/Close，脚本驱动与之一致，整场对等无需指令回放工具；wasm32 下的全部浮点路径（含 P1.6 新防守数学）与原生确定性一致。

#### 13.7 内核硬限制独立实测（#94，逐门实跑，数值如下）

| 硬限制 | 命令 / 回归 | 实测 | 状态 |
|---|---|---|---|
| 主循环 10 Hz、吞吐 | `hoops-cli bench --rule nba --ticks 30000` | 30 000 tick / 0.9467 s = **31 688.7 ticks/s**（1 tick = 100 ms 由构造保证） | 绿 |
| 终端区间 2 ms、每拍 ≤ 50 算术子步 | lib `shot_sweep_respects_terminal_substep_count_and_duration_budget`；`physics_budget::bounded_projectile_parameter_sweep_stays_within_fifty_arithmetic_steps` | 2 passed | 绿 |
| 45 对单圆 Dykstra、CCD 零分配 | `physics_budget::normal_ten_actor_ccd_tick_has_no_heap_allocations`（显式断言 `MAX_PLAYER_CIRCLE_PAIRS == 45`） | 10 actor 一拍 0 次堆分配 | 绿 |
| `ContactAndFoulRoll <= 64` | `m0_core::test_rng_budget_saturated_65th_call_aborts_debug_and_release` | 第 65 次采样触发 `RngCounterSaturated { budget: 64 }` 有序中止（debug/release，WASM ABI 返回码 4） | 绿 |
| 热路径零分配 | `physics_budget::representative_engine_steps_allocation_probe` | 500 步 0 次引擎步进分配 | 绿 |
| WASM ≤ 64 pages、初始化后 0 `memory.grow` | `verify_wasm.mjs` 整场（13.6） | NBA / FIBA 整场均 27 pages、0 grow | 绿 |
| Live 64 MiB、100 场并行 VmHWM < 512 MiB | `server_integration::bench_live_100_concurrent_memory_footprint -- --ignored`（goal 内首次实跑） | games = 100，target_tick = 900，稳态 48 s；VmHWM：创建前 10 600 → 创建后 55 740 → 稳态 94 068 → **终值 95 248 KiB（≈93 MiB）**；`LIVE_POOL_CAP_BYTES = 64 MiB` 由池强制 | 绿 |
| 归档 `.hreplay ≤ 2 MiB` | `hoops-cli run --hash-chain --max-ticks 600000`（整场） | NBA 7 880 B、FIBA 7 544 B（`MAX_HREPLAY_MANIFEST_BYTES = 2_097_152` 编解码强制）；两者终值哈希与 13.6 的 `trace-hashes` 完全一致 | 绿 |
| V1 Public 124 B / Debug 118 B / Footwork 16 B / 零 padding | `m0_core::current_v2_golden_vectors_decode_byte_exact`（124 / 118 / 10 B 逐字节）、lib `footwork_telemetry_encodes_gather_pivot_and_release_flags`（16 B）、`m0_core::test_canonical_le_bytes_8_rules_and_rejections`（非零 reserved/padding 拒收） | 全部通过 | 绿 |

#### 13.8 门禁与证据汇总（#95）

- `cargo fmt --all -- --check` 0 差异；`git diff --check` 干净；`cargo check --locked --offline -j 2 --workspace --all-targets` 0 error / 0 warning。
- 全量 `cargo test --locked --offline --release -j 2 --workspace --all-targets`（输出重定向后按 `test result` 行求和）：**184 passed / 0 failed / 2 ignored**。两条 ignored 均为设计内且本轮已显式实跑：`write_current_v2_golden_vectors`（生成器，13.3）与 `bench_live_100_concurrent_memory_footprint`（13.7，55 s，VmHWM 95 248 KiB）。
- 新增回归清单（P1.7）：`m0_core::unknown_spec_revision_is_rejected_not_guessed`、`m0_core::legacy_hreplay_manifest_with_v1_spec_still_decodes_and_replays`、`m0_core::current_v2_golden_vectors_decode_byte_exact`、`wal::tests::read_init_spec_bytes_prefers_v2_then_accepts_v1_archive_name`、`config_tests::tied_regulation_goes_to_overtime_and_minutes_follow`。
- **约束升级：`fixtures/current_v2/` 已冻结 DEF2 v2 与 PGB2 后缀字节**，依 12 节的版本纪律，今后任何 DEF2 v2 字段变更都必须升版并保留旧版读取器，不得再就地扩展。

**尚未覆盖 / 风险（不得据此宣称 P1 完成）：**
- L3 的 NBA 指标区间 5/11 为红（PPG、pace、FTA/FGA、PF、AST%），按契约归 `p1-calibration`；本节只证明 L1/L2 机制与 L3 可运行、口径正确。
- `fixtures/legacy_v1/` 与 `fixtures/current_v2/` 均为未跟踪文件，**必须提交**，否则 V1 兼容与 V2 冻结样本不随仓库持久。
- 冻结的 V2 spec 是内核合成夹具（非真实配置）；真实配置（含 mile_high_hub 的 DEF2 块）的往返由 config 回归与整场 Native/WASM 对等覆盖，但没有冻结成字节。
- `compare_wasm_engines.mjs`（wasm 对 wasm）本轮未跑，非契约要求。
- Rust LSP 仍无可用 server；lens 诊断仅为 advisory（测试内 `unwrap` 与全套惯例一致）。

验证命令：`cargo test --locked --offline --release -j 2 -p hoops-core --test m0_core`（13/0/1）；`-p hoops-server --lib read_init_spec_bytes`（1/1）；`-p hoops-config --test config_tests tied_regulation_goes_to_overtime -- --nocapture`（1/1）；`target/release/hoops-cli lint --rule nba|fiba --home boston_five_out --away mile_high_hub --seed 42|7 --max-ticks 600000`；`hoops-cli audit --games 10 --exp-id 11 --seed 42`；`hoops-cli calibrate --games 50 --exp-id 11 --seed 42`（exit 1，5 项红）；`hoops-cli trace-hashes --rule nba|fiba --seed 42|7 --ticks 600000 --out-htr … --out-spec …` + `node scripts/verify_wasm.mjs <spec> <htr>`；`hoops-cli bench --ticks 30000`；`hoops-cli run --hash-chain --max-ticks 600000 --out-dir …`；`cargo test -p hoops-server --test server_integration bench_live_100_concurrent_memory_footprint -- --ignored --nocapture`。

**下一个动作：**`p1-calibration`（NBA 官方校准：以 13.4 的 50 场数据为起点，固定配置/匹配、命令、exp_id、CLI seed 与实际 XOR seed，用共同种子的官方 gate 建立可重跑基线并预留独立种子验收；每轮只验证一个明确机制假设，不调门槛、不挑样本、不循环扫参）。按契约**先建 todo 详细清单（≥5 条，带命令与验收）再 `start`**。

---

### 14. P1 官方 NBA 校准（p1-calibration，2026-11-30）

**方法：**todo #96–#103（只读审计 → 可重跑基线/确定性 → 口径核验 → 机制 A 节奏 → 机制 B 犯规罚球 → 机制 C 助攻（单旋钮 A/B → 官方 gate，链式）→ 独立种子 7/13/99 验收 → 门禁/§14/关闭）。纪律：每轮只验证一个明确机制假设；记录因果/收益/代价；不调门槛、不挑样本；同一机制两轮无进展即停并记录原因；全部 NBA 指标在官方 gate 与独立种子上都通过才记完成。

#### 14.1 审计矩阵（#96，只读）

**管线事实：**`run_calibration_check(spec, exp_id, games, max_ticks)` 调用 `evaluate_realism_batch(spec, games, spec.seed ^ exp_id, max_ticks)`，故 **实际批次种子 = CLI seed ^ exp_id**（42 ^ 11 = **33**）；A/B 配对种子 = `sha256(base_seed ‖ exp_id ‖ …)[0..8]`（CRN，`BOOTSTRAP_BASE_SEED ^ exp_id`）。NBA 带区间（`calibrate.rs`）：PPG 110–118、pace 96–102、ORTG 96–130、eFG 0.52–0.57、3PA 0.36–0.44、FTA/FGA 0.23–0.30、FT% 0.66–0.88、ORB 0.22–0.28、TOV 0.12–0.16、PF 17–21、AST% 0.60–0.66、拥堵 < 0.03、最小间距中位数 ≥ 2.15 m。公式（`realism.rs`）：TOV% = TOV/(FGA + 0.44·FTA + TOV)；pace = 48·avg_poss/game_minutes（possessions 由分析投影器估计，减去 ORB）；PPG = 总分/2；3PA share = TPA/FGA；FTR = FTA/FGA；ORB% = ORB/(ORB+DRB)；PF/队 = 总犯规/2；eFG = (FGM + 0.5·TPM)/FGA；AST% = AST/FGM。

**当前基线（13.4，50 场，exp 11，seed 42 → 批次 33）：**红 PPG 124.63 / pace 113.13 / FTR 0.201 / PF 12.51 / AST% 0.527；绿 ORTG 108.9 / eFG 0.545 / 3PA 0.410 / ORB 0.272 / TOV 0.141 / 拥堵 0.020 / 间距 2.42 m。

**历史（§2.3/§3）：**工作树未定稿实验 boston `pace 58→12`、`shot_zone_bias_3 → [0.45,−0.25,−0.26]`；P1 前 10 场 PPG 121.15 / pace 112.0 / TOV 0.181 / PF 15.1 / AST 0.512，当时 FTR 0.255 为绿；历史 30 场最佳（球队 pace 0/13、`decision_softmax_temp_base 0.20`、`transition_push_scale 0.10`、zone bias [0.51,−0.19,−0.20]、foul 0.13/0.06）到 pace 102.85 / AST 0.6677（两项仍越界，仅作参考）。

| 失败指标 | 机制假设 | 旋钮 / 代码路径（当前值） | 历史证据 |
|---|---|---|---|
| pace 113.1 → 96–102 | 回合过短：快攻窗口过多/过早出手；持球等待更好出手的估值偏低 | `transition_push_scale` 1.0（快攻窗口 `20 + push·26` tick）、`decision_softmax_temp_base` 0.14、`epv_urgent_shot_clock_ds` 40、`epv_hold_clock_params [20,160,0.25]`、`epv_hold_horizon_ds` 5、`pace_tempo_scale` 1.0（`offense.rs:2003`）；球队 `pace`（12/56）经 `engine/mod.rs:1251` | 球队 pace 58→12 几乎无效（仍 113）；push_scale 0.10 + 温度 0.20 曾到 102.85 |
| FTR 0.201 → 0.23–0.30；PF 12.5 → 17–21 | 接触犯规机会/概率偏低：P1 物理改动（接触恢复 6 拍截断重复接触、肩宽 0.14）后犯规同步下滑 | `shooting_foul_contact_base` 0.11（`mod.rs:126–132`，消费于 4761）、`reach_foul_contact_base` 0.035（`offense.rs:1573/2452`）、`charge_block_contact_scale` 0.14、`contact_params[0]` 6.0；突破频度（EPV drive） | 历史 foul 0.13/0.06 时 FTR 0.255 为绿 |
| AST% 0.527 → 0.60–0.66 | 无助攻出手（单打/补篮/持球）占比高；认定窗口偏严 | 助攻认定 `dribbles_since_catch <= 8`（`offense.rs:3324`，代码常量）、`epv_gamma_extra` 0.92 / `epv_extra_pass_min_rem_shot_ds` 12、`pass_vs_shoot` 倾向 | 历史最佳 0.6677（决策结构变化可推高） |
| PPG 124.6 → 110–118 | 派生量：PPG ≈ pace × ORTG/100；pace 降到 100 时 ORTG 108.9 → 约 109（略低于 110），需 FTR/ORTG 同升 | 随 A/B 两机制 | 耦合：TOV 可能随回合变长上升（带 0.12–0.16），eFG 可能突破 0.57 上限，ORB 0.272 临近 0.28 |

#### 14.2 可重跑基线与确定性（#97）

- **固定配置**：当前工作树（含两个未定稿实验值：boston `pace = 12`、`shot_zone_bias_3 = [0.45, −0.25, −0.26]`，以及 P1.5/P1.6 的 `ato_quick_three.toml` 与 mile_high_hub DEF2 块）；匹配 `boston_five_out` vs `mile_high_hub`，NBA 规则。
- **命令**：`target/release/hoops-cli calibrate --rule nba --home boston_five_out --away mile_high_hub --games 50 --exp-id 11 --seed 42`；**实际批次种子 33**（42 ^ 11）。
- **确定性**：并行连跑两次，`realism` 段 JSON 逐字节相同；数值与 13.4 一致：PPG 124.63、FGA/队 100.69、3PA 0.4100、FTR 0.2013、ORB 0.2722、TOV 0.1414、PF 12.51、pace 113.13、ORTG 108.92、eFG 0.5451、FT% 0.7320、AST% 0.5266、拥堵 0.0201、间距 2.4199 m；`within_targets = false`，红：PPG、pace、FTR、PF、AST%。两次 50 场并行耗时约 28 s，单轮 A/B（10 场）与官方 gate 均可低成本复跑。
- 卫生决定：把「boston `pace` 恢复到提交值 58」作为机制 A 的第一个单旋钮实验，一并消除未定稿实验值。

#### 14.3 事件→统计口径核验（#98）

- 逐条对照（均为 NBA / Basketball-Reference 定义）：possessions = FGA + 0.44·FTA − ORB + TOV（`analytics.rs::build_efficiency_snapshot`，双方各算后取均值供 pace 使用）、ORTG = 100·pts/poss、ORB% = ORB/(ORB + 对手 DRB)、TOV% = TOV/(FGA + 0.44·FTA + TOV)（Four Factors）、eFG = (FGM + 0.5·TPM)/FGA、3PA share = TPA/FGA、FTR = FTA/FGA、AST% = AST/FGM、PF/队 = 总犯规/2、PPG = 总分/2、pace = 48·avg_poss/走表分钟（含加时归一化）。事件→计数：助攻随命中事件 `assist_roster_idx` 计入、逐罚计 FTA、`TurnoverCommitted` 计 TOV、`FoulAssessedRecord` 计 PF、`ReboundSecured` 区分 ORB/DRB 并排除死球团队篮板（`boxscore.rs`）。
- 重构：逐场公式从 `evaluate_realism_batch` 的闭包抽为纯函数 `per_game_metrics(&GameTotals)`，**无行为变化**——重构后官方 gate 的 `realism` JSON 与重构前逐字节相同。新增单测 `per_game_metrics_follow_the_nba_definitions`（合成 110 分/队比赛逐项对照）与 `pace_normalises_an_overtime_game_to_48_minutes`（53 min 加时归一化、零走表/零篮板护栏）；`cargo test -p hoops-audit --lib` 3/3。
- 结论：口径正确，不改任何公式去迎合数据。A/B 方法：CLI 无 tunable 覆写参数，但 `ConfigBundle` 运行时读 TOML，每个实验只改一处 TOML，用**相同种子**（exp 11，seed 42 → 批次 33 起）跑 10 场对比均值，官方 50 场 gate 作裁决；CLI 的 A/B 仅对分差给 CI，指标均值差不另造工具。

#### 14.4 机制 A 轮次日志（#99）：回合数与节奏

- **A0 基线（10 场，批次种子 33–42）**：PPG 121.95、pace 112.76、ORTG 108.16、eFG 0.5419、3PA 0.4260、FTR 0.2086、PF 13.00、ORB 0.2749、TOV 0.1456、AST 0.5075、拥堵 0.0194、间距 2.4224 m。
- **A1 boston `pace` 12→58**：pace **+13.46**（126.22）、PPG +19.15、AST +0.042 → 方向相反，**拒绝**。这推翻了 14.1 中“球队 pace 几乎无效”的推断：它是强杠杆（≈ +0.29 回合/48 每点），只是 12 已近下限。
- **A1b boston `pace` 12→0**：pace −3.15（109.61）、PF −1.0、FTR −0.018 → 旋钮饱和且恶化本已红的犯规项，**拒绝**；该机制两轮无进展即停，配置保留 12（现已成为有证据的选择）。
- **A2 `transition_push_scale` 1.0→0.5**：pace −1.69（111.07）、PPG +3.5、ORTG +3.8、PF −1.3、FTR −0.017 → 小效应且恶化犯规项，**拒绝**，恢复 1.0。
- **机制定位（3 场基线比赛 657 回合的 Public 帧诊断，`target/verify/diag/poss.js`）**：每回合走表时长均值 13.15 s（中位 12.5、p25 8.5、p75 16.9），停表死球仅 0.73 s/回合；2880 s / 13.15 s ≈ 219 回合/场 → 109.5/队，与 pace 指标一致。要到 100 回合/队需每回合走表 **14.4 s（+1.25 s，+9.5%）**。分解：回合开始→首次出手 11.0 s（中位 11.0；<6 s 的快攻出手占 19.6%），首次出手时进攻时钟剩余均值 12.8 s；推进过半场仅 2.1 s（NBA 约 4–5 s）；每回合出手飞行 1.15 次，无出手回合 16%。结论：差距分布在“推进过半场过快”与“半场首投过早”两处，而非快攻比例或死球时间。
- **A3 `decision_softmax_temp_base` 0.14→0.20**：pace +0.34（无改善）、ORB 0.2843 越界、ORTG −1.4、eFG −0.006、AST −0.007 → **拒绝**，恢复 0.14。历史值是组合效应，不可迁移。至此机制 A 的 4 个旋钮两两无进展，按契约**停止扫参、回到功能路径**。
- **细化诊断**：96% 的回合从后场开始；持球人 **2.2 s 过半场**（NBA 进球后约 3.5–4.5 s），过半场后到首投 ~9 s 合理。代码事实（`offense.rs::compute_offense_kinematic_target` 第 1 分支）：持球人在后场以 **0.88（快攻）/ 0.78（非快攻）** 的最大速度比例冲向 `x = attack_dir·4.5`，即使进球后发球也全速——这是功能缺陷而非参数。
- **A4 功能修复（已接受，带回卖）**：新增 `WALK_UP_ADVANCE_SPEED_FACTOR = 0.42`，非快攻（进球后发球、死球重启）持球人走着把球带上来，快攻分支 0.88 不变；纯 f64、无分配、无线上改动。回归 `m3_m4::handler_walks_the_ball_up_after_a_restart_but_pushes_in_transition`（同场景：非快攻推进 < 3.5 m/s，快攻快 1 m/s 以上）通过；check 0/0。10 场：pace −2.14（110.63）、PPG +4.0、ORTG +4.6、eFG +0.019（0.5609，贴近上限）、FTR −0.021、PF −1.25、TOV −0.015、AST +0.014。
- **结构性发现（决定顺序）**：每个“放慢”杠杆都同向压低犯规并抬高 eFG——仿真犯规几乎只来自转换/早攻的突破接触，半场进攻几乎不造犯规（PF/回合 ≈ 0.115，NBA ≈ 0.19）。节奏与犯规**负耦合**：先修节奏只会让 PF/FTR 更红。决定：A4 作为真实性修复保留（犯规代价由 B 承担）；机制 A 本阶段以“有证据的未达”关闭，**节奏收尾（A'）改到 B、C 之后**（进球后发球走表计时 + 推进 realism，目标 pace ≤ 100，因 B 会抬高 ORTG，PPG = pace·ORTG/100 需 pace 更低才能进带）。
- **50 场复核（方法论修正）**：CRN 配对只在首次 RNG 分叉前有效，之后比赛混沌发散，10 场的指标差含 ±2–3 的噪声；自 B 起筛选一律用官方 50 场。A4 的真实效应为 pace −1.10（112.03）、ORTG +2.7、eFG +0.012（0.5573，贴近上限）、3PA +0.025、PPG +0.7——作为真实性修复保留，对校准贡献小。

#### 14.5 机制 B 轮次日志（#100）：犯规与罚球率

- **定位**：投篮犯规按出手计 ≈ 0.095（NBA ≈ 0.11，接近）；缺口在非投篮犯规（仿真 ≈ 4.5/队 vs NBA 9–10/队）：reach 犯规只在前场突破且防守人 <1.5 m 的决策拍里 roll（`p_reach ≈ base × 1.6`，上限 0.18），没有 perimeter hand-check / 无球犯规路径。
- **B1 `reach_foul_contact_base` 0.035→0.07（50 场，vs A4）**：PF +2.35（12.29→14.64）、FTR +0.008、pace +1.5、ORB 0.2794（贴上限）、TOV +0.0065 → **接受**。
- **B2 `shooting_foul_contact_base` 0.11→0.14（叠加 B1，50 场，vs B1）**：FTR **0.2126→0.2638（进带）**、PF +2.12（16.76，距带 0.24）、eFG −0.009（0.5449）、ORB 0.2718、TOV 0.1343、pace +1.5（115.0）、PPG +1.6（128.7）→ **接受**。
- **B3 `charge_block_contact_scale` 0.14→0.18（叠加，50 场，vs B2）**：PF +0.23（16.99，噪声级）、FTR 不变、TOV +0.0055（带球撞人）、ORTG −1.1 → **拒绝**，恢复 0.14。
- **B 收口状态**：reach 0.07、shooting 0.14；官方 50 场红项：PPG 128.7、pace 115.0、PF 16.76（贴带边）、AST% 0.524；绿项：FTR 0.264、eFG 0.545、3PA 0.430、ORB 0.272、TOV 0.134、拥堵 0.019、间距 2.43。注意 PF/场 ∝ 回合数，A' 降节奏后须复核 B。

#### 14.6 机制 C 轮次日志（#101）：助攻率

- **认定规则（原）**：`offense.rs` 出手时若 `last_passer` 为队友、接球后运球拍 `dribbles_since_catch <= 8`、接球后 `<= 25` 拍则记助攻。
- **C1 窗口 (25, 40)**：AST% 0.524 → **0.866**（其余指标逐字节不变，纯记账）。敏感性诊断：(8, 40) → 0.5246（时限不约束）；(25, 25) → 0.858（运球窗口是唯一约束）；(12, 25) → 0.790；(10, 25) → 0.776；(9, 25) → 0.558——9→10 拍之间有 +0.22 的台阶，没有任何 D 值能落在 0.60–0.66。
- **根因（功能）**：`dribbles_since_catch` 在第 5 段按 `spd > 0.7 || Drive/PostBackdown` 递增，即按**持球移动**计数；接球定身（Catch 态 5 拍）与出手前摇期间的残余移动都被算作“运球拍”，窗口计量失真。NBA 规则看运球次数。
- **C-func 修复（已接受）**：新增纯函数 `SimulationEngine::dribble_movement_counts(ball_state, speed, action_state)`，只在 `ball_state == Dribble` 时计数；助攻窗口回到 (8, 25)（≈ 2–3 次真实运球、接球后 2.5 s），条件抽为 `assist_candidate`。单测 `only_a_moving_dribble_counts_as_a_dribble`（Held+Catch/Held+Drive 移动不计、Dribble 移动/突破计、Dribble 静止不计）与 `assist_windows_credit_a_teammate_passer_within_both_limits`（两窗口边界、自传/对手/无传球不计）通过；实况回归 `m3_m4::dribble_counter_counts_real_dribbles_not_held_ball_movement`（移动中的接球人被引擎自动转为运球 → 计数 1；运球移动计数 >0）通过；`m1_fsm_physics` 36/36（最后两分钟“已运球/已推进”判定读取同一计数器，语义更正确）、`m3_m4` 28/28。
- **50 场（C5 = 计数修复 + (8, 25)，vs B2）**：仅 AST% 变化 0.5239 → **0.7798**，其余逐字节相同。结论：按忠实规则，仿真约 78% 的命中是“2.5 s 内接传球且运球 ≤ 0.8 s”，远高于 NBA 带的 0.60–0.66；**带缺来自出手结构**（单打/背身/补篮等无助攻出手占比太低），不是认定规则。把窗口调回 D=9（0.558）去贴带等于重新引入伪影，违背 14.3 的口径结论，**不做**。
- **C 收口状态**：规则修复接受；AST% 0.78 为红，原因可验证（出手结构），需要功能层面的出手结构改变（更多 isolation / post-up / 补篮出手），超出校准轮范围，记为开放项。

#### 14.7 机制 A' 轮次日志（#104）：回到节奏

- **排除“进球后发球停表”假设**（帧诊断，315 次进球）：进球后到对方控球平均 2.4 s，其中钟在走 1.6 s，275/315 次钟在走（40 次停表为末两分钟/吹哨），符合 NBA 规则。接球点在己方后场约 11 m 处（中位 −11.34 m），只有 4.1% 在半场前接球——不是长传跳过推进。
- **分项诊断（A4 二进制，3 场）**：进球后回合 控球→过半场 2.44 s（约半数回合过半场前有传球）、→首投 10.3 s、21% 回合有第二投（间隔 3.5 s）；各分项相对 NBA 均匀偏短约 15%（推进 2.4 vs ~4 s、半场 7.9 vs ~9 s、补篮间隔 3.5 vs ~5 s）——指向全局节奏而非单一环节。
- **机制**：`pace_tempo_scale`（经 `pace_inv`）放大早时段 `set_play_rhythm`，而 Hold 价值下限为 `rhythm − 0.22`、Pass 为 `rhythm − 0.18`——节奏越大越倾向“等战术跑出来”，正是“首投过早”的对症旋钮，且是设计上的全局节奏（A 轮只测过球队 pace）。
- **A5 `pace_tempo_scale` 1.0→1.25（50 场，vs C5）**：pace **97.37（进带）**、PPG 104.95（跌破下限）、3PA 0.4557 ✗、TOV 0.1642 ✗、PF 13.95 ✗、eFG 0.5507 ✓ → 过冲，斜率 ≈ −70 回合/单位。
- **A6 `pace_tempo_scale` 1.0→1.19（50 场，vs C5）**：pace **99.94 ✓**、TOV 0.1525 ✓、ORB 0.2713 ✓、eFG 0.5370 ✓、FTR 0.2489 ✓、拥堵/间距 ✓；PPG 107.13 ✗（ORTG 106.9）、3PA 0.4410 ✗（超 0.001）、PF 14.29 ✗（∝ 回合数）、AST 0.7312 ✗（结构）→ **接受**。
- **后续**：PF 随回合数下降，按 B 轮斜率回调犯规基准（同时抬高 ORTG/PPG）；3PA 用 `shot_zone_bias_3`（工作树实验值 [0.45,−0.25,−0.26] vs 提交值 [0.55,−0.30,−0.52]）微调；AST% 为结构缺口。

#### 14.8 校准收口（#102、#103）：终态、留出种子、门禁与未闭合项

- **B' 回调（在 A6 之上，50 场）**：B'1 `shooting_foul_contact_base` 0.14→0.18：PF 17.35 ✓、PPG 112.63 ✓，但 FTR 0.3278 ✗、pace 103.5 ✗；B'2 →0.16：pace 100.63 ✓、FTR 0.2695 ✓，但 PF 15.28 ✗、PPG 108.66 ✗、3PA 0.463 ✗；B'3 `reach_foul_contact_base` 0.07→**0.11**：PF **17.91 ✓**、PPG **110.24 ✓**、pace 100.43 ✓、FTR 0.2978 ✓、eFG 0.5374 ✓、ORB 0.2776 ✓、TOV 0.1449 ✓——**接受**；红：3PA 0.4521、AST 0.7336。
- **D'1 `shot_zone_bias_3[2]` −0.26→−0.36**：3PA **0.4214 ✓**、PPG 111.56 ✓、PF 18.58 ✓，但 FTR 0.3186 ✗（压三分→更多突破/篮下→更多投篮犯规）、AST 0.7092 ✗ → 说明 3PA 与 FTR 反向耦合。**E1 组合**（tempo 1.20、shooting 0.15、reach 0.11、bias −0.32）：3PA 0.4335 ✓、FTR 0.2914 ✓、PF 17.45 ✓、pace 100.09 ✓，但 PPG 107.85 ✗（投篮基准再降使 ORTG −2.5，非线性）。
- **结论**：23 轮后，**3PA / FTR / PPG 三者在带边互相牵制**（压三分→FTR 升；降犯规→PPG 降），**AST% 是出手结构缺口**（按忠实规则 73% 的命中在 2.5 s 内接传球且运球 ≤ 0.8 s）。继续微调即契约禁止的循环扫参，**停止**。
- **校准终态（已写入工作树）**：`configs/tunables/default_v1.toml`：`pace_tempo_scale 1.19`、`shooting_foul_contact_base 0.16`、`reach_foul_contact_base 0.11`、`charge_block_contact_scale 0.14`、`decision_softmax_temp_base 0.14`、`transition_push_scale 1.0`、`shot_zone_bias_3 [0.45, −0.25, −0.26]`；`configs/teams/boston_five_out.toml`：`pace 12`。代码：`WALK_UP_ADVANCE_SPEED_FACTOR 0.42`、`ASSIST_MAX_DRIBBLE_TICKS 8` / `ASSIST_MAX_PASS_AGE_TICKS 25`、`dribble_movement_counts` 只计真实运球。
- **官方 gate（seed 42 → 批次 33，50 场）**：PPG 110.24 ✓、pace 100.43 ✓、ORTG 109.5、eFG 0.5374 ✓、3PA 0.4521 ✗、FTR 0.2978 ✓、PF 17.91 ✓、ORB 0.2776 ✓、TOV 0.1449 ✓、拥堵 0.0162 ✓、间距 2.424 m ✓、AST 0.7336 ✗ → **9/11 绿**。
- **历史种子批次（各 50 场；〔§15.2 更正〕批次 12–61、6–55 与官方 33–82 重叠，104–153 已被观察——三者都不是独立留出）**：seed 7（批次 12）：PPG 111.31、pace 100.2、3PA 0.446 ✗、ORB 0.290 ✗、AST 0.741 ✗；seed 13（批次 6）：PPG 111.79、3PA 0.444 ✗、AST 0.738 ✗；seed 99（批次 104）：PPG 112.0、pace 102.3 ✗、3PA 0.453 ✗、FTR 0.310 ✗、AST 0.745 ✗。绿项（PPG、eFG、PF、TOV、拥堵、间距）在三组（非独立）种子上全部稳健；**持续红项只有 3PA（稳定略超 0.44）与 AST%（结构）**，pace/FTR/ORB 在带边随种子抖动。
- **门禁（#103）**：`cargo fmt --all -- --check` 0 差异；`git diff --check` 干净；`cargo check --locked --offline -j 2 --workspace --all-targets` 0/0；全量 `cargo test --locked --offline --release -j 2 --workspace --all-targets` **190 passed / 0 failed / 2 ignored**（184 + 6 条新测试：realism ×2、assist_candidate、dribble_movement_counts、m3_m4 ×2）。**偶发记录**：一次套件运行中 `physics_budget::normal_ten_actor_ccd_tick_has_no_heap_allocations` 的 wall-clock 终端预算断言失败（2000 样本 worst 3.01 ms、avg 1.5 µs、allocations 0），系全套件并行 + 编译负载下的调度抖动，单线程 3/3 通过、重跑通过；该断言是 §9 所述的 wall-time 证据，未修改测试去迎合。WASM：重建后 200 tick 与整场 NBA 30 686 tick / FIBA 25 437 tick 与 Native 逐位一致，27 pages、0 grow、15 导出。L1 整场：NBA 95–101、FIBA 87–80，违规 0。
- **未闭合项与原因（p1-calibration 保持打开）**：
  1. **AST% 0.73 vs 0.60–0.66**：快速接球后出手是高助攻率的观察线索，不是已证实的根因；公开帧代理无法把活动拍换算成实际运球次数，也无法排除归因误差或证明缺少 ISO/POST。见 §15.3–15.4、§16.1。
  2. **3PA 0.445–0.453 vs ≤ 0.44**：与 FTR 反向耦合（压三分→突破/篮下犯规↑）；单独靠 `shot_zone_bias_3` 压三分会使 FTR 越上限，降投篮犯规又使 PPG 跌破下限。可能的出路是效率侧（FT% 0.73 vs NBA ≈ 0.78——罚球命中率偏低，抬高可在不加犯规的情况下抬 ORTG，为压三分腾出空间），属计量/功能路径而非扫参。
  3. pace / FTR / ORB 在带边（±1）随种子抖动：终态处于可行域边缘，任何进一步单旋钮改动都可能把它们推出带外。
- **下一个动作（已按 §15 修订）**：先完成证据诊断（`p1-calibration-evidence`，§15），再由 `p1-calibration-repair` 按证据修复（规则缺陷优先），最后 `p1-calibration` 用预注册留出终验。按契约 **p1-calibration 不记完成**；配置与代码终态已可复现（见上）。

#### 14.9 机制 D 审计（#105）：罚球命中率——无不一致，关闭

- 罚球结算（`engine/mod.rs` ~2781）：`p_make = (0.50 + 0.42·FreeThrow/99).clamp(0.45, 0.96)`，与 EPV 模型的 `p_ft`（`tactics/mod.rs:1289`）**完全一致**，决策与结算无分歧。`AttrIdx::FreeThrow = 8`；两支样板队属性均值 77.1 / 74.3（简单平均 → 0.827 / 0.815）， roster 刻度与公式自洽（25 → 0.61、45 → 0.69、50 → 0.71，均为合理的差罚球内线原型）。
- 实测 FT% 0.732 低于 NBA ≈ 0.78 的原因是**罚球出手集中在低属性内线**（犯规主要由突破/内线接触造成），不是公式或 roster 缺陷；FT% 本身在带内 [0.66, 0.88]。结论：机制 D 无需改动，不作为 3PA/PPG 的调节杠杆。
- **〔已修正〕**：不把新增 ISO/POST 或未经核实的份额当作目标。§15 的助攻和出手分桶只是公开帧代理，不能给归因误差设上界，也不能证明特定出手类型造成三分超标。样板队未选 `post_iso` 剧本，但观测到 `PostBackdown`；现有换防分支没有文档承诺的错位单打，样本零触发不等于不可达。防守三秒表现与后续实验见 §16。

### 15. P1 校准证据诊断（p1-calibration-evidence，todo #109–#114）

#### 15.1 冻结与复现（E1，#109）
- 版本：HEAD `e7aeb509506ee9eceadab6fb53ae3d58ef4283c8` + 未提交工作树（78 个脏文件；`git diff | sha256` 前缀 `783e4ce8ec350eb4`，未跟踪清单 `bd09f005ae5bec10`）；配置 sha256 前缀：`default_v1.toml` `82fe9b766d25986e`、`boston_five_out` `75bb39ead9dacde9`、`mile_high_hub` `cef05736747b4cc1`；`target/release/hoops-cli` mtime 2026-11-30T04:32:13。
- 命令：`target/release/hoops-cli calibrate --rule nba --home boston_five_out --away mile_high_hub --games 50 --exp-id 11 --seed 42` → `target/verify/calib/G0_repro_50.json`；realism 段与 `F_holdout_seed42.json` 逐字节相同：PPG 110.24、3PA 0.4521 ✗、AST 0.7336 ✗、FTR 0.2978。
- 实际游戏种子 33–82（42 ^ 11 = 33，第 i 场 = 33 + i）。**该 50 场是复现实验，不是独立验证。**

#### 15.2 种子登记与留出预注册（E2，#110）
- 脚本 `target/verify/diag/seeds_registry.js` → `target/verify/calib/seeds_registry.json`。
- 已观察/已用于调参：33–82（官方与全部 50 场轮次）、33–42（10 场轮次）、12–61（seed 7）、6–55（seed 13）、104–153（seed 99）、单场 7/33/34/35/42/43/44/45（run/parity/lint/诊断）；A/B 配对种子 = `sha256_le(CLI seed‖exp_id‖i)[..8]`，对 CLI seed {42, 7, 0} × exp 1..64 × i < 50 共 9600 个保守视为已观察。更正：此前“bootstrap_base_seed 派生配对种子”的说法不对，bootstrap 只用于 CI 重采样。
- 预注册留出（**未运行**）：`--exp-id 11 --seed 200/300/400/500` → 实际 195–244、295–344、411–460、511–560；与观察集及彼此交集断言全空（`ok=true`）。规则：候选版本冻结后才跑；看过结果再改候选，则该批退役为“已观察”，下次须新登记不重叠批次。

#### 15.3 助攻归因审计（E3，#111，NBA Video Rulebook 口径）
- 判据原文：助攻要求接球人“**立即向篮筐反应**”；正例：接球即投、接球即突破上篮、一次运球急停、背身一次运球勾手、空切无运球；反例：假投后多次运球绕防、等掩护后多次运球、多次运球后急停（videorulebook.nba.com/rule/assist/）。
- 数据：10 场（种子 33–42 = 官方前 10 场），`hoops-cli run --seed N --max-ticks 600000 --out-dir target/verify/diag/ast/gN`，脚本 `target/verify/diag/shot_audit.js` → `shot_audit_10.json`（含 1848 条逐出手记录）。与引擎 boxscore 逐数对账：FGA 1716 / FGM 724 / 3PA 764 / AST 520 **完全一致**（132 次“被犯规且未中”的出手按 NBA/引擎口径不计 FGA）。罚球口径差异仅限 `is_technical_or_flagrant` 混合标记（boxscore 排技术罚球、含违体罚球），不影响本诊断。
- 分歧表（520 个记助攻命中）：

| 类别 | 判据（操作化） | 次数 | 占比 |
|---|---|---|---|
| 明确助攻 clear | 接球后 ≤ 2 拍真实运球移动（接球即投/一次运球） | 255 | 49.0% |
| 直接突破 direct | 3–8 拍、首次移动即朝篮筐、直线性 ≥ 0.8、等待 < 1 s | 57 | 11.0% |
| 不确定 uncertain | 3–8 拍但非直线首动或直线性 0.6–0.8 | 196 | 37.7% |
| 不应记 not_immediate | 等待 ≥ 1 s、≥ 2 次反向、或 ≥ 3 拍且直线性 < 0.6 | 12 | 2.3% |
| 传球后补篮 | — | 0 | 0 |

- 不确定类细分：196 个里 188 个是“接球后 ≤ 1.5 s、无反向”的急停（弧顶三分 106、长中距 36、底角三分 35、篮下 11），与正例“接球·一次运球·急停跳投”更接近；无视频无法逐球裁决。阈值敏感性：not_immediate 7–14；“只算 clear+direct”的极严口径给 AST% 0.435，明确去除不应记给 0.702（vs 0.718）；漏记候选（有传球、≤ 2 拍运球、≤ 4 s）= 0。
- **结论（§16.1 更正）**：12 是代理标记的疑似误记，等于 520 次记助攻中的 2.3%、724 次命中中的 1.66%；不是确认误记或上界。另有 196 次不确定，0 个候选也不等于没有漏记。该轮不足以判明归因是否为主缺口，不以此调 25/8 拍窗口。
- 局限：运球拍数来自公开帧（球态 Dribble 且速度 ≥ 0.7 m/s），引擎计数器还计入慢速 Drive/PostBackdown 拍，故公开代理 ≤ 引擎计数；“立即”的操作化阈值是本文的判断。

#### 15.4 出手结构分层（E4，#112，不依赖助攻标签）
- 来源定义（按可观测行动）：catch_shoot（接传球后 0 拍运球移动）、catch_1–2 / catch_3–8 / catch_>8（接球后运球移动拍数分桶）、no_pass（本回合无传球：抢断/篮板/发球后自主发起）、putback（前场篮板后 ≤ 4 s 无传球）。

| 来源 | FGA | 占比 | FG% | 助攻/命中 | 被犯规未中 | 区域构成 |
|---|---|---|---|---|---|---|
| catch_shoot | 459 | 26.7% | 43.4% | 100% | 31 | 篮下 245、弧顶三分 111、长中距 54、短中距 45、底角三分 4 |
| catch_1–2 | 130 | 7.6% | 43.1% | 100% | 11 | 篮下 66、弧顶三分 26、长中距 20 |
| catch_3–8 | 660 | 38.5% | 41.1% | 97.8% | 46 | **弧顶三分 337**、长中距 137、底角三分 89、篮下 82 |
| catch_>8 | 270 | 15.7% | 43.0% | 0% | 31 | 篮下 119、弧顶三分 97、长中距 25 |
| no_pass（自主发起） | 150 | 8.7% | ≈45% | 0% | 10 | 篮下 59、弧顶三分 61（其中 24 次为 0 运球、1/24 命中的压哨/远投） |
| putback | 47 | 2.7% | 38.3% | 0% | 3 | 篮下 32 |

- 三分构成（764 = 44.5%）：接球后 0.3–0.8 s 运球急停 426（55.8%）、接球即投 115（15.1%）、长运球 111（14.5%）、自主发起 67（8.8%）、接球 1–2 拍 33、补篮 7。无助攻命中 204（28.2% FGM）：接球后长运球 116、自主发起 52、补篮 18、其他 18。
- 犯规与罚球：被犯规未中 132（篮下 79、弧顶三分 27、底角三分 10 → 37 次三分犯规 ≈ 111 罚 = 全部 511 罚的 22%）；投篮罚球 356、非投篮罚球 112、技术/违体罚球 65（boxscore 不计技术罚球）。节奏：出手在回合开始 ≤ 6 s 占 34.8%、6–12 s 28.3%、> 12 s 37.0%。
- 前场篮板 253 → 补篮 47（18.6%）；带外观察：抢断 0.75/队·场、盖帽 0.8/场（NBA 高出一个量级），供参考。

#### 15.5 文档 vs 运行时（E5，#113）
- `SwitchIso`：ARCH §5.2 写“对位 Switch 若形成错位，持球人转为 SwitchIso 拉开单打空间”。运行时：`engine/offense.rs` 换防分支只把突破目标点设为 `(rim_x − 1.35·dir, 0.65·y)`，无错位判定、无拉开；`pnr_read_branch` 全仓只写不读；3 场实测进入该分支 **0 次**（Boston 使用 `switch_all`）。结论：原设计未落实且现状不可达。
- 背打：`PostBackdown` 仅作为 LowPost（动作 6）的移动状态存在；修正后的同回合统计（`diag_offense_states.rs`，事件与状态按 possession_id 与时间先后连接）：3 场 559 次出手中，背打后 4 s 内出手 **1 次**，`PostBackdown` 持球 125 拍（占持球拍 0.14%），低位接球候选 297 次多为空切/顺下接球；`post_iso` 战术册存在但 boston/mile_high 的 `play_weights` 均未选用。结论：路径存在、样板对阵几乎不用；此观测不能证明补齐它会改变 AST%/3PAR。〔§16.1 更正：此前写的 39 次/7% 是旧脚本用终场最后一次背打记录匹配全场出手的错误结果，已撤回。〕
- **规则缺陷（新发现）**：`VIO_DEF_3S`（防守三秒，1 罚 + 保留球权）≈ 5.7–6.3 次/场（10 场 65 个技术罚球序列中 63 个来自该裁决），NBA ≈ 0.2–0.5 次/场；估算抬高 PPG ≈ 5、每场多 ≈ 6 回合。不在任何指标带内，但影响所有终验数值；P0.2 曾记“修复联防主动清除防守三秒”，此为未闭合项。
- 诊断测试：`crates/hoops-config/tests/diag_offense_states.rs`（`#[ignore]`，只读；`cargo test --locked --offline --release -p hoops-config --test diag_offense_states -- --ignored --nocapture`）。

#### 15.6 可区分的机制假设（供 p1-calibration-repair）
- **H1 归因**：现有代理不能判断是不是主缺口。保持助攻规则，继续核验应使用 NBA 正反例及独立的逐球人工标签，见 §16.1。
- **H2 三分占比**：超出的主体是“接球后 0.3–0.8 s 运球急停三分”（426 = 24.8% FGA）。判别实验：只改该窗口的拔投估值（不动 `shot_zone_bias_3`），CRN 10 场 → 官方 50 场，看 3PA、FTR、PPG、AST%；若 FTR 与 D'1（区域 bias）同样上升，则耦合来自三分总量而非类型。
- **H3 助攻率**：catch_3–8 分桶有 38.5% FGA、97.8% 的命中记助攻，只是关联。验证夺板后二次出手或背打路径时，应区分真实自主创造与单纯拖过助攻窗口；禁止通过人为拖长持球或运球来满足 AST 门禁。
- **H4 规则缺陷**：防守三秒 ≈ 6/场须先修（针对性回归：无进攻人贴防的禁区内驻留 tap-out 必须生效，只有真实 > 3 s 才吹），再测 50 场：预期 PPG ≈ −5、回合 ≈ −6、技术罚球 → ≈ 0。它不解释 AST%/3PA，但会改变 9/11 的全部数值，必须在校准终验前处理。
- 顺序建议：H4（规则缺陷 + 回归）→ H2 / H3 单机制 CRN 轮次 → 官方 50 场 → 预注册留出。不调门槛、不挑样本。

#### 15.7 证据局限
- 10 场诊断样本（官方前 10 场）；运球拍为公开代理；分类阈值操作化并给出敏感性；无视频逐球裁决；NBA 参照数据（Synergy 频率、接球即投 vs 拔投三分比例）本轮未逐项核实，不作目标；抢断/盖帽偏低为带外观察。

#### 15.8 门禁（#114）
- 未改运行时、归因规则或协议；新增仅为只读脚本（`target/verify/diag/*.js`）、`#[ignore]` 诊断测试 `crates/hoops-config/tests/diag_offense_states.rs` 与文档。
- `cargo fmt --all -- --check` 0 差异；`git diff --check` 干净；`cargo check --locked --offline -j 2 --workspace --all-targets` 0 error / 0 warning；全量 `cargo test --locked --offline --release -j 2 --workspace --all-targets` **190 passed / 0 failed / 3 ignored**（ignored 2→3 即该诊断测试）。
- 产物：`target/verify/calib/G0_repro_50.json`、`G0_repro_10.json`、`seeds_registry.json`；`target/verify/diag/ast/shot_audit_10.json`（1848 条逐出手记录）、`g33–g42`；脚本 `seeds_registry.js`、`shot_audit.js`、`tech_ft_prev.js`、`box_totals.js`。

### 16. P1 按证据修复（p1-calibration-repair）

#### 16.1 助攻归因：不改规则，保留未决证据（#117）

`target/verify/diag/ast/shot_audit_10.json` 的 `assistDivergence.examples` 与逐球记录可定位候选，但速度和球态代理不能直接裁决 [NBA 官方助攻案例](https://videorulebook.nba.com/rule/assist/) 所指的「传球直接创造机会」；运球活动拍也不是运球次数或接球后经过时间。保持助攻规则不变，不延长持球来减少记账。若继续诊断，先锁定分层样本并隐藏引擎助攻标签，再按接球位置、最近防守人轨迹、掩护、出手前动作逐球标注正例、负例、不确定及漏记，分别报告分歧；只有可核实的归因缺陷才改，且须有 NBA 正反例和事件到 BoxScore 的回归。

#### 16.2 已保留：防守三秒站位引导（#115–#116）

这次改的是防守 AI，不是放松裁决。旧兜底只覆盖部分站位分支；轨迹探针还发现近罚球线出口和横向惯性未被正确利用。保留 `paint_tap_out_override`：计数至少 14 ds、原目标仍在禁区内时覆盖目标；侧向出口依据防守人自身位置和动量，与罚球线出口比较距离；原目标已在外时不改。保留原走表、贴防与超时检查、1 技罚及保留球权，不加状态字段或 RNG。三场已观察种子 33–35 的裁决数 17 → 4；前两场 12 → 4，已加入整场回归（上限 5），几何单测 4/4，既有裁决测试通过。提前量自适应、保留陈旧目标及对已在区外目标强行提速的实验未采用。残余 4 次不是逐球裁决正确性的证明。

#### 16.3 拒绝的校准实验（#118–#119）

固定 Boston–Mile High、`calibrate --rule nba --games 10 --exp-id 11 --seed 42`（实际 33–42）；以 `target/verify/calib/R2_def3s_10.json` 为 A。以下均已恢复原配置或代码，无留出运行。

| 单一实验 B | PPG | 3PAR | FTR | AST/FGM | 判定 |
|---|---:|---:|---:|---:|---|
| R2 基线 | 108.65 | 43.10% | 30.02% | 75.23% | 对照 |
| `H2a_mid-0.20_10.json`：中距偏置 −0.25 → −0.20 | 111.45 | 44.73% | 27.73% | 72.68% | 3PAR 上升，拒绝 |
| `H2b_three-0.30_10.json`：三分偏置 −0.26 → −0.30（含底角，非只改弧顶） | 108.25 | 44.88% | 26.43% | 75.34% | 3PAR 上升、PPG 低，拒绝 |
| `R5_current_shot_style_10.json`：只给当前 Shoot EPV 传实际投篮类型 | 108.15 | 44.97% | 28.02% | 78.31% | AST、3PAR 恶化，TOV 16.08%；撤回 |

Hold 文件 `H3a_hold0.40_10.json` 实际没有修改配置（TOML 写的是 `20.0, 160.0`），与 A 完全一致，**不是实验结果**；不重做以拖过助攻时限为目的的实验。更正属性：按 TOML `values[AttrIdx]` 解析，Boston 接球投篮/运球后投篮平均 77.08/68.25，Mile High 74.33/68.83；此前均值读反。R5 在估值中对现有类型对齐，单场决策效应不能直接当作整场 3PAR/AST 方向。常规 Shoot EPV 仍固定用接球类型，这是待处理的估值差异，不因失败结果而抹除。`SwitchIso` 缺少错位识别和拉开动作，但样板对阵零观测不能证明不可达；修正诊断后，背打后 4 s 内出手为 1/559（旧值 39 已撤回），不支持以“补齐背打路径”作为修复手段。同样撤回「FTR 差值仅由技术/违体类型造成」的说法，正式口径由 `FreeThrowResolved.ft_flags & 1` 决定，启发式时间关联只供定位。

#### 16.4 当前工作树复验与决策点（#120）

- 全目标 `cargo check`、fmt 与 diff 检查通过；修正诊断后 release workspace **196 passed / 0 failed / 3 ignored**（195 + 诊断窗口单测；ignored 3 含只读诊断、黄金向量生成器与 100 场内存基准）。Rust LSP 本轮不可用或文件超长，以编译和运行结果为准。Native/WASM 200 ticks、NBA 30 951 条、FIBA 25 437 条哈希记录逐位一致（27 页、初始化后 0 grow、14 个 C-ABI 导出）；Layer 1 两场零违规。产物均在 `target/verify/repair/`。
- 硬限制复跑：终端 sweep 2000 次最大 31.320 µs / 0 分配；步进探针 503 次调用、0 分配；100 场并行到 tick 900，VmHWM 93 324 KiB（Live 池 64 MiB 上限不变）；NBA/FIBA `.hreplay` 分别 8 117 / 7 776 B。单线程 30 000 ticks/0.9703 s。Layer 2 `audit --games 10 --exp-id 11 --seed 42 --variant-home-pace 58` 完成 10/10 配对、平均分差变化 +2.6，95% CI [−11.6, 14.5]，不宣称有显著正改善。
- 官方 50 场（实际 33–82）复跑与 `R2_def3s_50.json` 完全相同：PPG 111.49、pace 101.84，红项 **3PAR 45.21%（上限 44%）、FTR 30.41%（上限 30%）、AST 75.02%（上限 66%）**。和修复前相比 PPG +1.25、pace +1.40，而非 §15.6 原预测的下降。留出只检查种子交集，未运行。工程回归通过不等于校准通过。
- **建议下一步（不先扩展设计）**：先在锁定的旧种子上完成 §16.1 盲标；同时让助攻标签之外的出手来源诊断支持按时间连接的传球、出手、前场篮板、防守换防与罚球计账，复核 FGA/FGM/AST/FTA。再用针对性有／无真实错位场景检验原有 `SwitchIso` 承诺，不用战术名当作因果。若这些证据仍不能定位缺口，提交一份带分项预期、兼容路径和正反回归的 EPV/战术改动方案，获用户确认才扩展；不动 V1/V2、WASM ABI、助攻窗口和终验门槛。修复任务与 P1 保持打开，不消耗留出、不进入 P2。
- 任务收口：防守三秒引导已有针对性回归（几何单测、两场整场上限、既有裁决测试）；助攻规则未改；三个校准实验均未采用且已恢复（TOML 哈希回到 `82fe9b766d25986e`，`tactics/mod.rs` 与 `offense.rs` 回到实验前调用）；`SwitchIso`/背打路径没有足够证据支持补齐，也未证明无需修改。最终工作树的 WASM 对等、L1、硬限制与官方 50 场均在撤回实验之后复跑。

#### 16.5 换防识别路径：证据、补齐与单机制验收（#121–#126）

- **审计（#121）**：`pnr_read_branch = 5` 只在“掩护就位（≥ 2 拍）且走廊 ≤ 2 的起手突破那一拍”写入，且要求几何分类器 `observe_pnr_coverage` 当时判 `Switch`；而分类器判 `Switch` 要求掩护人距持球人 ≥ 2.4 m，活动掩护却只在 `SetScreen` 或 < 2.8 m 时登记，重叠只有 0.4 m。
- **只读诊断（#122，种子 33–35，`diag_switch_coverage_read_reachability`）**：①分支 5 写入 0 次，可写时机仅 5 次且当时均非 `Switch`；②把 4 m 内每个队友都当掩护人去分类，`Switch` 对两队几乎一样多（客 2314 / 主 2222），只看真正 `SetScreen` 的队友时面对 `switch_all` 的客队 8 次、面对 `drop_base` 的主队 37 次——分类器分辨不了真实换防；③持球人**不换手**期间指定防守人变化：客 458 次（大体型变化 333）、主 133 次；④换防后 4 s 内持球人首个动作与对照拍无差别（传球 68.7% vs 65.4%，出手 11.8% vs 11.9%，突破 11.4% vs 12.4%）——进攻对错位没有反应。结论：文档 §5.2 承诺的 `SwitchIso` 是确有缺失的既有路径。
- **补齐（#126，替代被误操作标为完成的 #123）**：公开观测检测（2 m 内最近防守人变化 + 与持球人身高差 ≥ 14 cm + 近期掩护）→ 最长 40 拍窗口，绑定回合与持球人；窗口内 `FollowPlay` 不可选，持球人自己的突破（小打大，全部走廊）或出手（大打小）+0.10；`pnr_read_branch` 置 5，窗口结束只撤回自己写的标记。引擎本地状态 `SimulationEngine::switch_iso`，不加 GameState/线协议字段，不加新选项与球员倾向；常数先验固定，未扫参。无球“拉开”跑位未实现。回归：`m3_m4_rules_rotation::switch_iso` 4 条（小打大打开窗口并选突破、同身高换防不触发、大打小打开窗口且不传球、错位防守人不再最近时关闭并撤回标记）；对照组用“持球人改为 211 cm（与大个同高）”构造，其他输入逐项相同。
- **真实比赛中的覆盖（同 3 场）**：窗口打开 客 40 次（28 小打大 / 12 大打小）、主 94 次，合计约 26 s/场；换防后首个动作分布几乎不变（传球 71%、突破 13%、出手 13%）。
- **CRN（#124，固定 Boston–Mile High，`calibrate --games 10/50 --exp-id 11 --seed 42`，对照 `R2_def3s_10/50.json`）**：

| 样本 | PPG | pace | eFG | 3PAR | FTR | PF | ORB | TOV | AST/FGM |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| R2 10 场 | 108.65 | 102.20 | 0.530 | 43.10% | 30.02% | 18.95 | 0.285 | 0.159 | 75.23% |
| R7 10 场 | 109.90 | 100.62 | 0.538 | 44.42% | 28.34% | 17.45 | 0.281 | 0.143 | 74.37% |
| R2 50 场 | 111.49 | 101.84 | 0.546 | 45.21% ✗ | 30.41% ✗ | 19.11 | 0.270 | 0.149 | 75.02% ✗ |
| R7 50 场 | 110.13 | 101.44 | 0.540 | 45.14% ✗ | 28.08% ✓ | 18.13 | 0.269 | 0.148 | 74.22% ✗ |

  预注册规则（看结果前写下）：50 场绿项不减少且 AST% 不劣于 0.7502 则采纳，否则撤回。实测 8/11 → **9/11 绿**（FTR 进带），AST% −0.80 pp，3PA −0.07 pp（10 场的 +1.3 为样本噪声），PPG 贴近下限。**采纳**。文件：`target/verify/calib/R7_switch_iso_10.json`、`R7_switch_iso_50.json`。
- **行为变更门禁**：workspace **200 passed / 0 failed / 4 ignored**（新增 4 条回归；ignored 3→4 为新只读诊断）；`verify_wasm.mjs` 200 拍 + NBA 31 022 / FIBA 25 136 条哈希记录与 Native 逐位一致，27 页、0 grow、14 导出；L1 NBA/FIBA 整场 0 违规；终端 sweep 2000 次最大 24.9 µs / 0 分配，步进探针 0 分配，`shot_sweep_respects_terminal_substep_count_and_duration_budget` 通过；`.hreplay` 7 877 / 7 609 B；bench 31 197 ticks/s。产物 `target/verify/repair/r7_*`。
- **未闭合**：3PA 0.4514 与 AST% 0.7422 仍红；窗口覆盖约 26 s/场，单打后出手结构变化不足以把 AST% 拉入带内；无球“拉开”未实现；分类器 `observe_pnr_coverage` 的 `Switch` 判据与真实换防不相关，未改（防守侧与 `active_pnr_cov` 仍依赖它，改动会影响其它已测行为）。

#### 16.6 待决设计提案（需用户确认后才实现；未消耗留出种子）

原方案的候选项已兑现：归因规则不改（证据不足）、`SwitchIso` 已补齐并采纳、背打路径证据不支持补齐（同回合背打后出手 1/559）。3PA 0.4514 与 AST% 0.7422 仍红，下列每一项都超出原方案，按契约先提交、后实现。共同约束：引擎本地状态、不改 V1/V2 线格式与 WASM ABI、不动门槛与助攻窗口；每项单独一轮：行为正反例 → 同种子 10 场 CRN → 官方 50 场（预注册采纳规则：绿项不减少且目标项改善，否则撤回）→ 候选冻结后才跑预注册留出。

| 候选 | 针对的缺口证据 | 改法（最小） | 兼容路径 | 验收 |
|---|---|---|---|---|
| A. 单打“拉开”跑位 | §16.5：`SwitchIso` 只实现了持球人侧；§5.2 还写明“拉开单打空间” | 窗口内离持球人 < 4.5 m 的无球队友目标点改到弱侧外线锚点 | 只改运动学目标，无新字段 | 回归：窗口内队友目标远离持球人，窗口外不变；CRN 看 AST%/TOV |
| B. 接球后快速出手的 0.30 加成 | §16.3：`screen_open_bonus` 在 `pass_age <= 14` 时**无掩护也加**；catch_3–8 占 FGA 38.5%、97.8% 记助攻、其中 426 次是三分 | 该 0.30 加成改为要求真实掩护优势/就位（去掉“仅因刚接球”的分支） | 只改一个条件的估值；无新字段 | 回归：刚接球无掩护的 Shoot 估值下降、有掩护不变；CRN 看 3PA/AST%/eFG（代价可能为 eFG 下降） |
| C. 样板队选用 `post_iso` | §15.5：剧本存在，boston/mile_high 的 `play_weights` 未选用 | 仅改两份球队 TOML 的权重（引擎不改） | 配置变更，不改代码 | 这是改变门禁所测对阵，需用户明确同意；CRN 看 AST%/ORB |
| D. 拔投迟疑机制 | 同 B，但 B 若无效 | 接球后前 N 拍内非接球即投的 Shoot 选项有界减分 | 新估值项（不是新选项） | 回归 + CRN；这是新设计，仅在 B 证明不足后考虑 |

建议顺序：B（修正既有机制的宽松条件，证据最直接）→ A（补齐 §5.2 的另一半）→ C（需同意）→ D。任一项两轮无进展即停。

#### 16.7 候选 B（最小版 B'）：接球后快速出手加成只给接球即投——有效但破坏门禁，已撤回（#127–#131）

- **审计（#127）**：`screen_open_bonus`（0.30；掩护 + Drop + 三分 ≥ 80 时 0.36）的触发条件是 `!in_backcourt && c_geom < 0.28 && (has_screen_advantage || screen_ready || pass_age <= 14)`——刚接球 1.4 s 内即使无掩护也加；该条件此前无任何测试覆盖。`is_catch_and_shoot` 在接球时为真，持球人速度 > 0.75 m/s 即变假（`mod.rs:7018`）。
- **改法（#128）**：把条件抽成纯函数 `SimulationEngine::screen_open_bonus`，并把“仅因刚接球”的分支收窄为 `pass_age <= 14 && is_catch_and_shoot`（有掩护优势/就位的分支不变）。单测 3 条 + 整场回归 2 条（篮下开阔、无掩护、`sim_tick=60` 构造近期/远期传球；接球即投近期 = 远期 + 30 centi，运球后近期 = 远期）。
- **预注册假设与采纳规则（看结果前写）**：AST%↓、3PA↓或持平；代价 FTR/pace/eFG 可能变。采纳 iff 官方 50 场绿项 ≥ 9 且（AST% ≤ 0.7322 或 3PA ≤ 0.4414），否则撤回。
- **CRN（#129，对照 `R7_switch_iso_10/50.json`，命令同 §16.5，文件 `R8_catch_only_10/50.json`）**：

| 样本 | PPG | pace | eFG | 3PAR | FTR | PF | ORB | TOV | AST/FGM | 绿 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| R7 10 场 | 109.90 | 100.62 | 0.538 | 44.42% | 28.34% | 17.45 | 0.281 | 14.30% | 74.37% | — |
| R8 10 场 | 106.55 | 101.42 | 0.533 | **40.69%** | 37.30% | 21.70 | 0.269 | 16.86% | **72.61%** | — |
| R7 50 场 | 110.13 | 101.44 | 0.540 | 45.14% ✗ | 28.08% | 18.13 | 0.269 | 14.78% | 74.22% ✗ | 9/11 |
| R8 50 场 | 107.03 ✗ | 98.61 | 0.546 | **42.58% ✓** | 33.76% ✗ | 19.78 | 0.273 | 16.24% ✗ | **71.50%** ✗ | 7/11 |

  **撤回**（绿项 9 → 7）。证据含义：①这个杠杆确实同时压 3PA（−2.6 pp，进带）和 AST%（−2.7 pp）；②被压掉的拔投三分没有变成中距离，而是变成突破——FTR +5.7 pp、TOV +1.5 pp、PPG −3.1，与修复前 D'1 的“压三分→突破/犯规”是同一结构；③AST% 即使在 3PA 进带时仍 0.715，说明 AST% 缺口不随 3PA 闭合。
- **撤回验证（#130）**：纯函数保留但条件回到原样（`catch_and_shoot` 参数保留以便再采纳，不参与判定）；5 条测试改为钉住当前行为；官方 50 场 JSON 与 `R7_switch_iso_50.json` **逐字节相同**；workspace **205 passed / 0 failed / 4 ignored**；WASM 对等 200 拍 + NBA 31 022 条，终值哈希与 R7 相同（`537f9c13…`）；L1 整场 0 违规；fmt/diff/check 干净。
- **对候选顺序的修正**：B 证明“出手结构”是 3PA 的有效杠杆，但单靠它会破坏 FTR/TOV/PPG；A（单打拉开跑位）预期的替代出手同样是突破，先验上会加重同一耦合；C（样板队选 `post_iso`）与 D（拔投迟疑）同理。若要把 3PA 与 FTR 同时收进带内，现有证据只支持**两步序列**：先采纳 B'（3PA 进带、FTR 出带），再用单一犯规旋钮（如 `shooting_foul_contact_base`）把 FTR 拉回带内并复核 PPG/TOV；这需要允许中间态出带，属用户决策，**未执行**。AST% 在所有已测路径下都停在 0.71–0.75，现有机制无法把它拉到 0.66 以下。

#### 16.8 候选 A：`SwitchIso` 窗口内的“拉开”跑位——破坏进攻，已撤回（#132–#136）

- **审计（#132）**：无球目标的唯一后处理点是 `mod.rs` 运动循环里 `transient_target_xy = (eff_tx, eff_ty)` 之前；规划阶段之后还有一步“队友避让”，会把靠近持球人的队友目标朝自身位置混合 55%，所以覆盖必须在避让之后施加（第一版放在规划阶段，目标被避让拉回，正例只到 4.27 m）。回归可观测 Debug 帧 `target_x_cm/target_y_cm`。
- **改法（#133）**：窗口打开时，非掩护/非抢篮板/非腾空的无球队友目标若距持球人 < 4.5 m，沿自身目标方向推到 4.5 m；若落入弧内（距筐 < 5 m）改到弱侧边线；窗口外不变。纯函数单测 3 条 + 整场回归 1 条（窗口内队友最终目标 4.53 m，对照 2.4 m）。
- **预注册假设与采纳规则（看结果前写）**：AST% 小幅↓、FTR 可能↑、间距改善；采纳 iff 官方 50 场绿项 ≥ 9 且 AST% ≤ 0.7372，否则撤回。
- **CRN（#134，对照 `R7_switch_iso_10/50.json`，文件 `R9_clear_out_10/50.json`）**：

| 样本 | PPG | pace | eFG | 3PAR | FTR | PF | ORB | TOV | AST/FGM | 绿 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| R7 10 场 | 109.90 | 100.62 | 0.538 | 44.42% | 28.34% | 17.45 | 0.281 | 14.30% | 74.37% | — |
| R9 10 场 | 103.15 | 101.13 | 0.520 | 44.58% | 28.22% | 17.15 | 0.249 | 15.81% | 75.59% | — |
| R7 50 场 | 110.13 | 101.44 | 0.540 | 45.14% ✗ | 28.08% | 18.13 | 0.269 | 14.78% | 74.22% ✗ | 9/11 |
| R9 50 场 | 107.80 ✗ | 100.91 | 0.539 | 44.66% ✗ | 28.42% | 17.69 | 0.262 | 15.70% | 74.43% ✗ | 8/11 |

  **撤回**。证据含义：把队友拉离持球人 4.5 m 不是“制造单打”，而是拆掉了掩护顺下与冲抢篮板（10 场 ORB −3.3 pp、ORTG −7.2；50 场 PPG −2.3），AST% 反升 +0.2 pp。它不是 §16.7 耦合的例外。
- **撤回验证（#135）**：拉开块、纯函数、单测与整场回归全部移除；官方 50 场 JSON 与 `R7_switch_iso_50.json` **逐字节相同**；workspace **205 passed / 0 failed / 4 ignored**；fmt/diff/check 干净。
- **§16.6 候选顺序的结论**：B（接球即投限定）与 A（拉开跑位）各一轮即停，均破坏门禁；C（样板队选 `post_iso`）与 D（拔投迟疑）仍是未经检验的设计，且 B 的证据表明任何把出手从三分推向突破的机制都会撞上 FTR/TOV/PPG 耦合。当前官方 50 场维持 **9/11 绿（R7）**，红项 3PA 0.4514、AST% 0.7422。现有机制下 AST% 在所有已测路径都停在 0.71–0.75。

#### 16.9 用户决定：接受 9/11 绿，记录版终验与残余拆分（#137–#141）

- **决定（用户，2026-11-30）**：接受官方 50 场 9/11 绿；3PA/AST% 残余拆为独立任务（`p1-calibration-residual`）；`p1-calibration` 以"原门禁 + 预注册独立留出"记录当前结果后进入 P2。门槛不放宽；残余未闭合前 goal 不得完成（除非用户 `/goal-tweak` 修改目标）。
- **冻结候选**：HEAD `e7aeb509506ee9eceadab6fb53ae3d58ef4283c8` + 工作树（`git diff | sha256` 前缀 `fc9695471a227b26`，未跟踪 23 个文件）；配置 sha256 前缀：`default_v1.toml` `82fe9b766d25986e`、`boston_five_out.toml` `75bb39ead9dacde9`、`mile_high_hub.toml` `cef05736747b4cc1`；`target/release/hoops-cli` mtime 2026-11-30T09:01:39Z；对阵 boston_five_out vs mile_high_hub，`--rule nba --games 50 --exp-id 11`。
- **官方 50 场（CLI seed 42 → 实际 33–82，`R7_switch_iso_50.json`）**：9/11 绿；红项 3PA 0.4514、AST% 0.7422。
- **预注册独立留出（§15.2 登记，首次运行；`target/verify/calib/holdout_R7_s{200,300,400,500}.json`）**：`seeds_registry.js` 确认四批与已观察集及彼此交集为空（ok=true）。

| CLI seed → 实际 | PPG | pace | ORTG | eFG | 3PAR | FTR | PF | ORB | TOV | AST/FGM | 拥堵 | 间距 | 绿 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 200 → 195–244 | 110.92 | 100.73 | 110.16 | 0.5515 | 45.35% ✗ | 26.66% | 17.32 | 0.2702 | 14.73% | 74.93% ✗ | 0.0162 | 2.430 | 9/11 |
| 300 → 295–344 | 112.53 | 102.26 ✗ | 109.39 | 0.5497 | 44.87% ✗ | 28.44% | 18.56 | 0.2631 | 15.16% | 73.88% ✗ | 0.0164 | 2.425 | 8/11 |
| 400 → 411–460 | 112.96 | 102.05 ✗ | 110.32 | 0.5498 | 44.63% ✗ | 29.59% | 18.65 | 0.2716 | 14.88% | 74.50% ✗ | 0.0162 | 2.430 | 8/11 |
| 500 → 511–560 | 113.72 | 103.09 ✗ | 109.85 | 0.5526 | 44.68% ✗ | 29.92% | 19.05 | 0.2669 | 15.12% | 72.93% ✗ | 0.0167 | 2.424 | 8/11 |

- **读数**：3PA（0.446–0.454）与 AST%（0.729–0.749）在四批独立留出全部红——与官方批次一致，是系统性残余，不是种子噪声；pace 在带边（100.7–103.1，三批略超 102.0）；PPG、eFG、FTR、PF、ORB、TOV、拥堵、间距四批全绿。四批留出自此**退役为已观察样本**：残余任务若改动候选，须登记新的不重叠批次再终验。
- **记录版终验结论**：R7 候选在原门禁下 9/11 绿（官方）与 8–9/11（留出），差距只在 3PA 与 AST%；两者在 §16.7–16.8 已证明不能靠单旋钮或已测路径闭合，需要用户逐项确认的新设计（见 §16.6 候选 C/D 与"两步序列"）。

### 17. P1 校准记录版收口（p1-calibration，todo #137–#141）

- **依据**：用户 2026-11-30 决定接受 9/11 绿（§16.9）；任务树重构已确认（21 项）：本任务为记录版，3PA/AST% 残余由 `p1-calibration-residual` 承担。
- **锁定候选**：HEAD `e7aeb50` + 工作树（`git diff | sha256` 前缀 `fc9695471a227b26`）；配置 sha 前缀 `82fe9b766d25986e` / `75bb39ead9dacde9` / `cef05736747b4cc1`；对阵与命令见 §16.9。
- **官方 50 场**（`--exp-id 11 --seed 42` → 实际 33–82；`target/verify/calib/R7_switch_iso_50.json`）：PPG 110.13 ✓、pace 101.44 ✓、ORTG 108.25、eFG 0.5399 ✓、**3PA 0.4514 ✗**、FTR 0.2808 ✓、PF 18.13 ✓、ORB 0.2687 ✓、TOV 14.78% ✓、**AST% 0.7422 ✗**、拥堵 0.0165 ✓、间距 2.431 m ✓ → **9/11**。
- **四批预注册独立留出**：见 §16.9 表（9/11、8/11、8/11、8/11；红项只有 3PA、AST% 与带边 pace）。留出自此退役为已观察样本。
- **受影响 P1.7 回归（锁定候选复跑，`target/verify/repair/final_*`）**：`verify_wasm.mjs` 200 拍 + NBA 31 022 条（终值 `537f9c13…`）+ FIBA 25 136 条（终值 `826e5ca3…`）与 Native 逐位一致，27 pages、初始化后 0 grow、14 个 C-ABI 导出；L1 NBA/FIBA 整场 0 违规；终端 sweep 2000 次最大 31.72 µs / 0 分配，步进探针 502 次调用 0 分配，`shot_sweep_respects_terminal_substep_count_and_duration_budget` 通过；`.hreplay` 7 877 / 7 609 B；bench 30 810 ticks/s；workspace（R9 撤回后同一树）**205 passed / 0 failed / 4 ignored**；`cargo fmt --check`、`git diff --check` 干净，`cargo check` 全目标 0 error / 0 warning。
- **结论**：R7 候选在原门禁与独立留出下差距稳定为 3PA（0.446–0.454 vs ≤ 0.44）与 AST%（0.729–0.749 vs ≤ 0.66）；两者已证明不能靠单旋钮或已测路径闭合（§16.7–16.8），移交 `p1-calibration-residual`，未闭合前 goal 不得完成。按用户决定进入 P2。

### 18. P2.1 只读零 RNG 分析归因与教练反馈（p2-analytics，todo #142–#146）

#### 18.1 审计矩阵与设计（#142–#143）

- **现状（`crates/hoops-output/src/analytics.rs`，`project_match_analytics(init_spec, public_frames, debug_frames, events, visibility)`，约 1 000 行，无 RNG，仅读 spec/帧/事件）**：

| 原目标 P2.1 条目 | 现有结构 | 状态 |
|---|---|---|
| 阵容五人组攻防效率与空间指标 | `LineupStintRecord`（回合、得分、净效率、最小进攻对距中位数、拥堵比、防守三秒） | 已有 |
| 对位矩阵 | `MatchupPairStats`（被防守时间、对手出手/命中/三分、造成失误、犯规） | 已有 |
| 剧本/防守覆盖 PPP + 效率 | `PlaybookReportCard`、`DefenseCoverageCard` | 已有 |
| 细分失误 | 只有 `tov_pct` 与对位 `forced_tov` | **缺** |
| 球员五区追踪 / qSQ | 无 | **缺** |
| 掩护助攻 / 护筐威慑 | 无 | **缺** |
| 自动教练诊断与建议 | `build_debrief_findings` → `debrief_findings: Vec<String>`（四要素、Stint、对位、剧本、覆盖的文本） | 部分：无结构化、不覆盖新指标 |

  直接测试：`hoops-output/tests/output_tests.rs` 无针对分析卡片的行为测试（`hoops-audit/realism.rs` 复用 `min_offensive_pair_distance_m`）。

- **数据来源（均为公开数据，Live 己方模式也可用）**：`ShotReleased{shot_id, shooter, shot_value, release_zone, defender_slot, nearest_def_dist_mm, c_geom_centi}` + `ShotResolved{shot_id, scorer_team, points_awarded, is_blocked, blocker_roster_idx, assist}`（按 `shot_id` 连接）；`TurnoverCommitted{offender, team_side, turnover_rule_code, stealer, is_live_steal}`；`ReboundSecured`（识别补篮）；`PublicFrameV1.players[].public_flags` bit1 = `SetScreen`（`frames.rs`）。
- **新增指标定义**：
  1. **细分失误 `TurnoverBreakdown`**（按队/按球员）：被抢断（`stealer != 0xFF` 或 `is_live_steal == 1`）、24 秒（`VIO_SHOT_CLOCK 0x0002`）、回场/8 秒（`0x0003/0x0004`）、进攻犯规（`FOUL_CHARGE 0x0019`）、控球违例（`VIO_TRAVEL 0x000B`、`VIO_DOUBLE_DRIBBLE 0x000C`、`VIO_KICKED_BALL 0x000D`）、其他；另记活球/死球。
  2. **球员五区卡片 `PlayerShotZoneCard`**：按 `release_zone` 0–4 的 FGA/FGM/得分、总 FG%、三分出手；**qSQ** = 同一数据集内 (shot_value, zone, 干扰桶) 单元的经验 FG%（干扰桶按 `c_geom_centi` [0,25)/[25,55)/[55,100]，与 ARCH §12.2 的 B1–B3 一致；单元样本 < 20 退化为 zone 单元，再退化为全局）；`qsq_diff` = 球员 FG% − 其出手的 qSQ 均值。零 RNG、确定性；分母口径写明。
  3. **掩护助攻 `ScreenAssistCard`**：命中（非补篮：出手前 ≤ 1 s 内无该出手人 `ReboundSecured`）前 ≤ 35 拍内，有队友在 `SetScreen` 状态且距出手人 ≤ 2.5 m（取最近一次），记该队友一次掩护助攻与得分；每次命中最多一次。这是公开帧可观测的操作化代理，不等于 NBA 官方口径。
  4. **护筐威慑 `RimProtectionCard`**：`release_zone == 0` 且 `defender_slot` 为该防守人且 `nearest_def_dist_mm ≤ 1500` 的出手 → 被护筐出手数、被命中数、被封盖（`blocker_roster_idx`）、对位 FG%；威慑 = 本队其他防守人作为最近防守人时的篮下 FG% − 该防守人作为最近防守人时的篮下 FG%（正值为护筐更好）。
  5. **结构化教练发现 `CoachFinding{code, side, subject, metric, value, text}`**：与现有文本并存；规则阈值先验固定（Stint 净效率 ≤ −10 且 ≥ 10 回合；某类失误占比 ≥ 35%；`qsq_diff ≤ −5 pp` 且 ≥ 10 出手；护筐威慑 ≤ −5 pp 且 ≥ 10 次护筐；掩护助攻最多者），每条引用其指标值可追溯。
- **可见性**：沿用 `AnalyticsVisibility`——`PublicLiveOwnSide` 只输出己方的球员卡片、失误细分、掩护助攻与护筐（对手仅公开聚合）；`PostGameFull` 全量；新指标不依赖 Debug 帧。
- **测试策略**：`hoops-output/tests/analytics_tests.rs` 用合成事件/帧逐指标验证公式与非恒零；`hoops-output` 可依赖 `hoops-config` 建真实 2 场做非恒零冒烟；不改 wire 字段、不改引擎。

#### 18.2 交付与门禁（#144–#146）

- **实现**：新模块 `crates/hoops-output/src/player_cards.rs`（`project_player_cards(frames, events)` 纯函数：`TurnoverBreakdown`、`PlayerShotZoneCard`（含 qSQ/`qsq_diff`）、`ScreenAssistCard`、`RimProtectionCard`；`retain_side` 可见性过滤）；`analytics.rs` 的 `MatchAnalyticsSummary` 新增 5 个 `#[serde(default)]` 字段（`turnovers`、`shot_zones`、`screen_assists`、`rim_protection`、`findings`），`PublicLiveOwnSide` 只输出己方卡片、`PostGameFull` 全量并生成结构化 `CoachFinding`（`build_coach_findings`，阈值先验固定）。不改 wire 字段、不改引擎；`hoops-server/whatif.rs` 嵌入的汇总因 `serde(default)` 读兼容。
- **测试**：`hoops-output/tests/analytics_tests.rs` 6 条——失误分类与活/死球；五区/qSQ（共享单元 16/40、个人 `qsq_diff` 符号、干扰桶边界）；掩护助攻近/远与得分；护筐威慑（15 号 50% vs 队友 10% → −0.4；16 号 +0.4；远距离不计入）；真实 1 场（seed 33）：失误总数与 `TurnoverCommitted` 事件数、出手总数与 `ShotReleased` 事件数逐数相等，掩护助攻/护筐/封盖非恒零，结构化发现非空且同输入确定；己方可见性只含主队名单、发现为空；构造阈值正例 5 类触发、阈值以下只剩 60% 抢断占比一条。
- **门禁**：workspace **211 passed / 0 failed / 4 ignored**（205 + 6）；`cargo fmt --all -- --check`、`git diff --check` 干净；`cargo check --locked --offline -j 2 --workspace --all-targets` 0 error / 0 warning。引擎热路径未改动（分析仅在赛后/请求时运行）。
- **文档**：ARCHITECTURE.md 新增 §10.4。

### 19. P2.2 己方 Sidecar、七层 Viewer、战报与教练面板（p2-viewer，todo #147–#152）

#### 19.1 审计矩阵与设计（#147–#148）

- **现状**：

| 原目标 P2.2 条目 | 现状 | 状态 |
|---|---|---|
| `WS_TAG = 0x03` JWT 己方专属 `SelfCoachFrameSidecar`（45 B）与 124 B Public 复合成 170 B | `ws.rs` 只有 0x01 HPS1、0x02 PublicFrame、0x04 GameEvent；无 Sidecar | **缺** |
| `CHUNK_VERSION = 2` HSAD Zstd Sidecar | `archive.rs` `CHUNK_VERSION = 1`，块内只有帧 + 事件，读取对版本严格相等；黄金向量 `archive_soa_zstd_v1_golden` | **缺**（需保留 v1 读与 v1 黄金向量） |
| 三层可见性（公开 / 己方实时 / 赛后 Debug） | 公开：WS 0x02/0x04；赛后 Debug：仅归档授权流（PvP 未完赛禁止 Debug）；己方实时层缺失 | **部分** |
| 实时教练零 `live_pool` 增量 | `ByteQuotaPool` 64 MiB，`live_actor.rs` 按场预留 | 需以断言证明 |
| Viewer 七层 | `viewer/`（app 934 / codec 1469 / renderer 522 行）：已有朝向向量、掩护 T 形墙、球轨迹（18 点）、接触火花、Debug 叠加（目标点/对位/EPV）；**缺**封堵锥、脚步质量、多米诺、球员 1.5 s 轨迹与黑板、射手引力、Top-2 传球候选与拦截风险、按回合/覆盖/优势筛选、书签与 PBP 跳转 | **部分** |
| `TacticalPbpNarrator`（00 号、死球文字、30 ds 上下文） | `pbp_zh.rs` 逐事件 `render_event_zh`；00 号已处理（`jersey_number_code == 100`）；无上下文叙述者 | **部分** |
| Live 教练面板 | "执教"页：创建者暂停/继续、教练请求暂停、教练指令经 `ExternalCoachCommand` | **部分** |
| 权限负面用例、真实浏览器交互 | `server_integration.rs` 有 PvP DELETE 403 / forfeit；`scripts/verify_viewer_browser.mjs` 存在 | **部分** |

- **设计**：
  1. **`SelfCoachFrameSidecar`（hoops-core `wire_schema_v1`，45 B，规范小端，零 padding）**：`tick u32`(4) · `side u8`(1) · `handler_slot i8`(1，-1 无) · `decision_action u8`(1，`CandidateAction` 码，0xFF 本拍无决策) · `handler_epv_centi i16`(2) · `pass1_slot u8`(1) · `pass1_value_centi i16`(2) · `pass1_intercept_permille u16`(2) · `pass2_slot u8`(1) · `pass2_value_centi i16`(2) · `pass2_intercept_permille u16`(2) · `matchups [u8;5]`(5，己方防守对位 def 槽→攻槽，0xFF 无) · `screen_ready_ticks u8`(1) · `switch_iso_ticks_left u8`(1) · `observed_coverage u8`(1，己方进攻对对方覆盖的公开观测) · `play_phase_idx u8`(1) · `possession_id u32`(4) · `decision_tick u32`(4) · `reserved [u8;9]`(9) = 45。内容全部来自己方视角：己方持球人决策时记录最优动作与 Top-2 传球候选（槽位、价值、拦截风险，拦截风险用与传球结算相同的 `compute_pass_intercept_prob`），每拍更新状态字段；引擎本地保存、不进 `GameState`（不改状态哈希）、不消耗 RNG。
  2. **发射**：`SimSink::on_self_coach_frame(&mut self, side: u8, &SelfCoachFrameSidecar)` 带默认空实现（Null/WASM sink 不变，C-ABI 不变），Stage 8 每拍对双方各发一次；`VecSimSink` 存储。行为不变门禁：50 场校准 JSON 与 R7 逐字节相同、WASM 对等、分配探针 0。
  3. **WS 0x03**：JWT `Claims` 新增 `side: Option<u8>`（serde 默认）；带 `side` 且 `sim_id` 匹配的订阅者收到 `[0x03][45 B Sidecar][124 B PublicFrame]` = 170 B，其它订阅者仍收 0x02；Sidecar 直接进入有界发送队列，不从 `live_pool` 分配、不写入 WAL/检查点（零增量以 `live_pool.used()` 前后断言）。
  4. **归档 v2**：`CHUNK_VERSION = 2`，块头在 v1 字段后追加 `home_sidecar_count u16`、`away_sidecar_count u16` 与两条 45 B×n 的 Zstd 压缩载荷；读取接受 v1（无 Sidecar）与 v2；新增 `archive_soa_zstd_v2_golden` 黄金向量，v1 向量与测试不动；Sidecar 仅随 `PostGameFull` 授权归档下发。
  5. **Viewer**：`codec.js` 解析 0x03 合成消息；新增层：封堵锥（朝向 ±45°）、脚步/掩护质量（掩护 T 形墙按 `screen_ready_ticks` 着色）、对位/多米诺（Sidecar `matchups` 连线）、球员 1.5 s 轨迹与黑板（最近 15 拍位置）、射手引力与 EPV（三分属性按距离衰减的热区）、Top-2 传球候选与拦截风险（Sidecar 虚线 + 百分比）、按回合/覆盖/优势筛选与书签和 PBP 跳转；用 `agent_browser` 真实交互并截图。
  6. **`TacticalPbpNarrator`**：按 30 ds（3 s）窗口合并事件为叙述段：死球时段（违例/犯规/暂停/节间）给出"死球"文字与原因，00 号沿用现有标签；单测覆盖 00 号、死球、窗口合并。
  7. **Live 面板**：复用现有指令入口；状态来自公开帧 + 己方 Sidecar（决策、Top-2 传球、掩护就位）。

#### 19.2 交付、验收与门禁（#149–#152）

| 原目标 P2.2 条目 | 交付 | 证据 |
|---|---|---|
| `WS_TAG = 0x03` JWT 己方专属 Sidecar（45 B）与 124 B 合成 170 B | `wire_schema_v1/sidecar.rs`；`ws.rs` 按角色配对发送；`live_actor.rs` 广播不入保留尾 | 单测 2（45 B 往返、保留位拒绝、170 合成断言）；m3_m4 整场回归；服务端三客户端集成测试（主/客各收 170 B 且只含己方、观战者只收 0x02） |
| `CHUNK_VERSION = 2` HSAD Zstd Sidecar | `archive.rs` v2 块（先主后客）、读取器接受 1/2、v1 字节不变 | `output_tests` v2 往返/区间/截断拒绝；黄金向量 `archive_soa_zstd_v2_golden.*`；`verify_viewer_codec.mjs` 20 条逐字段核对 |
| 三层可见性、零 `live_pool` 增量 | `frames?stream=coach` `SCD1`（完赛 + 非观战，己方）；观战者下载去 Sidecar、教练只含己方；Sidecar 不入 WAL/检查点/保留尾 | `test_narrative_endpoint_locks_live_matches_and_serves_finished_ones`（Live 403、SCD1 记录 side==0 且 ≤ 区间、观战者 403 与 v1 下载、教练下载只含主队） |
| Viewer 七层 | `renderer.js` 六图层开关 + 黑板；`codec.js` 0x03/SCD1/v2 | `scripts/verify_viewer_p22.mjs`：持球拍 12120 截图含黑板、Top-2 箭头与拦截率、引力光环、轮转对位虚线、轨迹、封堵锥；`target/verify/viewer/p22-*.png` 共 10 张 |
| `TacticalPbpNarrator` | `pbp_zh.rs` 流式/批量；`GET /narrative`；CLI `pbp_narrative_zh.txt` | 单测 5（回合段、续段、死球开合、#00、流式=批量）；端点集成测试（200/403/区间过滤）；整场 787 段、70 个死球段 |
| Live 教练面板 | 教练面板 Sidecar 全字段读出；观战者提示 | 浏览器验收（完赛 SCD1 与 Live 0x03 两条路径） |
| 权限负面、真实浏览器交互 | 回归脚本更新（识别 0x03、持球拍再叫暂停、断言合成消息） | `verify_viewer_browser.mjs` 通过（568 条 0x03）；`verify_viewer_p22.mjs` 通过 |

- **门禁**：workspace **222 passed / 0 failed / 4 ignored**；`cargo fmt --check`、`git diff --check` 干净；`cargo check` 全目标 0 error / 0 warning；引擎热路径探针 0 分配（终端 sweep 25.7 µs）；官方 50 场 JSON 与 R7 **逐字节相同**；WASM 对等 NBA 31 022 条终值哈希不变（`537f9c13…`，WASM sink 不消费 Sidecar）。
- **过程记录**：原生 agent-browser 0.41.0 被工具拒用（需 ≥ 0.45.0，本会话无法重载），改用仓库既有的 Playwright/Chromium 验收路径；浏览器首跑暴露了渲染器参数名 `window` 遮蔽全局导致的初始化崩溃，已修复；`element()` 辅助函数只取第三个类名参数，已修正；回归脚本的“叫暂停”在主队无球拍被规则拒绝（`NotInPlayerControl`，引擎行为未变），改为等到主队持球拍再请求。
- **已知边界**：Live 对局的最终归档仍为 v1（Sidecar 不保留，保证零 `live_pool` 增量），完赛后 `stream=coach` 对 Live 对局返回空段包；Sidecar 的赛后回看仅对 `full_trace`/CLI 归档可用。教练的帧在合成消息中可能晚于同拍事件到达（配对持帧）。

### 20. P2.3 赛后 CRN What-If 与资源背压（p2-whatif，todo #153–#157）

#### 20.1 审计矩阵与设计（#153–#154）

- **现状**：

| 原目标 P2.3 条目 | 现状（`crates/hoops-server/src/whatif.rs`，约 1 500 行） | 状态 |
|---|---|---|
| Philox CRN、同根种子、分支点 | 从 `.hreplay` 重演基线到 `branch_tick` 取 `EngineCheckpointSnapshotV2`；`derive_crn_seed(seed, branch_tick, variant_index) = sha256(seed‖branch_tick‖variant)[..8]`，`seed_variants ∈ 1..=8` | 已有 |
| 对手命令冻结、己方命令替换 | 对手历史命令经 `try_enqueue_historical_cmd` 重入（`retain_side_history_after_branch`），己方由 `override_commands[{apply_at_tick, phase, command}]` 替换（≤ 64 条），`command_outcomes` 回报 accepted/anchored_tick | 已有 |
| 终场与 ΔNetRTG/ΔWP | 变体跑到终场（`final_tick`/`cursor_finished`）；`causal_delta` 含分差、ORtg、DRtg、eFG、3PA、TOV、ORB、拥堵；`margin_ci95`、`whatif_win_rate` | **缺显式 `delta_net_rtg`（= ΔORtg − ΔDRtg）与 `delta_win_probability`（= 胜率 − 基线是否获胜）** |
| 实时无额外快照 | 分支快照来自赛后重演，不在 Live 路径产生快照 | 已有 |
| 未完赛 `POST /whatif` 403 | `MatchNotFinished`（观战者 `SpectatorCannotRunWhatIf`，`fast_batch` 409，中止 410） | 已有，仅 403 有测试 |
| 实时 `GET /analytics` 仅己方公开派生 | 观战者 403；主/客教练 `PublicLiveOwnSide(own)`（`visibility = public_live_own_side`）；管理员可指定 side | 已有，无测试 |
| `batch_semaphore ≤ 8`、176 MiB 背压 | `MAX_ACTIVE_BATCH_ENGINES = 8`；`BATCH_POOL_CAP 192 MiB`、`HWM 176 MiB`：≥ HWM 时 `full_trace` 与 What-If 返回 429 `BatchPoolBackpressure`，信号量 `acquire_owned`，池 `try_reserve` 失败 507 | 已有，无测试 |

- **设计**：
  1. `WhatIfResponse` 新增 `delta_net_rtg = causal_delta.delta_ortg − causal_delta.delta_drtg` 与 `delta_win_probability = whatif_win_rate − baseline_won`（基线 `baseline_margin_from_side > 0` 记 1），加法式字段，不改既有字段。
  2. 测试（`server_integration.rs`，真实 Chromium 无关）：① 完赛 `full_trace` 上的成功路径——无覆盖命令的 2 个种子变体：响应字段自洽（ΔNetRTG 公式、ΔWP 公式）、变体跑到终场、**同一请求重复提交响应逐字节相同**（CRN 确定性）；② 己方替换（`set_offensive_play`，`force_immediate`）→ `command_outcomes[0].accepted` 且有 `anchored_tick`，结果与基线可不同；③ 负面：观战者 403、`fast_batch` 409、`seed_variants = 9` 400、未完赛 403（已有）；④ `/analytics`：观战者 403，主队教练只得主队 Stint 且 `visibility = public_live_own_side`；⑤ 背压：测试内直接向 `state.quotas.batch_pool` 预留 176 MiB → `full_trace` 与 `/whatif` 均 429 `BatchPoolBackpressure`，释放后恢复 200；信号量：持有全部 8 个许可 → `full_trace` 请求在 1.5 s 内不返回，释放一个后完成。

#### 20.2 交付、验收与门禁（#155–#157）

- **实现**：`WhatIfResponse` 新增 `delta_net_rtg`（= ΔORtg − ΔDRtg）与 `delta_win_probability`（= `whatif_win_rate` − 基线是否获胜）；`docs/ARCHITECTURE.md` §11.4 端点表补齐 `/frames?stream=coach`、`/whatif`、`/analytics`、`/narrative` 四行（此前表中没有 What-If 与分析端点）。
- **测试**：`test_whatif_crn_deltas_negatives_analytics_visibility_and_backpressure`——① 完赛 `full_trace` 上 2 个种子变体跑到终场，ΔNetRTG/ΔWP 公式成立，每个变体的 `causal_delta.delta_margin = 变体分差 − 同种子配对基线分差`（配对基线按变体种子重跑原始命令，因此可与原比赛分差不同），不同变体种子不同，**同一请求重复提交响应逐字节相同**；② 己方替换 `set_offensive_play{force_immediate}` 在分支后被接受并定锚于 ≥ 指定拍；③ 观战者 403 `SpectatorCannotRunWhatIf`、`fast_batch` 409、`seed_variants = 9` 400；④ `/analytics`：完赛 → `post_game_full`（双方 Stint），Live 主队教练 → `public_live_own_side`（仅主队 Stint 与球员卡、对手效率清零、无对位明细、无结构化发现），观战者 403；⑤ 向批量池预留 176 MiB 后 `full_trace` 与 `/whatif` 均 429 `BatchPoolBackpressure`，释放后 200；持有全部 8 个批量许可时请求 1.5 s 内不返回，释放后 201。
- **过程记录**：测试三处假设被实现纠正——`command_outcomes` 在响应顶层而非每变体；配对基线按变体 CRN 种子重跑（不是原比赛分差）；`AnalyticsResponse` 平铺 `summary` 且 `CommandSide` 序列化为 `Home`。另修正一处我写错的字节窗口长度（22 写成 23）。
- **门禁**：workspace **223 passed / 0 failed / 4 ignored**；`cargo fmt --check`、`git diff --check` 干净；`cargo check` 全目标 0 error / 0 warning；热路径探针 0 分配（终端 sweep 29.8 µs）。What-If 不改引擎与 wire 格式。

### 21. P2.4 长尾规则生成路径、罚球后球权与极端减员（p2-rules，todo #158–#162）

#### 21.1 审计矩阵与设计（#158–#159）

- **"14 项长尾规则"的界定**：原设计文档不在仓库，无法逐字核对；本任务把"长尾"界定为 **没有真实引擎触发路径或没有任何真实引擎测试的 `RuleCode`**（`RuleCode` 枚举冻结 38 项，不新增）。审计方法：全 crate 搜索 `RuleCode::X` 的生成点（排除枚举与 PBP），测试目录按名字与数值码双重搜索。

| 规则 | 生成点 | 真实引擎测试 | 缺口 |
|---|---|---|---|
| `VIO_JUMP_BALL` | **无**（跳球阶段只发 `JumpBallTapped`，提前拍击无违例） | 无 | 无触发路径（ARCH §8 声称 FIBA Art. 12.2.4 下降期拍击已验证——文档与代码不符） |
| `WHISTLE_INADVERTENT` | **无** | 无 | 无触发路径；状态机已预留 `WhistlePendingCommit → InboundSetup`（ARCH L421） |
| `FOUL_INBOUND_BEFORE_RELEASE` | **无** | 无 | 无触发路径（`InboundSetup` 阶段不步进接触物理） |
| `FOUL_DOUBLE` | **无** | 无 | 无触发路径；ARCH L1498 的提交规则未实现 |
| `FOUL_CLEAR_PATH` | **无** | 无 | 无触发路径；ARCH 声称"5 条件 + 2 排除"已验证——不符 |
| `FOUL_TECH_CONDUCT` / `FOUL_FLAGRANT_1` / `FOUL_FLAGRANT_2` / `FOUL_UNSPORTSMANLIKE` / `FOUL_DISQUALIFYING` | 仅裁决→罚则映射（`rules_commit.rs:646–650`）与罚球者选择（`rules/mod.rs:848–890`） | 无 | **无任何比赛中打开这些裁决的触发点**；罚球后球权的处理逻辑存在（`RetainedInbound`、`FtSeriesSpec.on_complete`），无端到端测试 |
| `VIO_KICKED_BALL`、`VIO_GOALTEND`、`VIO_BASKET_INTERFERENCE`、`VIO_FT_VIOLATION`、`HELD_BALL`、`FOUL_AWAY_FROM_PLAY`、`FOUL_TRANSITION_TAKE`、`FOUL_ILLEGAL_SCREEN`、`FOUL_LOOSE_BALL`、`FOUL_TECH_FLOPPING` | 有（`mod.rs:5815/5833`、`3490/3492`、`2796`、`offense.rs:1988`、`rules/mod.rs:873`、`mod.rs:4868/4877`、`4430`、`rules_commit.rs:652`） | 仅 `HELD_BALL` 1 个文件、`FOUL_TECH_FLOPPING` 1 个文件 | 缺真实引擎正反例 |
| `VIO_DOUBLE_DRIBBLE`、`FOUL_TECH_EXCESSIVE_TIMEOUT` | 有 | 各 2 / 1 个文件 | 覆盖存在，本任务只补缺口 |
| 极端减员 | `fouled_out_staying_on_court`（NBA 留场）已实现；`GameEndReason::FibaLossByDefault` **从未被触发**（引擎只产生 Normal/ForfeitHome/ForfeitAway/MaxSimTicks/Determinism） | 无 | FIBA 少于 2 人判负未实现（ARCH §10.3/状态机 L392 声称存在） |

- **设计（按风险与确定性排序）**：
  1. **罚球后球权端到端回归（既有机制验证）**：在真实 Live 场景用 `open_pending_ruling` 打开 NBA 技犯（1 罚 + `RetainedInbound{原球权方, NearestToInterruption}`）、NBA F1/F2（2 罚 + 罚球线延长线发球、F2 另加驱逐；F2 罚球者由教练指定）、FIBA 违体（2 罚 + `FibaFrontcourtThrowInLine` + 140），断言 `FreeThrowResolved` 次数、`RulingFinalized.ft_shots_enqueued`、`PossessionEstablished` 的 side/spot 与进攻时钟；与 ARCH L345/L613 不符即修正实现。
  2. **`FOUL_DOUBLE`**：同拍双方各一次个人犯规（同一 `whistle_tick` 的第二条裁决与第一条异侧且均为个人犯规）→ 合并为 `FOUL_DOUBLE`，不罚球；有控球/发球方维持原方 `InboundSetup`（NBA 12B §VI-c：后场恢复重置 240），均无控球时 NBA 中圈跳球 / FIBA 箭头。正例：同拍异侧两裁决 → 单条 `FOUL_DOUBLE` 事件 + 零罚球 + 原控球方发球；反例：同侧两裁决或异拍 → 按原路径分别处理。
  3. **`FOUL_CLEAR_PATH`**：NBA，非最后两分钟，持球人被非投篮犯规（`FOUL_BLOCKING`/`FOUL_REACH_COMMON`）且满足：被犯规方控球、球在其后场且已过过后场罚球圈顶、球与对方篮筐之间无防守人、犯规者非打球动作（以"犯规人与球距离 > 0.9 m"作可观测代理）→ 改判 `FOUL_CLEAR_PATH`：2 罚 + `RetainedInbound{被犯规方, NearestToInterruption}`。测试：纯条件函数用真实状态正反例 + 提交路径回归。
  4. **`VIO_JUMP_BALL`**：跳球阶段在球上升期（`ball.vz_m_s > 0`）登记拍击 → 违例，`ViolationTriggered{VIO_JUMP_BALL}`，由非拍击方在跳球点发球（NBA Rule 6 / FIBA Art. 12.2.4）；下降期拍击合法为反例。
  5. **FIBA 少于 2 人判负**：强制下场执行后（`rules_commit.rs` P1 路径），FIBA 规则下若某队场上"非强制下场"球员少于 2 → `GameOver{FibaLossByDefault}`，比分按 ARCH §10.3：对方 2:0，若对方领先则保留其比分；NBA 保持留场规则不判负。测试：FIBA 场景中一队仅剩 1 名可上场球员时触发强制下场 → 终场原因与比分。
  6. **`FOUL_INBOUND_BEFORE_RELEASE` / `WHISTLE_INADVERTENT`**：触发分别需要 `InboundSetup` 阶段的接触物理与误哨概率参数（后者需 `EngineTunables` 修订 3 新增字段并重生成 V2 黄金向量）。本轮先实现并测试提交路径（发球前犯规：防守方犯规则原方原点重新发球并重置 5 秒；误哨：有控球方维持、自由球 NBA 中圈跳球 / FIBA 箭头），触发路径记为待决项交用户决定，不以枚举或仅提交路径冒充完成。

#### 21.2 交付、验收与门禁（#160–#162）

- **设计修正（相对 §21.1）**：原方案文档对 14 项"长尾规则"的界定改为以**生成路径**为准；官方规则核对（NBA Rule 12A §V/§VI、12B §V(6)/§VI/X、Rule 3 §I、Rule 4 §IV-i、Rule 7 §IV；FIBA Art. 21.2.1、35.1.2）纠正了三处实现假设：NBA 双方个人犯规**不计团队犯规**（FIBA 计）；FIBA 缺员判负在获判方领先时**保持原比分**（否则 0:2）；发球前犯规按个人犯规常规罚则（不是固定 1 罚）。详细矩阵见 `docs/ARCHITECTURE.md` §8.4.1 与 §9 实测状态。
- **实现（`crates/hoops-core`）**：
  - `rules::merge_same_tick_double_foul`：同拍异侧两条个人犯规在 `open_pending_ruling` 入口合并为 `FOUL_DOUBLE`（FIBA 要求同两人互犯；恶意/违体/夺权不参与）；提交点两人各记个人犯规（NBA 不计队犯、FIBA 计），零罚球，原控球/发球方 `InboundSetup`（NBA 后场重置 240、前场保留；无控球方 NBA `CenterCircle` 跳球 / FIBA 箭头）。
  - `SimulationEngine::clear_path_qualifies` / `transition_take_qualifies`（零 RNG 公开谓词）：对 `FOUL_REACH_COMMON`/`FOUL_BLOCKING` 在 `open_pending_ruling` 入口按几何条件升级——**限教练显式故意犯规模式**（引擎中唯一建模的"未打球"意图）。清路：NBA、转换窗口、控球、持球人、球过后场罚球圈顶延长线（`-length/2 + paint_length + 1.8288 m`）且前方无防守人，L2M 不排除 → 2 罚 + `NearestToInterruption` + 240，罚球不占 lane。转换 take：不满足清路且非 Q4/OT L2M、犯规者在被犯规者齐平或身后 → 1 罚 + 原方发球，后场 240 / 前场 14-or-keep。自然追防抢断保持普通犯规（实测放开后 seed 34 单场 8 次路径犯规，远超 NBA 频率并扭曲校准，故不放开；记录为设计决策）。
  - 罚后球权：`FOUL_FLAGRANT_1/2`（2 罚 + `FreeThrowLineExtended` + 240）、`FOUL_UNSPORTSMANLIKE`/`FOUL_DISQUALIFYING`（2 罚 + `FibaFrontcourtThrowInLine` + 140）、`FOUL_TECH_CONDUCT`（1 罚 + 原控球方 `NearestToInterruption`、时钟保留）、`FOUL_CLEAR_PATH`/`FOUL_AWAY_FROM_PLAY`/`FOUL_TRANSITION_TAKE` 保留球权；`F2`/`D` 立即驱逐、第二次 `F1`/`U` 驱逐并走强制补位；清路/远离球/转换 take 罚球标记 `is_technical_or_flagrant`（不占 lane）。
  - 极端减员：`rotation::retain_or_restore_nba_short_handed_player`（NBA Rule 3 §I-a 留场 / §I-b 按 `foul_out_seq` 逆序召回）+ `rules_commit::assess_short_handed_technical`（每次留场/召回/留场后再犯均追加 1 罚技犯，不计 bonus 队犯，技犯罚球先于个人罚球执行，Rule 12A §V-g）；`check_fiba_loss_by_default`（FIBA 可用 < 2 人 → `FibaLossByDefault`，Art. 21.2.1 比分），接入提交点、`InboundSetup`/`FreeThrows`/`JumpBall` 的 Stage 2 之后与节末。
  - **补做（审计驳回后，#168–#171）：真实生成路径**——(1) `FOUL_AWAY_FROM_PLAY`：无 HackTarget 的故意犯规模式就近对无球队员犯规，L2M 升级（`engine/offense.rs`）；(2) 恶意/违体/夺权：`rules_commit::excessive_contact_upgrade` 按 CCD 碰撞前闭合速度分级（≥ 7.0 m/s 无 LGP → F1/U；腾空且 ≥ 9.0 → F2/D），闭合速度由 `physics::run_swept_ccd_step` 的 `closing_speed` 出参在三个跨队接触解决点记录到引擎瞬态 `transient_contact_closing_m_s`（不进 `GameState`、不参与哈希）；(3) 误哨与假摔：`inadvertent_whistle_fires` / `flopping_fires` 用 RefereeNoise 的独立计数槽（cid 0xFF → 槽 32、cid 0x0F → 槽 15，均不移动任何既有抽样）以 2e-6 / 3e-5 触发；(4) 发球前犯规：发球阶段 CCD 接触对接球人闭合速度 ≥ 1.5 m/s；(5) `VIO_JUMP_BALL` 以不变量测试证明按构造不可发生。测试钩子 `SimulationEngine::debug_referee_override`（`RefereeOverride::{InadvertentWhistle, Flopping, InboundBump}`）只强制分支，不改抽样。
- **回归（`crates/hoops-core/tests/p2_long_tail_rules.rs`，20 项，全部真实引擎步进）**：清路经真实 `open_pending_ruling` 开哨路径自动升级（含无转换窗口的普通犯规对照）与谓词六个反例；转换 take 正反例（含 L2M 停用）；双方犯规同拍合并（NBA/FIBA 记账差异）与同侧/异拍不合并反例；恶意/违体/夺权罚后球权与时钟（含驱逐与补位）；技犯 1 罚 + 原球权；NBA 第六犯留场 + 技犯（技犯先执行）、留场后再犯同样处理、驱逐后逆序召回 + 重入场技犯；FIBA 判负两种比分规则 + 节末触发 + 有一名替补不判负反例；跳球违例/误哨/发球前犯规（防守方/发球方）恢复路径。既有 `m1_fsm_physics` 36/36、`m3_m4_rules_rotation` 35/35（含 HackTarget 回归：无转换窗口保持 `FOUL_REACH_COMMON`）。
- **行为影响（必须记录）**：`configs` 默认 `IntentionalFoulPolicy::Auto`，Q4 落后方进入故意犯规模式后的 take foul 若对快攻持球人构成清路即升级（Rule 12B §V(6) 在 L2M 仍适用）。官方 50 场（seed 42，exp 11）中 seed 77/78/79 各 1 次（如 seed 77 Q4 00:11.3 主队 Jaylen Brown 路径犯规 → 2 罚 + 球权）。新基线 `target/verify/calib/P24_rules_50.json`：`avg_total_ppg 110.13`、`avg_tpa_share 0.4512`（R7 0.4514）、`ast_pct 0.7422`、`avg_fta_per_fga 0.2808`、`pace 101.41`（R7 101.44）、`avg_pf_per_team 18.13`，`within_targets=false` 的红色项仍为 `avg_tpa_share` 与 `ast_pct`，与用户接受的 R7 9/11 记录一致；R7 逐字节复现不再成立，`R7_switch_iso_50.json` 保留为历史记录。
- **生成路径最终状态（2026-11-30 补做后）**：14 项全部有引擎生成路径或被证明按构造不可发生——自然可达：`FOUL_DOUBLE`（同拍合并）、`FOUL_CLEAR_PATH` / `FOUL_TRANSITION_TAKE`（故意犯规模式几何改判）、`FOUL_AWAY_FROM_PLAY`、恶意/违体/夺权（闭合速度分级）、`FOUL_TECH_CONDUCT`（留场/召回技犯）、`FOUL_TECH_FLOPPING` / `WHISTLE_INADVERTENT`（微概率）、`FOUL_INBOUND_BEFORE_RELEASE`（发球接触）、`FibaLossByDefault`；按构造不可发生：`VIO_JUMP_BALL`（不变量测试）。20 场 × NBA/FIBA 频率实测：恶意犯规 3/20（0 F2）、违体 3/20（0 D）、假摔 NBA 0 / FIBA 1、误哨 0、发球前犯规 0。仍为裁判事实输入的只剩 conduct 类技犯的主观判定与夺权的主观分级（已由物理分级覆盖过度/危险接触）。
- **门禁（最终工作树，2026-11-30）**：`cargo fmt --all --check` 与 `git diff --check` 干净；`cargo check --locked --offline --workspace --all-targets` 0 error / 0 warning；全量 `cargo test --locked --offline --release --workspace -j 2 -- --test-threads=1` **238 passed / 0 failed / 4 ignored**（`target/verify/p24/workspace-tests.log`，较 P2.3 的 223 多出本任务 15 项回归）；`physics_budget` 4/4 零堆分配；`hoops-cli lint` Layer 1 NBA seed 42 与 FIBA seed 7 整场 `passed: true`；Native/WASM 整场逐位一致（`trace-hashes --ticks 600000` + 重建 wasm32 + `node scripts/verify_wasm.mjs`：NBA 31 021 条、FIBA 25 135 条 rolling hash 全等，14 个冻结导出，memory 27 pages ≤ 64，初始化后 0 次 `memory.grow`）；`hoops-cli bench --ticks 30000` 30 637 ticks/s。Rust LSP 在本环境不可用，pi-lens 仅为信息级提示。
- **过程记录**：改判谓词两度放宽→收紧——先对 HackTarget 排除，再按 NBA 公告对自然追防抢断放开，实测 seed 34 单场 8 次路径犯规并使官方 50 场 PPG 跌至 109.93，于是收敛为"仅教练显式故意犯规模式"；重构时曾丢失"大表走表当拍不换人"守卫导致轨迹漂移（DEF_3S 回归 3+3=6 超上限），已恢复；新增的留场判定曾对 `ROSTER_IDX_NONE`（超额暂停技犯）越界 panic，由全量门禁抓出并修复。

### 22. 总验收：以最终工作树重跑原门禁（final-gates，todo #163–#167）

#### 22.1 冻结指纹（#163）

- HEAD `e7aeb509506ee9eceadab6fb53ae3d58ef4283c8` + 工作树（`git diff | sha256` 前缀 `f3988dd2ca6eea04`，未跟踪 19 个文件；R7 时为 `fc9695471a227b26`，差异即 P2.1–P2.4 的全部改动）。
- 配置 sha256 前缀：`configs/tunables/default_v1.toml` `82fe9b766d25986e`（冻结）、`boston_five_out.toml` `75bb39ead9dacde9`、`mile_high_hub.toml` `cef05736747b4cc1`、`configs/rules/nba.toml` `aa212f4045601b7b`——与 R7 完全相同，校准残余不来自配置漂移。
- `target/release/hoops-cli` mtime 2026-11-30T13:36:32Z（含 P2.4 最终修复后重建）。对阵与命令同 §16.9。

#### 22.2 官方 50 场（#164）与四批留出重跑（#165）

- **官方（`--exp-id 11 --seed 42` → 实际 33–82，`target/verify/calib/FINAL_s42_50.json`）**：PPG 110.13 ✓、pace 101.41 ✓、ORTG 108.27、eFG 0.5400 ✓、**3PA 0.4512 ✗**、FTR 0.2808 ✓、PF 18.13 ✓、ORB 0.2688 ✓、TOV 14.78% ✓、**AST% 0.7422 ✗**、拥堵 0.0165 ✓、间距 2.431 m ✓ → **9/11**（与 R7 同；差异仅为 §21.2 记录的 3 场清路改判）。
- **四批预注册留出（§15.2 登记；R10 已首次运行并退役为已观察样本，本轮为最终树一致性重跑，`FINAL_holdout_s{200,300,400,500}.json`，不构成新的独立验收）**：

| CLI seed → 实际 | PPG | pace | 3PAR | AST/FGM | 绿 | R7 同批 |
|---|---:|---:|---:|---:|---:|---:|
| 200 → 195–244 | 110.94 | 100.74 | 45.35% ✗ | 74.93% ✗ | 9/11 | 9/11 |
| 300 → 295–344 | 112.55 | 102.27 ✗ | 44.87% ✗ | 73.88% ✗ | 8/11 | 8/11 |
| 400 → 411–460 | 112.95 | 102.05 ✗ | 44.63% ✗ | 74.50% ✗ | 8/11 | 8/11 |
| 500 → 511–560 | 113.72 | 103.08 ✗ | 44.67% ✗ | 72.93% ✗ | 8/11 | 8/11 |

  （其余绿项 eFG/FTR/PF/ORB/TOV/拥堵/间距四批全部与 R7 同状态。）
- **读数**：最终树的全部指标与 R7 逐批同绿、数值漂移 ≤ 0.02（P2.4 清路改判只改变 50 场中 3 场的个别回合）；3PA（0.446–0.454）与 AST%（0.729–0.749）在全部批次红——系统性残余，归 `p1-calibration-residual`，需用户逐项确认的新设计（§16.6 候选 C/D 或两步序列）。

#### 22.3 工程门禁（#166，最终工作树）

| 门禁 | 结果 | 证据 |
|---|---|---|
| `cargo fmt --all --check` / `git diff --check` | 干净 | — |
| `cargo check --locked --offline --workspace --all-targets` | 0 error / 0 warning | `target/verify/p24/check.log` |
| `cargo test --locked --offline --release --workspace -j 2 -- --test-threads=1` | **238 passed / 0 failed / 4 ignored** | `target/verify/p24/workspace-tests.log` |
| Linter Layer 1（`hoops-cli lint --max-ticks 600000`，NBA seed 42 / FIBA seed 7） | 整场 `passed: true` | — |
| `physics_budget` 探针 | 4/4，500 步零堆分配 | — |
| Native/WASM 整场逐位一致（`trace-hashes --ticks 600000` + 重建 wasm32 + `verify_wasm.mjs`） | NBA 31 021 条、FIBA 25 135 条全等；14 导出、27 pages、0 grow | `target/verify/p24/{spec,native}_*.bin/.htr` |
| `hoops-cli bench --ticks 30000` | 30 637 ticks/s | — |
| `.hreplay ≤ 2 MiB` | `match.hreplay` 8 KiB；`frames.hframes.zst`（含 P2.2 Sidecar）2034 KiB < 2048 KiB | `target/verify/p24/final-game/` |

#### 22.4 任务状态与用户决策点（#167）

- goal `mwwyrbib-yq69fj`：21 项中 **20 项完成**（P0 全部、P1 除 `p1-calibration-residual`、P2 全部、final-gates）；`p1` 父任务因其唯一未完成子任务而保持 pending。
- **未闭合项只有一个**：`p1-calibration-residual`——3PA ≤ 0.44 与 AST% 0.60–0.66 在所有已观察与留出批次均为红，§16.6–16.8 已证明单旋钮与已测路径不能闭合，按用户 2026-11-30 的决定须由用户逐项确认新设计后方可实施。门槛未放宽、样本未挑选、留出未被用作实验种子。
- **用户决策点**（二选一）：(a) 接受 9/11 为最终记录并以 `/goal-tweak` 把残余移出目标（或保持 goal 未完成状态）；(b) 确认 §16.6 候选 C（样本队 TOML 选择 `post_iso`）、D（非接球即投出手的有限惩罚）或"两步序列"中的任一机制，授权后按 §15 的 CRN 程序实施并登记**新的**不重叠留出批次终验。

#### 22.5 用户决定：接受 9/11 为最终记录（2026-11-30）

- **决定（用户）**：接受官方 50 场与四批留出的 9/11 绿为最终记录（§22.2），不再为 3PA ≤ 0.44 与 AST% 0.60–0.66 追求新设计；`p1-calibration-residual` 按用户明确指示记为 skipped（非规避工作）。门槛未放宽，样本未挑选，留出未被用作实验种子。
- **最终读数**：3PA 0.446–0.454（带 0.36–0.44）、AST% 0.729–0.749（带 0.60–0.66）在全部已观察批次红；其余 9 项（PPG、pace、eFG、FTR、PF、ORB、TOV、拥堵、最小间距）全部绿。
- **残余归因（供后续接手）**：接球后 0.3–0.8 s 急停三分占 3PA 主体（§15.4 出手分层），且几乎每次命中都被「2.5 s 内传球 + ≤0.8 s 运球」规则归因为助攻；缺少单打/背身/补篮等非助攻出手结构是根因，已在 §16.6–16.8 证明不能靠单旋钮闭合。若未来重启，候选 C/D 与两步序列的实验记录（§16.7–16.8）可直接复用，须登记新的不重叠留出批次。
- **工程终态**：HEAD `e7aeb50` + 工作树 diff `f3988dd2ca6eea04`，门禁见 §22.3；未提交（沿用本 goal 一贯的不提交约定）。

#### 22.6 审计驳回后的补做与复核（#168–#172，2026-11-30）

- **驳回原因与处理**：(1) P2.4 九个规则码只有提交链——已补真实引擎生成路径（§21.2「补做」与 ARCH §8.4.1）：`FOUL_AWAY_FROM_PLAY`、恶意/违体/夺权（CCD 碰撞前闭合速度分级 ≥ 7.0 / 腾空 ≥ 9.0 m/s）、`WHISTLE_INADVERTENT`（2e-6/活球拍）、`FOUL_TECH_FLOPPING`（3e-5/未吹接触拍）、`FOUL_INBOUND_BEFORE_RELEASE`（发球接触 ≥ 2.0 m/s × 1% 概率）、`FOUL_TECH_CONDUCT`（留场/召回技犯）、`VIO_JUMP_BALL` 按构造不可发生（不变量测试）；`p2_long_tail_rules.rs` 15 → 20 项，全部经 `open_pending_ruling` 真实路径（`debug_referee_override` 只强制分支或跳过概率）。(2) 完成判定措辞——**§22.4/§22.5 与用户修订稿中「四批留出其余 9 项绿」不成立**：留出为 9/8/8/8，除已接受的 3PA、AST% 外还有带边 pace（s300 102.1、s400 103.0）与 s500 的 FTR 0.309（带 0.23–0.30）；正确表述见下表，需用户 `/goal-tweak` 修正目标措辞。(3) 指纹——在本节末尾按最终树重记。
- **发球前犯规的循环教训**：确定性判罚在"重新执行发球 → 同一阵型碰撞重现"下无限循环（seed 520 单场 3 567 犯/队、比分 1135:1104），改为独立 RefereeNoise 计数槽的 1% 概率后官方 50 场 PF 18.13 → 18.21、FTR 0.281 → 0.294，均在带内。
- **最终工作树校准（`target/verify/calib/FINAL4_*.json`，对阵 boston_five_out vs mile_high_hub，`--exp-id 11`）**：

| 批次 | PPG | pace | eFG | 3PAR | FTR | PF | ORB | TOV | AST% | 拥堵 | 间距 | 绿 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 官方 seed 42 → 33–82 | 110.53 | 101.61 | 0.5352 | 44.92% ✗ | 0.2943 | 18.21 | 0.2572 | 0.1460 | 72.87% ✗ | 0.0165 | 2.425 | **9/11** |
| 200 → 195–244 | 112.19 | 101.97 | 0.5416 | 44.77% ✗ | 0.2989 | 18.74 | 0.2768 | 0.1427 | 74.10% ✗ | 0.0165 | 2.423 | 9/11 |
| 300 → 295–344 | 110.95 | 102.13 ✗ | 0.5415 | 45.31% ✗ | 0.2935 | 19.11 | 0.2667 | 0.1535 | 73.31% ✗ | 0.0165 | 2.422 | 8/11 |
| 400 → 411–460 | 112.48 | 103.01 ✗ | 0.5449 | 44.73% ✗ | 0.2865 | 18.38 | 0.2728 | 0.1557 | 73.76% ✗ | 0.0164 | 2.428 | 8/11 |
| 500 → 511–560 | 110.26 | 101.75 | 0.5384 | 44.20% ✗ | 0.3091 ✗ | 19.08 | 0.2612 | 0.1469 | 74.46% ✗ | 0.0166 | 2.423 | 8/11 |

  与补做前（§22.2）同绿数；3PA/AST% 全批红为已接受残余；补做引入的微概率与分级路径只改变少数场次。
- **门禁（最终树）**：`cargo fmt --all -- --check` 与 `git diff --check` 干净；`cargo check --locked --offline --workspace --all-targets` 0 warning；`p2_long_tail_rules` 20/20、`physics_budget` 4/4 零堆分配；`hoops-cli lint` NBA seed 42 / FIBA seed 7 整场 `passed: true`；Native/WASM 整场逐位一致（NBA 34 118 条、FIBA 25 446 条，14 导出、27 pages、0 grow）；`bench --ticks 30000` 30 726 ticks/s；全量 workspace 结果见本节末尾。
- **全量 workspace（最终树，无并发构建）**：`cargo test --locked --offline --release --workspace -j 2 -- --test-threads=1` **243 passed / 0 failed / 4 ignored**（27 个套件含 doctest；`target/verify/p24/workspace-tests-5.log`，较 §22.3 的 238 多出本节 5 项新回归）。此前一次 `workspace-tests-4.log` 中 `hoops-audit` doctest 的异常退出，是我同时执行 wasm32 构建/探针测试导致 target 产物被替换的并发问题，代码未变、重跑全绿。
- **状态**：驳回三点中 (1) 生成路径与 (3) 指纹已处理；(2) 目标措辞需用户 `/goal-tweak`——建议改为「NBA 校准以官方 50 场 9/11 绿为最终记录（红项 3PA、AST%），四批预注册留出 9/8/8/8（红项为 3PA、AST% 及带边 pace 102.1–103.0 / s500 FTR 0.309），均为已接受项（HANDOFF §22.5/§22.6），不再要求闭合」。
- **最终指纹（内容制，2026-11-30）**：相对 `e7aeb50` 的工作树 diff（排除本文件与 `target/`）sha256 前缀 `361167a9d0f89cbf`（覆盖全部已跟踪与新增文件，共 ，个文件；提交后以 `git diff e7aeb50 <终提交> -- . ':!docs/BASELINE_HANDOFF.md' | sha256sum` 复核；配置 sha256 前缀 `default_v1.toml` `82fe9b766d25986e`（冻结）、`boston_five_out.toml` `75bb39ead9dacde9`、`mile_high_hub.toml` `cef05736747b4cc1`、`nba.toml` `aa212f4045601b7b`（与 R7 相同）；`offense.rs` 中 A/B 实验遗留的 `HOOPS_NO_OFFBALL_TAKE` 环境守卫已删除（环境变量从未设置，删除后官方 50 场与 FINAL4 逐位相同）。

### 23. 两项长期红的机制分解与无球静止贴防（2026-12）

- **诊断（`hoops-audit/src/shot_mix.rs`，校准报告新增 `realism.shot_mix`）**：只用公开帧和事件给每次出手打标——出手区域、出手与接球瞬间的最近防守人距离和动作、传球类型、接球后运球拍数、回合阶段，以及更严助攻窗口下的假想助攻率。不参与判定。官方 50 场（seed 42，exp 11）修正前读数：三分 **42.1%**、篮下 52.1%；三分出手 1.26 分/次、两分 0.96 分/次（NBA 两者接近相等）；**81.8% 的三分在接球时最近防守人已 ≥ 2 m**，61% 到出手仍 ≥ 2 m，`[≥3 m 接球][≥3 m 出手]` 一格占全部三分的 21%；出手时防守人仍在 Closeout 的三分命中 48.8%，Contest 到位 38%；各阶段一致（≤6 s 79.5%、6–14 s 81.4%、>14 s 84.5%），不是回防问题。
- **助攻窗口不是杠杆（不改）**：助攻按传球后时间 `[0–8, 9–15, 16–25] = [1449, 1533, 2]`，按运球拍数 `[0, 1–4, 5–8] = [1200, 701, 1083]`；运球 ≤3 拍会把助攻率打到 43%，远低于 60–66% 目标带。各区域助攻率（篮下 68%、底角 77%、弧顶 80%）不高于 NBA，助攻率高的原因是出手结构偏向接投三分与长传上篮（`lob` 944 次助攻），而非归因过宽。
- **机制**：`compute_help_triangle` 的静止项是常数 `a0 = 0.20`，射手质量只乘在协防项上，无突破时精英射手与弱射手的 λ 只差 0.02，无球防守人常驻 1.7 m 开外；突破时 λ 升到 0.4–0.5。**修改**：整个 λ 乘同一条威胁曲线，静止项以 `T_3PT_REFERENCE = 0.75` 归一化（`t=0.9` 射手静止时紧约 13%，`t=0.45` 放约 26%）；M2 三时刻单调断言不变，数值更新见 ARCHITECTURE §6.3；新增 `tactics::help_triangle_tests`。
- **行为影响（必须记录）**：官方 50 场新读数 `avg_tpa_share 0.4374`（**首次落在 [0.36, 0.44] 内**，但贴近上限，属 50 场噪声范围）、`ast_pct 0.7468`（仍红，−0.6 pp）、`efg 0.5523`、`ppg 113.0`、`pace 99.26`、`fta/fga 0.2873`、`orb 0.2639`、`tov 0.1252`、`pf 18.64`；篮下 54.8%、长两分 38.7%、三分 41.7%，三分出手 3757（原 3921）。Native/WASM 整场一致，全 workspace 通过。助攻率需要的是无助攻得分（单打、补篮、快攻）的结构性回升，不属于本节。
- **新发现的既有缺口（未处理）**：20 场（seed 42–61）全场**抢断仅 0.20 次/场**（修正前后相同），封盖 1.5–1.65 次/场；`tov_rate` 在带内是因为其他失误补足。`real_game_cards_reconcile_with_the_event_log_and_visibility_filters_sides` 的 `steals > 0` 前置此前靠轨迹侥幸成立，改为与事件日志对账并只要求其他类别非空。
- **夹具修正**：`self_coach_sidecar::…records_its_decision` 的决策拍上界 `< ticks` 改为 `< frames`（末帧拍号等于 `ticks`，最后一步的决策仍在记录内）。
