import json
import re
import sys


def run(value):
    if not isinstance(value, dict) or set(value) != {"runs"}:
        raise ValueError
    runs = value["runs"]
    if not isinstance(runs, list) or len(runs) > 500:
        raise ValueError
    result = {"failed": 0, "pending": 0, "succeeded": 0, "total": len(runs)}
    ids = set()
    for item in runs:
        if not isinstance(item, dict) or set(item) != {"id", "status"}:
            raise ValueError
        ident, status = item["id"], item["status"]
        if not isinstance(ident, str) or not re.fullmatch(r"[A-Za-z0-9_-]{1,64}", ident):
            raise ValueError
        if ident in ids or status not in ("failed", "pending", "succeeded"):
            raise ValueError
        ids.add(ident)
        result[status] += 1
    return result


if __name__ == "__main__":
    try:
        if len(sys.argv) != 2 or len(sys.argv[1].encode("utf-8")) > 65536:
            raise ValueError
        print(json.dumps(run(json.loads(sys.argv[1])), sort_keys=True))
    except (ValueError, TypeError, UnicodeError):
        print("Invalid bounded JSON input", file=sys.stderr)
        sys.exit(2)
