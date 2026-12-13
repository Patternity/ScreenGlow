# Interactive SGLP acceptance

Record observations against the isolated profile. Mark emulated and physical results separately.

- Confirm Game Integration starts disabled in a clean profile. Enable it explicitly, approve the demo application, and use the credential controls to pair the sender. Verify a client with an invalid credential cannot connect.
- Start Automatic mode. Run `sglp-demo sender --endpoint 127.0.0.1:47681 --pattern canonical`. Verify Front is red, Behind is green, Left is yellow, and Right is blue in the room preview. Select the incoming spherical preview to compare the field with the fixture colors.
- Run the uniform, rotate, multiple, vertical, seam, and pole patterns. Verify uniform color, stable handedness, continuous seam movement, and correct top illumination without rebaking per frame. Use a longer duration for inspection.
- Move the Listener Anchor or its associated display. Verify the direction arrow, changed native sampling, and one corresponding rebake. Verify the screen projection retains its existing orientation.
- Start a second producer and verify the current game keeps ownership. Stop it and verify standby promotion. Stop all senders and verify the configured fallback. Test a producer with frequent heartbeats and no fresh field.
- Run `--event directional --event-ms 2000 --cancel-after-ms 1000`. Verify the directional pulse, cancellation to the current field, and event result. Repeat with `--event omni`. Verify events-only sessions leave ownership unchanged. Exercise token rotation and revoke access.
- Compare screen Color Vibrance and Shadow Depth with native colors and repeat with audio, a local Glow Event, Manual Override, and master brightness limits.
- Minimize the window during continuous playback. Verify output and fallback still work. Restore it and check the connection status and measured network rate.
- Add a physical LunaLight only in the isolated profile. Keep the master brightness at 15% initially, move the virtual fixture through Front, Behind, Left, Right, and Above, and record observed colors, transitions, and device scheduler rates. Keep the light powered for the interactive handoff.
