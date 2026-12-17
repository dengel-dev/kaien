# Replay the first deployment

The [README recording](https://kaien.dev/quickstart-debian-12-arm64.gif) shows the
[direct Debian 12 arm64 run](cold-start.md#direct-arm64-vps) at real speed.
Both DNS names already pointed at the fresh VPS. The clock starts at the SSH
preflight. The installer takes about 26 seconds to print its first recorded
line. All waits are preserved.

The [terminal capture](media/arm64-vps/debian-12/direct.cast) shows curl
returning the expected page title at 58.610 seconds. The
[verification log](media/arm64-vps/debian-12/checks.json) records the
independent HTTPS check at 58.83 seconds. The GIF keeps the final screen
visible for that last 0.22 seconds before looping. The timer, progress bar
and step labels are added during rendering. GIF timing has 10 ms precision,
so nearly simultaneous lines can appear in the same frame.

## Regenerate both recordings offline

Use Python 3.11+, Pillow (tested with 12.1.1) and DejaVu Sans Mono. On
Debian, install `python3-pil` and `fonts-dejavu-core`. From the repository root,
run the following command. If the font is outside the system font directories,
pass `--font /path/to/DejaVuSansMono.ttf`.

```sh
python3 scripts/render-quickstart.py
python3 scripts/render-replay.py
```

The renderer verifies the cast against the logged SHA-256 digest and checks
the frame delays in `docs/media/quickstart.gif`. The site serves the full-size
GIF. Both repository READMEs embed the [animated SVG](media/quickstart.svg).
It uses the same cast, frame times and waits. The SVG contains text and
timed visibility changes, so no script or external requests are needed.

## Record another run

Use an empty, disposable VPS with passwordless sudo and no existing apps.
Point two new DNS names directly to it, enable TCP 80/443 and verify SSH
access first. Install pexpect 4.9 on the client and run from the repository root.

```sh
python3 scripts/record-quickstart.py vps panel.example.org hello.example.org ops@example.org --out fresh.cast
```

The recorder uses production ACME, generates a throwaway password and answers
the prompts for the reviewed sample revision. It records selected terminal
lines and omits package logs, credentials and setup answers. Inspect the
cast before publication. A failed external check leaves the prior recording
unchanged. A new sample commit requires a new review before updating the
SHA in the recorder. Retire the host and DNS records after verification.
