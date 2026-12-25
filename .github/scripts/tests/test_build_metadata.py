import json
from pathlib import Path
import tomllib

import pytest
from build_metadata import generate, validate
import record_host_build
from record_host_build import (check_compat_compiler, compiler_from_log, gh, job_log, not_ready_reason, parse_time,
                               select_release_run, write_host_record)
from windows_smoke import check_replies
import repin_gates as gates

ROOT = Path(__file__).resolve().parents[3]


def test_2026_36_dependency_override():
    fixture = Path(__file__).parent / "fixtures" / "host" / "v2026.36"
    read = lambda name: (fixture / name).read_text(encoding="utf-8")
    plan = gates.host_acadrust_plan(read("ocs_plugin_api-Cargo.toml"), read("Cargo.toml"), read("Cargo.lock"))
    assert plan["locked_rev"] == "5b56571a190e7a17c8f12d36390d2938b0fb72f7"
    assert plan["rev"] == "c91a1c1de89a0fbc006dc360ddb0251ac8c207d1"


def test_2026_42_renamed_codec_and_api():
    # v2026.42 renamed the codec package back to `acadrust` (same opencadcodec
    # repo) and raised the API window to [3, 10].
    fixture = Path(__file__).parent / "fixtures" / "host" / "v2026.42"
    read = lambda name: (fixture / name).read_text(encoding="utf-8")
    plan = gates.host_acadrust_plan(read("ocs_plugin_api-Cargo.toml"), read("Cargo.toml"), read("Cargo.lock"))
    assert (plan["package"], plan["rev"]) == ("acadrust", "5d4f11a")
    assert plan["locked_rev"] == "5d4f11ae38758caec540bc9819ff2c4120eeadb4"
    assert gates.api_version_window(read("manifest.rs")) == (3, 10)
    assert gates.locked_codec(read("Cargo.lock"))["version"] == "0.6.4"


def test_generated_manifest_uses_resolved_source():
    host = json.loads((ROOT / "host-build.json").read_text())
    result = tomllib.loads(generate(ROOT, host["rustc_version"]))
    # The host keeps the key `acadrust_source`; its value is the codec package's
    # source, whichever name the codec goes by (opencaddocument since v2026.44).
    source = gates.locked_codec((ROOT / "Cargo.lock").read_text())["source"]
    assert "opencaddocument" in source
    assert result["opencad"]["acadrust_source"] == source
    assert result["opencad"]["rustc_version"] == host["rustc_version"]


def test_wrong_compiler_rejected():
    with pytest.raises(ValueError, match="Compiler mismatch"):
        validate(ROOT, "rustc 0.0.0 (bad 2000-01-01)")


def test_stale_host_record_rejected(tmp_path):
    for name in ("host-build.json", "Cargo.toml", "rust-toolchain.toml"):
        (tmp_path / name).write_text((ROOT / name).read_text())
    host = json.loads((tmp_path / "host-build.json").read_text())
    host["commit"] = "0" * 40
    (tmp_path / "host-build.json").write_text(json.dumps(host))
    with pytest.raises(ValueError, match="Host pin changed"):
        validate(tmp_path, host["rustc_version"])


def test_release_log_rejects_mixed_compilers():
    log = "windows\tstep\t2026-08-27T16:59:40.8233967Z rustc 1.98.0 (88d9e12ae 2026-08-18)\n"
    assert compiler_from_log(log) == "rustc 1.98.0 (88d9e12ae 2026-08-18)"
    with pytest.raises(ValueError):
        compiler_from_log(log + log.replace("1.98.0", "1.97.0"))


def test_compiler_read_from_a_single_job_log():
    # The per-job endpoint has no job/step columns, unlike `gh run view --log`.
    log = ("2026-12-21T05:19:25.7439857Z   stable-x86_64-pc-windows-msvc updated - rustc 1.100.1 (20ddd0171 2026-11-25)"
           " (from rustc 1.99.0 (aaaaaaaaa 2026-10-01))\r\n"
           "2026-12-21T05:19:27.0000000Z rustc 1.100.1 (20ddd0171 2026-11-25)\r\n")
    assert compiler_from_log(log) == "rustc 1.100.1 (20ddd0171 2026-11-25)"


