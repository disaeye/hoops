# Hoops 系统架构与业务模型规范（OMG MDA 分层）

> 本文档是 Hoops 项目的架构总纲，按 **OMG MDA（CIM 业务模型 → PIM 逻辑系统架构 → PSM 工程落地）** 组织。冻结二进制线协议、WASM ABI 与容器格式见 [WIRE_PROTOCOL.md](WIRE_PROTOCOL.md)；真实篮球能力缺口与 M1–M4 演进路线见 [BASKETBALL_REALISM_PLAN.md](BASKETBALL_REALISM_PLAN.md)；决策涌现的实现边界、代码依据、审计和阶段门禁见 [BASKETBALL_DECISION_EMERGENCE.md](BASKETBALL_DECISION_EMERGENCE.md)；未解决缺陷与延期项见 [CODE_ISSUES.md](CODE_ISSUES.md#比赛链索引)。

---

## 1. CIM · 业务场景与篮球领域模型

**Hoops 是一个支持真人临场执教与策略实验的确定性篮球比赛模拟器**：以 `10 Hz`（`0.1 s/tick`）推演 NBA 2023–24 与 FIBA 2024 双规则集 5v5 比赛，既支持用户在浏览器观看 2D 直播并临场执教，也支持将比赛按单回合切片离线重演与对比 AI 策略。

### 1.1 三类用户与业务闭环

| 用户角色 | 核心诉求 | 业务闭环 |
| --- | --- | --- |
| **教练 / 玩家** | 在网页开局并临场指挥 | 选赛制与球队创建对局 → 实时收看公开球场与己方战术侧栏 → 下达指令（暂停 / 换人 / 换战术 / 改防阵 / 发起或撤回挑战）→ 赛后复盘战报与统计 |
| **观赛者** | 观看直播或赛后录像 | 消费公开球场帧、比分、中文文字战报与 Box Score，**严禁获取双方教练的私有策略或隐藏意图** |
| **策略 / 引擎开发者** | 验证规则与实验 AI 策略 | 运行单回合因果切片（What-If 策略覆写对比）、哈希二分定位与 50 场跨种子真实性校准 |

### 1.2 比赛生命周期（11 个 `GamePhase`）

```text
开场跳球 (JumpBall)
    │ 某队实际建立活球控制
    ▼
┌──────────────────────────────────────────────────────────┐
│                     活球攻防 (LiveBall)                   │
│  进攻：战术推进 / 掩护 / 突破 / 传导   防守：盯人 / 换防 / 协防  │
└───────┬──────────────────────────┬───────────────────────┘
        │ 投篮离手                  │ 犯规 / 违例 / 出界 / 暂停 / 哨响
        ▼                          ▼
  投篮飞行 (ShotInFlight)     待决哨响 (WhistlePendingCommit)
   ├─ 命中 ──► 对手发球             │ 若触发可挑战判罚且教练申请
   └─ 未中 ──► 篮板争抢             ▼
         (ReboundScramble)    裁判复核/挑战 (CoachChallengeReview)
           ├─ 攻板 ─► 回活球        │ 裁决提交（RulingFinalized）
           └─ 防板 ─► 换边活球      ├─ 有罚球 ─► 罚球阶段 (FreeThrows)
                                   ├─ 叫暂停 ─► 暂停阶段 (Timeout)
                                   └─ 死球重启 ─► 发球准备 (InboundSetup) ──► 回活球

  （单节走完且在途投篮已结算）──► 节间休息 (PeriodBreak) ──► 下一节 / 加时 ──► 终场 (GameOver)
```

### 1.3 四条业务红线与比赛逻辑合同

### 比赛逻辑合同

所有引擎推进与策略扩展遵守以下四项契约（现状偏离项追踪于 [CODE_ISSUES.md](CODE_ISSUES.md#比赛链索引)，能力演进见 [BASKETBALL_REALISM_PLAN.md](BASKETBALL_REALISM_PLAN.md)，决策逻辑必须进一步遵守 [BASKETBALL_DECISION_EMERGENCE.md](BASKETBALL_DECISION_EMERGENCE.md) 的候选资格/可行性/偏好分离与无剧情硬编码合同）：

1. **先提交事实，再征询决策**：各控制交接与重启入口先按联赛规则落定新控制方、比赛表/进攻表、前后场区与攻向等事实，再询问策略。发球资格、拨球、进攻篮板与同队续发不等同易手；策略切换在安全 `PreTick` 生效，`ReplayBoundary` 在整拍末观察，三者各自独立。
2. **分清资格、可行性、偏好和节拍**：联赛规则决定动作能否请求，物理/执行层检查几何、球态与时限内能否完成，可替换策略决定战术取舍，窗口节拍决定何时重评。未到窗口、无可行解或策略拒绝是三种可区分的结果。
3. **意图有生命周期**：持球承诺与无球跑位承诺须明确接受时点、持续条件、自然完成与实战打断（如夹击、出手截止、已提交停球、球权转移），切回或恢复续跑不重做已发生的选择。
4. **过程能复核与信息隔离**：每段过程均可串联「权威触发 → 当时观察 → 候选与提案 → 接受/拒绝 → 物理执行 → 裁判裁决」；只读探针不改变 RNG、轨迹或哈希；严格隔离 `PublicOnly`、`SelfCoach`、`AuthoritativeFull` 三层可见性，以及**规则控制权 / 重演切片边界 / 统计回合口径**三套概念（见 [POSSESSION_RULES_AUDIT.md](POSSESSION_RULES_AUDIT.md)）。

---

## 2. PIM · 平台无关逻辑系统架构

```text
                       ┌────────────────────────────┐
                       │  ① 资产与配置编译子系统      │
                       │ 规则 / 球队名单 / 战术图     │
                       │ 防守策略 / 五级策略绑定      │
                       └─────────────┬──────────────┘
                                     │ 编译为不可变 MatchInitSpecV2 & PolicyProfile
                                     ▼
┌────────────────────┐      ┌────────────────────────────────────┐      ┌───────────────────────┐
│ ② 可插拔决策大脑层  │ 提案  │         ③ 确定性仿真内核            │ 事实  │ ④ 投影、切片与统计层    │
│ (教练6槽 + 球员6槽) │ ───► │  · 权威领域状态 (GameState)         │ ───► │ · 公开流 / 己方侧栏 / 调试│
│ · 默认启发式 AI     │ ◄─── │  · 10 Hz 8 阶段原子步进            │      │ · ReplayBoundary 拍间切片│
│ · 严格局部感知策略  │ 观察  │  · Swept CCD 物理与投传弹道        │      │ · 旁路三口径统计账本    │
│ · 赛中/切片覆写/人工 │ +掩码 │  · 两阶段裁判 (初判→挑战窗→终判)    │      │ · 中文战报 / Box Score  │
└────────────────────┘      │  · 单一意图状态 EngineIntentState    │      └───────────┬───────────┘
                            └──────────────────┬─────────────────┘                  │
                                               │                                    ▼
                            ┌───────────────────────────────────────────────────────────────────┐
                            │                    ⑤ 应用调度、交互与三层审计层                      │
                            │  · Live 实时房间 / Batch 批量调度   · 浏览器 2D 球场与执教交互台      │
                            │  · 单回合切片重演 / What-If 对比    · L1 守恒 / L2 CRN AB / L3 50场校准 │
                            └───────────────────────────────────────────────────────────────────┘
```

### 2.1 领域模型（PIM）与协议编码（PSM）依赖倒置

`hoops-core` 将平台无关的领域实体与平台相关的线协议编解码严格分离，由 [`tests/architecture_boundaries.rs`](../crates/hoops-core/tests/architecture_boundaries.rs) 静态守卫：**测试在运行时遍历 `src/` 下全部 `.rs` 文件**（新增模块自动纳入），凡不在放行名单内的模块一律零引用 `wire_schema_v1`、零 `CanonicalLeBytes` 字节布局耦合，且领域状态不反向依赖 `crate::engine`。配置规格（`enums`/`commands`/`tunables`/`config_ir` 及其 codec）已移至 `hoops-spec`，`hoops-core` 中同名模块只做重导出，架构测试同时断言该 crate 不依赖任何 workspace crate。放行名单只有两类：`wire_schema_v1/` 目录本身与 `cfg(test)` 的 `*_probe.rs`；以及 6 个刻意坐落在 PIM → PSM 接缝上的文件（`lib.rs` 声明并重导出 PSM 模块、`canonical_le_bytes.rs` 为 codec trait 的重导出、`wasm_abi.rs` 为 ABI 入口、`model.rs` 为向后兼容重导出、`engine/frames.rs` 公开帧投影调用量化编码器、`engine/checkpoint.rs` 切片检查点调用 `wire_schema_v1::intent_state` codec）；名单条目失效时守护测试显式失败。`RngPurpose` 等领域枚举的 codec 同样只存在于 `wire_schema_v1/`（如 `rng.rs`）。`SwitchIsoState`、`HoldCommitment` 和 strict-policy 的连续状态归属 `intent_state`，既有 `engine::*` 路径通过重导出兼容；架构测试同时禁止 `intent_state` 和其 INT1 codec 反向引用 `engine`。

- **PIM 领域层（`crates/hoops-core/src/` 根模块）**：
  - [`state.rs`](../crates/hoops-core/src/state.rs)：全量权威状态 `GameState`（时钟、球权、双方控制与阵地状态、30 人场上下运行时状态、活跃判罚与挑战窗），不含任何输出缓冲或执行/线协议依赖。
  - [`config_ir.rs`](../crates/hoops-spec/src/config_ir.rs) / [`defense_plan.rs`](../crates/hoops-core/src/defense_plan.rs)：编译配置与合法性校验（`RuleSet`、`CompiledTeamSnapshot`、`MatchInitSpecV2`）以及防守计划运行态 `TeamDefensePlan`（字段私有化以隔断进攻侧跨队读取，只对外开放 `DefensePlanInspection` 与场上可观测对位）。
  - [`enums.rs`](../crates/hoops-spec/src/enums.rs) / [`events.rs`](../crates/hoops-core/src/events.rs) / [`commands.rs`](../crates/hoops-spec/src/commands.rs)：核心枚举（`GamePhase`、38 项 `RuleCode`、28 项 `CommandRejectReason`、11 项 `CommandAbortReason`）、28 种领域事件与 9 种教练命令。
  - [`tunables.rs`](../crates/hoops-spec/src/tunables.rs)：按所有权拆分的 6 组运行参数结构（`physics`、`stamina`、`resolution`、`referee`、`decision`、`coach`）。
  - [`perception.rs`](../crates/hoops-core/src/perception.rs) / [`intent.rs`](../crates/hoops-core/src/intent.rs) / [`screen_intent.rs`](../crates/hoops-core/src/screen_intent.rs) / [`intent_state.rs`](../crates/hoops-core/src/intent_state.rs)：严格局部感知投影、无球移动/掩护承诺与全引擎决策承诺唯一领域归宿 `EngineIntentState`（`switch_iso`、`loose_pass_target`、`self_coach`、`decision_owner`、`hold_commitments`、`follow_play_carry`、`observed_coverage`、`inbound_roles`、`strict_policy`），保证检查点/What-If 恢复后继续执行同一承诺（`pending_play_phase` 为拍内瞬态，步间恒空）。
- **PSM 编码层（[`wire_schema_v1/`](../crates/hoops-core/src/wire_schema_v1/)）**：反向导入领域类型并拥有全部规范小端 `CanonicalLeBytes` 编码（含 `wire_schema_v1/config_ir.rs`、`wire_schema_v1/state.rs` 与承载 `SPS1`/`INT1` 严格连续态编码的 `wire_schema_v1/intent_state.rs`）、V1/V2 显式版本分派及检查点/归档记录，并通过 glob 重导出维持旧模块路径兼容。

### 配置所有权

| 参数表达的事实或选择 | 所有权 | 当前承载与变更边界 |
| --- | --- | --- |
| 联赛判罚、时钟与重启标准 | 规则内核 | `configs/rules/`、`RuleSet`；策略不可覆盖同一联赛既定裁决 |
| 碰撞、球路、实体运动及执行上限 | 物理／执行内核 | `configs/tunables/default_v1.toml` 中的执行参数；只能由物理、规则与确定性判例论证变更 |
| 默认启发式的估值、节拍偏好、选择权重 | 默认策略 | 旧值仍部分装在 `EngineTunables`，兼容路径继续读取；新增偏好放到有明确归属的策略资产或参数，不再追加到该冻结结构 |
| 球队战术、轮换倾向、阵型、绑定 | 球队／策略资产 | `teams/`、`playbooks/`、`defenses/`、`policies/`；只是选择与参数，不能修改资格和裁决 |
| 球员能力与效果 | 名单与能力资产 | `teams/`、`badges/`；能力可以影响可行性或结算输入，不替代裁判 |

`EngineTunables` 现有 **117 字段 / 173 标量**兼有执行参数和历史兼容偏好。领域层按上表拆为 `physics` / `stamina` / `resolution` / `referee` / `decision` / `coach` 六组，`#[serde(flatten)]` 使 TOML/JSON 仍保持扁平 117 键；冻结 V1/V2 线序与标量数由 `wire_schema_v1/tunables.rs` 单独维护，不再追加到该冻结结构。已无引擎消费者、仅保留兼容读取的字段为 `decision.transition_push_scale`、`physics.pivot_action_duration_ds`、`referee.sym_perturbation_sigma`。编码细节见 [WIRE_PROTOCOL.md](WIRE_PROTOCOL.md)。

### 2.2 10 Hz 主循环与物理/规则单一权威

`SimulationEngine::step`（[`crates/hoops-core/src/engine/mod.rs`](../crates/hoops-core/src/engine/mod.rs)）以固定 `1 ds`（100 ms）按严格 8 阶段推进：

1. **Stage 1 · 策略切换与指令定锚**：在安全 `PreTick` 生效到期策略切换，按接受序执行 `PlayerCoachCommand`（支持即时或预约）。
2. **Stage 2 · 死球轮换与末节教练开关**：死球窗口执行 AI 自动轮换，末节更新故意犯规/紧逼标志。
3. **Stage 3 · 感知投影与攻防战术协调**：推进进攻战术图节点、短阵容绑定（由 `RoleBindings` / `CourtSlot` 与 `bound_role_slot` 统一解析并显式拒绝越界、仅在规范线序保留 `0xFF` 哨兵）、转换窗口判定与球队防守协调（挡拆覆盖、换防、协防三角）。
4. **Stage 4 · 策略决策与意图承诺**：询问对应槽位决策器产出持球候选 `CandidateAction`（7 项：`Hold`、`Pass`、`Shoot`、`Drive`、`Pivot`、`FollowPlay`、`PumpFake`）、无球跑位承诺、防守站位与起跳反应。
5. **Stage 5 · 移动解算与扫掠碰撞（CCD）**：将语义意图解算为运动目标，经队友分离、退区护栏、界外制动与 Swept CCD 更新位置与速度（局部未收敛只锁定仍在接触的连通分量，不冻结无关球员）。
6. **Stage 6 · 球路物理与两阶段裁判**：推进传球走廊、投篮抛物线/手-球扫掠、碰框与篮板落点；触发规则初判 `RefereeInitialCall`，若遇可挑战窗则停在 `PausedInPostWhistle` 等待指令，随后提交 `RulingFinalized` / `ScoringEventAmended`。
7. **Stage 7 · 时钟与阶段转换**：更新比赛表、进攻表（12 场景 `ShotClockScenario`）、节末或终局转换。
8. **Stage 8 · 输出投影与哈希封账**：生成 `PublicFrameV1`、`DebugOverlayFrameV1`、`SelfCoachFrameSidecar`、`GameRecordEventV1`，更新 `PossessionJournal` 与 SHA-256 哈希链。

- **攻向单一来源**：[`rules::attack_direction`](../crates/hoops-core/src/rules/mod.rs#L30) 规定上半场主队攻 `+x`、下半场两队换篮、所有加时延续下半场，运动、判罚、前场分类、发球、战术与审计共同消费。
- **物理与规则当前边界**：五条控球交接（持球抢断、防板、直截、投篮空中拦截、跳球）已先提交事实再调 `StartPlay`（漏传散球异队接管独立）；多点篮圈碰撞、投篮入射角、扣篮/抢断/动作库扩展规划见 [BASKETBALL_REALISM_PLAN.md](BASKETBALL_REALISM_PLAN.md)。

### 2.3 可插拔策略接口、感知边界与意图管线

- **12 策略槽位与 47 决策点**（[`decision.rs`](../crates/hoops-core/src/decision.rs)）：
  - **教练侧（6 槽）**：`coach.offense_strategy`、`coach.defense_strategy`、`coach.rotation`、`coach.timeout_advance`、`coach.challenge`、`coach.special_situation`。
  - **球员侧（6 槽）**：`player.onball_action`、`player.offball_movement`、`player.defense_positioning`、`player.defense_action`、`player.rebound_and_loose`、`player.set_piece`。
  - 通过 `PolicyRegistry` 强类型注册，支持 **4 维切换**：赛前 `PolicyProfile` 五级继承（`global_default → [side].default → [side].points → [side].slots → [side].players`）、切片 `--override`、安全 `PreTick` 动态切换（`enqueue_policy_switch`）及多实现替换；未注册或不兼容直接报错不静默回落。
- **局部感知现状与严格轨道**：
  - **兼容默认（`heuristic_v1`）**：仍消费含全队实时坐标的 `LegacyCompatView`，`OnBallAction` 已使用专用防泄露的 `OnBallObservation`。
  - **严格局部轨道（[strict_local.toml](../configs/policies/strict_local.toml)）**：在 `StrictOffBall` 与 `StrictShotMotion` 启用 [`PlayerObservation`](../crates/hoops-core/src/perception.rs)（`Perceived<T> = Unknown | Current | Stale`、130° 视野/12 m 视距/12 拍记忆、真假起手共用可见线索），经四态掩护机 [`ScreenProgress`](../crates/hoops-core/src/screen_intent.rs) 与同队通道仲裁 [`OffBallIntentArbiter`](../crates/hoops-core/src/offball.rs) 交付内核解算。其余决策点转正见 [BASKETBALL_REALISM_PLAN.md](BASKETBALL_REALISM_PLAN.md)。

### 2.4 拍间切片恢复、三口径统计与可见性隔离

- **切片边界与检查点**：[`ReplayBoundary`](../crates/hoops-core/src/slice.rs) 只在整拍完成态（`ReadyForPreTick | GameFinished`）产生，绝不在 `PausedInPostWhistle` 切分；[`SliceCheckpointV3`](../crates/hoops-core/src/engine/checkpoint.rs)（容器 v5）封装核心状态、`EngineIntentState`、调试帧连续态与策略控制水位；[`SliceIngress`](../crates/hoops-core/src/engine/ingress.rs) 严格按接受游标（`enqueued_at_tick`, `enqueued_phase`, `ingress_seq`）归片，避免已接受预排命令重复注入；[`run_slice` / `run_period_transition`](../crates/hoops-core/src/engine/slice_runner.rs) 支持切片级策略覆写。
- **旁路统计日志**：[`PossessionJournal`](../crates/hoops-core/src/journal.rs) 只读消费整拍状态与事件，并行投影 `NbaStatsStyleV1`、`Fiba2024V2` 与 `PbpStats1311StyleV1`，并以 `PossessionStatsAmended` 叠加跨回合改判而不改写历史切片与帧哈希。
- **三层可见性隔离**：`StreamVisibility::PublicOnly`（公开帧 + 公开事件）、`SelfCoachFrameSidecar`（45 B 单方认证教练私有侧栏，绝不读取对手战术）、`AuthoritativeFull`（含 118 B `DebugOverlayFrameV1`）。

---

## 3. PSM · 工程落地与部署拓扑

### 3.1 工具链与 Workspace 划分

- **Rust 工具链**：[`rust-toolchain.toml`](../rust-toolchain.toml) 固定 `channel = "1.99.0"`，含 `rustfmt`、`clippy` 与 `wasm32-unknown-unknown` target。
- **Node 验证环境**：[`package.json`](../package.json) 要求 Node `>=24 <25`，浏览器回归依赖 `playwright`。

| Crate / 目录 | 路径 | 职责与核心限制 |
| --- | --- | --- |
| `hoops-spec` | [`crates/hoops-spec/`](../crates/hoops-spec/) | 配置规格：`enums`、`commands`、`tunables`、`config_ir` 领域类型与各自的 `wire_schema_v1` 规范编解码及 `CanonicalLeBytes` 本体同属一个 crate；仅依赖 `serde`、`thiserror`，不依赖引擎，使核心改动时这部分无需重编。`hoops-core` 原路径全部通过重导出兼容。 |
| `hoops-core` | [`crates/hoops-core/`](../crates/hoops-core/) | 纯确定性核心（PIM 领域模块 + `wire_schema_v1` PSM codec + `Philox-4x32-10` RNG + 14 个 `wasm_abi` 导出），依赖 `hoops-spec`。仅依赖 `serde`、`libm`、`sha2`、`thiserror`、`hoops-spec`；生产 `wasm_abi` 导出冻结为 15 个，可选的 `wasm-verify` 特性只在伴生验证器构建中追加 `hoops_engine_from_checkpoint`，不得用于生产产物（原生构建启用 `sha2` 运行时检测的硬件后端，摘要与软件实现相同；`wasm32` 保持软件实现）；`clippy` 禁用 `HashMap`/`HashSet` 与非确定性系统数学调用。 |
| `hoops-config` | [`crates/hoops-config/`](../crates/hoops-config/) | TOML 配置加载（`loader.rs`）、DSL 编译与校验（`compiler.rs`）、五级策略解析（`policies.rs`）、哈希与 `MatchInitSpecV2` 构建。 |
| `hoops-output` | [`crates/hoops-output/`](../crates/hoops-output/) | `HPS1` 流头、`HSAD`/`HCK1`/`SKX1` Zstd SoA 归档、`HRW1`、`HRPL`、已发布回放的 `HCKP` v2 检查点索引（WhatIf 锚点、每 100 拍哈希、场地比分变化；同时绑定 `.hreplay` manifest SHA 与 HRW1 frames/debug/events SHA，不匹配则回旧路径，不覆盖旁路索引）、`.hpsx`/`.hslice` 切片归档、中文战报 `pbp_zh`、Box Score 与分析卡片（零 RNG、严格隐私隔离；助攻掩护按公开帧时间窗查找，补篮归因保留同拍事件顺序）。 |
| `hoops-audit` | [`crates/hoops-audit/`](../crates/hoops-audit/) | 三层只读审计：L1 `linter.rs`（物理与守恒）、L2 `ab.rs`（配对 CRN Bootstrap，`n_boot = 250`）、L3 `calibrate.rs` / `shot_mix.rs`（NBA/FIBA 真实性标定与出手上下文重建）、`bisect.rs`。 |
| `hoops-cli` | [`crates/hoops-cli/`](../crates/hoops-cli/) | 命令行工具：常规仿真与门禁（`run`、`trace-hashes`、`bisect`、`lint`、`audit`、`calibrate`、`bench`）及原生切片子命令（`slice-export`、`slice-replay`、`slice-diff`、`verify-chain`）。 |
| `hoops-server` | [`crates/hoops-server/`](../crates/hoops-server/) | 单节点 Axum HTTP + WebSocket 服务（默认 `--bind 127.0.0.1:31110`；非回环绑定拒绝默认开发 JWT 密钥并关闭 `demo-token` 与宽松 CORS，除非显式传入 `--allow-demo-auth`），调度 `Batch` 与 `LiveActor` 房间、JWT 鉴权、`whatif` 分支重演（基线优先由 `checkpoint_index` 的 `HCKP` v2 索引恢复最近锚点并从归档解码前缀；索引同时 SHA 绑定 `.hreplay` manifest 与规范 HRW1 raw bundle，缺失/损坏或解码异常回到整场重放，仅摘要相同而 raw bundle SHA 不符时直接拒用（不重写同 URI 索引）。`HOOPS_WHATIF_NO_INDEX=1` 或运行时开关回到整场重放；性能数字须以加固后构建重新量测）、单机 `wal_log.bin` 崩溃原子压实（按检查点水位裁剪已固化旧帧、清理被取代检查点并用规范字节保留 `INT1`）+ 双清单 `manifest_a/b.bin`、`QuotaTracker`（含 `config_cache_pool`）及静态托管前端。Viewer 直播轮询的 `/boxscore`、`/events` 经 actor 的 `GetLiveView` 只取 boxscore 与水位后的事件，不做全量快照。仅显式启用 `live-trace` 编译特性的诊断二进制可用 `HOOPS_LIVE_TRACE=1` 向 stderr 输出逐帧分段打点；默认生产构建不含该打点。 |
| `configs/` | [`configs/`](../configs/) | `rules/`（`nba`/`fiba`）、`tunables/`（`default_v1`）、`badges/`、`teams/`（4 支样板队）、`playbooks/`（8 套战术）、`defenses/`（4 套防守方案，`base_scheme` ∈ `0..=3`：`0` 沉退、`1` 换防、`2` 强延误、`3` 2-3 联防）、`policies/`（`legacy`/`scripted_on_ball`/`strict_local`）、`benchmarks/`。 |
| `viewer/` | [`viewer/`](../viewer/) | 无构建步骤的纯原生 ES Module SPA（`index.html`、`app.js`、`codec.js`、`court.js`、`renderer.js` 及纯辅助模块），详见 [VIEWER.md](VIEWER.md)。 |
| `scripts/` | [`scripts/`](../scripts/) | 统一门禁 `check.sh`、构建产物预算守卫 `target_guard.sh`、本机部署 `deploy_local.sh`、WASM/几何/浏览器校验脚本及文档防漂移检查 `verify_docs.mjs`。 |

### 3.2 三种运行部署形态

```text
1. 网页直播与临场执教（单机在线服务）
   configs/*.toml ──► hoops-server (Axum + LiveActor/Batch + WAL)
                          ▲ HTTP REST (建局 / 下达教练指令 / 拉取战报统计 / What-If)
                          ▼ WebSocket (观众收 0x02 公开帧 / 认证教练收 0x03 170B 合成帧)
                      viewer/ (浏览器 Canvas 2D 球场 + 6 战术叠加层 + 执教面板)

2. 离线策略实验与 CI 门禁（CLI / 审计）
   configs/*.toml + policies/*.toml ──► hoops-cli + hoops-output + hoops-audit
                                            ├─► .hpsx / .hslice ──► slice-replay / slice-diff / verify-chain
                                            └─► L1 lint / L2 paired A/B / L3 calibrate / bisect

3. 浏览器与跨端确定性核验（WASM32）
   hoops-core (wasm32-unknown-unknown) ──► 14 个 WASM ABI 导出 ──► 与 Native CLI 逐拍三哈希对齐
```

已发布回放的目录记录独立于 Live WAL 与内存统计缓存：`archives/<sim_id>/published-v1.json` 在产物写入后原子提交，重启时只恢复有合法目录记录且产物存在的场次。没有目录记录的旧产物不会靠文件名推断归属；存量迁移须保留原授权元数据。已发布场次可在内存统计淘汰后回读归档。Unix 上完整压缩帧下载按产物世代与有效侧车权限缓存，最多 32 项、16 MiB；授权先于缓存查询，冷读取仍完整验证。

CI 的 `rust-cache` 按 gate 键只在 `main` 推送时保存，并开启 `cache-on-failure`：失败的 gate 也为下一次运行留下 registry 依赖产物；`cache-workspace-crates` 经托管 runner 实测无编译复用（cargo 按 mtime 判定 path crate 失效）而不启用。缓存只影响耗时，不改变 job 结论；[`scripts/ci_workflow.test.mjs`](../scripts/ci_workflow.test.mjs)（随 `npm test` 执行）与 [`scripts/ci_routed_workflow.test.mjs`](../scripts/ci_routed_workflow.test.mjs) 冻结触发器、四个 gate、PR 影响路由的保守映射（`route` 作业用 base 版本的 `scripts/ci_routes.mjs` 选门禁，非 PR 事件与未知路径全量）、`required` 对 `route`+`checks` 的无条件聚合和证据上传，任何裁剪都会让 `lint` 失败。

> **多节点扩展边界**：`hoops-server` 当前仅为单机单进程持久化实现；环形 WAL 分段淘汰、Raft 复制与跨节点同步均未在代码中落地，仅作后续演进候选。
