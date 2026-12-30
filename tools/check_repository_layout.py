#!/usr/bin/env python3
"""Read-only guard for the cleaned repository layout.

Run from the repository root:
    python -B tools/check_repository_layout.py

This is not a build or gameplay test. It catches accidental re-introduction of
root scratch files, match logs/archives, broken MANIFEST paths, and source files
that bypass the established module groups.
"""
from __future__ import annotations

import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MATCHES = ROOT / "data/matches"
errors: list[str] = []


def need(condition: bool, message: str) -> None:
    if not condition:
        errors.append(message)


def check_root() -> None:
    allowed = {
        ".agents", ".git", ".gitignore", "AGENTS.md", "Cargo.lock", "Cargo.toml",
        "LICENSE", "README.md", "_trash", "adapters", "data", "dist", "docs",
        "scripts", "src", "target", "tests", "tools",
    }
    actual = {p.name for p in ROOT.iterdir()}
    extra = sorted(actual - allowed)
    need(not extra, f"unexpected root entries (move scratch to _trash or document them): {extra}")
    for name in ("AGENTS.md", "README.md", "Cargo.toml", "Cargo.lock", "LICENSE"):
        need((ROOT / name).is_file(), f"missing root file: {name}")
    for name in ("src", "adapters", "data", "docs", "scripts", "tests", "tools"):
        need((ROOT / name).is_dir(), f"missing root directory: {name}")
    for name in ("legacy", "legacy-skylyn", "autoplay", "migration2", ".temp", ".gitattributes"):
        need(not (ROOT / name).exists(), f"removed root path is back: {name}")


def check_matches() -> None:
    expected_top = {"README.md", "MANIFEST.json", "SUMMARY.json", "autoplay", "skylyn"}
    actual_top = {p.name for p in MATCHES.iterdir()}
    need(actual_top == expected_top, f"data/matches shape changed: {sorted(actual_top)}")
    for name in ("legacy-skylyn", "legcay", "funny"):
        need(not (MATCHES / name).exists(), f"obsolete matches directory is back: {name}")

    all_files = [p for p in MATCHES.rglob("*") if p.is_file()]
    forbidden = {".log", ".zip", ".rar", ".7z", ".gz", ".tar"}
    bad = sorted(str(p.relative_to(MATCHES)) for p in all_files if p.suffix.lower() in forbidden)
    need(not bad, f"logs/archives are not allowed in data/matches ({len(bad)} found): {bad[:4]}")
    for p in MATCHES.rglob("*"):
        if p.is_dir():
            need(p.name != "__pycache__", f"unexpected cache in data/matches: {p}")

    autoplay = MATCHES / "autoplay"
    expected_autoplay = {
        "ap010-baseline-20261202", "ap019-baseline-20261203", "ap020r5-baseline-20261203",
        "ap021-native-candidate-20261218", "ap022-native-candidate-20261218",
        "ap050-native-candidate-20261220", "ap106", "ap106-final", "ap106-valid",
        "ap116-dev120", "ap120-diagnostic-baseline", "ap121-exp1", "ap121-exp2", "ap121-exp3",
        "benchmarks", "campaign-smoke", "integration-original-ai-20261208", "misc",
        "p3-original-ai-20261207", "p31-recovery-original-ai-20261207",
        "r5a-failed-seeds-retest-20261203", "r5b-failed-seeds-wall1800-20261203",
        "r5c-baseline-20261204", "r5f-baseline-20261204", "r5f-original-ai-20261206",
        "rc11-nocache16", "rc12r11-full32", "rc12r11-full32-w3600", "seed24301-smoke-replay",
        "u25", "u5", "upstream147-merge-dev120", "upstream147-merge-original",
        "v48", "v52", "v52-campaign", "v55", "v66", "v93-r3",
    }
    actual_autoplay = {p.name for p in autoplay.iterdir()}
    need(actual_autoplay == expected_autoplay, f"autoplay batch shape changed: {sorted(actual_autoplay ^ expected_autoplay)}")
    need(all(p.is_dir() for p in autoplay.iterdir()), "autoplay must contain batch directories only")
    need((autoplay / "benchmarks/v41.json").is_file(), "missing moved v41 benchmark")
    need((autoplay / "misc/replays").is_dir(), "missing consolidated replay directory")
    need((MATCHES / "skylyn").is_dir(), "missing skylyn directory")
    expected_skylyn = {"country-challenge-baseline", "country-challenge-m20", "country-challenge-r12", "wasm120"}
    need({p.name for p in (MATCHES / "skylyn").iterdir()} == expected_skylyn, "skylyn round directories changed")

    manifest = json.loads((MATCHES / "MANIFEST.json").read_text("utf-8"))
    need(set(manifest) >= {"policy", "sources", "large_files_skipped", "totals", "notes", "updated"},
         "MANIFEST missing required keys")
    need(manifest.get("large_files_skipped") == [], "large_files_skipped must stay empty after log cleanup")
    expected_sources = {"autoplay-results", "autoplay-runs", "skylyn", "autoplay-native-candidates"}
    need(set(manifest["sources"]) == expected_sources, f"MANIFEST source set changed: {sorted(manifest['sources'])}")
    count = byte_count = 0
    for name, source in manifest["sources"].items():
        base = Path(source["archived_path"]).resolve()
        need(base.is_relative_to(MATCHES.resolve()), f"{name}: archived_path escapes data/matches")
        need(base.is_dir(), f"{name}: archived_path missing: {base}")
        need("_trash" not in str(base), f"{name}: manifest points into _trash")
        index = source.get("file_index", [])
        need(bool(index), f"{name}: empty file_index")
        index_bytes = 0
        for item in index:
            p = base / item["path"]
            need(p.is_file(), f"{name}: indexed file missing: {item['path']}")
            need(p.suffix.lower() not in forbidden, f"{name}: forbidden indexed file: {item['path']}")
            if p.is_file():
                size = p.stat().st_size
                need(size == item.get("bytes"), f"{name}: byte mismatch: {item['path']}")
                index_bytes += size
        count += len(index)
        byte_count += index_bytes
        if "kept_files" in source:
            need(source["kept_files"] == len(index), f"{name}: kept_files != len(file_index)")
        if "kept_bytes" in source:
            need(source["kept_bytes"] == index_bytes, f"{name}: kept_bytes != indexed bytes")
    totals = manifest["totals"]
    need(totals.get("archived_files") == count, "MANIFEST archived_files != indexed file count")
    need(totals.get("archived_bytes") == byte_count, "MANIFEST archived_bytes != indexed byte count")
    need(totals.get("skipped_large_files") == 0 and totals.get("skipped_large_bytes") == 0,
         "skipped_large_* totals must be zero")
    need(manifest.get("updated") is not None, "MANIFEST updated missing")
    need((MATCHES / "SUMMARY.json").is_file(), "missing SUMMARY.json")