def test_smoke_rejects_plugin_that_did_not_load():
    with pytest.raises(AssertionError):
        check_replies(json.dumps({"cmd": "LS_PNEZD points.csv", "added": 0}))


def test_host_record_is_written_with_lf_endings(tmp_path):
    host = json.loads((ROOT / "host-build.json").read_text())
    write_host_record(tmp_path, host)
    for name in ("host-build.json", "rust-toolchain.toml"):
        raw = (tmp_path / name).read_bytes()
        assert b"\r" not in raw, f"{name} carries CR line endings"
    assert json.loads((tmp_path / "host-build.json").read_text()) == host
    toolchain = tomllib.loads((tmp_path / "rust-toolchain.toml").read_text())
    assert toolchain["toolchain"]["channel"] == host["rustc_version"].split()[1]


def _run(id, name, created, updated, status="completed"):
    return {"id": id, "name": name, "created_at": created, "updated_at": updated, "status": status}


def _select(runs, jobs_by_run, uploaded):
    """Jobs that give no times of their own ran for as long as their run did."""
    spans = {r["id"]: {"started_at": r["created_at"], "completed_at": r["updated_at"]} for r in runs}
    return select_release_run(runs, {i: [{**spans[i], **j} for j in jobs] for i, jobs in jobs_by_run.items()}, uploaded)


def _jobs(**conclusions):
    return [{"name": k.replace("__", " / ").replace("_", "-"), "conclusion": v} for k, v in conclusions.items()]


def test_release_run_is_the_one_that_uploaded_the_asset():
    # v2026.36: a manual dispatch tagged the release, then the scheduled run
    # rebuilt on the already-released commit and re-uploaded with --clobber.
    # The published bytes came from the second run.
    runs = [_run(34033142114, "Weekly release", "2026-09-06T12:27:17Z", "2026-09-06T12:52:00Z"),
            _run(34041622155, "Weekly release", "2026-09-06T15:13:22Z", "2026-09-06T15:38:00Z"),
            _run(34045281214, "Welcome new issues", "2026-09-06T15:13:22Z", "2026-09-06T15:38:00Z")]
    ok = _jobs(native__build_windows="success", native__verify="success")
    jobs = {34033142114: ok, 34041622155: ok}
    assert _select(runs, jobs, "2026-09-06T15:35:51Z")["id"] == 34041622155


def test_release_run_found_when_scheduled_run_predates_its_own_tag():
    # v2026.37: one scheduled run started on the parent commit, created the
    # release commit + tag, published every native asset, then failed only on
    # the web bundle. No run is filed under the tagged commit at all.
    runs = [_run(34767008500, "Weekly release", "2026-09-13T15:54:50Z", "2026-09-13T16:14:13Z")]
    jobs = {34767008500: _jobs(native__build_windows="success", native__verify="success", web__build="failure")}
    assert _select(runs, jobs, "2026-09-13T16:13:52Z")["id"] == 34767008500


def test_release_run_rejected_when_native_jobs_failed():
    runs = [_run(1, "Weekly release", "2026-09-13T15:54:50Z", "2026-09-13T16:14:13Z")]
    jobs = {1: _jobs(native__build_windows="success", native__verify="failure")}
    with pytest.raises(ValueError, match="native / verify"):
        _select(runs, jobs, "2026-09-13T16:13:52Z")


def test_release_run_per_platform_jobs_need_only_the_windows_build():
    # v2026.44: per-platform jobs; macOS x86_64 and snap failed, so verify
    # was skipped, but the Windows x86_64 build that uploaded the asset passed.
    runs = [_run(41415311737, "Release", "2026-11-02T08:44:55Z", "2026-11-02T09:21:24Z")]
    jobs = {41415311737: [
        {"name": "build-windows (x86_64, x86_64-pc-windows-msvc, x64)", "conclusion": "success"},
        {"name": "build-macos (x86_64, x86_64-apple-darwin, x86_64-apple-macos11)", "conclusion": "failure"},
        {"name": "build-snap", "conclusion": "failure"},
        {"name": "verify", "conclusion": "skipped"}]}
    assert _select(runs, jobs, "2026-11-02T09:20:19Z")["id"] == 41415311737


