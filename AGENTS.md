# AGENTS.md — SkyLyn / 天翎 仓库维护规范

状态：生效。适用于 `skylyn-vera20k` 整个仓库。维护者于 2026-12-26 要求按本规范保持代码、matches 数据、测试和目录结构清晰可读。

本文件是工作契约，不是游戏设计规范。架构和权限的权威仍是冻结合同与公开文档；本文件约束如何改仓库、如何交付，避免把可工作的源码库变成堆积场。

## 1. 变更纪律

- 先读本文件、[src/README.md](src/README.md)、[data/AGENTS.md](data/AGENTS.md)、[tests/AGENTS.md](tests/AGENTS.md) 及要改区域附近的 README；再读实际代码。旧报告只是历史证据，不作现状权威。
- 区分讨论与实施授权。明确授权的任务直接推进；不要为了让维护者重复确认而停下。重大不可逆选择、规则/API 改变、外部发送、提交/推送仍单独确认。
- 保护用户未提交修改。不得 `git reset --hard`、`git restore`、`git checkout --`、`git clean` 或覆盖来源不明的修改。先 `git status --short`，读 diff，再动。
- 删除只按授权执行：受 Git 管理的用 `git rm`；不受管理的移入本工作区 `_trash/`，不直接永久删除，不写系统回收站。`_trash/` 被忽略，不提交，不是源码的一部分。
- 纯移动/改名与行为改动分开做；每次移动都要有旧路径→新路径映射，并同步引用、索引、检查器。不要在一个大改里顺手改算法。
- 小步实施，检查点可恢复；不要留下半搬完的目录、临时副本、`.bak`、`old/`、`final2/`、`funny/`、拼写变体或并行的第二棵树。
- 不要为了“整理”删除测试、归档证据或历史许可。清理归档须用户明确授权；无法判断时保留并标记，不猜着删。
- 一句任务契约没有给出的长期目标不要自行扩张。整理优先于重构；无必要不新增依赖、框架、服务、脚本或目录。

## 2. 仓库地图与结构约束

```text
src/core/         引擎无关契约：授权、任务、Gateway、Snapshot、migration trace
src/ra2/          RA2 领域实现与 Runtime
  world.rs actor.rs controller.rs l4.rs runtime.rs   稳定枢纽，留根
  shared/         共享事实、帧、账本与计划（9 个模块）
  operations/     行动、恢复、运输、能力等集成（19 个模块）
  l0/             规则、几何、经济事实与政策；policy/ 收纳 30 个 *_policy.rs
  runtime/        Runtime 服务实现；保留 front/ mobility/ specialist/ ability/ 等子目录
adapters/         SDK/宿主边界与 WASM/native 入口
data/matches/     结构化 matches 数据与索引（详见 data/AGENTS.md）
tests/            Cargo 自动发现的集成测试，顶层 *.rs（详见 tests/AGENTS.md）
tools/            现行入口在根；历史工具在 tools/historical/（只封存）
docs/             现行文档、设计/规范、历史证据；docs/legacy 是历史
scripts/          打包/辅助脚本
```

- 根目录只放仓库级文件（README、AGENTS、LICENSE、Cargo 清单）和上述目录。`target/`、`dist/`、`_trash/` 是生成物/回收区，被忽略、不入库。
- 根目录不得再出现 `legacy/`、`legacy-skylyn/`、`autoplay/`、`migration2/`、`*.patch`、证据 zip、`.temp/` 或随手交接文件。matches 只进 `data/matches/`；旧 `legacy/` 已于 2026-12-26 移除，法律声明与来源清单移到 `docs/legal/VERA20K/`、`docs/evidence/legacy-source-manifest.json`。
- 临时辅助文件放系统临时目录或 `_trash/`，完成后不留在根目录。不要新增第二份“临时下载/最终版”数据。
- 新增顶层文件或目录前先确认没有现有归属，并同时更新本文件、README 和结构检查器。想不清归属就不新增。
- 历史文档（`docs/legacy/`、`docs/autoplay-dev-trace/`、`docs/development/rounds/` 等）保留原始路径和证据，不为追新链接批量改写；现行入口的失效路径才修正。

## 3. 编写代码

