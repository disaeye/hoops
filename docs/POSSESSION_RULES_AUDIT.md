# 球队控制、重演切片与统计回合：规范核账

范围：Phase 2 `p2-rules`。本页为设计 §3 的来源核对和判例，不是当前引擎行为、正式赛事统计逐条一致或回归门禁通过的声明。后续边界与日记使用这里区分的输入；既有赛事规则及 V1 录制不因本页改变。后续按[比赛过程验收](TESTING.md#比赛过程验收)先核对各入口的权威提交事实，不将同队续发、未取控触球或发球资格等同换权；决策首次观察、安全切换和整拍切片分别验收。

## 来源与适用范围

| 来源 | 核对的版本与章节 | 能支持的结论 |
| --- | --- | --- |
| [NBA 恢复比赛与控球规则](https://official.nba.com/wp-content/uploads/sites/4/2023/10/2023-24-NBA-Season-Official-Playing-Rules.pdf) | 2023–24 官方规则，Rule 4 §§XV–XVII、Rule 5 §§III–IV、Rule 6、Rule 9 §III、Rules 12A/12B、Rules 13–14 | 裁判如何恢复比赛、处理罚球及节末、区分球队控制与球队球权；不是 NBA Stats 计数算法 |
| [FIBA Official Basketball Rules](https://assets.fiba.basketball/image/upload/documents-corporate-fiba-official-rules-2024-v10a.pdf) | 2024 v1.0a，2024-10-01 生效；Arts. 8–9、10、12、14、34、36–38、42–44；复核见 Appendix F | 裁判控制、跳球/交替球权、罚球后恢复与节末 |
| [FIBA Statisticians’ Manual](https://assets.fiba.basketball/image/upload/documents-corporate-fiba-statisticians-manual-2024-v2.pdf) | 2024 v2.0，§1.1–1.2（PDF p.5），另见篮板、失误及交替球权实例 | 进攻篮板接续；短暂 A→B→A 通常不算统计易手，没有写死的时长阈值 |
| [NBA Stats Glossary](https://www.nba.com/stats/help/glossary) | 在线版，未标统计算法版本；`Possessions`、`Offensive Rating`、`Pace` | 明示进攻篮板不新开回合；不提供全部事件级归类，不把项目投影冒称官方算法 |
| [PBPStats 1.3.11](https://pypi.org/project/pbpstats/1.3.11/) | `EnhancedPbpItem.count_as_possession`，核对了发行 wheel `bf25d508e0956f8b5c5055e85b2d35d9259677e2b62410ce1121eb4d0f6683a0`；[源码说明](https://pbpstats.readthedocs.io/en/stable/_modules/pbpstats/resources/enhanced_pbp/enhanced_pbp_item.html) | 先识别结束事件；当前或上一个结束事件还剩 `>2.0s` 则计入；找不到前一个也计入。否则从上一结束事件之后扫描，遇到任意罚球事件（不要求罚中）或运动战命中则计入。不能简写成“本队该段得 0 分就排除” |

NBA Rule 4 §XVI 的 *team control* 在守方拨球或一次投篮尝试时终止；§XVII 的 *team possession* 在守方取得球权或球触攻方篮圈时终止。两者不等价，也不要把 FIBA 发球可支配的定义直接套给 NBA。FIBA Art. 14：活球由一队持有、运球或可支配时建立控制，队内传球时延续；对方取得控制、死球或投篮／罚球离手时结束。FIBA 技犯并不因罚球者是 B 就自动把发球权从 A 改给 B：Art. 36.3.2 恢复给技犯时控球或原有资格的一方；如果双方均无控制或资格，进入跳球情形，另处理原有进球后发球、节首或被打断罚球。

## 三口径与判例

- **规则控制及重启（A）**：裁决、球态及倒计时要区分实际控制与获准发球。旧 `possession_side`/`possession_id` 是引擎流程锚，不等于任何官方统计编号；[`reset_possession_epoch`](../crates/hoops-core/src/engine/rules_commit.rs#L598) 与 [`run_stage8`](../crates/hoops-core/src/engine/mod.rs#L1863) 都能改变编号。
- **精确切片（B）**：以已提交的重启、实际换权、节末/终局等引擎事实生成边界；只在整拍结束的 `ReadyForPreTick` 或 `GameFinished` 切。`PausedInPostWhistle` 先跑完本拍，不能让一次换权的两侧跨半拍回滚。`GameFinished` 是无后继拍的终止锚，不假定终止时 `sim_tick` 加一。冻结边界不受统计算法、短回合过滤或后续修订影响。
- **统计投影（C）**：各投影消费已提交事实和追加的统计修订，自行编号及决定分母。表中 `A`、`B` 分别表示判例的原攻方和原守方（不是上述口径编号）。

| 判例 | 规则事实 | 确定性切片候选 | 统计影响 |
| --- | --- | --- | --- |
| A 命中、无加罚 | 对手取得发球资格；罚球/节末例外由规则决定 | 易边裁决提交后在整拍末切，不等发球接球才发现；节末按节末优先 | 一段进攻终结；不为随后没有开打的发球空段计一次 |
| A 命中并加罚；或常规罚球序列 | 中间罚球和更正/重罚不授权另一队；最后一次普通罚球命中交 B 发球；最后一罚未中可活球，等篮板/实际重启 | 先读已提交罚球序列及恢复；末罚攻板不切，末罚防板或明确 B 发球才是换边；节末另判 | FIBA §1.1 末罚/篮板按事实归类；本项目 NBA Stats 风格延续同一进攻至明确终结，不能因命中和加罚重复计数；PBPStats 的计入判定另有短时规则 |
| 技犯、防守三秒、NBA 恶意/清道夫/远离球权、FIBA 违体/取消资格 | 按各规则及裁决组合恢复；NBA 防守三秒有专门保留发球，NBA 12B 各犯规位置/类型不同；FIBA Arts. 37–38、42 决定罚球/续发 | `RetainedInbound` 按获准队与原段对比；`ResumeJumpBall` 等取控，`ResumeInterruptedFtSeries` 不作为一次易边 | 不凭罚球者或技犯标志分割；罚球得分按实际得分队归账，与拥有该段进攻身份分开 |
| 出手未中、A 进攻板；B 防守板或确认的防守方球队板 | 投篮飞行的控制与真正篮板归属分开；球仍散或争抢未决不算获得控制 | A 保持；B 已获得控制或重启后结束原段 | NBA Stats 与 FIBA 对 A 的进攻板明示为延续；B 获得球权是常规终结 |
| A 传球被拨后 A 救回；B 抢断控球；A 死球失误 | NBA 拨球可终止控制但不等于 B 取控；FIBA 依 Art. 14；死球确认给 B 发球 | 仅 B 确定拿到/获准重启才切；不取 `is_live_steal`、散球或哨响作唯一信号 | 拨球不冒充统计失误；实际失误通常终结，FIBA 短暂易手还需按 §1.2 分类 |
| A 仍有发球权的防守犯规、脚踢球、出界或暂停 | 先判断裁决是否改发球方；同一发球方可触发旧战术重开 | 不因暂停、同方重开或 `PossessionEstablished` 而切；已经易边后的暂停归新段 | 不另增回合 |
| NBA 开场、加时及争球；FIBA 赛中争球与交替箭头 | 跳球拍向不是控制方；FIBA Art. 12 用箭头授予相应情形的发球，非简单从箭头颜色推断当拍必有状态变化 | 跳球等实际获球；已裁定交替发球同队不切、异队在完整拍后切；开场/节间保留独立段 | 无控制的抛球、拨球不自行贡献统计回合 |
| A→B→A 短暂控制；节末 `2.0s` 快攻空段 | 若确实取得控制，规则事实照常发生；两种“短”不等价 | 切片按已提交换权生成，不等后续发现又回 A 才倒回合并 | FIBA mini 通常只在短暂来回时合并，不用 `2.0s`；NBA 项目投影不自行加入该过滤；PBPStats 逐事件的 `>2.0s` 与任意 FT/FGM 例外单独处理 |
| 哨响、压哨球在飞行、判罚延续、节末/加时/完赛 | NBA Rule 5 §III 与 FIBA Arts. 8–10：不是只看到时钟为零就结算；合法出手、判罚和重置依规则完成 | 终结在引擎已进入节间或终局；节间转换单列、下一节输入复用边界；无需猜测不存在的 V1 `PeriodEnded` | 只封存已存在进攻，节间不另造统计回合；PBPStats 的节末过滤不删除物理切片 |
| 跨拍/跨片复核比分或投篮价值 | 使用裁决新结果；既有公开记录仍留原事件 + 更正 | 当前提交的复核可影响未来轨迹；已发出的历史边界、帧、侧车、哈希保持原样 | 依据被修订事件 ID 定位原记录，追加 delta；不能以统计修订回写历史切片 |

## 当前代码能证明什么

- [`GameRecordEventPayload`](../crates/hoops-core/src/wire_schema_v1/events.rs#L50) 有 `ShotResolved`、`FreeThrowResolved`、`ReboundSecured`、`TurnoverCommitted`、`ScoringEventAmended`、`PeriodStarted`，没有专门 `PeriodEnded`。结合 [`handle_period_expiration`](../crates/hoops-core/src/engine/rules_commit.rs#L1680) 的已提交阶段变化选择观察点。
- [`step_free_throws`](../crates/hoops-core/src/engine/mod.rs#L3411) 的 V1 `post_ft_outcome_tag` `2` 可指普通末罚命中或非射手侧保留发球；`0` 也可指仍有队列或续罚。须读最终已提交重启类型与球队，不能仅以射手队/标签猜原攻方或边界。
- [`PossessionEstablished`](../crates/hoops-core/src/engine/mod.rs#L2908) 在发球接球会发出，同方重开非新回合；[`policy_control.rs`](../crates/hoops-core/src/engine/policy_control.rs#L203) 当前通知只服务策略切换，不能直接当统计分类或覆盖所有切片触发。后续日记和边界以状态机已提交的归属收集旁路事实，不改旧事件协议；历史归档事实不足则显式未知。
- NBA Stats 公开算法缺口、原设计简写及 V1 事件歧义见 [延期账](DECISION_DEFERRED_ISSUES.md) `DEC-018/019`。本子目标仅文档考证，判例不是已经运行的引擎测试。
