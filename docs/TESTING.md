# 测试与合并门禁

[GitHub Actions](../.github/workflows/ci.yml) 在 PR、`main` 推送及 merge queue 上运行四个检查。仓库管理员在 `main` 的保护规则中将 **`Quality gates required`** 设为必需状态检查；工作流本身不会修改远端保护规则。四个检查互不短路，任一失败或未成功完成，汇总检查就不通过。经用户批准接入的 `route` 作业只在 `pull_request` 时按 base 版本的 [`scripts/ci_routes.mjs`](../scripts/ci_routes.mjs) 缩减矩阵：文档 → `lint`，Viewer → `lint`+`browser`，WASM 验证脚本 → `lint`+`wasm`；未识别路径、`crates/`、`configs/`、锁文件、工具链、`.github/` 与门禁脚本一律全量，push、merge queue、`workflow_dispatch` 以及 base 尚无路由脚本的首个 PR 也全量；`required` 同时要求 `route` 和 `checks` 成功。`rust-cache` 按 gate 键缓存，开启 `cache-on-failure` 与 `cache-workspace-crates`，只影响耗时；[`scripts/ci_workflow.test.mjs`](../scripts/ci_workflow.test.mjs) 与 [`scripts/ci_routed_workflow.test.mjs`](../scripts/ci_routed_workflow.test.mjs) 随 `npm test` 冻结触发器、四个 gate、路由的保守映射、`required` 的无条件聚合和证据上传。真实 CI 关键路径拆分见 [性能排期](PERFORMANCE_PLAN.md)。

## 本地复现

在仓库根目录运行。Rust 版本、组件及 WASM target 由 [`rust-toolchain.toml`](../rust-toolchain.toml) 指定；Node 版本见 [`.node-version`](../.node-version)。只跑 Rust 和无需浏览器的 JS 检查时，无需安装 npm 依赖。

验证产物受 [`target_guard.sh`](../scripts/target_guard.sh) 约束：`bash scripts/target_guard.sh report` 只报告预算，`check` 在 `scripts/check.sh` 的验证前后执行，超出任一硬预算时拒绝开始/结束验证；软预算只告警。默认预算（GiB）为整个 target 12/16、`debug/incremental` 4/6、`verify` 1/2、`filmroom` 1/3、`measure` 0/1（软/硬）。`clean-expired` 默认只演练候选；必须显式 `--apply` 才会删除已过期的直接子目录，并尊重 `.keep`/`.active`。它不会自动清理增量缓存或整个 target；超限后的清理需先人工检查。当前若 target 已超硬限额，应优先使用精确 Rust 命令，不启动 `check.sh` 全量门禁，待人工清理后再跑。

```bash
bash scripts/check.sh lint      # rustfmt、Clippy、Node 单测、文档一致性与球场/协议校验
bash scripts/check.sh rust      # 全 workspace / all targets / all features + doctest（release）
bash scripts/check.sh wasm      # 从当前树生成 NBA seed 42 / FIBA seed 7 的整场 Native 参照

npm ci
npx --no-install playwright install chromium  # Linux 缺系统库时加 --with-deps
bash scripts/check.sh browser   # 编译 server，运行两套真实 Chromium 回归
```

### 本地快速反馈（不替代合并门禁）

先针对改动构建、运行单个测试目标，避免每次迭代都以 `release` 的 `opt-level=3`、`codegen-units=1` 重编译内核：

```bash
# 当前源码；末尾 --exact 只运行完整路径与名称相等的一个用例
bash scripts/test_fast.sh --package hoops-core --target on_ball_policies \
  custom_on_ball_movement_keeps_legacy_target_and_play_handoff_lazy -- --exact
bash scripts/test_fast.sh --package hoops-server --target lib \
  wal::tests::failed_wal_write_does_not_advance_the_in_memory_manifest -- --exact
bash scripts/test_fast.sh --package hoops-config --target playbook_responsibility \
  real_five_out_entry_keeps_corner_and_slot_responsibilities_distinct -- --exact
bash scripts/test_fast.sh --package hoops-audit --target slice_golden \
  frozen_slice_archives_decode_and_validate_metadata -- --exact
# 如需所有集成测试目标的类型检查（不生成测试二进制，也不运行测试）：
cargo check --locked -p hoops-server --all-targets
```

