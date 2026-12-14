# Virtual display architecture

The existing Screen record owns spatial identity and geometry. Its binding is optional and can represent a physical output, foreground window, session-local pin or built-in calibration pattern. A virtual display is a normal Screen with an independent identity and can be created without any corresponding monitor. Use **+ Add → Virtual display**, then the Room inspector to choose or clear the source and select the display.

The capture identity is separate from the plan key. A monitor rebind preserves position, orientation, dimensions and Listener Anchor association. Source changes can reuse the same plan when palette band topology stays compatible. Changed geometry retires only affected display plans. Shared fixture, room or projection changes can still affect all plans.

Direct mode uses the selected room display. Virtual mode can opt into **Blend room displays**, with at most four enabled, available display contributions including the selected display. It averages the screen-derived base frames, so adding a display does not add brightness. The selected display supplies the display-relative compositor masks. Distinct monitor and calibration inputs can run concurrently. Equal capture inputs reuse the reduced frame and analysis. Window aliases can share the active capture; supplementary displays configured for a different window use their bound monitor when available. Fully independent simultaneous window capture remains outside the verified implementation.

See [migration](CONFIGURATION_V3.md) and [window capture](WINDOW_CAPTURE_REPORT.md).