def test_release_run_per_platform_jobs_under_the_native_prefix():
    # v2026.45: per-platform jobs again carry the "native / " prefix.
    runs = [_run(42506695608, "Weekly release", "2026-11-08T17:47:21Z", "2026-11-08T18:32:49Z")]
    jobs = {42506695608: [
        {"name": "prepare", "conclusion": "success"},
        {"name": "native / build-windows (arm64, aarch64-pc-windows-msvc, arm64)", "conclusion": "success"},
        {"name": "native / build-windows (x86_64, x86_64-pc-windows-msvc, x64)", "conclusion": "success"},
        {"name": "native / build-snap", "conclusion": "success"},
        {"name": "web / build", "conclusion": "success"},
        {"name": "native / verify", "conclusion": "success"}]}
    assert _select(runs, jobs, "2026-11-08T18:23:06Z")["id"] == 42506695608


def test_release_run_native_prefix_rejected_when_verify_failed():
    runs = [_run(1, "Weekly release", "2026-11-08T17:47:21Z", "2026-11-08T18:32:49Z")]
    jobs = {1: [{"name": "native / build-windows (x86_64, x86_64-pc-windows-msvc, x64)", "conclusion": "success"},
                {"name": "native / verify", "conclusion": "failure"}]}
    with pytest.raises(ValueError, match="native / verify"):
        _select(runs, jobs, "2026-11-08T18:23:06Z")


def test_release_run_per_platform_rejected_when_windows_build_failed():
    runs = [_run(1, "Release", "2026-11-02T08:44:55Z", "2026-11-02T09:21:24Z")]
    jobs = {1: [{"name": "build-windows (x86_64, x86_64-pc-windows-msvc, x64)", "conclusion": "failure"},
                {"name": "verify", "conclusion": "skipped"}]}
    with pytest.raises(ValueError, match="build-windows"):
        _select(runs, jobs, "2026-11-02T09:20:19Z")


def test_release_run_missing_when_no_run_spans_the_upload():
    runs = [_run(1, "Weekly release", "2026-09-13T15:54:50Z", "2026-09-13T16:14:13Z")]
    jobs = {1: _jobs(native__build_windows="success", native__verify="success")}
    with pytest.raises(ValueError, match=r"found \[\]"):
        _select(runs, jobs, "2026-09-13T17:00:00Z")


WIN_X64 = "native / build-windows (x86_64, x86_64-pc-windows-msvc, x64)"


def _v2026_52():
    # The Weekly release's Linux job failed, so a Linux-only rebuild was
    # dispatched while the Weekly run was still building Windows. The asset was
    # uploaded inside BOTH runs' lifetimes, but only one had a Windows job.
    runs = [_run(50742002041, "Release", "2026-12-21T06:19:39Z", "2026-12-21T07:24:05Z"),
            _run(50733977674, "Weekly release", "2026-12-21T05:16:41Z", "2026-12-21T06:59:39Z")]
    jobs = {50742002041: [
                # Skipped before its matrix expanded, hence the bare name.
                {"name": "build-windows", "conclusion": "skipped",
                 "started_at": "2026-12-21T06:19:41Z", "completed_at": "2026-12-21T06:19:40Z"},
                {"name": "verify", "conclusion": "success"}],
            50733977674: [
                {"name": WIN_X64, "conclusion": "success",
                 "started_at": "2026-12-21T05:18:02Z", "completed_at": "2026-12-21T06:59:38Z"},
                {"name": "native / build-appimage (x86_64, ubuntu-22.04)", "conclusion": "failure"},
                {"name": "native / verify", "conclusion": "skipped"}]}
    return runs, jobs


