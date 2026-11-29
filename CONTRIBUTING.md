# Contributing to Koyo

Koyo welcomes bug reports, feature requests, documentation fixes, and code contributions. For a large change, open an issue first so we can agree on the approach.

## Report an issue

Search existing issues, then choose the bug report, feature request, or question form on the [new issue page](https://github.com/Daffadon/koyo/issues/new/choose).

Include steps that reproduce the problem and the Koyo version, operating system, and database engine when relevant. Never post passwords, connection strings, API keys, private SQL, database rows, or unredacted logs. Remove hostnames and local file paths when they are not needed.

Do not report security vulnerabilities in a public issue. Use GitHub's private vulnerability reporting when it is available. If it is unavailable, contact the maintainer privately rather than posting details publicly.

## Set up a development environment

Follow the [README quick start](README.md#quick-start) for Rust and platform-specific prerequisites. Clone the repository and run Koyo with:

```sh
git clone https://github.com/Daffadon/koyo.git
cd koyo
cargo run -p koyo
```

## Make a change

1. Create a branch from `main`. Use a short prefix such as `fix/`, `feat/`, or `docs/`.
2. Keep the change focused. Add or update tests when behavior changes, and update documentation when user-facing behavior changes.
3. Run the workspace checks before opening a pull request:

   ```sh
   cargo fmt --all -- --check
   cargo check --workspace --locked
   cargo test --workspace --locked
   ```

4. Database integration tests are ignored by default. Follow the [README test instructions](README.md#tests) and use disposable databases only. Never run integration tests against production data.
5. Open a pull request against `main`. Explain the problem, the change, and the checks you ran. Link the related issue when one exists.

Use a [Conventional Commit](https://www.conventionalcommits.org/en/v1.0.0/) subject where practical, for example `fix(mysql): preserve binary values` or `docs: explain local setup`. The release workflow uses commit subjects in draft release notes. Maintainers handle version bumps and release tags; do not add them to an ordinary contribution.

## Pull request checklist

- [ ] Change stays within the issue or stated goal.
- [ ] Tests cover changed behavior, or the pull request explains why no test applies.
- [ ] Formatting, workspace check, and workspace tests pass.
- [ ] Documentation reflects user-visible changes.
- [ ] Logs, screenshots, and examples contain no credentials or private database data.
