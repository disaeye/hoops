# Hoops 性能优化排期

目标是先消除等价工作的重复，再优化热点。**不设八域统一的 100× 承诺**；只有同负载、同输出与覆盖、同资源预算的 A/B 才计作实现提速。本文是性能排期；运行时契约见 [ARCHITECTURE.md](ARCHITECTURE.md) 和 [WIRE_PROTOCOL.md](WIRE_PROTOCOL.md)，门禁与容量阈值见 [TESTING.md](TESTING.md)。

> 证据留存说明（2026-12-10）：结项审计批准后，本文引用的 `/tmp/hoops-*` 原始样本目录、被污染的主 `target/` 与干净 target 已按用户要求全部清理，路径不再存在；以文中记录的数值、SHA-256 摘要与日志片段为准。

## 指标与准入

- 分开报告四类收益：**同工作量 A/B**（wall、CPU 与资源）；**缓存命中**（同时给出未命中、刷新和内存/磁盘成本）；**工作量变化**（短窗、局部验证、跳过构建等单独比较）；**硬件扩容**（记录核数与每核效率）。不要把这四类倍率相乘。阶段贡献按同一条关键路径计量；阶段重叠时不累加。对无法并行的剩余工作 `f`，总加速不得超过 `1/f`。
- 每个实验固定提交、依赖锁、工具链/产物摘要、机器与 CPU 配额、输入/退出状态、预热、缓存与并发；保留原始数据。局部 wall A/B 至少三组交错样本并报中位数和范围；服务 p95/p99 需要单独的足量负载、稳定的响应字节和错误率。区分构建、测试执行与 CI 关键路径；HTTP 从发出到完整收包，WS 从可发布到客户端收到，Viewer 同时看主线程、掉帧和 worker 成本。
- 所有改动须保留适用的行为与门禁：Native/WASM 确定性、生产 WASM 全场验证及 ABI/内存、线格式、分权可见性、WAL fail-closed 和持久提交后发布。已有红灯不算提速达标；不得改阈值、改种子或重刷黄金夹具掩盖退化。没有同口径收益、增加尾延迟/内存或无法证明等价时，停止该改动并保留原路径。

## 已知基线与复现

审阅源码 `a82315f`，使用本机已有 release 产物（不代表它们均由该提交新构建）：Linux aarch64 Neoverse-N1、4 核、Rust 1.99.0、Node 24.21.0、Playwright Chromium 1255。以下是决策参照，不是跨机器 SLO。

| 负载 | 观测 | 复现 |
| --- | --- | --- |
| NBA 无头 30,000 拍 | `1.330–1.343s`，三次 | `target/release/hoops-cli bench --rule nba --ticks 30000` |
| NBA 42 / FIBA 7 全场 Native↔生产 WASM | 旧串行 `16.44s` 单次、不含编译；`30,462 / 25,372` 条哈希记录，初始化后均为 22 页、无增长 | `bash scripts/check.sh wasm`；同产物 A/B 见下节 |
| Chromium 两套真实回归 | 原脚本 `32.39s` 后失败，不是成功完整基线 | `bash scripts/check.sh browser`，执行-only 用 `npm run test:browser` |
| NBA 50 场校准 | `23.68s wall / 72.02s user`，50 场全部完成，退出码 **1**。得分、三分占比、进攻篮板率、失误率、助攻率未达现行阈值 | `bash scripts/check.sh calibration`（排除构建：按脚本等参运行已构建 CLI） |
| 本地构建产物 | `target` 10.68 GiB，`debug/incremental` 4.08 GiB（超软限）；不是构建计时 | `bash scripts/target_guard.sh report` |

原调研中的构建/测试预测、HTTP/WS 的服务端归因与 Viewer 帧时倍率均未做同口径 A/B，不作验收基线。特别是 WS 包间隔包含正常比赛节拍和挑战/死球停留；校准的用时和质量结论也应分开报告。

## 排期与退出条件

P0 为本期交付；P1 按表逐项做小 PR，各项通过自己的验收后再排下一项；P2 为独立设计审查，不与 P1 的完成或收益绑定。依赖为技术前置，不是工期承诺。

| 域 | 优先级与交付 | 前置与验收 / 停止条件 |
| --- | --- | --- |
| 1. 编译 | P1 基准冷编译、热无改、核心/下游一行、单测试；逐项评估调试信息、链接器、原生 `cdylib` 拆离。P2 才考虑 crate 拆分。 | 固定 target/profile/feature，报告编译单元、链接 wall 与磁盘；生产 WASM、架构守卫不变。不引入当前工具链不支持的 `-Clinker-features=+lld`；无收益或依赖图成环则停。 |
| 2. 开发 | P1 已提供 opt-in `test_fast.sh` 开发配置、loopback 前台 dev 会话和 SIGHUP 配置重载；生产部署脚本不变。 | 分开静态资源、配置与 Rust 改动的反馈时间；新 bundle 通过校验再切换，存量比赛保留旧快照，默认生产入口不开放 dev 重载。不依赖 `systemd-run --replace`；启动、隔离和回滚见下方实测。 |
| 3. 测试 | P1 已并行两个最长纯仿真用例的独立种子/场次，并提供仅进程内注入的 `test-clock`；全量门禁仍串行。 | 保留 A/A 对照、真实时间定时契约的代表性测试、全量断言及分配守卫。`nextest` 进程间不共享 `OnceLock`；明确选择进程内 suite 或版本化只读夹具。测试清单/语义不能对账则停；门禁并行度在门禁域评估。 |
| 4. 迭代验证 | **P0** 修浏览器向后跳转竞态、并行 NBA/FIBA 生产 WASM 整场验证；P1 再试切片整包只加载一次、多次比较。P2 才评估分片与新容器。 | 保留两套完整真实浏览器；生产 WASM 两个规则集都从当前构建生成参照并逐拍到完赛，失败有诊断。切片比较保留原 digest、边界和重演断言；伴生 WASM、短窗口、关键帧条带不是原门禁或全场录像替代。 |
| 5. 门禁 | P1 已用真实 Actions 数据拆分排队/构建/执行/上传，并修正 `rust-cache`（失败也保存、含 workspace crate）；结构守卫冻结四门禁与 `required`。P2 的影响路由已经用户批准并接入现役工作流（见下）。 | 四门禁及 `Quality gates required` 不变；缓存改动不影响 job 结论，收益待推送后实测。影响路由按该规则实施：脚本/工具链/未知变更默认全跑，合并队列全验证，`required` 同时聚合 `route`。 |
| 6. 模拟 | P1 已落地原生 `sha2` 硬件后端与 legacy `AssignRoles` 纯函数单槽记忆；流式校准统计与帧投影裁剪未做（见下）。P2 再审浮点变更与 GPU。 | Stage 8 状态提交不可跳过，Stage 7 保留替补更新；差分比对帧、事件、意图、边界与三哈希，保留零分配。记录 NBA 50 场既有偏差，不允许扩大。不同 GPU 算术、扩容吞吐另列，不推算单场倍率。 |
| 7. 查询 | P1 先做窗口索引及已验证归档的公开压缩载荷复用，再评估分权缓存及耐久索引。P2 才做 WAL/HPSX 迁移。 | 先验证混合 HCK1 v1/v2、损坏索引与角色过滤；公开版重建 seek/footer，教练版按侧解码过滤。授权后取缓存，区分产物世代、可见性、范围与编码；量化冷/热和内存。新格式无兼容/回滚/崩溃一致性证明则停。 |
| 8. 响应 | P1 已打点分段（step→耐久→enqueue→socket 写入→客户端）并落地 Viewer 轮询热视图；共享编码按实测不做；WAL 组提交等待留待 P2 ⑥。P2 独立评审 WhatIf 落盘分支和渲染迁移。 | 同节拍、客户端数和负载比较；保留提交后广播、顺序、背压、补发和侧车权限。WhatIf 全场/现有绝对 cutoff/保存回放分开验收，保持命令水位、种子、前缀统计和成对对照；丢帧或改变语义则停。 |

## P0 验收

- 两套 `bash scripts/check.sh browser` 真实 Chromium 回归须全部成功，不删截图及覆盖；记录完整成功基线，不把修复前失败耗时算作可比提速。
- `bash scripts/check.sh wasm` 继续构建当前源码产物。用同一套已构建 Native/生产 WASM 交错测串行、并行执行；核对两规则的 spec、HTR1 与完赛结果相同，验证单任务失败时另一任务仍结束且留下各自诊断。构建耗时与执行 A/B 分开。
- 本期不做数值重基线、WhatIf 持久化分支、HPSX/WAL 换格式、门禁裁剪或 GPU 改造。切片加载复用有独立性能/语义证据后进入 P1，避免和门禁恢复掺跑。

### P0 实测结果

同上硬件与工具链。产物 SHA-256：Native CLI `be01dc9aec7e27802034ed65759f9ffdf8d9ebf93e9c9ab09d6ebbc15db116ce`；生产 WASM `54158f745233d6ceb991e5bd532d65a93a87098744c12ed14a8f2c8ce14e7d55`；浏览器用 server `28cf223745cc07759abb9e339197e04845abe55992540cfef968431a797d8429`。

| 本期实测 | 原始 wall 样本，不含编译 | 结论 |
| --- | --- | --- |
| 两组整场 WASM 串行 | `16.82 / 16.75 / 16.80s` | 中位 `16.80s`，user CPU 中位 `17.44s` |
| 同产物两组整场 WASM 并行 | `10.19 / 9.82 / 9.97s` | 中位 `9.97s`，约 **1.69×**、少 `40.7%` wall，user CPU 中位 `17.56s`（工作并未变少）；两规则 spec、HTR1 与各自验证日志均逐字节一致 |
| 完整 Chromium 回归 | `33.52 / 32.68 / 32.98s`，均退出 `0` | 成功基线中位 `32.98s`；不与修复前失败耗时算倍率 |

复现 WASM A/B：先运行正式 `bash scripts/check.sh wasm`，得到当前源码构建产物；随后不动产物，每种模式预热一次，按 `S P P S S P` 顺序交错运行：`/usr/bin/time -f 'wall=%e user=%U sys=%S' bash scripts/verify_wasm_matches.sh --serial`（S）及同命令不带 `--serial`（P）。各次运行后保存 `target/verify/wasm` 的产物摘要和日志，或为每次测量指定只链接同一 CLI/WASM 的独立 `CARGO_TARGET_DIR`。用同一新构建的 server 执行 `npm run test:browser` 三次复现浏览器基线；每套用例仍启动隔离的数据目录与服务。正式门禁仍由 `check.sh` 执行，不以这些计时入口替代。

### P1a 实测：切片整包一次加载、多次比较

`slice-diff --all-slices` 从一次加载比较全部物理切片；每个切片的比较字段、失败文案和左右先后次序与单切片入口共用同一函数。退出码：`0` 全部完成，`3` 有切片不可比较但完整报告仍在 stdout，`2` 用法或归档无法读取。回归：`gates.rs::slice_diff_all_slices_reports_what_single_comparisons_report`。

| 同一二进制、同一 `nba:42` 192 切片包、同一 `--right` | 原始 wall，不含构建 | 结论 |
| --- | --- | --- |
| 192 次 `slice-diff --possession i` | `14.98 / 16.18 / 14.81s` | 中位 `14.98s`，user 中位 `11.42s`，sys 约 `3.1s` |
| 1 次 `slice-diff --all-slices` | `5.69 / 5.58 / 5.59s` | 中位 `5.59s`，约 **2.68×**，user 中位 `5.56s`；三轮单切片输出与三轮批量报告逐切片相等 |