- Rust 2024。遵守 rustfmt、Clippy 和惯用命名；新公共 API/非显然不变量写文档注释。注释说明原因，不重复代码。
- 依赖方向 `core → ra2 → adapters`，不可反向。`src/` 不依赖 `vera20k-sdk`，不读游戏内存、不写原生出口。SDK 读写与席位投影只在 `adapters/`；`core` 不含 RA2 领域词汇。
- `adapters/shared/host.rs` 与 `host/*.rs` 是宿主侧投影；与 `src/ra2/runtime/` 同能力同名是配对而非副本。改 Runtime Frame/准入时同步检查 host 投影，不要在 `src` 再放 SDK 访问。
- 新源码按职责进现有目录：L0 策略进 `src/ra2/l0/policy/`，在 `policy/mod.rs` 声明，并在 `l0/mod.rs` 用 `pub use policy::<name>;` 保持旧模块路径。共享帧进 `src/ra2/shared/`，行动集成进 `src/ra2/operations/`。不要继续把新模块平铺到 `src/ra2/` 或 `src/ra2/l0/` 根。
- 模块重排必须用 `pub use`/重导出保持既有 `crate::ra2::…`、`skylyn::ra2::…` 路径；只有确认全仓调用方并更新迁移说明后才可改公开路径。不要用不透明的 `#[path]` 图省事制造假分组。
- 文件按一个主要职责组织；领域名用明确英文名词/动词，不用 `m05`、`v2`、`temp`、`fix2` 一类批次号或修补编号。已有历史文件名保留并在 README 解释，新名不得更差。
- 合并前确认文件在模块树中、被真实代码或明确测试引用。未声明、无入口的源码移入 `_trash/`，不要把未验证实验当生产代码；也不要擅自接入改变行为。
- 公共合约优先用小型结构/枚举/函数表达；错误必须显式，不吞错。无理由的 `unwrap`/`expect`、`unsafe`、全局可变状态、重复实现、跨层捷径禁止；测试断言式 `unwrap` 可接受。
- 文件规模服务可读性而非计分：新文件如果出现多个可命名职责，应拆成同目录模块；已存在的枢纽大文件（`controller.rs`、`runtime.rs` 等）单独立项再拆，不夹在目录清理里。
- 只改必要范围。不要顺手重命名公共 API、更新无关旧文档、格式化未触及的巨大文件，或把未提交修复回滚成 HEAD。

## 4. matches 数据入库

统一放 `data/matches/<来源>/<批次>/`，详细 schema 与检查表见 [data/AGENTS.md](data/AGENTS.md)。任何入库都要同时过下面的门槛：

1. **归属与命名**：原生 AutoPlay 进 `data/matches/autoplay/`；SkyLyn 诊断进 `data/matches/skylyn/`。新批次用有意义的 lowercase-kebab-case，可带日期（如 `ap122-purpose-20261226`）；不新建拼写变体、`misc2/`、`other/`、`funny/`。不确定归属先问，不要塞进根。
2. **只留有用数据**：新增入库只收结构化结果（JSON/JSONL/CSV）和必要短报告（MD）；不收日志 `.log`、压缩包 `.zip/.rar/.7z`、补丁、可执行文件、截图原件或整棵上游快照。大日志放外部归档，不入库；`_trash` 中旧日志随时可清理，不是证据来源。
3. **真实与单一来源**：payload 字节不改（不改换行、不改字段、不重新序列化已存在的 JSON）；不要同一内容复制到两个目录、不要靠软链接伪装归档。派生统计须独立命名并说明生成命令；不确定/空值保留 unknown，不填假零。
4. **索引**：更新 `data/matches/MANIFEST.json` 的 `sources.<source>`：`original_path`、`archived_path`、`file_index`（相对 archived_path 的 path + bytes）、`kept_files/kept_bytes`（适用时）、`updated`。确认每条 `archived_path/path` 都真实存在且大小一致；不登记日志或不存在文件。`SUMMARY.json` 只在可复现统计后更新，并保留各种本口径分开，不混算胜率。
5. **读者能懂**：在 `data/matches/README.md` 或批次 README 写清来源、日期、工具、种子/地图/国家、场数、结果口径、已知缺失和清理日期。不要只放一堆没有上下文的 CSV/JSON。
6. **入库前检查**：运行 `python -B tools/check_repository_layout.py`，确认 `data/matches` 无 `.log/.zip/.rar`、无重复树、根无散落数据；`git -c core.whitespace=cr-at-eol diff --check` 通过（Windows 工作树是 CRLF，必须忽略行尾 CR 的假阳性）；`git status` 里只见有意的新批次。没被用户要求不要 `git add -f` 大文件或提交。

清理已有 matches 也要先分类：有复核价值的结构化结果保留，纯日志/压缩包/重复整树经明确授权后移 `_trash`；不要误删唯一的结构化证据或原始 provenance 说明。不得自动把历史数据“去重”到只剩一份却留下断索引。

## 5. 测试用例

