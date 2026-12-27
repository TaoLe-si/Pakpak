#!/usr/bin/env python3
"""Push local git commits to GitHub via the REST Git Database API (api.github.com).

Why this exists: on networks where github.com's git smart-HTTP endpoint is blocked or
reset by a local proxy, `git push` fails while api.github.com stays reachable. This script
uploads the exact local git objects (blobs, trees, commits with identical author/committer
timestamps and messages) so the remote commit SHA matches local `git rev-parse HEAD`
byte-for-byte, and fast-forwards `refs/heads/main` (or `--force` with explicit opt-in).

Token resolution (in-memory only, never printed or written to disk):
  1. `gh auth token` (if available and non-empty)
  2. `git credential fill` (non-interactive; GCM_INTERACTIVE=Never)

Usage:
  python scripts/push-api.py                 # push current branch commits to origin main
  python scripts/push-api.py --branch main   # push HEAD to specified remote branch
"""
import base64
import json
import os
import subprocess
import sys
import urllib.error
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone

OWNER_REPO = "TaoLe-si/Pakpak"


def run_git_bytes(*args: str) -> bytes:
    return subprocess.run(["git", *args], capture_output=True, check=True).stdout


def get_token() -> str:
    try:
        r = subprocess.run(["gh", "auth", "token"], capture_output=True, text=True, timeout=15)
        tok = r.stdout.strip()
        if r.returncode == 0 and tok:
            return tok
    except Exception:
        pass
    env = os.environ.copy()
    env["GIT_TERMINAL_PROMPT"] = "0"
    env["GCM_INTERACTIVE"] = "Never"
    env["GCM_NONINTERACTIVE"] = "true"
    p = subprocess.run(
        ["git", "-c", "credential.interactive=false", "credential", "fill"],
        input="protocol=https\nhost=github.com\n\n",
        capture_output=True,
        text=True,
        env=env,
        timeout=20,
    )
    for line in p.stdout.splitlines():
        if line.startswith("password="):
            tok = line.split("=", 1)[1].strip()
            if tok:
                return tok
    raise RuntimeError("No GitHub token found from `gh auth token` or git credential manager")


def make_client(token: str):
    def req(method: str, url: str, body=None, allow_none: bool = False):
        data = json.dumps(body).encode("utf-8") if body is not None else None
        for attempt in range(4):
            r = urllib.request.Request(
                url,
                data=data,
                method=method,
                headers={
                    "Authorization": f"Bearer {token}",
                    "User-Agent": "Pakpak-Push-API-Script",
                    "Accept": "application/vnd.github+json",
                    "Content-Type": "application/json",
                },
            )
            try:
                with urllib.request.urlopen(r, timeout=90) as resp:
                    raw = resp.read()
                    return json.loads(raw.decode("utf-8")) if raw else {}
            except urllib.error.HTTPError as e:
                detail = e.read().decode("utf-8", errors="replace")
                if allow_none and (e.code == 404 or (e.code == 409 and "empty" in detail.lower()) or "already_exists" in detail):
                    return None
                if attempt == 3:
                    raise RuntimeError(f"{method} {url} failed ({e.code}): {detail[:300]}")
            except Exception:
                if attempt == 3:
                    raise
        return None

    return req


def parse_ident(s: str):
    lt = s.rindex("<")
    gt = s.rindex(">")
    name = s[:lt].strip()
    email = s[lt + 1 : gt].strip()
    ts_s, tz = s[gt + 1 :].strip().split()
    ts = int(ts_s)
    sign = 1 if tz[0] == "+" else -1
    tzinfo = timezone(sign * timedelta(hours=int(tz[1:3]), minutes=int(tz[3:5])))
    return {
        "name": name,
        "email": email,
        "date": datetime.fromtimestamp(ts, tzinfo).isoformat(),
    }


