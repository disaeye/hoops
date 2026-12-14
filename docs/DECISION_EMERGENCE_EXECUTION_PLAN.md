# 决策涌现工程——完整执行计划

> 本计划把 [`BASKETBALL_DECISION_EMERGENCE.md`](BASKETBALL_DECISION_EMERGENCE.md) 的全部要求整理成**按依赖排序、逐项可验收**的工程队列。设计文件是目标合同；本文件是施工顺序和状态账本，不取代设计，不把计划项伪装成已实现。
>
> 当前基线：源码树 `1d96ecd` 加未提交工作树改动。基线只用于定位；每轮实验须记录实际 tree/diff hash、Spec/config hash、ruleset、阵容、seed、feature/runtime switch 和样本分母。不可声称当前代码就是设计文档引用的 `d498045`。

## 执行纪律

1. **按 Wave 严格顺序推进。** 可并行的是无共享前置依赖的文档/只读证据工作；不准跨越 G0/G1 gate 做依赖功能。
2. 每个 item 状态仅用 `NOT STARTED / IN PROGRESS / PASS / PARTIAL / FAIL / INCONCLUSIVE / BLOCKED / BASELINE FAILURE`，并附证据。缺样本是 `INCONCLUSIVE`，不是 PASS。
3. G0 规则、安全、ABI/wire/checkpoint/replay 或 CCD 硬门失败，阻断依赖工作；G1 调用来源/信息边界失败，阻断该条路径；G2 行为证据不足只允许开展无依赖诊断；G3 缺失阻断普适性/真实性声明。
4. 一次只改一个行为因子。先冻结 immediate predecessor、反事实、分母和效应指标；不得为了指定动作/汇总比例添加 bonus。
5. 不改写/消费预测用真实 RNG，不让预测改权威状态；不把未来 release/裁判/对手私有意图泄漏给决策端。
6. **不能因用户要求“不停”而绕过安全门。** 阻断时继续能独立开展的 fixture、审计、文档和兼容工作，记录阻断原因，不合并风险因素。

## 0. 当前树快照与共用门禁

| 项 | 交付/验收 | 状态 |
|---|---|---|
| 0.a 执行清单 | 本文件覆盖设计 §1–16、A–G、v29 修正、反事实与停止条件；每个实现项有可验证 contract | PASS（计划已整理；源项目未因此完成） |
| 0.b 每次变更完整性 | `cargo fmt --all -- --check`；相关 package tests；`git diff --check`；`node scripts/verify_docs.mjs`；变更文件诊断。记录 warning、未确认诊断和完整命令 | IN PROGRESS（逐轮执行；LSP 曾有 no-server/inconclusive，不能说全绿） |
| 0.c 状态账本/链接 | 本文件同步导航，状态不得比实际证据乐观 | IN PROGRESS |
| 0.d 估值项账本 | Enumerate `score_regular_epv_actions`、`score_endgame_wp_actions`、政策 selector、legacy compat、执行器中每一项偏置；记录名字、观测、来源、单位、有效 horizon、适用人群、叠加项、证据、消融开关 | NOT STARTED |

## Wave 1 — Step 0.1：可复盘、零扰动的只读因果探针

**依赖：无。退出条件满足前不依赖其结果做行为调参。** Probe 必须 default-off，编译 feature 与 runtime guard 分离，不进入状态/wire/hash/决策/RNG。

