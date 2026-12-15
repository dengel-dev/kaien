"""Recheck the earlier scripted workflow evidence without imputing UX scores."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "dedicated"))
import report


def baseline(folder):
    results = []
    reference = None
    for platform in ("kaien", "dokploy", "coolify", "compose"):
        rows = report.read(folder, platform)
        verified = report.analyze(platform, rows)
        if reference is None:
            reference = verified["commits"]
        report.check(reference == verified["commits"], "different Git history")
        first = next(r for r in rows if r["kind"] == "deploy")
        agent = verified["agent"]
        results.append(
            (
                report.LABELS[platform],
                max(first["ready"], first["terminal"]),
                verified["git"]["total_s"][0],
                verified["restore_s"],
                agent["promoted"][0],
                agent["restored"][0],
            )
        )
    return results


if __name__ == "__main__":
    rows = baseline(Path(sys.argv[1]))
    print("# Scripted baseline from NMA-3062 on dedicated OVH hardware")
    print("""
All times in seconds. First measures the later of platform completion
and five correct replies on an already configured server. Restore times
one reversal after the observer identifies an undesired revision. Git
and the two API + worker columns are medians over ten trials each.

| Platform | First | Local Git build + deploy | Restore | Promote + verify | Undo + verify |
|---|---:|---:|---:|---:|---:|""")
    for name, *values in rows:
        print("| " + name + " | " + " | ".join(f"{v:.3f}" for v in values) + " |")
    print("""
The common external script also blocked a broken worker on all four.
No fresh-server timing, push automation, PostgreSQL binding, diagnosis,
agent decision-making, human intervention or setup effort was measured.
This older Kaien candidate predates the inline controller.""")
