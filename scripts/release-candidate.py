#!/usr/bin/env python3
"""Pin, stage and publish the exact files of a release, without rebuilding them.

A release branch has two commits. `communique release start` makes the first,
and the files are built from it. The second only adds action/release.json with
the digests of those files, so that an action pinned to the release checks the
CLI it downloads. The second is the one that is confirmed and tagged.
"""

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import tomllib

REPO = "jdx/packslip"
LOCK = Path("action/release.json")
# The workflow that signs. Installers pin it, so its name must not change.
SIGNER = f"{REPO}/.github/workflows/release.yml"
# The workflow that a release runs in. It calls the one above.
PUBLISHER = ".github/workflows/release-plz.yml"
BUNDLE = "packslip.sigstore.json"
SEMVER = r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"


def run(*args):
    return subprocess.check_output(args, text=True).strip()


def api(path, *args):
    return json.loads(run("gh", "api", f"repos/{REPO}/{path}", *args))


def version():
    with open("Cargo.toml", "rb") as file:
        value = tomllib.load(file)["package"]["version"]
    if not re.fullmatch(SEMVER, value):
        raise ValueError("unsupported release version")
    return value


def names(value):
    result = {"packslip.usage.kdl", "packslip.1", "install.sh", "install.ps1"}
    result.update(f"packslip.{shell}" for shell in ("bash", "zsh", "fish", "powershell"))
    for target in ("linux-x64", "linux-arm64", "darwin-arm64", "windows-x64", "windows-arm64"):
        base = f"packslip-v{value}-{target}"
        result.add(base + (".zip" if target.startswith("windows") else ".tar.xz"))
        result.add(base + (".exe" if target.startswith("windows") else ""))
    return result


def validate(data, value):
    if set(data) != {"schema", "version", "source_commit", "run_id", "assets"}:
        raise ValueError("unexpected release metadata fields")
    # Schema 1 is the same map from a release that was built and signed on the
    # branch release-plz. scripts/install-packslip.sh still reads both.
    if type(data["schema"]) is not int or data["schema"] != 2 or data["version"] != value:
        raise ValueError("release metadata schema/version mismatch")
    if not re.fullmatch(r"[0-9a-f]{40}", data["source_commit"]):
        raise ValueError("invalid source commit")
    if type(data["run_id"]) is not int or data["run_id"] <= 0:
        raise ValueError("invalid run ID")
    if set(data["assets"]) != names(value):
        raise ValueError("a release must contain exactly the 18 release files")
    for name, asset in data["assets"].items():
        if set(asset) != {"sha256", "size"} or not re.fullmatch(r"[0-9a-f]{64}", asset["sha256"]):
            raise ValueError(f"invalid digest for {name}")
        if type(asset["size"]) is not int or asset["size"] <= 0:
            raise ValueError(f"invalid size for {name}")
    return data


