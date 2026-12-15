"""Cluster the code touched by the disjoint PGO workload at link time."""
import re
import sys


def touched(lines):
    # llvm-profdata show --all-functions --counts (IR instrumentation).
    # Skip functions removed by ThinLTO when matching the linked image.
    active = set()
    symbol = None
    for line in lines:
        if line.startswith("  ") and not line.startswith("   ") and line.rstrip().endswith(":"):
            symbol = line.strip()[:-1].split(";")[-1]
        elif line.startswith("    Block counts: [") and symbol:
            if re.search("[1-9]", line):
                active.add(symbol)
            symbol = None
    return active


def order(symbols, active):
    # Preserve the PGO linker's relative ordering inside the used set.
    # LLVM adds a module suffix to internal symbols during promotion.
    seen = set()
    for line in symbols:
        fields = line.split()
        if len(fields) != 3 or fields[1] not in ("T", "t"):
            continue
        name = fields[2]
        if name.split(".llvm.")[0] in active and name not in seen:
            seen.add(name)
            yield name


if __name__ == "__main__":
    with open(sys.argv[1]) as source:
        names = list(order(source, touched(sys.stdin)))
    if not names:
        raise SystemExit("no profile symbols matched")
    print(*names, sep="\n")
