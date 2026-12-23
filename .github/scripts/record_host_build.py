"""Record compiler provenance from the published host release run."""
import argparse
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
import re
import subprocess
import sys
import time

REPO = "HakanSeven12/OpenCADStudio"
RELEASE_WORKFLOWS = ("release", "weekly release")
# How long before the tag exists a release run may have started. A scheduled
# Weekly release starts on main, then its prepare job commits and tags the
# release, so the run predates the tag by seconds; a wide margin costs nothing.
RUN_LEAD = timedelta(minutes=30)
# A release is published before its assets are built, and a failed platform is
# rebuilt by a second run. How long to wait for that to settle before treating
# whatever is missing as a real problem.
SETTLE_LIMIT = timedelta(hours=24)
WINDOWS_ASSET_SUFFIX = "-windows-x86_64-portable.exe"


def compiler_from_log(log):
    # Only standalone rustc output, not rustup's 'updated ... (from ...)' lines.
    versions = set(re.findall(r"(?:^|\t)(?:\d{4}-\S+ )?rustc (\d+\.\d+\.\d+ \([0-9a-f]+ \d{4}-\d{2}-\d{2}\))\s*$", log, re.M))
    if len(versions) != 1:
        raise ValueError(f"Expected one compiler across release platforms, found {sorted(versions)}")
    return "rustc " + versions.pop()


def gh(*args, attempts=4):
    """Run gh, retrying: every call here is a read, and v2026.46 was blocked
    by a single failed log download."""
    for attempt in range(1, attempts + 1):
        try:
            return subprocess.check_output(["gh", *args], text=True, encoding="utf-8")
        except subprocess.CalledProcessError:
            if attempt == attempts:
                raise
            print(f"gh {' '.join(args)} failed (attempt {attempt}); retrying", file=sys.stderr)
            time.sleep(5 * 2 ** (attempt - 1))


ANSI = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")
# How the runner prints the script of a step, as opposed to its output.
ECHOED_COMMAND = re.compile(r"^(\ufeff?\S+ )?\x1b\[36;1m.*$\n?", re.M)


def job_log(repo, job_id):
    """One job's log, without echoed commands or color codes. Works while the
    rest of the run is still going, which `gh run view --log` does not."""
    # Newer gh refuses to output escape sequences, which every Actions log has,
    # unless told to; older gh does not know the flag.
    flags = ["--allow-escape-sequences"] if "--allow-escape-sequences" in gh("api", "--help") else []
    log = gh("api", *flags, f"repos/{repo}/actions/jobs/{job_id}/logs")
    return ANSI.sub("", ECHOED_COMMAND.sub("", log))


def parse_time(text):
    return datetime.fromisoformat(text.replace("Z", "+00:00"))


def windows_asset(release):
    assets = [a for a in release["assets"] if a["name"].endswith(WINDOWS_ASSET_SUFFIX)]
    if len(assets) != 1 or not re.fullmatch(r"sha256:[0-9a-f]{64}", assets[0].get("digest") or ""):
        raise ValueError("Expected one checksummed Windows portable release asset")
    return assets[0]


def bare_name(job):
    """A job's own name, without the names of the workflows that called it."""
    return job["name"].rsplit(" / ", 1)[-1]


def is_windows_build(job):
    # Spelled "native / build-windows" (to v2026.43), "build-windows (x86_64,
    # ...)" (v2026.44) and "native / build-windows (x86_64, ...)" (v2026.45).
    name = bare_name(job)
    return name == "build-windows" or name.startswith("build-windows (x86_64")


def ran_during(job, moment):
    if job["conclusion"] == "skipped" or not job.get("started_at") or not job.get("completed_at"):
        return False
    return parse_time(job["started_at"]) <= moment <= parse_time(job["completed_at"])


def select_release_run(runs, jobs_by_run, asset_uploaded_at):
    """Pick the run that published the Windows asset we are about to record.

    Runs are filed under the commit they STARTED on, which for a scheduled
    Weekly release is the parent of the release commit, and a retry may start
    on any later main commit — so the tagged commit identifies nothing. The
    workflow re-uploads every asset with --clobber on retries, so the bytes on
    the release come from whichever native build finished last. The only fact
    that ties a run to the published asset is that the asset was uploaded while
    that run's Windows x86_64 job was executing. The run's own lifetime is not
    enough: for v2026.52 a Linux-only rebuild ran alongside the Windows build.

    Require exactly one such run, and require that job to have passed even when
    an unrelated job (the web bundle, another platform) sank the run.
    """
    uploaded = parse_time(asset_uploaded_at)
    candidates = []
    for run in runs:
        if run["name"].lower() not in RELEASE_WORKFLOWS:
            continue
        jobs = jobs_by_run[run["id"]]
        builds = [j for j in jobs if is_windows_build(j) and ran_during(j, uploaded)]
        if not builds:
            continue
        # Later attempts supersede earlier ones.
        verify = max((j for j in jobs if bare_name(j) == "verify"),
                     key=lambda j: j.get("run_attempt", 1), default=None)
        required = [builds[-1]]
        # Before the per-platform jobs, verify always ran and had to pass. Since
        # then it is skipped whenever ANY platform fails, which says nothing
        # about Windows; one that ran and failed still sinks the run.
        if verify is not None and (bare_name(builds[-1]) == "build-windows" or verify["conclusion"] == "failure"):
            required.append(verify)
        for job in required:
            if job["conclusion"] != "success":
                raise ValueError(f"Release run {run['id']} uploaded the Windows asset but its '{job['name']}' job "
                                 f"concluded {job['conclusion']!r}; verify artifact provenance manually")
        candidates.append(run)
    if len(candidates) != 1:
        seen = {run["id"]: [j["name"] for j in jobs_by_run[run["id"]] if "windows" in j["name"].lower()]
                for run in runs if run["name"].lower() in RELEASE_WORKFLOWS}
        raise ValueError(f"Expected one release run to have uploaded the published Windows asset at "
                         f"{asset_uploaded_at}, found {[r['id'] for r in candidates]} among Windows jobs {seen}; "
                         "verify artifact provenance manually")
    return candidates[0]


