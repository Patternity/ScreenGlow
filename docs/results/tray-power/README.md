# Tray responsiveness and power verification

## Cause

The Linux click path crossed the same two locks in opposite directions. The ksni D-Bus event handler invoked the menu action while its tray state was locked. ScreenGlow called egui repaint from that callback. The callback could wait for egui at the same time that the GUI entered synchronous `ksni::blocking::Handle::update`, which waits for the tray lock and the service acknowledgment. Stop makes this path visible by promptly changing the Start/Stop label. The engine command submission is a bounded queue operation. The engine releases capture/audio on its own thread and the driver closes links independently. Neither needs to complete before the menu event returns. Quit had a separate synchronous GUI exit path that joined the engine, SGLP and hardware workers.

Menu callbacks now enqueue an action and signal a bounded wake relay. Linux menu publication uses a latest-state worker, so egui does not wait for D-Bus. Quit removes the window and tray before waiting for resource cleanup outside eframe's event loop. Device transport timeouts were unchanged.

Start/Stop controls capture and composition. The two global power commands address configured physical BLE fixtures through the existing per-device scheduler. Explicit power can briefly acquire a link with no frame target and releases it after confirmation or expiry. An Off request suppresses dynamic frames until explicit On; On resumes the latest frame when lighting is running. With the engine stopped, a power-only connection sends no color frames. The menu reports confirmed, pending and unconfirmed counts. A confirmation comes from a device state response.

## Results

[GNOME session](gnome.log) exercises the real StatusNotifierItem and the GNOME-associated D-Bus menu interface. The demo profile was copied for the test. The main sequence used one physical LunaLight and an active loopback SGLP sender. A separate copy with Bluetooth unavailable verified that the menu reports one unconfirmed device. No SGLP source changes were made.

| Measurement | Observed |
| --- | ---: |
| D-Bus Event reply, including client overhead | 17 calls; median 2.8 ms, max 4.8 ms |
| Device power command and state confirmation after link setup | 170–187 ms |
| From menu activation to a confirmed status in the menu | 254–3238 ms |
| Process exit after Quit replied | 2768 ms |

The test covered hide/show, start/stop, power on/off while running and stopped, repeated commands, and Quit. Stopped capture and composition remained at 0 FPS with an SGLP session still connected. The grouped scheduler regression uses simulated responsive, slow and unavailable devices and verifies that the latest power command wins. D-Bus timings are desktop round trips, and device timings are host-side command plus state confirmation.

[Linux checks](linux.log) passed with 185 tests, one ignored, strict Clippy and all 53 reference vectors. The [Linux release](release.log) was launched again after testing with the room preserved. [Windows strict Clippy](windows-clippy.log) and [MSVC release build](windows-release.log) passed. The Windows notification area has the matching menu, pending behavior and labels. It still needs native Windows UI verification.
