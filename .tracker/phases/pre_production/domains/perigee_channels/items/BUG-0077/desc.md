## Problem Description
1. **Audio spam (`crates/perigee-host/src/daemon.rs:575-577`, `audio.rs:63-93`, `crates/perigee-client/src/audio.rs:26-96`):** Every host session (including live Linux `--media live|follow-seat --codec av1` sessions) unconditionally spawns `HostAudioCapturer::start_loopback_capture`, opening **50 unidirectional QUIC streams per second** sending 192 zero-filled bytes falsely tagged `AudioCodec::Opus`, which `perigee-client` pushes into an unconsumed 32-frame `VecDeque`. Disable stand-in audio emission until real Opus capture/playback lands.
2. **Clipboard defects (`crates/perigee-channels/src/clipboard.rs:56-191`):** `start_clipboard_monitor` holds `clipboard` and `last_sent_content` async mutexes across `outgoing_tx.send(msg).await`, spawns a detached loop with no cancellation/stop signal, clears `is_suppressed` after `100 ms` while polling every `300 ms` (allowing echo-back loops), discards `set_text`/`set_image` errors via `let _ =`, does not validate `width * height * 4 == data.len()` before `set_image`, and leaves `ClipboardPayload::Files` as a RAM-only no-op.

## Reproduction Steps
1. Inspect `crates/perigee-channels`.
2. Run tests to verify behavior.

## Fix Log & Agent Notes
- Target scope path: `crates/perigee-channels`
