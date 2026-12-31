#!/usr/bin/env python3
"""Credential-free GitHub CLI protocol fixture; never contacts GitHub."""

import base64
import hashlib
import json
import os
from pathlib import Path
import sys
from urllib.parse import parse_qs, urlsplit

REPO = "example/widget"
args = sys.argv[1:]
file = Path(os.environ["FAKE_GH_STATE"])
state = json.loads(file.read_text())
state["calls"].append(args)


def option(name):
    return args[args.index(name) + 1]


def save(value=None):
    file.write_text(json.dumps(state))
    if value is not None:
        print(json.dumps(value))


def listed(asset):
    return {key: value for key, value in asset.items() if key != "content"}


if args[0] == "api":
    path = next(value for value in args if value.startswith(("repos/", "https://uploads.github.com/")))
    method = option("-X") if "-X" in args else "GET"
    fields = dict(args[index + 1].split("=", 1) for index, value in enumerate(args) if value in ("-f", "-F"))
    release = state["release"]
    if path.startswith("https://uploads.github.com/"):
        assert urlsplit(path).path == f'/repos/{REPO}/releases/{release["id"]}/assets'
        assert release["draft"] and method == "POST"
        name = parse_qs(urlsplit(path).query)["name"][0]
        source = Path(option("--input"))
        content = source.read_bytes()
        assert name == source.name and name not in state["assets"]
        assert "Content-Type: application/octet-stream" in args
        assert f"Content-Length: {len(content)}" in args
        state["assets"][name] = {"id": len(state["assets"]) + 1, "name": name, "size": len(content),
                                 "digest": "sha256:" + hashlib.sha256(content).hexdigest(),
                                 "content": content.hex()}
        state["asset_lag_remaining"] = state.get("asset_lag_after_upload", 0)
        save(listed(state["assets"][name]))
        sys.exit(0)
    assert path.startswith(f"repos/{REPO}/")
    path = path.removeprefix(f"repos/{REPO}/")
    if path.startswith("actions/runs/"):
        assert path == "actions/runs/42"
        save(state["run"])
    elif path.startswith("actions/workflows/"):
        save({"path": state["workflow"]})
    elif path == "releases?per_page=100":
        releases = [{"tag_name": tag, "draft": False, "prerelease": False} for tag in state["published"]]
        save([releases + ([release] if release else [])])
    elif path.endswith("/assets?per_page=100"):
        if state.get("asset_lag_remaining", 0):
            state["asset_lag_remaining"] -= 1
            save([])
        else:
            save([listed(asset) for asset in state["assets"].values()])
    elif path == "releases" and method == "POST":
        assert fields["draft"] == "true" and not release
        state["release"] = {"id": 1, "tag_name": fields["tag_name"], "draft": True,
                            "target_commitish": fields["target_commitish"]}
        save(state["release"])
    elif path.startswith("releases/assets/") and method == "DELETE":
        assert release["draft"], "never delete an asset of a published release"
        identifier = int(path.rsplit("/", 1)[1])
        state["assets"] = {name: asset for name, asset in state["assets"].items() if asset["id"] != identifier}
        save()
    elif path == f'releases/{release and release["id"]}' and method == "PATCH":
        assert release["draft"], "never patch a published release"
        if fields.get("draft") == "false":
            release.update(draft=False, name=fields["name"], body=fields["body"])
            state["make_latest"] = fields["make_latest"]
            state["refs"]["tags/" + release["tag_name"]] = release["target_commitish"]
        else:
            release["target_commitish"] = fields["target_commitish"]
            # GitHub renames an unpublished draft when tag_name is omitted.
            release["tag_name"] = ("untagged-test" if state.get("wrong_retarget_tag")
                                   else fields.get("tag_name", "untagged-test"))
        save(release)
    elif path.startswith("git/ref/heads/"):
        save({"object": {"type": "commit", "sha": state["refs"][path.removeprefix("git/ref/")]}})
    elif path.startswith("git/matching-refs/"):
        prefix = path.removeprefix("git/matching-refs/")
        save([{"ref": f"refs/{name}", "object": {"type": "tag" if sha in state["tags"] else "commit", "sha": sha}}
              for name, sha in state["refs"].items() if name.startswith(prefix)])
    elif path == "git/tags" and method == "POST":
        assert fields["type"] == "commit"
        sha = hashlib.sha1(fields["tag"].encode()).hexdigest()
        state["tags"][sha] = fields["object"]
        save({"sha": sha})
    elif path.startswith("git/tags/"):
        save({"object": {"type": "commit", "sha": state["tags"][path.rsplit("/", 1)[1]]}})
    elif path == "git/refs" and method == "POST":
        name = fields["ref"].removeprefix("refs/")
        assert name not in state["refs"]
        state["refs"][name] = fields["sha"]
        save({"ref": fields["ref"]})
    elif path.startswith("git/refs/tags/v") and method == "PATCH":
        if state.pop("fail_major_update", False):
            save()
            sys.exit("simulated failure before the major tag moves")
        assert fields["force"] == "true"
        state["refs"][path.removeprefix("git/refs/")] = fields["sha"]
        save({"object": {"sha": fields["sha"], "type": "commit"}})
    elif path.startswith("contents/Cargo.toml?ref="):
        save({"content": base64.b64encode(f'[package]\nversion = "{state["major_version"]}"\n'.encode()).decode()})
    else:
        sys.exit(f"unsupported fake API call: {args}")
elif args[:2] == ["attestation", "verify"]:
    assert option("-R") == REPO
    assert option("--source-ref") == "refs/heads/main"
    assert option("--signer-workflow") == f"{REPO}/.github/workflows/release.yml"
    assert "--deny-self-hosted-runners" in args
    save()
    if state.get("unattested") == Path(args[2]).name:
        sys.exit("no attestation for this file")
else:
    sys.exit(f"unsupported fake CLI call: {args}")
