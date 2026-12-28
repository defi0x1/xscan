# XscanBoost

`boost(token)` passes the OKB on to the project wallet in the same transaction and emits `Boosted(token, payer, amount)`.
No owner, no upgrade, no balance. The wallet cannot be changed: a new wallet needs a new contract.
Why and how it is used: [docs/boost.md](../docs/boost.md).

Needs only [Foundry](https://getfoundry.sh). Run everything in this folder.

    forge test

## Before mainnet

- Send a small amount to the project wallet and move it out again: money sent to a wrong address is lost.
- A Safe has code: `cast code <wallet> --rpc-url https://rpc.xlayer.tech` must not print `0x`. A Safe on another chain
  does not exist on X Layer by itself.

## Deploy

The key stays in Foundry's encrypted keystore, never in a file or variable here: `cast wallet import deployer --interactive`.
The deployer has no rights afterwards. Without `TREASURY` the script stops before it sends anything.

Testnet (chain 1952):

    TREASURY=0x... forge script script/Deploy.s.sol --rpc-url https://testrpc.xlayer.tech --chain 1952 --account deployer --broadcast

Mainnet (chain 196), first without `--broadcast` as a dry run:

    TREASURY=0x... forge script script/Deploy.s.sol --rpc-url https://rpc.xlayer.tech --chain 196 --account deployer --broadcast

Check it, then set `BOOST_CONTRACT` on the server and restart it. The server does not start when the address is not such a contract.

    cast call <contract> "treasury()(address)" --rpc-url https://rpc.xlayer.tech

## Try it locally

`../scripts/boost-local.sh` starts a fork of X Layer, the contract and the server with three boosted tokens.