归因：同一第 0 切片在整包中 `slice-replay` 约 `46.6ms`，单独 9 KB `.hslice` 约 `4.3ms`，即每次调用约 `42ms` 用于解压 2.36 MB 载荷、校验 SHA-256 和解析 193 份检查点/日记；进程启动约 `2.5ms`，121 拍重演约 `10ms`。基线另有约 `3.1s` sys CPU；未单独剖析其来源。批量减少重复读包和进程启动，重演次数不变。该结果只适用于同一包上的多次比较；单次比较没有变化。复现：`hoops-cli slice-export --rule nba --seed 42 --out nba.hpsx`，各预热一轮后按 `S B B S S B` 交错执行上面的基线循环和 `--all-slices --right home:OnBallAction:heuristic_v1`，比较逐切片 JSON 与退出码。

### P1a 实测：分析卡片的帧窗口与事件索引

把每次命中的全场帧扫描改为有序帧时间窗；补篮在事件遍历中记住每位球员同拍首个出手之前的进攻篮板。保留窗口两端、缺拍、同拍顺序、重复帧的择优顺序及无序输入的旧路径，不改响应字段或归档。`analytics_tests` 覆盖这些边界与现有真实对局分析。

同机端到端 A/B：针对旧、新 release server 分别在随机 loopback 端口和空数据目录启动；用 home demo token 创建 NBA 42 全场 `full_trace`（`boston_five_out` 对 `mile_high_hub`），先验证 spectator 为 403，再预热 5 次。按 `S B B S S B` 交错，各轮测 50 次连续、20 次尝试用 `POSIX_FADV_DONTNEED` 驱逐本场归档页缓存的请求（仅为 best-effort，不称为物理冷盘）。从发送 `GET /api/v1/simulations/{id}/analytics` 到读完整响应体计时；服务进程 CPU 从 `/proc/<pid>/stat` 读增量，内存从 `status` 读取。归档摘要相同，响应均为 47,360 B，除动态 `sim_id` 外逐字节一致（归一后 SHA-256 `84f59b7db66a5f6609bc57b10cbb42791e90409dfa0b3436ba02d413cfc683cd`）。

| 口径 | 基线三轮（ms） | 候选三轮（ms） | 轮次中位数 |
| --- | --- | --- | --- |
| 热响应 p50 | `47.37 / 46.59 / 41.93` | `32.21 / 38.40 / 32.53` | `46.59 → 32.53`，**1.43×** |
| 热响应 p95 | `50.05 / 47.41 / 48.85` | `63.43 / 39.67 / 38.45` | `48.85 → 39.67`；候选有慢轮，不据此承诺尾延迟 |
| 尝试驱逐后响应 p50 | `45.97 / 47.48 / 40.85` | `32.07 / 32.76 / 32.77` | `45.97 → 32.76` |
| 热服务 CPU / 请求 | `47.40 / 46.00 / 42.40` | `32.40 / 36.00 / 32.80` | `46.00 → 32.80` |
| 尝试驱逐后服务 CPU / 请求 | `45.50 / 47.50 / 41.00` | `32.00 / 33.00 / 32.50` | `45.50 → 32.50` |

进程 `VmHWM` 为 `57,396–59,968 → 57,384–59,340 KiB`；稳态末次 `VmRSS` 变动较大（`20,980–37,696 → 35,728–51,616 KiB`），这不是持久缓存收益，也不能据此断言内存无回归；在物化/容量验收中继续跟踪。原始记录与本机复跑脚本在 `/tmp/hoops-query-ab.JWYOHB/`，不依赖真实用户数据。

### P1a 实测：完整帧归档复用、分权缓存与目录恢复

复用每个 `HCK1` 块的公开载荷，冷请求仍完整解码校验，再剥离或重编码获授权侧的侧车；热请求的缓存上限为 32 项、16 MiB。缓存以打开文件的世代和有效侧车权限区分；仅完整压缩帧下载走此路径。已发布目录随产物持久化，重启不猜测旧产物的授权。已发布场次在统计缓存淘汰后回读归档，FastBatch 不产生新归档。

同机 A/B：交错启动上一步构建（含分析索引）与本步最终 release server（SHA-256 `c0a54622…5d1` 对 `0cc63ca6…d51`），配置与 NBA 42 全场负载同上一节，每轮以新进程与新场次测三角色的首次完整响应（各角色缓存未命中，**不等于冷磁盘**），再测每角色 30 次顺序热请求。保留完整收包 wall、服务进程 CPU 和内存。三角色的文件大小和 SHA-256 在各轮及新旧版逐字节相同。

| 角色 | 首次响应中位（基线 → 候选） | 热请求 p50 中位 | 热请求 p95 中位 | 热服务 CPU / 请求中位 |
| --- | --- | --- | --- | --- |
| 观众 | `59.91 → 28.42 ms`（2.11×） | `56.51 → 0.99 ms`（57.3×，缓存命中） | `62.07 → 1.14 ms` | `56.33 → 0.67 ms` |
| 主队 | `66.46 → 29.07 ms`（2.29×） | `67.92 → 0.90 ms`（75.2×，缓存命中） | `84.76 → 1.16 ms` | `67.33 → 1.00 ms` |
| 客队 | `71.20 → 29.07 ms`（2.45×） | `68.33 → 0.96 ms`（71.2×，缓存命中） | `71.70 → 1.25 ms` | `67.67 → 0.67 ms` |

整场创建的墙钟中位 `2.678 → 2.664s`，变动小，不单独归因到目录同步；每轮 `VmHWM` 范围 `57,500–60,312 → 57,588–59,316 KiB`，三角色热请求后候选 `VmRSS` 约 39–41 MiB，这是缓存容量而非持久收益。CPU 以 `/proc/<pid>/stat` 在 30 次请求的批量增量估算。原始样本、脚本和产物摘要在 `/tmp/hoops-archive-ab.cOJKgf/final/`。已发布场次淘汰后回读的 `/events`、`/narrative`、调试范围与热记录逐字节一致；`/boxscore` 采用批量语义，弃权结束的 Live 对局与热记录相差 1 拍 `court_time_ds`（`DEC-077`），测试钉住引擎最终时长。

### P1b 实测：原生开发构建矩阵

GNU/Linux opt-in：`bash scripts/cargo_dev.sh build --locked -p hoops-server`。使用固定 Rust 自带的 `ld.lld` 和 `line-tables-only`；不修改默认/release/WASM 的 Cargo 配置。工具链或调试需求不匹配时直接回到普通 Cargo。两种目录并存会增加总用量，以下只比较同一套构建的独立目录体积。

复现：缓存好依赖后，在磁盘目录运行 `node scripts/build_matrix.mjs base lld+line lld+line base base lld+line`。每个场景在临时源代码副本中执行，普通 Cargo 模式测 CLI 和 server 的冷目标、热无改、枚举的一行源码改动、单个测试链接（先预构建测试，再改测试源文件，`--no-run`）。末尾另用 `-Ztime-passes` 测实际 linker 阶段（仅在临时副本的诊断命令启用）。原始 JSONL 位于本机 `~/.cache/hoops-build-matrix-{2CRoiF,dM2P2Z}/`；最后一个候选在首条命令超时后续测，三组均为独立冷目标。冷热均复用已下载的依赖源，构建计时不含联网。

| 场景 | 普通 Cargo 三轮 | lld + 行号表三轮 | 中位数 |
| --- | --- | --- | --- |
| 冷目标 | `79.49 / 92.50 / 82.25s` | `63.89 / 65.90 / 61.18s` | `82.25 → 63.89s` |
| 热无改 | `1.55 / 0.93 / 2.78s` | `0.66 / 0.60 / 3.31s` | `1.55 → 0.66s`；亚秒量级受宿主抖动显著影响 |
| 核心一行 | `15.21 / 16.25 / 22.34s` | `7.57 / 6.91 / 18.00s` | `16.25 → 7.57s` |
| 下游一行 | `8.07 / 9.09 / 10.42s` | `2.65 / 2.72 / 3.12s` | `9.09 → 2.72s` |
| 单个测试源一行，重建二进制 | `5.98 / 5.66 / 6.79s` | `1.82 / 1.00 / 0.89s` | `5.98 → 1.00s` |
| server 链接阶段 | `8.86 / 6.23 / 9.22s` | `0.79 / 0.62 / 0.65s` | `8.86 → 0.65s` |
| 独立目标目录 | 约 `2.15 GiB` | 约 `1.49 GiB` | 减少约 31% |

同环境探索组另测 `lld`、`line`、`rlib` 单变量（`~/.cache/hoops-build-matrix-FVXUZk/`）。仅移除原生 `cdylib` 省约 25 MiB 的原生 `.so` 并缩短该 crate 的链接步骤，但单轮下游时间 `7.83 → 8.08s`、核心 `13.62 → 18.66s`，未观察到整体收益，且直接改 crate-type 会失去现有生产 WASM 产物。保留 crate-type，不把探索性结果计作提速；独立 WASM crate 仍须在 P2 随依赖拆分方案审查。

### P1b 实测：本地开发反馈

本机使用工作区快照与 `target/release/hoops-server`（SHA-256 `4fc62d1f…b03`），4 核 aarch64；每种场景预热一次后采 3 次，工作区和服务数据放在独立临时目录，不触碰现有部署。下表是操作的**不同工作量**，不是相互之间的加速比。

| 场景 | 原始 wall 样本 | 口径与限制 |
| --- | --- | --- |
| 静态资源编辑 → HTTP 完整读到新字节 | `42.92 / 47.89 / 8.43 ms` | 含写文件和客户端 HTTP；波动大，未测浏览器刷新/布局。4 次含预热的服务进程 CPU 共约 `0.01s`，`VmHWM` 8,956 KiB。 |
| 配置保存后 SIGHUP → `/catalog` 显示新值 | `8.29 / 8.08 / 6.03 ms` | 不含编辑文件，含信号和轮询；4 次 reload + 4 次回滚含预热的服务 CPU 约 `0.04s`。 |
| 恢复原配置后 SIGHUP → 旧值生效 | `7.92 / 8.57 / 6.36 ms` | 旧、新比赛分别保留各自赛前规格；更换整个配置目录使用原子符号链接切换。 |
| 预编译二进制启动至健康检查 | `27.31 / 26.30 / 26.49 ms` | 每次新建空数据目录，不含构建，不是 systemd 部署 A/B。 |
| `test_fast.sh` 同一 WAL 精确用例、热无改：默认 / opt-in lld | `0.56 / 0.33 / 0.32s` / `0.58 / 0.39 / 0.43s` | 两边均 1 passed；中位 `0.33 / 0.43s`，热无改没有加速，不混同编译矩阵中的改代码重链接。 |

真实进程信号、非法配置拒绝、配置目录和静态目录的原子切换/回滚、旧比赛规格不变及数据目录隔离由 `node scripts/test_dev_local.mjs` 验证；配额失败与生产禁用由 `server_integration::dev_reload_is_validated_and_only_changes_future_matches` 验证。前者由 `check.sh browser` 在构建当前源码后执行。启动到就绪的热更新会话不修改 `scripts/deploy_local.sh`，两类数据及用量分别核算。样本、脚本和快速测试日志暂存于 `/tmp/hoops-dev-bench.Z88hKx/`。

