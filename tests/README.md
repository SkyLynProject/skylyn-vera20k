# Tests

`tests/` 顶层每个 `.rs` 都是 Cargo 自动发现的独立集成测试目标；子目录不会被自动发现。当前 54 个文件，约 541 个 `#[test]`。用公开 `skylyn` API 离线、确定性验证。

## 命名地图

| 名称型 | 用途 |
|---|---|
| `*_contract.rs`（如 `combat_contract.rs`、`economic_contract.rs`） | L0/L1/领域行为契约；`79–86` 数字是历史能力编号，不是当前版本号 |
| `runtime_*_mNN.rs`（M04–M19，共 16 个） | migration-II 阶段 Runtime 集成回归。`m04–m07`、`m14–m16` 等名字刻意保留迁移批次号；它们是有效回归，不是垃圾，不因名字难看删除 |
| `runtime_production_lanes.rs`、`runtime_m12.rs` | 最近仍在演进的 Runtime/生产/授权回归，优先保留 |
| `ownership.rs`、`snapshot_v2.rs`、`rule_interpretation.rs`、`gateway_attempt_v2.rs` | core 授权、快照、解释与 Gateway 基础契约 |
| `legacy_queries.rs` | 当前 `l0::legacy_timing` 等算法回归；“legacy”是历史语义，不是旧仓库路径 |

新测试命名用语义名，不再加 `mNN`、`v2` 或 `test2`。原编号名称不能批量改，因为测试目标名/文档会引用；要改须留旧→新映射。

## 规则

- 新测试放 `tests/` 顶层，`<capability>_contract.rs` 或 `<runtime>_<scenario>_contract.rs`；只经公开 API 验证，不依赖本机路径、游戏/网络或墙钟。
- 一个测试一个清楚的行为；夹具值必须符合字段语义。源结构新增字段时同步填正确值，不能为了编译全部填默认还宣称语义不变。
- 不创建重复测试、不删跳过测试来掩盖失败。行为改变导致旧断言不成立时说明契约变化；纯结构整理只记录既有失败基线，不顺手改策略。
- 新测试先搜索同名/相似合同；共享 helper 只有确实复用才提取。无需为一行断言新建框架。
- 以后新写/改行为时的最低验证：`cargo check --all-targets --locked` 与相关 `cargo test --locked`，报告真实结果。维护者 2026-12-26 已明确当前旧内容大部分要重开发，仓库整理阶段不要求跑 Cargo/测试，旧失败不阻塞清理。

维护者 2026-12-26 的清理只修复了 8 个既有夹具与新增字段的编译错（`command_id: 0` / `engaged_by_target: false`），没有删除测试，也没有修复当时已存在的行为断言失败（见根 `AGENTS.md` 的“验证与交接”基线）。
