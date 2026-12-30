# 源码布局

依赖方向只有一个：`core` → `ra2` → `adapters`。`src` 不依赖 VERA20K SDK，不读游戏内存、不写原生出口；这些只在 `adapters`。`core` 保持引擎无关；RA2 的规则解释和领域实现全部在 `ra2`。

```text
src/
├── core/        授权、任务、Gateway、Snapshot、migration trace 等引擎无关契约
└── ra2/
    ├── world.rs actor.rs controller.rs l4.rs runtime.rs   # 跨模块枢纽，留根
    ├── shared/      # 世界共享的事实/账本与计划帧（9个旧顶层模块）
    ├── operations/  # 行动、恢复、运输等跨层操作集成（19个旧顶层模块）
    ├── l0/          # 规则/几何/经济事实与政策投影
    │   └── policy/  # 30 个 *_policy.rs 策略模块
    └── runtime/     # Runtime 的服务、战场与经济实现；front/ mobility/ specialist/ ability/ 等子目录保留
```

目录整理不改变公开模块路径：`ra2/mod.rs` 用 `pub use shared::…` / `operations::…` 重导出，`l0/mod.rs` 用 `pub use policy::…`，所以 `crate::ra2::combat`、`skylyn::ra2::l0::plan_policy` 等旧引用仍然有效。新文件按职责放入对应目录，同时在父模块重导出；不要只移动文件而破坏旧路径。

`shared` / `operations` 是按依赖和职责做的工程分组，不是新层级；`l0` 是既有逻辑层名称。`ra2` 根的 `world/controller/actor/runtime` 被大量内部与测试引用，保持稳定，不在本轮继续拆分。

## 与 adapters 的边界

- `adapters/shared/host.rs` 及 `host/*.rs` 是 SDK/宿主侧的观察投影和出口衔接，只由两个 WASM adapter 的 `#[path]` 引入；它们可以依赖 `skylyn`，反过来 `src` 不能依赖它们或 SDK。
- `host/economy_ops.rs`、`host/engagement.rs`、`host/front.rs` 等文件名与 `src/ra2/runtime/…` 对应，是同一能力的宿主侧配对，不是重复实现。改 Runtime 的 Frame 或准入时，要同步检查对应 host 投影。
- `adapters/vera20k-bot` 与 `vera20k-copilot` 是独立 Cargo 构建；`vera20k-native` 是历史原生移动 smoke 桥。它们共享 `SkyLyn` 库和 `adapters/shared`，但不在主 Cargo workspace 中。

2026-12-26 只整理了 `ra2` 的 `shared`、`operations` 与 `l0/policy` 分组；未把尚未接入模块树的实验性文件强行改成生产代码，而是把 `runtime_test_fixture.rs`、未声明的 `runtime/specialists.rs` 与 `runtime/front/{force,strategic,tactics}.rs` 移入 `_trash/reorg-20261226-0220/unwired-src/`，避免把未验证行为带进构建。