| ID | 工作和验收 | 状态/已知证据 |
|---|---|---|
| 1.1 | 按真实 `step_live_ball` 顺序区分 `DecisionEntry / PreMovement / PostCCD / Stage8`、tick/possession/slot/movement pass；特殊提前返回标示缺样本而不伪造 | PARTIAL：存在 movement/screen/tick 记录；全部决策阶段覆盖未证明 |
| 1.2 | 决策账本：每个请求记录法定候选、移除原因、可执行性/原因、每项价值来源/单位/horizon、policy/profile、proposal、校验拒绝/弃权、accept、commitment expiry、执行起止/中断/结果、RNG purpose/count | PARTIAL：新增 accepted OnBallAction 候选分数/提议/接受样本；不含完整撤回/拒绝/所有决策点；无 value component itemization |
| 1.3 | movement 链：target source、target separation 前后、local avoidance peer/distance/radius/vector、collab edge/task、累计调整/边界与 paint clamp 后 target、steering、brake、body contact、真实 CCD p0/p1/TOI/writeback | PARTIAL：局部避让含 pair push 与最终 adjusted target；来源、方向归因及全运动链仍缺项 |
| 1.4 | Screen/shot 链：当前 pair 与 roster/possession、ready/contact/used、candidate score，commit、GroundPrep、pre/post takeoff、release；决策/释放 form 与差异理由 | PARTIAL：多阶段样本有；form provenance/决策—释放变化原因有待闭环 |
| 1.5 | 工具 fixture：2–3 个手工已知场景能沿目标→避让→steering→CCD→权威状态解释；所声称 cohort 非空；低频样本用构造 fixture，不强求比赛随机出现 | PARTIAL |
| 1.6 | 全场 OFF/ON 同 Spec/seed，逐拍比较 full GameState、EngineIntentState、清零前 RNG、events、state/event/rolling hashes、frames、debug frames、audit、Sidecar、commands、终场 BoxScore/end reason；分叉首拍 fail fast，不能强共用分叉后的随机事件 | PARTIAL：seed 33 完赛比较最终状态/意图、逐拍 hashes、outputs/events/audit/sidecars/commands/terminal 相等；未比逐拍 full state/intent、RNG；仅单配置单种子。必须补 1.6 后才能声称 gate complete |
| 1.7 | 同场景定向对照 E2c local avoidance：从 valid SliceCheckpoint 分支 on/off，核对同一 pair 的协作目标向量与避让前后最终目标；screen-brush/DHO 可复现；报告分母/方向，任何结论都不自动授权行为修改 | NOT STARTED |

## Wave 2 — A1/A2：配置、codec、checkpoint/replay G0

**依赖：Wave 1 工具无需完整全场 gate；但一旦改兼容面必须独立闭合该 G0。**

| ID | 工作和验收 | 状态/已知证据 |
|---|---|---|
| 2.1 A1 | SKC1 尾缀配置/编码；嵌套 ReplayManifest：非标签/不足 4 字节恢复位置/None，命中完整标签后版本和载荷截断拒绝；外层继续读取 commands/verification；standalone 入口负责 EOF | PARTIAL PASS：当前已改 SKC reader短/非标签行为并加短标签/有效载荷截断测试；新增有/无 SKC1 ReplayManifest 集成测试；完整黄金与归档矩阵仍缺 |
| 2.2 A1 | 配置 JSON 校验、config hash 不变性、standalone roundtrip、manifest roundtrip、已有 V1/V2/unknown suffix 与 golden bytes | PARTIAL：局部 tests 存在，未执行整矩阵 |
| 2.3 A2 SHL2 | 活跃 SHL 必须 pending/owner/shooter 一致；legacy 无 SHL pending-release 按历史 countdown 兼容，不做不存在 identity 检验；有序扩展拒绝乱序/重复/非法 presence | PARTIAL：现有聚焦测试；需审计所有入口与 legacy restore/countdown |
| 2.4 A2 trait/hash | 若去掉 `CanonicalLeBytes`，同时迁移 read/write 与公开 strict decode；production state hash 入口限制或测守卫；run_stage8 热路径使用同 canonical/hash 底层实现且先 validate | NOT VERIFIED：不得宣称闭环 |
| 2.5 Slice v5 | 分清 decode legacy raw payload byte comparison 与 new canonical/fallible write；v5 历史无 SRP1 屏幕 ticks 能恢复但不得按规范内存态写回；capture 前校验；核心只用 fallible writer | PARTIAL：修 legacy checkpoint 的 SRP1 extension presence；v5 raw-byte golden/restore/next-tick 迁移 matrix 未跑 |
| 2.6 全兼容矩阵 | V1/V2 fallback × extension variants × malformed/truncated/unknown/order × public integration read/write × golden HSC/HSlice × restore/hash continuation/replay；记录每格命令与结果 | NOT RUN。Focused tests 不替代矩阵 |

## Wave 3 — B：投篮 C&S / ShotForm / release 语义闭环（估值-only）

**准入：对应 A2 生命周期/读写子集 G0 闭合。不得改真实 release 权威、RNG、规则、候选 mask、动作执行器或 wire。**

