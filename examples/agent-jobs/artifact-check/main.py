import hashlib
import json
import re
import sys


def run(value):
    if not isinstance(value, dict) or set(value) != {"text", "expected_sha256"}:
        raise ValueError
    text, expected = value["text"], value["expected_sha256"]
    if not isinstance(text, str) or not isinstance(expected, str):
        raise ValueError
    if len(text.encode("utf-8")) > 32768 or not re.fullmatch(r"[a-f0-9]{64}", expected):
        raise ValueError
    observed = hashlib.sha256(text.encode("utf-8")).hexdigest()
    return {"matches": observed == expected, "observed_sha256": observed}


if __name__ == "__main__":
    try:
        if len(sys.argv) != 2 or len(sys.argv[1].encode("utf-8")) > 65536:
            raise ValueError
        print(json.dumps(run(json.loads(sys.argv[1])), sort_keys=True))
    except (ValueError, TypeError, UnicodeError):
        print("Invalid bounded JSON input", file=sys.stderr)
        sys.exit(2)
