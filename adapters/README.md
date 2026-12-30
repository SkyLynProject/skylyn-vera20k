# Host adapters

- `vera20k-bot` builds `skylyn_bot.wasm` for a computer seat. It reads `SeatHouse` and `ControlDomains` and sends player-equivalent orders through the shared Runtime and Gateway.
- `vera20k-copilot` builds `skylyn_ra2_copilot.wasm` for the client. Automation requires the room setting and delegated control.
- `shared` holds the observation and native command integration. `vera20k-native` contains the historical native movement smoke adapter.

Round 3 makes both adapters formal source targets sharing one reviewed
sibling `wasm-sdk/rust/vera20k-sdk` source and one SkyLyn core/Runtime/Gateway:
`skylyn_bot.wasm` is the host-selected StandardPlayer seat with the opt-in
`standard-player` feature and synchronous ticketed `order_at`;
`skylyn_ra2_copilot.wasm` is the client-viewer delegation adapter using
`Client::order` (TicketlessObserved, no `standard-player` feature/imports).
Do not load the Bot in compatibility mode or an offline async worker. Future
D10-authorized builds run `cargo build --release --locked` in each adapter
directory and place artifacts under `target/wasm32-unknown-unknown/release/`;
release wasm builds and real-game acceptance are NOT_RUN. See the
[AP022 migration ledger](../docs/development/AP022-WASM-MIGRATION.md) for
the current source/host pairing and verification limits; the historical
[TEST_AGENT.md](../docs/status/TEST_AGENT.md) is not a current PASS receipt.

## 当前验证状态（2026-12-30，DUAL/D 适配器）

- 编译检查：`vera20k-bot` 与 `vera20k-copilot` 各自执行 `cargo check --lib --locked` 均为 exit 0、0 error（仍有 warning）；`cargo check --lib --tests --locked` 也均为 exit 0、0 error（覆盖 wasm32 下 `#[cfg(test)]` 编译）。
- SDK 同源与隔离：两侧 `cargo metadata --locked --offline` 解析出的 `vera20k-sdk` manifest 均为 `wasm-sdk/rust/vera20k-sdk/Cargo.toml`；Bot 启用 `standard-player` feature，Copilot feature 列表为空。`adapters/vera20k-copilot` 与 `adapters/shared/host*` 中不存在 `standard_player` 导入；Copilot 的 `adapter_facts` 对 StandardPlayer 专属事实继续返回 `Err(Status::Unsupported)`。
- host 目标单元测试（`cargo test --lib --locked --target x86_64-pc-windows-msvc -- --skip engineer_preference_uses_guards_structures_paths_and_native_rank`；因 SDK 的 wasm 宿主 import 在此目标无符号，链接时仅用 `-C link-arg=/FORCE:UNRESOLVED` 绕过，未调用这些桩）：Bot 203 passed / 0 failed / 1 filtered，Copilot 192 passed / 0 failed / 1 filtered，均 exit 0。SkyLyn 库测试 `cargo test --lib --locked` 900 passed / 0 failed（含新增 7 个 ManualMove 共享 Gateway/AuthorityBook/恢复测试）。filtered 项 `engineer_preference_uses_guards_structures_paths_and_native_rank` 在纯断言通过后调用 SDK FFI，在 host 链接桩下不可执行。`host::engagement` 的 Runtime 集成 fixture 已与 skylyn `complete_ground` 新契约同步（含 `projectile_catalog_complete`、`incoming_coverage`、`actors`）。
- wasm32 release 构建（`cargo build --release --locked`，均 exit 0）：Bot 产物 `adapters/vera20k-bot/target/wasm32-unknown-unknown/release/skylyn_bot.wasm`，3,521,435 bytes，mtime 2026-12-30 21:53:41，SHA256 `52469E1421ED1A77553CFB961DCA46E72607580EDC65B1012FAA8ED7A0EFDE1F`；exports `memory`/`on_events`/`on_frame`；imports 16 个（`vera:sim@1.0` 12、`vera:client@1.0` 3、`vera:copilot@1.0` 1 且仅 `order_at`）。Copilot 产物 `adapters/vera20k-copilot/target/wasm32-unknown-unknown/release/skylyn_ra2_copilot.wasm`（2026-12-30 23:58:08 task-3 shared Gateway/probe 重建），2,468,281 bytes，SHA256 `582B27BA2BE411C080B7EBC63AE48EE3EDB7CB86BDC4C5615EC67B8496B03F16`；exports `memory`/`client_on_events`/`client_on_render`/`client_on_start`；imports 仅 10 个 `vera:client@1.0` 函数，`vera:copilot@1.0`/`order_at`/`standard_player` 字节计数均为 0。移动冒烟 `node tools/movement_smoke.cjs <copilot.wasm>` 在该重建产物上 9 项场景（move/multi/disabled/cancel/manual/grouped/toggle/refuse/stuck）PASS；仍不等同真实宿主/游戏内行为验收。
- 未执行：真实宿主/游戏内验收、D10 发布；旧 `tools/*_smoke.cjs` 合成宿主使用已废弃 prop 编号与旧语义，不作为本轮验收证据。以上编译与 host 单元测试不等同于真实游戏行为验收 PASS。

## 与 src 的边界

