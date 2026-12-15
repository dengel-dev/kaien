"""Run one Linux command with transparent huge pages disabled across exec."""
import ctypes
import os
import sys


def main(args):
    if sys.platform != "linux" or not args:
        raise SystemExit("usage on Linux: python3 -IS base_pages.py COMMAND [ARG ...]")
    # linux/prctl.h. The calling process and its descendants inherit this
    # setting. No change to other services or /sys/kernel/mm.
    set_thp_disable, get_thp_disable = 41, 42
    ctl = ctypes.CDLL(None, use_errno=True).prctl
    if ctl(set_thp_disable, 1, 0, 0, 0) or ctl(get_thp_disable, 0, 0, 0, 0) != 1:
        raise SystemExit("cannot disable transparent huge pages for this process")
    os.execvp(args[0], args)


if __name__ == "__main__":
    main(sys.argv[1:])
