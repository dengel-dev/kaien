import secrets

import pexpect

pw = secrets.token_urlsafe(34)
with open("pw", "x") as handle:
    handle.write(pw)
s = pexpect.spawn(
    "./guest",
    ["-tt", "sudo sh -c 'cd /etc/kaien && kaien init'"],
    encoding="utf-8",
    timeout=12,
)
for label, val in [
    ("Admin domain", "panel.test"),
    ("ACME email", "ops@example.org"),
    ("staging?", "y"),
    ("Admin password:", pw),
    ("Confirm password:", pw),
]:
    if s.expect_exact([label, pexpect.EOF, pexpect.TIMEOUT]) != 0:
        raise SystemExit("failed at " + label)
    s.sendline(val)
s.expect(pexpect.EOF)
s.close()
assert s.exitstatus == 0
print("Initialized isolated controller")
