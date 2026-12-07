# Hoops 篮球比赛模拟引擎 — 系统架构规范

> 冻结线协议、WASM ABI 与归档格式详见 [WIRE_PROTOCOL.md](WIRE_PROTOCOL.md)；当前未解决代码问题与校准偏差见 [CODE_ISSUES.md](CODE_ISSUES.md)。

---

## 1. 项目定位与 Workspace 拓扑

Hoops 是一个**确定性 10 Hz（0.1 s/tick）纯整数/浮点可重现篮球比赛模拟引擎**，支持 NBA 2023–24 与 FIBA 2024 双规则集、实时人机/在线临场执教以及批量统计审计。产品优先保证一场比赛的规则与进程成立；统计用于发现反例与退化。

### 1.1 工具链与构建配置

- **Rust 工具链**：[`rust-toolchain.toml`](../rust-toolchain.toml) 固定 `channel = "1.99.0"`，包含 `rustfmt`、`clippy` 与 `wasm32-unknown-unknown` target。
- **Node 验证环境**：[`package.json`](../package.json) 要求 Node `>=24 <25`，仅在浏览器端到端验收依赖 `playwright`。

### 1.2 Rust Multi-Crate 工作区划分

| Crate | 路径 | 职责边界 | 核心限制 / 依赖特征 |
| --- | --- | --- | --- |
| `hoops-core` | [`crates/hoops-core/`](../crates/hoops-core/) | 纯确定性核心：领域类型 `state`、`enums`、`events`、`commands`、`tunables`（PIM），线格式与 codec `wire_schema_v1`（PSM），以及 `model`、`rng` (`Philox-4x32-10`)、`hash`、`physics`、`tactics`、`rules`、`resolve`、`rotation`、`engine`、`wasm_abi` | 仅依赖 `serde`、`libm`、`sha2`、`thiserror`；`clippy.toml` / `Cargo.toml` 通过 `clippy::disallowed_methods/types = "deny"` 禁止 `HashMap` / `HashSet` 与非确定性系统数学调用 |
| `hoops-config` | [`crates/hoops-config/`](../crates/hoops-config/) | TOML 配置加载（`loader.rs`）、dsl 编译与校验（`compiler.rs`）、配置哈希与 `MatchInitSpecV2` 构建 | 允许文件系统读取，负责把文本配置编译成不可变 IR |
| `hoops-output` | [`crates/hoops-output/`](../crates/hoops-output/) | `HPS1` 流头、`HSAD`/`HCK1`/`SKX1` Zstd SoA 归档、`HRW1` 原始流、`HRPL` 重演容器、中文战报 `pbp_zh`、Box Score、`analytics` / `player_cards` | 只读投影、零 RNG，严格隔离 `PublicOnly` 与 `AuthoritativeFull` |
| `hoops-audit` | [`crates/hoops-audit/`](../crates/hoops-audit/) | 三层验收：`linter.rs`（L1 物理与守恒）、`ab.rs`（L2 配对 CRN Bootstrap）、`realism.rs` / `calibrate.rs` / `shot_mix.rs`（L3 NBA/FIBA 真实性区间与出手上下文重建）、`bisect.rs` | 仅消费公开帧与事件或合法摘要 |
| `hoops-cli` | [`crates/hoops-cli/`](../crates/hoops-cli/) | 命令行工具：支持 `run`、`trace-hashes`、`bisect`、`lint`、`audit`、`calibrate`、`bench` 子命令 | 用于离线回放、WASM 对齐采样、批量回归与标定 |
| `hoops-server` | [`crates/hoops-server/`](../crates/hoops-server/) | 单节点 Axum HTTP + WebSocket 服务、`Batch` / `Live` 双调度、`live_actor`、`whatif`、单机 WAL、配额管理及静态托管 [`viewer/`](../viewer/) | 支持 `cargo run -p hoops-server -- --bind <addr>`（默认 `0.0.0.0:31110`） |

