# 未解决代码问题与架构债务账本

> 本页为全仓**唯一**未解决缺陷、架构债务与在途门禁失败账本。只保留当前 Open 项；已解决项直接删除（历史留存 Git 提交记录）。真实篮球能力缺口审计与分期演进见 [BASKETBALL_REALISM_PLAN.md](BASKETBALL_REALISM_PLAN.md)，过程验收见 [TESTING.md](TESTING.md#比赛过程验收)。

## 总览

| ID | 领域 | 摘要 | 状态 |
| --- | --- | --- | --- |
| `ISS-003` | 物理/防守 | 抢断仅靠窄朝向锥被动触发，缺持球压迫失控、主动掏球与传球压力失误 | Open |
| `ISS-004` | 物理/投篮 | 离手后首拍飞行扫掠已覆盖；底角三分同质弹道、入射角影响、离手粗判与进攻干扰球仍开放 | 部分开放 |
| `ISS-005` | 战术/配置 | `pnr_read_branch` 语义窄化、`SwitchIso` 缺独立单打路径、V2 战术图采用率低 | Open |
| `ISS-006` | 防守/阵容 | `zone_2_3` 高低位与底角轮转缺失；`mile_high_hub.toml` 末节与攻防换人配置冲突 | Open |
| `ISS-007` | 规则/事件 | `VIO_JUMP_BALL` 与 `clear_path_qualifies` 缺少活球实时自然触发 | Open |
| `ISS-008` | 校准/决策 | NBA 校准 `3PA%` 与 `AST%` 超标；缺 `JabStep`/`StepBack`、自主 `PostBackdown` 与 `Lob` 滥判 | Open |
| `ISS-010` | 工具链/命令行 | `calibrate` 仅做只读门禁，缺隔离的成对敏感度/自动寻参边界 | Open |
| `ISS-018` | 物理/篮板 | 单一射手侧碰框导致过多长篮板出界；飞行中错位换人后卡位接手与全路径退防开放 | 部分开放 |
| `ISS-031` | 决策/末节 | WP 开窗与传球估值已部分修正；末节领先/落后一体化策略与散球争抢价值未完整验收 | 部分开放 |
| `ISS-032` | 战术/运动 | 无球每拍重选局部目标（76.5% `Jog`）、缺 `IdleRead` 站定读防、掩护条件过严 | Open |
| `ISS-033` | 规则/投影 | 内核攻向已收敛 `attack_direction`；公开投影与查看器特效仍假设固定攻向 | 部分开放 |
| `ISS-034` | 回放/显示 | 公开帧未区分发球资格/活球控制/终结形态；缺半场缩放、终场横幅与数据叠层 | Open |
| `ISS-035` | 服务端/归档 | 网页对局无策略 Profile 选择与对应切片重演绑定 | Open |
| `ISS-036` | 教练/管理 | 轮换 AI 被整组时段主导且 Q4 犯规保护关闭（`255`），暂停 AI 窗口极窄，Batch 挑战恒关闭 | Open |
| `ISS-037` | 控制/交接 | 五条控制交接已先提交事实后调 `StartPlay`；对方接管漏传散球仍走旧调用时点 | 部分开放 |
| `DEC-006` | 决策/防守 | `Contest` 存在起手/释放/飞行三路触发，接口与局部感知尚未按三路径分别收口 | Open |
| `DEC-012` | 策略/恢复 | `EngineCheckpointSnapshotV2` 不保存非内置 Rust 策略闭包绑定，仅原生切片检查点支持 | Open |
| `DEC-014` | 策略/恢复 | `PolicyControlSnapshot` 可恢复已有绑定及已排切换，但不保存整场后续切换输入；旧回放不能重播原生切换 | Open |
| `DEC-015` | 教练/轮换 | 强制离场替补未统一走 `ReplaceDisqualified` 注册策略 | Open |
| `DEC-016` | 定位球/发球 | 发球双方列阵与进攻接近阶段存在未接入 `SetPiece` 策略的直通路径 | Open |
| `DEC-018` | 规则/口径 | NBA Rule 4 §§XVI–XVII、FIBA Art. 36.3.2 与 PBPStats 事件级算法无公开完整口径；规则控制、V1 `possession_id`、切片 ID 与统计分母不得互相代用 | 边界 |
| `DEC-019` | 规则/事件 | V1 `FreeThrowResolved.post_ft_outcome_tag` 语义重载且无独立 `PeriodEnded` 事件 | Open |
| `DEC-020` | 切片/边界 | `ReplayBoundary::observe_step` 只读整拍末控制，同拍内被覆盖的中间控制顺序不可恢复；不可据此把微型回合当独立切片 | 边界 |
| `DEC-021` | 策略/状态 | `SliceCheckpointV3` 仅恢复无状态或实现序列化快照的策略，不捕获任意闭包状态 | Open |
| `DEC-022` | 切片/入站 | `prepare_command` 允许 `PausedInPostWhistle` 接受未来拍 `PreTick` 预约，但 V1 `AnchoredCommand.enqueued_phase` 只存请求阶段不存实际接受游标；旧档无法证明半拍前/中接受 | Open |
| `DEC-023` | 统计/日记 | `PossessionJournal` 对无归属/短控球段边界依赖已提交状态，FIBA mini 与特殊情况待细化 | Open |
| `DEC-024` | 切片/入站 | `run_slice` 覆写策略改变轨迹后，按原接受点预排的旧指令可能失效或遗留 | Open |
| `DEC-025` | 切片/容量 | `SliceArchive` v1 每个边界保存完整日记续跑状态，无增量索引或随机读取；自然完赛体积、并发与长档容量尚无结论 | Open |
| `DEC-026` | 门禁/覆盖 | 轨道 B 切片仅有单种子认输短档，缺多种子自然完赛、跨片挑战/改判与加时矩阵 | Open |
| `DEC-027` | 感知/视野 | 默认 `heuristic_v1` 仍走 `LegacyCompatView` 全局视野；`PlayerObservation` 仅在可选严格配置启用且未含遮挡射线 | Open |
| `DEC-028` | 感知/触发 | `StrictShotMotion` 尚未推广为默认防守触发入口，真假起手在默认路径仍有分离痕迹 | Open |
| `DEC-029` | 意图/执行 | `OffBallMoveIntent` 承诺与打断合同在严格路径之外尚未全覆盖 | Open |
| `DEC-030` | 战术/掩护 | `ScreenProgress` 四态在默认路径未启用，且缺独立 `SealDefender` 动作 | Open |
| `DEC-031` | 意图/仲裁 | `OffBallIntentArbiter` 仅在严格无球路径启用，默认兼容路径仍按槽位顺序更新 | Open |
| `DEC-032` | 感知/隔离 | 全入口信息隔离不变性（扰动对手私有策略/隐藏意图不影响己方观察）尚未覆盖全部 47 决策点 | Open |
| `DEC-034` | CLI/对比 | `slice-diff` 仅支持单切片对比局部覆写，不支持批量配对对比两份完整 Profile | Open |
| `DEC-035` | 检查点/哈希 | `EngineIntentState` 尚未纳入逐拍 `StateHash`（需 wire V3 修订，避免破坏现有冻结哈希） | Open |
| `DEC-037` | CLI/重演 | `slice-replay --policy` 仅提供注册实现，不替换归档绑定；须显式使用 `--override` | Open |
| `DEC-040` | 审计/追溯 | 切片输出与归档未完整记录逐次实际生效的策略与参数版本（含个人绑定与覆写） | Open |
| `DEC-042` | 策略/通知 | 同一回合内战术节点推进尚未向策略发出阶段变更生命周期通知 | Open |
| `DEC-043` | CLI/验链 | `verify-chain` 第 0 拍只核对开场检查点与日记，未逐字节比对原始 `PeriodStarted` | Open |
| `DEC-044` | 统计/分析 | `PossessionStatsAmended` 缺终结原因修订字段，现有 `analytics` 尚未消费 `PossessionJournal` | Open |
| `DEC-047` | 掩护/承诺 | 掩护解除后承诺到期/打断及切片恢复后是否不重提尚缺完整引擎级验收 | Open |
| `DEC-049` | 意图/仲裁 | Hold 固定目标已优先于移动路线；残余：本拍已存在无冲突替代点时仍可能把 Hold 与路线解析到同一坐标（区别于 `DEC-031` 全路径限制） | 部分开放 |
| `DEC-050` | CLI/对比 | `slice-diff` 两侧提前换权导致消费输入数不同时未报错拦截，需人工核对 `consumed_inputs` | Open |
| `DEC-054` | 决策/防守 | 注册 `DefenseTarget` 不保留兼容路径的贴球防守标记并拒绝 `NavScreen`，与默认运动语义不对称 | Open |
| `DEC-055` | 格式/验链 | `ArchivedSlice` 可保存覆写后摘要但不保存覆写本身，`verify-chain` 无法按原覆写复算 | Open |
| `DEC-056` | 意图/切换 | 从严格无球切回兼容时，未到期接近掩护承诺仍保留严格管线并在解除时新建 10 拍承诺 | Open |
| `DEC-057` | 决策/进攻 | 注册 `OffBallTarget` 校验拒绝旧低位战术的 `PostBackdown`，无法保留背打接触处理 | Open |
| `DEC-058` | 验链/哈希 | 关闭 `StateHashMode` 的归档仍使 `verify-chain` 返回 `verified: true`，未显式区分哈希未验 | Open |
| `DEC-060` | 意图/切换 | 注册 `OffBallTarget` 绕过兼容路径的在途空切路线，而旧计时器仍在推进 | Open |
| `DEC-061` | 恢复/数值 | V2 落盘把 `-0.0` 归一为 `+0.0` 而内存恢复直接克隆，读取符号位的策略存在差异风险 | Open |
| `DEC-063` | 战术/图谱 | 有回退节点的 V2 战术图在策略持续弃权或无效输出时可能卡在原节点而不超时回退 | Open |
| `DEC-064` | CLI/扩展 | CLI Profile 仅支持内建策略，外部 Rust 绑定归档须由调用方代码注入 | Open |
| `DEC-065` | 感知/掩护 | `StrictOffBall` 收到空路线候选列表且未校核个人掩护阶段，可能越阶段提出 `RollToRim`/`Slip` | Open |
| `DEC-067` | 统计/罚球 | 获发球资格但未开打的段可能因技术犯规罚球被日记误标为 `played` | Open |
| `DEC-070` | 策略/切换 | 仅由切片覆写启用的策略不触发 `Activated` 与控制边界通知 | Open |
| `DEC-071` | 统计/FIBA | 日记从发球资格起计时，可能将实际控球极短的易手误判不合并 | Open |
| `DEC-076` | 门禁/Golden | 切片 Golden 门禁已按 MDA 拆分（格式兼容 vs 同版本等价），但 12-05 夹具终态差异（NBA 终态不同、FIBA 止于 190）与 `defensive_three_seconds` 1→19 次的 P1 行为变化根因仍未复核；`physics_budget` 分配回归已归零 | 部分开放 |
| `DEC-077` | 战术/测试 | `real_five_out_entry_keeps_corner_and_slot_responsibilities_distinct` 断言从“实际位于两侧”退为“锚点在两侧且朝锚点移动”；底角角色 3 拍内未到侧翼的根因（移动速度 / 拍数 / 锚点）未定位 | Open |
| `DEC-078` | 感知/测试 | `offball_private_cue_probe::held_scene_at` 靠 `playbooks.clear()` 缩小夹具转绿；“线性战术存在但无图”场景下未可见球转身不影响私有线索的隔离未覆盖 | Open |
| `DEC-079` | 重构/收尾 | B3 残余：`OffenseTargetContext.handoff_error: &Cell<Option<DecisionError>>` 旁路传错未消除；`CourtSlot::new_checked` 在 `execute_pass` 热路径 panic（WASM 下 panic=UB）；WAL 压实在 ack 发送前执行会延迟该批 ack；`config_cache_used_bytes` 为 `spec_bytes × teams` 启发式估算 | Open |

---

## 比赛链索引

按 [BASKETBALL_REALISM_PLAN.md](BASKETBALL_REALISM_PLAN.md) 的 M1–M4 演进里程碑归属所有 Open 项：

| 演进阶段 | 关联的问题与延期项 | 核心收口目标 |
| --- | --- | --- |
| `M1` 物理对抗与控制地基 | `ISS-003` / `ISS-004` / `ISS-007` / `ISS-018` / `ISS-037` | 关闭剩余漏传散球交接时点；落地多点碰框、入射角、Lob 剥离、扣篮放宽、高压失误/`AttemptSteal`、Closeout 制动 |
| `M2` 持球手段、节奏与战术身份 | `ISS-005` / `ISS-006` / `ISS-008` / `ISS-031` / `ISS-032` / `ISS-036` / `DEC-006` / `DEC-030` / `DEC-077` | 落地 `JabStep`/`StepBack`/自主 `PostBackdown`/独立 `Isolation`、`IdleRead` 站定节奏、球队主战战术与动态权重、快攻五级、`zone_2_3` 轮转与末节 WP 完整验收 |
| `M3` 局部感知转正与教练智能化 | `DEC-015` / `DEC-016` / `DEC-027` / `DEC-028` / `DEC-029` / `DEC-031` / `DEC-032` / `DEC-042` / `DEC-047` / `DEC-049` / `DEC-054` / `DEC-056` / `DEC-057` / `DEC-060` / `DEC-063` / `DEC-065` / `DEC-070` / `DEC-078` | 严格局部感知设为默认并清零感知/动作不对称；补全动态轮换、宽窗口暂停 AI、Batch 挑战 AI、热手/定向犯规/威胁场/二次进攻 |
| `M4` 权威投影、观赛体验与服务端 | `ISS-033` / `ISS-034` / `ISS-035` / `DEC-019` / `DEC-035` | 权威公开投影（攻向/发球/控制/终局/终结形态）、半场缩放、终场与差异化特效、关键数据叠层、Web 策略绑定与 wire V3 评估 |
| 门禁、切片与工具链 | `ISS-010` / `DEC-012` / `DEC-014` / `DEC-018` / `DEC-020` / `DEC-021` / `DEC-022` / `DEC-023` / `DEC-024` / `DEC-025` / `DEC-026` / `DEC-034` / `DEC-037` / `DEC-040` / `DEC-043` / `DEC-044` / `DEC-050` / `DEC-055` / `DEC-058` / `DEC-061` / `DEC-064` / `DEC-067` / `DEC-071` / `DEC-076` / `DEC-079` | 完善切片工具批量对比/追溯/重演检验与旁路统计准确度 |

---

## 重点问题说明

### `ISS-003` / `ISS-008`：对抗抢断稀少、`3PA%` / `AST%` 超标与动作库缺失
- **位置**：[`offense.rs`](../crates/hoops-core/src/engine/offense.rs)（`select_pass_kind`、`QUICK_LOOK_MAX_PASS_AGE_TICKS`、`SCREEN_OPEN_BONUS`）、[`pass.rs`](../crates/hoops-core/src/physics/pass.rs)、[`resolve/mod.rs`](../crates/hoops-core/src/resolve/mod.rs)、[`calibrate.rs`](../crates/hoops-audit/src/calibrate.rs)。
- **现状**：干净拦截依赖窄朝向锥和极低基础 hazard（导致单场 ~1 抢断、`TOV% = 6.10%`）；缺主动 `AttemptSteal` 与持球高压失控；缺 `JabStep`/`StepBack` 中距离手段且 `quick_look` 对非纯接投加分过宽（推高 `3PA%` 至 `52.48%`）；`select_pass_kind` 将 `best_lane_d < 0.85 && dist_m >= 7.0` 优先判为 `LOB`（占 29% 传球）。

### `ISS-004` / `ISS-018`：投篮终结、篮圈碰撞与篮板争抢
- **位置**：[`shot_forms.rs`](../crates/hoops-core/src/engine/shot_forms.rs)、[`physics/shot.rs`](../crates/hoops-core/src/physics/shot.rs)、[`engine/physics.rs`](../crates/hoops-core/src/engine/physics.rs)。
- **现状**：离手首拍手-球扫掠已覆盖；但扣篮几何门槛过严（0 扣篮）、`RimOut` 单一瞄向射手侧篮圈边缘产生过多长出界篮板、投篮缺失入射角对有效窗口影响、进攻干扰球与底角弹道同质化未修；飞行中换对位后的防守卡位接手及全路径退防尚未闭环。

### `ISS-005` / `ISS-006` / `ISS-032` / `ISS-036`：战术身份、轮转与教练智能化
- **位置**：[`play_handoff.rs`](../crates/hoops-core/src/engine/play_handoff.rs)、[`defense.rs`](../crates/hoops-core/src/engine/defense.rs)、[`rotation/mod.rs`](../crates/hoops-core/src/rotation/mod.rs)、[`configs/teams/`](../configs/teams/)。
- **现状**：`select_offensive_play` 均匀抽签摊薄球队特色、`play_handoff.rs` 硬编码 `"spread_pnr"`、多数战术未启用 V2 图分支；`zone_2_3` 缺高低位/底角轮转；`mile_high_hub.toml` 顺位 `6` 配置冲突；无球 76.5% 为 `Jog` 缺 `IdleRead` 站定读防；Q4 犯规轮换阈值关闭且由固定时段脚本主导，暂停窗口过窄，Batch 挑战无 AI。

### `DEC-076` / `DEC-077` / `DEC-078`：P1 行为变化与测试转绿的待复核项
- **位置**：[`slice_golden.rs`](../crates/hoops-audit/tests/slice_golden.rs)、[`playbook_responsibility.rs`](../crates/hoops-config/tests/playbook_responsibility.rs)、[`offball_private_cue_probe.rs`](../crates/hoops-core/src/engine/offball_private_cue_probe.rs)。
- **现状**：三项 P1 原红测试都已转绿，但转绿方式均为“改测试”而非“定位根因”：
  - `DEC-076`：切片 Golden 门禁已拆为“冻结夹具格式兼容”与“当前引擎同版本串联等价”两项，不再跨版本焊死 M0 轨迹；这是门禁结构修正，但 12-05 夹具在当前树下 NBA 终态不同、FIBA 止于 190 的篮球逻辑原因仍未逐拍核对，`defensive_three_seconds` 触发次数 1→19 的变化同样未记录来源。`physics_budget` 零分配回归已修复并由严格 `== 0` 断言守住。
  - `DEC-077`：底角角色断言从“3 拍后实际位于两侧”退为“分配锚点在两侧且位置朝锚点移动或已在同侧”。新断言有方向性价值，但未回答“为何 3 拍到不了侧翼”——是移动速度、拍数不足还是锚点选错。
  - `DEC-078`：`held_scene_at` 在 `playbook_graphs.clear()` 之外补了 `playbooks.clear()` 才让严格决策回落到 spacing/Hold；探针因此不再覆盖“线性战术存在但无 V2 图”的真实场景下未可见球转身是否泄露私有线索。
- **收口**：按 [EXECUTION_PROTOCOL.md](EXECUTION_PROTOCOL.md) §4.5，三项均需给出根因后再决定是否接受当前断言；不得以当前绿灯视为已验收。

### `DEC-079`：Batch 3 重构收尾残余
- **位置**：[`offense.rs`](../crates/hoops-core/src/engine/offense.rs)（`OffenseTargetContext.handoff_error`、`execute_pass`）、[`state.rs`](../crates/hoops-core/src/state.rs)（`CourtSlot::new_checked`）、[`wal.rs`](../crates/hoops-server/src/wal.rs)（`compact_wal_locked` 调用时序）、[`routes.rs`](../crates/hoops-server/src/routes.rs)（`config_cache_bytes`）。
- **现状**：
  - 5 元组返回值已换成 `OffenseKinematicTarget`，但 `&Cell<Option<DecisionError>>` 旁路传错只是被挪进上下文 struct 字段，未改为显式 `Result` 通道。
  - `CourtSlot::new_checked` 在 `execute_pass` 热路径对 `owner_slot` / `target_slot` 断言 `< 10`；不变量成立，但在 WASM ABI 下 panic 即 UB，宜改为 `try_from_raw(..).expect()` 带上下文或 `debug_assert!`。
  - WAL 压实在该批 append 的 ack 发送**之前**执行，压实批次会推迟 ack；appends 已 `sync_data` 成功，应先发 ack 再压实。
  - `config_cache_used_bytes` 指标以 `init_spec 字节数 × teams.len()` 启发式估算填充，指标不再为零但数值不代表真实驻留。
- **收口**：B3 对应业务触达时顺手处理；`new_checked` 与 ack 时序为低成本优先项。
