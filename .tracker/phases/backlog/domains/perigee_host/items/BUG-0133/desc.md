## Problem Description
In crates/perigee-host/src/host.rs:1080-1086,1121-1126, Windows HostTool::CaptureWorker returns Ok("capture-worker: the reader closed the pipe") when stdout closes, causing main.rs:51 / perigee-cli/src/main.rs:83 to println! to the closed stdout pipe and panic with BrokenPipe on stderr. Fix: replace both return Ok(...) branches with drop(capturer); drop(stdout); std::process::exit(0); matching the other worker exit paths.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
