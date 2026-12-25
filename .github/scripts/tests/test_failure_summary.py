from failure_summary import error_lines, summarize

LOG = """\ufeff2026-12-22T14:09:26.0Z ##[group]Run python3 record_host_build.py
2026-12-22T14:09:26.8Z \x1b[36;1massert not unknown, "Error: echoed script, not output"\x1b[0m
2026-12-22T14:09:30.7Z Traceback (most recent call last):
2026-12-22T14:09:30.7Z     raise ValueError(f"...")
2026-12-22T14:09:30.7Z ValueError: Release run 1 uploaded the Windows asset but its 'build-windows' job concluded 'skipped'
2026-12-22T14:09:30.7Z ##[error]Process completed with exit code 1.
"""
JOBS = [{"name": "detect", "conclusion": "success", "steps": []},
        {"name": "repin", "conclusion": "failure", "steps": [
            {"name": "Rewrite pins", "conclusion": "success"},
            {"name": "Record the compiler", "conclusion": "failure"}]}]


def test_error_lines_keep_the_cause_and_drop_the_noise():
    assert error_lines(LOG) == [
        "ValueError: Release run 1 uploaded the Windows asset but its 'build-windows' job concluded 'skipped'"]


def test_error_lines_read_annotations_rustc_and_pytest():
    log = ("2026-01-01T00:00:00Z ##[error]host ships another codec\n"
           "2026-01-01T00:00:00Z error[E0308]: mismatched types\n"
           "2026-01-01T00:00:00Z subprocess.CalledProcessError: Command returned 1\n"
           "2026-01-01T00:00:00Z    Compiling proc-macro-error3 v3.1.1\n")
    assert error_lines(log) == ["host ships another codec", "error[E0308]: mismatched types",
                                "subprocess.CalledProcessError: Command returned 1"]


def test_summary_names_the_failed_step_and_quotes_the_error():
    text = summarize(JOBS, lambda job: LOG)
    assert "`Record the compiler` in job `repin`" in text
    assert "concluded 'skipped'" in text and "Rewrite pins" not in text


def test_summary_survives_an_unreadable_log():
    def fail(job):
        raise OSError("404")
    text = summarize(JOBS, fail)
    assert "`Record the compiler`" in text and "log unavailable: 404" in text


def test_summary_falls_back_to_the_last_output_before_the_exit():
    log = ("2026-01-01T00:00:00Z {\"error\":\"Unknown command: LS_PNEZD\",\"ok\":false}\n"
           "2026-01-01T00:00:00Z ##[error]Process completed with exit code 1.\n"
           "2026-01-01T00:00:00Z Post job cleanup.\n")
    text = summarize(JOBS, lambda job: log)
    assert "Unknown command: LS_PNEZD" in text and "Post job cleanup" not in text
