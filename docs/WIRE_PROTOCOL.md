# 冻结线协议、WASM ABI 与归档格式规范

> 本文档整理当前仓库中**已冻结实现**的二进制线协议、WASM FFI 接口、帧/事件记录与文件容器规范。任何字段变更都必须遵守向前/向后兼容规则并同步更新黄金向量。

---

## 1. 版本号与基础编码约定

- 字节序：所有多字节整数与定长结构统一采用 **Little-Endian**（通过 [`CanonicalLeBytes`](../crates/hoops-spec/src/canonical_le_bytes.rs) 编解码）。
- 非有限浮点防御：`round_away_from_zero` 遇到 `NaN` / `Inf` 返回 `DecodeError::NonFiniteValue`。
- 核心领域常量（定义于 [`tunables.rs`](../crates/hoops-spec/src/tunables.rs) 与 [`enums.rs`](../crates/hoops-spec/src/enums.rs)，规范编解码位于 [`wire_schema_v1/tunables.rs`](../crates/hoops-spec/src/wire_schema_v1/tunables.rs) 与 [`wire_schema_v1/enums.rs`](../crates/hoops-spec/src/wire_schema_v1/enums.rs)）：
-   - `WIRE_V2 = 2`：当前初始化规格为 [`MatchInitSpecV2`](../crates/hoops-spec/src/config_ir.rs)（编码位于 [`wire_schema_v1/config_ir.rs`](../crates/hoops-spec/src/wire_schema_v1/config_ir.rs)），`read_canonical_le_compat` / `decode_compat` 先预读前导 `VersionedEnvelopeHeader` 或首 2 字节 `u16` 版本号再显式分派 `1`（历史 `MatchInitSpecV1` 升级）与 `2`（`MatchInitSpecV2`），不做推测性试探回退解码。
  - 可选投篮动力学配置：`<config_dir>/shot_kinematics.json` 可注入 `ShotKinematicsConfigV1`；合法配置编码为紧接 PGB2/DEF2 等既有 Spec V2 扩展之后的 `SKC1` 尾缀（4 字节标签 + `u16` 版本 + 7 个按声明顺序写入的 LE `f64`，共 62 字节）。配置缺失时不写尾缀，既有 `ConfigHashes` 不变；V2 解码的残片、非法值、未知版本和未知尾缀均拒绝。该配置为实验性内核输入，不属于 `EngineTunables` 或六槽配置哈希。
  - **V3+ 显式版本信封约定**：[`wire_schema_v1/mod.rs`](../crates/hoops-core/src/wire_schema_v1/mod.rs) 定义 6 字节定长头 `VersionedEnvelopeHeader`（`ENVELOPE_HEADER_BYTES = 6`：`magic: [u8; 4]` + `version: u16` 小端），预留 `MAGIC_CHECKPOINT_V3 = b"HCP3"` 与 `MAGIC_SPEC_V3 = b"MSP3"` 供未来 V3+ 检查点与规格载荷显式路由；当前 V1/V2 兼容解码器识别到 V3 信封魔数时直接返回 `DecodeError::UnsupportedVersion`。
  - `EngineTunables`：`FIELD_COUNT = 117`，`SCALAR_COUNT = 173`。
  - `RuleCode::COUNT = 38`
  - `CommandRejectReason::COUNT = 28`
  - `CommandAbortReason::COUNT = 11`

---

## 2. WASM FFI 接口（`wasm_abi.rs`）

源文件：[`crates/hoops-core/src/wasm_abi.rs`](../crates/hoops-core/src/wasm_abi.rs)

- `WASM_ABI_VERSION: u32 = 1`
- 错误返回 sentinel：
  - `WASM_ERR_BUFFER_TOO_SMALL = 0xFFFF_FFFE`
  - `WASM_ERR_INVALID_HANDLE_OR_CODEC = 0xFFFF_FFFF`
