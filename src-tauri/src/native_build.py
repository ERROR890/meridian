"""Native Linux build worker. Publish only after Cargo reports a runnable binary."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

base, slug, url, ref, family, name = sys.argv[1:]
if not re.fullmatch(r"[a-z0-9][a-z0-9-]*", slug):
    sys.exit("Invalid build id")
# The Radicle explorer page is HTML. Clone from the seed's Git endpoint.
pengvin_id = "z2K8fticzSEZb5PF9YDFk2GHY3V3b"
if url.rstrip("/").replace("%3A", ":").replace("%3a", ":") == (
    "https://radicle.network/nodes/oak.radicle.garden/rad:" + pengvin_id
):
    url = f"https://oak.radicle.garden/{pengvin_id}.git"
if os.geteuid() == 0 or not re.fullmatch(r"https://[A-Za-z0-9][A-Za-z0-9.-]*(/[A-Za-z0-9_.-]+)+", url):
    sys.exit("Build as a standard user from an HTTPS repository.")
if ref and not re.fullmatch(r"[a-zA-Z0-9_+@][a-zA-Z0-9_+@./-]*", ref):
    sys.exit("Invalid revision")
trusted_ci_fixture = os.environ.get("MERIDIAN_CI_TRUST_FIXTURE") == "1"
os.environ["GIT_ALLOW_PROTOCOL"] = "https:file" if trusted_ci_fixture else "https"
if not trusted_ci_fixture:
    subprocess.run(["zenity", "--question", "--default-cancel", "--no-markup",
                    "--text", f"Unverified community source: {url} ({ref})\nBuilding executes third-party code. Continue?"], check=True)
base = Path(base).resolve()
sources = base / (slug + "-src")
sources.mkdir(parents=True, exist_ok=True)
checkout = Path(tempfile.mkdtemp(prefix="build-", dir=sources))
os.environ["GIT_TERMINAL_PROMPT"] = "0"
subprocess.run(["git", "clone", "--", url, str(checkout)], check=True)
os.chdir(checkout)
if ref and ref.lower() not in ("latest", "head"):
    if ref.startswith("-"):
        sys.exit("Invalid Git revision")
    subprocess.run(["git", "checkout", "--detach", ref], check=True)
commit = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
subprocess.run(["git", "submodule", "update", "--init", "--recursive"], check=True)
workspace = checkout
if not (checkout / "Cargo.toml").is_file() and (checkout / "Engine" / "Cargo.toml").is_file():
    workspace = checkout / "Engine"
bins = {}
# PengVIn is a workspace with multiple tools and plugins. Build just the runtime.
package = ["--locked", "-p", "pengvin"] if url == f"https://oak.radicle.garden/{pengvin_id}.git" else []
with subprocess.Popen(["cargo", "build", "--release", *package, "--target-dir", str(checkout / "target"),
                       "--message-format=json-render-diagnostics"], cwd=workspace, stdout=subprocess.PIPE, text=True) as proc:
    for line in proc.stdout:
        msg = json.loads(line)
        if msg.get("reason") == "compiler-artifact" and msg.get("executable") and "bin" in msg["target"]["kind"]:
            exe = Path(msg["executable"])
            if exe.is_file() and os.access(exe, os.X_OK):
                bins[exe] = msg["target"]["name"]
if proc.returncode:
    sys.exit(proc.returncode)
matches = [p for p, binary in bins.items() if slug == binary or slug.startswith(binary + "-")]
if len(matches or bins) != 1:
    sys.exit("Expected one native executable. Cargo reported " + str(list(bins.values())))
exe = next(iter(matches or bins))
record = dict(ready=True, native=True, family=family, name=name, source=url, commit=commit,
              exe=str(exe.relative_to(sources)), envPrefix=family.upper())
info = base / "build-info"
info.mkdir(exist_ok=True)
with tempfile.NamedTemporaryFile(mode="w", dir=info, delete=False) as tmp:
    json.dump(record, tmp)
os.replace(tmp.name, info / (slug + ".json"))
print("Built", exe, "at", commit)
