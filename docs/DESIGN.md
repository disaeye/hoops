# Hoops 架构设计文档

本文档只记录**代码与类型无法直接表达的架构原则、领域口径与演进主线**；具体的 Wire 字节布局、常量计数、模块隔离与协议穷举约束均由编译器和自动化测试直接守卫，不在文档中重复抄写。

## 1. 核心目标与工程原则

- **世界构建而非比赛导演**：**Hoops 不负责导演一场篮球比赛，而是负责构建一个能够自然产生篮球比赛的世界。**引擎硬编码物理规律与篮球规则，教练提供共享战术意图，球员依据有限认知、自身能力与持续变化的环境自主决策；所有具体攻防行为、战术配合、比赛过程与最终结果均由交互自然涌现。
- **确定性仿真内核**：`hoops-core` 是纯确定性内核，相同配置、随机种子与输入指令必须产生逐位一致的轨迹、状态哈希与结果；内核严禁访问系统时钟或隐式 I/O。
- **单一事实源**：可机械验证的不变量一律沉淀为 Rust 类型、编译期穷举检查或 `architecture_boundaries.rs` 门禁测试，避免文档与代码漂移。
- **零旧路径债**：决策系统、协议层与前后端数据契约均维持单一主路径，不保留向后兼容的废弃分支或影子类；去编排演进遵循渐进式 Strangler 替换，每引入涌现行为必须同步删除旧脚本。

## 2. 四层约束分层（L4 → L1）

仿真引擎严格按从高层意图到底层物理的约束顺序组织，**上层只提出意图，下层拥有物理与规则否决权**：

1. **L4 教练与球队战术层**（`engine/l4_coach/`，含 `play_orchestration.rs` 战术编排、`coach_decisions.rs`、`rotation.rs`、`play_handoff.rs`）：决定进攻战术调用与推进编排、防守轮转/协防体系、暂停与人员轮换意图。
2. **L3 球员认知与决策层**（`engine/l3_cognition/`，含 `offense_{kinematics,scoring,possession,shooting}.rs`、`offball_intent.rs`、`defense_intent.rs`）：在有限信息与场上局势下，生成持球、无球与防守反应决策，并将进攻运动学、得分评估、球权处理与投篮选择拆分为独立子模块。
3. **L2 篮球动作与规则裁决层**（`engine/l2_rules/`，含 `inbound.rs`、`free_throws.rs`、`shot_flight.rs`、`rebound.rs`、`pass_flight.rs`、`contact_rules.rs`、`rules_commit.rs`）：独立规则引擎依据 NBA / FIBA 规则裁决犯规、违例、发球、罚球、投篮飞行、篮板、传球飞行与球权切换，并提交权威比赛事件。
4. **L1 连续物理与空间约束层**（`engine/l1_physics/`，含 `shot_hand.rs`、`kinematics.rs`、`physics.rs`、`screens.rs`）：负责连续碰撞检测、运动学边界、投篮手部发力与空间占位，保证任何动作都服从物理可行性。

## 3. 统一决策层与多协议模型接入

### `PlayerHarness + DecisionPolicy` 与单一 `DecisionProvider` 接口
所有篮球决策统一收口到 `crates/hoops-core/src/decision.rs`（底层确定性执行钩子隔离在 `execution_hooks.rs`）的 `DecisionProvider` trait 与 `DecisionRouter`，不另造平行概念；球员侧统一建模为 **`PlayerHarness`（有限感知 / 信念与局内记忆 / 机会识别 / 意图维持 / 运动控制）+ `DecisionPolicy`（默认内置 0-alloc 确定性效用计算快路径，可选经 `DecisionRouter` 挂载外部模型或回放磁带）**：