### 1.3 配置与前端目录布局

- **配置目录 [`configs/`](../configs/)**：
  - `rules/`：`nba.toml`、`fiba.toml`
  - `tunables/`：`default_v1.toml`（对应冻结 117 字段 / 173 标量的 `EngineTunables`）
  - `badges/`：`default.toml`
  - `teams/`：4 支样板队（`boston_five_out.toml`、`mile_high_hub.toml`、`bay_motion_split.toml`、`twin_towers_grit.toml`）
  - `playbooks/`：8 套进攻战术配置（`ato_quick_three`、`five_out_delay`、`high_post_hub`、`horns_flare`、`post_iso`、`spain_pnr`、`split_action`、`spread_pnr`）
  - `defenses/`：4 套防守策略（`drop_base` / `switch_all` / `blitz_heavy` / `zone_2_3`）
  - `policies/`：原生策略绑定、参数与严格观察 Profile
  - `benchmarks/`：基准数据集清单与 PBP ID 列表
- **前端目录 [`viewer/`](../viewer/)**：纯原生 ES Module SPA（无打包构建步骤），包含 `index.html`、`styles.css`、`app.js`、`codec.js`、`court.js`、`renderer.js`，以及可单测的纯辅助模块 `court-labels.js`、`defense-labels.js`、`display-name.js`、`motion-projection.js`、`playback-fx.js`、`replay-state.js`。
- **验证脚本 [`scripts/`](../scripts/)**：包含统一门禁入口 `check.sh`，WASM/几何/编码/浏览器验收脚本、`filmroom_dump.mjs` / `filmroom_scan.mjs` 及文档一致性检查 `verify_docs.mjs`。

---

## 2. 确定性内核、状态与哈希链

- **分层规则（`DEC-074`）**：领域类型（`GameState` 及其子类型、枚举、事件、命令、`EngineTunables`）定义在 crate 根的 `state` / `enums` / `events` / `commands` / `tunables` 模块，不导入 `wire_schema_v1`；canonical 字节布局、V1/V2 修订与归档记录（检查点快照、重演清单）由 `wire_schema_v1` 中的 codec 拥有，并反向 import 领域类型。`wire_schema_v1::{state,enums,events,commands,tunables}` 通过 glob 重导出保留全部旧路径，`hoops_core::GameState` 等根级路径不变；`frames` 重导出领域层的公共遥测类型。边界由 `tests/architecture_boundaries.rs` 守护，字节不变由 `m0_core` 的 V1/V2 golden 与 `117_173` 证明。
- **意图状态单一归宿（`DEC-075`）**：引擎侧的决策/执行承诺（Hold、FollowPlay 延续、发球角色、self-coach 归属、iso 换防、松散传球目标、严格策略执行状态）收敛为 `intent_state::EngineIntentState`，由唯一 codec（`wire_schema_v1::intent_state`）编码；`EngineCheckpointSnapshotV2` 以可选 `INT1` 尾携带（WAL/what-if），切片检查点 v5 复用同一 codec，v3/v4 旧夹具解码后归一化。历史快照无尾时恢复与旧语义相同的初值。`pending_play_phase` 为 tick 内瞬态，由 `engine::intent_boundary_probe` 断言步间恒空。意图**不**进 `StateHash`（会改变冻结重演身份，留待 wire V3）。
- **统一全量状态（[`state.rs`](../crates/hoops-core/src/state.rs)）**：所有影响后续推演的数据均收敛于可序列化的 `GameState`（涵盖比赛/时钟、球权、双方球队控制状态、场上 10 名活跃球员与板凳球员状态、活跃判罚与挑战窗口等）。输出缓冲（如 `WasmSimSink`）全部置于 `GameState` 之外。
- **确定性伪随机数（[`rng.rs`](../crates/hoops-core/src/rng.rs)）**：使用无分支固定轮次的 `Philox-4x32-10`，以 `spec.seed` 派生子域键与计数器，确保 Native x86/ARM 与 `wasm32-unknown-unknown` 位级一致。
- **跨平台定点数与小端字节序（[`canonical_le_bytes.rs`](../crates/hoops-core/src/canonical_le_bytes.rs)）**：所有二进制序列化经显式 Little-Endian 读写，且帧量化、哈希采样不依赖平台字长或 `HashMap` 遍历序。
- **双轨初始化规格（[`config_ir.rs`](../crates/hoops-core/src/wire_schema_v1/config_ir.rs)）**：当前使用 `MatchInitSpecV2`（`WIRE_V2 = 2`），内部包含 `EngineTunables`、`RuleSet`、双方 `CompiledTeamRoster` / `CompiledTeamTactics`、`playbooks` 与 `defenses`，并通过 `read_canonical_le_compat` 向后读取 `V1`。
- **独立校验测试矢量**：[`crates/hoops-core/tests/fixtures/`](../crates/hoops-core/tests/fixtures/) 下保存 `current_v2/`、`legacy_v1/` 与 `rng_philox_v1_golden.json`。

