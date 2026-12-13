# PR-4 A/B 实验记录

## S/P 交错与并行复测

实验使用同一源码提交 `abf55ae24d655a4ac6263b4dc2853c26b74baa0c`、同一本地 runner 和 release 构建目录。S/P 交错顺序为 `S P P S S P`，全部退出码为 0：

| 顺序 | 模式 | wall time |
| ---: | :---: | ---: |
| 1 | S | 95.746 s |
| 2 | P | 68.069 s |
| 3 | P | 68.359 s |
| 4 | S | 95.612 s |
| 5 | S | 95.766 s |
| 6 | P | 68.481 s |

随后默认并行连续 10 轮全部通过，耗时为 `67.397, 68.430, 67.647, 68.299, 67.605, 68.050, 68.101, 67.810, 68.611, 68.367 s`。完整日志保存在被 `.gitignore` 忽略的 `target/experiments/` 下：`rust-fast-AB-final-*.log` 与 `rust-fast-parallel-final-*.log`。

这证明本地 `rust-fast` 默认并行相对串行有稳定 wall-time 优势，但不是 hosted runner 的 CI wall-time 证据，也不自动构成 Cargo profile 准入理由。

## `[profile.ci-test]` 准入决定

候选配置继承 `release`，仅将 `codegen-units` 改为 `16`。在同一源码提交上使用两个独立 target 目录，完整运行 `--workspace --all-targets --all-features` 的编译/链接和测试：

| Profile | 编译 + 链接 | 测试 | 总计 | target 目录 |
| --- | ---: | ---: | ---: | ---: |
| `release` | 198.045 s | 139.660 s | 337.705 s | 633,643,658 B |
| `ci-test` | 209.045 s | 137.919 s | 346.964 s | 677,056,606 B |

`ci-test` 的测试阶段快 1.741 s，但总 wall time 慢 9.259 s，磁盘多占 43,412,948 B。因此候选未准入，`Cargo.toml` 保留原有 `release` profile。

实验日志包括：

- `target/experiments/pr4-release/metrics.*`
- `target/experiments/pr4-ci-test/metrics.*`
- `target/experiments/ci-test-profile-build.log`
- `target/experiments/ci-test-profile-tests.log`

## Gate 与哈希验证

当前源码已通过以下本地 Gate：

- `npm test`：JS、文档、路由语义、静态协议夹具和 viewer codec 测试通过。
- `cargo fmt --all -- --check`、`git diff --check`、Clippy 通过。
- `rust-fast`：Tier 1 与 doctest 通过。
- `rust-full`：显式 `mod tier2` 测试通过；分配探针在关闭 baseline probe 时不再为诊断快照分配内存。
- `browser`：开发入口和两套 Chromium 回归通过。
- `wasm`：Native/WASM 生产整场三哈希逐拍一致。

生产 Native/WASM 对照结果：

- NBA seed 42：30,553 records，final rolling hash `74483a9b10e24d19f09be02417ad035e039d2c952c90e8161696449d8fb3f386`。
- FIBA seed 7：25,618 records，final rolling hash `5a1a8175ee326941f6d5dbfff542d1570c914f55030e7ce763158f448d5fe46d`。

以上是生产 release/WASM 等价性证据，不是被拒绝的 `ci-test` profile 的语义准入证据。

## GitHub Merge Queue 状态

当前 `main` 分支保护已生效，GitHub API 返回：

- required status check：`Quality gates required`
- `strict: true`
- administrator enforcement：`true`

工作流源码已声明 `merge_group`，且 merge queue / push: main 路径无条件运行六个 Gate。但仓库 API 当前仍返回：

- `GET /repos/disaeye/hoops/rulesets`：空数组
- GraphQL `mergeQueue(branch: "main")`：`null`

因此 GitHub Merge Queue 尚未实际启用。REST 和 GraphQL 创建 merge-queue ruleset 的请求均被 GitHub 拒绝（`Invalid rule 'merge_queue'` / `Invalid rules: 'Merge queue'`）。这不是本地 workflow 缺失，而是远端仓库能力或设置仍未完成；在远端 queue 可观察到、并完成一次 `merge_group` required-check 运行前，不能声称模式 A 已闭环。

完整输出均在被忽略的 `target/experiments/` 下，不作为提交产物。Tier 3 telemetry 保持独立 workflow，分类为 `BROKEN` / `TRACKING` / `DRIFT_WARN`，不自动修改冻结基线，也不属于 required checks。
