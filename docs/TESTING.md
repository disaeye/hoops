# 测试与合并门禁

[GitHub Actions](../.github/workflows/ci.yml) 在 PR、`main` 推送及 merge queue 上运行四个检查。仓库管理员在 `main` 的保护规则中将 **`Quality gates required`** 设为必需状态检查；工作流本身不会修改远端保护规则。四个检查互不短路，任一失败或未成功完成，汇总检查就不通过。

## 本地复现

在仓库根目录运行。Rust 版本、组件及 WASM target 由 `rust-toolchain.toml` 指定；Node 版本见 `.node-version`。只跑 Rust 和无需浏览器的 JS 检查时，无需安装 npm 依赖。

```bash
bash scripts/check.sh lint      # rustfmt、Clippy、Node 单测、文档一致性与球场/协议校验
bash scripts/check.sh rust      # 全 workspace / all targets / all features + doctest（release）
bash scripts/check.sh wasm      # 从当前树生成 NBA seed 42 / FIBA seed 7 的整场 Native 参照

npm ci
npx --no-install playwright install chromium  # Linux 缺系统库时加 --with-deps
bash scripts/check.sh browser   # 编译 server，运行两套真实 Chromium 回归
```

| 门禁 | 关键断言与边界 |
| --- | --- |
| `lint` | `hoops-core` 禁用的集合和浮点 API 违规会失败；`npm test` 额外运行 [`scripts/verify_docs.mjs`](../scripts/verify_docs.mjs) 防止文档与核心常量漂移。通用 Clippy 历史告警仍显示，不全局关闭，也不当成已清零。 |
| `rust` | 覆盖配置、物理/规则、NBA/FIBA 整场 Layer 1、协议、存档、反事实及 HTTP/WS。分配次数、算术上限和子步时长仍是硬断言。release 避免 debug 下整场模拟过慢。 |
| `wasm` | 每次重建两端，不依赖历史 `target/verify` 文件。校验 spec 摘要、HTR1 长度与序列、冻结 ABI、命令欠容重试与幂等、64 页上限和初始化后零增长。三类哈希逐拍一致，最后一拍必须完赛；仅前缀一致不算整场通过。 |
| `browser` | 每套用例各起一个绑定随机 loopback 端口的 server，使用临时数据目录、健康检查和超时，退出时清理。覆盖移动/桌面、直播、执教、档案、Sidecar、观战限制和书签刷新恢复。日志及截图写入 `target/verify/viewer/`，WASM 证据写入 `target/verify/wasm/`；CI 保存 7 天。 |

手动验证前缀仍可用 `hoops-cli lint --max-ticks N` 和 `hoops-cli trace-hashes --ticks N ...`；需整场证据时应加 `--require-finished`。`lint` 的 `end_reason: null` 表示只有前缀；`passed: true` 不等于正常完赛。

## 性能、校准和夹具维护（独立于 PR）

- **性能/容量**：在空闲 Linux 主机运行 `bash scripts/check.sh perf`。保留最坏样本 2 ms 碰撞扫掠、100 ms 引擎步进及 100 场 Live 的 512 MiB VmHWM 阈值；不让共享 CI 的调度抖动决定 PR 结果。脚本固定 100 场推进至第 900 拍，不接受缩小负载的环境变量作为全量验收。
- **真实性校准**：`bash scripts/check.sh calibration` 运行预登记的 NBA 50 场并保留 CLI 原始退出码；指标未达仍为失败。目标区间定义在 [`calibrate.rs`](../crates/hoops-audit/src/calibrate.rs)（NBA：`avg_total_ppg [110, 118]`、`pace_per_48 [96, 102]`、`ortg [96, 130]`、`efg_pct [0.52, 0.57]`、`avg_tpa_share [0.36, 0.44]`、`avg_fta_per_fga [0.23, 0.30]`、`ft_pct [0.66, 0.88]`、`avg_orb_rate [0.22, 0.28]`、`avg_tov_rate [0.12, 0.16]`、`avg_pf_per_team [17, 21]`、`ast_pct [0.60, 0.66]`、`crowding_ratio < 0.03`、`median_min_off_pair_m >= 2.15`），最新基线与已知偏差见 [CODE_ISSUES.md](CODE_ISSUES.md) `ISS-008`。它不是工程回归通过的替代品，也不因本轮门禁优化而调整阈值、参数或种子。报告的 `realism.shot_mix`（[`shot_mix.rs`](../crates/hoops-audit/src/shot_mix.rs)）只用公开帧和事件重建每次出手的上下文：出手区域、出手与接球瞬间的最近防守人距离和动作、传球类型、接球后运球拍数、回合阶段，以及在更严助攻窗口下的假想助攻率；它不参与判定，用来把长期超标项（三分出手占比、助攻率）读成机制而不是只有总数。
- **`#[ignore]`**：只按测试名显式运行容量基准、诊断或黄金向量生成器。不要用 `--include-ignored` 代替常规门禁。快照/黄金向量必须随有意的协议变更审查，不能用重生成掩盖回归。