---

## 3. 配置dsl：可移植战术与防守计划

### 配置所有权

| 参数表达的事实或选择 | 所有权 | 当前承载与变更边界 |
| --- | --- | --- |
| 联赛判罚、时钟与重启标准 | 规则内核 | `configs/rules/`、`RuleSet`；策略不可覆盖同一联赛既定裁决 |
| 碰撞、球路、实体运动及执行上限 | 物理／执行内核 | `configs/tunables/default_v1.toml` 中的执行参数；只能由物理、规则与确定性判例论证变更 |
| 默认启发式的估值、节拍偏好、选择权重 | 默认策略 | 旧值仍部分装在 `EngineTunables`，兼容路径继续读取；新增偏好放到有明确归属的策略资产或参数，不再追加到该冻结结构 |
| 球队战术、轮换倾向、阵型、绑定 | 球队／策略资产 | `teams/`、`playbooks/`、`defenses/`、`policies/`；只是选择与参数，不能修改资格和裁决 |
| 球员能力与效果 | 名单与能力资产 | `teams/`、`badges/`；能力可以影响可行性或结算输入，不替代裁判 |

`EngineTunables` 现有 **117 字段 / 173 标量**兼有执行参数和历史兼容偏好。类型按上表所有权拆成 `physics` / `stamina` / `resolution` / `referee` / `decision` / `coach` 六组（`hoops-core/src/tunables.rs`，领域层）；`#[serde(flatten)]` 使 TOML/JSON 仍是扁平的 117 键，`configs/tunables/*.toml` 不变。冻结 V1/V2 的字节顺序、标量数与 WASM ABI 由且仅由 codec（`wire_schema_v1/tunables.rs`）拥有，字段在各类别间交错的线布局不再约束类型结构；新增偏好放到有明确归属的策略资产或参数，不追加到该冻结结构。已无引擎消费者、仅保留兼容路径的字段：`decision.transition_push_scale`（引擎读 `TeamTactics::transition_push`）、`physics.pivot_action_duration_ds`、`referee.sym_perturbation_sigma`。以 [WIRE_PROTOCOL.md](WIRE_PROTOCOL.md) 为编码依据；既有阵容冲突另见 `ISS-006`，不随文档所有权调整。

### 3.1 球队宏观战术与防守策略扩展

球队 TOML 在 `[tactics]` 下声明节奏与轮换倾向（`pace`、`transition_push`、`default_spacing`、`primary_handlers`、`play_weights`、`orb_crash_count`、`defensive_gameplan_id`、`sag_off_3pt_threshold`、`foul_up_three_policy`），并可选在 `[tactics.defense_strategy]` 下定义多米诺轮换链（`domino_rotation`）、收官五人组（`closing_lineup_ranks`）、错峰轮换（`stagger_groups`）、攻防专职换人（`possession_platoons`）、边线夹击（`sideline_trap_enabled`）以及按对手调整（`[[tactics.defense_strategy.opponent_adjustments]]`）与阵容底线约束（`[tactics.defense_strategy.lineup_constraints]`）。

