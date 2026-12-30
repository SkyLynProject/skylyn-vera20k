# SkyLyn VERA20K documentation

| Topic | Entry |
| --- | --- |
| Architecture and responsibilities | [Architecture](design/ARCHITECTURE.md), [Five layers](design/FIVE_LAYERS.md) |
| **Development baselines (key archives)** | [Codex rebuild brief](specs/CODEX_REBUILD_BRIEF.md), [V4 migration & WASM AI engineering spec](specs/V4_MIGRATION_ENGINEERING_SPEC.md), [L0/L3/L4 development spec v1.0](specs/L0_L3_L4_DEVELOPMENT_SPEC.md) |
| Current source and limitations | [Rebuild status](status/REBUILD_STATUS.md), [Migration matrix](status/MIGRATION_MATRIX.md), [Host gaps](status/UPSTREAM_GAPS.md) |
| Tests, benchmarks and video | [Test agent handoff](status/TEST_AGENT.md), [Test results](status/TEST_RESULTS.md), [Benchmark manifest](status/benchmark.json) |
| Evidence records | [C87 validation](evidence/C87_VALIDATION.json), [V1 migration inventory](evidence/v1-migration-inventory.json) |
| Agent working agreement | [AGENTS.md](../AGENTS.md) |
| Prior design studies | [Legacy archive](legacy/vera20k-autoplay/), [Phase two handoff](research/phase2/), [AutoPlay archive manifest](legacy/vera20k-autoplay/data/autoplay-docs-manifest.json) |
| Current AP022 standard WASM Bot migration | [Capability ledger and handoff](development/AP022-WASM-MIGRATION.md) — source candidate, uncompiled in this workspace |
| Migration round records | [SkyLyn rounds R02–R12](development/rounds/) — development notes and manifests, several rounds partial/unverified |
| Pinned AutoPlay v4 source | Removed from the working tree on 2026-12-26; provenance is in [legacy source manifest](evidence/legacy-source-manifest.json) and [upstream legal notice](legal/VERA20K/LEGAL.md) |

The three development-baseline documents under "Development baselines" are the authoritative input set for the ongoing rebuild: the Codex task brief (authorization & WP-A–F scope, architecture invariants), the engineering spec with the full v4 behavior chain and WASM SDK audit, and the L0/L3/L4 development spec (evidence grading, capability chain, advisory query catalog). Treat them as current-guide, not archive.

2026-12-26 repository cleanup removed the `legacy/` source snapshot and archived obsolete migration-II tools. Paths named `legacy/...` or `tools/verify_*.py` below are historical source/provenance references unless the current `tools/README.md` lists the entry as active.

Earlier implementation and inventory entries describe the version named in each file. Use the current status and test logs for release claims.
