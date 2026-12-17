# Record the first deployment

The [25-second GIF](https://kaien.dev/quickstart.gif) comes from an [asciicast v2
recording](media/quickstart.cast) of an Ubuntu 24.04 x86_64 VPS. Real time to
an independent HTTPS response was 83.21 seconds. The renderer shortens idle
gaps to four seconds. The recorder keeps command lines and selected terminal
output only. It omits package logs, credentials and setup answers.

Use an empty, disposable VPS with passwordless sudo and no existing apps.
Point two new DNS names directly to it, enable TCP 80/443 and verify SSH
access first. The script uses production ACME, generates a throwaway password
and confirms only the reviewed sample revision. It leaves the host running.
Retire the host and DNS records after verification.

Run from the root with Python 3.11+, pexpect 4.9 and asciinema's
[agg 1.9.0](https://github.com/asciinema/agg/releases/tag/v1.9.0).

```sh
python3 scripts/record-quickstart.py vps panel.example.org hello.example.org ops@example.org --out docs/media/quickstart.cast
agg --idle-time-limit 4 --font-size 18 --last-frame-duration 5 docs/media/quickstart.cast docs/media/quickstart.gif
```

To rerender without a server, run only the second command. Inspect the
cast before publication. A failed external check leaves the prior recording
unchanged. A new sample commit requires a new review before updating the
SHA in the recorder.