def not_ready_reason(release, runs, now):
    """Why upstream is still building this release, or None once it settled.

    Never holds a release back past SETTLE_LIMIT: an asset still missing by
    then is not coming, and the re-pin should run, fail and say so.
    """
    if now - parse_time(release["published_at"]) > SETTLE_LIMIT:
        return None
    if not any(a["name"].endswith(WINDOWS_ASSET_SUFFIX) for a in release["assets"]):
        return "the Windows asset is not uploaded yet"
    active = [r["id"] for r in runs if r["name"].lower() in RELEASE_WORKFLOWS and r["status"] != "completed"]
    if active:
        return f"release runs {active} are still going and may replace assets"
    return None


def write_host_record(root, info):
    """Write both provenance files with LF endings on every platform; the
    release build byte-compares what it derives from them."""
    (root / "host-build.json").write_text(
        json.dumps(info, indent=2) + "\n", encoding="utf-8", newline="\n")
    channel = info["rustc_version"].split()[1]
    (root / "rust-toolchain.toml").write_text(
        '[toolchain]\nchannel = "' + channel + '"\nprofile = "minimal"\n',
        encoding="utf-8", newline="\n")


def fetch_release(tag):
    return json.loads(gh("api", f"repos/{REPO}/releases/tags/{tag}"))


def fetch_release_runs(release):
    since = (parse_time(release["created_at"]) - RUN_LEAD).strftime("%Y-%m-%dT%H:%M:%SZ")
    # Ask each release workflow for its own runs: the repository-wide listing
    # is dominated by issue-triggered runs and a single page of it can miss a
    # week-old release run entirely. No branch filter: a run started by the
    # release event is filed under the tag, not main.
    workflows = json.loads(gh("api", f"repos/{REPO}/actions/workflows?per_page=100"))["workflows"]
    runs = []
    for workflow in workflows:
        if workflow["name"].lower() in RELEASE_WORKFLOWS:
            runs += json.loads(gh("api", "-X", "GET", f"repos/{REPO}/actions/workflows/{workflow['id']}/runs",
                "-f", f"created=>={since}", "-f", "per_page=100"))["workflow_runs"]
    return runs


def run_compiler(jobs):
    """The one compiler every platform build in the run used. Logs are read
    per job, so a job that never built cannot spoil the download."""
    logs = [job_log(REPO, job["id"]) for job in jobs
            if bare_name(job).startswith("build-") and job["conclusion"] == "success"]
    return compiler_from_log("\n".join(logs))


def check_compat_compiler(release, compiler):
    """Since v2026.52 the host publishes the compiler its Linux build used. A
    Linux rebuild in another run is invisible to run_compiler, so compare."""
    for asset in release["assets"]:
        if asset["name"].endswith("-plugin-compat.json"):
            published = json.loads(gh("api", "-H", "Accept: application/octet-stream",
                                      f"repos/{REPO}/releases/assets/{asset['id']}"))["rustc_version"]
            if published.split() != compiler.split():
                raise ValueError(f"{asset['name']} says {published}, but the Windows release run used {compiler}")


def record(tag):
    commit = json.loads(gh("api", f"repos/{REPO}/commits/{tag}"))["sha"]
    release = fetch_release(tag)
    asset = windows_asset(release)
    runs = fetch_release_runs(release)
    jobs_by_run = {run["id"]: json.loads(gh("api", f"repos/{REPO}/actions/runs/{run['id']}/jobs?filter=all&per_page=100"))["jobs"]
                   for run in runs}
    run = select_release_run(runs, jobs_by_run, asset["updated_at"])["id"]
    compiler = run_compiler(jobs_by_run[run])
    check_compat_compiler(release, compiler)
    root = Path(__file__).resolve().parents[2]
    info = dict(tag=tag, commit=commit, rustc_version=compiler, release_run=run,
        windows_asset=asset["name"], windows_sha256=asset["digest"].split(":")[1])
    write_host_record(root, info)


def check_ready(tag):
    release = fetch_release(tag)
    reason = not_ready_reason(release, fetch_release_runs(release), datetime.now(timezone.utc))
    if reason:
        print(f"::notice::{tag} is not settled upstream: {reason}. The next scheduled run will retry.")
    print(f"ready={'false' if reason else 'true'}")


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--tag", required=True)
    p.add_argument("--check-ready", action="store_true",
                   help="only report whether upstream has finished building the release")
    args = p.parse_args()
    (check_ready if args.check_ready else record)(args.tag)
