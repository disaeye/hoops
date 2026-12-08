# 切片 Golden 样本与覆盖状态

当前夹具仅覆盖短样本切片重演与摘要校验，不代表完整自然对局验收，也不证明篮球逻辑正确。[比赛过程验收](TESTING.md#比赛过程验收)的规则与因果夹具应独立维护，不得用重刷夹具替代机制差异核查。

样本由连续原生引擎录制，默认 `heuristic_v1`，主客队为 `boston_five_out` / `mile_high_hub`，在第 550 拍预排认输。`.hslice` 均取物理切片索引 `1`（从零开始），不是统计回合编号。

| 用例 | 短档切片数 | 固化独立片 | 拍范围（含首尾） | 归档 SHA-256 |
| --- | ---: | --- | --- | --- |
| NBA / 42 | 6 | [nba.hslice](../crates/hoops-audit/tests/fixtures/slice/nba.hslice) | 16–64 | `9cf2cad0b04a184c923a2da4654b88b75ff4b8e63bce488e041e1aff5480e2f6` |
| FIBA / 7 | 5 | [fiba.hslice](../crates/hoops-audit/tests/fixtures/slice/fiba.hslice) | 16–209 | `8e6ece93016e17ff15480133190a542ed06b442a1c504086945ee40d501d70f5` |

> **当前状态提示**：`slice_golden` 用例由 `cargo test --locked -p hoops-audit --test slice_golden` 运行，拆分为两项职责：`frozen_slice_archives_decode_and_validate_metadata` 验证历史 `.hslice` 格式解码与边界元数据往返兼容性（不跨演进版本锁定 M0 `output_sha256`）；`current_engine_slices_replay_and_chain_identically` 在当前引擎下验证 NBA / 42 与 FIBA / 7 连续、串联、独立重演一致。第 0 拍只校验开场检查点和日记，不逐字节比对原始 `PeriodStarted` 事件（`DEC-043`）；连续意图字段随检查点摘要校验，未进入逐拍旧哈希链（`DEC-035`）。
>
> 夹具若与当前引擎漂移，用 `--ignored --nocapture` 运行 `diag_frozen_fixture_field_mismatch` 与 `diag_frozen_fixture_end_state_diff` 两个只读诊断：前者报告边界、stop_reason、输出哈希、日记和终态检查点的比较结果；后者仅在终态 tick 相同时比较全部 roster 位的选定运动字段、动作状态及球的位置，并非整个 `GameState` 的完整比较。12-05 夹具的漂移来源见 [`DEC-076`](CODE_ISSUES.md#dec-076冻结切片夹具漂移来源已定性)。

## 样本复现

```bash
cargo build --locked -p hoops-cli
out=target/verify/slice-golden
mkdir -p "$out"
for entry in nba:42 fiba:7; do
  rule=${entry%:*}; seed=${entry#*:}
  target/debug/hoops-cli slice-export --rule "$rule" --seed "$seed" --forfeit-at 550 --out "$out/$rule.hpsx"
  target/debug/hoops-cli verify-chain --input "$out/$rule.hpsx"
  target/debug/hoops-cli slice-export --input "$out/$rule.hpsx" --possession 1 --out "$out/$rule.hslice"
  target/debug/hoops-cli slice-replay --input "$out/$rule.hslice"
done
```

## 短档体积参考

| 样本 | `.hpsx` 短档字节 | `.hslice` 字节 | 独立片拍数 |
| --- | ---: | ---: | ---: |
| NBA / 42 | 17,094 | 10,250 | 48 |
| FIBA / 7 | 15,780 | 10,298 | 193 |

## 未覆盖矩阵

| 场景 | 当前状态 |
| --- | --- |
| NBA / FIBA 多种子自然完赛 | 未覆盖；当前样本仅单种子且以预约认输收尾。 |
| `PreTick` / `PostWhistle` 双阶段接受 | 已有 [`slice_ingress.rs`](../crates/hoops-core/tests/slice_ingress.rs) 定向判例；固化独立切片无新接受指令。 |
| NBA / FIBA 挑战与跨片改判 | 已有 [`possession_journal.rs`](../crates/hoops-core/tests/possession_journal.rs) 旁路归属判例；未固化真实跨片挑战/评分改判切片。 |
| 节间与加时串联 | 已有 [`slice_boundary.rs`](../crates/hoops-core/tests/slice_boundary.rs) 与 [`slice_runner.rs`](../crates/hoops-core/tests/slice_runner.rs) 局部覆盖；未固化两联赛自然节末和加时全档。 |
| 策略覆写、换权细分、ORB 与续罚 | 另有局部单测；两份夹具仅固定单次换边后段，不穷举得分、失误、篮板与罚球分支。 |