### P1b 实测：GitHub Actions 关键路径

数据来自 `gh api repos/disaeye/hoops/actions/jobs/<id>` 与各 job 日志（x86_64 `ubuntu-24.04`，4 vCPU），两次 `main` 推送运行，均为**冷缓存且以失败结束**，因此不是绿色基线。时间为秒，按 job 起止与 step 起止拆分；"构建/执行"从日志中的 `Compiling hoops-core`、`Finished … in` 与测试结果行推算。

| 运行 / job | 结论 | 排队 | job 总计 | checkout+工具链 | 缓存恢复 | Playwright | gate | 其中构建 → 执行 | 上传 | 缓存保存 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- | ---: | ---: |
| 12-03 lint | 通过 | 3 | 58 | 16 | 4（未命中） | 0 | 28 | clippy/JS | 0 | 4 |
| 12-03 rust | 失败 | 3 | 150 | 12 | 1（未命中） | 0 | 133 | ≈110 → 14 后在 `court_navigation` 失败 | 0 | 0 |
| 12-03 wasm | 通过 | 3 | 104 | 12 | 1（未命中） | 0 | 80 | 72（含 core 27 + wasm core 20）→ 7 | 1 | 3 |
| 12-03 browser | 通过 | 3 | 163 | 11 | 1（未命中） | 19 | 120 | 105 → 15 | 1 | 4 |
| 12-07 lint | 失败 | 3 | 44 | 15 | 6（前缀部分命中） | 0 | 14 | clippy 后在 `verify_docs` 失败 | 0 | 0 |
| 12-07 rust | 失败 | 3 | 186 | 16 | 0（未命中） | 0 | 167 | ≈153 → 5 后在 `slice_golden` 失败 | 0 | 0 |
| 12-07 wasm | 通过 | 3 | 111 | 16 | 4（未命中） | 0 | 77 | 69（core 26 + wasm core 20）→ 8 | 2 | 5 |
| 12-07 browser | 失败 | 4 | 203 | 18 | 4（未命中） | 44 | 129 | ≈96（core 28）→ 失败于 P2.2 跳转 | 2 | 0 |

`required` 聚合各 2–3s；单次运行的关键路径为最长 job 163–203s，几乎全部是编译。观察到的事实：

- `rust` job 在两次运行中都先于 Post 步骤失败，从未写过缓存（仓库 4 个缓存共 415 MiB，无 `rust` 键）；已有缓存只含依赖（83–148 MB），`hoops-core` 在 rust/wasm/browser 每个 job 都从零重编（每次运行 3 次原生 + 1 次 wasm32，合计约 94s 仅 core）。12-07 wasm/browser 精确键未命中且无前缀回退，全部冷编译。
- 三次失败在本地树各有修复（`verify_docs` 的 `WIRE_V2`、`slice_golden` 夹具哈希、P2.2 跳转竞态），本地 `lint`/`rust`/`browser` 均已通过；用户于 2026-12-10 批准推送，`6f76adb..afc59e9`（18 个提交，含 7 个批次提交）推送后 run `48462987203` 全绿，远端 `main` 由红转绿。

本期改 `ci.yml` 的 `rust-cache` 选项：`cache-on-failure: true`（失败也保存，打破 `rust` 从不写缓存的循环）保留；`cache-workspace-crates: true` 曾落树，**托管 runner 实测无编译复用后已回退**。门禁命令、矩阵、`required` 聚合和证据上传不变，`scripts/ci_workflow.test.mjs` 随 `npm test` 冻结这些结构（含“不启用 `cache-workspace-crates`”）。

托管 runner 实测（run `48462987203`，提交 `afc59e9`，push 事件全量矩阵；attempt 1 = 推送运行，attempt 2 = `gh run rerun`；原始 JSON、日志与逐步表在 `/tmp/hoops-ci-cache-ab/`）。attempt 1：`Cargo.lock` 已变，lint/wasm 仅前缀命中旧键（`…-4648c0a3` / `…-b4a9a455`，无 workspace crate），browser/rust 未命中；四个门禁各保存一份含 workspace crate 的新缓存（119/97/161/172 MB）。attempt 2 四个门禁均**精确命中**新键，但 workspace crate 仍被全部重编/重检（lint `Checking hoops-*` 7 条、wasm `Compiling hoops-*` 8 条、browser 5 条、rust 7 条），被复用的只有 registry 依赖——rust-cache（固定 SHA `d1527c8f`）不对恢复产物做 mtime 修正，而 cargo 对 path crate 以源文件 mtime 判定失效，checkout 后源文件总比恢复的 dep-info 新。job 总时长 att1→att2：lint 46→40s、wasm 113→97s、browser 219→133s、rust 240→223s，run wall 275→216s。有实测收益的是 **`cache-on-failure`**：rust job 此前从未写缓存（基线两次 push 的 rust restore/save 步 0–1s/0s），attempt 2 首次恢复 172 MB 后编译单元 160→7 个（`Finished release` 2m12s→1m40s，关键路径 job −17s）；browser 在 attempt 1 冷依赖下编译 158 个单元 1m41s，attempt 2 仅 5 个 1m01s（−40s）。`cache-workspace-crates: true` 收益为零、成本是每门禁缓存 +5–17 MB，按“无同口径收益即保留原路径”回退。

回退后复测（run `48466016417`，提交 `39a3cd8`，推送前先删除 attempt 1 生成的四份缓存）：attempt 1 的 lint/wasm 仍只是前缀命中旧键、browser/rust 未命中，各门禁保存**不含 workspace crate** 的新缓存 115/80/142/142 MB（比含 workspace crate 时小 4–31 MB）；attempt 2 四门禁精确命中，编译单元与含 workspace crate 配置的 attempt 2 完全相同（lint 0 `Compiling`/7 `Checking hoops-*`，browser 5、wasm 8、rust 7 个 `Compiling hoops-*`），回退无任何编译损失。同一运行内 attempt 1→attempt 2 的 job 总时长（可归因于依赖缓存）：rust 240→211s（160→7 个单元）、browser 215→182s（158→5）、wasm 111→95s、lint 54→43s；两次运行 wall 均 245s（关键路径为 rust job）。跨运行比较（如 browser attempt 2 的 133s 对 182s）含 runner 抖动，不作归因。

本机代理测量（4 核 Neoverse-N1，registry 依赖已命中，仅删除 6 个 workspace crate 的产物后重建；`/tmp/hoops-p1c-probe/cache-*.time`）：dev/check profile（lint 门禁的 clippy）11.87s wall / 11.22s user，release profile 的 `hoops-cli`（wasm 门禁）68.71s / 80.70s，`hoops-server`（browser 门禁）132.36s / 153.88s，热态均 0.09s——这是 workspace crate 若能复用时的本机上限，托管 runner 上因上述 mtime 机制未能兑现；要兑现需让构建以内容而非 mtime 判定 path crate 的新鲜度（如 sccache），另行评审。原始基线 JSON、日志与拆分脚本在 `/tmp/hoops-rust-baseline.wkMcli/ci/`。

### P1c 实测：模拟内核等价优化

两项改动都不改变数值语义：原生 `sha2` 启用运行时检测的硬件 SHA-256 后端（`cfg(not(target_arch = "wasm32"))`，摘要相同），以及 `step_live_tactical_coordinator` 对 legacy `AssignRoles` 绑定的纯函数 `assign_playbook_roles` 加单槽记忆。集成审查发现原版 `(slot, snapshot 地址, playbook 索引)` 键无法识别公开可变配置的原地修改，已修为由当前优先级、槽位和完整分数矩阵的位模式构成的无碰撞键，无堆分配。等价性用 `scripts/sim_reference.sh` 做差分：改动前后二进制各生成 37 个产物（`nba:42`/`fiba:7` 逐拍 HTR1、帧+事件归档、原始流、回放、含意图状态的 192/173 个切片检查点、全切片比较、`verify-chain`、`audit`、50 场 `calibrate`）全部逐字节一致，仅 `slice-export` 摘要中的输出路径不同。逐拍哈希覆盖每拍；意图状态在切片边界（193/174 处）逐字节比对。

同机 4 核 aarch64（Neoverse-N1，具备 SHA2 扩展），四个二进制在临时副本中构建（仅这两项差异），各预热后交错三轮：

| 变体 | `bench` 无头 30,000 拍 | `trace-hashes nba:42`（逐拍 SHA） |
| --- | --- | --- |
| 改动前 | wall 中位 `1.350s`，user `1.340s` | wall `2.590s`，user `2.570s` |
| 仅记忆 | `1.300s` / `1.300s` | `2.570s` / `2.540s` |
| 仅硬件 SHA | `1.350s` / `1.330s` | `1.800s` / `1.770s`（**1.44×**） |
| 两者 | `1.290s` / `1.290s` | `1.750s` / `1.720s`（**1.48×**） |

上表及原先 6 轮 `1.330 → 1.290s` 的记忆测试对应已撤换的地址键，不能作为最终实现的证据。修正后，使用同机两个独立构建（二者均启用硬件 SHA；仅一个有安全记忆）交错三轮：无记忆 wall `1.33/1.33/1.34s`、user 均 `1.33s`；安全记忆 wall `1.31/1.30/1.30s`、user `1.30/1.29/1.30s`，RSS 均约 `5.3 MiB`。安全版 user 中位 `1.33 → 1.30s`（约 **2.3%**），且与已冻结的 37 项参照摘要及三项退出码完全一致；另有针对球员属性、战术权重和优先级原地修改的回归。硬件 SHA 的原三轮每轮少 `0.78–0.81s`，一致；无 SHA 扩展的主机会回退软件实现（无收益亦无变化），x86_64 CI 上的收益未测。`run --hash-chain`、`whatif` 与 Live 路径同样使用该哈希，但未单独计时。`check.sh wasm` 通过（22 页、0 增长、两场逐拍一致），`check.sh rust` 500 通过、`physics_budget` 零分配与架构守卫保留，`calibrate` 输出不变（既有 5 项不达标不变）。

未做项的实测与处置（隔离探针 `/tmp/hoops-p1c-probe/`，仅公开 API，输入为冻结 `nba.spec`）：裁剪 Stage 8 帧投影——在 hash-only（`NullSimSink`）整场 NBA 中对 step 之后的同一状态重复调用 `build_frames(t)` 计时，三轮均为 30,460 拍、step 累计 2,052–2,054 ms、投影 11.5 ms，占 **0.56%**（0.38 µs/拍）；`last_public_frame`/`last_debug_frame` 又被 `EngineCheckpointSnapshotV2`（`checkpoint.rs`）与恢复边界消费，改成惰性投影需保检查点字节不变却最多省 0.56%，**不准入**。流式规范化哈希——只省一次 5.8 KB 缓冲拷贝，远小于哈希本身，未改。`StreamingCalibrationObserver`——单场缓冲输出实测 8,177,704 B（30,462 公开帧×124 B + 30,462 调试帧×128 B + 3,133 事件×160 B ≈ 7.8 MiB），但 `evaluate_realism_batch` 在帧/事件循环之后调用 `project_match_analytics(&spec, &sink.public_frames, None, &sink.events, …)` 整体消费这两个缓冲区，仅把 boxscore/ledger 改成流式观察者**一个字节也省不下**；要真正流式必须重写 analytics 投影，会改变浮点累加顺序，而 50 场校准 JSON 必须保持逐字节相同（当前 exit 1、5 项既有 miss）。复测最终 CLI（`e58ae1ef…`）：4 线程 wall 19.23s / RSS 160,948 KiB，1 线程 69.60s / 55,748 KiB，JSON 与参照 `ae386a49…` 逐字节一致。替代方案：若内存成为问题，先降低校准的 rayon 并行度（1 线程省约 105 MiB，耗时 ×3.6），或另行批准把 analytics 投影改为流式并做逐字节差分；本期**不实施**。原始样本与二进制摘要在 `/tmp/hoops-sim-ab/`，差分产物在 `/tmp/hoops-sim-ref/`。

