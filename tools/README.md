# Tools

现行入口保留在本目录；依赖已移除的 `legacy/`、`migration2/` 或旧轮次证据的脚本都在 [`historical/`](historical/README.md)，不作为当前 gate。

| 分类 | 文件 | 用途 |
|---|---|---|
| layout | `check_repository_layout.py` | 只读校验根目录、matches 索引、src 分组、tests/tools 结构；不需外部输入。 |
| release | `validate_release.py` | 原生 overlay 检查、Python 对抗测试与可选的 Cargo/适配器编译检查。legacy 抽取校验已退出默认流程。 |
| replay | `country_challenge.py` | 固定地图、种子、国的国家挑战；每局要求录像。 |
| native | `prepare_native_smoke.py`、`run_native_smoke.py`、`test_native_smoke.py` | 由外部引擎 ZIP 生成 overlay、运行原生 smoke、以及三者的 Python 单测；三件必须在同一目录。 |
| smoke | `smoke_client_host.cjs`、`smoke_sdk_props.cjs`、`smoke_harness_selftest.cjs` | 当前 Node 客户端宿主仿真与自测：按当前 SDK ABI 解析真实 64 字节 `Query` + 16 字节 `Clause`、`FindResult` 分页、`client_get/find/lookup/name_of/rules_get/action/send_order`，并校验 prop ID 快照与 sibling SDK `props.rs` 一致。 |
| smoke | `economy_smoke.cjs`、`front_smoke.cjs`、`movement_smoke.cjs`、`opening_smoke.cjs`、`reinforce_smoke.cjs`、`rotation_smoke.cjs` | 驱动 Copilot WASM 的当前客户端协议/共享 Runtime 路径的 Node 合成宿主 smoke；断言真实 Query 结构、字段与具体订单/消息效果，不证明原生游戏内验收。 |

常用检查：

```powershell
cargo check --lib --locked
python -B tools/check_repository_layout.py
python -B tools/test_native_smoke.py
node tools/smoke_harness_selftest.cjs
node tools/opening_smoke.cjs adapters/vera20k-copilot/target/wasm32-unknown-unknown/release/skylyn_ra2_copilot.wasm
```

Node smoke 需要 Node 24 和已构建的 Copilot/客户端 WASM 路径；每个脚本可用第二个参数只跑一个场景（如 `node tools/economy_smoke.cjs <wasm> visible-ore`）。`smoke_client_host.cjs` 会在同级 `wasm-sdk/rust/vera20k-sdk/src/props.rs` 存在时校验内嵌的 489 项 prop ID 快照，漂移即失败（可用 `SMOKE_SKIP_SDK_PROPS_CHECK=1` 跳过）。真实 VERA20K Host/游戏内验收由宿主集成测试承担，不能由这里的合成宿主替代。

当前（2026-12-30，artifact SHA256 `582B27BA...B03F16`）实测行为与脚本断言：movement/opening/economy/rotation 均 PASS；`front_smoke` 的可见敌情扫描 PASS、`withdraw` 场景产生真实 FallBack `Move`（77 -> (13,12)），但非自主 Front 的 March `AttackMove` 被 W15 `SiteRisk` 硬审查以“无已知路线风险”静默丢弃（`host_ground_ops/front_coverage` 仅自主路径提供），故 `visible`/`wave` 如实记录 0 force orders；`reinforce_smoke` 断言首笔 `QueueProduction` 与主机侧原生交付，但当前非自主 TicketlessObserved 移动购买在下一 survey 因 `delivery_pending` 无 native receipt 报 `SkyLyn: mobile production changed or timed out` 并停止（脚本按此真实结果判定，不伪造 `TakeProduct`）。

`validate_release.py --engine-zip <path>` 需要外部 v4 ZIP；`country_challenge.py` 需要适配器 WASM 与 sim-bench。缺少外部条件时会失败或阻塞，不得把未运行写成通过。

2026-12-26：51 个历史脚本/用例清单已移入 `historical/`；它们对已移入 `_trash/reorg-20261226-0220` 的旧 SDK、证据树与源快照的路径未重写，不能直接运行。
