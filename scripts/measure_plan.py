"""Measure CLI planning on invented data. Never request a cleanup."""

import argparse
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess
import tempfile
import time


def measure(exe, rounds, directory):
    root = directory / "projects"
    state = directory / "state"
    state.mkdir()
    env = dict(os.environ, LOCALAPPDATA=str(state), XDG_STATE_HOME=str(state), HOME=str(state))
    old = int(time.time()) - 60 * 86400
    for name in ("old", "linked", "recent", "personal"):
        project = root / name
        output = project / "target"
        output.mkdir(parents=True)
        if name != "personal":
            (project / "Cargo.toml").write_text("[package]", encoding="utf-8")
        artifact = output / "example.bin"
        artifact.write_bytes(os.urandom(1 << 20))
        if name != "recent":
            os.utime(artifact, (old, old))
    os.link(root / "linked/target/example.bin", directory / "external-link")
    runs = []
    for _ in range(rounds):
        start = time.perf_counter_ns()
        result = subprocess.run(
            [exe, "plan", root, "--recover", "2MiB", "--idle-days", "30", "--verify-links"],
            env=env, capture_output=True, check=True, timeout=60,
        )
        data = json.loads(result.stdout)
        runs.append((time.perf_counter_ns() - start) / 1e6)
        plan = data["proposal"]
        selected = [Path(item["path"]).resolve() for item in data["items"]]
        if not plan["complete"] or selected != [(root / "old/target").resolve()]:
            raise RuntimeError("Expected only the idle, unshared build folder")
        if data["link_check"]["additional_linked_files"] != 1:
            raise RuntimeError("The external hard link was missed")
        if plan["shortfall_bytes"] != max(0, (2 << 20) - plan["estimated_bytes"]):
            raise RuntimeError("The goal and remaining shortfall disagree")
    return {
        "platform": platform.system(),
        "machine": platform.machine(),
        "rounds": rounds,
        "first_ms": round(runs[0], 2),
        "median_ms": round(statistics.median(runs), 2),
        "estimated_bytes": plan["estimated_bytes"],
        "shortfall_bytes": plan["shortfall_bytes"],
        "observed_recovery_bytes": None,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path)
    parser.add_argument("--rounds", type=int, default=5)
    args = parser.parse_args()
    if not 1 <= args.rounds <= 100:
        parser.error("Choose between 1 and 100 rounds")
    with tempfile.TemporaryDirectory(prefix="rilldisk-plan-") as workspace:
        print(json.dumps(measure(args.executable.resolve(strict=True), args.rounds, Path(workspace))))
