# Isolated SGLP demonstration room

Use `room.json` with a separate ScreenGlow configuration root and import it read-only. This profile starts at 15% brightness, caps game event intensity at 35%, and binds the test listener to IPv4 loopback on port 47681 when Game Integration is available. The only approved application ID is the production SGLP demo sender. The profile contains no credentials or physical device IDs.

```sh
profile=$(mktemp -d)
screenglow-cli --config-root "$profile" --import-config docs/sglp-demo/room.json --no-bluetooth --start
```

Provision the test root's credential explicitly using Game Integration. Supply it privately to the SGLP demo sender's `SGLP_TOKEN` environment variable. Use `--endpoint 127.0.0.1:47681`. The test root and credential should remain outside the source tree.

Open the room plan and inspect Front, Behind, Left, Right, and Above with the Canonical, Seam, and Pole sender patterns. The Above light shares the anchor's plan coordinates and differs in height. Disconnect the sender and verify the configured dim blue fallback. For a physical trial, open the same profile without `--no-bluetooth`, add your LunaLight using its local settings, and move its virtual fixture around the anchor. Start at the profile's low brightness and keep the original device configuration separate.

## Verification artifacts

- [Performance matrix and soak summary](measurements/summary.csv)
- [Raw sender and receiver logs](measurements/)
- [Source switch timings and event results](measurements/patterns/switches.csv)
- [Minimized-window run](measurements/minimized.log)
- [Canonical room and physical link status](screenshots/canonical-room.png)
- [Game Integration and incoming field](screenshots/game-integration.png)

The Linux matrix starts one receiver process per case, checks that the process owns its loopback endpoint, then passes its private profile credential to `sglp-demo` using the child environment. Use the existing SGLP Phase 2 release binary and a new output directory.

```sh
python3 tools/sglp-loopback-matrix.py \
  --receiver target/release/screenglow-cli \
  --sender ../sglp/target/release/sglp-demo \
  --token-file screenglow-rs/sglp-token \
  --output /tmp/screenglow-sglp-measurements
```
