"""Approve a staged plugin in the host's `plugin.lock.json`.

Since v2026.49 the host loads a dropped-in native plugin only after the user
approves its library's sha256 (recorded in `<plugins>/plugin.lock.json`).
`--serve` has no dialog to approve it, so a CI stage writes the entry the
Plugin Manager would write. Older hosts ignore the file.
"""
import argparse
import hashlib
import json
from pathlib import Path


def approve(plugins_dir, plugin_id, library):
    plugins_dir = Path(plugins_dir)
    lib = plugins_dir / plugin_id / library
    sha256 = hashlib.sha256(lib.read_bytes()).hexdigest()
    lock_path = plugins_dir / "plugin.lock.json"
    lock = json.loads(lock_path.read_text()) if lock_path.exists() else {"version": 1, "plugins": {}}
    lock["plugins"][plugin_id] = {"sha256": sha256, "library": library}
    lock_path.write_text(json.dumps(lock, indent=2) + "\n")
    return sha256


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("plugins_dir", type=Path)
    p.add_argument("plugin_id")
    p.add_argument("library", help="file name of the native library inside the package folder")
    a = p.parse_args()
    print(f"approved {a.plugin_id}/{a.library} sha256={approve(a.plugins_dir, a.plugin_id, a.library)}")