该入口调用常规 Cargo `test`/`dev` 增量配置，复用 `target/debug` 和 Cargo 指纹，始终检查源码与依赖的新鲜度；不会直接执行可能过期的测试二进制。六个 workspace 包的**惯例路径集成测试**统一附加选择 core、audit、server 的包解析范围，使依赖 feature 尽量一致，减少切包时对无哈希后缀 `hoops_core.rlib`/动态库的反复覆盖。入口先验证所请求包下的 `tests/目标名.rs` 存在，并拒绝与所选其他包重复的目标名，避免运行错包；自定义 `[[test]]` 路径请使用标准 Cargo 命令。`lib` 测试只选请求的包，以免无意编译或执行其他包的库单测，因此从这些用例切换到集成测试仍可能重新编译。测试过滤无匹配或未运行任何用例时入口返回失败，不会把 `0 passed` 当绿灯。

它**不自动设置超时，也不保证 10 秒**：冷编译、内核或依赖变更、构建锁竞争，以及整场/真实时间测试可能更久。若只需编译，直接给对应 `cargo test` 命令加 `--no-run`。快速反馈不覆盖 release 优化、性能预算、WASM、浏览器或全仓回归，完成前仍须运行上面的原有门禁；整场模拟通常也应使用 release 配置。

GNU/Linux 原生开发构建另有 opt-in 入口 `bash scripts/cargo_dev.sh build --locked -p hoops-server`（也支持 `test`），或给上述 `test_fast.sh` 命令设置 `HOOPS_FAST_DEV=1`：保留目标验证、过滤器和零测试失败检查，同时使用固定工具链内的 lld 与行号表调试信息。默认放在独立的 `target/dev-fast`；需要完整调试信息、非 GNU/Linux 或自定义 target/profile 时用普通 Cargo。并存的构建目录会增加总磁盘占用；该入口不替代正式门禁。构建矩阵测法和限制见 [性能排期](PERFORMANCE_PLAN.md)。

| 门禁 | 关键断言与边界 |
| --- | --- |
| `lint` | `hoops-core` 禁用的集合和浮点 API 违规会失败；`npm test` 额外运行 [`scripts/verify_docs.mjs`](../scripts/verify_docs.mjs) 防止文档与核心常量漂移。 |
| `rust` | 覆盖配置、物理/规则、NBA/FIBA 整场 Layer 1、协议、存档、反事实及 HTTP/WS。分配次数、算术上限和子步时长仍是硬断言。release 避免 debug 下整场模拟过慢。 |
| `wasm` | 每次从当前树构建两端，并行验证 NBA/FIBA，不复用历史参照。两组都完成才汇报结果，任一失败则门禁失败；各自的日志、spec 和 HTR1 保存在 `target/verify/wasm/`（失败时保留已生成的证据）。校验 spec 摘要、HTR1 长度与序列、冻结 ABI、命令欠容重试与幂等、64 页上限和初始化后零增长。三类哈希逐拍一致，最后一拍必须完赛；仅前缀一致不算整场通过。 |
| `browser` | 先在临时工作区验证 Unix 开发入口的静态资源、配置重载/回滚和数据隔离（非 Linux 跳过信号测试），再各起一个绑定随机 loopback 端口的 server 运行两套 Chromium 回归；均使用临时数据目录、健康检查和超时，退出时清理。覆盖移动/桌面、直播、执教、档案、Sidecar、观战限制和书签刷新恢复。日志及截图写入 `target/verify/viewer/`，WASM 证据写入 `target/verify/wasm/`；CI 保存 7 天。 |
| 产物预算 | `scripts/check.sh` 每次入口前后调用 `target_guard.sh check`；硬超限即停止，软超限告警。报告与过期清理见上述命令。 |

### 测试调度与虚拟时钟

`check.sh rust` 仍以 `--test-threads=1` 串行执行所有用例，不改门禁语义。两类纯仿真长用例（`m3_m4_rules_rotation` 的 10 个种子重演等价、`config_tests` 的 13 场分钟/罚出场统计）在用例内部按 `available_parallelism`（至多 4）分线程执行：每个种子/场次保留自己的规格、引擎与观察者，任何线程 panic 仍使该用例失败；种子数、断言与哈希比较不变。

`hoops-server` 提供 `test-clock` 可选特性（`cargo test -p hoops-server --features test-clock`），仅在进程内注入 `clock::manual::ManualClock`。它只驱动 `LiveActor` 的服务计时和 10 Hz 步进：WAL 提交线程、`fsync`、归档写入和全部断言仍是真实执行；持久化的 `deadline_wall_ms` 仍为毫秒时间戳。`manual_clock_preserves_deadlines_pause_and_wal_recovery` 覆盖到期前不触发、暂停顺延、恢复后精确触发和已发布帧持久化可恢复。真实时钟的 WS、暂停/恢复与挑战用例在默认与 `--all-features` 构建中都保留；服务端二进制没有对应 CLI 或 HTTP 开关。原始采样与复现见 [性能排期](PERFORMANCE_PLAN.md)。

