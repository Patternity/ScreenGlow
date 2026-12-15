ScreenGlow @VERSION@ for macOS (Apple silicon, macOS 14 or later)

Move ScreenGlow.app anywhere you like, for example to Applications, and open it.

First start: this build is not signed with an Apple developer certificate, so
macOS refuses to open a downloaded copy. Try to open it once, then choose
System Settings -> Privacy & Security -> Open Anyway.

Permissions: macOS asks for them when they are needed first.
  Bluetooth                              to reach your lights
  Screen & System Audio Recording        to see the colors of the screen and to
                                         react to playing audio
Both are in System Settings -> Privacy & Security. Start ScreenGlow again after
allowing screen recording. Another build counts as another program: macOS may
ask again, and an old entry in the list may have to be removed first.

ScreenGlow has an item in the menu bar. While its window is hidden it has no
icon in the Dock; open the window from the menu bar or open ScreenGlow again.

Settings, state and credentials: ~/Library/Application Support/ScreenGlow
Logs:                            ~/Library/Logs/ScreenGlow

Settings -> Startup & Behavior turns the start at login on or off. The program
does not update itself on macOS: replace ScreenGlow.app with a newer one.

Diagnostics in Terminal (the permissions of Terminal apply then):
  ScreenGlow.app/Contents/MacOS/screenglow-cli --help

To remove ScreenGlow: turn off the start at login, quit it, delete the
application and, if you like, the folders above.

License: GNU General Public License version 3 only. License texts and the
source commit are in ScreenGlow.app/Contents/Resources.
