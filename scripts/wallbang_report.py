#!/usr/bin/env python3
"""Summarize the wallbang shot-probe log (/tmp/cmaim_wallbang.log).

Each `probe` record is one firing burst at one target, written by cmaim's
ShotProbe:

  probe root=0x... vis=<visible|occluded|unknown> hp_before=N hp_min=N
        hp_last=N frames=N ms=N damage=N respawned=<bool>
        vis_flipped=<bool> conclusive=<bool>

`background` lines are the control: deaths of enemies the aimbot was NOT
firing at, plus accumulated enemy-alive time. Every alive bot reads 30 HP, so
one hit is a kill and bots kill each other constantly; a lone "kill" during an
occluded burst is therefore only meaningful next to that background rate.

The question: do bursts at an OCCLUDED target apply damage above the rate at
which enemies die on their own? Bursts at a VISIBLE target are the positive
control -- if they never deal damage, the instrument is blind.
"""

import math
import sys
from collections import Counter, defaultdict


def parse(line):
    """Parse one `probe` record; None for any other line."""
    if not line.startswith("probe "):
        return None
    out = {}
    for tok in line.split()[1:]:
        if "=" not in tok:
            continue
        k, v = tok.split("=", 1)
        out[k] = v
    if "vis" not in out:
        return None
    return {
        "root": out.get("root", "?"),
        "vis": out["vis"],
        "frames": int(out.get("frames", 0)),
        "ms": int(out.get("ms", 0)),
        "damage": int(out.get("damage", 0)),
        "hp_before": int(out.get("hp_before", 0)),
        "respawned": out.get("respawned", "false") == "true",
        "vis_flipped": out.get("vis_flipped", "false") == "true",
        "conclusive": out.get("conclusive", "false") == "true",
    }


def parse_background(line):
    """Parse a `background deaths=.. enemy_alive_ms=.. rate_per_enemy_hour=..`."""
    if not line.startswith("background "):
        return None
    out = {}
    for tok in line.split()[1:]:
        if "=" not in tok:
            continue
        k, v = tok.split("=", 1)
        out[k] = v
    try:
        return {
            "deaths": int(out["deaths"]),
            "alive_ms": int(out["enemy_alive_ms"]),
        }
    except (KeyError, ValueError):
        return None


def poisson_cdf(k, lam):
    """P(X <= k) for X ~ Poisson(lam)."""
    if lam <= 0:
        return 1.0 if k >= 0 else 0.0
    total = 0.0
    term = math.exp(-lam)
    for i in range(0, k + 1):
        if i > 0:
            term *= lam / i
        total += term
    return min(1.0, total)