同产物性能复现可在构建后运行 `bash scripts/verify_wasm_matches.sh`（并行）或加 `--serial`（串行）。该入口不重建产物，不替代正式门禁。采样方法见 [PERFORMANCE_PLAN.md](PERFORMANCE_PLAN.md)。

WhatIf 检查点索引：`whatif::baseline_differential_tests::checkpoint_index_baseline_matches_full_replay_byte_for_byte`、`malformed_or_wrong_spec_debug_bundle_fails_closed`（hoops-server 单元测试）对 NBA/42 与 FIBA/7 的 8 个分支拍 × 3 种截止窗比较「整场重放」与「索引 + 归档前缀」两条基线路径的快照、前缀帧/调试帧/事件、每 100 拍哈希、命令水位、基线比分与分析结果（debug 构建只跑 FIBA 的 3 个分支拍）；`whatif_checkpoint_index_matches_full_replay_for_a_forfeited_live_match`（server_integration）用一场弃权结束的 Live 对局逐字节比较两条路径的响应与保存的反事实回放产物，并验证删除索引后惰性重建出相同字节、运行时开关不写索引。端到端量测：`node scripts/whatif_probe.mjs [--server BIN] [--rounds N] [--out DIR] [--drop-index]`（探针，非门禁）在隔离数据目录跑完 NBA/42 与 FIBA/7 后交错计时 7 种 What-If 请求与 `/analytics`，`--drop-index` 强制惰性重建，`--out` 保存首轮响应与保存产物的摘要；服务端设置 `HOOPS_WHATIF_TIMING=1` 向 stderr 输出各阶段 JSON 计时行。

分片 WASM 验证（可选，不是门禁）：`cargo build --locked --release -p hoops-core --target wasm32-unknown-unknown --features wasm-verify` 构建带 `hoops_engine_from_checkpoint` 的伴生验证器，**务必用独立的 `CARGO_TARGET_DIR`**（例如 `target/verify-wasm`），以免覆盖生产 `hoops_core.wasm`；用 `hoops-cli trace-hashes ... --out-checkpoints DIR --checkpoint-every N` 导出锚点（锚点是某一拍开始前的状态，构造后第一个锚点的 `sim_tick` 为 1）；再运行 `node scripts/verify_wasm_shards.mjs SPEC HTR --wasm VERIFIER --anchors DIR [--workers 4]`，每个分片从锚点恢复后逐拍比对原生 HTR1 的三类哈希、命令序号连续性和内存页数。`--debug --dump-dir DIR` 可把恢复后的检查点落盘用于逐字节比对。生产 ABI 与整场门禁不因此改变。

手动验证前缀仍可用 `hoops-cli lint --max-ticks N` 和 `hoops-cli trace-hashes --ticks N ...`；需整场证据时应加 `--require-finished`。`lint` 的 `end_reason: null` 表示只有前缀；`passed: true` 不等于正常完赛。

改动 `hoops-core` 性能路径时，用 `bash scripts/sim_reference.sh <hoops-cli> <out-dir>` 分别对改动前后二进制生成整场参照（逐拍 HTR1、帧/事件、回放、含意图的切片检查点、校准与审计输出）。输出目录必须为空；比对两份 `digest.sha256` 和 `exit-status.tsv`，包括 slice-diff 的部分不可用退出码和校准的既有失败退出码。未预期的命令失败会立即中止；结果差异需要调查。该脚本不是门禁，不能替代 `check.sh`。

改动 LiveActor、WS 会话或直播轮询路径时，用 `node scripts/live_ws_probe.mjs [--server PATH] [--games 8] [--clients 4] [--pace 5] [--seconds 8]` 起一个回环服务并复现同负载：混合角色连接、1 Hz `/boxscore` 与 `/events` 轮询，报告帧完整性、乱序、跨连接偏斜、侧车隔离、轮询时延与服务端 CPU。`--trace` 需要另行编译 `cargo build --locked --release -p hoops-server --features live-trace` 并以 `--server` 指定该产物；探针会设置 `HOOPS_LIVE_TRACE=1`，诊断 step→耐久→入队→写入→客户端的分段。普通生产构建不含逐帧日志；同步日志和客户端打点会扰动结果。它同样不是门禁。

Viewer 同场景探针：`node scripts/viewer_frame_probe.mjs [--server PATH] [--viewer DIR] [--seconds 4] [--scenes desktop-live,mobile-live,desktop-replay,mobile-replay] [--out FILE]`。它启动临时回环服务，在真实 Chromium 上报告 CPU 性能域、rAF 间隔和页面错误，并确认比赛帧推进。`--counts` 会包裹 Canvas 测量接口、改变工作量，调用计数只能作诊断，不应与计时样本混算。rAF 在 60 Hz 假设下的缺口是估算而非实际物理显示掉帧。探针不替代浏览器门禁。

