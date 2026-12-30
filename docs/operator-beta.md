# Can you deploy again on your own?

If you already operate two or more VMs, try one small stateless app you
can safely change. Kaien runs on your own servers. Local comparisons,
deployments, receipts and multiple custom domains are free. Use your own
provider account and check its charges. No Kaien signup, card or automatic
reporting. You can do the exercise without sharing anything.

## First session

1. On a fresh controller follow [installation](installation.md). For an
   existing app, [back up first](compatibility.md), check its current
   revision and use a separate test name. Record controller version, prior
   experience and Guided or Developer view. Start a timer at New app.
2. Follow [Compare servers](placement-beta.md#compare-the-servers-you-already-pay-for).
   Include both names on the same app. Explain which workload fits and how
   much more it would cost per month. Leave an unknown charge blank. Check
   what would change your choice. Stop if the recommendation looks wrong.
3. Approve once. Match the deployment ID in history, verify its signed receipt
   and fetch the expected revision over HTTPS on **both** names from a
   separate client. Stop the timer here. A queued job alone is insufficient.
   Record any help needed. If stuck, record where and check Apps before retrying.
4. Save the incremental monthly estimate privately. Compare with the
   attributable bill change over the same period in the same currency when
   available. Leave missing evidence blank. A whole VM bill has other costs.

## Return within seven days

Start a separate session without a coach. Open the same app, review a
different known-good revision, deploy it and repeat the receipt and HTTPS
checks. Confirm that the new revision serves on both names. Record elapsed
hours since the first healthy result, rounding up. A retry of the original
deployment does not count. Record failures and help honestly. If needed,
follow the [rollback steps](placement-beta.md#deploy-and-recover-manually).
Keep recovery testing on disposable copies.

## Would ongoing checks help?

Read this **fictional sample** before answering. Watch is a proposed hosted
service. The free local panel keeps working independently.

> **Subject: Your weekly server check, 8 March**
>
> Your controller last checked in 12 minutes ago. Server B exceeded your
> memory threshold for 35 minutes on Tuesday. Review its headroom before
> the next rollout. Server A had room at the last observation. Your
> estimates put the same workload EUR 2/month lower there. Check traffic
> and current capacity before moving anything.
>
> Your optional 30-day trial ends 31 March. No card or automatic charge.
> Continuing would cost EUR 9 per workspace per month for one controller
> and its enrolled servers, billed separately from infrastructure.
> You decide whether to subscribe. You can stop the emails at any time.

Which action would this email change? Would you specifically like to try
ongoing checks for lost contact and sustained pressure under these terms?
Only an explicit request counts. A request records interest and authorizes
neither pairing nor billing. Would you independently try a restore on an
isolated machine? Record that answer separately.

## Private worksheet for the facilitator

Ask for permission before recording anything. Keep one slot per independent
multi-VM operator, up to ten. Update the same row on return. Use a private
directory outside the checkout. Keep names and contact arrangements separate.
Never attach rows, logs, prices, tokens or controller details to an issue.
Delete a row on withdrawal and recompute. Delete the worksheet after review.
Report only cohort totals and suppress details that identify an operator.

```sh
(
umask 077
: "${PRIVATE_DIR:?Set PRIVATE_DIR to an existing private directory outside the checkout}"
set -C
python3 scripts/placement-beta.py --template > "$PRIVATE_DIR/cohort.csv"
)
# Fill the private file locally, then read the aggregate.
python3 scripts/placement-beta.py --summary < "$PRIVATE_DIR/cohort.csv"
```

| Column | Allowed values |
| --- | --- |
| slot, consent | 1 through 10, yes. Exclude anyone who declines. |
| version, experience, view | 0.20.0 or 0.21.0, new or experienced, guided or developer |
| first, repeat | unaided, assisted, failed or pending. Use none for no return after seven days. Leave repeat pending until a first success. |
| minutes, hours | Whole minutes to first health and hours to a healthy repeat. Round repeat hours up to at least one. Leave unknown times blank. |
| currency, estimate, actual | EUR, USD or GBP and extra monthly amounts in minor units. Zero means known zero. |
| blocker | none, install, capacity, price, review, dns, tls, deploy or other |
| watch, recovery | requested, declined or unasked for Watch. volunteer, no or unasked for recovery. |

Review Watch only after five operators reach first health, three return
unaided within 168 hours and two request ongoing checks. Missing times do
not establish a timely return. The worksheet counts distinct slots. The
facilitator verifies unique people and receipts. Volunteers still need to
complete the [independent drill](compatibility.md#independent-recovery).
The script prints a decision for review and has no access to the controller.