| ID | 工作和验收 | 状态/证据 |
|---|---|---|
| 3.1 输入类型 | immutable estimate context 明示 `origin`、`state_time`、位置/高度/朝向来源、分类 form 与来源、C&S eligibility/source、clock snapshot、contest/fatigue/rhythm/assist/clutch provenance、风险 horizon；不进 authority/wire/checkpoint | PARTIAL：已有 `EpvShotContext` origin/evaluation_time、shot clock、risk horizon 和一致性断言；尚缺全部字段来源合同 |
| 3.2 handler | 立即 shot、windup、直接接球准备好/未准备好、非直接 catch；同一唯一 C&S资格来源贯穿 pending 到 release；release 以实际状态重算 | PARTIAL：持球资格和 pending C&S 存在，需源到汇测试 |
| 3.3 DriveFinish | 固定是非 C&S；名义 corridor endpoint 必须明确标 approximate、几何/形式假设、风险/horizon；不得说成执行路线或实际释放 | PARTIAL：当前 API 明确 approximate；缺端点与执行器静态对照误差/门禁报告 |
| 3.4 projected receiver EPV/WP | 单独标明接球即投假设；仅具备合法状态才可 C&S；分别声明接球准备、飞行钟、调整时间及拦截/失手风险；WP/EPV 各守其 horizon | PARTIAL：EPV receiver 避免臆测 C&S；WP当前脚步近似；来源和风险 matrix 缺 |
| 3.5 调用点闭环 | 列举普通 Shoot EPV、DriveFinish、receiver EPV、WP handler Shoot/Drive、WP receiver、actual release；每条测试 origin/C&S/form/time/clock/risk source；未知调用不得静默默认 | NOT RUN |
| 3.6 语义差分 | 固定其他输入，仅切 C&S、form；覆盖 jumper/floater/layup/dunk，3/2分边界、弱手；证明参数传给 ShotEvalInputs 并找不到 silent default；legal mask 不变 | NOT RUN |
| 3.7 behavior/zero drift | 固定 Spec/seed/Rn，shots kinematics None，普通与 probe 构建；报告候选分值/接受/执行、合法集、release/RNG/规则/checkpoint；estimate 与 actual release 不要求概率相等 | NOT RUN |

## Wave 4 — C/D：投篮准备运动和 takeoff 估值

**依赖：B 语义 G1 完成；R1 必须显式 `shot_kinematics=None`。C 与 D 分开实验。**

| ID | 工作和验收 | 状态 |
|---|---|---|
| 4.1 C None 零漂移 | 对 GroundPrep owner 同 fixture、`shot_kinematics=None`，运动写入相对立即前版本逐字段 bit-equal | PARTIAL： helper tests 有，缺配对 fixture gate |
| 4.2 C configured no-contact | 唯一 GroundPrep owner，按真实 helper 入参/自由空间运动验证制动与 rim bearing 转向；合法 tunables，不把范围端点称真实校准 | PARTIAL：纯 helper tests，无真实执行链专题记录 |
| 4.3 C contact/CCD | helper pre/post、接触 mechanics、CCD entry/exit、最终状态分开记录；CCD 可改写最终结果，报告每 cohort n | NOT RUN |
| 4.4 D takeoff anchor | GroundPrep→AirRise 权威转换唯一锚点，严格匹配步序；snapshot 只供估值，release 仍重算 actual | PARTIAL：已有 takeoff snapshot plumbing；全路径时间戳门禁未做 |
| 4.5 D cohorts | jumper/floater/layup/dunk、立即投篮、C&S/非 C&S 分组 n、速度/朝向/form 分布、估值与释放误差；低频空 cohort 报不足 | NOT RUN |
| 4.6 D imbalance | feature on/off 单因子、`None` 精确旧路径、shot evaluation / actual resolution 不串线、规则/RNG/wire/checkpoint 守卫 | PARTIAL：配置和 unit paths 有，paired behavior/effect/error 报告缺 |

## Wave 5 — E1 硬熔断，然后 E2a/b/c 单因素

| ID | 工作和 gate | 状态 |
|---|---|---|
| 5.1 E1 parser | CCD 实际 p0/p1/τ、TOI、wall crossing、zero-duration depenetration、active teammate pair；每线段解析最小距离；静态注入从 depenetration 后起审；不得以平均值抵 breach | 文档记 scoped PASS；当前 turn 未复跑 |
| 5.2 E1 full-game | threshold 1mm、fail-fast；seed 33/34/35 全赛逐拍捕获真实 segments；任一有效 breach stop，不放宽容差、不顺便修物理 | 历史 scoped PASS；依赖任何 E2 修改必须重跑 |
| 5.3 E2a | 只改协作 pair target-level relaxation；发球语义不变；配对 predecessor、有效 pair/目标差/位移和 E1 gate | 已有实验开关/tests；本轮未核验完整 gate |
| 5.4 E2b | 只改速度级分离边；活球与发球双调用，边对称且任务/角色约束明确；配对 predecessor/E1 gate | 已有实现/tests；本轮未核验完整 gate |
| 5.5 E2c | 默认不改 local avoidance。先用 1.7 同检查点 screen brush/DHO 反事实证明最终 target 被推离 accepted task direction，再单独提出修改 | 有 trigger 统计，未证实目标方向效应；因此不改 |

