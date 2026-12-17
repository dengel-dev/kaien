# Security Policy

kaien terminates TLS, holds application secrets, and controls a Docker daemon.
A bug in it is a bug in the security of everything it hosts, so please report
problems privately rather than opening a public issue.

Report suspected installer tampering, signature failures and MCP credential
exposure privately too. Include the artifact filename and observed digest.
Never send a password, token, private key or unredacted configuration.

## Reporting a vulnerability

Email **security@nma.vc** with:

- what the issue is, and which component it affects
- how to reproduce it, ideally with a minimal case
- what an attacker can do with it

You should get an acknowledgement within **3 working days**, and an assessment
with a fix timeline within **10 working days**. If you do not hear back, assume
the mail went astray and follow up.

Please give us a reasonable window to ship a fix before disclosing publicly. We
will credit you in the release notes unless you would rather we did not.

## Scope

In scope: authentication and session handling, the proxy's routing and TLS,
webhook verification, the remote agent protocol, secret storage and file
permissions, container isolation, and the build pipeline.

Out of scope: findings that require an attacker to already have root on the
host, denial of service through sheer volume against a single instance, and
issues in dependencies that have no exploitable path through kaien — though we
would still like to know about those.

## Supported versions

kaien is pre-1.0. Only the latest release on `main` gets security fixes.
