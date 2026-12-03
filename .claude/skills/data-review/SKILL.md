---
name: data-review
description: Deep review of everything Augur has recorded - calls and calibration, the slices that have misbehaved before, auto bet's real money and payouts, skipped and failed bets, stream reads, the learner, the live loop and the site's own betting terms - and what (if anything) to change. Use when the developer asks for a deep analysis, a health check, "how are we doing" over several streams, or a review of the betting strategy.
---

# Review all of Augur's data

A stream recap (`stream-recap`) covers one day. This covers everything since the start, finds what has drifted, and says what to do about it. It changes nothing on its own: model changes go through `tune-model`, code changes through `start-change`.

## 1. Get the right data

- **Use the betting computer's copy.** Each computer syncs a snapshot of its database to the sync folder (`sync.json` in the local data folder names it): `snapshots/<device>.db`. `devices/<device>.json` says which one has `auto_bet: true`; that copy has auto bet's bets and replies. Calls sync between computers, auto bets don't.
- **Work on a copy** in the scratchpad: `cp "<sync folder>/snapshots/<device>.db" <scratch>/data/augur.db`. Never open the live database while the app runs.
- Point the command line at it with `AUGUR_DATA_DIR=<scratch>/data`. A copy has no `settings.json`, so reports that quote auto bet's settings (`changes`) use the defaults: read the real ones from `<sync folder>/devices/<device>.json` or the record in `sync.json`.
- Also read `<sync folder>/logs/*.log` (the live loop's watchdog restarts) and the previous analyses in memory: each one ends with what to re-check.

## 2. Run the reports

```sh
cargo build -q --release -p augur
B=target/release/augur; export AUGUR_DATA_DIR=<scratch>/data
$B analyse; $B changes; $B learn --dry-run; $B bets
python3 -I .claude/skills/data-review/review.py <scratch>/data/augur.db --split <first day since the last review>
```

`review.py` (read-only) prints the data inventory, the tally by day, calibration and the standing slices before and after the split, money by day, payouts per credit, expected profit by chance band, auto bet's skips and failures, stream reads, the learner's log and the `!time` line. Add one-off queries in the scratchpad for anything it raises; don't grow the script for a question asked once.

## 3. What to check

| Area | Look at | A problem looks like |
|---|---|---|
| **Data** | Calls settled, damaged, still open; duels without a K.O. time; app version of the latest calls | Calls left open, a gap in the duels, the betting computer behind on versions |
| **Accuracy** | Right against promised by day and band; log loss; `z` | A band or a run of days at \|z\| > 2. A single day at -1.5 is normal (±7 points on 35 calls) |
| **Standing slices** | Pick boosted / other side boosted / neither; hidden stats; home and away picks at 65%+; stats and records disagreeing | A slice whose `z` stays past -2 on calls made live, and on both halves |
| **Money** | Net, staked and return by day and slice; what a win pays a credit at each stake; fixed rates quoted in the replies | Payouts moving (the site changes its rates), a slice losing money, max bets paying much less than small ones |
| **Staking** | Expected profit a credit by band at today's payout, against `skip_below` and `max_from` | A band below the bet line now clearing break-even, or one above it falling under |
| **Auto bet** | Statuses, skip reasons, missed bets that had a stake, failures, the busiest day against `max_credits_per_day` | New skip reasons, bets that should have gone out, a day within 20% of the cap |
| **Call changes** | `augur changes`: flips while picks were open, after a bet, at the bell; the hold replay | Calls moving after auto bet bets; a longer hold that would have been right more often (30+ live calls before suggesting it) |
| **Stream reads** | Outcomes; misreads and whether the call used them | A misread on a call whose stats came "from the stream", "panel wasn't on the stream" piling up |
| **Learner** | `learn --dry-run`, the change log | A setting flipping back and forth, a drift with nothing in the held-back calls behind it |
| **Live loop** | The sync folder's logs | Watchdog restarts on the current version |
| **Time calls** | What they added by side and outcome; payouts that didn't match the rule; K.O.s on the line; skips (`TIME CALLS SENT`), and Augur's log for the notes | A side losing money, a payout off the rule, a skip reason that keeps coming up. Then compare "Augur decides" with a fight-length model on the real lines |
| **Site terms** | The bet replies (fixed rate, pool share, side bets such as `!time over/under`) | A new rate or option Augur doesn't use yet |

## 4. Judge it fairly

- **Calls made live are out of sample;** a re-score or `tune` is not. Say which one a number is.
- **Split in time** (before and after the last review, or halves). A finding that shows in only one half is a watch item, not a change.
- **Money beats calibration for staking.** A slice can be overconfident and still profitable; check the return before suggesting a cap.
- **Payouts change.** Redo any profit argument at the payout of the last few days, and say when an earlier decision rested on old payouts.
- **Own duels pay less.** When the developer's own pal is fighting, the site pays a lower fixed rate (the reply says "own-pal rate 1.13x not 1.25x"), about half the fixed profit. Keep those bets apart in payout and staking sums; they need a higher chance to break even.
- **Small samples:** give the count and the ± (a 50-call win rate is about ±6 points). Under 30, say "too few".

## 5. Report

Reply with:

1. **Headline:** calls right against promised, the money (net, staked, return) overall and since the last review.
2. **What's healthy** in a few bullets.
3. **Findings**, most important first: the number, the sample, in or out of sample, and what it means.
4. **Recommendations:** each as change / try / watch, with what would confirm it. Nothing goes into the code without the developer's OK.
5. **Re-check next time:** the open items.

Then save a project memory (`analysis-<day>`) with the headline, the findings and the re-check list, and link the earlier ones.

## Privacy

The repo is public. Real numbers (calls, money, balance, players, the channel) stay in the reply and in memory, never in the repo, a PR or a fixture.
