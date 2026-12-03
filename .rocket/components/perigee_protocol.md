# perigee-protocol

## Data
- Length-prefixed `postcard` serialization bounded by `MAX_WIRE_FRAME_BYTES` (`16 MiB`).
- Envelopes `HandshakeMessage`, `TopologyMessage`, `VideoFrameMessage`, `AudioFrameMessage`, `InputEvent`, `ControlMessage`, and `VirtualChannelMessage`.

## Current Gaps & Tracked Work
- **`TASK-0175` (Low):** Several `WireMessage` variants (`TopologyMessage::{ResizeRequest, DisplayAdded, DisplayRemoved}`, `VideoCodec::{H265, H264}`, `AudioCodec::Pcm16Le`, `ControlMessage::{BandwidthEstimate, SetTargetFps, SetQuality, KeepAlive}`, `InputEvent::{TouchEvent, TextInput}`) have zero production senders/handlers and must be wired (`FEAT-0008`, `FEAT-0012`) or pruned before v1 freeze.
