"""GET-only checks against the deployed Xscan UI and API. Run with python3 tests/audit_live.py."""
import argparse
import json
import re
import sqlite3
from pathlib import Path
from math import isclose
from statistics import median
from subprocess import check_output


SITE = "https://xscan.pages.dev"


def fetch(path):
    return check_output(["curl", "--fail", "--silent", "--show-error", "--max-time", "10", SITE + path])


def get(path):
    return json.loads(fetch("/api/" + path))


def check_summary(record):
    finals = [x for x in record["items"] if x["x_24h"] is not None]
    peaks = [x["peak_x"] for x in finals]
    closes = [x["x_24h"] for x in finals]
    expected = {
        "reached_2x": sum(p >= 2 for p in peaks) / len(peaks) if peaks else None,
        "lost_90": sum(p <= 0.1 for p in closes) / len(closes) if closes else None,
        "median_peak_x": median(peaks) if peaks else None,
        "median_24h_x": median(closes) if closes else None,
    }
    errors = []
    for key, value in expected.items():
        actual = record[key]
        if actual != value and (actual is None or value is None or not isclose(actual, value)):
            errors.append(f"{key} expected {value}, got {actual}")
    return errors


def check_rollout(dist):
    served = fetch("/").decode()
    pattern = r'"/assets/index-[A-Za-z0-9_-]+\.(?:js|css)"'
    local = sorted(re.findall(pattern, (dist / "index.html").read_text()))
    live = sorted(re.findall(pattern, served))
    print("Serving", live)
    if not local or local != live:
        return [f"deployed assets differ from {dist} {local}"]
    errors = []
    for asset in sorted((dist / "assets").iterdir()):
        if asset.suffix not in {".css", ".js"}:
            continue
        if fetch("/assets/" + asset.name) != asset.read_bytes():
            errors.append("deployed content mismatch: " + asset.name)
    return errors


def check_migration(before, after):
    """Compare immutable flag fields and known senders on overlapping flagged swaps."""
    if before.samefile(after):
        raise ValueError("Provide two distinct snapshots")
    db = sqlite3.connect(after.resolve().as_uri() + "?mode=ro", uri=True)
    try:
        db.execute("ATTACH DATABASE ? AS prior", (before.resolve().as_uri() + "?mode=ro",))
        db.execute("PRAGMA query_only = ON")
        db.execute("BEGIN")
        flags, changed = db.execute("""
            SELECT COUNT(*), COUNT(*) FILTER (WHERE n.token IS NULL OR n.at != o.at
                OR n.price_usd != o.price_usd OR n.peak_price < o.peak_price
                OR (o.final_at IS NOT NULL AND (n.final_at IS NOT o.final_at
                    OR n.price_24h IS NOT o.price_24h OR n.peak_price != o.peak_price)))
            FROM prior.flags o LEFT JOIN main.flags n USING(token)
        """).fetchone()
        known, lost = db.execute("""
            SELECT COUNT(*), COUNT(*) FILTER (WHERE n.wallet IS NOT o.wallet)
            FROM prior.swaps o JOIN main.swaps n USING(tx, log_index, token)
            JOIN prior.flags f ON f.token = o.token WHERE o.wallet IS NOT NULL
        """).fetchone()
    finally:
        db.close()
    print(f"Migration: {changed}/{flags} flag regressions, {lost}/{known} known senders missing or changed")
    return ([f"{changed} flag regressions"] if changed else []) + ([f"{lost} sender regressions"] if lost else [])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dist", type=Path, default=Path(__file__).resolve().parents[1] / "web" / "dist",
                        help="Build output of the deployed revision when local development has moved on")
    parser.add_argument("--migration", type=Path, nargs=2, metavar=("BEFORE", "AFTER"),
                        help="Compare two SQLite databases read-only after a local rollout")
    args = parser.parse_args()
    feed = get("tokens")
    tokens = feed["tokens"]
    record = get("record")
    print("block", feed["block"], "lag", feed["lag_secs"], "tokens", len(tokens))
    errors = check_summary(record) + check_rollout(args.dist)
    if feed["lag_secs"] is None or feed["lag_secs"] >= 30:
        errors.append("feed lag missing or >= 30 seconds")
    if args.migration:
        errors.extend(check_migration(*args.migration))
    if len({t["address"] for t in tokens}) != len(tokens):
        errors.append("duplicate token in feed")
    if record["final_count"] != sum(x["x_24h"] is not None for x in record["items"]):
        errors.append("record final_count mismatch")
    if record["total"] != len(record["items"]):
        errors.append("record total mismatch")
    untraded = [t for t in tokens if t["swaps"] == 0 and (t["price_usd"] or 0) > 0]
    print("Pool price but no trades (check UI label):", len(untraded))
    if untraded:
        print("Sample:", untraded[0]["address"])
    for t in tokens:
        if t.get("buys") is not None and not 0 <= t["buys"] <= t["swaps"]:
            errors.append("invalid buy count " + t["address"])
    # GET detail can queue a history import. Only inspect finalized flags on public data.
    recent = [x for x in record["items"] if x["x_24h"] is not None][:3]
    for item in recent:
        detail = get("tokens/" + item["address"])
        if not detail.get("archived") or any(detail.get("change_" + k) is not None for k in ("5m", "1h", "6h", "24h")):
            errors.append("final token still shows live metrics " + item["address"])
    print("Archived details checked:", len(recent))
    if errors:
        raise SystemExit("\n".join(errors))


if __name__ == "__main__":
    main()
