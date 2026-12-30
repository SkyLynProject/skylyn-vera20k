# Historical tools

这些脚本属于 migration-II / M 阶段或 R02–R12 历史证据链，**不是当前回归入口**。2026-12-26 清理时从 `tools/` 根目录整体移入此目录，保持同目录 import、相对文件名与原有代码内容，未伪装修复。

- 依赖根 `legacy/` 的脚本（例如 `verify_extraction.py`、`migration2_native_trace.py`、`restore_legacy_line_endings.py`）已失去必需源快照；旧快照/`migration2` 已移出工作树到 `_trash/reorg-20261226-0220/`。不要运行 `restore_legacy_line_endings.py` 去写归档。
- 依赖 `migration2/` 的 M10–M20 gate、verify_m*、m20_matrix 与相关测试已不具备输入，当前均不可运行。
- `autoplay_benchmark.py`、`wasm120.py` 仍引用旧的根 `autoplay/benchmarks/v41.json`；该文件现位于 `data/matches/autoplay/benchmarks/v41.json`。它们属于旧 V41/轮次分析，不进入当前流程。
- R02/R12 工具与用例清单保留来源记录；不要把历史胜率当当前验收。

若要恢复其中某件工具，先重新提供其外部输入并审阅路径与依赖；本目录的存在不表示它已通过或仍适用。
