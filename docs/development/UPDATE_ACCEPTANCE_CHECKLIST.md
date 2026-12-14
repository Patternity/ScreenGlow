# Software update acceptance (native Linux and native Windows)

Automated and Proton results are in [UPDATE_SYSTEM_REPORT.md](UPDATE_SYSTEM_REPORT.md). The items below
need a real desktop, real Windows, or a real GitHub release. Use a **copy** of the program in a scratch
folder and, until the official channel exists, a test build whose `release-trust.json` lists a **test**
key and a test repository. Never put such a build into the user's normal program folder.

## Prerequisite: a test release channel

1. In a throwaway branch, set `release-trust.json` to a test repository you own (for example a private
   fork) and a **test** public key. Build that "old" version (for example 0.1.0).
2. Raise the version (for example 0.1.1), package it with `tools/package-release.sh` and sign it with
   the test key.
3. Upload the ZIPs, manifest and `.sig` to a release `v0.1.1` of the test repository. Draft releases
   are invisible to the API, so mark it as published in that test repository only.
4. Delete the branch and the test release afterwards. Never commit test keys or test repositories.

## Linux (GNOME on X11)

1. **Fail closed.** Open the official 0.1.0 build: **Settings → Software Updates** says no official
   channel is configured, and no network request is made (check with `ss -tp`).
2. **Check.** Open the test-channel 0.1.0 build:
   - **Check for updates** shows 0.1.1, release notes, the size and a status-bar notice;
   - "Automatically check" defaults on, "Automatically install" off, channel Stable;
   - with the network unplugged, the check fails quietly: lighting, tray and SGLP keep working.
3. **Update & Restart** while lighting runs and the window is in the tray:
   - a progress bar shows the download, the window closes and the LunaLight is released;
   - 0.1.1 starts with lighting on and in the tray, and the status bar says "Updated to ScreenGlow 0.1.1";
   - the room, LunaLight geometry and pixel layout, Glow Events, Color Enhancement, Game Integration and
     the pairing token (`sha256sum ~/.local/state/screenglow/credentials/sglp-token` before and after)
     are unchanged;
   - the login autostart entry still starts the same path.
4. **Power intent.** Before updating, switch the lamp off in ScreenGlow. After the update it stays off
   until you switch it on.
5. **Single instance.** Start the program again during the update (between the window closing and
   0.1.1 appearing): the launch reports "being updated" and exits.
6. **Failed version.** Publish 0.1.2 whose `screenglow-cli` fails its self-test (for example built with
   a different `version`). The update rolls back to 0.1.1, which restarts with the message "rolled
   back". Automatic installation then skips 0.1.2.
7. **Read-only folder.** `chmod a-w` the program folder. Settings offers the verified download for a
   manual update instead of "Update & Restart".
8. **Install on quit.** Turn on automatic installation and quit from the tray: the next start runs the
   new version. Ending the session (SIGTERM) does not install.

## Windows 10/11 (native; Proton does not count)

1. Extract the test-channel 0.1.0 ZIP to `D:\Tools\Screen Glow\` (spaces) as a **standard user**.
2. Run Linux items 2 and 3, and confirm the following:
   - no UAC prompt or console window appears, and the update replaces both `screenglow.exe` and
     `screenglow-cli.exe`;
   - `%LOCALAPPDATA%\ScreenGlow\config.json` is unchanged;
   - `icacls %LOCALAPPDATA%\ScreenGlow\credentials\sglp-token` still lists only your account;
   - `reg query HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v ScreenGlow` still points to the
     same `screenglow.exe` and autostart works at the next sign-in;
   - the restarted window comes to the foreground or stays in the notification area as before.
3. **Locked executable.** Run a second `screenglow-cli.exe --headless --config-root C:\scratch`
   (isolated profile, same folder) while updating. The update must either succeed or roll back
   completely. Note which happens; Windows allows renaming a running executable.
4. **Interruption.** During "Update & Restart", end `screenglow-updater.exe` in Task Manager. The next
   start of ScreenGlow either completes or rolls back the update, never a mix, and the program starts.
5. **Antivirus.** With Microsoft Defender active, the update and restart complete. Record any
   SmartScreen prompt for the unsigned executables (Authenticode signing is not part of this work).
6. **Removal.** Delete the program folder and `%LOCALAPPDATA%\ScreenGlow\state\updates`. Nothing else
   from the update remains.