### P1c 实测：响应分段与热视图

打点不改线上协议：编译 `--features live-trace` 且设置 `HOOPS_LIVE_TRACE=1` 时，LiveActor 对每个已发布帧在 stderr 输出 step 批结束、WAL 耐久确认与广播入队三个 Unix 微秒时间戳，WS 会话在 socket 写入后再输出一条；`scripts/live_ws_probe.mjs` 用同机 Node 客户端按 `(sim_id, tick)` 对齐到达时刻。该打点使用同步输出，会扰动调度，以下只作诊断而非生产无探针尾延迟。负载：8 场 pace=5 直播、32 个连接（每场 4 个：主教练、客教练与 2 位观众）、每秒每场 `GET /boxscore` 与 `GET /events?after_event_seq=…&limit=90`（Viewer 直播视图的实际轮询）。下表把原来不同配置的采样误写为“两轮一致”；实际数值分别来自 `/tmp/hoops-ws/s1-g8.json`（8 连接）及 `/tmp/hoops-ws/s4-g8.json`（32 连接），不构成同配置重复测量：

| 分段 | p50 | p95 | p99 | max |
| --- | --- | --- | --- | --- |
| step 批结束 → WAL 耐久确认（含 2 ms 组提交窗口） | 2.25 | 2.4 | 2.8 | 6.2 |
| 耐久 → 广播入队 | 0.05 | 0.13 | 0.20 | 0.55 |
| 入队 → 首个 socket 写入 | 0.10 | 0.27 | 0.93 | 5.5 |
| 入队 → 同一比赛的最后一个连接写入（32 个连接、每场 4 个） | 0.40 | 2.1 | 7.3 | 17.6 |
| 写入 → 客户端收到（32 连接） | 0.5 | 2.1 | 5.7 | 16.5 |

质量项全部成立：10,500 帧 0 缺失、0 乱序，每拍 4 个连接全部到达，主教练只收到 side 0 的 170 B `0x03`、客教练只收到 side 1、观众 0 条；服务端 CPU 0.5 s/8 s，RSS ≈25 MiB。另一个曾出现的 ~40 ms 客户端尖峰在加入写入时间戳后的三轮中未复现，归为宿主噪声，不作结论。最大帧间隔 ≈5.0 s 是挑战窗口的设计停顿。

热视图：`/boxscore` 与 `/events` 原先对 actor 做 `query_state()` 全量快照（克隆全部事件+解说、尾部帧、调试帧），再在 handler 丢弃。现改用 `GetLiveView`，actor 只克隆 boxscore 与水位之后的事件（与 `GET /events` 相同的分区语义，上限 1,000）。同负载端到端 A/B（三轮交错）在该规模**测不出差异**：`/boxscore` p50 4.8→5.1 ms、`/events` 5.3→5.0 ms，第 1300 拍时全量快照只有约 250 KiB，时延由 HTTP 开销主导。actor 级同工作量 A/B 在虚拟时钟推进到第 6003 拍（619 个事件）后各 300 次交错：`query_state` 153 µs/次 → 热视图 24 µs/次（6.4×），且随事件数线性增长；`server_integration` 的 `live_hot_view_matches_the_full_snapshot_without_cloning_it` 断言 7 组水位/上限组合的 boxscore 与事件窗口与全量快照逐项相等。共享帧编码未做：每帧编码包含在 0.10 ms 的入队→写入内，32 连接下无收益可测。

WAL 组提交等待（p50 2.25 ms）是耐久先于可见的既有设计，本期不改，留作 P2 ⑥ 的输入数据。两套真实 Chromium 套件、lint、默认与 `--all-features` 的 `server_integration` 均通过；样本在 `/tmp/hoops-ws/`。

**打点隔离**：原实现即使默认关闭，也在热路径保留环境变量判断，开启后每帧同步写 stderr 可能阻塞 actor。现把代码隔离到仅诊断构建的 `live-trace` feature，默认发布版不含该逻辑。两种 feature 配置均未开启日志的 3 轮交错、8 场/32 连接测试：默认版服务 CPU `0.50/0.51/0.50s`、带 feature 版 `0.50/0.52/0.48s`；p99 skew 分别为 `3.155/2.137/2.030ms` 与 `2.024/1.967/4.594ms`，无可判定的性能差异。每轮 10,500 帧、0 丢失/乱序、轮询错误 0。该 A/B 只验证 feature 编译开关且日志未打开，不代表日志开启时无成本。

### P1c Viewer 探测与未通过的候选

`node scripts/viewer_frame_probe.mjs --seconds 4 --out RESULT.json` 使用同一 release server（二进制 SHA-256 `4cd740ca4b64cd8ba2940e366f504b9b9d112924260c353c35df43bda7ed98eb`），在同一 aarch64 4 核环境采集真实 Chromium 桌面/模拟手机的直播和完整录像（后者从第 12000 拍开始）`TaskDuration`、`ScriptDuration`、rAF 和页面错误。每个候选以独立的静态目录、同一探针及服务端，按基线/候选/候选/基线/基线/候选交错；原始 JSON 和 `/usr/bin/time` 结果在 `/tmp/hoops-viewer/`。rAF 的 60 Hz 帧槽是估算，不等于物理显示器实测掉帧；Node 的 max RSS 不包含所有 Chromium 子进程。以下是每 4 秒采样中位值，除特别标注外不应外推为其他设备结论：

| 已回退候选 | 代表同场景：基线 → 候选 | 结论 |
| --- | --- | --- |
| 标签 `measureText` 缓存（检测包装会扰动计时） | 桌面录像主线程 `1.278 → 1.389s`，脚本 `0.368 → 0.405s`；调用数中位 `4840 → 10` | 省调用数不等于省时间，未准入 |
| 避免重复写相同 scorebug 文本 | 桌面直播主线程 `1.546 → 2.052s`，脚本 `0.392 → 0.554s` | 环境抖动明显，无同口径可证收益 |
| 直播批次仅更新变化的 slider 上限（6 秒） | 桌面直播主线程 `2.479 → 2.681s`，脚本 `0.672 → 0.717s` | 无收益，未准入 |
| Canvas `copy` 合并清空与底图 | 桌面录像主线程 `1.096 → 1.076s`，脚本 `0.327 → 0.349s` | 改善接近噪声且分项有升有降，未准入 |
| 预计算球员短名（5 秒） | 桌面录像主线程 `1.345 → 1.367s`，脚本 `0.402 → 0.397s` | 无整体收益，未准入 |
| 单拍 `Path2D` 轨迹缓存 | 桌面录像主线程 `1.102 → 1.122s`、手机录像 `0.857 → 0.823s`；同拍桌面/手机截图逐字节一致 | 收益因场景而异，保留 Path2D 的内存成本未能用一致的主线程收益证明，未准入 |
| 预合成透明轨迹位图 | 同拍截图与基线不同；基线/基线相同 | 绘制等价性不成立，未准入，未做性能采样 |

上述候选均已回退。随后针对度量缓存去掉 JSON 序列化与逐次 LRU 调整，改为按 `font → DPR → text` 的有界 512 项缓存、满时清空，并在字体加载完成或失败时失效。新旧使用相同 server（SHA-256 `438adbc5cb7f27917acc26313bf4e05571f77f72d5d5150fb20b1b1e45b006c8`）和未包裹 `measureText` 的探针；每场 5 秒，同样按 B/A/A/B/B/A 交错，三轮均正常退出。下表时间为 Chromium CDP 指标，RSS 为所有 renderer 进程采样结束时的合计而非峰值，堆数据仅为采样点。`TaskDuration` 并非 CPU profiler 的单线程用户态时间；60 Hz rAF 缺口仍为估算：

| 场景 | 主线程 TaskDuration 中位 | ScriptDuration 中位 | rAF >25ms（各轮） | renderer RSS 中位 |
| --- | --- | --- | --- | --- |
| 桌面直播 | `1.949 → 1.895s` | `0.513 → 0.469s` | `1/1/1 → 1/1/1` | `222348 → 179884 KiB` |
| 手机直播 | `1.452 → 1.410s` | `0.381 → 0.378s` | `1/1/1 → 1/1/1` | `181004 → 180780 KiB` |
| 桌面录像 | `1.354 → 1.277s` | `0.393 → 0.344s` | `1/1/1 → 1/1/1` | `197220 → 185472 KiB` |
| 手机录像 | `1.047 → 1.033s` | `0.284 → 0.283s` | `1/1/1 → 1/1/1` | `181340 → 181400 KiB` |

桌面录像三轮 TaskDuration 均下降（每轮约 `0.05–0.14s`），实测收益约 5.7%，不是 100×；手机录像结果波动、未能证明独立收益。采样中 rAF 长间隔基本不变、零 long task，不能声称减少掉帧。两种视口同一录像第 12000 拍 Canvas 截图与原实现逐字节相同，额外的缓存单测覆盖 key、容量、清空和禁用；两套真实 Chromium 门禁均通过，覆盖侧车、角色、直播暂停恢复、回放和移动/桌面。记录 `/tmp/hoops-viewer/{mb,ma,xb,xa}{1,2,3}.{json,time}`。候选 `court-labels.js` SHA-256 `93627400786bc4b37c377c1c7addc1cad58b6dad3cd3b38010282c4cfa6adfbe`、`renderer.js` SHA-256 `4e677e2eb114cc7c34777a52a3465ed4023ff4444834919340c1e40eaa497c1b`，缓存上限是条目数而非字节配额。

### P2 crate 拆分：首个最小原型（未准入）

在 `/tmp/hoops-p2-crates/{base,split}` 对同一 P1 工作树作独立副本；split 仅把自包含的 `canonical_le_bytes.rs` 移到新 crate `hoops-canonical`，原路径用 `pub use` 兼容，依赖为 `hoops-core → hoops-canonical → thiserror`，无反向依赖。`cargo check`、原 `m0_core`（13 passed/1 ignored）和架构边界（6 passed）通过；NBA 42 的 500 拍 HTR/spec/摘要一致。这不是生产 WASM 整场兼容性验收，因性能已失败未继续扩大验证。

使用相同 Rust 1.99.0、开发 profile、依赖与 4 核机器，CLI 两侧独立构建后按 B/S/S/B/B/S 三轮交错，改动均只追加注释：

| 改动 | 基线 wall / user | 拆分 wall / user | 中位与判断 |
| --- | --- | --- | --- |
| engine 一行 | `9.26/9.23/7.76s` / `5.56/5.56/5.60s` | `9.63/8.08/9.09s` / `5.75/5.56/5.62s` | wall `9.23 → 9.09s`，噪声内；相同下游 crate 均重编 |
| HTR codec 一行 | `8.63/8.87/8.26s` / `5.62/5.60/5.56s` | `9.12/8.44/9.78s` / `5.55/5.54/5.60s` | wall `8.63 → 9.12s`，未加速 |

