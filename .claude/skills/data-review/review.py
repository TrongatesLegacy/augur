"""Prints every check the data-review skill covers, from one Augur database.

Usage: python3 -I review.py <augur.db> [--since YYYY-MM-DD] [--split YYYY-MM-DD]
  --since  leaves out calls before that day (default: all)
  --split  the day a "before / after" comparison turns on (default: the last 3 days with calls)

Read-only: it opens the database with mode=ro and changes nothing. Pass a copy, not the live file, while the app runs.
"""

import json
import math
import re
import sqlite3
import sys
from collections import Counter, defaultdict
from datetime import UTC, datetime

BOOSTED = 1.02  # a hidden-moves boost above this counts as boosted (as in the 16 Nov study)


def main():
    args = sys.argv[1:]
    if not args:
        sys.exit(__doc__)
    db = args[0]
    since = opt(args, "--since", "0000")
    con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    con.row_factory = sqlite3.Row
    rows = [r for r in calls(con) if r["day"] >= since]
    days = sorted({r["day"] for r in rows})
    split = opt(args, "--split", days[-3] if len(days) >= 3 else days[0])

    inventory(con)
    by_day(rows)
    section(f"CALIBRATION AND SLICES (split at {split})")
    for name, keep in [("all", lambda r: True), (f"before {split}", lambda r: r["day"] < split), (f"{split} on", lambda r: r["day"] >= split)]:
        slices(name, [r for r in rows if keep(r)])
    money(rows)
    autobet(con, since)
    stream(con)
    learner(con)
    time_line(con, rows)
    time_calls(con)


# --- loading ---


def calls(con):
    """Settled, undamaged calls with their fight, Augur's own bet and the bet's real result."""
    fighters = defaultdict(dict)
    for f in con.execute("SELECT prediction_id, side, hidden_boost FROM fighters"):
        fighters[f["prediction_id"]][f["side"]] = f["hidden_boost"] or 1
    out = []
    for r in con.execute("""
        SELECT p.*, d.winner, d.ko, date(d.fought_at) AS day,
               a.status AS ab_status, a.amount AS ab_amount, a.reply AS ab_reply,
               b.result AS b_result, b.backed AS b_backed
        FROM predictions p JOIN duels d ON d.id = p.duel_id
        LEFT JOIN auto_bets a ON a.prediction_id = p.id AND a.test = 0
        LEFT JOIN bets b ON b.duel_id = p.duel_id
        WHERE p.status = 'settled' AND coalesce(p.damaged, 0) = 0 ORDER BY p.id"""):
        r = dict(r)
        other = "away" if r["pick"] == "home" else "home"
        r["right"] = r["pick"] == r["winner"]
        r["ll"] = -math.log(r["prob"] if r["right"] else 1 - r["prob"])
        r["pick_boost"] = fighters[r["id"]].get(r["pick"], 1)
        r["opp_boost"] = fighters[r["id"]].get(other, 1)
        bet = r["ab_status"] == "confirmed" and r["b_result"] is not None and r["b_backed"] == r["pick"]
        r["money"] = r["b_result"] if bet else None
        # the site pays a lower fixed rate when the developer's own pal is fighting ("own-pal rate 1.13x not 1.25x")
        r["own"] = "own-pal rate" in (r["ab_reply"] or "")
        out.append(r)
    return out


# --- reports ---


def inventory(con):
    section("DATA")
    one = lambda q: con.execute(q).fetchone()[0]
    settled = one("SELECT count(*) FROM predictions WHERE status = 'settled'")
    unsettled = one("SELECT count(*) FROM predictions WHERE status != 'settled'")
    no_ko = one("SELECT count(*) FROM duels WHERE ko IS NULL AND fought_at >= date('now', '-5 days')")
    print(f"calls {one('SELECT count(*) FROM predictions')} (settled {settled}, "
          f"damaged {one('SELECT count(*) FROM predictions WHERE damaged = 1')}, open or skipped {unsettled})")
    print(f"duels {one('SELECT count(*) FROM duels')}, newest {one('SELECT max(fought_at) FROM duels')}; "
          f"last 5 days without a K.O. time {no_ko}")
    print(f"auto bets {one('SELECT count(*) FROM auto_bets WHERE test=0')}, own bets {one('SELECT count(*) FROM bets')}, "
          f"app versions in the last 50 calls: {[v for (v,) in con.execute('SELECT DISTINCT app_version FROM (SELECT app_version FROM predictions ORDER BY id DESC LIMIT 50)')]}")