def check_src() -> None:
    ra2 = ROOT / "src/ra2"
    expected_rs = {"actor.rs", "controller.rs", "guard.rs", "l4.rs", "mod.rs", "runtime.rs", "world.rs"}
    actual = {p.name for p in ra2.iterdir()}
    need(actual == expected_rs | {"shared", "operations", "l0", "runtime"},
         f"src/ra2 root layout changed: {sorted(actual)}")
    for group in ("shared", "operations"):
        need((ra2 / group / "mod.rs").is_file(), f"missing src/ra2/{group}/mod.rs")
        need(any((ra2 / group).glob("*.rs")), f"src/ra2/{group} has no modules")
    l0 = ra2 / "l0"
    leftover_policy = sorted(p.name for p in l0.glob("*_policy.rs"))
    need(not leftover_policy, f"L0 policy files must live in l0/policy: {leftover_policy}")
    policy = l0 / "policy"
    need((policy / "mod.rs").is_file(), "missing src/ra2/l0/policy/mod.rs")
    policy_modules = [p for p in policy.glob("*.rs") if p.name != "mod.rs"]
    need(len(policy_modules) == 30, f"expected 30 policy modules, found {len(policy_modules)}")
    need("pub mod policy;" in (l0 / "mod.rs").read_text("utf-8"), "l0/mod.rs must expose policy group")
    need("mod shared;" in (ra2 / "mod.rs").read_text("utf-8")
         and "mod operations;" in (ra2 / "mod.rs").read_text("utf-8"),
         "ra2/mod.rs must declare shared and operations groups")
    for obsolete in ("runtime_test_fixture.rs", "runtime/specialists.rs",
                     "runtime/front/force.rs", "runtime/front/strategic.rs", "runtime/front/tactics.rs"):
        need(not (ra2 / obsolete).exists(), f"unwired source file returned to compile tree: {obsolete}")
    need(not (ROOT / "adapters/shared/host/counter.rs").exists(), "unwired adapter counter.rs returned")


def check_tests_tools() -> None:
    tests = ROOT / "tests"
    need((tests / "README.md").is_file() and (tests / "AGENTS.md").is_file(), "tests docs missing")
    need(all(p.is_file() for p in tests.iterdir()), "tests must stay a flat Cargo-discovered directory")
    need(sum(1 for p in tests.glob("*.rs")) == 54, "test target count changed; update tests README/mapping")
    tools = ROOT / "tools"
    allowed = {
        "README.md", "check_repository_layout.py", "country_challenge.py", "economy_smoke.cjs",
        "front_smoke.cjs", "historical", "movement_smoke.cjs", "opening_smoke.cjs",
        "prepare_native_smoke.py", "reinforce_smoke.cjs", "rotation_smoke.cjs",
        "run_native_smoke.py", "smoke_client_host.cjs", "smoke_harness_selftest.cjs",
        "smoke_sdk_props.cjs", "test_native_smoke.py", "validate_release.py",
    }
    need({p.name for p in tools.iterdir()} == allowed,
         f"tools root changed; document/move historical scripts: {sorted(p.name for p in tools.iterdir())}")
    need((tools / "historical/README.md").is_file(), "tools/historical/README.md missing")
    need(not (tools / "__pycache__").exists(), "tools/__pycache__ should not be kept")
    need(not (ROOT / "src/README.md").read_text("utf-8").strip() == "", "src/README.md is empty")


def main() -> int:
    for check in (check_root, check_matches, check_src, check_tests_tools):
        try:
            check()
        except Exception as exc:  # surfaces the broken invariant instead of traceback-only
            errors.append(f"{check.__name__} crashed: {type(exc).__name__}: {exc}")
    if errors:
        print(f"FAIL: repository layout guard found {len(errors)} issue(s):", file=sys.stderr)
        for error in errors:
            print(f" - {error}", file=sys.stderr)
        return 1
    print("PASS: root layout, matches manifest/index, src module groups, tests and tools layout")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