def load():
    # Reject duplicate keys, not merely the value kept by json.loads.
    def unique(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError(f"duplicate metadata key: {key}")
            result[key] = value
        return result

    return validate(json.loads(LOCK.read_text(), object_pairs_hook=unique), version())


def head():
    return run("git", "rev-parse", "HEAD")


def check_tree(data):
    """The checkout is the build source plus the digest map, and nothing else."""
    source = data["source_commit"]
    if run("git", "rev-parse", "HEAD^@").splitlines() != [source]:
        raise ValueError("the release commit must directly follow the commit that was built")
    if run("git", "diff", "--name-only", source, "HEAD").splitlines() != [str(LOCK)]:
        raise ValueError("build source and release must differ ONLY in action/release.json")
    if run("git", "status", "--porcelain", "--untracked-files=no"):
        raise ValueError("release checkout has tracked modifications")


def pinned():
    data = load()
    check_tree(data)
    return data


def files(directory, value, subset=None):
    paths = {file.name: file for file in Path(directory).iterdir()}
    if set(paths) != (names(value) if subset is None else subset):
        raise ValueError("local release files do not match the required asset inventory")
    result = {}
    for name, file in sorted(paths.items()):
        if file.is_symlink() or not file.is_file() or file.stat().st_size <= 0:
            raise ValueError(f"invalid release file: {name}")
        with file.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        result[name] = {"sha256": digest, "size": file.stat().st_size}
    return result


def check_files(data, directory):
    if files(directory, data["version"]) != data["assets"]:
        raise ValueError("the release files differ from the committed digests")


def output(**values):
    lines = "".join(f"{name.replace('_', '-')}={value}\n" for name, value in values.items())
    if os.environ.get("GITHUB_OUTPUT"):
        with open(os.environ["GITHUB_OUTPUT"], "a") as file:
            file.write(lines)
    print(lines, end="")


def pin(directory):
    """Write the digest map into a checkout of the commit that was built."""
    value = version()
    if LOCK.exists():
        raise ValueError("this commit has a digest map already")
    data = validate({"schema": 2, "version": value, "source_commit": head(),
                     "run_id": int(os.environ["GITHUB_RUN_ID"]), "assets": files(directory, value)}, value)
    LOCK.parent.mkdir(exist_ok=True)
    LOCK.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")


def check_run(data):
    """The files come from a run of the publishing workflow on main."""
    item = api(f"actions/runs/{data['run_id']}")
    workflow = api(f"actions/workflows/{item['workflow_id']}")
    if (item["event"] != "workflow_dispatch" or item["head_branch"] != "main"
            or item["head_repository"]["full_name"] != REPO or workflow["path"] != PUBLISHER):
        raise ValueError("the release files were not built by the publishing workflow on main")


def releases():
    pages = json.loads(run("gh", "api", "--paginate", "--slurp", f"repos/{REPO}/releases?per_page=100"))
    return [item for page in pages for item in page]


def release(value):
    matches = [item for item in releases() if item["tag_name"] == f"v{value}"]
    if len(matches) > 1:
        raise ValueError("multiple releases for this version")
    return matches[0] if matches else None


def freshness(tag):
    if not re.fullmatch("v" + SEMVER, tag):
        raise ValueError("freshness requires a stable version tag")
    wanted = tuple(map(int, tag[1:].split(".")))
    stable = [tuple(map(int, item["tag_name"][1:].split("."))) for item in releases()
              if not item["draft"] and not item.get("prerelease", False)
              and re.fullmatch("v" + SEMVER, item["tag_name"])]
    # GitHub's mutable latest flag is not a monotonic version ordering.
    return (not any(value[0] == wanted[0] and value > wanted for value in stable),
            not any(value > wanted for value in stable))


def output_freshness(tag):
    major, latest = freshness(tag)
    values = f"CURRENT_MAJOR={str(major).lower()}\nCURRENT_LATEST={str(latest).lower()}\n"
    if os.environ.get("GITHUB_ENV"):
        with open(os.environ["GITHUB_ENV"], "a") as file:
            file.write(values)
    if os.environ.get("GITHUB_OUTPUT"):
        with open(os.environ["GITHUB_OUTPUT"], "a") as file:
            file.write(f"current-major={str(major).lower()}\ncurrent-latest={str(latest).lower()}\n")
    print(values, end="")


def tag_commit(name):
    """The commit that a tag on GitHub resolves to, or None."""
    match = [ref for ref in api(f"git/matching-refs/tags/{name}") if ref["ref"] == f"refs/tags/{name}"]
    if not match:
        return None
    current = match[0]["object"]
    while current["type"] == "tag":
        current = api("git/tags/" + current["sha"])["object"]
    if current["type"] != "commit":
        raise ValueError(f"{name} does not resolve to a commit")
    return current["sha"]


def check_branch(data):
    branch = f"release/{data['version']}"
    current = api(f"git/ref/heads/{branch}")["object"]["sha"]
    if current != head():
        raise ValueError(f"{branch} is now at {current}, so {head()} is not published")


def check_assets(data, item, bundle):
    assets = api(f"releases/{item['id']}/assets?per_page=100")
    expected = {name: asset["sha256"] for name, asset in data["assets"].items()} | {BUNDLE: bundle}
    if len(assets) != len(expected) or {asset["name"] for asset in assets} != set(expected):
        raise ValueError("release asset inventory mismatch")
    for asset in assets:
        name = asset["name"]
        if asset.get("digest") != f"sha256:{expected[name]}":
            raise ValueError(f"release asset digest mismatch: {name}")
        if name != BUNDLE and asset["size"] != data["assets"][name]["size"]:
            raise ValueError(f"release asset size mismatch: {name}")


def eventually(check, *args):
    # GitHub's reads can lag behind a successful write.
    for attempt in range(30):
        try:
            return check(*args)
        except ValueError:
            if attempt == 29:
                raise
            time.sleep(1)


def draft(directory, bundle):
    """Put the pinned files and their signed packslip into the release's draft."""
    data = pinned()
    check_files(data, directory)
    check_branch(data)
    tag = f"v{data['version']}"
    if tag_commit(tag):
        raise ValueError("version tag already exists; a published release is never changed")
    commit = head()
    item = release(data["version"])
    if item and not item["draft"]:
        raise ValueError("cannot replace a published release")
    if not item:
        # Use the creation response, not a release-list read that may still
        # hide the draft immediately after successful creation.
        item = api("releases", "-X", "POST", "-f", f"tag_name={tag}", "-F", "draft=true",
                   "-f", f"target_commitish={commit}", "-f", f"name={tag}",
                   "-f", "body=This release is not published yet.")
    else:
        # Retargeting a draft without tag_name can reset it to untagged-*.
        # Keep the proposed tag explicit without creating that Git ref.
        item = api(f"releases/{item['id']}", "-X", "PATCH", "-f", f"target_commitish={commit}",
                   "-f", f"tag_name={tag}")
    if not item["draft"] or item["tag_name"] != tag or item["target_commitish"] != commit:
        raise ValueError("draft response identity mismatch")
    # Only a draft is replaceable. Replace its assets by ID, avoiding every
    # tag-based CLI discovery path while a new draft is not yet list-visible.
    for asset in api(f"releases/{item['id']}/assets?per_page=100"):
        run("gh", "api", "-X", "DELETE", f"repos/{REPO}/releases/assets/{asset['id']}")
    paths = {name: Path(directory) / name for name in data["assets"]} | {BUNDLE: Path(bundle)}
    for name, path in sorted(paths.items()):
        run("gh", "api", "-X", "POST", "--input", str(path),
            "-H", "Content-Type: application/octet-stream",
            "-H", f"Content-Length: {path.stat().st_size}",
            f"https://uploads.github.com/repos/{REPO}/releases/{item['id']}/assets?name={name}")
    digest = hashlib.sha256(Path(bundle).read_bytes()).hexdigest()
    eventually(check_assets, data, item, digest)
    output(bundle_sha256=digest)


def ready(bundle):
    """Return the release if it is complete, as a draft or already published."""
    data = pinned()
    check_branch(data)
    item = release(data["version"])
    if not item:
        raise ValueError("there is no draft for this release")
    tagged = tag_commit(f"v{data['version']}")
    if item["draft"]:
        if tagged:
            raise ValueError("version tag already exists without its release")
        if item["target_commitish"] != head():
            raise ValueError("the draft is for another commit")
    elif tagged != head():
        raise ValueError("this version is published from another commit")
    check_assets(data, item, bundle)
    return data, item


def publish(bundle, notes):
    data, item = ready(bundle)
    if item["draft"]:
        title = (Path(notes) / "title.txt").read_text().strip()
        body = (Path(notes) / "notes.md").read_text()
        if not title or not body.strip():
            raise ValueError("the release notes are empty")
        _, latest = freshness(f"v{data['version']}")
        # Publishing the draft makes the tag at its target.
        api(f"releases/{item['id']}", "-X", "PATCH", "-F", "draft=false",
            "-f", f"name={title}", "-f", f"body={body}", "-f", f"make_latest={str(latest).lower()}")

    def tagged():
        if tag_commit(f"v{data['version']}") != head():
            raise ValueError("the version tag does not name the release commit")

    eventually(tagged)


def tags(bundle):
    """Make the Go module tag, and move the actions' major tag if it is older."""
    data, item = ready(bundle)
    if item["draft"]:
        raise ValueError("these tags need the published release")
    commit = head()
    # Go module tags carry the module directory as a prefix. Go's module proxy
    # serves the module directly from this tag.
    go = f"go/v{data['version']}"
    current = tag_commit(go)
    if current is None:
        tag = api("git/tags", "-X", "POST", "-f", f"tag={go}", "-f", f"message=packslip Go v{data['version']}",
                  "-f", f"object={commit}", "-f", "type=commit")
        api("git/refs", "-X", "POST", "-f", f"ref=refs/tags/{go}", "-f", f"sha={tag['sha']}")
    elif current != commit:
        raise ValueError(f"{go} already names another commit")

    major = f"v{data['version'].split('.')[0]}"
    current = tag_commit(major)
    if current == commit:
        return
    if current is None:
        api("git/refs", "-X", "POST", "-f", f"ref=refs/tags/{major}", "-f", f"sha={commit}")
        return
    manifest = api("contents/Cargo.toml?ref=" + current)
    old = tomllib.loads(base64.b64decode(manifest["content"]).decode())["package"]["version"]
    if not re.fullmatch(SEMVER, old):
        raise ValueError("major tag has an unsupported version")
    if tuple(map(int, old.split("."))) > tuple(map(int, data["version"].split("."))):
        print("major tag already tracks a newer release; leaving it unchanged")
        return
    if old == data["version"]:
        raise ValueError("major tag has this version at a different commit")
    api("git/refs/tags/" + major, "-X", "PATCH", "-f", f"sha={commit}", "-F", "force=true")


def verify_attestations(directory, selected):
    # The workflow runs on main, so this names main. The digest map ties the
    # files to the commit that they were built from.
    for name in sorted(selected):
        run("gh", "attestation", "verify", str(Path(directory) / name), "-R", REPO,
            "--source-ref", "refs/heads/main", "--signer-workflow", SIGNER,
            "--deny-self-hosted-runners")


def verify_image(directory):
    data = pinned()
    if tag_commit(f"v{data['version']}") != head():
        raise ValueError("the image needs the published release")
    selected = {f"packslip-v{data['version']}-linux-{arch}" for arch in ("x64", "arm64")}
    if files(directory, data["version"], selected) != {name: data["assets"][name] for name in selected}:
        raise ValueError("image executables differ from the committed digests")
    verify_attestations(directory, selected)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = {
        "mode": "say whether the files still have to be built, and which run has them",
        "pin": "write action/release.json for the files",
        "files": "check the files against action/release.json",
        "attested": "check the files and their provenance",
        "draft": "put the files and the packslip into the draft",
        "ready": "check that the draft is complete",
        "publish": "publish the draft, which makes the version tag",
        "tags": "make the Go module tag and move the major tag",
        "verify-image": "check the executables for the container image",
        "freshness": "say whether a tag is the newest release",
    }
    parser.add_argument("command", choices=commands, help="; ".join(f"{k}: {v}" for k, v in commands.items()))
    parser.add_argument("--directory", default="dist")
    parser.add_argument("--bundle", default=f"packslip/{BUNDLE}")
    parser.add_argument("--bundle-sha256")
    parser.add_argument("--notes")
    parser.add_argument("--tag")
    args = parser.parse_args()
    if args.command in ("ready", "publish", "tags") and not re.fullmatch(r"[0-9a-f]{64}", args.bundle_sha256 or ""):
        raise ValueError("--bundle-sha256 must be the digest of the signed packslip")
    if args.command == "mode":
        # communique's commit has no map, so one that is there has to be right.
        if LOCK.exists():
            output(mode="ready", run_id=pinned()["run_id"])
        else:
            output(mode="build")
    elif args.command == "pin":
        pin(args.directory)
    elif args.command == "files":
        data = pinned()
        check_run(data)
        check_files(data, args.directory)
    elif args.command == "attested":
        data = pinned()
        check_files(data, args.directory)
        verify_attestations(args.directory, data["assets"])
    elif args.command == "draft":
        draft(args.directory, args.bundle)
    elif args.command == "ready":
        ready(args.bundle_sha256)
    elif args.command == "publish":
        publish(args.bundle_sha256, args.notes)
    elif args.command == "tags":
        tags(args.bundle_sha256)
    elif args.command == "verify-image":
        verify_image(args.directory)
    elif args.command == "freshness":
        output_freshness(args.tag)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, TypeError, FileNotFoundError, subprocess.CalledProcessError) as error:
        sys.exit(f"release rejected: {error}")
