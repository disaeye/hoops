# Hoops 验证与门禁手册（VALIDATION）

本手册将 [AGENTS.md](../AGENTS.md) 中的 **G0–G4 门禁** 映射到本仓库的可执行命令、数据集切分与 Phase 0–6 纵向切片路线图。所有 Cargo 命令默认附加 `CARGO_INCREMENTAL=0`。

初始化规格 schema 3 已内联合并防守计划；旧规格及携带它的 replay/WAL 须重新生成。

## 1. G0–G4 门禁命令映射

| 门禁 | 作用 | 核心命令 |
| :--- | :--- | :--- |
| **G0** | 格式、Clippy 确定性 lint、JS/文档校验、架构边界 | `bash scripts/check.sh lint`、`CARGO_INCREMENTAL=0 cargo test -p hoops-core --test architecture_boundaries` |
| **G1** | 全量核心/规则/物理/WASM 逐 tick 哈希一致性 | `bash scripts/check.sh rust`、`bash scripts/check.sh wasm`、`hoops-cli lint --require-finished` |
| **G2** | 机制单测、反事实切片回放、五段诊断无哈希漂移 | `CARGO_INCREMENTAL=0 cargo test -p hoops-core --test decision_diagnostic_probe`、`hoops-cli slice-export` / `slice-diff` / `verify-chain` |
| **G3** | 宏观统计与多 seed 行为比率（默认仅报告，RC 才严格阻断） | 默认报告：`bash scripts/check.sh calibration`、`hoops-cli calibrate --dataset validation`<br>严格阻断：`bash scripts/check.sh calibration-strict`、`HOOPS_STRICT_G3=1 CARGO_INCREMENTAL=0 cargo test -p hoops-core --test basketball_realism_invariants -- --nocapture` |
| **G4** | 冻结场景五段诊断与 Viewer A/B 盲测观赛 | `hoops-cli diagnose --from-tick 80 --to-tick 260` + `configs/lab/scenarios.json` |

## 2. 四个数据集切分（基于 4 支标准球队，种子互不重叠）

球队集合：`boston_five_out`、`mile_high_hub`、`bay_motion_split`、`twin_towers_grit`。

| 数据集 (`--dataset`) | 定位 | 对阵数 | 基础种子段 | 使用约束 |
| :--- | :--- | :--- | :--- | :--- |
| `dev` | 日常快速迭代与调试 | 2 | `1001..1002` | 允许高频运行与调参观察 |
| `regression` | 固定回归集（覆盖全部 4 队） | 4 | `2001..2004` | 每次机制改动后检查无退化 |
| `validation` | 全两两配对验证集 | 6 | `3001..3006` | 阶段性方案对比与选型 |
| `holdout` | 未见主客反转盲测集 | 6 | `9001..9006` | **严禁用于调参**，仅发布候选终审 |

- 自定义单对阵调试使用默认 `--dataset custom --home <team> --away <team> --games <N> --seed <S>`。
- 默认 `--strict=false`（仅 G0/G1 完赛失败才返回非 0）；发布候选加 `--strict` 在 G3 越界时返回 1。

## 3. Phase 0–6 纵向切片路线图

- **Phase 0（地基）**：单一事实源（`build_production_match_init_spec`）、G0–G4 门禁分层、研发契约文档、五段只读诊断探针与冻结实验场景清单。
- **Phase 1（运动与空间底座）**：球场移动连续性、急停/变向/重心与无球空间牵制因果。
- **Phase 2（持球进攻与掩护博弈）**：挡拆阅读、错位识别、突破路线选择与收球步法真实性。
- **Phase 3（传球与无球协同）**：传球视野/窗口、切入/反跑/弱侧轮转响应与接球准备。
- **Phase 4（防守轮转与护筐因果）**：对球施压、挤过/换防/沉退、低位协防（Low-Man）与补防轮转。
- **Phase 5（投篮/对抗/篮板物理闭环）**：起跳干扰动力学、合理身体接触判罚与卡位篮板。
- **Phase 6（系统校准与发布终审）**：在冻结机制下完成 C/D 类参数校准，通过 Validation/Holdout 严格 G3 与 G4 盲测。
