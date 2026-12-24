#!/usr/bin/env python3
"""Measures Ambar on realistic sizes and pulls the plug on it.

    python scripts/stress.py path/to/ambar [--gb 1] [--files 5000] [--kills 4]

Runs a private loopback server in a temporary folder that is deleted afterwards. Needs about 5x --gb of disk space.
"""
import argparse, filecmp, json, os, random, shutil, socket, subprocess, sys, tempfile, time
from pathlib import Path

ap = argparse.ArgumentParser()
ap.add_argument("ambar")
ap.add_argument("--gb", type=float, default=1)
ap.add_argument("--files", type=int, default=5000)
ap.add_argument("--kills", type=int, default=4)
ap.add_argument("--tmp")
a = ap.parse_args()
exe = str(Path(a.ambar).resolve())
root = Path(tempfile.mkdtemp(prefix="ambar-stress-", dir=a.tmp))
rnd = random.Random(1)
with socket.socket() as s:
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]


def env(user):
    return {**os.environ, "AMBAR_HOME": str(root / f"home-{user}"), "AMBAR_NO_BROWSER": "1"}


PASSWORD = "stress test only\n"


def run(user, *args, cwd=None, ok=(0,), stdin=None):
    t = time.perf_counter()
    p = subprocess.run([exe, "--json", *args], env=env(user), cwd=cwd or root, capture_output=True, text=True, encoding="utf-8", input=stdin or "")
    dt = time.perf_counter() - t
    if p.returncode not in ok:
        raise SystemExit(f"FAILED ({p.returncode}): ambar {' '.join(args)}\n{p.stdout}\n{p.stderr}")
    return json.loads(p.stdout)["data"], dt


def serve():
    p = subprocess.Popen(
        [exe, "host", "--data", str(root / "server"), "--user", "ann", "--port", str(port), "--address", "127.0.0.1", "--password-stdin"],
        env=env("ann"), cwd=root, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    p.stdin.write(PASSWORD.encode())
    p.stdin.close()
    for _ in range(100):
        with socket.socket() as s:
            s.settimeout(0.2)
            if s.connect_ex(("127.0.0.1", port)) == 0:
                time.sleep(0.5)
                return p
        time.sleep(0.1)
    raise SystemExit("the server did not start")


def tree(d):
    return {p.relative_to(d).as_posix(): p for p in Path(d).rglob("*") if p.is_file() and ".ambar" not in p.relative_to(d).parts}


def same(x, y):
    tx, ty = tree(x), tree(y)
    if tx.keys() != ty.keys():
        raise SystemExit(f"DIFFERENT FILE LISTS: {sorted(tx.keys() ^ ty.keys())[:10]}")
    bad = [k for k in tx if not filecmp.cmp(tx[k], ty[k], shallow=False)]
    if bad:
        raise SystemExit(f"DIFFERENT CONTENT: {bad[:10]}")


def report(what, dt, size=None):
    print(f"{what:<46}{dt:7.2f} s" + (f"{size / dt / 1e6:8.0f} MB/s" if size else ""), flush=True)


server = serve()
try:
    ann, bob = root / "ann", root / "bob"
    (ann / "Content/Maps").mkdir(parents=True)
    (ann / "Game.uproject").write_text("{}")
    big = ann / "Content/Maps/Big.umap"
    with open(big, "wb") as f:
        for _ in range(int(a.gb * 64)):
            f.write(rnd.randbytes(16 << 20))
    for i in range(a.files):
        p = ann / f"Content/Set{i % 50}/Asset{i}.uasset"
        p.parent.mkdir(exist_ok=True)
        p.write_bytes(rnd.randbytes(rnd.randrange(200, 60_000)))
    total = sum(p.stat().st_size for p in tree(ann).values())
    print(f"{a.files} small files + one {a.gb:g} GB file, {total / 1e9:.2f} GB\n")

    run("ann", "create", cwd=ann)
    _, dt = run("ann", "submit", "-m", "import", cwd=ann); report("first submit", dt, total)
    _, dt = run("ann", "status", cwd=ann); report("status, nothing changed", dt)
    link, _ = run("ann", "invite", "bob")
    run("bob", "join", link["link"], "--password-stdin", stdin=PASSWORD)
    _, dt = run("bob", "clone", "ann", str(bob)); report("clone", dt, total)
    same(ann, bob)

    run("ann", "edit", "Content/Maps/Big.umap", cwd=ann)
    with open(big, "r+b") as f:
        f.seek(big.stat().st_size // 2); f.write(b"moved one tree")
    r, dt = run("ann", "submit", "-m", "small edit", cwd=ann)
    report("submit a small edit of the big file", dt); print(f"    uploaded {r['uploaded_bytes'] / 1e6:.1f} MB")
    r, dt = run("bob", "sync", cwd=bob); report("sync it", dt); print(f"    downloaded {r['downloaded_bytes'] / 1e6:.1f} MB")
    same(ann, bob)

    print(f"\nkilling the client and the server mid-flight, {a.kills} times each")
    for n in range(a.kills):
        # ann submits 300 changed files; whichever program is killed, repeating the command must finish the job.
        for i in rnd.sample(range(a.files), min(300, a.files)):
            p = ann / f"Content/Set{i % 50}/Asset{i}.uasset"
            if p.exists():
                os.chmod(p, 0o666); p.write_bytes(rnd.randbytes(rnd.randrange(200, 60_000)))
        c = subprocess.Popen([exe, "submit", "-m", f"round {n}"], env=env("ann"), cwd=ann, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(rnd.uniform(0.02, 0.7))
        victim = server if n % 2 else c
        victim.kill(); victim.wait()
        if victim is server:
            c.wait(); server = serve()
        for _ in range(3):
            if not run("ann", "status", cwd=ann)[0]["changes"]:
                break
            # Outdated: the killed submit did reach the server, only the answer was lost.
            p = subprocess.run([exe, "--json", "submit", "-m", f"round {n} again"], env=env("ann"), cwd=ann, capture_output=True, text=True, encoding="utf-8")
            if p.returncode:
                run("ann", "sync", cwd=ann, ok=(0, 3))
        left = run("ann", "status", cwd=ann)[0]["changes"]
        if left:
            raise SystemExit(f"round {n}: {len(left)} changes stuck, first: {left[0]}")
        c = subprocess.Popen([exe, "sync"], env=env("bob"), cwd=bob, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(rnd.uniform(0.02, 0.5))
        c.kill(); c.wait()
        run("bob", "sync", cwd=bob)
        if run("bob", "status", cwd=bob)[0]["changes"]:
            raise SystemExit(f"round {n}: bob has changes after a repeated sync")
    same(ann, bob)
    server.kill(); server.wait()
    v, dt = run("ann", "verify", "--data", str(root / "server")); report("verify the whole server", dt, v["bytes"])
    if v["problems"]:
        raise SystemExit(f"DAMAGED: {v['problems'][:5]}")
    print("\nOK: both workspaces are identical and the server is intact")
finally:
    server.kill(); server.wait()
    for p in root.rglob("*"):
        try: os.chmod(p, 0o777)
        except OSError: pass
    shutil.rmtree(root, ignore_errors=True)