- 导出函数列表（共 **14** 个 `extern "C" fn`）：
  1. `hoops_wasm_abi_version() -> u32`
  2. `hoops_wasm_alloc(size: u32) -> *mut u8`
  3. `hoops_wasm_dealloc(ptr: *mut u8, size: u32)`
  4. `hoops_engine_from_manifest(ptr, len) -> u32`
  5. `hoops_engine_destroy(handle: u32)`
  6. `hoops_engine_enqueue_command(...) -> u32`
  7. `hoops_engine_replay_anchored_command(...) -> u32`
  8. `hoops_engine_step(handle: u32) -> u32`
  9. `hoops_engine_last_public_frame_ptr(...) -> *const u8`
  10. `hoops_engine_last_debug_frame_ptr(...) -> *const u8`
  11. `hoops_engine_last_events_ptr(handle: u32, out_len: *mut u32) -> *const u8`
  12. `hoops_engine_active_window_ptr(...) -> *const u8`
  13. `hoops_engine_last_hashes_ptr(handle: u32) -> *const u8`（96 字节：`state_hash[32] | event_hash[32] | rolling_hash[32]`）
  14. `hoops_engine_capture_checkpoint_ptr(...) -> *const u8`

> `WasmSimSink` 独立于 `GameState` 之外，保证输出缓冲不会污染确定性状态哈希链。

---

## 3. 定长二进制帧、遥测与己方 Sidecar

源文件：[`crates/hoops-core/src/wire_schema_v1/frames.rs`](../crates/hoops-core/src/wire_schema_v1/frames.rs)、[`sidecar.rs`](../crates/hoops-core/src/wire_schema_v1/sidecar.rs)、领域定义 [`events.rs`](../crates/hoops-core/src/events.rs) / [`intent_state.rs`](../crates/hoops-core/src/intent_state.rs)

| 结构名称 | 固定字节数 | 用途与关键字段说明 |
| --- | --- | --- |
| `PublicFrameV1` | **124 B** (`PUBLIC_FRAME_BYTES`) | 10 Hz 公开帧：`tick(u32)`、`quarter(u8)`、`game_clock_ds(u16)`、`shot_clock_ds(u16)`、`game_phase(u8)`、`possession_side(u8)`、`score_home/away(u16)`、球位置/状态/持球槽/标志位 + `10 x PlayerFrameSlotV1`（每槽 `10 B`，空槽首字节 `0xFF` 后接 9 个零字节；`visible_action` 有效范围 `0..=19`） |
| `DebugOverlayFrameV1` | **118 B** (`DEBUG_FRAME_BYTES`) | 调试叠加帧：含 `10 x PlayerDebugSlotV1`（目标坐标 cm、`defender_slot`、`burst_energy`、`cum_stamina`、`rhythm_quant`、`epv_centi`、`debug_flags & 0x7F`）等 |
| `ChallengeWindowSnapshotV1` | **32 B** (`CHALLENGE_SNAPSHOT_BYTES`) | 复核/挑战窗口快照：`ruling_id(u64)`、`whistle_tick`/`window_open_tick`/`window_epoch`/`request_seq`、`initial_rule_code(u16)`、状态/窗口类型/资格掩码/授权方（尾部 `2 B` 零填充） |
| `ShotTelemetryPublic` | **20 B** (`SHOT_TELEMETRY_BYTES`) | 投篮时间线：`release_tick`、`release_game_clock_ds`、`whistle_game_clock_ds`、`whistle_tick`、`flight_resolved_tick`、`basket_scored_tick` |
| `FootworkTelemetryPublic` | **16 B** (`FOOTWORK_TELEMETRY_BYTES`) | 脚步与违例依据：`dribble_status`、`pivot_foot`、`steps_since_gather`、`footwork_flags & 0x3F`、`pivot_x/y_mm`、`gather_game_clock_ds`、`closely_guarded_timer_ds`、`gather_tick` |
| `SelfCoachFrameSidecar` | **45 B** (`SELF_COACH_SIDECAR_BYTES`) | 己方教练私有帧侧栏（按单方订阅隔离下发）：`tick(u32)`、`side(u8)`、`handler_slot(i8)`、`decision_action(u8)`、`handler_epv_centi(i16)`、Top-2 传球候选（槽位+价值+拦截千分比）、`matchups[5]`、`screen_ready_ticks`、`switch_iso_ticks_left`、`observed_coverage`、`play_phase_idx`、`possession_id(u32)`、`decision_tick(u32)`、`reserved[9]` |

