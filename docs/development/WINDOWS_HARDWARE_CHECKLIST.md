# Native Windows verification checklist

Every row is **PENDING NATIVE WINDOWS VERIFICATION**. Use a scratch config root and start with `--no-bluetooth`; enable the lamp only after identifying it and recording its initial state. Record OS build, GPU and driver, Bluetooth adapter, hardware IDs (redacted in published reports), logs and actual observations.

| # | Test | Expected behavior and verification |
| --- | --- | --- |
| 1 | Launch | Open the release on Windows 10 and 11. Run `--headless --seconds 2 --no-bluetooth` and check exit status. |
| 2 | egui/DPI | Move and resize between two differently scaled displays. Inspect text sharpness, pointer alignment, and saved room geometry. |
| 3 | Displays | Compare IDs, names, primary and coordinates against Display Settings. Disconnect and reconnect a monitor, including one with negative X. |
| 4 | DXGI capture | Show different changing patterns on both outputs. Verify screen lighting and capture metrics at 15, 30 and 60 FPS. Test lock, unlock, sleep, mode change and GPU removal. |
| 5 | GPU reduction | Use PIX or a graphics trace. Verify the only CPU staging map is 128×72 and document any full-size GPU-only copy. |
| 6 | Manual selection | Select each output, verify corresponding color changes without restarting or resetting the layout. |
| 7 | Follow Cursor | Cross a display boundary and confirm delayed selection in physical coordinates. |
| 8 | Rotation | Show distinct corner colors on 90°, 180° and 270° outputs. Verify top, bottom and sides in room preview. |
| 9 | WASAPI | Play a known stereo pulse pattern, inspect meter and gain. Verify microphone access is unnecessary and disabled effects stop capture. |
| 10 | Default endpoint switch | Switch render output, test disabled route, unplug the current endpoint and reconnect. Verify stream recreation, label, route and clear envelope. |
| 11 | BLE discovery | Use Devices > Search and identify the expected advertisement. Verify absence of an adapter gives a useful error. |
| 12 | Saved address | Reopen with saved BLE identifier and confirm independent connection. Repeat with an uncached device. |
| 13 | Native count | Confirm 18 via the real state notification, not only advertisement metadata. |
| 14 | PDU/write | Record `GattSession.MaxPduSize`; at least 90 is needed. Verify WriteWithoutResponse accepts an unfragmented 87-byte frame. |
| 15 | Primary colors | Send dim red, green, blue, white, and black. Compare physical LED colors. |
| 16 | Individual points | Sweep each LED with the probe and count all 18; also check first/last order. |
| 17 | Reverse order | Reverse pixel order in the editor and verify the corresponding remap in actual light. |
| 18 | Power | Confirm off and on via state reports and visible state, including active dynamic frames. |
| 19 | Direct | Compare normalized room geometry, brightness, smoothing and response on real light. |
| 20 | Virtual | Move colored emitters and resize the sphere; verify attenuation and geometry invalidation. |
| 21 | Audio modulation | Confirm onsets, decay, RGB ratios and output routing with real lamp. |
| 22 | Glow Events | Verify top-two masking, priority, expiry and Events-only with no capture/loopback. |
| 23 | Latest state | Run probe at 15, 30, 60 FPS. Confirm rate cap, pending 0/1 and increasing coalescence. |
| 24 | Reconnect | Interrupt the test lamp safely, restore it, and measure first new write. Verify no stale event. |
| 25 | Stop/release | Stop during connect, notify setup, writes, and retry. Confirm events are unregistered and this client's objects release without affecting other clients. Reconnect from another client. |
| 26 | Resource use | Record CPU, memory, capture and device cadence in idle, Direct, Virtual, audio and minimized states. Distinguish host write timing from optical response. |
| 27 | Games | Compare a repeatable scene's frame time with capture off/on at 15/30/60 FPS, including HDR and fullscreen mode. Record GPU and driver. |

## Native window capture acceptance

- Open the development GUI on real Windows 10/11 and run a familiar SDR window. Verify enumeration, foreground debounce, self-exclusion and pinning.
- Compare an occluded pinned window with an overlapping window of another color. Move and resize it across mixed-DPI displays. Verify native geometry stays fixed and the frame uses only the target.
- Minimize, restore and close the pin. Verify explicit input/fallback status and no indefinite stale image. Repeat a native SGLP round trip with and without a still-valid pin.
- Test multi-display Virtual blending with distinct monitors and aliases, then verify Direct, calibration, tray, BLE and DP capture still work.
- Record OS build, GPU, display topology, observed decorations/capture indicator, CPU and optical result. There has been no native Windows acceptance for this milestone.
