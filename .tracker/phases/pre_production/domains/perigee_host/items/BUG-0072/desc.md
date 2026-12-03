## Problem Description
Running `perigee-host` with default flags (`MediaMode::StandIn`, `HostCodec::Raw` in `crates/perigee-host/src/host.rs:114-126`) pairs synthetic 64 KiB `2560x1440` frames with `SoftwareVideoEncoder` (`1024`-byte slice) or `MacOsVideoToolboxEncoder` (`2048`-byte slice) in `crates/perigee-host/src/daemon.rs:234-243` and `encoder.rs:199-212, 268-295`, while tagging them `VideoCodec::RawBgra`.

On the client, `ClientSessionPipeline::demux_loop` (`crates/perigee-client/src/session.rs:342-348`) validates `frame.payload.len() >= stride * (height - 1) + width * 4` for `RawBgra` and drops 100% of frames (`"Dropping truncated raw video frame"`), so `perigee connect --window` and `--dump-frame` against a default `perigee-host` never receive a single usable frame. Use valid compact `RawVideoEncoder` frames in `StandIn` + `Raw` mode and remove misleading 1-2 KiB truncation encoders.

## Reproduction Steps
1. Inspect `crates/perigee-host`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-host`
