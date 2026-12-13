---
name: tune-model
description: Re-test Augur's model settings against the real calls and the backfilled history, and change them only when the evidence holds. Use after a miss with a pattern, when the per-hit fit drifts from the model's settings, or when the developer asks to adapt or improve the logic.
---

# Tune the model

The app tunes itself (`engine/src/learn.rs`): after each result it re-fits every setting afresh from `Settings::default()` (not from the last run's values) and keeps a move only when the held-back newest quarter of the duels (or calls) agrees. `Settings::default()` in `engine/src/model.rs` is only where it starts, so change a default only to give new installs a better start; to change how the learning works, edit `learn.rs` (each setting's evidence and grid, the margins, the minimum calls). `cargo run -q --release -p augur -- learn --dry-run` runs it now and prints what it would change.

## Re-test

```sh
cargo run -q --release -p augur -- tune                                   # the default grid
cargo run -q --release -p augur -- tune TYPE_BONUS=1.25,1.5,2 STATS_STEEPNESS=3,4
cargo run -q --release -p augur -- analyse
```

- **tune** scores each combination on every real call with fighter data: **log loss** (lower is better; it punishes confident misses) and calls right. It changes nothing.
- **analyse** prints the tally and calibration, the **per-hit fit** (how much move power and a type edge really add, from the fight tapes; noisy, so trust results over it), the **history test** (every past duel with fighters rebuilt from species base stats at an average roll, records as they stood before each duel: good for type and record settings, not `stats_steepness`, which it always wants flatter) and the species leaning on unlisted moves.

Refresh the history first if it's stale: `cargo run -q --release -p augur -- backfill` (new duels only; the app does this in the background anyway).

## Change a setting only when

- the gain shows across several fights, not one (a single miss is not a pattern);
- it doesn't swap one right call for another wrong one with no net gain (say so when it does);
- you pick a value in the middle of the good range, not the single best grid point.

Then edit `engine/src/model.rs` (value and comment: why, on how many fights), re-run `cargo test --workspace` and update the fixture's expected numbers (the parity test says how), and tell the developer the before and after. Always say the settings were scored on the same calls they were fitted to.

## Adding a factor

Something the model can't see (a passive, an unlisted move, an owner's rating) goes in `model::score()` or a helper next to it, with its raw value saved on the call (`fighters` or `predictions` in `engine/src/db.rs`) so later re-scores are fair. New effects start damped (for example `.powf(0.5)`) until tapes or results confirm them.

## Known open questions

- **Unlisted moves make calls less sure** (`model::HIDDEN_DOUBT`, 3): over the first 200 real calls (16 Nov), calls whose pick had the hidden-moves boost promised 80% and won 64% (28), where only the other side had it 67% and 53% (19), and the rest 70% and 69% (153). Dividing the log-odds by 1 + k × the two sides' extra boost improved log loss on both halves, 0.651 → 0.636 at 3, 0.634 at 4, 0.632 at 6, with no pick changing; removing the boost instead cost 3 right calls. Scored on the calls it was chosen on, so it starts damped at 3: re-check after more streams and consider 4-6, or making it learn like `SPECIES_LIVE`.

- **Re-checked 13 Dec on 999 calls:** boosted picks still promise far more than they win (rescored, pick boosted at 70%+: about 65% right against 80%), but neither fix holds up called call by call. Learned `HIDDEN_DOUBT` (it wanders 2-10) took the replayed log loss 0.6014 → 0.6002 and the replayed bets lost 14k; staking boosted picks at 500 instead of the max helped the second half of the calls and hurt the first. Left at 3: a watch item. The replay harness (each 50 calls scored with settings learned on the calls before them, bets at 500 from 65% and 5,000 from 70%, wins paying 0.69 and 0.48 a credit) is the way to judge the next idea.

- **Home edge** (`HOME_EDGE`, starts at 0, learns on real calls like `SPECIES_LIVE` but over -0.5 to 0.5; past duels and rerolls are scored without it): over 1,017 real calls (13 Dec) home won 54.2% where the calls said 50.4%, the best shift +0.18 on the first half and +0.20 on the second. Replayed call by call over 799 calls it settled at 0.14-0.21: log loss 0.6014 → 0.5988, 5 fewer right (coin flips near 50%), the replayed bets level (+0.5k). On all 999 the learner puts it at 0.15 (held-back calls 0.6454 → 0.6411). Past duels lean neither way (home 51%), so if it ever drifts toward 0 the site may have changed something.