> 配置陷阱：目前 `mile_high_hub.toml` 同时把顺位 `6` 写入了 `closing_lineup_ranks` 与 `possession_platoons`（见 [CODE_ISSUES.md](CODE_ISSUES.md) `ISS-006`）。

### 3.2 Playbook DSL 语法（[`configs/playbooks/*.toml`](../configs/playbooks/spain_pnr.toml)）

每个战术包通过 `play_id`、`min_shot_clock_ds`、`allow_mirror`、`role_priority`、`[[slot_weights]]`（动态按属性加权分配场上的无位置角色槽位）以及 `[[initial_positions]]` / 阶段动作步骤（`anchor_kind`、`side_tag`、`dx_m`、`dy_m` 等相对场地锚点）描述；`config_ir.rs` 已提供图结构的 `CompiledPlayNodeV2` / `PlayActionKindV2` 表达分支战术读取（当前迁移进度见 `ISS-005`）。

### 3.3 防守比赛计划（[`configs/defenses/*.toml`](../configs/defenses/switch_all.toml)）

防守策略通过整数字段 `base_scheme` 指定基础防守体系（已在编译器和策略模块严格校验范围 `0..=3`）：

| `base_scheme` | 体系含义 | 典型配置文件 |
| --- | --- | --- |
| `0` | 沉退 / 人盯人基础（Drop Base） | `drop_base.toml` |
| `1` | 无限换防（Switch All） | `switch_all.toml` |
| `2` | 强延误 / 夹击（Blitz Heavy） | `blitz_heavy.toml` |
| `3` | 2-3 区域联防（Zone 2-3） | `zone_2_3.toml` |

外围配合 `[[role_defs]]` 与 `[[pnr_rules]]`（支持嵌套 `PredicateExpr` 条件表达式决定 `coverage` 覆盖策略、`on_ball_action` 与 `help_rule`），由 `DefenseStrategy` 运行期解析执行。

### 3.4 赛前决策策略 Profile

`hoops-cli run --policy-profile configs/policies/scripted_on_ball.toml` 可为原生比赛指定策略。也可从 Rust 通过 `PolicyProfile::compile` 和 `SimulationEngine::new_with_policies` 注入已注册的实现。未指定时使用 `heuristic_v1`。参考 [兼容配置](../configs/policies/legacy.toml)和[主队持球脚本配置](../configs/policies/scripted_on_ball.toml)。

