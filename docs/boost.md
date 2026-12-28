# Boost

People pay to give a token more visibility on Xscan for a limited time. The money goes straight to the project wallet,
which uses it to buy back the Xscan token.

## What DEX Screener does (checked 2026-12-28)

| | DEX Screener | Xscan, first version |
| --- | --- | --- |
| Packs | 10 boosts $99, 30 $249, 50 $399 for 12 h; 100 $899, 500 $3,999 for 24 h | $1 a boost: 10 for 12 h, 50 for 24 h, 200 for 24 h |
| Effect | Multiplies the trending score, number shown next to the token | The same, in the new Trending bar; ⚡ number next to the token everywhere |
| Top prize | Golden ticker from 500 active boosts | Golden name from 200 active boosts |
| Who can be boosted | Not inactive for 24 h, not flagged as risky | At least $1,000 liquidity, not a honeypot, pool not drained |
| Refunds | None; removed when malicious | None; hidden as soon as the token stops qualifying |
| Where the money goes | Company revenue | Project wallet, public on chain, for buybacks |

Sources: docs.dexscreener.com/boosting; prices from listdesk.net and Binance Square, as the docs do not list them.

## What a boost never does

It never flags a token, never changes the track record, never changes the order of Real trading, All new or Gainers, and
never hides a risk warning. The only place it moves a token is the Trending bar, and there it always carries its ⚡ number.

## Trending bar

Replaces the "Moves" strip at the top. It ranks tokens by what happened in the last hour:

    score = ln(1 + volume_1h) * sqrt(wallets_1h) * (1 + min(boosts, 200) / 100)

- Only tokens with at least $1,000 liquidity, not blocked, not a honeypot, not archived, and at least 5 wallets in the hour.
- The top 10 by score get rank 1 to 10. Boosted tokens that qualify but missed the top 10 follow after them, so a boost
  buys a place in the bar while the token qualifies, but rank 1 only together with real trading.
- Tokens over 24 hours old cannot be boosted. The dialog warns before payment when a token has fewer than 5 wallets in
  the last hour, or turns 24 hours old before the boost ends.
- 200 boosts triple the score, 50 raise it by half, 10 by a tenth.
- Without the boost feature the bar works the same, with no boosts in it.

## Flow

1. Token page > Boost > choose 10, 50 or 200 > connect a browser wallet (OKX, MetaMask) on X Layer > confirm.
2. The page asks the contract `boost(token)` with the OKB for that pack at the current OKB price.
3. The contract passes the OKB on to the project wallet in the same transaction and emits `Boosted(token, payer, amount)`.
   It holds no money, has no owner and cannot be changed.
4. The Xscan server reads the event like any other, turns the amount into dollars at that block, and the boost is live a few
   seconds later. Nothing depends on the page staying open.

Rules on the server: boosts = whole dollars paid. A payment up to 3% short of a pack (10, 50, 200) still counts as that pack,
as the OKB price may move before it lands. Less than the smallest pack counts as nothing. 10 to 49 last 12 h, 50 and more
last 24 h. Boosts of several people add up; each expires by itself.

## Buyback

First version by hand from the project wallet, a 2-person Safe, with the wallet and the total collected shown on the site.
The page says "boost fees are used to buy back the Xscan token" and makes no promise about the price. An automatic
buyback comes later: one that buys on a schedule is easy to trade against.

## Safe to merge before launch

Without `BOOST_CONTRACT` the server reports no boost feature and the site shows nothing of it. Going live means: deploy the
contract with the project wallet, set `BOOST_CONTRACT` on the server, redeploy.