两边首次冷目标分别 `38.32/38.74s`（仅一轮，非完整冷 A/B）；测试构建前目录 `1048128/1048524 KiB`。锁文件只增加本地 crate 和其依赖；切分未进入主树。原始日志、摘要及原型在 `/tmp/hoops-p2-crates/`，target 在 `~/.cache/hoops-p2-crates-targets/`。由于未满足同工作量收益，**首轮最小原型不合入**。

### P2 crate 拆分：`hoops-spec`（已准入）

第二步把 `enums`、`commands`、`tunables`、`config_ir` 四组配置领域类型连同各自的 `wire_schema_v1` 编解码和 `CanonicalLeBytes` 本体、信封头移入新 crate `hoops-spec`（依赖仅 `serde`/`thiserror`，dev 依赖 `serde_json`）；`hoops-core` 原模块路径全部改为重导出，生产 ABI 与公开路径不变。前置已完成 `intent_state` 去环（见下）。架构测试新增：`hoops-spec` 不得含任何 workspace 依赖、`hoops-core` 对应文件只能是重导出且不得重复定义。`verify_docs.mjs` 的常量来源路径同步到新 crate。

同机 4 核、Rust 1.99.0、开发 profile，CLI 独立冷目标后按 B/S/S/B/B/S 两轮交错（各 6 次，第二轮 3 对），每次只追加注释：

| 改动 | 基线 wall | 拆分 wall | 中位 / 配对 |
| --- | --- | --- | --- |
| `wire_schema_v1/htr.rs` 一行（可比 5 对） | `9.22 / 9.15 / 9.45 / 8.83 / 8.22s` | `7.61 / 8.81 / 7.53 / 6.82 / 7.06s` | `9.15 → 7.53s`（**17.7%**），5/5 更快；user `5.59 → 4.81s` |
| `engine/mod.rs` 一行（3 对） | `8.06 / 8.69 / 7.92s` | `7.34 / 6.74 / 7.10s` | `8.06 → 7.10s`（**11.9%**），3/3 更快；user `5.56 → 4.80s` |

冷目标 `38.69 → 38.14s`（单轮，无结论），目录 `881256 → 875344 KiB`。另两轮冷构建后的首次样本（`27.24/26.90s`）两边同时异常偏慢，已单列不计入。原型生产 WASM 契约验证通过（冻结 ABI memory + 14 函数、无导入、22 页、0 增长，NBA/FIBA 整场逐拍一致）。收益来源是改动核心时无需重编配置编解码，属于**工作量变化**，不是单核加速。原型与样本在 `/tmp/hoops-p2-model/`。

合入主树后的验证（`/tmp/hoops-p2-gates/`）：`lint` 退出 0（50 Node 测试、文档校验路径已更新）；`rust` 退出 0，60 个目标 504 通过、0 失败、8 ignored，含 1 个 compile-fail doctest（比 P1 多出 2 个新架构守卫用例）；`wasm` 退出 0，NBA/FIBA 生产 WASM 冻结 ABI、22 页、0 增长、整场逐拍一致；`browser` 退出 0，两套真实 Chromium 通过。正式 CLI 的 `sim_reference.sh` 37 个整场产物与 3 项退出码与 P1 参照完全相同。产物：CLI `162a84df5f82a4cb81faea14c93b6b033d66ec75ae3c3920ec40313f81301499`、server `017b5a39dcd9d8bee2454e1f96093acbd1fcaabdef2a9d9397ad32fd36c23ccf`、WASM `92d029d7101c4359b60f8c582cd6ef18b4f010bac198fdf000b17b1a460c61df`、`Cargo.lock` `b1119cff2107b6c001d409020265b213d6a4508bd5d9b077d37d88abba1d8a79`。回滚方式为删除 `crates/hoops-spec` 并还原 `hoops-core` 的重导出文件与 workspace 列表；该原型的首轮版本曾因 `cargo check` 不编译 `cfg(test)` 单测而漏掉 `serde_json` dev 依赖，已由全目标检查修正。

更大拆分不能把 `wire_schema_v1/` 机械移到依赖 domain 的另一 crate：PSM 中 `impl GameState`、`impl PlayerRuntimeState`、`impl GameRecordEventV1`、`impl MatchInitSpecV2` 等固有方法和对 `TeamDefensePlan` crate-private 成员的访问跨 crate 均不成立。仅抽取编码 trait 会触发孤儿规则/公开方法兼容问题。已单独完成第一步去环：将 `SwitchIsoState`、`StrictActorState`、`StrictPolicyState`、`HoldCommitment` 的定义移到 `intent_state`，保留原有公开路径的重导出；INT1 codec 不再依赖 `engine`。新增架构守卫验证 domain/INT1 codec 不引用 engine，编译断言检查旧类型路径；全 core lib 168 passed、架构守卫 7 passed、m0 13 passed，37 个整场差分产物及退出码均与 P1 参照相同。这只是拆分前置重构，不是一个已交付的新 crate，也不声明构建加速。

#### 后续最小“类型 + 固有 codec” crate 原型：不准入

按下一步任务，在 `/tmp/hoops-p2-intent-crate/{base,split}` 从同一 P2 工作树建立隔离副本，只尝试把 45-byte `SelfCoachFrameSidecar` 叶子类型及其定长 LE codec 从 `hoops-core` 移到 `hoops-intent`；主树未改。proto `hoops-intent` 只依赖已拆的 `hoops-spec`（canonical reader/writer），没有反向依赖；`hoops-core::intent_state` 和 `wire_schema_v1::sidecar` 继续重导出原路径。由于清 decision 是 engine 生命周期而非 wire codec，原型审查后把该 helper 留在 core intent 层，并由 `engine/mod.rs` 调用，避免 PIM→PSM 反向依赖。

验证：新 crate 2 个单测通过（45 B、LE 字节、默认 sentinel、round-trip、截断和 reserved padding 拒绝）；旧 core re-export golden 在基线/拆分分别产生相同 45-byte hex `040302010103012efb041a04250002ceffe8030002010403070c01024d00000003030201000000000000000000`；8 个 architecture boundaries 与 m0 golden 13/13 通过（另 1 generator ignored）；`cargo check -p hoops-core --all-targets` 和非增量 Clippy 无 warning/error。两棵 release CLI 的 frozen `sim_reference.sh` 全部产物 SHA 与 exit-status 文件一致；production WASM 两条 rule 的对照日志完全相同（15 exports、无 imports、22 pages、无 growth、NBA 30,462/FIBA 25,372 ticks hashes）。开发热 check 三次交错：基线 wall `2.29/2.34/2.34s`、user `1.87/1.88/1.88s`；拆分 `2.43/2.31/2.31s`、user `1.94/1.86/1.86s`，中位 wall `2.34→2.31s`、user `1.88→1.86s`，属噪声范围且每边均重编 hoops-core；release CLI 冷构建单轮 `79.37s / 187.70s user` vs `81.20s / 188.69s user`，拆分略慢；生产 WASM 冷构建 `35.83s` vs `42.41s`。原型依赖检查与全量产物等价成立，但微小候选没有证明工程收益，增加 crate 和发布/锁文件维护成本，故**不准入**。源码、A/B target time/RSS、完整 reference、WASM logs 与摘要冻结在 `/tmp/hoops-p2-intent-crate/`。该结论只覆盖 sidecar 最小叶子，不证明更大的 EngineIntentState 或核心 PSM 分拆无收益。

这次最小候选没有通过准入，因此**不继续扩大拆分，不动主树**；只有新边界能明显减少真实高频开发重建且保持状态/PSM 所有权与生产 ABI 时才重新评估。不能把尚未拆分的更大 State+Codec 工作按完成核销。

### P2 WASM 分片：伴生验证器（已准入，门禁不变）

生产 `hoops_core.wasm` 只有从规格启动的入口，冻结的 15 个导出是红线。因此新增仅显式开启的 `wasm-verify` 特性：`cargo build --locked --release -p hoops-core --target wasm32-unknown-unknown --features wasm-verify`（**必须用独立的 `CARGO_TARGET_DIR`**，如 `target/verify-wasm`，否则会覆盖生产产物），增加 `hoops_engine_from_checkpoint` 共 16 个导出；生产构建不含该特性。`hoops-cli trace-hashes` 新增 `--out-checkpoints DIR --checkpoint-every N`：引擎构造时即执行第 0 拍的 Stage 8，所以每个锚点都是**某一拍开始前**的状态，按实际 `sim_tick` 命名并记录 `next_ingress_seq`，默认关闭时命令行为不变。

`node scripts/verify_wasm_shards.mjs SPEC HTR --wasm VERIFIER --anchors DIR [--workers N]` 校验清单摘要与规格哈希后，把 `[anchor_i, anchor_{i+1})` 分配给 worker 线程，各自恢复后逐拍比对三类哈希，并检查恢复后页数 ≤ 64 且段内无增长。两个规则集 4 个锚点全部通过：NBA `1..30461`、FIBA `1..25371` 每拍一致；系统命令序号跨分片连续（NBA `1..17 | 18..24 | 25..34 | 35..44`，FIBA `1..9 | 10..19 | 20..31 | 32..45`），证明检查点携带了命令水位；恢复后的检查点与原生文件逐字节相同（含 `write_fields(true)` 的 V2 字段），`-0.0 → +0.0` 的规范化发生在规范编码两侧，未造成分歧。`wasm_step.mjs` 把 PostWhistle 系统命令驱动抽成两套验证器共用的模块（单测冻结 25 字节编码），生产 `verify_wasm.mjs` 行为不变并继续作为门禁。原生侧另有回归：第 1000 拍检查点经编码往返恢复后 500 拍哈希与连续运行相同。

同机 4 核、同一原生 spec/HTR、3 轮交错：

| 场景 | 生产整场 `verify_wasm.mjs` wall | 分片 wall（4 worker） | 中位 / user CPU |
| --- | --- | --- | --- |
| NBA 单规则 | `6.67 / 6.67 / 6.78s` | `2.32 / 2.77 / 3.51s` | `6.67 → 2.77s`（2.41×）；user `7.18 → 8.09s` |
| FIBA 单规则 | `5.32 / 5.58 / 5.60s` | `2.16 / 2.89 / 2.46s` | `5.58 → 2.46s`（2.27×）；user `5.96 → 6.76s` |
| 两规则并行（含原生轨迹生成） | `9.05 / 8.93s`（`verify_wasm_matches.sh`） | `4.44 / 4.21s` | 约 2.1×；user `17.0 → 14.5s` |

这是**硬件扩容**（多 worker 并行），不是单核提速；user CPU 不降。伴生验证器需额外约 35s 的 wasm32 构建，CI 冷缓存下加入门禁会净增耗时，且 `wasm` job 的关键路径本就被编译主导，因此**不加入 `check.sh wasm`**，仅作为开发期可选检查；生产整场门禁原样保留。开发中发现并修正了一个锚点语义错误（把构造后的状态标为第 0 拍，导致 ≥8000 的锚点错开一拍），已由锚点标注与原生回归测试钉住。证据与日志在 `/tmp/hoops-p2-wasm/`。

### P2 Viewer Worker：主线程减负，但总成本上升，未准入

