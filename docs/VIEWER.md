# Web 篮球模拟页面

```bash
cargo run --release -p hoops-server -- --bind 127.0.0.1:31110
```

在浏览器打开 `127.0.0.1:31110`。移动端从顶部切换新建对局、比赛记录、执教、战报、技术统计和系统状态，球场和播放控制位于所选面板下方。宽统计表可以在表格区域内横向滚动。

- **实时直播**：创建者在实时位置可以暂停或继续服务器模拟。拖动时间轴进入回看，可以调节回看倍率；「回到实时」会跳到最新帧。球队暂停由教练按联赛规则请求。观战身份的播放操作只影响其页面。
- **完整批量录像**：计算结束后可以播放、暂停、调速和拖动时间轴，教练身份可查看战术叠加层。
- **极速批量统计**：计算结束后提供技术统计。

## 验证

```bash
cargo test --release -p hoops-server -p hoops-output -j 2 -- --test-threads=1
node scripts/verify_viewer_codec.mjs
node scripts/verify_court_geometry.mjs
npm install --no-save --no-package-lock playwright
npx playwright install chromium
```

在独立数据目录启动测试服务，再运行浏览器测试，测试会创建比赛并通过页面发起弃权：

```bash
cargo run --release -p hoops-server -- --bind 127.0.0.1:38110 --data-dir data/viewer-verification/standalone
node --max-old-space-size=160 scripts/verify_viewer_browser.mjs http://127.0.0.1:38110/
```

## 己方教练 Sidecar 与战术图层（P2.2）

以“主队教练/客队教练”身份观看直播时，服务器只向本方推送 `0x03` 合成消息（45 B 己方 Sidecar + 124 B 公开帧）；观战者只收公开帧。完赛后勾选“战术复盘叠加层”会额外读取己方 Sidecar 段包（`frames?stream=coach`，仅教练/管理员可用，观战者 403）。

- **临场执教控制台**下方的“己方 Sidecar”实时显示：拍与回合、持球槽位、最近决策（持球/传球/出手/突破/中枢步/跟随战术/假投）与 EPV、对方覆盖、掩护就位拍数、单打窗口、战术阶段、Top-2 传球候选（槽位、价值、拦截率）、己方对位。
- **战术图层**（可逐层开关）：朝向/封堵锥、掩护质量、对位/多米诺（发生轮转时橙色虚线）、1.5 s 轨迹、射手引力/EPV、Top-2 传球候选与拦截风险；持球人上方的黑板显示最近决策、EPV 与对方覆盖。
- **叙述复盘**（完赛）：30 ds 段落列表，按主队回合/客队回合/死球/掩护就位/EPV 筛选，点击跳转到段首拍；“收藏本拍”保存到浏览器本地书签。

验证（真实 Chromium）：

```bash
npm install --no-save --no-package-lock playwright
export PLAYWRIGHT_CHROMIUM_EXECUTABLE=/path/to/chrome   # 或 npx playwright install chromium
cargo run --release -p hoops-server -- --bind 127.0.0.1:38110 --data-dir data/viewer-verification/standalone
node --max-old-space-size=160 scripts/verify_viewer_browser.mjs http://127.0.0.1:38110/   # 回归（含 0x03）
node --max-old-space-size=160 scripts/verify_viewer_p22.mjs http://127.0.0.1:38110/       # Sidecar/七层/复盘/书签，截图写入 target/verify/viewer/
node scripts/verify_viewer_codec.mjs                                                     # v1/v2 归档、0x03、SCD1 编解码
```
