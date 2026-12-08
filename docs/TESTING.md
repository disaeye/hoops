# 测试与合并门禁

[GitHub Actions](../.github/workflows/ci.yml) 在 PR、`main` 推送及 merge queue 上运行四个检查。仓库管理员在 `main` 的保护规则中将 **`Quality gates required`** 设为必需状态检查；工作流本身不会修改远端保护规则。四个检查互不短路，任一失败或未成功完成，汇总检查就不通过。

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

| 门禁 | 关键断言与边界 |
| --- | --- |
| `lint` | `hoops-core` 禁用的集合和浮点 API 违规会失败；`npm test` 额外运行 [`scripts/verify_docs.mjs`](../scripts/verify_docs.mjs) 防止文档与核心常量漂移。 |
| `rust` | 覆盖配置、物理/规则、NBA/FIBA 整场 Layer 1、协议、存档、反事实及 HTTP/WS。分配次数、算术上限和子步时长仍是硬断言。release 避免 debug 下整场模拟过慢。 |
| `wasm` | 每次重建两端，不依赖历史 `target/verify` 文件。校验 spec 摘要、HTR1 长度与序列、冻结 ABI、命令欠容重试与幂等、64 页上限和初始化后零增长。三类哈希逐拍一致，最后一拍必须完赛；仅前缀一致不算整场通过。 |
| `browser` | 每套用例各起一个绑定随机 loopback 端口的 server，使用临时数据目录、健康检查和超时，退出时清理。覆盖移动/桌面、直播、执教、档案、Sidecar、观战限制和书签刷新恢复。日志及截图写入 `target/verify/viewer/`，WASM 证据写入 `target/verify/wasm/`；CI 保存 7 天。 |
| 产物预算 | `scripts/check.sh` 每次入口前后调用 `target_guard.sh check`；硬超限即停止，软超限告警。报告与过期清理见上述命令。 |

手动验证前缀仍可用 `hoops-cli lint --max-ticks N` 和 `hoops-cli trace-hashes --ticks N ...`；需整场证据时应加 `--require-finished`。`lint` 的 `end_reason: null` 表示只有前缀；`passed: true` 不等于正常完赛。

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