在独立 Viewer 目录复用现有绘制器，把 Canvas 2D 转交给 OffscreenCanvas worker。DOM、鉴权、网络解码、比分、书签和筛选保持主线程；每次只发送已投影的局部绘制参数（最多一个在途、一个可替换待绘制请求），不把 token、全局 sidecar map 或额外角色数据交给 worker。用 URL 开关在转交前选标准 Canvas 作为回退；**不是**转交后无刷新故障回退（同一 HTMLCanvasElement 不能重新取得 2D context）。原型未改仓库 Viewer。

同一服务器二进制 `6538fe7c39fcb8d3d9d8c5b3c447b5d1dac2e370664c9900e728ac1e38409a96`，Playwright 1.65.1、真实 headless Chromium，桌面 1280×800、手机模拟 360×760/DPR2；NBA/42，直播 5×，录像 1× 从第 12000 拍启动。A/B/B/A/A/B，每场景采 3s，六轮退出 `0`，下表为中位数：

| 场景 | 主线程 CDP `TaskDuration` | 浏览器进程合计 CPU | renderer RSS 采样 |
| --- | ---: | ---: | ---: |
| 桌面直播 | `1.127 → 0.625s` | `3.47 → 3.70s` | `186,712 → 213,688 KiB` |
| 手机直播 | `0.859 → 0.481s` | `1.62 → 1.81s` | `171,928 → 190,436 KiB` |
| 桌面录像 | `0.786 → 0.303s` | `1.89 → 1.95s` | `188,124 → 206,048 KiB` |
| 手机录像 | `0.622 → 0.274s` | `1.21 → 1.31s` | `179,776 → 195,448 KiB` |

Worker 绘制调用累计 `125–181ms`、主线程 `postMessage` 累计 `36–42ms`（独立计时，不是系统 CPU，也不可与 CDP 直接相减）。浏览器 CPU 是采样前后同 PID 差值，RSS 是 renderer 合计的结束采样、非峰值。rAF 间隔大于 25ms 基线每场每次 1 个，worker 除一轮手机直播为 2 外相同；无长任务，录像有一轮 1 个待绘制请求被替换。不能把 rAF 回调或 worker ACK 当作物理呈现帧。结果显示正常负载下已经接近目标回调率，**主线程减少 44%–61%，但未换来可测的掉帧改善，总 CPU 与 RSS 上升**。

视觉/交互：桌面和手机同拍截图逐字节相同，桌面冷启动关闭 worker 后亦与基线相同。两套现役 Chromium 对照均通过；worker 的 p22 原样通过，九张归档/观众截图相同，另一个直播截图不同且未固定拍号。标准移动套件在 `getContext('2d')` 读取已转交画布时失败；隔离副本改为从实际合成截图取同样的主客颜色像素后通过完整交互，**没有**改现役门禁。该原型没有证明运行时换 Canvas 的错误回退、角色切换的在途帧清空或物理设备端掉帧改善。证据及原型在 `/tmp/hoops-viewer-worker/`。保留 P1 Canvas 路径；后续只有在实际受压场景能改善长任务/呈现并控制总 CPU/RSS，才评估接入。

### P2 GPU 验收：阻塞 / 未完成（缺少可用计算 GPU）

**GPU 任务尚未完成，CPU 扩容数据不能替它核销。** 本轮重新探测仍没有可访问的计算 GPU：Vulkan `vkCreateInstance` 为 `VK_ERROR_INCOMPATIBLE_DRIVER (-9)`、OpenCL 平台数为零、无 CUDA loader、`/dev/dri/renderD128` 返回 `EACCES`（本轮输出与历史探测 `/tmp/hoops-gpu-p2/availability.txt` 一致）。当前没有可执行并验收的 GPU kernel，故缺设备 FP64、舍入/非融合/次正规数、逐位/逐拍等价、输入输出传输、launch/sync、分支发散、同任务端到端吞吐及相应 GPU wall/CPU/RSS/校准证据；不得用 CPU 线程或浏览器 WebGPU 替代，也不把“无 GPU 交付”标成完成。

为补足 CPU 扩容的负载边界，本轮使用冻结 release CLI `21f9a6d18ae50e42df4cc67aaa8ac0cfaa5a751d25ad3e128c97b87c20fd3339`、affinity `0-3`、Neoverse-N1，做同一 NBA `audit --games 4 --seed 42 --exp-id 11` 的 `RAYON_NUM_THREADS=1/4` A/B/B/A/A/B 三组交错。六个 4,396-byte JSON SHA 均为 `91efae0f724b84ed0b3080c0f9ce8713ffd76c5403bdba14b103c2a942c4da2d`，全部退出 `0`。1-thread wall `15.98/16.02/16.00s`，4-thread `4.41/4.40/4.45s`，中位 `16.00→4.41s`（3.63×）；user `15.89–15.97s` / `15.95–16.01s`，VmHWM `37,932–40,060` / `94,488–95,852 KiB`。同工作量输出逐字节一致，换来更低 wall 的同时 peak RSS 约增至 2.4×；结果在 `/tmp/hoops-gpu-p2/cpu-4game-rerun-with-rss/results.json`。这仅证明当前小批 CPU 并行扩容，不是 GPU、单场加速或大批 audit throughput 交付。

先前的 `games=2` 六组小样本和 50-game calibration 单对记录仍保留在 `/tmp/hoops-gpu-p2/`，但没有作为本轮重新验证的值。校准两次历史均 exit `1`、保持既有 5 项 miss，而且不等价于 audit 吞吐，也不证明 GPU。

**解除 GPU 阻塞的必要条件**：提供用户态可访问且可运行真实 kernel 的 GPU，确认原生 FP64 后，在同设备验证非融合/次正规数及逐位算术；分别测 kernel、传输、初始化、launch/sync 和分支发散；再以同固定种子任务、同输出格式对比同机 CPU，交错多轮记录 wall、CPU、RSS、退出码、完整产物差分，并通过适用跨端整场和 50 场校准。具备条件前 GPU 子任务保持未完成；CPU 扩容仅单列报告，不替代 GPU 交付。

### P2 确定性 SIMD：CCD 无写入扫描原型，未准入

CCD 的碰撞簇冲量会立即改变后续配对看到的速度，不能跨这些配对批量计算。仅原型化只读 TOI 扫描的两路 NEON：从 AoS 构造栈上 SoA，按旧顺序计算 `c`、`b`、`a`；分支、`libm::sqrt`、最小值归约与奇数尾均保持标量旧顺序，不用 FMA。13 点势场需保留 `libm::hypot`/`exp`、累加顺序和候选平局规则，不能将换近似函数当作等价 SIMD。

同二进制、同一批 16,384 组 10 人密集/稀疏输入（另含接触、重合、带符号零），每次 75 轮，A/B/B/A/A/B。1,179,648 个 lane 结果与 180,224 个归约逐位一致，标量扫描在原生与独立 wasm32 探针的摘要相同 `45a5acfa68967666`；这不是完整比赛跨端验证。Neoverse-N1 上标量 `588.787 / 590.667 / 592.950ms`，NEON `584.852 / 586.069 / 587.321ms`，中位 `590.667 → 586.069ms`（约 **0.8%**，仅微内核，含 SoA 构造），user `0.59 → 0.58s`，VmHWM `8,004–8,068 / 8,004–8,672 KiB`，退出均 `0`，计时工作负载摘要 `8f6ad29de1c4475a`。源码、命令产物摘要和逐轮数据：`/tmp/hoops-simd-p2/`。

即使假定该内核占用全部比赛 CPU，此样本的改善也只有约 0.8%；不足以引入第二套平台特化路径。**保留标量，不改数值或夹具。** 未生产接入，未声称跨端整场、规则策略矩阵或校准验收。后续候选先证明真实热路径收益，再跑 CCD 零分配、生产 WASM 逐拍、完整产物差分与 50 场校准；任何次序、舍入或近似变化单独提审。

### P2 WAL：提交延迟归因与迁移准入条件（未改落盘协议）

现行 WAL 已有二进制帧头与 CRC，只有 `WalRecord` 负载和双清单正文用 JSON。提交顺序为：收首条后最多等 2ms 或凑满 128 条；在暂存清单上分配全局/场次序号；追加帧并 `sync_data`；写另一槽临时清单、`sync_all`、rename、同步父目录；然后更新内存清单、向 actor 确认，actor 才可发布。写入出错时 store 拒绝后续写入；若故障发生在 rename/目录同步附近，调用方收到错误不代表未提交，必须由重启后的清单裁定。现行压实在同一个 committer 内读全量再写保留记录；场次恢复 API 每调用一次便读 `wal_log.bin` 全量、校验帧并筛选自己的记录。当前服务启动执行 `open` 的单遍流式验证，并不调用该逐场恢复 API（`live_handles` 初始为空），因此不能把共享逐场扫描的潜在收益计为现有服务器启动收益。分段可瞄准压实与日后批量恢复，**不自动减少组提交或同步次数**。

诊断：同一固定二进制、8 场 NBA（seed 100–107）、pace=5、32 个 loopback 客户端，隔离目录上 tmpfs/ext4 按 A/B/B/A/A/B 各采 3 次、每次 4 秒。未打点的发行构建六次均退出 `0`、无缺拍/乱序/查询错误；tmpfs 每次 7,568 帧，ext4 为 7,608–7,628 帧（定时窗口不是逐帧等工作量 A/B）。server CPU `0.34–0.37s` / `0.51–0.53s`；VmHWM `26,136–27,980` / `27,120–27,820 KiB`。使用固定的早期 `live-trace` 二进制（同一 WAL 实现、不是上述发行二进制）重复六次：step 完成→耐久确认 p50 `2.244–2.253` / `8.191–8.242ms`，p99 `3.137–3.356` / `15.806–20.497ms`。另在发行构建上用 `strace` 诊断一次 ext4 与 tmpfs：ext4 `wal_log.bin` fdatasync / 清单 fd fsync / WAL 目录 fsync 的单调用中位数分别 `4.76 / 4.54 / 2.93ms`，tmpfs `0.037 / 0.022 / 0.032ms`；ptrace 扰动明显，这三个中位数不能相加当请求耗时。**tmpfs 对照用于分离物理存储成本，不是耐久性等价的优化。** 尚未测得二进制 codec 或分段改造的收益。命令、二进制/配置摘要、逐轮 JSON、系统调用原始日志见 `/tmp/hoops-wal-p2/`。原 WAL 单元回归 8/8；未把既有单测当成新落盘协议的断电证明。

已完成的隔离介入原型（不是正式准入实现）在 `/tmp/hoops-wal-p2/segment-proto/`：SWM1 manifest 摘要/CRC + 双槽 latest-valid 选择；每个 segment 用不可变文件名，封存并校验写入的仍是现行 v1 帧字节，记录首/尾全局 WAL seq、字节数和 SHA-256；封段文件 `sync_all` 后 sync 目录，再按原子替换发布 manifest；恢复时校验全部被引用的段头、seq 连续性、长度与 digest；仅对无 manifest 引用的 orphan 做显式回收。原型故障注入复跑 `cargo test --locked` 通过 4/4，覆盖旧帧字节 round-trip、segment/manifest short-write、file sync、rename、directory sync、CRC/SHA 损坏、尾部附加/截断和 orphan 回收。现役 WAL 的 commit/recovery 用例另复跑通过 8/8。该试验**仍未获准接入**：manifest 仍为 JSON，未映射现行 WAL 清单的每 slot lease/checkpoint/global/sim 水位、检查点封存/轮换、并发恢复及直播 API；无专用可破坏块设备，未做物理断电，kill/reopen 只证进程故障；不构成可替换的耐久协议。

