# Releasing packslip

This runbook is for jdx/packslip maintainers who ship, check, or recover a
release; local builds and pull request titles are in
[CONTRIBUTING.md](CONTRIBUTING.md). The crate, CLI, both GitHub Actions, npm
package, and Go module share one version, and every release publishes them
all.

## Ship the next release

`start-release.yml` cuts a release from the newest commit on `main` that
passed CI, onto a branch `release/X.Y.Z`, and opens a pull request for it. It
then starts `release-plz.yml` on `main`, which builds and tests that branch
and waits for you. Your part is one decision:

1. Open the waiting run, which links to the release at
   <https://releases.jdx.dev>, or open that page yourself. It shows the exact
   commit, its changes, the notes, and a review.
2. Confirm or reject it with your passkey. A confirmation counts for this
   commit for 24 hours.

After a confirmation, the run signs, publishes, and merges the release back
into `main` ([How a release works](#how-a-release-works)). Then
[check it](#check-a-release).

`release-plz.yml` no longer uses release-plz. Its name stays because crates.io
accepts the crate only from that workflow file.

**Warning:** Never merge a release pull request by hand, and never squash,
rebase, or force-push its branch. The version tag has to stay in `main`'s
history.

### Daily schedule

`start-release.yml` runs daily at 10:00 UTC. A scheduled run starts a release
only when `every` and `types` in `communique.toml` allow it:

- The last release commit is at least 6.5 days old: `7d`, less half a day.
- A commit on `main` since then has the type `fix` or `feat`, with any scope
  or `!`.

Even `fix(ci): ...` makes a release due, so type changes that need no release
`ci:`, `docs:`, or `chore:`. `security:`, `perf:`, and `refactor:` changes
alone never start one.

If the [Cargo package](#what-counts-toward-a-release) has not changed, there
is no release, however it is started.

### Start, replace, or hold a release

To release sooner, start it by hand. That skips the schedule's two conditions:

```sh
gh workflow run start-release.yml -R jdx/packslip
```

To only see the version and the changed files, add `-f dry-run=true`.

Later merges do not change a release that has started; they go into the next
one. To take them in, or after fixing a failed check on `main`, wait for
`final` to pass there and replace the release. First reject the old run at the
release site, or the new one waits behind it:

```sh
gh workflow run start-release.yml -R jdx/packslip -f replace=true
```

If the version changes by that, close the old release pull request first.

To give up on a release, reject it and close its pull request. To hold all
releases, run `gh workflow disable start-release.yml -R jdx/packslip`, and
`gh workflow enable` to go on.

If the next version is not the one `docs/actions-since.toml` gives an
unreleased input or output, correct the entry on `main` and replace the
release.

## Check a release

Once the run of `release-plz.yml` finishes (step 1 sets `v`, which later steps
reuse):

1. Confirm that the run and each job succeeded:

   ```sh
   v=X.Y.Z
   run=$(gh run list -R jdx/packslip --workflow release-plz.yml --limit 1 --json databaseId --jq '.[0].databaseId')
   gh run view "$run" -R jdx/packslip
   ```

2. Verify the files. A domain project such as packslip.dev needs a signer
   policy. The prefix covers `release.yml`, which signs bundles, and
   `packslip-releases.yml`, which signs the list. The signer fingerprint
   requires a run in jdx/packslip itself, which the prefix alone does not:

   ```sh
   curl -fsSLO https://packslip.dev/v$v/packslip.sigstore.json
   curl -fsSLO https://packslip.dev/v$v/packslip-v$v-linux-x64.tar.xz
   packslip verify packslip.sigstore.json \
     --identity-prefix https://github.com/jdx/packslip/ \
     --issuer https://token.actions.githubusercontent.com \
     --pin ps1_mcx64bcghek2t4vljgb3lho3ti \
     --artifact packslip-v$v-linux-x64.tar.xz
   ```

   The first line starts with `ok: packslip.dev X.Y.Z` and names
   `https://github.com/jdx/packslip/.github/workflows/release.yml@refs/heads/main`
   as signer. Up to 1.13.0, it ends in `@refs/tags/vX.Y.Z`.

3. Confirm that the signed release list names the version; no output means
   it does not:

   ```sh
   curl -fsSL https://packslip.dev/.well-known/packslip.json -o packslip.json
   packslip verify packslip.json \
     --identity-prefix https://github.com/jdx/packslip/ \
     --issuer https://token.actions.githubusercontent.com \
     --pin ps1_mcx64bcghek2t4vljgb3lho3ti --json |
     jq -r '.predicate.releases[].version' | grep -Fx "$v"
   ```

4. Confirm that packslip.sh's `content-location` header names the release,
   such as `/vX.Y.Z`. Allow five minutes after the `Release list` job for the
   cache:

   ```sh
   curl -fsSI https://packslip.sh | grep -i '^content-location'
   ```

5. Confirm the crate (`packslip = "X.Y.Z"`) and npm's `latest` dist-tag:

   ```sh
   cargo search packslip --limit 1
   npm view packslip dist-tags
   ```

6. Confirm that the Go proxy serves the version and that the release, Go,
   and major tags share a commit:

   ```sh
   curl -fsS https://proxy.golang.org/github.com/jdx/packslip/go/@v/v$v.info
   for tag in v$v go/v$v v${v%%.*}; do
     echo "$tag $(gh api repos/jdx/packslip/commits/$tag --jq .sha)"
   done
   ```

7. Confirm that the image runs and is attested, and compare its tags.
   `X.Y.Z` is always pushed; `X.Y` and `X` move only if no newer stable
   release of that major is published, and `latest` only if none is newer
   at all.

   ```sh
   docker run --rm ghcr.io/jdx/packslip:$v version
   gh attestation verify oci://ghcr.io/jdx/packslip:$v --repo jdx/packslip
   for tag in $v ${v%.*} ${v%%.*} latest; do
     echo "$tag $(docker buildx imagetools inspect ghcr.io/jdx/packslip:$tag --format '{{.Manifest.Digest}}')"
   done
   ```

8. If distribution publishing is on, confirm the `Distro source packages / ...` and
   `Package repositories / ...` jobs, which submit only for the newest stable
   release, and
   [the PPA's builds](https://launchpad.net/~jdxcode/+archive/ubuntu/packslip/+builds):
   Launchpad can accept an upload without building and publishing both
   architectures. Test the APT and RPM setup in
   [Install packslip](https://packslip.dev/docs/install/) on a native machine.

9. Confirm that the release was merged back, and that no release pull request
   is open. The first command prints `ahead` or `identical`:

   ```sh
   gh api repos/jdx/packslip/compare/v$v...main --jq .status
   gh pr list -R jdx/packslip --label release --state open
   ```

10. Confirm that `site.yml` deployed packslip.dev and the
    [CLI reference](https://packslip.dev/cli/):

    ```sh
    gh run list -R jdx/packslip --workflow site.yml --branch main --limit 1
    ```

## Withdraw a release or mark a security fix

`packslip-releases.yml` rebuilds packslip.dev's signed list from scratch on
every run, from two files in `.github/packslip/` read from `main` whatever ref
triggered it.
Each line names a release by tag or bundle URL; blank lines and `#` comments
are ignored.

- `yanked`: `TAG=REASON`, such as `v1.2.3=Incorrect Linux archive`. The
  release stays listed as `yanked` with the reason, and consumers never
  select it. `packslip install` warns users who still have it installed the
  next time they run it for packslip.dev; mise does not warn.
- `security`: `TAG`, such as `v1.2.4`, with the reason in a comment above;
  add it once the fix's release is published. The listed `security: true` lets
  consumers shorten their minimum release age.

1. Add the line in a pull request typed other than `fix` or `feat`, such as
   `ci: withdraw v1.2.3 from the packslip.dev list`, so the
   [daily schedule](#daily-schedule) does not start a release for it.
2. Merge it, which runs `packslip-releases.yml`; the weekly run and later
   releases keep the entry:

   ```sh
   gh run list -R jdx/packslip --workflow packslip-releases.yml --limit 1
   ```

3. Check the list:

   ```sh
   curl -fsSL https://packslip.dev/.well-known/packslip.json -o packslip.json
   packslip verify packslip.json \
     --identity-prefix https://github.com/jdx/packslip/ \
     --issuer https://token.actions.githubusercontent.com \
     --pin ps1_mcx64bcghek2t4vljgb3lho3ti --json |
     jq '.predicate.releases[] | select(.status == "yanked" or .security)'
   ```

Remove a line the same way to undo it. A dispatch
(`gh workflow run packslip-releases.yml -R jdx/packslip`) takes no withdrawal
inputs; it re-signs the list as it stands.

Keep withdrawn releases' bundles in R2: a line for a tag with no bundle fails
the run with `is not among the --release entries`. A missing `yanked` or
`security` file also fails it, so deleting one cannot silently restore every
withdrawn release.

Only the packslip.dev list changes, and with it packslip.sh's latest script.
The GitHub release, crates.io version, R2 files, npm `latest`, container
tags, Go module version, and APT and RPM repositories stay. Elsewhere, run
`cargo yank packslip --version X.Y.Z` and
`npm deprecate packslip@X.Y.Z "<reason>"` from your own accounts, or add a
`retract` directive to `go/go.mod` for the next release.

## Publish another version

communique takes the next version from the commits since the last release
([What counts toward a release](#what-counts-toward-a-release)). To publish
another one, start that release from your own clone, with
`communique` 1.19 or newer and a `GITHUB_TOKEN` that can push and open pull
requests. This is the one case where you choose the version yourself:

```sh
export COMMUNIQUE_VERSION=X.Y.Z
communique release start --version-command '
  set -e
  sed -i "0,/^version = .*/s//version = \"$COMMUNIQUE_VERSION\"/" Cargo.toml
  cargo update --workspace --quiet
  communique changelog write "$COMMUNIQUE_VERSION" >"$COMMUNIQUE_NOTES_FILE"
  scripts/prepare-release.sh
  echo "$COMMUNIQUE_VERSION" >"$COMMUNIQUE_VERSION_FILE"'
gh workflow run release-plz.yml -R jdx/packslip -f branch=release/$COMMUNIQUE_VERSION
```

Add `--dry-run` to the second command to see the changes first. `sed -i` as
written here needs GNU sed.

## Major versions

communique makes a major version when a commit since the last release changes a
packaged file and has `!` in its title or a `BREAKING CHANGE:` footer. CI's `semver` job compares the Rust API of a pull request with
`main` and fails if the title does not allow the change; after changing the
title, repeat that job. Before a release, it compares the release with the
newest version on crates.io. It sees only the Rust API, so mark breaking CLI
or action changes with `!`; the two share one version, so a break in either
makes a major release of both. The release format stays at version 1.

For the first release of a new major, such as 2.0.0:

1. Reject the release if it is waiting already, until the next step is done.
2. Before the release starts, give the Go module its `/v2` path in one pull
   request. Otherwise the proxy rejects the `go/v2.0.0` tag that
   the release creates regardless, with
   `module contains a go.mod file, so module path must match major version`.
   1. Change the first line of `go/go.mod` to
      `module github.com/jdx/packslip/go/v2`.
   2. Update every other file that
      `git grep -l 'github.com/jdx/packslip/go' -- ':!content/spec.md' ':!CHANGELOG.md'`
      prints: imports, `go get` commands, the path in
      `docs/spec/packslip.md`, and the proxy URL in step 6 of
      [Check a release](#check-a-release).
   3. Run `mise run render` to regenerate `content/spec.md`.

   The tag prefix stays `go/`; Go users import
   `github.com/jdx/packslip/go/v2` for 2.x.
3. Let the release ship, replacing the one from step 1 if there was one. It
   creates `v2` at the release commit;
   workflows pinned to `@v1` get no updates until they move.
4. Only once `v2` exists, move the `@v1` action examples and SECURITY.md's
   supported versions to it, because `site.yml` deploys every merge. List
   the lines with:

   ```sh
   git grep -nE 'jdx/packslip(/releases)?@v1([^.0-9]|$)|1\.x' -- ':!CHANGELOG.md'
   ```

## Go-only and npm-only releases

A change to `go/`, `packages/`, or `verifier/` alone waits for the next
release ([What counts toward a release](#what-counts-toward-a-release)). To
ship it sooner:

1. Merge a pull request that also changes a packaged file: the Go or npm
   pull request itself, or a later one, such as a `README.md` line
   documenting it.
2. Title it with the user-visible change, such as `fix(go): ...` or
   `fix(npm): ...`; the title becomes the changelog line, and Communiqué
   reads the description.
3. Let the release ship. It creates `go/vX.Y.Z` and publishes the npm
   package.

Also:

- Never create a `go/v*` tag by hand: the release fails when `go/vX.Y.Z`
  exists at another commit.
- Only `release-plz.yml` publishes npm versions; the package disallows tokens.
- Projects that copy `verifier/packslip-verify.mjs` from a release tag, not
  a commit, get changes only with the next release, so ship verifier
  security fixes in a release.

## Backfill an earlier release

To publish at packslip.dev a release from before packslip.dev hosted
packslip:

```sh
gh workflow run release.yml -R jdx/packslip -f backfill-tag=vX.Y.Z
```

The `backfill` job signs a bundle as packslip.dev for the release's GitHub
assets and copies both there; `backfill-list` rebuilds the list. The job waits
for a confirmation at the release site, which can't say what it publishes, so
check the run's input first. It runs from
the workflow that signs new releases, so consumers see one signer.

## Recover a failed release

- Never move a version tag, and never start the same version from another
  commit once its crate is on crates.io.
- Nothing is public before the crate. Until then, a release can be
  [replaced](#start-replace-or-hold-a-release).
- Repeat the failed jobs of a run rather than all of them. What is published
  already is checked and not published again:

  ```sh
  run=$(gh run list -R jdx/packslip --workflow release-plz.yml --limit 1 --json databaseId --jq '.[0].databaseId')
  gh run view "$run" -R jdx/packslip --log-failed
  gh run rerun "$run" -R jdx/packslip --failed
  ```

  If the confirmation is older than a day, the run asks for another one.
- A run that waits for its confirmation holds back later ones. Reject it to
  let them through.

### Building or testing failed

If a failure was temporary, repeat the failed jobs. Otherwise fix it on `main`
and [replace the release](#start-replace-or-hold-a-release).

If the branch moved during the run, the job `Pin the files` or `plan` fails. If
the release was replaced, its new run is the one that counts. If somebody
pushed another commit, no run accepts the branch anymore:
[remove the commit](#remove-a-commit-from-a-release-branch).

To start a new run for a branch:

```sh
gh workflow run release-plz.yml -R jdx/packslip -f branch=release/X.Y.Z
```

A new run reuses the files that an earlier one built, as long as GitHub has
them: 35 days. After that, replace the release.

### Signing or publishing failed

`scripts/release-candidate.py` prints `release rejected:` and one of:

| Error | Cause | Recovery |
| --- | --- | --- |
| `the release files differ from the committed digests` | The artifact is not what was built | Replace the release |
| `the release files were not built by the publishing workflow on main` | The digest map names another run | Replace the release |
| `release/X.Y.Z is now at ...` | Something was pushed to the branch after the confirmation | [Remove it](#remove-a-commit-from-a-release-branch), then repeat the failed jobs |
| `there is no draft for this release` | The draft was deleted | Repeat all jobs |
| `release asset inventory mismatch` | A file of the draft was added or deleted | Repeat all jobs |
| `release asset digest mismatch` and a file name | A file of the draft was replaced | Repeat all jobs |
| `version tag already exists without its release` | Somebody made the tag by hand | Delete the tag, then repeat the failed jobs |

Repeating all jobs signs the files again and fills the draft again. It works
until the version tag exists, also when the crate is out: the run compares it
with the one that it tested.

If publishing stops after the crate, `start-release.yml` refuses to replace
the release, because crates.io never takes a version twice. The ref
`refs/communique/publishing/X.Y.Z` marks this, and the run deletes it once the
tag exists. If you have to give up on that version, close the pull request,
delete the ref, and [publish another version](#publish-another-version).

### Remove a commit from a release branch

A release branch has only communique's commit and the one with the digests. With
anything else on it, a release that isn't tagged yet is refused. As long as the
crate isn't on crates.io, [replace the release](#start-replace-or-hold-a-release).

After that, move the branch back to the commit that was confirmed, which the
release site and the error message name. This is the only reason to force-push
a release branch. `UNWANTED` is the commit that it's at now:

```sh
git fetch origin
git push --force-with-lease=release/X.Y.Z:UNWANTED origin CONFIRMED:refs/heads/release/X.Y.Z
```

### The Go or major tag is missing

Both follow the published release in the same job. Repeat the failed jobs. The
job leaves a major tag alone if it names a newer release, and fails if a tag
names this version at another commit.

To move the major tag yourself, use a login that bypasses the `protect-tags`
ruleset or its exclusion for `v1`:

```sh
commit=$(gh api repos/jdx/packslip/commits/vX.Y.Z --jq .sha)
gh api -X PATCH repos/jdx/packslip/git/refs/tags/v1 -f sha="$commit" -F force=true
```

### A job after publishing failed

Repeat the failed jobs; each is safe to repeat:

- `Container image`, `Distro source packages`, and `Package repositories` ask
  GitHub for the published stable versions just before writing. They never
  trust GitHub's mutable latest flag. Repeating the image of an older version
  restores its `X.Y.Z` image without moving the aliases back; a distribution
  job for a tag that is no longer the newest publishes nothing.
- `npm` never publishes twice or moves `latest` backwards.
- `Release list` rebuilds the list from the bundles in R2.

To run a distribution workflow alone, dispatch it for a published stable tag:

```sh
gh workflow run package-repositories.yml -R jdx/packslip -f tag=vX.Y.Z
gh workflow run distro-source.yml -R jdx/packslip -f tag=vX.Y.Z
```

### The release was not merged back

The release is out, but the next one can't start before `main` contains it. If
the job `Merge back` stopped waiting for checks, repeat it. If the pull request
has a conflict, resolve it with a merge on the release branch:

```sh
git fetch origin
git switch release/X.Y.Z
git merge origin/main
git push origin release/X.Y.Z
gh workflow run release-plz.yml -R jdx/packslip -f branch=release/X.Y.Z
```

As the version tag exists, that run publishes nothing. It tests the branch and
merges it back. Keep the release's `action/release.json`.

### Correct the release notes

Write `notes.md` and run
`gh release edit vX.Y.Z -R jdx/packslip --notes-file notes.md`.

### Fixed-in comments are missing

`comment-release-fixes` skips issues and discussions it already commented on
for the tag. Dispatch the standalone workflow; it defaults to a dry run, so
read that log before the second command:

```sh
gh workflow run comment-release-fixes.yml -R jdx/packslip -f tag=vX.Y.Z
gh workflow run comment-release-fixes.yml -R jdx/packslip -f tag=vX.Y.Z -f dry_run=false
```

## Maintainer setup

### Repository settings

- **Branch protection on `main`** requires `final` for non-admins.
- **Merge commits** are allowed, because a release is merged back with one.
  Everything else is squashed.
- **The `protect-tags` ruleset** (ID 24686022) lets only its bypass roles
  create, move, or delete tags other than `refs/tags/v1` and
  `refs/tags/go/v*`.
- **The `release` environment** accepts only `main`, and administrators can't
  bypass it. Its custom protection rule is the App of the release site, so its
  jobs wait for a confirmation there. Every job that signs or publishes a
  release names it, apart from those in the next entry.
- **The `package-repositories`, `ppa-publishing`, and `copr-publishing`
  environments** limit the APT and RPM, PPA, and COPR publishing jobs to
  `main` and `v*` tags but do not yet hold all of their credentials
  ([Confine the package credentials](#confine-the-package-credentials)). A
  release runs these jobs only after a confirmed release is public. They don't
  wait at the release site themselves, because the weekly refresh of the APT
  metadata uses them too.

### Secrets and variables

Each entry is a repository secret unless marked (variable) or (environment
secret).

- **`RELEASE_PLZ_TOKEN`**: fine-grained, with contents, pull-request, and
  workflows write, so the workflows' pushes, tags, and pull requests start
  later workflows. A release uses it to push its branch, publish, and merge
  back. `dependency-updates.yml` needs the last one to update
  actions.
  Its account must bypass `protect-tags`, since publishing a release creates
  `vX.Y.Z` with it.
- **`ANTHROPIC_FEDERATION_RULE_ID`, `ANTHROPIC_ORGANIZATION_ID`** (variables):
  sign in to Claude through GitHub OIDC for Communiqué's release notes and the
  review of a release. The rule accepts only `release-plz.yml` on `main`.
  Without notes, a release is not published.
- **`CERTIFICATES_P12`, `CERTIFICATES_P12_PASS`**: the base64 Developer ID
  Application certificate and export password the other jdx.dev CLIs use;
  macOS signing fails without them. This is the
  one signing key used before a confirmation: the digests of the signed files
  are part of the commit that is confirmed.
- **`APPLE_API_KEY_P8`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID`**: a base64
  App Store Connect API key and its key and issuer IDs. Without all three,
  the release fails with "Notarization credentials missing" rather than ship an
  unnotarized binary.
- **`CLOUDFLARE_ACCESS_KEY_ID`, `CLOUDFLARE_SECRET_ACCESS_KEY`**: S3
  credentials from an R2 token scoped to the `jdx-releases` bucket alone;
  `release-plz.yml`, `packslip-releases.yml`, and `package-repositories.yml`
  write under `packslip/` with them.
- **`CLOUDFLARE_TOKEN`**: account `Workers Scripts:Edit` and `jdx-releases`
  read access, for `site.yml`'s Worker deploys. It has no zone access,
  because the custom domains were attached by hand.
- **`PACKSLIP_GPG_KEY`** (environment secret, in both `package-repositories`
  and `ppa-publishing`) and **`PACKSLIP_GPG_FINGERPRINT`** (variable): the
  dedicated package signing key and its full 40-character fingerprint. The
  key signs the APT and RPM repositories and the Debian source upload, so
  Launchpad must accept it.
- **`COPR_API_LOGIN`, `COPR_API_TOKEN`**: COPR build submission credentials.
- **`PPA_NAME`, `PPA_DISTRIBUTION`, `PPA_REVISION`** (variables): default
  `ppa:jdxcode/packslip`, Ubuntu series `resolute`, and `1`. Increment the
  revision to rebuild the source package for the same upstream version.
- **`COPR_OWNER`, `COPR_PROJECT`, `COPR_CHROOTS`** (variables): default
  `jdxcode`, `packslip`, and the chroots `fedora-44-x86_64 fedora-44-aarch64`.
- **`DISTRO_SOURCE_ENABLED=true`** (variable): enables a release's PPA and
  COPR source uploads.
- **`PACKAGE_REPOSITORIES_ENABLED=true`** (variable): enables a release's
  APT and RPM publication and the weekly refresh.

Before enabling either, configure and verify both native architectures; the
first eligible release must contain the complete installer and packaging
recipes.

### Confine the package credentials

Any workflow in jdx/packslip can read a repository secret, on any branch.
`PACKSLIP_GPG_KEY` therefore belongs only in the `package-repositories` and
`ppa-publishing` environments, which accept `main` and `v*` tags. If
`gh secret list -R jdx/packslip` shows it as a repository secret too, first
confirm that both environments have it. Then delete the repository secret and
check that signing still works:

```sh
gh secret delete PACKSLIP_GPG_KEY -R jdx/packslip
gh workflow run package-repositories.yml -R jdx/packslip -f tag=vX.Y.Z
```

`release-plz.yml` must keep passing the key by name, and the called workflows must
keep declaring it, although `release-plz.yml` itself can't read it. The job that
names the environment then receives the environment's value. If the caller
stops passing it, the run fails, because the called workflows declare it as
required. If the declaration is gone too, or the environment has no value, the
key is
[empty in the called workflow](https://docs.github.com/en/actions/how-tos/reuse-automations/reuse-workflows),
without an error.

`COPR_API_LOGIN` and `COPR_API_TOKEN` are still repository secrets. To confine
them to `copr-publishing`, leave the workflows as they are and:

1. Add both to the environment and confirm with
   `gh secret list -R jdx/packslip --env copr-publishing`. From then on, the
   environment's values take precedence.
2. Increment `PPA_REVISION`, because Launchpad rejects a repeated source
   version by email after `dput` succeeds. Then dispatch `distro-source.yml`
   for the latest stable tag and confirm that COPR still builds.
3. Delete the repository secrets:

   ```sh
   for name in COPR_API_LOGIN COPR_API_TOKEN; do
     gh secret delete "$name" -R jdx/packslip
   done
   ```

The `CLOUDFLARE_*` secrets stay repository secrets, because
`packslip-releases.yml` and `package-repositories.yml` also use them on a
schedule, without a confirmation. `RELEASE_PLZ_TOKEN` stays one, because
`start-release.yml` pushes the release branch with it before anything can be
confirmed. The `APPLE_API_*` secrets are used only in the `release`
environment and can move there.

### crates.io

Publication stores no credential: a crates.io Trusted Publisher is
registered for repository `jdx/packslip`, workflow `release-plz.yml`, and
environment `release`. The `Publish` job mints a short-lived token through
OIDC with `rust-lang/crates-io-auth-action`. It publishes only the root Cargo
crate, with the bytes that an earlier job without a token compiled.

Trusted Publishing cannot create a crate, so 0.2.0 was published by hand from
its tag, and that API token was revoked right afterward.

### npm package

`packages/packslip/` holds the `packslip` npm package; its `package.json`
keeps the placeholder version `0.0.0`. Once the GitHub release is public, the
`npm` job of `release-plz.yml` publishes it through npm
[trusted publishing](https://docs.npmjs.com/trusted-publishers) (OIDC), so no
npm token is stored. An earlier job, which can't publish, sets the version with
`npm version`, builds, tests, and packs it. A rerun skips a version already on npm. A release older
than `latest` goes under the `backport` dist-tag, so `latest` never moves
backwards.

npm configures trusted publishing only for an existing package, and a new
configuration must publish within two days:

1. Publish the placeholder once from your machine, with your npm login and
   2FA; the first real release supersedes it:

   ```sh
   cd packages/packslip
   npm ci && npm run build && npm publish --access public --provenance=false
   ```

2. On npmjs.com, under the package's **Settings**, **Trusted publisher**,
   choose GitHub Actions, organization `jdx`, repository `packslip`, workflow
   filename `release-plz.yml`, environment `release`, and `npm publish`
   allowed. npm does not validate these. It checks the top-level workflow, not
   one that it calls.
3. Publish a release within two days, or delete the expired
   configuration and add it again.
4. After the first release, set **Publishing access** to "Require two-factor
   authentication and disallow tokens".

### PPA and COPR publication

1. Create the Launchpad PPA, with both architectures enabled, and the COPR
   project, using the defaults in [Secrets and variables](#secrets-and-variables).
2. Register `PACKSLIP_GPG_KEY` with Launchpad. COPR signs its repository
   packages itself.
3. Set the secrets and variables, and
   [confine the package credentials](#confine-the-package-credentials).
4. Dispatch `distro-source.yml` for a published tag
   ([A job after publishing failed](#a-job-after-publishing-failed)).

`distro-source.yml` hands its publication jobs credentials only after it
prepares the source packages offline. It versions the Debian source
`X.Y.Z-0ppa<PPA_REVISION>~<series>`. Its COPR job waits for both
architecture builds; the PPA upload does not, so check those builds as in
step 8 of [Check a release](#check-a-release).

The user docs mention neither repository. Before announcing one, install its
package on a clean native machine, confirm `packslip install --help`, and run
the checks in
[Check a tool's handoff](https://packslip.dev/docs/compatibility/#check-a-tools-handoff).

### APT and RPM repositories

`package-repositories.yml` publishes signed APT and RPM repositories for Linux
x64 and ARM64, which the packslip.dev Worker serves at `/apt/`, `/rpm/`, and
`/gpg-key.pub`. Pull request validation never receives the production key;
CI signs with an ephemeral one.

APT indices and payloads have content-addressed names, and older objects are
kept, so clients on an earlier authenticated index can finish downloading;
the signed `InRelease` is published last. APT metadata is valid for fourteen
days; a weekly run (Mondays, 08:15 UTC) re-signs it for the latest release.

### Rotate the repository key

The key, fingerprint `2A355C7DF63A62A5851534C583B336958530A3D2`, expires on
October 2, 2028. Every publication exports the key `PACKSLIP_GPG_FINGERPRINT`
names to `/gpg-key.pub` in R2, replacing the previous file; the Worker serves
the site's `static/gpg-key.pub` only when R2 has none.

1. Create the replacement key well before the current one expires.
2. Export it to a separate file and merge it. The site serves it from static
   assets at `https://packslip.dev/gpg-key-<new-fingerprint>.pub`, a path the
   Worker does not route:

   ```sh
   gpg --armor --export <new-fingerprint> > static/gpg-key-<new-fingerprint>.pub
   ```

3. In [Install packslip](https://packslip.dev/docs/install/)
   (`content/docs/install.md`), publish the new key's URL and fingerprint,
   and tell repository users to trust it beside the current key: APT users
   add it to the keyring their `signed-by` option names, and RPM users run
   `rpm --import`. Test those commands on native machines first.
4. Give users time to add it; publications sign with the current key until
   the switch.
5. Switch: update `PACKSLIP_GPG_KEY` in both environments and
   `PACKSLIP_GPG_FINGERPRINT`, register the new key with Launchpad, and
   replace `static/gpg-key.pub`. Then dispatch `package-repositories.yml` for the latest stable tag, which
   re-signs both repositories and replaces `/gpg-key.pub`.
6. Make the install page name only the new key at `/gpg-key.pub`, and delete
   the separate file.

## Reference

### How a release works

```text
main               A --- B --- C --- M
                    \               /
release/X.Y.Z        R --- P -------'
```

`R` is communique's release commit, and `P` adds the digests of the files that
were built from `R`. `P` is confirmed, tagged, and merged back.

**The release commit.** `start-release.yml` runs
`communique release start`. It takes the newest commit on `main` whose `final`
passed, bumps `Cargo.toml` and `Cargo.lock`, and writes the `CHANGELOG.md`
section. `scripts/prepare-release.sh` then deletes `action/release.json` and
runs `mise run render`, so the CLI reference matches the release. The result is
pushed as `release/X.Y.Z` with a pull request labeled `release`.

**The files.** `release-plz.yml` then runs on `main` for that branch:

1. `Build` (`build-release.yml`) builds the five [platforms](#platforms) from
   `R` and signs the macOS executable. It generates the CLI resources (usage
   spec, man page, and bash, zsh, fish, and PowerShell completions) and
   `install.sh` and `install.ps1`, which embed every executable's SHA-256.
   That makes 18 files. This job has no permission to attest or publish.
2. `Pin the files` commits the digest map, `action/release.json`, with each
   file's SHA-256 and size, the commit `R`, and the run ID. The Cargo package
   excludes it.
3. `plan` tells the release site that this run publishes `P`. Every later job
   uses this exact commit.
4. `Test` runs all of CI on `P`. `Crate` and `npm package` pack both packages
   in jobs without credentials, and record their digests. `Release notes` and
   `Review` show their results at the release site.

**The confirmation.** `Sign` waits in the environment `release`. From here on,
each job checks the files against the digest map in the confirmed commit:

1. `Sign` (`release.yml`) notarizes the macOS executable, which does not change
   it, and attests the 18 files. The release's own binary signs the bundle as
   project `packslip.dev`. All 19 files go into a draft release.
2. `Publish` checks that the branch and the draft are unchanged, and verifies
   the attestations. Then it publishes the crate, copies the files and the
   bundle to R2, and publishes the draft with its notes. That creates the tag
   `vX.Y.Z`. The release becomes GitHub's latest only if no newer stable one
   exists.
3. The same job creates `go/vX.Y.Z` at that commit. A module in a subdirectory
   needs the `go/` prefix, and the Go module proxy serves it from that tag. It
   also moves or creates the major tag (`v1` for 1.x). Before 1.0.0, `v1`
   briefly pointed at 0.x; `v0` stays at 0.3.1, so workflows pinned to `@v0`
   keep working without updates.

These jobs follow a published release:

- `Release list` publishes the signed release list at
  `https://packslip.dev/.well-known/packslip.json` through
  `packslip-releases.yml`.
- `Container image` and `npm` publish the [container image](#container-image)
  and the [npm package](#npm-package).
- `Distro source packages` and `Package repositories`, when enabled, publish
  PPA and COPR source packages and the signed APT and RPM repositories.
- `Comment on fixed issues` comments on each closed issue or discussion that a
  released pull request names with a closing keyword.
- `Merge back` waits for `final` on the release pull request and merges it into
  `main` with a merge commit. Only the tested commit is merged.

**Who signs.** `release.yml` signs releases, and `packslip-releases.yml` signs
the release list. Installers remember these file names, so never rename them or
sign elsewhere. Both run on `main`, so certificates and attestations end in or
name `refs/heads/main`.

**Warning:** The attestations name the commit of `main` that the workflow came
from, not the release commit. The bundle and the digest map name `R`, the
commit that was built. A consumer that requires an attestation for the tag does
not accept packslip's.

Up to 1.13.0, `release.yml` built and attested the files on the branch
`release-plz`, and signed the bundle on the version tag. Those releases have a
digest map with `schema` 1, and newer ones `schema` 2.

**The action's CLI.** The actions default to the CLI version in
`Cargo.toml`, and each released action commit carries the digest map.
`scripts/install-packslip.sh` checks the downloaded archive against the map,
then requires the `release.yml` signer workflow, the branch that the map's
schema stands for, and GitHub-hosted runners in its provenance.
Without the map it stops with
`the action checkout has no release digest map; use a published action commit`.
The `packslip-version` input bypasses the map with a warning, leaving only
repository provenance and any `packslip-sha256` checked.

### What counts toward a release

Only commits that change a file in the Cargo package decide whether there is a
release and which version it gets: `!` or a `BREAKING CHANGE:` footer raises
the major version, `feat` the minor one, and anything else the patch version.
The changelog and the release notes cover the other commits too. The `exclude` list in `Cargo.toml` leaves out:

- The site: `content/`, `data/`, `layouts/`, `static/`, `hugo.toml`, and
  `assets/`.
- The Workers: `cloudflare/` and `wrangler.jsonc`.
- The Go module, the npm package, and the committable verifier: `go/`,
  `packages/`, and `verifier/`.
- Release files: `.github/`, `action/release.json`, `CHANGELOG.md`,
  `RELEASING.md`, and `communique.toml`.
- Contributor and agent files: `CONTRIBUTING.md`, `AGENTS.md`, `CLAUDE.md`,
  `.agents/`, `.claude/`, `.codex/`, and `.entire/`.

`action.yml`, `releases/action.yml`, `scripts/`, `mise.toml`, and `mise.lock`
are packaged, so changes to them count. Give
action changes conventional-commit titles, such as `fix(action): ...` or
`feat(action): ...`.

### The packslip.dev and packslip.sh Workers

`site.yml` deploys both Workers on every push to `main`, packslip.sh in a
separate job.

The `packslip-dev` Worker serves packslip.dev.
[`wrangler.jsonc`](wrangler.jsonc) routes `/v*`,
`/.well-known/packslip.json`, `/apt/*`, `/rpm/*`, and `/gpg-key.pub` to it
ahead of the static assets (`run_worker_first`), and
[`cloudflare/worker.js`](cloudflare/worker.js) reads `<tool>/<tag>/<file>`
from the `jdx-releases` R2 bucket, the layout the upload steps write. It
matches only tags starting with `v` and the list at the bare host. The list is valid for 30 days;
`packslip-releases.yml` re-signs it every Monday at 06:00 UTC.

The `packslip-sh` Worker, configured in `cloudflare/installer/`, serves
packslip.sh's install scripts from the release files in R2
([Install packslip](https://packslip.dev/docs/install/) lists the URLs). The
packslip.dev list sets no `latest`, so packslip.sh serves the highest listed
release that is neither yanked nor a prerelease, once the list names it. Each
Cloudflare data center caches versioned scripts for a year and the latest
script for five minutes; cached downloads skip R2, but every request runs the
Worker. The `packslip.sh` zone, in the same Cloudflare account as
`jdx-releases`, was set up once by hand with Always Use HTTPS on, and the
Worker also redirects plain HTTP to HTTPS.

### Container image

The `Container image` job builds `ghcr.io/jdx/packslip` for linux/amd64 and
linux/arm64 with `container/build.sh` from the release's executables,
checked against the digest map and provenance before anything runs, and
attests it. CI's `image` job builds it the same way from the latest release,
runs it, and copies the executable into a Debian slim image, testing
`container/` changes before a release depends on them. The first release
that pushes the image creates the GHCR package; if GitHub made it private,
make it public once in its settings.

### Platforms

| Asset | Target | Runner |
| --- | --- | --- |
| `linux-x64` | `x86_64-unknown-linux-musl` | `ubuntu-latest` |
| `linux-arm64` | `aarch64-unknown-linux-musl` | `ubuntu-24.04-arm` |
| `darwin-arm64` | `aarch64-apple-darwin` | `macos-latest` |
| `windows-x64` | `x86_64-pc-windows-msvc` | `windows-latest` |
| `windows-arm64` | `aarch64-pc-windows-msvc` | `windows-11-arm` |

Each platform ships as an archive (`.tar.xz`, or `.zip` on Windows) and as the
bare executable (`packslip-vX.Y.Z-<asset>`, `.exe` on Windows) that the
install scripts download.

There is no `darwin-x64`: Rosetta 2 does not run arm64 code on Intel, and a
second notarized artifact is not worth it for a shrinking set of machines.
On an Intel macOS runner, the action's install step:

- works with the `packslip-path` input;
- with only `packslip-version`, prints build instructions and fails;
- with neither, exits with code 4 and no message, because the digest map has
  no `darwin-x64` entry.

Windows arm64 builds on a native runner, because `aws-lc-sys` (rustls'
crypto) compiles C and assembly for the host.
`.cargo/config.toml` sets `+crt-static` for MSVC targets, so both Windows
builds link the C runtime statically, and packslip's own release bundle lists
only the system library `combase.dll` in `requires.libs` for the Windows
files.

**Warning:** A `RUSTFLAGS` variable in the build job would replace
`+crt-static` and bring back the `vcruntime140.dll` dependency.

### macOS signing and notarization

The macOS binary is signed with the
`Developer ID Application: Jeffrey Dickey (4993Y37DX6)` certificate using
`--options runtime --timestamp`, which notarization requires. After the
confirmation, it is submitted to `notarytool`. The job fails unless the status is `Accepted`, because
`--wait` alone can return zero on an `Invalid` submission. `stapler` cannot
write into a bare Mach-O, so nothing is stapled; Gatekeeper looks the ticket
up online, and a browser download is not held behind the "cannot be
verified" dialog.
