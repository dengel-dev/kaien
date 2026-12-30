# Can you deploy again on your own?

If you already operate two or more VMs, try one small stateless app you
can safely change. Kaien runs on your own servers. Local comparisons,
deployments, receipts and multiple custom domains are free. Use your own
provider account and check its charges. No Kaien signup, card or automatic
reporting. You can do the exercise without sharing anything.

## Choose whether to take part

You can run both sessions privately without joining a study. If a facilitator
is collecting results, agree a private contact route before starting. Say
explicitly whether you want to try the first session and whether they may
record the coded worksheet fields below. Either answer can be no.
Participation does not authorize contact about Watch, enrollment or payment.
You can stop, decline a return session or withdraw your row at any time.

For a private invitation, [ask the team about the free exercise](mailto:info@nma.vc?subject=Kaien%20free%20operator%20exercise).
Include only a request to join. Your email client shows the recipient
and your return address before you send. Keep deployment details out of
the invitation. Agree what to share before sending any observations.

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
   Record whole minutes, rounding up to at least one, and any help needed.
   If stuck, record where and check Apps before retrying. Do not turn a failed
   or pending deployment into a first success.
4. Save the incremental monthly estimate privately. Compare with the
   attributable bill change over the same period in the same currency when
   available. Leave missing evidence blank. A whole VM bill has other costs.

## Return within seven days

Choose whether to return; a facilitator should only arrange a reminder if
you explicitly ask for one. Start a separate session without a coach. Open
the same app, review a different known-good revision, deploy it and repeat
the receipt and HTTPS
checks. Confirm that the new revision serves on both names. Record elapsed
hours since the first healthy result, rounding up. A retry of the original
deployment does not count. Set `repeat_revision=different` only after
checking that a different revision actually serves. Use `same` for a retry
and `unknown` when the revision evidence is missing. Record failures and
help honestly; help received makes this an assisted return. If needed,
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
Record `watch=requested` only if the operator explicitly asks to try
those ongoing checks under the stated trial and price terms. General
interest, liking the email, a request for help or silence does not count.
Use `declined` for an explicit no and `unasked` when there is no answer.
Only an explicit request counts. A request records interest and authorizes
neither pairing nor billing. Would you independently try a restore on an
isolated machine? Record that answer separately. A recovery volunteer is
not a completed independent recovery test and is not Watch consent. Neither
a request nor volunteering starts a hosted trial; pairing, trial activation
and any later paid subscription require their own explicit choices.

## Share feedback privately, if you choose

1. Use the private route agreed with the facilitator. If none exists, keep
   your notes locally until one is agreed; do not put them in a public issue.
2. Share only the release, whether each session succeeded, whole minutes to
   first health, rounded return hours, whether help was needed and one broad
   biggest blocker from the worksheet. Say if no blocker occurred. Leave
   unknown times or costs blank.
3. Keep domains, server names, receipt contents, logs, contact details,
   credentials and provider bills out of the response. You can describe a
   confusing step without copying its private contents. Watch and recovery
   answers are optional, separate questions.
4. Ask the facilitator to delete your row if you withdraw. They recompute the
   aggregate without it. Nothing is sent automatically by the worksheet.

## Private worksheet for the facilitator

Ask for explicit permission to record these fields before recording anything.
Do not infer consent from attendance, installation, feedback or Watch interest.
Keep one slot per independent multi-VM operator, up to ten. Update the same row on return. Use a private
directory outside the checkout. Keep names and contact arrangements separate.
Never attach rows, logs, prices, tokens or controller details to an issue.
Delete a row on withdrawal and recompute. Delete the worksheet after review.
The generated JSON is private review material too. Share only reviewed
cohort totals; suppress rare combinations and details that identify an operator.
Do not publish the worksheet or raw aggregate, even when it contains no names.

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
| version, experience, view | 0.20.0, 0.21.0 or 0.22.0, new or experienced, guided or developer |
| first, repeat | unaided, assisted, failed or pending. Use none for no return after seven days. Leave repeat pending until a first success. |
| minutes, hours | Whole minutes to first health and hours to a healthy repeat. Round both up to at least one. Leave unknown times blank; no time for failed or pending outcomes. |
| repeat_revision | different, same or unknown. Attest different only after checking the served revision against the first healthy result. Use unknown for pending or no return. |
| currency, estimate, actual | EUR, USD or GBP and extra monthly amounts in minor units. Zero means known zero. |
| blocker | none, install, capacity, price, review, dns, tls, deploy or other |
| watch, recovery | requested, declined or unasked for Watch. volunteer, no or unasked for recovery. |

Review Watch only after five independent operators reach first health, three
return unaided with a different verified revision within 168 hours and two
explicitly request ongoing checks under the stated terms. Missing times do
not establish a timely return. The worksheet counts distinct slots. After
seven days, use `repeat=none` for no return, with blank hours and unknown
revision. A failed return remains
failed. Do not replace missing evidence with zero. The facilitator verifies
unique people and receipts. Volunteers still need to
complete the [independent drill](compatibility.md#independent-recovery).
The script prints a threshold result for human review and has no access to
the controller. It does not enroll anyone, invite them, start a trial or bill.
First-health totals include assisted results; the return threshold includes
only unaided, different-revision results with a known time of 1-168 hours.

The private summary separates first-health time medians by assistance, counts
missing evidence and lists the biggest observed blocker with a next check.
Blocker categories with fewer than three observations are withheld, including
when the biggest category is too small. An empty blocker list does not mean
there were no blockers; check `blocker_details_withheld`. All tied biggest
categories are shown when each reaches three. These observations prioritize
follow-up; they do not prove a cause or represent operators outside this cohort.

Existing 0.20.0 and 0.21.0 CSVs with the original header are still readable.
Their healthy returns have unknown revision evidence and cannot satisfy the
return threshold. To add evidence, create a fresh template, copy the existing
fields locally and attest `repeat_revision` from the saved evidence. Do not
infer a different revision from a successful return alone. Never append a
new row for the same operator or a different release; update their slot.
