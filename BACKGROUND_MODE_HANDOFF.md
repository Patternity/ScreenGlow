# Background Mode handoff

The GUI and headless entry points share an in-process Game Integration worker. The engine is already hosted on its own thread, and the worker announces structural session changes independently of repaint. Minimized windows can continue consuming native fields while lighting is running. Keep this separation in the eventual Background Mode.

## Provider registration and activation

Use SGLP Phase 2's `sglp_discovery::Registry` from an explicit Settings action. Register a canonical executable, `org.patternity.screenglow`, the enabled IPv4 loopback endpoint, and wire version 1. Registration, default-provider selection, and user consent to activation are separate operations. Match the activation record to the actual bound endpoint, and keep the credential in the ScreenGlow profile. Verify platform profile permissions, particularly Windows ACL inheritance. Never put the token into provider JSON, launch arguments, or registration logs.

Treat `sglp_discovery::LaunchOrigin::from_environment()` as a UI hint. For game activation, validate any `SGLP_ENDPOINT` against the configured, authorized endpoint. A game launch should not show a window or take focus. An existing window should stay under user control. Manual launch should provide a way to restore an already running instance. Startup should follow the user's separately configured preference.

## Single instance and lifecycle

Add a same-user instance guard and an authenticated local restore request before enabling automatic launch. An occupied loopback port cannot identify ScreenGlow or establish trust for credential transfer. Preserve graceful listener shutdown, per-session revocation, and bounded admission. Existing tray controls can be reused after their platform behavior is verified with game-triggered activation.

Keep the provider alive while any permitted directional or events-only session is connected. Apply the eventual `exit_with_games` policy only to game-triggered launches, after the last session and any host-owned grace period. Handle simultaneous clients and races between a manual launch and automatic activation. The game SDK must never terminate ScreenGlow.

Phase 3 leaves provider registration, automatic activation, instance IPC, and activation-aware exit policy for this follow-up.