## Wave 6 — F/G：OS H1、SRP1 与等待价值

| ID | 工作和 gate | 状态 |
|---|---|---|
| 6.1 F OSH1 | 仅自由空间站位锁定；不得混入 spacing/等待/bonus 因子；当前阶段/role/possession 约束、slice roundtrip、单因素位置/行为对照 | 已实现部分路径；完整因果 A/B 未跑 |
| 6.2 G pair/time | 验证 pair 在真实时序/phase commit 后再确认；失效 owner/screen pair 不能带到决策；提前返回路径不得假定观测发生 | PARTIAL：pair binding 存在，完整时序样本缺 |
| 6.3 G risk windows | `epv_hold` 风险项与 conditional continuation 分开；wait interval [0, Δt] steal/foul 只算一次；post-wait clock 同一 horizon；WP fallback 用同钟/同 horizon，防双计 | helper已有互斥风险设计；全局调用点核对待完成 |
| 6.4 G causal metrics | 有效 pair 数/占比、ready 分布/转2、borrow/reject/cancel/unexecuted、wait与实际时长、wait→Drive/Pass、screen兑现率、时钟/steal/foul/TOV、动作价值变化与 WP horizon | NOT RUN |
| 6.5 G behavior A/B | 仅 G 各自即刻 predecessor；配对有效 slices、Hold/Drive/Pass/Shoot候选与响应，样本不足记 inconclusive | NOT RUN |

## Wave 7 — Decision accounting、信息边界、团队任务

| ID | 工作和 gate | 状态 |
|---|---|---|
| 7.1 reward item ledger | 每个 EPV/WP 估值项唯一命名、观测、单位/horizon、能力/教练来源；查重 screen/drive/play phase 项；单一 bonus group 消融 | NOT STARTED |
| 7.2 legality/feasibility/choice split | 资格只由规则/状态；feasibility 由可执行模型；偏好只影响合法可行候选排序。逐状态对比 mask；不得将风格偏好伪装为 legality | PARTIAL：候选接口存在；完整路径盘点缺 |
| 7.3 commitment/task lifecycle | task 提供 actor/receiver、preconditions、可观察 cue、allowed responses、deadline、cancel reason；复用现有 commitments，不复制第二套状态机 | PARTIAL：follow-play/hold/move commitments 有；通用任务账本未形成 |
| 7.4 perception contract | 默认/注册策略每个 decision point 只用被授权信息；source/freshness/uncertainty；不得读取隐藏 opponent intent/未来；严格/legacy 信息差记录 | PARTIAL：strict private-cue tests；默认 heuristic 仍 LegacyCompat |
| 7.5 47 point boundary | 所有 policy entry 扰动对方私有计划/隐藏 receiver 时己方 observation/request 保持不变；逐点 contract fixture | NOT RUN |
| 7.6 defense response | 方案只定义 responsibility，执行/距离/反应时延有限；Drop→Switch、射手能力、弱侧协防、朝向干预不强制动作 | PARTIAL：有 coverage/defense coordination；没有所需反事实矩阵 |

## Wave 8 — 基准冻结、反事实 anchor、reachability 准入

| ID | 工作和 gate | 状态 |
|---|---|---|
| 8.1 Baseline taxonomy | R0 `d498045` archive only；R1=Phase B post + kinematics None；Rn immediate predecessor；Rfull 总效果；记录 tree/spec/config/team/seed/feature/matching/filter/denominator | NOT FROZEN |
| 8.2 5–8 valid slice anchors | 正常 `SliceCheckpointV3` capture；覆盖未 ready screen、Drop、Switch、小防大、weakside help+corner、closeout、急停、遮挡/开放 pass line；不是手拼 authority fields | NOT CREATED |
| 8.3 each-anchor contract | lineup/owner/game+shot clock/policy/profile/observation source/verification tick；单因素干预；预登记预期分布方向与合理失败区域 | NOT STARTED |
| 8.4 four-way projection validation | closeout / C&S / drive / screen-navigation 分桶估计时间与真实执行误差；误差不可接受先修执行/模型，不接 decision policy | NOT STARTED |