`handler_slot` 为己方队内槽（`0–4`，`-1` 无活球持球人）；`pass1_slot`、`pass2_slot` 为全场槽（主队 `0–4`、客队 `5–9`，`0xFF` 无候选）。决策和候选只对当前连续控球球员有效，失效置 `decision_action=0xFF` 并清理决策载荷。客户端通过同拍公开帧和连续控球记录验证旧候选的归属，无法验证时不展示；`reserved` 全零。

### 权威比赛投影

**现状**：`PublicFrameV1.possession_side` 来自引擎既有球权侧字段，不是待发球资格；定长公开帧没有独立的节次攻向字段与终结形态字段。事件中先拨到球不是取控，零秒不是终局。旧档只用其确实携带的权威锚和事件，缺失时不猜。

**演进目标**：按权威已提交事实分别公开发球资格、活球控制、攻向、终局结果与投篮终结类型，保持冻结 `WIRE_V2` 布局、WASM ABI 与 `SelfCoachFrameSidecar.reserved` 兼容；必要扩展用显式版本化公开投影或旁路承载，不从私有 Sidecar 取公开事实。展示约束见 [VIEWER.md](VIEWER.md#权威比赛状态的展示边界)，演进规划见 [BASKETBALL_REALISM_PLAN.md](BASKETBALL_REALISM_PLAN.md)。

---

## 4. 事件记录负荷（`GameRecordEventPayload`）

`JumpBallTapped.tip_winner_side` 只标记率先拨到球的一方，不代表该队已控球。跳球后的球队控制以 `PossessionEstablished(trigger_kind=0)` 为准，双方可能不同；拨球期间公开帧保持球权未知。帧与事件字节布局不变。

领域定义：[`crates/hoops-core/src/events.rs`](../crates/hoops-core/src/events.rs)，字节编码：[`crates/hoops-core/src/wire_schema_v1/events.rs`](../crates/hoops-core/src/wire_schema_v1/events.rs)（共 **28** 种负荷：`0x01..=0x1C`）

| 代码 | 载荷大小 | 变体名称 | 核心内容 |
| --- | --- | --- | --- |
| `0x01` | 6 B | `PeriodStarted` | `quarter`, `start_mode`, `inbounding_side`, `inbound_spot`, `arrow_side` |
| `0x02` | 4 B | `JumpBallTapped` | `tip_winner_side`, `tapper_roster_idx`, `ball_tapped` |
| `0x03` | 10 B | `PossessionEstablished` | `possession_id`, `side`, `handler_roster_idx`, `trigger_kind`, `new_shot_clock_ds` |
| `0x04` | 6 B | `PassReleased` | `passer_roster_idx`, `target_roster_idx`, `pass_kind`, `is_extra_pass`, `flight_ticks` |
| `0x05` | 4 B | `PassCompleted` | `passer_roster_idx`, `catcher_roster_idx`, `bobbled_recovered` |
| `0x06` | 4 B | `PassIntercepted` | `passer_roster_idx`, `stealer_roster_idx`, `is_deflection_loose` |
| `0x07` | 16 B | `ShotReleased` | `shot_id`, `shooter_roster_idx`, `shot_value`, `release_zone`, `defender_slot`, `nearest_def_dist_mm`, `c_geom_centi`, `release_x/y_mm` |
| `0x08` | 36 B | `ShotResolved` | `shot_id`, `points_awarded`, `outcome_class`, `rim_touched`, `backboard_contact`, `is_blocked`, `blocker`, `is_goaltend`, `assist`, `foul_on_shot`, `ShotTelemetryPublic(20 B)` |
| `0x09` | 12 B | `FreeThrowResolved` | `ft_seq_id`, `shooter`, `made`, `shot_number`, `total_shots`, `is_technical_or_flagrant`, `post_ft_outcome_tag`, `ft_flags` |
| `0x0A` | 8 B | `ReboundSecured` | `rebounder`, `rebound_team`, `is_offensive`, `is_deadball_team_reb`, `scramble_origin`, `new_shot_clock_ds` |
| `0x0B` | 6 B | `TurnoverCommitted` | `offender`, `team_side`, `turnover_rule_code`, `stealer`, `is_live_steal` |
| `0x0C` | 20 B | `ViolationTriggered` | `offender`, `team_side`, `rule_code`, `FootworkTelemetryPublic(16 B)` |
| `0x0D` | 12 B | `RefereeInitialCall` | `ruling_id`, `offending_side`, `offender`, `initial_rule_code` |
| `0x0E` | 24 B | `ChallengeWindowOpenedRecord` | `ruling_id`, `whistle_tick`, `window_open_tick`, `window_epoch`, `initial_rule_code`, `eligible_sides_mask`, `window_kind_tag` |
| `0x0F` | 24 B | `CoachChallengeRequested` | `ruling_id`, `target_tag`, `requester`, `request_seq`, `target_event_seq` |
| `0x10` | 16 B | `CoachChallengePendingGrant` | `ruling_id`, `requester`, `request_seq` |
| `0x11` | 16 B | `CoachChallengeWithdrawn` | `ruling_id`, `requester`, `request_seq` |
| `0x12` | 20 B | `CoachChallengeReviewed` | `ruling_id`, `requester`, `review_origin`, `overturned`, `reason_code`, `timeout_charged_side`, `final_rule_code`, `adjusted_game_clock_ds`, `new_shot_clock_ds` |
| `0x13` | 20 B | `RulingFinalized` | `ruling_id`, `final_rule_code`, `offending_side`, `offender`, `points_delta_signed`, `ft_shots_enqueued`, `resulting_possession_side`, `foul_out_or_ejected_flag`, `restored_game_clock_ds`, `new_shot_clock_ds` |
| `0x14` | 12 B | `UnchallengeableChallengeChargedTimeout` | `ruling_id`, `requester`, `timeout_charged`, `remaining_timeouts`, `remaining_challenges` |
| `0x15` | 4 B | `TimeoutGranted` | `reason_tag`, `charged_side`, `home_to_rem`, `away_to_rem` |
| `0x16` | 8 B | `SubstitutionApplied` | `team_side`, `out_roster_idx`, `in_roster_idx`, `sub_priority_tier`, `out_player_cum_court_time_ds` |
| `0x17` | 4 B | `DeadTime` | `duration_ds`, `reason_tag` |
| `0x18` | 12 B | `AnchoredCommandAbortedRecord` | `ingress_seq`, `side`, `abort_reason_code`, `cmd_tag` |
| `0x19` | 24 B | `ScoringEventAmended` | `original_shot_event_seq`, `shooter`, `assist`, `amend_kind`, `old/new_points`, `pts/fga/fgm/tpa/tpm/ast/blk` 增量与 `blocker` |
| `0x1A` | 132 B | `GameEnded` | `score_home/away_official`, `on_court_score_home/away`, `winner_side`, `end_reason`, `final_quarter`, `FinalCourtTimeDs` |
| `0x1B` | 16 B | `FoulAssessedRecord` | `ruling_id`, `rule_code`, `offending_side`, `offender`, `foul_category`, `counts_team_foul`, `resulting_personal_fouls`, `ejected_or_fouled_out_flags` |
| `0x1C` | 20 B | `ClockAdjusted` | `adjust_reason`, `delta_game_clock_ds_signed`, `new_game_clock_ds`, `new_shot_clock_ds`, `affected_slot_mask`, `affected_roster_indices[10]` |

现行 `PassReleased.pass_kind` 单字节编码：`0` 胸前直传、`1` 击地、`2` 高吊、`3` 长传快下、`4` 历史可读保留值、`5` 手递手。引擎不产生 `4`，战报只显示通用「传球」，不推断界外发球；读取历史归档时保留原码。新生成事件的 `5` 表示引擎选择了递手类型，不单独证明真实手部接触。

---

## 5. 归档文件容器与增量流格式

源文件：[`crates/hoops-output/src/`](../crates/hoops-output/src/)

| 格式 | Magic / Version | 内容结构 | 源文件 |
| --- | --- | --- | --- |
| **流头文件** | `HPS1` (`v1`) | `StreamVisibility`（`PublicOnly = 0` / `AuthoritativeFull = 1`）、`roster_count`、`frame_size_bytes`、`debug_frame_size_bytes`、场地尺寸、`home/away_team_id`、`roster`（0..15 主队 / 15..30 客队）及可选战术/防守字典 | [`header.rs`](../crates/hoops-output/src/header.rs) |
| **SoA 压缩归档** | `HSAD` + 分块 `HCK1` (`v2`, 兼容 `v1`) + 索引 `SKX1` + 尾标 `END1` | 每块最多 `600` 拍（解压上限 `16 MiB`），Zstd 压缩 SoA 列式帧+事件；`v2` 块附加己方 `SelfCoachFrameSidecar` 区块（`PublicOnly` 与历史归档保持 `LEGACY_CHUNK_VERSION = 1`） | [`archive.rs`](../crates/hoops-output/src/archive.rs) |
| **原始非压缩流** | `HRW1` | `16 B` 头部（magic + `frame_count` + `has_debug` + 3B pad + `event_count`），顺序写入 `PublicFrameV1`（+ 可选 `DebugOverlayFrameV1`）后接 `GameRecordEventV1` 序列 | [`raw_stream.rs`](../crates/hoops-output/src/raw_stream.rs) |
| **独立确定性回放** | `HRPL` (`v1`, zstd=1) | `16 B` 头部（magic + version + comp + `reserved=0` + uncompressed len）+ Zstd 压缩 `ReplayManifest`（`init_spec` 兼容 V1/V2 + `applied_commands` + 可选 `ReplayVerificationV1`；上限 `2,097,152 B`） | [`hreplay.rs`](../crates/hoops-output/src/hreplay.rs) |
| **哈希轨迹文件** | `HTR1` (`v1`) | 存储 `final_rolling_hash`、`tick_step` 与逐拍哈希采样，供 `hoops-cli bisect` 对齐定位分歧拍 | [`htr.rs`](../crates/hoops-core/src/wire_schema_v1/htr.rs) |

原生构建的 `sha2` 可用运行时检测的硬件后端（`cfg(not(target_arch = "wasm32"))`），只改变哈希耗时，不改变摘要；`wasm32` 始终用软件实现，Native↔WASM 的 `HTR1` 逐拍对齐由 `check.sh wasm` 验证。 |
| **整场切片索引 / 独立切片** | `HPSX` / `HSLC` (`v1`, zstd=1) | 规范赛前规格、共享拍间边界、接受输入、输出摘要和旁路统计日志；`.hpsx` 从开场到终止锚，`.hslice` 包含一段及其两个锚 | [`slice_archive.rs`](../crates/hoops-output/src/slice_archive.rs) |

同一 `HSAD` 可以混用 `HCK1` v1/v2。完整下载在分权投影前校验所有块及 `SKX1`/`END1`；观众版移除所有侧车，教练版仅保留己方侧车。两者复用原块的公开帧与事件压缩载荷，重建索引的偏移、块长度与尾标，不改变容器版本。调试、原始帧和范围请求不使用完整下载的缓存。

`HPSX` / `HSLC` 的 52 B 头包含 `magic[4]`、`version:u16`、`compression:u8`、`reserved=0:u8`、`raw_len:u64`、`compressed_len:u32` 和未压缩载荷的 `sha256[32]`。载荷为单个 zstd 帧；压缩与解压上限分别为 128 MiB、256 MiB。

- 解压后依次为长度前缀的规范赛前规格、`slice_count:u32`、`slice_count + 1` 个边界，以及 `slice_count` 个段。边界为两个 `u32` 长度前缀块：`HSC3` 检查点与 UTF-8 JSON 统计日志续跑状态。段 `i` 共用边界 `i` 和 `i+1`，不重建后继入口。
- 每段依次保存长度前缀的 JSON 二元组 `[stop_reason, journal_entries]`、输出摘要 `sha256[32]`、`input_count:u32` 以及按实际接受顺序编码的输入。每个输入以 `accepted_at_tick:u32`、`accepted_phase:u8`、标签 `u8` 开头。标签 0 接规范 `AnchoredCommand`；标签 1 接 `sequence:u64`、队伍 `u8`、两个规范字符串（决策点名称和策略 ID）、`not_before_tick:u32`、参数摘要 `[u8;32]`。
- 输出摘要域为 `HOOPS_SLICE_OUTPUT_V1` 加 NUL，接公开帧、调试帧、己方侧车、事件和逐拍三哈希的五个 `u64` 数量及相应记录。读取校验配置摘要、边界相邻性和双序列水位；输出摘要须实际重演才可验证。非内置策略仍需同一注册实现及参数。文件包含私有策略/比赛状态，不是公开回放，也不更改现有 ABI、帧和事件。

- `HSC3` 容器当前写入版本为 **V5**（[`SliceCheckpointV3`](../crates/hoops-core/src/engine/checkpoint.rs) 为保留的 Rust API 类型名）。V5 在主体中通过统一的 [`wire_schema_v1::intent_state`](../crates/hoops-core/src/wire_schema_v1/intent_state.rs) codec 携带完整意图状态 [`EngineIntentState`](../crates/hoops-core/src/intent_state.rs)（涵盖 `switch_iso`、`loose_pass_target`、`self_coach`、`decision_owner`、`hold_commitments`、`follow_play_carry`、`observed_coverage`、`inbound_roles` 与可选严格状态）；V3/V4 历史载荷仍按原布局解码并归一化为 `EngineIntentState`，不改变冻结 V1/V2/WASM 布局或既有逐拍哈希。

`HPS1` 保留配置中的原始球员名称、标识和球衣号码。球场、中文战报与叙述在展示层去掉内置原型阵容的 `Arch` 标记，不改头文件、比赛事件或录像字节。赛后分析的公开帧时间窗与补篮事件索引仅用于读取时投影，保留同拍记录顺序，不改变归档或响应字段。

---

## 6. 引擎检查点与服务端传输（WS / WAL）

- **赛前规格 `SKC1` 可选扩展**（[`wire_schema_v1/config_ir.rs`](../crates/hoops-spec/src/wire_schema_v1/config_ir.rs)）：`MatchInitSpecV2` 在可选 `PGB2`、`DEF2` 尾缀之后支持可选 `SKC1`（`version = 1`，9 个规范 `f64` 投篮动力学参数）尾缀；缺省 `shot_kinematics == None` 时零字节写出、`ConfigHashes` 与既有 V2 字节流零漂移；嵌于 `ReplayManifest` 时按非 `SKC1` 回退游标，交由外层 `ensure_eof()` 拒绝独立流尾随垃圾。
- **引擎检查点兼容**（[`wire_schema_v1/state.rs`](../crates/hoops-core/src/wire_schema_v1/state.rs)）：写入一律使用 `EngineCheckpointSnapshotV2`，通过 `EngineCheckpointSnapshotV2::decode_compat` 先尝试 `V2`、失败回退读取 `EngineCheckpointSnapshotV1`。正在快攻且已锁定跑道时，V2 在事件数组后携带 `TRL1` 扩展（`u32` 回合 ID、`u8` 球队侧、5 个阵容位置、5 个跑道编号、`bool` 篮下通道侧；共 20 B 含 tag）并计入状态哈希；同时支持附加可选 `INT1` 尾部携带 `EngineIntentState`，使 WAL/What-If 恢复保留全部决策与执行承诺（缺尾的历史快照恢复为 `EngineIntentState::initial()`）。意图状态暂不进入逐拍 `StateHash`。
- **WebSocket 二进制帧标签**（[`crates/hoops-server/src/ws.rs`](../crates/hoops-server/src/ws.rs)）：
  - `0x01`（`WS_TAG_HPS1`）：`Hps1Header` 流头包。
  - `0x02`（`WS_TAG_PUBLIC_FRAME`）：`PublicFrameV1`（124 B）公开帧。
  - `0x03`（`WS_TAG_SELF_COACH`）：己方教练合成帧（`170 B`：`0x03 || SelfCoachFrameSidecar (45 B) || PublicFrameV1 (124 B)`，仅向认证己方教练下发）。
  - `0x04`（`WS_TAG_GAME_EVENT`）：`GameRecordEventV1` 公开事件包。
- **已发布回放的检查点索引 `HCKP`（服务端内部派生文件，不是对外线格式）**（[`crates/hoops-output/src/checkpoint_index.rs`](../crates/hoops-output/src/checkpoint_index.rs)）：与 `.hreplay` 同目录的 `{sim_id}/epoch_<E>.<manifest-sha256-hex>.hckp`，仅用于让 `POST /whatif` 从最近的锚点恢复而不是从第 0 拍重放。规范小端布局：魔数 `HCKP`、`u16` 版本（2）、`u8` flags（0）、1 字节保留（0）、`[u8; 32]` 所描述 `ReplayManifest` 规范字节的 SHA-256、`[u8; 32]` 原始 HRW1 帧/调试/事件流的 SHA-256、`u32 frame_count`、`u32 final_tick`、三个 `u32` 计数；随后是哈希记录（`tick % 100 == 0` 的 `(u32, [u8;32] × 3)`，与回放校验的 `state_hash_checkpoints` 同一步长）、场地比分变化点 `(after_tick u32, home u16, away u16)`（仅记录变化处，取 `score_on_court`，与 WhatIf 基线口径一致，不应用官方覆盖比分）、Zstd 压缩的 `EngineCheckpointSnapshotV2` 锚点 `(anchor u32, raw_len u32, zstd_len u32, bytes)`——锚点是**该拍开始前**的状态（恢复后 `sim_tick == anchor`），首个锚点为构造完成后的第 1 拍，之后每 600 拍一个；末尾为前文全部字节的 SHA-256。读取时校验总长 ≤ 64 MiB、各计数不超过剩余字节、快照原始长度在 `1..=4 MiB`、Zstd 解压长度精确、无尾随字节、记录步长/单调性，且 `replay_digest` 必须等于旁边 `.hreplay` 的摘要，`raw_stream_sha256` 必须等于该版本 HDBG bundle 解码、重新编码后的规范 HRW1 摘要；`.hckp` 文件名包含完整 `replay_digest`，同一 epoch 的 manifest 更新自然指向另一个 sidecar。无对应 `.hreplay` 索引身份时不写派生索引。已读索引与当前 raw bundle 摘要不符则 fail-closed 并回退旧路径，不在另一 manifest 已引用的身份上静默重建；仅当索引本身结构损坏/缺失且重放当前 manifest 得到的 raw digest 与可信 bundle 相等，才原子重建该 identity sidecar。索引是派生数据：FullTrace 批量对局在引擎运行时顺带捕获；其它归档（含 Live 终场与历史归档）在第一次 What-If 时按 `.hreplay` 重建并原子写入；删除该文件或设置 `HOOPS_WHATIF_NO_INDEX=1`（或运行时 `whatif::set_whatif_index_disabled(true)`）即回到整场重放的旧路径，二者响应与保存产物逐字节相同。
- **服务端单机 WAL 与检查点**（[`crates/hoops-server/src/wal.rs`](../crates/hoops-server/src/wal.rs)）：
  - 根目录下持久化 `wal_log.bin`、`manifest_a.bin` / `manifest_b.bin`（JSON 清单双份轮换），按场次目录 `sims/<sim_id>/` 保存 `init_spec_v2.bin`、`live_session_config_v1.json` 及 `epoch_<E>_checkpoint_gen_<G>.bin`。
  - WAL 帧或清单持久化发生 IO 错误后，当前 store 拒绝后续写入、检查点注册和压实；必须修复存储问题并重新打开 store。启动时流式校验已提交帧与 active slot 的检查点后连续序列，只截去可判定为未提交的尾部；清单不可用、已提交数据损坏或尾部归属不明时拒绝启动并保留文件。调用方收到 IO 错误的批次，其重启后是否已提交取决于最终落盘的清单，不得假定已执行或未执行。

### `SHL2` Shot Lifecycle V2 Extension (Phase A2)

- Optional tail extension on `GameState` and `EngineCheckpointSnapshotV2`, mutually exclusive with `SHL1`.
- Emitted only when `ShotLifecycleState.takeoff_snapshot.is_some()` (otherwise `SHL1` is emitted for zero drift).
- Payload: `phase: u8`, `takeoff_at_tick: Option<u32>`, `release_at_tick: Option<u32>`, `takeoff_snapshot: Option<TakeoffKinematicsSnapshot { horiz_speed_m_s: f64, facing_err_rad: f64, takeoff_tick: u32 }>`.
- Enforced by `validate_shot_lifecycle_invariants` at both `try_to_canonical_le_bytes()` and decode boundaries.

### `OSH1` Off-Ball Spacing Hysteresis Extension (Phase F)

- Optional tail extension on `GameState` and `EngineCheckpointSnapshotV2` (after `SHL1`/`SHL2`, before `SRP1`/`INT1`), emitted only when `offball_spacing_hysteresis.is_some()` (zero drift when `shot_kinematics == None`).
- Payload: `possession_id: u32`, `active_mask: u8` (non-zero 5-bit mask `0x01..=0x1F`), `target_xy_m: [[f64; 2]; 5]` (zeroed for inactive bits), `hold_ticks: [u8; 5]` (zeroed for inactive bits).
- Enforced by `validate_osh1_invariants`: valid only during `GamePhase::LiveBall` with matching `possession_id`, finite in-bounds targets for active bits, and zeroed inactive slots.

### `SRP1` Screen-Read Persistence Extension (Phase G)

- Optional tail extension on `GameState` and `EngineCheckpointSnapshotV2` (after `OSH1`, before `INT1`), emitted only when `screen_read_persistence.is_some()` (zero drift when `shot_kinematics == None`).
- Payload: `side: CommandSide`, `hold_ticks: u8` (`1..=20`).
- Enforced by `validate_srp1_side_canonical`: valid only during `GamePhase::LiveBall` when `possession_side == Some(side)`; rejects `possession_side == None` (`"srp1.possession_none"`), non-`LiveBall` (`"srp1.game_phase"`), side mismatch (`"srp1.side_mismatch"`), and invalid `hold_ticks` (`"srp1.hold_ticks"`).