补充测量边界：原生 WAL 每 5 秒多个 writer 分批提交，batch 聚集日志文件 `sync_data` 与一个/两个 manifest sync 的 p50；strace 的 fsync/rename/目录同步发生在 ptrace 下，计时扰动且只做一次诊断。2ms 等待上限是队列策略，不是 2ms 固定延迟。现有单测在 `target/release/deps/hoops_server-…` 直接覆盖组提交错误、manifest 失败、损坏帧、遗漏 committed tail、uncertain truncate、checkpoint compaction 与 reopen sequence 不复用；此次复跑 8/8 WAL 单测。不注入块设备断电，不证明实际硬件 flush 语义。另在隔离 `/tmp/hoops-wal-p2/legacy_bridge/` 从真实 release-test 的旧 store（43,002-byte `wal_log.bin`、双 v1 清单、checkpoint/spec/config）取只读副本，逐字节封入/解封原型 segment 并比对 SHA `fa69d3e7…`，再由现役 opener 与 `recover_simulation_from_wal` 成功打开该临时副本（authoritative seq 46、checkpoint 已应用、tail 0）。这证明旧布局仍被生产 reader 接受、原型可无损搬运 frame bytes；不是新 manifest 双读迁移，更不是断电测试。

准入顺序：① 先用同一份真实 WAL 与检查点，测试可回退的、**不改持久布局**的共享恢复扫描或流式压实，量化启动 wall、扫描字节、RSS、前台提交尾延迟与同步开销；仍须保留每个 active slot 的检查点身份、lease、global/sim 序号、水位与最终回放等价。② 只有在扫描/压实确为瓶颈且用户批准外部落盘契约后，才把隔离原型扩成双读/读旧单写新工具；先验证 WAL tail、checkpoint files、manifest WAL seq 边界与重新挂接旧 store 的迁移脚本，再考虑生产切换。③ 迁移需停写及近切换点完整 v1 快照；有新格式已确认提交时必须先无损下转并逐 slot 核对所有水位，否则拒绝回滚。④ 在 isolated filesystem/block-device 测短写、磁盘满、文件/目录 fsync、原子 rename、设备 hard reset 各边界，并验证至少一次/至多一次确认语义；kill -9/reopen 只验证进程崩溃和页缓存，不等于断电。固定槽 `pwrite`、取消目录同步、改变组提交等待或发布顺序皆须单独批准，不是 codec 或分段的附带修改。原型相关锁文件、输入 frame、CPU 配额和修订日志位于 `/tmp/hoops-wal-p2/`。

### P2 HPSX 随机访问：分组原型实测，暂不接入

**现行路径不变。** `HPSX` / `HSLC` 仍只读写 v1；P1 `slice-diff --all-slices` 仍一次加载、校验完整归档。原型先尝试每条记录独立压缩：NBA 文件从 332,090 B 增至 970,521 B，淘汰。第二版将检查点和日志各按 32 条分组，切片记录独立成组；索引记录组范围、原始/压缩长度及原始字节 SHA-256，索引自身有摘要。复用解压上下文，整读对每组只解压一次；局部读取只验证索引与选中组，**不能**替代 `verify-chain` 或证明未读组完好。

同一发行构建、同一机器（aarch64 Neoverse-N1，4 个可见 CPU，rustc 1.99.0/b940084d7）、同一 NBA/42（192 段）和 FIBA/7（173 段）输入，按 v1/v2/v2/v1/v1/v2 交错。下面是 wall 中位数，完整的 wall、user/sys、RSS、退出码及 SHA-256 见 `/tmp/hoops-hpsx/ab.json`、`inputs.sha256`。原型二进制 `4668120c93a0e1f1db5a926f09ce9cc531bd755534e53ddf78a3505b5c823b63`；源码为 `a82315f` 上的当时工作树快照，并非该提交的干净构建。

| 工作负载 | NBA v1 → 分组 v2 | FIBA v1 → 分组 v2 |
| --- | --- | --- |
| 单切片提取（第 100 段，输出仍为 v1 HSLC） | `39.54 → 9.13ms`（4.33×）；RSS 中位 `16,860 → 6,688 KiB` | `35.07 → 9.60ms`（3.65×）；RSS 中位 `15,440 → 6,608 KiB` |
| P1 `--all-slices`，保持同一覆写和所有切片 | `3.54 → 3.58s` | `2.81 → 2.79s` |
| 完整录制并写盘 | `2.174 → 2.198s`；`332,090 → 411,037 B`（+23.8%） | `1.722 → 1.750s`；`298,011 → 365,273 B`（+22.6%） |

两规则的单切片输出 SHA-256 相同；批量比较 stdout 完全相同、退出码均为 `3`（保留既有不可比较切片），无可证明的整包收益；完整 `verify-chain` 报告与 v1 一致。原型的 `slice_golden` 验证了 v1 冻结夹具、v2 全量转 v1、选中块损坏、未选块损坏、索引变动和截断。上述 CLI 单切片 A/B **仍把压缩文件全部读进内存**，测得的是少解码，不是磁盘读取收益。另一个独立定位读探针在第 `0/31/100` 段验证了原始单切片载荷与现役 v1 CLI 一致：NBA 读取 `66,034 / 116,381 / 71,103 B`，FIBA `61,358 / 112,927 / 71,680 B`（含索引，最多 6 组）；这是逻辑读取量，不是冷盘延迟。原型源、补丁及探针见 `/tmp/hoops-hpsx/`。

**准入未通过，保留 v1。** 分组版以约 23% 空间换少数随机单切片请求加速，P1 主批量路径没有净收益。隔离原型的 `slice_golden` 在 prototype worktree 以 `cargo test --locked --release -p hoops-audit --test slice_golden` 通过（2 pass、2 diagnostic-only ignored），包含冻结 v1 fixture、完整 v2→v1 字节 round-trip、全部 slices 导出为独立 HSLC 后逐字节比较、所需/非所需 chunk 损坏语义、索引/count 摘要损坏、截断与越界 slice 拒绝。`/tmp/hoops-hpsx/ab.json` 的同发行二进制六轮交错保留逐样本 wall/user/RSS/退出码和输出 SHA，写入产物 SHA 独立验证；真实 file-seek 探针 `/tmp/hoops-hpsx/seek.mjs` 按索引读取 header/table/所需组，在第 0/31/100 段验证选中原始载荷 SHA 等于 v1 standalone。CLI A/B 本身仍把压缩文件全部读进内存，因此单切片提取 `39.54→9.13ms`（NBA）和 `35.07→9.60ms`（FIBA）不能算实际磁盘 seek 收益；P1 `--all-slices` 也没有净收益（NBA `3.54→3.58s`，FIBA `2.81→2.79s`）。写盘空间增长 NBA `23.8%`、FIBA `22.6%`，完整写入 wall 无收益。原型接入曾把非零切片的 CLI 报告编号变为 `0`，已撤出；生产 v1 读取/写入和 golden fixtures 保持不变。隔离原型源码、CLI patch、A/B、CRC/SHA 和 seek 读量见 `/tmp/hoops-hpsx/`。**不接入 v2**；若用户批准继续评估，只考虑 v1 源格式加有预算上限、按源摘要绑定、可删除的外置 seek index，并补现行 CLI 的真实 file seek、结构伪造索引、旧 CLI 回滚和冷盘样本。 |

### P2 WhatIf 落盘分支：检查点索引（已准入，可回滚）

归因（`HOOPS_WHATIF_TIMING=1`，NBA/42 分支 15000）：每次请求约 75% 时间在「从第 0 拍整场重放基线」（`baseline_replay_and_analytics` 2.1–2.4s），每个变体后缀 0.65–0.85s，分析投影仅 15–22ms，保存回放 52ms。根因是 `.hreplay` 不带检查点，而基线快照、前缀帧/调试帧/事件、每 100 拍哈希、命令水位与场地比分全部能从已发布归档与一份锚点索引得到：debug bundle 解码是无损的（30462 帧/调试帧、3133 事件全部相同，24ms），分析 13ms。

实现：`hoops-output::checkpoint_index` 定义 `HCKP` v2 索引（见 WIRE_PROTOCOL §6）：每 600 拍一个 `EngineCheckpointSnapshotV2` 锚点、每 100 拍哈希记录、场地比分变化点，同时 SHA-256 绑定规范 `.hreplay` manifest 与规范 HRW1 帧/调试/事件 raw stream。FullTrace 批量对局用同一引擎运行捕获快照与哈希，再与最终发布的 HDBG bundle 一起摘要（不另做第二场比赛）；其它 archive（Live 终场、历史归档）首次 What-If 由 manifest 重放生成 sidecar，并要求生成的 raw stream 摘要精确匹配 HDBG 后才写。索引缓存命中只计算 raw stream 的 SHA，不重新复制/编码 7 MB stream。新基线 = 解码既有 debug bundle + 以 SHA 绑定的索引恢复/≤600 拍追赶，NullSimSink；不再整场重放。基线比分严格取旧路径的 `score_on_court`（弃权官方覆盖比分不应用），tick 锚点在该 tick PreTick 收据之前，命令水位回归专测固定此语义。若 HCKP manifest 摘要对应当前 replay 但 raw bundle 摘要不符，索引 fail-closed，不覆盖仍对应当前 replay 的 sidecar，WhatIf 回退旧重放；损坏/无效 HCKP 可以从已验证的旧 manifest+raw bundle 重建。Bundle 头损坏、HPS1 roster/spec 不同或 payload 截断则直接回旧路径，不 panic。`HOOPS_WHATIF_NO_INDEX=1` 与运行时 `set_whatif_index_disabled(true)` 是回滚手段。

等价证据：(a) 单元差分——两规则 × 8 分支拍（含 0/1/599/600/601/中点/final_tick）× 3 截止窗，旧路径与新路径的快照、前缀帧/调试帧/事件、每 100 拍哈希、前缀命令、命令分割点、基线比分与分析全部逐字节相同，惰性重建的索引与即时捕获的索引字节相同；(b) HTTP 差分——同一二进制用开关跑旧路径对新路径，NBA/42 与 FIBA/7 的 16 个响应（含种子、哈希、因果差、命令结果）除实例 id 外逐字节相同，保存的反事实产物（`hframes.zst` 1.95 MB、`hreplay` 18.6 KB、`hdbg.bundle` 7.46 MB）SHA-256 相同；(c) 弃权 Live 对局：四种请求形态三遍（旧路径、惰性重建、删除后重建）响应与产物逐字节相同，重建的索引字节相同。

同机同二进制、每场景 3 轮（CPU 密集，wall ≈ CPU）：

| 请求 | NBA 旧路径 → 索引 | FIBA 旧路径 → 索引 |
| --- | --- | --- |
| `s=1` 全场 | `2846 → 760ms`（3.74×） | `2272 → 622ms`（3.65×） |
| `s=2` / `s=4` 全场 | `4451 → 2372ms`（1.88×）/ `7165 → 5091ms`（1.41×） | `3671 → 2016ms`（1.82×）/ `6052 → 4405ms`（1.37×） |
| `s=1` 截止窗 +2000 拍 | `1229 → 146ms`（8.44×） | `974 → 128ms`（7.59×） |
| 分支第 1 拍 | `3555 → 1440ms`（2.47×） | `2796 → 1149ms`（2.43×） |
| 带覆写指令 | `2855 → 756ms`（3.78×） | `2266 → 618ms`（3.67×） |
| 保存反事实回放 | `3365 → 1270ms`（2.65×） | `2671 → 1013ms`（2.64×） |