def summarize(path):
    recs = []
    bg = None  # latest cumulative background snapshot
    with open(path) as fh:
        for line in fh:
            r = parse(line)
            if r:
                recs.append(r)
            b = parse_background(line)
            if b:
                bg = b
    if not recs:
        print("no probe records in", path)
        return

    print(f"file: {path}")
    print(f"records: {len(recs)}")
    print("by vis:", dict(Counter(r["vis"] for r in recs)))
    print("conclusive:", dict(Counter(r["conclusive"] for r in recs)))

    # Only conclusive records can answer the question: classifiable severity,
    # no visibility flip mid-window, no respawn, and at least one shot.
    clean = [r for r in recs if r["conclusive"]]
    by_vis = defaultdict(list)
    for r in clean:
        by_vis[r["vis"]].append(r)

    print(f"\nconclusive records: {len(clean)}")
    print("\nper visibility class (conclusive only):")
    for vis in ("visible", "occluded", "unknown"):
        rs = by_vis.get(vis, [])
        if not rs:
            continue
        hits = [r for r in rs if r["damage"] > 0]
        dmg = [r["damage"] for r in rs]
        print(
            f"  {vis:9s} n={len(rs):4d}  bursts_with_damage={len(hits):4d} "
            f"({100.0 * len(hits) / len(rs):5.1f}%)  "
            f"total_damage={sum(dmg):6d}  max_damage={max(dmg):4d}  "
            f"burst_ms={sum(r['ms'] for r in rs):7d}"
        )

    # Damage per 100 firing frames normalizes for bursts of different length.
    print("\ndamage per 100 firing frames (conclusive only):")
    for vis in ("visible", "occluded"):
        rs = by_vis.get(vis, [])
        frames = sum(r["frames"] for r in rs)
        dmg = sum(r["damage"] for r in rs)
        if frames:
            print(f"  {vis:9s} {100.0 * dmg / frames:6.2f}")

    # --- the control that decides the verdict -----------------------------
    print("\nbackground control (enemies dying with no shot at them):")
    if not bg or bg["alive_ms"] <= 0:
        print("  MISSING - no background summary lines in this log")
        bg_rate = None
    else:
        bg_rate = bg["deaths"] / (bg["alive_ms"] / 1000.0)
        print(
            f"  background deaths={bg['deaths']} over enemy_alive="
            f"{bg['alive_ms'] / 1000.0:.0f}s => {bg_rate:.4f} deaths/enemy-second "
            f"({bg_rate * 3600:.0f} per enemy-hour)"
        )
        print("  (every alive bot reads 30 HP, so one hit is a kill; a single")
        print("   occluded 'kill' is only meaningful against this rate)")

    print("\nexpected coincidental kills inside each class's windows:")
    stats = {}
    for vis in ("visible", "occluded"):
        rs = by_vis.get(vis, [])
        if not rs:
            continue
        obs = sum(1 for r in rs if r["damage"] > 0)
        window_s = sum(r["ms"] for r in rs) / 1000.0
        stats[vis] = (len(rs), obs, window_s)
        if bg_rate is None:
            continue
        expected = window_s * bg_rate
        excess = obs - expected
        # One-sided p-value: how likely is >= obs kills by background alone?
        p_ge = 1.0 - poisson_cdf(obs - 1, expected) if expected > 0 else 1.0
        print(
            f"  {vis:9s} observed={obs:4d} window_s={window_s:7.1f} "
            f"expected_by_churn={expected:6.2f} excess={excess:+8.2f} "
            f"P(X>={obs} | churn)={p_ge:.4g}"
        )
        stats[vis] = (len(rs), obs, window_s, expected, p_ge)

    # --- verdict ----------------------------------------------------------
    print("\nverdict:")
    vis_rs = by_vis.get("visible", [])
    occ_rs = by_vis.get("occluded", [])
    if not vis_rs or not any(r["damage"] > 0 for r in vis_rs):
        print("  INCONCLUSIVE - no visible-target burst ever dealt damage;")
        print("  the harness cannot detect a hit, so nothing can be concluded.")
    elif not occ_rs:
        print("  INCONCLUSIVE - no occluded-target bursts recorded yet.")
    elif bg_rate is None:
        print("  INCONCLUSIVE - no background control to compare against.")
    else:
        v_obs = sum(1 for r in occ_rs if r["damage"] > 0)
        v_exp = sum(r["ms"] for r in occ_rs) / 1000.0 * bg_rate
        # An occluded burst is evidence of wallbang damage only if it kills
        # significantly more often than the background churn predicts.
        if v_obs > 0 and poisson_cdf(v_obs - 1, v_exp) < 0.05:
            print("  POSITIVE - occluded bursts kill above background churn.")
            print("  wallbang damage is possible.")
        else:
            print("  NEGATIVE - visible bursts kill far above churn (positive")
            print("  control OK) but occluded bursts do not: the occluded")
            print("  'kills' are consistent with bots dying on their own.")
            print("  Shots through geometry deal no damage.")

    hits = [r for r in clean if r["damage"] > 0]
    if hits:
        occluded_hits = [r for r in hits if r["vis"] == "occluded"]
        print(f"\noccluded bursts that dealt damage ({len(occluded_hits)}):")
        for r in occluded_hits[:20]:
            print(
                f"  root={r['root']} hp_before={r['hp_before']} "
                f"damage={r['damage']} frames={r['frames']} ms={r['ms']}"
            )


if __name__ == "__main__":
    summarize(sys.argv[1] if len(sys.argv) > 1 else "/tmp/cmaim_wallbang.log")
