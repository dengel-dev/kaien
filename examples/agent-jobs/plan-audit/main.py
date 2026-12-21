import json
import re
import sys


def action_list(value):
    if not isinstance(value, list) or len(value) > 128:
        raise ValueError
    if any(not isinstance(item, str) or not re.fullmatch(r"[a-z][a-z0-9_.-]{0,63}", item)
           for item in value):
        raise ValueError
    return value


def run(value):
    if not isinstance(value, dict) or set(value) != {"allowed_actions", "proposed_actions"}:
        raise ValueError
    allowed = set(action_list(value["allowed_actions"]))
    proposed = action_list(value["proposed_actions"])
    denied = sorted(set(proposed) - allowed)
    return {"allowed": not denied, "denied_actions": denied}


if __name__ == "__main__":
    try:
        if len(sys.argv) != 2 or len(sys.argv[1].encode("utf-8")) > 65536:
            raise ValueError
        print(json.dumps(run(json.loads(sys.argv[1])), sort_keys=True))
    except (ValueError, TypeError, UnicodeError):
        print("Invalid bounded JSON input", file=sys.stderr)
        sys.exit(2)