这是同等工作量的削减（去掉整场前缀重放），剩余时间全在变体后缀模拟，`s=4` 的相对收益因此最小；多变体并行属于扩容，未在本项实施。惰性重建的第一次请求仍付旧路径成本（NBA `v1` 2853ms），之后每次 0.14–2.4s。一次性成本：每场归档多一个约 0.5 MB 的 `.hckp` 文件；批量路径无额外模拟。上述端到端数据是“初始格式”的同二进制 A/B，不是随后完整性加固版本的测量，具体不再作为当前构建性能承诺。后续修正：索引加入已发布 HRW1 原始帧/调试/事件流的 SHA-256，与 manifest 摘要共同绑定；被替换的 manifest 绑定 raw bundle 不再覆盖该 URI 的索引并静默重建，而是回退旧路径。新增 fail-closed 测试覆盖错 HPS1 roster/config、超范围 header/truncated bundle；补入锚点恰为已接受 PreTick 收据的水位回归（tick 600）和 malformed/错误 bundle 的旧路径回退。修正后 `baseline_differential` 2/2、锚点恰为收据 tick 600 的分支快照/`next_ingress_seq` 专测 1/1、同构建 FullTrace 发布/惰性重建/重启损坏 bundle 拒用与索引重建 1/1、malformed/wrong-spec/truncated debug bundle 1/1、Live WhatIf 集成 1/1、checkpoint codec 3/3 通过；`check.sh lint` 67/67，Clippy 无警告。修改后的同二进制首次延迟（drop sidecar、重建）/热命中 3 轮：NBA 全场 `2919 / 767 / 771ms`（median `771ms`）、截止窗 `222 / 164 / 168ms`（median `168ms`）；FIBA 全场 `≈2.4s / 650 / 660ms`（median `660ms`）、截止窗 `≈190 / 138 / 145ms`（median `145ms`）。首请求 median 包含 replay 重建约旧路径成本，后续 hot API median 与较早加固前同二进制对照约 `760/622ms`、`146/128ms` 的差异在噪声级；未做加固后同一 server 关闭索引的交错 A/B，**不能**宣称新 raw-SHA guard 已证明等价提速。FullTrace eager/lazy raw digest 与 HCKP 完整性均经独立生成测试。最终完整 lint 67 通过；WAL 单测 8/8 曾在同工作树通过，HPSX/Viewer 未改现役实现；未重跑全部 Rust/WASM/Browser 四门禁，剩余风险是 HCKP v2 所在 hoops-output crate 和 server 新代码的完整包门禁需最终 task 统一验证。证据位于 `/tmp/hoops-whatif/{final-index,after,oldpath}`、`/tmp/hoops-final-local/`。

### P2 CI 影响路由：已获批准并接入现役工作流

用户已批准接入：现役 `ci.yml` 新增 `route` 作业，`checks` 消费其矩阵，`required` 同时聚合 `route` 与 `checks`；草案文件已删除以免双份漂移。`scripts/ci_routes.mjs` 只在显式 `pull_request` 时允许减少门禁，merge queue/push/未知或缺失事件一律全量；对未识别或共享路径（含 crates、configs、锁文件、工具链、工作流和门禁入口）保守全量。文档匹配 `lint`，Viewer 匹配 `lint`+`browser`，WASM 验证脚本匹配 `lint`+`wasm`；混合改动取并集。Git diff 使用 NUL 分隔并关闭重命名检测，重命名两端都参与路由；无有效 diff 不生成缩减矩阵。

对本地最近 11 个提交的试路由：10 个触及 Rust/配置/脚本共享文件 → 四门禁全跑；`test: add cache-aware targeted Rust feedback`（仅脚本）→ `lint`。整个范围 `HEAD~11...HEAD` → 全量。

PR 用固定 base SHA 与门禁实际测试的合并树比较，由 base 版本的脚本选门禁；base 尚无脚本时跑全量。`route` 直接生成完整 `matrix: ${{ fromJSON(needs.route.outputs.matrix) }}`（只含实际选中的 `include` 条目）；草案曾混用动态 gate 轴和四条静态 `include`，后者会把被筛除的门禁加回来，接入前已修正。`required` 同时要求 route 和 checks 成功；空集合、缺失结果、失败和取消不当作成功。门禁步骤、缓存与证据上传不变；`route` 与各门禁一样用 `.node-version` 固定 Node。17 项本地结构/路由/Shell 守卫用例通过，其中一条在临时 Git 仓库里真实执行工作流的 `route` 步骤脚本：merge queue 与无路由器的 base 全量、文档 PR → `lint`、Rust PR → 全量、无法验证的 base 失败闭合且不输出矩阵；另一条传递性守卫从 `check.sh` 各门禁出发追到所有被执行/导入的脚本并断言路由包含该门禁——接入后审计发现 `dev_local.sh`/`cargo_dev.sh` 被 browser 门禁执行却曾归为 lint-only、`wasm_step.mjs` 被 `verify_wasm.mjs` 导入却未列入，均已修正。推送后在托管 runner 上运行：`route` 作业 11–12s（run `48462987203` attempt 1/2），push 事件输出全量四门禁矩阵，`required` 同时聚合 `route`+`checks` 并通过；PR 缩减路径尚无真实 PR 试跑。

收益边界（来自两次 push 运行的步骤数据，4 核 runner）：lint 作业 41–56s、wasm 102–107s、browser 161–201s、rust 147–183s（均在失败前截止，通过时更长）。路由只缩短 PR 的关键路径：纯文档 PR 从 rust/browser 主导降到约 1 分钟，纯 Viewer 到 browser，纯 WASM 脚本到 wasm；最近 11 个提交中 10 个仍全量，push 与合并队列不变，因此这是**减少非 Rust 改动的等待**，不是构建提速。用户批准后 18 个提交已推送，远端 `main` 转绿（run `48462987203`）。

### P1 集成回归（当前工作树）

基于本地 `a82315f` 加未提交工作树；Rust 1.99.0、Node 24.21.0、aarch64 Neoverse-N1 4 核。以下是**单次门禁验证，不是性能 A/B**，多项包含重编译（尤其 Rust、WASM、browser 和 calibration）；日志与 `/usr/bin/time` 输出在 `/tmp/hoops-p1-integration/`。

| 命令 | 退出码 / 验证结果 | 总 wall / user / 最大 RSS |
| --- | --- | --- |
| `bash scripts/check.sh lint` | `0`；50 Node 测试，格式、Clippy 和文档通过 | `19.93 / 34.43s / 836164 KiB` |
| `bash scripts/check.sh rust` | `0`；502 passed、0 failed、8 ignored（其中含 1 个 compile-fail doctest） | `205.77 / 419.46s / 1480368 KiB`，含 1m42s 测试构建 |
| `bash scripts/check.sh wasm` | `0`；NBA/FIBA 生产 WASM 全场逐拍三哈希，22 页、0 增长 | `104.61 / 123.76s / 840400 KiB` |
| `bash scripts/check.sh browser` | `0`；两套真实 Chromium（直播、移动/桌面、档案、角色及侧车） | `159.00 / 157.81s / 1200272 KiB`，含 2m04s 构建 |
| `bash scripts/check.sh perf` | `0`；原有碰撞/步进零分配、最坏耗时断言均通过；100 场真实 Live 推进至 900 拍并归档，VmHWM `114876 KiB`（限值 512 MiB） | `265.79 / 259.19s / 1206864 KiB`，含多目标构建；100 场执行 `46.67s` |
| `bash scripts/check.sh calibration` | **`1`（失败，既有红灯）**；50 场结果 JSON 与改动前逐字段相同，5 项未达标未扩大 | `85.56 / 148.58s / 838976 KiB`，含构建 |

产物 SHA-256：CLI `f24ce80304c8a063ebac7891b67005c5ed259ba26d0ec9de308b25f12048807b`；server `6faf558b77cc6479a433e2e68a56cc162af81d422e56208d5ae937d505cb6e77`；生产 WASM `7245de4c2d0326581f48dca2e1f4ca562b5241d3b0077e7c0ec93c210ebd8c6e`；`Cargo.lock` `b0c371271688f483d8926a9a7e9494089bbfe984a0e82d60a2b681d9d4207ccf`。`sha2-asm` 与 `cpufeatures` 是原生端启用的传递依赖，不属于此前“只使用四个直接依赖”所表达的纯 Rust 依赖闭包；本机 aarch64 的整场对齐已验，x86_64 构建、跨架构实机全场及无汇编目标未在本机验证。

校准五项：`avg_total_ppg=125.14`、`avg_tpa_share=0.4945`、`avg_orb_rate=0.3219`、`avg_tov_rate=0.0694`、`ast_pct=0.8368`。这些不是通过，也未通过修改阈值或夹具隐藏。P1 的缓存命中、内部并行与降低等待分别报告，未折算成同工作量单核提速；CI 缓存收益仍需远端实测，当前未推送。

### P1b 实测：Rust 测试执行

同机 release 构建。串行数字为完整 `check.sh rust`（含 doctest）；并行数字为同一组二进制加 `--test-threads=4` 的探针，不是门禁变更。优化内容仅为测试内部并行与 `test-clock` 特性，未删减用例。

| 口径 | 基线 | 变更后 | 结论 |
| --- | --- | --- | --- |
| `check.sh rust`（串行，门禁） | `149.43s` | `163.24s` | 用例由 506 增至 507（新增时钟边界用例），0 失败；多出的用例与并行线程在同一串行门禁下仍逐个执行，门禁本身未变快 |
| `--test-threads=4` 探针 | `115.76s` | `81.84 / 84.71 / 83.84s` | 中位 `83.84s`；500 通过、8 ignored，三轮一致 |
| 10 种子重演等价用例（单独二进制） | `42.35 / 42.57 / 43.25s` | `17.47 / 16.50 / 16.27s` | 中位 `42.57 → 16.50s`；user `42.04 → 42.38s`，峰值 RSS `55 → 170 MiB`，为并行副本的内存代价 |
| 13 场分钟/罚出统计用例（单独二进制） | `21.85 / 15.37 / 14.77s` | `13.71 / 10.00 / 5.13s` | 中位 `15.37 → 10.00s`，样本离散较大（宿主噪声）；user 约 `15s` 不变 |
| 600 拍归档用例（`--all-features`，虚拟时钟） | 原 `12.18s`（真实时间） | `1.29s` | 工作量从 600 拍实时等待变为显式推进；`#[cfg(not(feature))]` 下仍为原真实时间路径 |
| 真实时钟 WS 暂停/弃权用例 | `2.68 / 2.68 / 2.70s` | `2.68 / 2.68 / 2.70s` | 默认与 `--all-features` 二进制一致，说明生产时钟路径未受影响 |

`check.sh rust` 串行时间增加属预期：并行只在用例内部发生，门禁仍按原有 `--test-threads=1` 逐用例执行。把门禁改为并行属于 CI 关键路径决策，在门禁域中单独评估。基线 `--list` 为 506 个测试与 1 个 compile-fail doctest（方案原文“0 doctest”不准确）。原始日志、旧/新测试二进制与逐样本时间位于 `/tmp/hoops-rust-baseline.wkMcli/`。
