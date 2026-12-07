# 轨道 B：短切片 Golden 与覆盖状态

当前证据只覆盖小样本，不代表完整轨道 B 门禁通过，也不证明篮球过程正确。[比赛过程验收](TESTING.md#比赛过程验收)的规则与因果夹具应独立维护，不移动或重刷下面的冻结样本。两个样本由连续原生引擎录制，默认 `heuristic_v1`，主客队为 `boston_five_out` / `mile_high_hub`，在第 550 拍预排认输。`.hslice` 均取物理切片索引 `1`（从零开始），不是统计回合编号。

| 用例 | 短档切片数 | 固化独立片 | 拍范围（含首尾） | 归档 SHA-256 |
| --- | ---: | --- | --- | --- |
| NBA / 42 | 6 | [nba.hslice](../crates/hoops-audit/tests/fixtures/slice/nba.hslice) | 16–64 | `9cf2cad0b04a184c923a2da4654b88b75ff4b8e63bce488e041e1aff5480e2f6` |
| FIBA / 7 | 5 | [fiba.hslice](../crates/hoops-audit/tests/fixtures/slice/fiba.hslice) | 16–209 | `8e6ece93016e17ff15480133190a542ed06b442a1c504086945ee40d501d70f5` |

这两份夹具在 [`ISS-021`](CODE_ISSUES.md#iss-021ccd-停位冻结无关球员) 修复后重录：旧夹具（NBA 16–59、FIBA 16–107，哈希 `91ad02e5…` / `0feab566…`）固化的是 CCD 尾部冻结全员时的轨迹，旧物理下第一回合只持续 44 拍并出现一次位置与出手判定不符的「篮下出手」。修复后同一短档的物理切片结构改变（NBA 5→4 片、FIBA 6→5 片），第一回合为正常传导后出手再被防守篮板。重录前已核对差异来源，未调整任何阈值；旧夹具保留在 `target/verify/ccd-progress/old-golden/` 供对照。

在 [`ISS-031`](CODE_ISSUES.md#iss-031-至-iss-036整场回放新增定位) 的 WP 传球估值后再次重录：上一版夹具（NBA 16–237、FIBA 16–235，哈希 `60545385…` / `cffddda9…`）固化的首回合是长期等值传导；现估值把接球人的真实投篮机会计入，同一轨迹（NBA/42）在第 16–64 拍完成「击地→接球→再传→篮下出手→防守篮板」，首回合从 22.2 秒缩短为 4.8 秒。重录前用 `pbp_zh.txt` 核对了事件顺序，未改阈值、物理或规则参数；NBA 短档切片数 4→6，FIBA 独立片 16–235→16–209。

两个短档的 `verify-chain` 均通过连续、串联和独立三条路径：从第 1 拍开始比较公开帧、调试帧、己方侧车、事件及现有逐拍三哈希的输出摘要，以及结束边界和日记。第 0 拍只比较开场检查点和日记，不独立输出并逐字节比较原始 `PeriodStarted` 事件（`DEC-043`）。连续字段只计入检查点摘要，未计入新版逐拍链（[DEC-035](DECISION_DEFERRED_ISSUES.md#收尾分级与移交索引)）；这些夹具不验证新版链。固化夹具由 `cargo test --locked -p hoops-audit --test slice_golden` 独立重演，也比较结束 checkpoint 的规范字节。定向用例不要求读取生成时的整个 `.hpsx`。

## 样本复现

```bash
cargo build --locked -p hoops-cli
out=target/verify/p2-golden
mkdir -p "$out"
for entry in nba:42 fiba:7; do
  rule=${entry%:*}; seed=${entry#*:}
  target/debug/hoops-cli slice-export --rule "$rule" --seed "$seed" --forfeit-at 550 --out "$out/$rule.hpsx"
  target/debug/hoops-cli verify-chain --input "$out/$rule.hpsx"
  target/debug/hoops-cli slice-export --input "$out/$rule.hpsx" --possession 1 --out "$out/$rule.hslice"
  target/debug/hoops-cli slice-replay --input "$out/$rule.hslice"
done
```

## 短档体积与独立重演实测

环境：Linux aarch64、4 vCPU（Neoverse-N1）、Rust 1.99.0、`cargo build --locked --release -p hoops-cli`。对每个已固化的 `.hslice` 串行运行 3 次预热、30 次计时，每次启动新进程并检查 `archive_verified`。时间包含进程启动、文件读取、解压、恢复、步进、输出校验及 JSON 输出，不是纯引擎步进耗时。

| 样本 | `.hpsx` 短档字节 | `.hslice` 字节 | 独立片拍数 | 最小 / 中位数 / P95（ms） |
| --- | ---: | ---: | ---: | ---: |
| NBA / 42 | 17,094 | 10,250 | 48 | 6.36 / 6.66 / 8.35 |
| FIBA / 7 | 15,780 | 10,298 | 193 | 8.43 / 8.75 / 10.01 |

上表字节与拍数取自重录后的夹具；最小 / 中位数 / P95 是旧夹具的实测值，未在重录后重测，不应据此推断新夹具的延迟。

从仓库根目录用 `time.perf_counter_ns()` 包住 `subprocess.run(["target/release/hoops-cli", "slice-replay", "--input", fixture], check=True, capture_output=True)`；舍弃前 3 次，P95 取第 29 个排序样本（最近秩）。上述 `.hpsx` 字节来自前节生成的 550 拍短档。未测自然完赛体积、冷缓存、解码和步进的分项开销、并发与峰值内存；不能据此承诺长档容量或延迟。

## 未覆盖与待区分

| 场景 | 当前状态 |
| --- | --- |
| NBA / FIBA 多种子自然完赛 | 未跑；每个联赛仅一枚种子，且以预约认输结束。不要拿轨道 A 的旧版整场哈希补算为轨道 B。 |
| `PreTick` / `PostWhistle` 双阶段接受 | `PreTick` 预排来自两组短档。半拍预约和关窗有 [`slice_ingress.rs`](../crates/hoops-core/tests/slice_ingress.rs) 定向判例；两份固化的独立切片都没有新接受指令，不当作人工双阶段 Golden。 |
| NBA/FIBA 挑战与跨片改判 | 已有 [`possession_journal.rs`](../crates/hoops-core/tests/possession_journal.rs) 的旁路归属判例；未固化真实挑战/评分改判切片。 |
| 节间、加时 | 有 [`slice_boundary.rs`](../crates/hoops-core/tests/slice_boundary.rs) 和 [`slice_runner.rs`](../crates/hoops-core/tests/slice_runner.rs) 局部覆盖；未固化两联赛自然节末和加时档。 |
| 策略覆盖、换权细分、ORB 与续罚 | 另有局部测试；两份夹具固定的是换边后段，不逐项证明得分、失误、各类篮板或罚球分支。 |

仍有边界和统计证据不足的场景见[延期账](DECISION_DEFERRED_ISSUES.md)。不得以重生成夹具替代对差异的核查。
