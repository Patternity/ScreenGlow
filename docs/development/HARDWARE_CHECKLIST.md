# LunaLight shared hardware verification

See the [hardware verification report](HARDWARE_VERIFICATION.md) for completed and pending observations. Begin only in a user-approved session. Record current power, colors, room settings and the controlling app. Record timestamps and logs for failures. Stop if the lamp is actively in use by another client or state restoration cannot be arranged. Keep a second stage for multi-device radio capacity.

1. **Discovery** — scan once using ScreenGlow, verify the expected advertisement and identify each physical lamp.
2. **Known address** — restart the application and connect to the saved device without requiring a manual scan.
3. **Native points** — record the state notification and verify the claimed count of 18.
4. **MTU and frame** — record ATT MTU and capacity, verify the complete 87-byte command and observe the resulting image. Note host return time separately from the visible change.
5. **Single color** — check chosen primaries and white against the UI.
6. **Independent points** — send a moving single-point pattern and verify all 18 positions individually.
7. **Order** — compare the displayed layout, point order and Reverse Pixel Order using a distinct endpoint color.
8. **Power** — switch off and on, checking whether resumed output matches the current frame.
9. **Direct** — verify the live spatial result while switching the active display.
10. **Virtual** — verify a directional field plus a local emitter and compare the expected contributions.
11. **Audio** — use known playback material, verify gain on an intentional transient and verify stop/re-enable.
12. **Top two notification** — verify only the upper two physical points change and both return to the current running base.
13. **Reconnect** — with permission, interrupt the link during lighting and verify reconnect, current-frame delivery and no stale notification.
14. **Stop and release** — stop during an active connection and during reconnect. Confirm the application releases the link and another controller can reconnect.
15. **Restore** — restore original power, color/scene and controlling application, then confirm the visible result with the user.

## Room and window capture milestone

- Right-click a physical fixture and inspect power, settings and confirmed deletion on a disposable room. Right-drag and middle-drag must pan. Exercise the compact and expanded inspector.
- Add an unbound virtual display, then bind a real output without changing its layout. Bind two displays to one provider and enable Virtual blending, then test a distinct monitor or pattern. Inspect bakes and capture work.
- On GNOME X11, play a small window, follow it, focus a transient, then pin it and focus another app. Cover, move, resize, minimize and close the pin. Verify genuine window pixels and the selected monitor fallback.
- Start native SGLP with a usable pin. Confirm screen acquisition pauses and the pin resumes after the sender ends. Repeat with the pin closed while SGLP is active.
- On the physical fixture, confirm the LED order and color behavior visually. A GATT write alone does not establish optical acceptance.