## Wave 9 — action projection/reachability 实现准入（前序过门才允许）

| ID | 工作和 gate | 状态 |
|---|---|---|
| 9.1 pure read-only predictor | 不写 authority、不耗 RNG；输入仅球员观测、可公开状态、能力、教练约束；输出带 provenance/uncertainty/time；规则拒绝留在 legality | NOT STARTED |
| 9.2 shared execution semantics | Shoot C&S/form/clock；Drive prepare/route/target/velocity 对执行器轨迹；Pass receiver preparation/flight/interception/catch loss；估计与实际未来差异保留为 error，不偷看 future | NOT STARTED |
| 9.3 action projection record | feasibility/reason、prepare+execute+recovery、outcome distribution、规则/转移风险、post state/horizon；决策值来自同语义 | NOT STARTED |
| 9.4 deterministic focused tests | 不同球员能力/速度/方向/疲劳/防守位置导致可解释预测变化；预测无 authority/RNG side effects；负例不可执行 | NOT STARTED |
| 9.5 policy integration | 候选资格与选择分离；先 side-by-side shadow scoring，不切 policy；所有 bonus 先 trace/消融，确认没有双计后另开独立实验 | NOT STARTED |

## Wave 10 — G3 预注册校准与真实性结论

| ID | 工作和 gate | 状态 |
|---|---|---|
| 10.1 sample plan | 多队/多风格/多 seed、按阶段和场景分层；固定样本框、停止规则、seed、held-out split 与区间方法；不可边看结果边加样本到显著 | NOT REGISTERED |
| 10.2 mechanism outcomes | 约束、过程、结果、因果四层指标；n/分母/分位数/筛选条件/未实现案例；比较动作分布、执行误差、open window、defense recovery、TOV/foul/shot quality | NOT RUN |
| 10.3 counterfactual direction | Drop→Switch/射手能力/掩护距离/扑防朝向/弱侧协防/疲劳各仅改单因子；应改变合理分布，不强制固定动作 | NOT RUN |
| 10.4 held-out report | Rn paired effect + intervals + adverse cohorts + random-result separation；不改变 RNG 顺序；只有 held-out、多队结果允许普适性声明 | NOT RUN |

## 设计完整目录与执行对应关系

- §1–5 架构/非硬编码合同：Wave 3、7、9。
- §6 工程 A/B/C、v29 B 详细合同：Wave 1–5。
- §7 A1/A2/SKC1/SHL/Slice-v5：Wave 2。
- §8 EPV Hold 风险双计：Wave 6.3。
- §9 决策账本/项账本/候选分层/有限预测：Wave 1.2、7.1–7.4、9。
- §10 R0/R1/Rn/Rfull：Wave 8.1。
- §11 第 1/2/3 批：Wave 1–9，严格依赖顺序。
- §12/12.1–12.5 G0–G3、冲突裁定、项目门槛现实性：执行纪律 + 各项 gate；STOP 即冻结行为变化。
- §13 真实性指标/反事实方向：Wave 10.2–10.3。
- §14 反对的快速修复：所有波次禁项，review 时逐条检查。
- §15 文档维护：每轮更新 `DECISION_EMERGENCE_IMPLEMENTATION_STATUS.md`、`README.md`、必要时 `CODE_ISSUES.md`/`TESTING.md`；不可在设计提案内伪写为已完成。
- §16 当前可执行建议：依次 Wave 1 → 2 → 3–4 → 5 E1→E2 → 6 → 8 anchor → 9 → 10；只读工作可在不触碰依赖面的前提下并行。

## 当前队列快照

- 本轮已有代码与证据：探针局部决策样本、局部避让最终目标、seed 33 单场 ON/OFF 输出/哈希/终态比较、SKC1 nested 部分测试、SRP1 legacy checkpoint correction、EPV shot provenance metadata、EPV screen-wait drive clock rebase。
- 当前可宣称：局部单测/专项兼容 tests 通过；1 个 configured seed 的部分全场 probe 等价；3-seed ON-only avoidance 描述样本。
- 当前不可宣称：Step 0.1 完整全维 gate、A1/A2 完整兼容矩阵、B/C/D 完成、E1 本树重跑、E2/F/G 因果效果、reachability 已验证、全项目完成。
- **下一项必须做**：Wave 1.6 完整 seed 33 全场逐拍比较 full state/intent/清零前 RNG，再加入预注册 seeds/configs；其后回到 Wave 2–4 按序闭门禁。任何 gate 失败都记录而不绕行。
