# SGLP user acceptance checklist

Use the [isolated demonstration profile](docs/sglp-demo/README.md) and its [interactive procedure](docs/sglp-demo/ACCEPTANCE.md). Keep a record of the tested build, platform, source mode, and whether the receiver was simulated or physical.

| Check | Expected observation |
| --- | --- |
| Permissions | Integration starts disabled. A paired and approved game connects. Approval denial and credential rotation close access. |
| Direction | Front, rear, left and right agree with the canonical sender colors. Vertical and pole patterns reach the overhead fixture. |
| Geometry | Moving or rotating the listener changes native directions once. Screen projection and repeated game frame delivery keep their preceding geometry. |
| Ownership | A healthy native producer retains control. Disconnect or field expiry selects a valid standby or the configured fallback. Events-only sessions leave ownership unchanged. |
| Events | Directional and omnidirectional pulses follow the game event limit. Cancellation, expiry, and disconnect return to the current base. Local events and Manual Override retain priority. |
| Effects | Screen Color Vibrance and Shadow Depth do not recolor the incoming native field. Independent audio and host brightness controls still work. |
| Background | Minimize and restore while a game runs. The scheduler continues to deliver and the UI recovers the latest state. |
| Physical | Add or confirm the LunaLight in the isolated profile. Start at 15%, move its virtual fixture around the anchor, and record the actual direction, color and transitions. Leave it powered. |
| Windows | Repeat with the native Windows build and a Windows device stack. A Proton run records software compatibility separately. |

## Remediation checks

- With the listener disabled, rotate the token and check the result in Permissions and credentials. Repeat with an occupied test port and with an active session. Use the credential file for the new pairing. Check that the old token and previous session lose access.
- Change one game's saved permission and verify an unrelated allowed session stays connected. Edit the port without applying it, then apply once and verify the rebind.
- Associate the Listener Anchor with a rotated display centered at height zero. Check display-relative event and audio masks, then move the cursor across monitors. Native orientation should remain stable.
- Verify the tray hide and restore procedure on the actual desktop and record receiver metrics throughout. Compare audio response at 15% and a normal brightness setting with equivalent screen and native source colors.
- Record optical color, physical audio reaction and native Windows behavior separately. See [remediation evidence](SGLP_INTEGRATION_AUDIT_REMEDIATION.md).
