# Boost

People pay to give a token more visibility on Xscan for a limited time. The money goes straight to the project wallet,
which uses it to buy back the Xscan token.

## What DEX Screener does (checked 2026-12-28)

| | DEX Screener | Xscan, first version |
| --- | --- | --- |
| Packs | 10 boosts $99, 30 $249, 50 $399 for 12 h; 100 $899, 500 $3,999 for 24 h | $1 a boost: 10 for 12 h, 50 for 24 h, 200 for 24 h |
| Effect | Multiplies the trending score, number shown next to the token | Own "Boosted" row above the list, ⚡ number next to the token |
| Top prize | Golden ticker from 500 active boosts | Golden name from 200 active boosts |
| Who can be boosted | Not inactive for 24 h, not flagged as risky | At least $1,000 liquidity, not a honeypot, pool not drained |
| Refunds | None; removed when malicious | None; hidden as soon as the token stops qualifying |
| Where the money goes | Company revenue | Project wallet, public on chain, for buybacks |

Sources: docs.dexscreener.com/boosting; prices from listdesk.net and Binance Square, as the docs do not list them.

## What a boost never does

It never flags a token, never changes the track record, never changes the order of Real trading, All new or Gainers, and
never hides a risk warning. Every boosted place is labelled "Boosted".

## Flow

1. Token page > Boost > choose 10, 50 or 200 > connect a browser wallet (OKX, MetaMask) on X Layer > confirm.
2. The page asks the contract `boost(token)` with the OKB for that pack at the current OKB price.
3. The contract passes the OKB on to the project wallet in the same transaction and emits `Boosted(token, payer, amount)`.
   It holds no money, has no owner and cannot be changed.
4. The Xscan server reads the event like any other, turns the amount into dollars at that block, and the boost is live a few
   seconds later. Nothing depends on the page staying open.

Rules on the server: boosts = whole dollars paid, with 3% tolerance for price moves; under 10 counts as nothing. 10 to 49
last 12 h, 50 and more last 24 h. Boosts of several people add up; each expires by itself.

## Buyback

First version by hand from the project wallet, a 2-person Safe, with the wallet and the total collected shown on the site.
The page says "boost fees are used to buy back the Xscan token" and makes no promise about the price. An automatic
buyback comes later: one that buys on a schedule is easy to trade against.

## Safe to merge before launch

Without `BOOST_CONTRACT` the server reports no boost feature and the site shows nothing of it. Going live means: deploy the
contract with the project wallet, set `BOOST_CONTRACT` on the server, redeploy.