- `src/core` 是引擎无关的授权/任务/命令契约；`src/ra2` 承载规则解释与 Runtime。二者不导入 `vera20k-sdk`，不直接做原生读取或写入。只有适配器可以接触 SDK、座位观察和出口。
- `shared/host.rs` 与 `host/*.rs` 由 bot/copilot 的 `#[path = "../../shared/host.rs"]` 共同引入，负责把合法 SDK 观察投影为 `skylyn` 的 Frame 并衔接命令。`host/economy_ops.rs`、`host/front.rs` 等与 `src/ra2/runtime/` 同能力文件同名，是宿主侧投影与领域侧的配对，不是第二套引擎实现。
- `vera20k-native/skylyn_bridge.rs` 是历史原生移动 smoke 用的桥接，不进入主库或 WASM 构建。原生 smoke 的临时引擎在外部 prepared engine 目录生成，不写回本仓库。
- `shared/host/counter.rs` 当前未被 `host.rs` 声明，不参与构建；已移入 `_trash/reorg-20261226-0220/unwired-src/` 保留为未完成适配器工作记录，不应视为现行 API。

## 适配器能力边界（P0-01）
- `shared/host.rs` 与 `host/*.rs` 不得直接引用 `vera20k_sdk::standard_player::*`。标准席位观察通过各适配器 crate 根部的 `adapter_facts` 模块提供：`vera20k-bot/src/lib.rs` 调用 sibling SDK 的真实 `standard_player` wrapper；`vera20k-copilot/src/lib.rs` 不启用 StandardPlayer feature/module，以本地同形类型/返回 `Err(Status::Unsupported)` 保持保守门禁且绝不伪造隐藏状态或越权 import。
- Round 3 两个 adapter 依赖同一 reviewed sibling SDK 源版本，但 feature/import 分组独立：Bot 启用 `standard-player`，Copilot 不启用。新增标准席位事实时同时提供两侧 `adapter_facts` 实现（Bot 真读取、Copilot 保守 fallback/Unsupported）并在共享代码只调用 `crate::adapter_facts::*`；不得为了同源而把 StandardPlayer imports 带入 Copilot。
- 该边界解决构建期符号隔离与角色能力边界；2026-12-30 两侧 `cargo check` 已通过，但 release wasm 构建、真实宿主调用与行为/游戏验收仍未执行（NOT_RUN）。

## Copilot shared probe / Gateway 迁移（2026-12-30 task-3）

- Ctrl+Alt+M probe 已从 legacy `Controller` L4 + 私有 `CommandSink<Action>` 迁到共享 `host::Session` 路径：显式 `Order::ManualMove { ty, at, cell }`（`CommandScope::ManualMove`）经共享 Runtime、W15 完整 manual frame、L2 Coordinator、Gateway 与 `ActorAuthorityBook` 提交；共享 `Port { authority: Some(book), identities: Some(ledger), probe_actor: Some(armed_actor), .. }` 执行最终授权并经既有 `send`/`Client::order` 出单。probe 只允许已武装的单一 exact `ActorId` 绕过共享 survey 的 `unselected` 自主排除（其余 owner/on-map/health/group/hold/identity/epoch/budget/frame 检查全部保留）。
- `ExecutionProtocol::TicketlessObserved` 无 ticket：`Port::submit_with_ticket` 返回 `(accepted, None)`，Gateway 记录 `native_ticket=None`、`execution_protocol=TicketlessObserved`，`SubmitRejected`/`Sent` 均不伪造 receipt。仅提交之后独立当前世界观察（位置移动/到达）经 `effect_checked_observed` 结算为 `EffectObserved`；取消/到期/无进展将未决 attempt `retire_timeout` 归档为 `TimedOutUnknown`，不记成功。`Client::order` 拒绝时保持任务，在同一共享 W15/Gateway 路径按 30 tick 重试（t=1,31,...,151），到 no-progress/deadline 停止。
- 授权/角色边界：武装仍要求完整 own 扫描、恰好一个 selected own 单位、`allowed_viewer`（`AutomationAllowed==1`、非旁观、未败退）、未 hold、Native 移动能力；probe 每帧以 fresh owner/on-map/health/type/cell/group 读更新 `IdentityLedger` 与 `ActorAuthorityBook`（manual hold、group excluded/unknown、ownership 改变、未观察均撤销）。`ClientCopilot` 的 `TeamScriptMember` 不在 ClientView 可读范围；host survey 以 `client_role_revocation_fact()` 将这一 StandardPlayer-only AI seat 轴投影为 role-not-applicable（`Known(false)`, fresh），不绕过 owner/group/hold/delegation/selection；Bot 仍走真实 `team_script_member` 读取，`Ok(false)` 才授权，`Ok(true)` 撤销，`Err/Unsupported` 为 Unknown/non-fresh 且 `ActorAuthorityBook` 拒绝。Host 侧读取投影 helper 与未知/拒绝/撤销语义有正反测试。
- 取消/人工接管/恢复：`State::cancel` 递增 epoch、撤销四个域、将未决 probe `manual_move_cancel`（取消 L2 task、归档未决 attempt unknown，不发 Stop）后按 viewer 挂起共享 Session；`Ctrl+Alt+H` 与真实 Player `COMMANDED` 维护 raw `protected` + 精确 ActorId hold（来自 run/probe ledger）并取消；frame 回退/新对局 `rewind()` 取消共享任务、清空 suspended/protected/holds 并递增 session；旧 epoch 的挂起 attempt restore 时归档 detached，不阻塞/不结算新任务。
- 原生命令形状/热键/提示保持：`Order::move_to(unit, cursor_cell)`，同一 hotkey 名/按键及 `move intent armed`、`observed destination reached`、`move not confirmed by deadline or progress`、`cancelled; no new orders` 等提示；`Order::ManualMove` 已加入 recovery wire tag 46 与 recovery scope tag 18，并在 `arbiter`/`w15_reviews`/shared `host/ability.rs` 显式处理。
- 剩余/未完成：真实宿主与真实游戏内验收由 host-live 单独记录；client exact attempt/ticket correlation（D15）仍需上游合同，当前保持保守 TicketlessObserved；若未来 ClientView 暴露 team-script 撤销事实，应替换 role-not-applicable 投影并加入对照测试。