def by_day(rows):
    section("BY DAY (z: right calls against what the chances promised, in standard deviations)")
    days = defaultdict(list)
    for r in rows:
        days[r["day"]].append(r)
    for day, rs in sorted(days.items()):
        print(summary(rs, day))


def slices(name, rows):
    print(f"\n== {name}: {summary(rows, '')} {staked(rows)}")
    for label, keep in [
        ("80%+", lambda r: r["prob"] >= 0.8),
        ("70-79%", lambda r: 0.7 <= r["prob"] < 0.8),
        ("65-69%", lambda r: 0.65 <= r["prob"] < 0.7),
        ("60-64%", lambda r: 0.6 <= r["prob"] < 0.65),
        ("50-59%", lambda r: r["prob"] < 0.6),
        ("pick boosted", lambda r: r["pick_boost"] > BOOSTED),
        ("pick boosted, 65%+", lambda r: r["pick_boost"] > BOOSTED and r["prob"] >= 0.65),
        ("not boosted, 65%+", lambda r: r["pick_boost"] <= BOOSTED and r["prob"] >= 0.65),
        ("only the other side boosted", lambda r: r["pick_boost"] <= BOOSTED and r["opp_boost"] > BOOSTED),
        ("hidden stats", lambda r: r["estimated"]),
        ("home pick, 65%+", lambda r: r["pick"] == "home" and r["prob"] >= 0.65),
        ("away pick, 65%+", lambda r: r["pick"] == "away" and r["prob"] >= 0.65),
        ("stats and records disagree", lambda r: r["p_stats"] is not None and r["p_species"] is not None
            and (r["p_stats"] - 0.5) * (r["p_species"] - 0.5) < 0),
        ("auto bet at the max", lambda r: r["money"] is not None and r["ab_amount"] >= 5000),
        ("auto bet under the max", lambda r: r["money"] is not None and r["ab_amount"] < 5000),
    ]:
        rs = [r for r in rows if keep(r)]
        print("  " + summary(rs, label), staked(rs))


def money(rows):
    section("MONEY (Augur's own bets, real results)")
    cum = 0
    days = defaultdict(list)
    for r in rows:
        if r["money"] is not None:
            days[r["day"]].append(r)
    for day, rs in sorted(days.items()):
        net = sum(r["money"] for r in rs)
        cum += net
        pay = per_credit([r for r in rs if r["ab_amount"] >= 5000])
        print(f"{day} bets {len(rs):2d} won {sum(r['right'] for r in rs):2d} staked {sum(r['ab_amount'] for r in rs):6d} "
              f"net {net:+7d} running {cum:+8d}  max bets' median win pays {median(pay):.2f}")
    recent = [r for r in rows if r["day"] >= sorted(days)[-5]] if days else []
    print("\nwhat a win pays a credit, last 5 betting days (fixed rate + pool share; the developer's own duels apart, at a lower rate):")
    for label, keep in [("under the max", lambda r: r["ab_amount"] < 5000 and not r["own"]),
                        ("at the max", lambda r: r["ab_amount"] >= 5000 and not r["own"]),
                        ("own duels", lambda r: r["own"])]:
        pay = per_credit([r for r in recent if r["money"] is not None and keep(r)])
        if pay:
            print(f"  {label}: {len(pay)} wins, median {median(pay):.2f}, mean {sum(pay) / len(pay):.2f}")
    rates = Counter(m.group(1) for r in recent if r["ab_reply"] for m in [re.search(r"\((\d\.\d+)x\)", r["ab_reply"])] if m)
    print(f"  fixed rates quoted: {dict(rates)}")
    own = [r for r in rows if r["money"] is not None and r["own"]]
    if own:
        print(f"  own duels over all time: {len(own)} bets, {sum(r['right'] for r in own)} won, net {sum(r['money'] for r in own):+d} "
              f"on {sum(r['ab_amount'] for r in own)}, a win pays {sum(per_credit(own)) / max(1, len(per_credit(own))):.2f} on average")
    pay = per_credit([r for r in recent if r["money"] is not None and not r["own"]]) or [0.4]
    q = sum(pay) / len(pay)
    print(f"\nexpected profit a credit by band at that payout, others' duels ({q:.2f}; break-even {1 / (1 + q):.0%} right), win rates over every call:")
    for lo, hi in [(0.55, 0.6), (0.6, 0.65), (0.65, 0.7), (0.7, 0.75), (0.75, 0.8), (0.8, 1.01)]:
        rs = [r for r in rows if lo <= r["prob"] < hi]
        if rs:
            w = sum(r["right"] for r in rs) / len(rs)
            print(f"  {lo:.0%}-{hi:.0%}: {len(rs):3d} calls, {w:.0%} ± {math.sqrt(w * (1 - w) / len(rs)):.0%} right, {w * q - (1 - w):+.3f} a credit")