- 优先级从低到高：`global_default` → `[home]` / `[away]` 的 `default` → `[home.points]` / `[away.points]` 的决策点 → `[home.slots."0"]` 之类的阵容槽位 → `[home.players."球员ID"]` 之类的球员绑定。后两层仅适用于单人决策点。槽位是当前场上顺序 `0..=4`，不是球衣号或名单顺位；球员 ID 必须属于对应球队。
- 决策点键使用 [`DecisionPointId`](../crates/hoops-core/src/decision.rs) 的确切名称，例如 `OnBallAction`。默认引用必须兼容所有实际继承到的决策点；未注册、不兼容、非法作用域和未知字段直接报错，不回退。`scripted_on_ball` 的 `prefer` 是 1–7 项不重复的动作类别，从当前合法候选中按优先级选取。
- 该 Profile 不写入旧版比赛规格或回放。带 `--policy-profile` 的 `run` 当前不能同时使用 `--out-dir`，避免生成无法准确重演的旧版归档。
- 原生 `enqueue_policy_switch` 接收球队和决策点绑定切换，在不早于请求拍的首个安全 `PreTick` 按接收顺序生效，先于原有教练命令。安全窗口为暂停、节间、球尚未可支配的发球准备、尚未抛球的跳球准备，或上一拍的 `PossessionEstablished` 事件被识别为控制方变化且本拍仍为活球持球／运球。切换不打断在途动作。切片换权本身不保证开启切换窗口，例如投篮空中拦截可能使到期切换错过新片首拍（[`DEC-048`](DECISION_DEFERRED_ISSUES.md#收尾分级与移交索引)）。具体实现见 [`policy_control.rs`](../crates/hoops-core/src/engine/policy_control.rs)。切换审计独立于旧协议，`PolicyControlSnapshot` 只保存策略控制连续性，不单独构成完整回放检查点。

---

## 4. 引擎流水线、物理、行为与裁判规则

### 比赛逻辑合同

[比赛逻辑架构审计](BASKETBALL_LOGIC_ARCHITECTURE_AUDIT.md) §3 是后续实现的目标合同，不是当前行为保证。规则固定的是裁决标准，仍会根据场况逐拍求值；策略只能提出意图。

1. **先提交事实，再征询决策**：入口依各自规则提交新控制、两表、场区和攻向等依赖事实。发球资格、拨球、攻板、同队续发不全等同易手。`StartPlay` 读提交后的相关事实；策略切换另在安全 `PreTick` 生效，`ReplayBoundary` 在整拍后观察，不共用时点或 ID。
2. **分清资格、可行性、偏好和节拍**：规则决定能否请求，执行层检查能否在当前球态、几何与时限内实施，策略评估取舍，窗口决定何时可重评。没有被选、没有窗口或执行失败都不等于违法。
3. **意图有生命周期**：承诺何时接受、持续、完成、打断或失效必须可证，续跑不重做已经发生的选择。比如持球意图可以在安全时耗表，也须响应可见夹击或出手截止。
4. **过程能复核**：关联权威触发、合法观察、提案、接受与实际结果。只读探针不改变 RNG、状态、轨迹或哈希，私有输入不进入公共投影。按 [比赛过程验收](TESTING.md#比赛过程验收)取证。

### 4.1 主循环与指令定锚

- **短阵容角色绑定**：`slot_bindings` 用 `0xFF` 表示未分配角色（[`assign_playbook_roles`](../crates/hoops-core/src/tactics/mod.rs) 对 K<5 的真实返回）。`bound_role_slot` 是唯一解析入口：线性战术退出、V2 掩护边与角色条件、进攻动作目标在未分配时跳过或回退，不把 `0xFF` 当阵容下标，也不折叠到别的槽位；五人绑定下行为不变（[`DEC-066`](DECISION_DEFERRED_ISSUES.md#收尾分级与移交索引)）。
- **攻向单一来源**：[`rules::attack_direction`](../crates/hoops-core/src/rules/mod.rs) 按节次给出球队进攻的 x 方向：上半场主队攻 `+x`，下半场两队换篮（NBA Rule 4 §I-b、FIBA Art. 9.5），所有加时延续下半场（同条及 FIBA Art. 9.6）。引擎运动、判罚、前场分类、发球落位、战术与掩护意图、严格策略观察及审计 linter 均调用它，不再按队索引推导；场地坐标、镜像与冻结线布局不变，查看器特效的公开投影另见 [`ISS-033`](CODE_ISSUES.md#比赛链索引)。
- **10 Hz 主拍推进**：`SimulationEngine::step` 以固定 100 ms（1 decisecond）为步进单位，按严格阶段依次处理：停表/指令定锚生效 → 球员决策与无球跑位意图生成 → 物理移动与扫掠碰撞（CCD）→ 球飞行/接触/投篮与篮板结算 → 规则初判/两阶段判罚提交/回放挑战窗口推进 → 死球换人与轮换 → `PublicFrameV1`/`DebugOverlayFrameV1`/`GameRecordEventV1`/`SelfCoachFrameSidecar` 与哈希输出。
- **教练指令**：支持原生 `Batch`、在线 `Live` 以及 WASM `enqueue_command` / `replay_anchored_command`；校验拒绝枚举见 `CommandRejectReason`（28 项），延迟作废见 `CommandAbortReason`（11 项）。
- **策略生命周期（现状）**：完成拍的控球通知主要从 `PossessionEstablished` 推导并跳过同节同侧重复；实际切换仍经安全 `PreTick`。`PeriodStarted` 只清除旧节的通知去重记录，新节发球资格不发控球通知，首次实际取控才发。发球人和接球人在首次用于走位时固定并随检查点保存，之后的切换或覆写只影响下一次发球；旧档没有该记录时按原规则推导，不调用新安装的策略。节间不存在暂停窗口：节间锚上的即时暂停请求被拒绝，此前已接受、到节间才到期的请求作废且不扣费（[`DEC-046`](DECISION_DEFERRED_ISSUES.md#收尾分级与移交索引)）。合法空中拦截以既有结算加拍末活球持球事实确认，不造公开事件。持球抢断、防守篮板、传球直接拦截、合法投篮空中拦截及跳球已在相关事实落定后调用 `StartPlay`；发球接球保留原顺序。对方接管漏传散球仍是独立路径。见 [ISS 控制交接](CODE_ISSUES.md#比赛链索引) 与 [DEC-048/072](DECISION_DEFERRED_ISSUES.md#比赛链索引)。
- **拍间切片定位**：[`slice::ReplayBoundary`](../crates/hoops-core/src/slice.rs) 只读观察完成拍及其已提交球权或重启资格。`PausedInPostWhistle` 和 `PendingForfeitFinalize` 都不是边界；换边拍的全部输出归原切片，下一片从 `T+1` 接手，不能置换已发生的决策。节间转换单独占一拍；终局锚点只记录已完成的最终拍，没有下一拍。该类型只记录切片位置和归属，不是完整检查点，也不依赖统计回合投影。
- **原生拍间检查点**：[`SliceCheckpointV3`](../crates/hoops-core/src/engine/checkpoint.rs)（历史 Rust 类型名）用 `HSC3` 块封装拍间锚、原比赛规格摘要、核心状态和哈希锚、调试帧与己方 Sidecar 连续字段，以及策略绑定和待生效切换。当前编码为容器 V4，附带持球 Hold 接受时点及主体；V3 旧载荷仍按原布局解码，旧 Hold 语义不作推断。恢复需提供相同规格和注册实现/参数，不重发既有输出；校验和用于检测数据损坏，不是签名。不改变冻结 V1/V2/WASM 布局、V1 事件或原逐拍哈希。
- **切片入站**：[`AcceptedSliceInput` / `SliceIngress`](../crates/hoops-core/src/engine/ingress.rs) 按实际接受游标记录输入，和请求阶段、执行拍分开。未来拍的 `PreTick` 预约可在当前 `PostWhistle` 半拍接受；归片按接受点与检查点的命令、策略双序列水位，已经接受的预约不重新注入。重放在对应游标重新检查准入与完整锚；替换流须重新准入，不借用旧锚。该记录路径不修改旧回放格式。
- **旁路统计日志**：[`PossessionJournal`](../crates/hoops-core/src/journal.rs) 从整拍状态和有序事件增量记录统计段，并按原投篮事件序号追加改判。NBA Stats 风格、FIBA 2024 和 PBPStats 1.3.11 风格用同一日志分别计数；它们不生成或改写重演边界、帧及哈希。来源、适用范围见[三口径规范核账](POSSESSION_RULES_AUDIT.md)。
- **原生切片执行**：[`run_slice` / `run_period_transition`](../crates/hoops-core/src/engine/slice_runner.rs) 将输出的检查点和统计日志续跑状态直接用作下一片输入；拍零输出单列，节间单独执行。单片可覆盖指定队伍的决策点默认策略，保留个人绑定、已接受命令和既成决策，覆写本身不写进下一片；缺少实际 `PostWhistle` 输入时报告错误，不自动补关窗。
- **原生切片 CLI**（[`slice_cli.rs`](../crates/hoops-cli/src/slice_cli.rs)）：`slice-export --out match.hpsx` 录制连续批量比赛；`slice-export --input match.hpsx --possession 1 --out one.hslice` 抽取单段。`slice-replay --input one.hslice` 重演并比对摘要；`slice-diff --input one.hslice --policy profile.toml --right home:OnBallAction:script_id` 从同一边界、同一赛前种子对比。`verify-chain --input match.hpsx` 比对连续、串联与独立重演；独立文件只验证其自身。索引从 0 开始，包括开场和节间，并非统计回合编号。自定义绑定需提供原实现的 Profile。`slice-replay --policy` 只提供注册实现，不替换归档绑定；单片策略实验另传 `--override side:DecisionPoint:policy_id`。若覆写后的轨迹在重放指令时出错，CLI 报告不可比较，不修改原记录。若一侧提前换权，尚未到接受拍的指令可能留到下一片；目前 `slice-diff` 不检查两侧消费的输入是否相同。解读对比时须核对各侧的 `consumed_inputs` 与原片输入数（[`DEC-050`](DECISION_DEFERRED_ISSUES.md#收尾分级与移交索引)）。

### 4.2 行为决策与球场定位

- **局部感知策略（可选）**：[严格配置](../configs/policies/strict_local.toml) 在 `StrictOffBall` 和 `StrictShotMotion` 两个决策点启用个人视角；未绑定时使用旧路径。无球先冻结个人观察，再选择和仲裁路线；目标仍交原运动、退区与碰撞代码。真假起手使用同一可见请求，近身资格和实际起跳仍由内核决定。其他个人决策点尚未迁入严格视图。
- **持球候选动作（[`CandidateAction`](../crates/hoops-core/src/tactics/mod.rs)）**：包含 7 个有序变体：`Hold = 0`、`Pass { target_slot, receiver_cid } = 1`、`Shoot = 2`、`Drive { corridor } = 3`、`Pivot { dir_idx } = 4`、`FollowPlay = 5`、`PumpFake = 6`（较早文档常遗漏 `PumpFake`）。
- **持球管线（现状）**：资格/执行可行性与策略偏好已分开；`OnBallObservation` 提供局势、本人脚步与可见接应。`Hold` 有带期限和实战失效条件的承诺；`FollowPlay` 只在当前持球人有明确可继续的战术任务时提供，接受后延续同一任务，并在阶段/持球/局势变化时失效和重评。两者均不冻结运动；验收见 [ISS-040](CODE_ISSUES.md#iss-040-holdfollowplay-执行为空已修复)。
- **无球跑位与界外制动**：结合场内/场外双层边界模型、制动包络预留与起跳前落地预测抑制越界；支持快攻跑道锁定（`TransitionLanes`）、半场入场交接与进攻三秒优先退区保护。
- **协防三角（`compute_help_triangle`）**：综合球—人—筐位置与射手三分威慑阈值（如 `T_3PT_REFERENCE = 0.75`）分配弱侧 low-man 与轮转追防；与实测校准之间的行为差距记录在 [CODE_ISSUES.md](CODE_ISSUES.md) `ISS-008`。

### 4.3 物理子系统与两阶段裁判引擎

- **物理层**：采用扫掠连续碰撞检测（Swept CCD）与聚簇投影缓解穿模，包含垂直起跳 `z / vz` 动力学、投篮弹道（区分常规跳投、扣篮与短板打板上篮）/触筐/篮板落点，以及传球飞行走廊检测（`PassKind` 线协议编码见 [WIRE_PROTOCOL.md](WIRE_PROTOCOL.md)）。
- **规则与裁判（[`rules_commit.rs`](../crates/hoops-core/src/engine/rules_commit.rs)）**：支持 `RuleCode::COUNT = 38` 项冻结规则码（`0x0000..=0x0025`）。裁判判罚采用 **初判（`RefereeInitialCall`）→ 可选挑战窗口（`ChallengeWindowOpenedRecord`）→ 提交点（`RulingFinalized` / `ScoringEventAmended`）** 的两阶段设计，使教练请求、超时扣减与回表恢复可精确重现。

---

## 5. 输出可见性隔离、服务端与审计体系

### 5.1 三层输出与 P2.2 隐私边界

- **公开流（`StreamVisibility::PublicOnly`）**：只暴露 124 B `PublicFrameV1` 和公开 `GameRecordEventV1`，严禁泄露对手战术字典、`DebugOverlayFrameV1` 与对方决策 EPV。
- **己方教练 Sidecar（`SelfCoachFrameSidecar`，45 B）**：仅当订阅者认证为 `home` 或 `away` 教练时按方隔离下发（实时 WS `0x03` / 离线 `HCK1 v2`），提供本方持球人决策、Top-2 传球候选评估与对位，绝不读取对手私有策略。
- **完整调试归档（`AuthoritativeFull`）**：供管理员复盘或审计层读取 `DebugOverlayFrameV1`（118 B）。

### 5.2 单节点服务架构（`hoops-server`）

当前 [`crates/hoops-server/`](../crates/hoops-server/) 为**单机单进程持久化实现**：

- **启动参数**：仅暴露 `--bind`（默认 `0.0.0.0:31110`）与数据目录等运行时参数，内部同时调度 `Batch` 计算队列与内存态 `LiveActor` 房间。
- **持久化方式**：使用单机追加日志 `wal_log.bin` + 双份 JSON 清单 `manifest_a.bin` / `manifest_b.bin` 切换，各对局子目录 `sims/<sim_id>/` 保存 `init_spec_v2.bin`、`live_session_config_v1.json` 与 `epoch_<E>_checkpoint_gen_<G>.bin`。
- **配额保护**：`QuotaTracker` 负责按字节池限制总内存与并发房间/回溯开销（`config_cache_pool` 尚未实际记账问题见 `ISS-009`）。

> **未来多节点演进区（尚未实现）**：旧设计稿中曾设想的环形 WAL 分段淘汰、Raft 状态复制与跨节点日志回填目前**均未在代码中落地**，仅作为后续服务横向扩展的候选方向，不作为当前工程契约。

### 5.3 工程与统计审计（`hoops-audit`）

以下是已有审计工具，不是篮球过程的通过标准。独立规则判例、策略反事实、因果切片及自然整场证据的顺序见 [TESTING.md](TESTING.md#比赛过程验收)。

1. **L1 工程守恒检查（`linter.rs`）**：单场物理合理性、比分与时钟单调性、事件匹配验证；`hoops-cli lint` 支持 `--max-ticks` 前缀验证与 `--require-finished` 整场验证。
2. **L2 成对对照实验（`ab.rs`）**：基于固定种子基 `BOOTSTRAP_BASE_SEED` 与分层 Common Random Numbers 做 `n_boot = 250` 次 Bootstrap 95% 置信区间对比。
3. **L3 真实性标定（`calibrate.rs` / `shot_mix.rs`）**：对 NBA 50 场基准计算 `avg_total_ppg`、`pace_per_48`、`ortg`、`efg_pct`、`avg_tpa_share`、`avg_fta_per_fga`、`ft_pct`、`avg_orb_rate`、`avg_tov_rate`、`avg_pf_per_team`、`ast_pct`、`crowding_ratio` 与 `median_min_off_pair_m`，结合公开事件重建每次出手的区域、近距防守人与接球后运球习惯以定位超标机制。具体阈值与执行流程见 [TESTING.md](TESTING.md)。