- **内置启发式**（`CodeDecisionProvider`）、**外部 AI/LLM 模型**（`hoops-server` 中的 `ModelDecisionProvider`）与**确定性回放磁带**（`ReplayTapeDecisionProvider`）实现完全相同的 `DecisionInput` → `DecisionOutput` 契约，可按球队（主/客）和决策域细粒度路由。
- 当前覆盖 8 个全主体决策域：球员层（`OnBallDecision`、`OffBallDecision`、`DefensiveDecision`）、教练层（`PlayCall`、`DefenseScheme`、`Substitution`、`GameManagement`）与裁判层（`RefereeCall`）。
- **异步认知节拍与 `PDC1` 检查点持久化**：L3 意图决策与 L1 10Hz 物理执行分离。每名球员拥有赛前固化的个体认知边界 `[t_min, t_max]`（纯生理/认知极限，与状态和角色无关），实际重评间隔由实时状态与当前角色投入度作为偏移量叠加在基准值上并在自身包络内截断；严禁按持球/无球/防守硬编码全局固定周期。每名球员的异步决策时钟 `PlayerDecisionClock` 通过检查点 TLV 扩展段 `PDC1`（位于 `SRP1` 之后、`INT1` 之前，向后兼容缺省旧快照）序列化，保证任意拍中断/恢复后的决策节拍与状态哈希逐位一致。
- **合法性与隔离边界**：引擎先生成并过滤 `legal_actions` 供决策方选择；发往外部模型前必须经由 `sanitized_for_model()` 剥离内部 `heuristic_score`，防止模型依赖或泄露内置启发式打分；模型返回非法动作或超时出错时，引擎无痛回退至内置启发式，保证 5v5 比赛状态与确定性不被破坏。

### 多协议模型网关（`crates/hoops-server/src/llm.rs`）
`hoops-server` 承担所有网络 I/O、模型配置持久化与协议适配，支持 6 种协议：`systemone`、`openai`、`openai_decisions`、`gemini`、`anthropic`、`openai_compatible`。`domain_guidance(DecisionKind)` 采用无通配符的穷举匹配，确保未来每新增一个决策域时，编译器都会强制要求同步补齐模型提示词与脱敏测试。

## 4. 核心领域口径：球权三视角分离

为避免规则裁决、确定性切片与数据统计互相污染，系统严格区分三种球权口径：

- **规则控制与重启（A）**：规则引擎明确区分“实际控球”与“获准发球资格”，按 NBA / FIBA 规则处理拨球、罚球序列、技犯保留球权与节末恢复。
- **确定性重演切片（B）**：切片边界只依据已提交的换权、节末或终局事实，且只在整拍结束的 `ReadyForPreTick` 或 `GameFinished` 切分，不受统计算法或事后分数修订影响。
- **统计回合投影（C）**：`PossessionJournal` 只读消费已提交事件与修订记录，独立完成进攻篮板延续、短暂易手合并与统计分母计算，绝不反写历史切片。

## 5. 工作区职责与自动化门禁

| 模块 | 职责 |
| --- | --- |
| `hoops-spec` | 独立的规范与共享数据结构定义 |
| `hoops-core` | 纯确定性物理、规则、战术、状态机与统一决策内核 |
| `hoops-config` | 规则集、球队、战术板与配置加载校验 |
| `hoops-output` | 公开/调试帧、侧车编码与 Zstd 归档输出 |
| `hoops-audit` | 比赛过程审计与统计核验 |
| `hoops-server` | HTTP/WebSocket 服务、多协议模型网关与静态托管 `viewer/` |
| `hoops-cli` | 离线仿真与批处理命令行入口 |

核心架构不变量由 `crates/hoops-core/tests/architecture_boundaries.rs`（16 项门禁测试，涵盖 `guard1`–`guard8`，含四层目录与 L1/L2 决策隔离：领域与 Wire 解耦、投篮生命周期写入白名单、零时钟/I/O 确定性、冻结 Wire 常量计数、零 legacy 符号、模型观测脱敏、决策域穷举路由隔离）与 `scripts/verify_docs.mjs` 自动守护。

## 6. 当前演进主线（未完成项）

围绕 **Emergence v2 去编排演进**（详审计与 4 切片 Strangler 路线图见 [Emergence v2 架构审计](mechanisms/emergence_v2_audit.md)）与 **v29 优势因果闭环**（优势创造 → 识别 → 扩大 → 传导 → 兑现），后续架构重点集中在六个结构性方向：

1. 将物理间距（`physical_clearance`）、导航间距（`navigation_clearance`）与战术间距（`tactical_spacing`）彻底解耦；
2. 对齐决策期 EPV/WP 预期估值与执行期真实结算语义；
3. 补全投篮完整动力链（`GroundPrep` → `AirRise` → `Release`）及出手前减速约束；
4. 将掩护建模为攻防双方的优势博弈而非静态触发器；
5. 通过 `PlayerHarness`（有限视野信念、局内记忆与统一 `ActiveIntent`）逐步替换伪运动、剧本强阶段驱动与弱侧协防硬阈值；
6. 完善真实防守运动学限制与球员有限认知建模。
