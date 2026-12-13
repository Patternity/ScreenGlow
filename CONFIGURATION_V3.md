# Configuration format 3

ScreenGlow reads legacy Python rooms and Rust formats 1 and 2. Format 3 persists a room display ID and an optional independent image binding. During upgrade, a legacy display's output name seeds its ID once and initializes its physical binding. This keeps existing selected-display and Listener Anchor references valid. Rebinding a monitor later leaves that ID and geometry intact. Newly created virtual and manually added displays receive independent IDs. Window handles are never serialized.

The existing versioned loader keeps a collision-free original backup, such as config.v2.json, before the next successful format 3 save. Reloading format 3 leaves existing bindings and IDs intact. An empty binding can be saved on a virtual display. Existing light dimensions, hardware ordering, point layouts, audio routes and event rules are preserved by migration.

For a pinned or foreground window the last physical binding, when present, is its fallback. The selected display remains the spatial reference. Direct evaluates that selected display; Virtual can combine up to four display contributions as described in [Virtual display architecture](VIRTUAL_DISPLAY_REPORT.md).
