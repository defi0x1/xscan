# Contributing

Bug reports and pull requests are welcome.

## Reporting a bug

Say what you did, what you expected and what happened instead. Add the commit, the server log and, for wrong numbers, the token address and the time. Leave API credentials out.

## Pull requests

1. Keep each pull request to one change.
2. Add a test that fails without your change.
3. Run what CI runs:

   ```sh
   (cd server && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test)
   (cd web && npm ci && npm run build)
   ```

4. If you change how a number is computed, update the [specification](docs/specification.md) too.
5. For a visible change, add a screenshot of desktop and mobile.

## Database changes

Add a new numbered file to `server/migrations`. Never edit one that has been released: the server refuses to start when an applied migration has changed.

A write of more than one row goes through `Db::write`, so that writers run one after the other. See `server/src/db.rs`.