def main() -> int:
    branch = "main"
    if "--branch" in sys.argv:
        branch = sys.argv[sys.argv.index("--branch") + 1]
    token = get_token()
    req = make_client(token)
    git_api = f"https://api.github.com/repos/{OWNER_REPO}/git"

    head_sha = run_git_bytes("rev-parse", "HEAD").decode().strip()
    remote_ref = req("GET", f"{git_api}/ref/heads/{branch}", allow_none=True)
    remote_head = remote_ref["object"]["sha"] if remote_ref else None
    print(f"Remote {branch}: {remote_head or '(none)'}, local HEAD: {head_sha}")
    if remote_head == head_sha:
        print("Already up to date.")
        return 0

    # Ensure remote_head is ancestor locally (avoid non-fast-forward unless explicit)
    if remote_head:
        anc = subprocess.run(["git", "merge-base", "--is-ancestor", remote_head, head_sha]).returncode == 0
        if not anc:
            print("ERROR: remote is not an ancestor of local HEAD (refusing non-fast-forward push).", file=sys.stderr)
            return 2

    commits = [c.decode() for c in run_git_bytes("rev-list", "--reverse", "HEAD").splitlines() if c.strip()]
    to_push = [c for c in commits if not remote_head or True]
    # Only push commits after remote_head if it is an ancestor
    if remote_head:
        all_c = [c.decode() for c in run_git_bytes("rev-list", "--reverse", f"{remote_head}..HEAD").splitlines() if c.strip()]
        to_push = all_c
    print(f"Commits to push: {len(to_push)}")

    known_blobs = set()
    known_trees = set()
    if remote_head:
        def collect(t_sha):
            known_trees.add(t_sha)
            for item in run_git_bytes("ls-tree", "-z", t_sha).split(b"\x00"):
                if not item:
                    continue
                left, _ = item.split(b"\t", 1)
                _, typ_b, sha_b = left.split(b" ")
                if typ_b == b"tree":
                    collect(sha_b.decode())
                elif typ_b == b"blob":
                    known_blobs.add(sha_b.decode())
        collect(run_git_bytes("rev-parse", f"{remote_head}^{{tree}}").decode().strip())

    for c_sha in to_push:
        raw_commit = run_git_bytes("cat-file", "commit", c_sha)
        hdr, msg = raw_commit.split(b"\n\n", 1)
        tree_sha = None
        parents = []
        author_s = committer_s = None
        for line in hdr.decode("utf-8").splitlines():
            k, _, v = line.partition(" ")
            if k == "tree":
                tree_sha = v
            elif k == "parent":
                parents.append(v)
            elif k == "author":
                author_s = v
            elif k == "committer":
                committer_s = v
            else:
                raise RuntimeError(f"Unsupported commit header {k}")

        all_trees = []
        visited = set()

        def walk_tree(t_sha):
            if t_sha in visited:
                return
            visited.add(t_sha)
            entries = []
            for item in run_git_bytes("ls-tree", "-z", t_sha).split(b"\x00"):
                if not item:
                    continue
                left, name_b = item.split(b"\t", 1)
                mode_b, typ_b, sha_b = left.split(b" ")
                entries.append((name_b.decode("utf-8"), mode_b.decode(), typ_b.decode(), sha_b.decode()))
                if typ_b == b"tree" and sha_b.decode() not in known_trees:
                    walk_tree(sha_b.decode())
            all_trees.append((t_sha, entries))

        walk_tree(tree_sha)
        blobs = sorted({e[3] for _, ents in all_trees for e in ents if e[2] == "blob" and e[3] not in known_blobs})
        print(f"  {c_sha[:8]}: uploading {len(blobs)} new blobs, {len(all_trees)} trees")

        def upload_blob(b_sha):
            content = run_git_bytes("cat-file", "blob", b_sha)
            res = req("POST", f"{git_api}/blobs", {"content": base64.b64encode(content).decode("ascii"), "encoding": "base64"})
            assert res and res["sha"] == b_sha

        with ThreadPoolExecutor(max_workers=6) as pool:
            list(pool.map(upload_blob, blobs))
        known_blobs.update(blobs)

        remaining = list(all_trees)
        done_t = set()
        while remaining:
            batch = [t for t in remaining if all((e[2] != "tree" or e[3] in done_t or e[3] in known_trees) for e in t[1])]
            if not batch:
                raise RuntimeError("Tree dependency cycle")
            remaining = [t for t in remaining if t not in batch]

            def upload_tree(item):
                t_sha, entries = item
                payload = [{"path": n, "mode": m.zfill(6), "type": tp, "sha": s} for n, m, tp, s in entries]
                res = req("POST", f"{git_api}/trees", {"tree": payload})
                assert res and res["sha"] == t_sha
                return t_sha

            with ThreadPoolExecutor(max_workers=5) as pool:
                done_t.update(pool.map(upload_tree, batch))
        known_trees.update(done_t)

        res_c = req(
            "POST",
            f"{git_api}/commits",
            {
                "message": msg.decode("utf-8"),
                "tree": tree_sha,
                "parents": parents,
                "author": parse_ident(author_s),
                "committer": parse_ident(committer_s),
            },
        )
        assert res_c and res_c["sha"] == c_sha, f"commit sha mismatch {res_c and res_c['sha']} != {c_sha}"

    # Empty repo bootstrap via Contents API if ref still missing
    if remote_head is None:
        boot_ref = req("GET", f"{git_api}/ref/heads/{branch}", allow_none=True)
        if boot_ref is None:
            # Ref creation directly works once repo objects exist? On truly empty repos POST /git/refs works too.
            req("POST", f"{git_api}/refs", {"ref": f"refs/heads/{branch}", "sha": head_sha})
        else:
            req("PATCH", f"{git_api}/refs/heads/{branch}", {"sha": head_sha, "force": False})
    else:
        req("PATCH", f"{git_api}/refs/heads/{branch}", {"sha": head_sha, "force": False})

    subprocess.run(["git", "update-ref", f"refs/remotes/origin/{branch}", head_sha], check=True)
    print(f"Pushed OK -> {OWNER_REPO} {branch} = {head_sha}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
