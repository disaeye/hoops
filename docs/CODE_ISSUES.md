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
| `DEC-077` | 统计/Live | 弃权结束的 Live 对局：`GameEnded` 在接受指令时即应用到 `/boxscore`，随后终场帧（仍带计时位）再累加 1 拍，使在场球员 `court_time_ds` 比引擎 `final_court_time_ds` 多 1；批量路径与归档回读均为引擎值（如 592 对 591）。归档无法区分「立即发布」事件，回读采用批量语义 | Open |
| `DEC-078` | Live/回放 | Live 终场发布的 `.hreplay` 把 `verification.state_hash_checkpoints[0]` 写成构造后的 **rolling** hash（`live_actor.rs` 初始快照 `vec![(0, engine.last_hashes.2)]`，WAL 恢复路径同样），而后续每 100 拍记录的是 state hash；`HReplayContainer::replay_standalone` 对 Live 归档在第 0 拍即报 `checkpoint hash mismatch at tick 0`（弃权结束的 Live 对局实测），批量 FullTrace 归档不受影响。自然结束的 Live 归档与 CLI `verify-chain` 是否同样失败未验证；修复应改为 `last_hashes.0` 并考虑已发布归档的兼容 | Open |
| `DEC-076` | 门禁/Golden | 已定性：12-05 夹具由 cdedb3a 之前的引擎录制，与同批提交的 cdedb3a 决策链改动（转换窗口门控、攻向统一、`airborne` 判定）不符——NBA/42 仅主队槽 3 一个球员的 4 个运动字段微偏（4–6 cm），FIBA/7 散球→控制早 19 拍；`defensive_three_seconds` 现为 0/0（19 为在途工作树瞬态）。夹具已不再门禁轨迹，未在 cdedb3a 内逐 hunk 二分 | 已定性 |

---

## 比赛链索引

按 [BASKETBALL_REALISM_PLAN.md](BASKETBALL_REALISM_PLAN.md) 的 M1–M4 演进里程碑归属所有 Open 项：

| 演进阶段 | 关联的问题与延期项 | 核心收口目标 |
| --- | --- | --- |
| `M1` 物理对抗与控制地基 | `ISS-003` / `ISS-004` / `ISS-007` / `ISS-018` / `ISS-037` | 关闭剩余漏传散球交接时点；落地多点碰框、入射角、Lob 剥离、扣篮放宽、高压失误/`AttemptSteal`、Closeout 制动 |
| `M2` 持球手段、节奏与战术身份 | `ISS-005` / `ISS-006` / `ISS-008` / `ISS-031` / `ISS-032` / `ISS-036` / `DEC-006` / `DEC-030` | 落地 `JabStep`/`StepBack`/自主 `PostBackdown`/独立 `Isolation`、`IdleRead` 站定节奏、球队主战战术与动态权重、快攻五级、`zone_2_3` 轮转与末节 WP 完整验收 |
| `M3` 局部感知转正与教练智能化 | `DEC-015` / `DEC-016` / `DEC-027` / `DEC-028` / `DEC-029` / `DEC-031` / `DEC-032` / `DEC-042` / `DEC-047` / `DEC-049` / `DEC-054` / `DEC-056` / `DEC-057` / `DEC-060` / `DEC-063` / `DEC-065` / `DEC-070` | 严格局部感知设为默认并清零感知/动作不对称；补全动态轮换、宽窗口暂停 AI、Batch 挑战 AI、热手/定向犯规/威胁场/二次进攻 |
| `M4` 权威投影、观赛体验与服务端 | `ISS-033` / `ISS-034` / `ISS-035` / `DEC-019` / `DEC-035` / `DEC-077` / `DEC-078` | 权威公开投影（攻向/发球/控制/终局/终结形态）、半场缩放、终场与差异化特效、关键数据叠层、Web 策略绑定与 wire V3 评估 |
| 门禁、切片与工具链 | `ISS-010` / `DEC-012` / `DEC-014` / `DEC-018` / `DEC-020` / `DEC-021` / `DEC-022` / `DEC-023` / `DEC-024` / `DEC-025` / `DEC-026` / `DEC-034` / `DEC-037` / `DEC-040` / `DEC-043` / `DEC-044` / `DEC-050` / `DEC-055` / `DEC-058` / `DEC-061` / `DEC-064` / `DEC-067` / `DEC-071` / `DEC-076` | 完善切片工具批量对比/追溯/重演检验与旁路统计准确度 |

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

### `DEC-076`：冻结切片夹具漂移来源（已定性）
- **位置**：[`slice_golden.rs`](../crates/hoops-audit/tests/slice_golden.rs)（`diag_frozen_fixture_field_mismatch` / `diag_frozen_fixture_end_state_diff` 两个 `#[ignore]` 只读诊断）。
- **结论**：HEAD 的 `nba.hslice` / `fiba.hslice` 文件 mtime 为 2026-12-05 07:11，由 `cdedb3a` 之前的引擎录制；`cdedb3a`（37 个引擎文件：`transition_window_ticks` 门控、攻向统一、`airborne = z > 0.02`、传球飞行拍数）与标为“重录”的 `2ed4515` 在 2026-12-07 同批提交，夹具并未重新录制。用当前引擎重放：
  - NBA/42：回合边界 16–64、stop_reason、日记条目与事件数一致。tick 65 对全部 30 个 roster 位的选定运动字段、动作状态及球的位置逐项比较，仅主队 roster 3 的位置（4–6 cm）与速度向量不同；这不是对整个检查点或所有篮球逻辑字段的比较。
  - FIBA/7：回合在 190 拍结束而夹具为 209 拍，投篮/三分出手统计相同——散球→建立控制的解决速度快了 19 拍，属 `cdedb3a` 中散球/`airborne`/攻向相关改动。
  - `defensive_three_seconds`：当前两场种子为 0/0；账本原记的 19 次是在途工作树上的瞬态观测，从未提交；单元判例证明规则在构造条件下仍触发。
- **残余**：FIBA 19 拍差异未在 `cdedb3a` 内逐 hunk 二分；因夹具已改为只校验格式兼容、不再门禁轨迹，该二分无门禁价值，留待 M1 散球/篮板迭代触达时顺手核对。
