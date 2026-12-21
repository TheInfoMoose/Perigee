## Problem Description
In crates/perigee-host/src/host.rs (bind_host), callers constructing HostOptions { media: MediaMode::Live | MediaMode::FollowSeat, ..HostOptions::default() } inherit HostCodec::Raw from HostOptions::default(). bind_host binds the QUIC listener and logs readiness, then fails every incoming client inside HostSessionEngine::with_media_and_codec. Reject (Live | FollowSeat, Raw) at the top of bind_host before binding, and document resolve_host_command on parse_host_args.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