## 比赛过程验收

按 [BASKETBALL_REALISM_PLAN.md](BASKETBALL_REALISM_PLAN.md) 与 [ARCHITECTURE.md](ARCHITECTURE.md#比赛逻辑合同) 先证明局面因果成立。每个独立问题先固定复现和可判断的证据；局部验收不能替代全链闭环。

1. **独立规则判例**：从适用联赛规则和已执行事实推导权威答案，断言控制／资格、比分、两表、裁决和重启。相同事实替换策略仍同裁决；[POSSESSION_RULES_AUDIT.md](POSSESSION_RULES_AUDIT.md) 严禁把统计结论当规则。
2. **策略单因素反事实**：从相同可复现局面改变一个合法输入（例如领先与落后、可见夹击或可执行的出手机会），检查观察、窗口、意图接受、持续与打断以及结果。允许合理失败，不锁命中、次数或比分。
3. **因果切片复盘**：以真实完成拍和已接受输入串联，核对实际消费的输入。分别验证历史 `.hslice` 格式解码兼容与当前引擎连续／串联／独立重演一致性（`slice_golden`）；停止拍输出归旧片。[SLICE_GOLDEN.md](SLICE_GOLDEN.md) 的短样本不是自然终局或改判恢复的证明。过程与协议黄金夹具默认只读验证（需显式设置 `HOOPS_UPDATE_OUTPUT_GOLDEN=1` 才重刷 `hoops-output` 夹具），不得以重刷夹具掩盖机制退化。
4. **整场与多种子**：用自然比赛串起开场、进攻、争抢、裁决、恢复和终局；统计与 `calibration` 用来找反例、漏掉的窗口或机制缺口，不用区间偏差替代过程复盘，也不挑种子。

**取得证据的方式**：执行任一比赛逻辑任务时，改代码与跑验证的顺序、编译闸门、精确过滤、后台回归、两次红灯上限与降级路径遵循 [EXECUTION_PROTOCOL.md](EXECUTION_PROTOCOL.md)。该协议只约束迭代方式，不减少或替代上述四类证据，也不豁免任何门禁。

## 性能、校准和夹具维护（独立于 PR）

- **性能/容量**：在空闲 Linux 主机运行 `bash scripts/check.sh perf`。保留最坏样本 2 ms 碰撞扫掠、100 ms 引擎步进及 100 场 Live 的 512 MiB VmHWM 阈值；不让共享 CI 的调度抖动决定 PR 结果。脚本固定 100 场推进至第 900 拍，不接受缩小负载的环境变量作为全量验收。
- **真实性校准**：`bash scripts/check.sh calibration` 运行预登记的 NBA 50 场并保留 CLI 原始退出码；指标未达仍为失败。目标区间作为多阵容真实性诊断基线定义在 [`calibrate.rs`](../crates/hoops-audit/src/calibrate.rs)（而非 PIM 架构不变量；NBA 参考区间：`avg_total_ppg [110, 118]`、`pace_per_48 [96, 102]`、`ortg [96, 130]`、`efg_pct [0.52, 0.57]`、`avg_tpa_share [0.36, 0.44]`、`avg_fta_per_fga [0.23, 0.30]`、`ft_pct [0.66, 0.88]`、`avg_orb_rate [0.22, 0.28]`、`avg_tov_rate [0.12, 0.16]`、`avg_pf_per_team [17, 21]`、`ast_pct [0.60, 0.66]`、`crowding_ratio < 0.03`、`median_min_off_pair_m >= 2.15`），当前基线差距见 [BASKETBALL_REALISM_PLAN.md](BASKETBALL_REALISM_PLAN.md) 与 [CODE_ISSUES.md](CODE_ISSUES.md)。报告的 `realism.shot_mix`（[`shot_mix.rs`](../crates/hoops-audit/src/shot_mix.rs)）只用公开帧和事件重建每次出手的上下文，辅助定位机制偏差。
- **`#[ignore]` 与黄金夹具重刷**：只按测试名显式运行容量基准、诊断或黄金向量生成器。不要用 `--include-ignored` 代替常规门禁。`hoops-output` 黄金向量仅在传 `HOOPS_UPDATE_OUTPUT_GOLDEN=1` 时写入，平时常规测试严格只读对比；快照/黄金向量必须随有意的协议或机制变更审查，不能用重生成掩盖回归。
