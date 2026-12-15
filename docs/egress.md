# Egress observation

Off by default. Enable it in `kaien.toml`:

```toml
egress_observation = true
# egress_proxy_url = "http://kaien-egress:3128"   # default
```

Managed containers are then given `HTTP_PROXY` / `HTTPS_PROXY` pointing at a
logging forward proxy, so what a workload reached can be recorded alongside what
was deployed.

## Why this pairs with receipts

A [receipt](receipts.md) answers *what was deployed*. For a hosted agent, the
more interesting question is usually *what it then talked to* — which
third-party APIs it reached, and when.

kaien owns the Docker network the workloads sit on, which makes it the component
positioned to answer that. Neither the agent framework nor a generic PaaS is.

## What this is not

**This is observation, not enforcement.**

`HTTP_PROXY` is a convention that a cooperating client honours. A workload that
ignores those variables, or that speaks a protocol other than HTTP, reaches the
network directly and does not appear in the log.

So the record is evidence of what a well-behaved workload did. It is **not** a
control that resists a workload trying to evade it, and it should not be
described as one.

Making it a control means blocking direct egress at the firewall so the proxy
cannot be bypassed. That is deliberately not implemented: a wrong rule takes
every hosted application offline simultaneously, and it deserves to be a
decision taken deliberately rather than a default that arrives with an upgrade.

## Behaviour

**An application's own proxy setting wins.** If an app already sets
`HTTP_PROXY`, kaien leaves it alone. Someone who set it had a reason, and
silently overriding it breaks them in a way that is tedious to diagnose — a gap
in the log is the cheaper failure.

**Internal traffic bypasses the proxy.** `NO_PROXY` covers loopback and the
`.kaien` network suffix, so an app calling its own database is neither logged as
egress nor routed through a single point of failure.

**Both capitalisations are set.** Runtimes disagree about whether the variable
is `HTTP_PROXY` or `http_proxy`; setting only one silently misses whichever a
given workload reads.

## Turning it on

It changes the runtime environment of every managed container, so:

1. Enable it on one app first, and confirm that app still reaches what it needs.
2. Watch for workloads that use a non-HTTP protocol — they will keep working,
   and will simply be absent from the log rather than failing loudly.
3. Only then enable it broadly.

Containers pick up the change at their next deployment, not immediately.