- 测试验证行为/契约，不为凑覆盖率或文件名整齐而写。一个测试只断言一个清楚场景；输入夹具、动作和预期价值独立可读。
- 新集成测试放 `tests/` 顶层、自动被 Cargo 发现；命名用 `<capability>_contract.rs` 或 `<runtime>_<scenario>_contract.rs`。不要新建 `runtime_m99` 这类阶段编号名，不要以 `legacy`、`tmp`、`test2` 命名。旧 `*_mNN.rs` 是历史批次名，保留但新测试不模仿。
- 只通过公开 API 验证；确定性、离线，不连真实游戏/网络，不依赖本机路径。外部引擎/素材验证单独列为 smoke/gate，不冒充普通 cargo test。
- 修生产结构时同步更新夹具且填语义正确的值；不能为了编译全填默认而不检查行为。若字段语义未知，标出并问，不猜。
- 不删或跳过失败的测试来自保。行为改变造成旧断言失效时，写明契约变化和证据；若任务只清理结构，既有测试失败按原样记录（基线），不冒充通过，也不顺手把算法改了。
- 不重复测试：新增前搜索相同契约；共享辅助只在确有两个调用者时提取，不要为 1 个测试造抽象层。
- `tests/README.md` 说明历史编号与当前测试组织；移动/重命名测试要留映射。

## 6. tools、文档与参考

- `tools/` 只放当前入口和 [tools/README.md](tools/README.md) 中列出的工具；一次性分析、已无输入的 migration gate、旧轮次脚本放 `tools/historical/`，并在 README 标清“不可作为当前 gate”。历史脚本不为好看逐个修脚本路径；不要将 `_trash` 当输入。
- 现行脚本入口保持根部位置，移动会使 `Path(__file__).parents[1]`、文档命令和相互 import 失效；要移动必须整组 + 改 ROOT + 改命令/文档并重新验证。缓存 `__pycache__/` 不入库。
- 文档一主题一个权威入口；根 README 是导航，不新增随手状态报告/handoff 文件。现行文档与历史资料分清；历史归档原文不重写。
- 本次结构调整后：`src/README.md` 讲代码布局，`adapters/README.md` 讲宿主边界，`data/matches/README.md` 讲数据，`tests/README.md` 讲测试，`tools/README.md` 讲工具。改结构就更新对应 README 与检查器。

## 7. 验证与交接

- **仓库整理 / 旧内容清理**：维护者 2026-12-26 明确说现有内容大部分都要重开发，不需要为了整理去编译或测试旧代码，也不要以旧测试通过作为清理验收。此范围的验收是 `python -B tools/check_repository_layout.py`、`git -c core.whitespace=cr-at-eol diff --check` 和 `git status --short` 的路径/索引核对；不要花轮次修旧编译错误或旧行为断言。旧内容是否存在失败只按需记录，不能因此把整理说成“未完成”。
- **以后新写代码/修改行为**：只在这时才要求为新改动补或更新测试，并按改动范围运行 `cargo check --lib --locked`、`cargo check --all-targets --locked`、相关 `cargo test --locked`。报告实际结果，不伪造 PASS。
- 当前旧测试基线只作历史信息：`tests/` 保留 54 个目标；整理期间补过 8 个夹具字段使全目标可编译，但仍有 24 个既有行为断言失败，分布在 runtime_formation_m05、m09、m13、m14、m15、m18、m19、runtime_production_lanes、runtime_specialist_m07。它们现在**不是验收阻塞项**，也不需要继续修；以后重开发时再决定替换或废弃。
- 交付写：改了哪些结构与原因、保留了什么、测试/检查实际结果、未做/失败项、可恢复路径（`_trash/…`）。不要只给“已整理完毕”。
- 除非用户明确要求，不 commit、不 push、不创建 PR、不改外部仓库。`_trash/` 不提交；提交前逐项看 `git status --short`。

## 8. 跨项目成果共享

已批准的 SkyLyn 跨项目协作约定见 `../skylyn/SHARING.zh.md` / `../skylyn/SHARING.md`（v1.0，2026-12-23）；统一成果目录为 `../skylyn-reference/sharing/`，格式见 `../skylyn-reference/sharing/CONTRIBUTION-SCHEMA.md`。它只约束研发协作，不新增游戏内权限、不修改冻结 v2.0 规范、不强制抽公共 SDK、不授权直接改其他仓库。许可未核验的材料不得复制/发布。

---

维护记：2026-12-26 按维护者要求重写本文件，落实目录分层、matches 精简入库、测试规则和结构检查。以后修改本规范也须保持短而可执行，不把它写成新的状态报告。
