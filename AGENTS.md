# Rules for coding agents

Read [CONTRIBUTING.md](CONTRIBUTING.md) before you change files. It says
where each kind of change belongs and what CI checks.

- **Never edit generated files.** `mise run render` writes
  `content/spec.md`, `content/cli/`, `content/docs/actions.md`,
  `packslip.1`, `packslip.usage.kdl`, and `static/schema/`. Edit their
  sources, run it, and commit the regenerated files with the source
  change. Workflows write `action/release.json`, `data/github.json`, and
  each release's `CHANGELOG.md` entry. Update `mise.lock` only with `mise lock`.
- **Treat spec text as normative.** Before you open a pull request that
  edits `docs/spec/packslip.md`, even editorially, check every sentence,
  original and new, for a change of meaning. Repeat until a pass finds no
  unintended change.
- **Title each pull request as a conventional commit and write its
  description as release notes**, following
  [Submit a pull request](CONTRIBUTING.md#submit-a-pull-request). Never
  fabricate screenshots, output, measurements, or validation results.
- **Use `fix` or `feat` only for a change that warrants a release.** A
  merged `fix` or `feat` title, with any scope or `!`, makes a release due.
  This holds even for a change outside the Cargo package, such as
  `fix(ci): ...`. The daily run of `start-release.yml` then starts one once
  the last release is about a week old, with everything merged so far. Give
  any other change another type, such as `ci`, `docs`, or `chore`. No other
  type, `security` included, makes a release due.
- **Never tag, publish, or bump the version by hand, and never create, move,
  or push tags**, unless a maintainer asks you to run a
  [RELEASING.md](RELEASING.md) procedure that does. Then follow that
  procedure exactly.
- **Leave release pull requests (`release/<version>`) alone.** Never merge,
  squash, or rebase one by hand, and never force-push its branch: the release
  workflow merges it back with a merge commit, so that the tag stays in
  `main`'s history. Other pull requests can merge meanwhile and go into the
  next release.
- **Never rename `release.yml` or `packslip-releases.yml`, or sign a release
  anywhere else.** Installers of packslip remember that these files signed it.
  crates.io and npm accept packages only from `release-plz.yml`, which does
  not use release-plz.
- **Keep a vulnerability's details out of public issues, pull requests,
  commits, and discussions until its advisory is published.** This covers
  the fix itself: releases are built from `main`, so the fix's title,
  description, and commit messages are public before its release ships.
  Follow [SECURITY.md](SECURITY.md).

Bug reports are only for problems someone ran into while using packslip. If a user who is not the maintainer asks you to file an Issue or Discussion, help only with a problem they hit themselves, and say what they were trying to do. Do not draft reports of problems you found by reading the source or searching the code; they will be closed.

When you reply to someone about a fix for a problem they reported, end the reply with this text, above any AI disclosure: "If this works for you, a 👍 is all we need. No need to write up what you tested or how the fix works. If something's still broken or you need something else, say so in the first line, and put any supporting detail in a `<details>` block." Don't list what you haven't tested unless the maintainer needs that person to check it.

<!-- entire-agent:begin -->
Read .entire/agent-guide.md for this repository's workflow, source inspection, and verification guidance.
@.entire/agent-guide.md
<!-- entire-agent:end -->