def autobet(con, since):
    section("AUTO BET")
    for r in con.execute("SELECT status, count(*) n, sum(amount) s FROM auto_bets WHERE test=0 AND date(claimed_at/1000,'unixepoch') >= ? GROUP BY status", (since,)):
        print(f"  {r['status']:10s} {r['n']:4d}  credits {r['s'] or 0}")
    print("days closest to the daily credit cap:")
    for r in con.execute("""SELECT date(claimed_at/1000,'unixepoch') d, sum(amount) s, count(*) n FROM auto_bets
                            WHERE status='confirmed' AND test=0 GROUP BY d ORDER BY s DESC LIMIT 3"""):
        print(f"  {r['d']} {r['s']} in {r['n']} bets")
    print("bets it would have made but didn't (Augur had a stake, or 65%+), and whether they'd have won:")
    for r in con.execute("""SELECT date(a.claimed_at/1000,'unixepoch') d, a.status, a.prob, p.stake, a.reason, d.winner = a.side AS won
                            FROM auto_bets a JOIN predictions p ON p.id = a.prediction_id JOIN duels d ON d.id = p.duel_id
                            WHERE a.test=0 AND a.status != 'confirmed' AND (p.stake > 0 OR a.prob >= 0.65) AND date(a.claimed_at/1000,'unixepoch') >= ?
                            ORDER BY a.claimed_at""", (since,)):
        print(f"  {r['d']} {r['status']:7s} {r['prob']:.0%} stake {r['stake']:5d} {'won ' if r['won'] else 'lost'} {r['reason'][:80]}")


def stream(con):
    section("STREAM READS")
    print("  " + ", ".join(f"{o} {n}" for o, n in con.execute("SELECT outcome, count(*) FROM stream_reads GROUP BY outcome")))
    print("misreads and misses, with whether the call used it (from its revisions):")
    for r in con.execute("""SELECT s.prediction_id pid, date(s.at/1000,'unixepoch') d, s.outcome, s.detail,
                                   (SELECT group_concat(DISTINCT home_from || '/' || away_from) FROM call_revisions c WHERE c.prediction_id = s.prediction_id) used
                            FROM stream_reads s WHERE s.outcome IN ('misread', 'missed', 'differed') ORDER BY s.at DESC LIMIT 15"""):
        print(f"  {r['d']} call {r['pid']} {r['outcome']}: {(r['detail'] or '')[:70]}  [stats from {r['used']}]")


def learner(con):
    section("LEARNER")
    row = con.execute("SELECT value FROM meta WHERE key='learned_changes'").fetchone()
    log = sorted(json.loads(row[0]), key=lambda x: x["at_ms"]) if row else []
    print(f"change log: {len(log)} entries, by setting {dict(Counter(x['key'] for x in log))}")
    for x in log[-10:]:
        at = datetime.fromtimestamp(x["at_ms"] / 1000, UTC).strftime("%d %b %H:%M")
        print(f"  {at} {x['key']} {x['from']} -> {x['to']}")
    row = con.execute("SELECT value FROM meta WHERE key='learned_model'").fetchone()
    if row:
        print(f"current: {json.loads(row[0]).get('settings')}")