- **Testing the learner itself:** a one-off `tune` or `learn --dry-run` scores settings on calls they were fitted to. To judge a change to `learn.rs`, replay it call by call instead: before each call, learn only from the calls and past duels before it, then score that call. On 16 Nov that replay over the 108 calls of 13-15 Nov gave: the learner building on its last run, log loss 0.615 (73 right); never learning, 0.579 (73); starting afresh each run, 0.581 (75); stricter margins (40 held-back calls, 0.01 on calls, 0.005 on duels), 0.583 (74). Most of the difference came from Saturday's misses at 89-95%. The drift was `STATS_STEEPNESS` 3 → 5 on 15 held-back calls, `TYPE_BONUS` 1.25 and a 0.1 pal-rank weight.

- **Type edge:** 1.5x. The 4,702-duel history test prefers 1.25-1.5x; per-hit tapes show about 1.1x; when only one side's *species* types beat the other's, that side won 48% of 1,292 duels. The first 19 live calls prefer 2x by a hair.
- **Resisted moves** don't hit softer per hit, yet `type_resist` 1.5 still scores best in both tests.
- **Cooldown passives** start at half strength (`COOLDOWN_EXP` 0.5) and learn once 60 calls are in, 15 of them with a cooldown passive.
- **Real hit size** (`HIT_WEIGHT`, starts at 0): each move's mean hit in the tapes against the average move. On 12 Nov a weight of 0.25 improved the held-back loss on past duels 0.6582 → 0.6555 in a one-off test, but the learner, fitting on past duels, kept 0. On 14 Nov the two sources disagreed: over all 4,770 past duels 0.5 took the log loss 0.661 → 0.675, while the 87 real calls went 0.548 → 0.536 (the same number right; scored on the calls it was fitted to), and both halves of them agreed (the 54 calls of 11-12 Nov 0.553 → 0.547 at 0.25, the 33 of 13 Nov 0.541 → 0.515 at 0.5). Fitted on calls outright it jumped to 0.5 and pulled the stats steepness along, so it learns like `SPECIES_LIVE`: from 0 toward what every call fits best, calls / (calls + 60) of the way. On those 87 calls that's 0.3; with it on, the past duels' own settings re-fit to `TYPE_BONUS` 1.4, `POWER_EXP` 0.35 and `PAL_H2H_WEIGHT` 0.25 (held-back duels 0.6754 → 0.6708), settling at 0.35. Re-scored, the 87 calls went 0.548 → 0.527 but 67 → 65 right. Rockburst hits 1.76× the average move.
- **Move power** on real calls: both halves of those 87 calls also preferred `POWER_EXP` 0.2-0.3 to 0.4, and the tapes say damage grows only with about power^0.1. With hit size on, the past duels moved it to 0.35 themselves; if real calls keep pulling it lower, it may belong with the gradual ones too.
- **Records on real calls** (`SPECIES_LIVE`, follows `SPECIES_WEIGHT` until learned): the species weight is fitted on past duels, which have base stats only. On the first 50 real calls (13 Nov), stats alone got 37/49 right and the records alone 24/42; where the two disagreed, stats were right 13 of 17. Re-scored, 0.3 got 40/50 (log loss 0.591) against 36/50 (0.610) at 1.2, but the two halves disagreed and a leave-one-out fit wasn't better (0.611), so it learns on real calls rather than being set by hand: after every result it moves calls / (calls + 60) of the way from `SPECIES_WEIGHT` to the weight that fits every call best, in steps of 0.05. On the 54 calls of 13 Nov that's 0.9.
- **Move power** matters a little and unevenly (best hits by power band: 40-80: 9%, 81-250: 13%, 251-450: 19%, 451+: 13%).
- **Pal rank** (`PAL_RANK_WEIGHT`, starts at 0, per 10 points of the site's power score; learns on real calls that read the rank, once there are 60): the site's "Tier C - ranked 154 of 357 species, power 55/100", which moves as a species wins or loses against its rank. On 13 Nov, over 1,346 recent past duels (from the 357 pal pages; fit on the oldest 1,009, checked on the newest 337), power alone got 57.6% right against Augur's 65.9%, and added to Augur its best weight was slightly negative (held-back loss 0.6651 → 0.6660), the same for species with under 20 past duels. On the 36 real calls in that set it hinted at about 0.4 per 10 points (69% → 75% right, scored on the calls it was fitted to; 9 held back, no change), too few to tell.
- **Owners** were tested and left out: over 4,702 duels (fit on the oldest 3,500, checked on the rest) an owner's record alone got 50.4% right, and added to the species records it changed nothing (58.4% against 58.7%).
