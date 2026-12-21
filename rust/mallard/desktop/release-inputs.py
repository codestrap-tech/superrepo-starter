import hashlib
import json
import os
import subprocess
import sys
from pathlib import Path


def output(*args):
    return subprocess.check_output(args, text=True).strip()


def inputs(metadata):
    packages = {p["name"]: p for p in metadata["packages"]}
    pending = ["mallard-desktop", "mallard-client"]
    seen = set()
    while pending:
        name = pending.pop()
        if name in seen:
            continue
        seen.add(name)
        package = packages[name]
        directory = Path(package["manifest_path"]).parent.relative_to(Path.cwd())
        for path in ("Cargo.toml", "build.rs", "src", ".cargo"):
            yield str(directory / path)
        pending.extend(
            dep["name"] for dep in package["dependencies"]
            if dep.get("path") and dep["kind"] != "dev"
        )
    yield from ("rust/mallard/rust-toolchain.toml", ".cargo", "rust/mallard/.cargo", "rust/mallard/Cargo.toml",
                "rust/mallard/Cargo.lock")
    for path in ("icon/*.svg", "icon/*.png", "saved-queries", "macos", "install.sh",
                 "release.sh", "release-linux", "release-inputs.py"):
        yield f"rust/mallard/desktop/{path}"


def plan():
    metadata = json.loads(output("cargo", "metadata", "--manifest-path", "rust/mallard/Cargo.toml",
                                 "--locked", "--format-version", "1", "--no-deps"))
    version = next(p["version"] for p in metadata["packages"] if p["name"] == "mallard-desktop")
    tag = f"mallard-desktop-v{version}"
    if os.environ.get("PUBLISH") == "true":
        if os.environ["GITHUB_REF"] != "refs/heads/main":
            sys.exit("Publish from main.")
        if output("git", "tag", "--list", tag):
            sys.exit(f"{tag} already exists. Raise the desktop version before publishing.")

    paths = list(inputs(metadata))
    base = output("git", "describe", "--tags", "--abbrev=0", "--always", "--match", "mallard-desktop-v*")
    if base.startswith("mallard-desktop-v") and os.environ.get("FORCE") != "true":
        if not output("git", "diff", "--name-only", base, "HEAD", "--", *paths):
            message = f"No desktop build inputs changed since {base}. Set force to rebuild."
            print(message)
            with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
                print(message, file=summary)
            return
    tree = subprocess.check_output(["git", "ls-files", "-s", "-z", "--", *paths])
    with open(os.environ["GITHUB_OUTPUT"], "a") as outputs:
        print(f"key={hashlib.sha256(tree).hexdigest()}", file=outputs)


def restore_timestamps():
    index = Path("rust/mallard/target/release-inputs")
    index.parent.mkdir(parents=True, exist_ok=True)
    previous = json.loads(index.read_text()) if index.exists() else {}
    timestamps = {}
    files = output("git", "ls-files", "-s", "-z", "--", "rust/mallard")
    for record in files.rstrip("\0").split("\0"):
        path = record.split("\t", 1)[1]
        if record in previous:
            timestamp = previous[record]
            os.utime(path, (timestamp, timestamp), follow_symlinks=False)
        timestamps[record] = int(os.lstat(path).st_mtime)
    index.write_text(json.dumps(timestamps))


if __name__ == "__main__":
    if sys.argv[1:] == ["--restore-timestamps"]:
        restore_timestamps()
    else:
        plan()
