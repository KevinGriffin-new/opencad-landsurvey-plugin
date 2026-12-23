"""Name the step that failed in this run and quote its error.

The escalation issue used to infer the failing stage from which gates were
green, and pointed at the build when the break was somewhere else. This reports
what GitHub recorded instead.
"""
import argparse
import json
import re

from record_host_build import gh

MAX_LINES = 15
MAX_LINE = 600
TIMESTAMP = re.compile(r"^\ufeff?\d{4}-\d\d-\d\dT\S+Z ")
# GitHub's own error annotations, a Python exception, a rustc error, a failed test.
ERROR = re.compile(r"^(##\[error\]|(\w+\.)*\w*(Error|Exception)\b.*:|error(\[E\d+\])?:|test .* FAILED$|FAILED )")
NOISE = re.compile(r"^##\[error\]Process completed with exit code")


def failed_steps(jobs):
    return [(job, [s["name"] for s in job.get("steps", []) if s["conclusion"] == "failure"])
            for job in jobs if job["conclusion"] == "failure"]


def error_lines(log):
    found = []
    for line in log.splitlines():
        line = TIMESTAMP.sub("", line).strip()
        if ERROR.match(line) and not NOISE.match(line) and line not in found:
            found.append(line.removeprefix("##[error]")[:MAX_LINE])
    return found[-MAX_LINES:]


def last_output(log):
    """What the failed step printed just before it exited."""
    lines = [TIMESTAMP.sub("", line).rstrip()[:MAX_LINE] for line in log.splitlines()]
    end = next((i for i, line in enumerate(lines) if NOISE.match(line)), len(lines))
    return [line for line in lines[:end] if line.strip()][-MAX_LINES:]


def summarize(jobs, fetch_log):
    out = []
    for job, steps in failed_steps(jobs):
        out.append(f"**Failed step:** {', '.join(f'`{s}`' for s in steps) or '(none recorded)'} in job `{job['name']}`")
        try:
            log = fetch_log(job)
            errors = error_lines(log) or last_output(log)
        except Exception as exc:  # the step name alone is still worth reporting
            errors = [f"(log unavailable: {exc})"]
        # A fence longer than any run of backticks an error line could carry.
        out += ["", "``````", *(errors or ["(the log is empty)"]), "``````", ""]
    return "\n".join(out) or "(no failed job recorded)"


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("--repo", required=True)
    p.add_argument("--run", required=True)
    args = p.parse_args()
    jobs = json.loads(gh("api", f"repos/{args.repo}/actions/runs/{args.run}/jobs?per_page=100"))["jobs"]
    print(summarize(jobs, lambda job: gh("api", f"repos/{args.repo}/actions/jobs/{job['id']}/logs")))