def time_line(con, rows):
    section("TIME LINE (!time over/under, from the bet replies, against the K.O. time)")
    seen = []
    for r in rows:
        m = re.search(r"\((\d+)s line\)", r["ab_reply"] or "")
        ko = seconds(r["ko"])
        if m and ko is not None:
            seen.append((int(m.group(1)), ko, r))
    if not seen:
        print("  no bet replies with a line")
        return
    for label, rs in [("every bet", seen), ("bets that won", [s for s in seen if s[2]["right"]])]:
        over = sum(ko > line for line, ko, _ in rs)
        under = sum(ko < line for line, ko, _ in rs)
        print(f"  {label}: {len(rs)}, under {under}, over {over}, level {len(rs) - over - under} (under {under / max(1, over + under):.0%})")
    print(f"  lines quoted: {dict(sorted(Counter(line for line, _, _ in seen).items()))}")
    print(f"  replies offering it: {dict(Counter('doubles or halves' if 'doubles your fixed' in r['ab_reply'] else 'bigger fixed rate' for _, _, r in seen))}")


def time_calls(con):
    """The time calls Augur sent and how they scored (`autobet::score_time_calls`), from 0.1.42 on."""
    section("TIME CALLS SENT (scored once the fight settles and the payout is read)")
    cols = {r[1] for r in con.execute("PRAGMA table_info(auto_bets)")}
    if "time_outcome" not in cols:
        print("  none: this database is from before time calls")
        return
    print("  sent: " + ", ".join(f"{s or 'none'} {n}" for s, n in con.execute(
        "SELECT time_status, count(*) FROM auto_bets WHERE time_status IS NOT NULL GROUP BY 1")))
    for side, outcome, n, extra in con.execute("""SELECT time_command, time_outcome, count(*), sum(time_extra) FROM auto_bets
                                                  WHERE time_outcome IS NOT NULL GROUP BY 1, 2 ORDER BY 1, 2"""):
        print(f"  {side} {outcome:9s} {n:4d}  added {extra or 0:+d}")
    total = con.execute("SELECT count(*), sum(time_extra) FROM auto_bets WHERE time_outcome IS NOT NULL").fetchone()
    print(f"  in all: {total[0]} scored, added {total[1] or 0:+d}")
    print("how each was known (the rule held, paid otherwise, or by the rule where a pool share hides it):")
    for check, n in con.execute("SELECT time_check, count(*) FROM auto_bets WHERE time_check IS NOT NULL GROUP BY 1 ORDER BY 2 DESC LIMIT 12"):
        print(f"  {n:4d}  {check}")
    print("skipped or not sent, and why:")
    for note, n in con.execute("""SELECT time_note, count(*) FROM auto_bets WHERE time_status IN ('skipped', 'failed', 'unconfirmed')
                                  GROUP BY 1 ORDER BY 2 DESC LIMIT 8"""):
        print(f"  {n:4d}  {note}")


# --- helpers ---


def summary(rows, label):
    n = len(rows)
    if not n:
        return f"{label:28s} n=0"
    won = sum(r["right"] for r in rows)
    promised = sum(r["prob"] for r in rows)
    sd = math.sqrt(sum(r["prob"] * (1 - r["prob"]) for r in rows)) or 1
    return (f"{label:28s} n={n:4d} right {won / n:6.1%} promised {promised / n:6.1%} "
            f"z={(won - promised) / sd:+.2f} log loss {sum(r['ll'] for r in rows) / n:.3f}")


def staked(rows):
    bets = [r for r in rows if r["money"] is not None]
    if not bets:
        return ""
    stake = sum(r["ab_amount"] for r in bets)
    net = sum(r["money"] for r in bets)
    return f"| bets {len(bets)} staked {stake} net {net:+d} ({net / stake:+.0%})"


def per_credit(rows):
    return [r["money"] / r["ab_amount"] for r in rows if r["money"] and r["money"] > 0]


def median(xs):
    return sorted(xs)[len(xs) // 2] if xs else 0.0


def seconds(ko):
    if not ko or ":" not in ko:
        return None
    m, s = ko.split(":")
    return int(m) * 60 + float(s)


def opt(args, name, default):
    return args[args.index(name) + 1] if name in args else default


def section(title):
    print(f"\n### {title}")


if __name__ == "__main__":
    main()
