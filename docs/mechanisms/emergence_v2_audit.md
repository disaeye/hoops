# Emergence v2 全量重构架构说明

> 本文档记录 Hoops 仿真引擎 L3 球员认知层与 L4 教练层的全量重构架构、模块边界与验证门禁（替代历史增量迁移审计稿）。

---

## 1. 重构目标与核心边界

Hoops 采用**四层严格分层**架构：

- **L1 物理层**（`crates/hoops-core/src/engine/l1_physics/`、`physics/`）：重力、惯性、碰撞、加速度、制动、球体飞行与 0 堆分配热路径（`physics_budget` 全 `allocations=0`）。L1 彻底移除 `0.40/0.55` `defense_intent` 双轨坐标混合，仅消费每个球员唯一的 `MotorCommand` 并施加真实动力学与 3 秒区规则安全边界。
- **L2 规则与结算层**（`crates/hoops-core/src/engine/l2_rules/`、`resolve/`、`rules/`）：走步、三秒、24 秒、出界、犯规、投篮命中概率、篮板结算、传球拦截与物理掩护接触审计。
- **L3 统一认知引擎**（`crates/hoops-core/src/engine/l3_cognition/`）：全量重建，彻底删除全部 10 个旧编排文件及 `0.35 * legacy + 0.65 * offball_intent` 双轨混合、`OSH1` 势场补丁、`sin(phase)` 周期伪波动、13 点势场跳点、跨队越权写 `xout_rotator_slot`、中央上帝视角 `Low-Man/Sink` 指派、`exit_fallback_ds` 阶段强推计时器、`SWITCH_ISO_EPV_BONUS` / `SCREEN_OPEN_BONUS`、`set_play_rhythm` 拖延系数。
- **L4 教练层**（`crates/hoops-core/src/engine/l4_coach/`）：降级为提供己方 **`CoachIntent`** 战略先验（空间倾向、掩护倾向、节奏倾向、主攻核心倾向、护框优先级、挡拆应对原则、外线施压原则），引导球员效用权衡，不再强制推送阶段或硬控坐标。

---

## 2. L3 统一认知引擎（6 模块，热路径 0 堆分配）

架构范式：**`球员 = PlayerHarness（有状态外壳）+ DecisionPolicy（默认内置 0-alloc 效用快路径，可选 DecisionRouter 外部钩子）`**。

| 模块 | 文件路径 | 核心职责 |
|---|---|---|
| **外壳与状态** | `crates/hoops-core/src/engine/l3_cognition/harness.rs` | 定义定长 `Copy` 栈结构体 `PlayerHarness`（引擎持有 `[PlayerHarness; 10]`）：`WorldBelief`（10 人位置/速度/朝向/新鲜度 `staleness_ticks`/可见性 + `BallBelief`）、跨回合 EMA `GameMemory`、全队统一持续意图 `ActiveIntent`（23 种持球/无球/防守意图，含 `commit_ticks` 与切换迟滞）、单一运动输出 `MotorCommand`。纳入 `HSC3` `PLH1` TLV 与 `EngineCheckpointSnapshotV2` 序列化。 |
| **有限感知** | `crates/hoops-core/src/engine/l3_cognition/perception.rs` | 每拍基于身体朝向视野锥、距离、遮挡与 `PassVision`/`HelpDefenseIq` 更新 10 人 `WorldBelief`；不可见目标按速度外推且 `staleness_ticks` 递增。严格遵守公开信息边界，绝不读取对手私有剧本配置，仅从公开物理运动更新 `GameMemory`。 |
| **机会识别** | `crates/hoops-core/src/engine/l3_cognition/affordance.rs` | 从个体 `WorldBelief` + `GameMemory` + 己方 `CoachIntent` 识别固定栈容量 `AffordanceSet`（0 堆分配）：持球（`Shoot`/`Drive`/`Pass`/`PostUp`/`CallScreen`/`Hold`）、无球（`Cut`/`PopOut`/`SetScreen`/`Relocate`/`CrashBoard`/`TransitionBack`/`HoldSpace`）、防守（`GuardBall`/`ContestShot`/`HelpRim`/`StuntRecover`/`RotateCloseout`/`SwitchAssign`/`FightOverScreen`/`GoUnderScreen`/`BoxOut`/`DenyPass`）。 |
| **效用策略** | `crates/hoops-core/src/engine/l3_cognition/policy.rs` | 默认内置确定性 0-alloc 效用快路径：综合预期收益、空间价值、己方 `CoachIntent` 匹配度、个人属性与 `GameMemory` 先验及风险代价，结合意图迟滞与前提失效即时中断选出 `ActiveIntent`。仅当挂载非默认外部 `DecisionProvider` 时通过 `DecisionRouter` 桥接。 |
| **运动转译** | `crates/hoops-core/src/engine/l3_cognition/motor.rs` | 将每位球员唯一的 `ActiveIntent` 转译为受 L1 约束的 `MotorCommand`，并调用既有 L2 投篮/传球/突破/假动作/掩护提交接口形成物理与规则闭环。 |
| **主入口** | `crates/hoops-core/src/engine/l3_cognition/mod.rs` | 暴露统一入口供 `engine/mod.rs` 每拍驱动全部 10 名球员执行 `Perception -> Affordance -> Policy -> Motor`。 |

---

## 3. 检查点与协议兼容

- **`HSC3`（`SliceCheckpointV3`）**：新增可选 `PLH1` TLV（固定 10 个 `PlayerHarness` 确定性小端编码），保证切片恢复 100% 位级一致。
- **`DecisionRouter` / `DecisionProvider`**：保持全部 8 类 `DecisionKind` 外部协议零破坏；默认路径 0 堆分配。

---

## 4. 验收门禁

- **热路径 0 分配**：`CARGO_INCREMENTAL=0 cargo test -p hoops-core --release --test physics_budget -- --nocapture`（4/4，全 `allocations=0`）。
- **架构与确定性门禁**：`architecture_boundaries`、`slice_checkpoint`、`m0_core`、`m1_fsm_physics`、`shot_lifecycle`、`hoops-core --lib`、`hoops-config`。
- **G2 反事实涌现套件**：`crates/hoops-core/tests/emergence_v2_counterfactuals.rs`（验证无球无 `sin` 抖动与失位空切、1v1 射手重力、2v2 挡拆自然涌现、3v3 弱侧协防分化与无跨队越权写、5v5 公开信息边界与 `HSC3` 位级确定性）。
- **静态检查与文档校验**：`CARGO_INCREMENTAL=0 cargo clippy --workspace --all-targets -- -D warnings` 零警告，`node scripts/verify_docs.mjs` 通过。