def test_release_run_ignores_an_overlapping_rebuild_of_another_platform():
    assert _select(*_v2026_52(), "2026-12-21T06:59:30Z")["id"] == 50733977674


def test_release_run_rejected_when_two_windows_builds_overlap_the_upload():
    runs, jobs = _v2026_52()
    jobs[50742002041][0] = {"name": "build-windows (x86_64, x86_64-pc-windows-msvc, x64)", "conclusion": "success"}
    with pytest.raises(ValueError, match="Expected one release run"):
        _select(runs, jobs, "2026-12-21T06:59:30Z")


def test_release_run_arm64_build_does_not_stand_in_for_x86_64():
    runs = [_run(1, "Release", "2026-12-21T05:00:00Z", "2026-12-21T07:00:00Z")]
    jobs = {1: [{"name": "native / build-windows (arm64, aarch64-pc-windows-msvc, arm64)", "conclusion": "success"}]}
    with pytest.raises(ValueError, match=r"found \[\].*arm64"):
        _select(runs, jobs, "2026-12-21T06:59:30Z")


def test_compat_manifest_compiler_must_agree(monkeypatch):
    release = {"assets": [{"id": 7, "name": "OpenCADStudio-v2026.52-plugin-compat.json"}]}
    monkeypatch.setattr(record_host_build, "gh", lambda *a: '{"rustc_version": "rustc 1.100.1 (20ddd0171 2026-11-25)"}')
    check_compat_compiler(release, "rustc 1.100.1 (20ddd0171 2026-11-25)")
    check_compat_compiler({"assets": []}, "rustc 1.99.0 (x 2026-10-01)")
    with pytest.raises(ValueError, match="1.100.1"):
        check_compat_compiler(release, "rustc 1.99.0 (aaaaaaaaa 2026-10-01)")


def test_gh_retries_then_gives_up(monkeypatch):
    calls = []

    def flaky(cmd, **_):
        calls.append(cmd)
        if len(calls) < 3:
            raise record_host_build.subprocess.CalledProcessError(1, cmd)
        return "ok"
    monkeypatch.setattr(record_host_build.subprocess, "check_output", flaky)
    monkeypatch.setattr(record_host_build.time, "sleep", lambda _: None)
    assert gh("api", "x") == "ok"
    calls.clear()
    with pytest.raises(record_host_build.subprocess.CalledProcessError):
        gh("api", "x", attempts=2)


@pytest.mark.parametrize("help_text, flagged", [("--allow-escape-sequences  Allow", True), ("--jq string", False)])
def test_job_log_reads_with_old_and_new_gh(monkeypatch, help_text, flagged):
    # The runner's gh refuses escape sequences without the flag; older ones
    # reject the flag. The echoed script and the colors are not output.
    raw = ("2026-01-01T00:00:00.1Z \x1b[36;1mrustc --version\x1b[0m\n"
           "2026-01-01T00:00:00.2Z \x1b[1m\x1b[31merror\x1b[0m: could not compile\n")

    def fake(*args):
        if "--help" in args:
            return help_text
        assert ("--allow-escape-sequences" in args) == flagged
        return raw
    monkeypatch.setattr(record_host_build, "gh", fake)
    assert job_log("o/r", 1) == "2026-01-01T00:00:00.2Z error: could not compile\n"


def test_unsettled_release_is_deferred_but_not_forever():
    release = {"published_at": "2026-12-21T05:17:58Z", "assets": []}
    soon, late = parse_time("2026-12-21T06:30:00Z"), parse_time("2026-12-22T06:30:00Z")
    assert "not uploaded" in not_ready_reason(release, [], soon)
    assert not_ready_reason(release, [], late) is None
    release["assets"] = [{"name": "OpenCADStudio-v2026.52-windows-x86_64-portable.exe"}]
    going = [_run(9, "Release", "2026-12-21T06:19:39Z", "2026-12-21T06:20:00Z", status="in_progress")]
    assert "[9]" in not_ready_reason(release, going, soon)
    assert not_ready_reason(release, [dict(going[0], status="completed")], soon) is None
