import hashlib
import json
import re

from plugin_lock import approve


def test_approve_writes_entry_the_host_accepts(tmp_path):
    pkg = tmp_path / "opencad.landsurvey"
    pkg.mkdir()
    (pkg / "lib.so").write_bytes(b"binary")
    approve(tmp_path, "opencad.landsurvey", "lib.so")
    lock = json.loads((tmp_path / "plugin.lock.json").read_text())
    # Shape the host's load_lockfile_from() checks: version 1, 64-hex sha256,
    # single-component library name.
    assert lock["version"] == 1
    entry = lock["plugins"]["opencad.landsurvey"]
    assert re.fullmatch(r"[0-9a-f]{64}", entry["sha256"])
    assert entry["sha256"] == hashlib.sha256(b"binary").hexdigest()
    assert entry["library"] == "lib.so"


def test_approve_keeps_other_entries(tmp_path):
    other = {"sha256": "0" * 64, "library": "other.so"}
    (tmp_path / "plugin.lock.json").write_text(json.dumps({"version": 1, "plugins": {"other": other}}))
    (tmp_path / "opencad.landsurvey").mkdir()
    (tmp_path / "opencad.landsurvey" / "lib.so").write_bytes(b"x")
    approve(tmp_path, "opencad.landsurvey", "lib.so")
    lock = json.loads((tmp_path / "plugin.lock.json").read_text())
    assert lock["plugins"]["other"] == other and "opencad.landsurvey" in lock["plugins"]
