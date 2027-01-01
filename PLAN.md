# Plan

**Already working:** mirror and extra display, mouse and keyboard, touch as left click, 60 fps H.264, HTTPS, pairing codes, keyframe recovery.

## Phases, each tested on a Windows device before the next
1. **Foundation.** *(Done 2026-12-25.)* Replace `gst-launch` with a small helper process of our own, so bitrate, size and monitor can change while streaming. GStreamer's C code stays out of the network process.
2. **Smooth on weak Wi-Fi.** *(Built 2026-12-26. Sharp text confirmed on the Windows device, weak Wi-Fi and reconnect not yet.)* Bitrate that follows the network, paced sending, automatic reconnect, "data saver" mode, sharp text once motion stops, encoding on the CPU when the GPU cannot.
3. **Sound.** Stereo Opus, with a mute button.
4. **Clipboard and files.** *(Plain text built 2026-12-27.)* Text, images and rich text both ways. Files and folders by drag and drop, with progress.
5. **Displays.** *(Unplugging the mirrored monitor on GNOME built 2026-12-31.)* Switch monitors live, match the viewer's screen size, and remember the desktop's approval.
6. **Input.** *(Instant local cursor on GNOME built 2026-12-31.)* System shortcuts in fullscreen, Ctrl/Cmd swap, on-screen and non-English keyboards, right click, two-finger scroll, pinch zoom.
7. **Connecting.** Tailscale mode for different networks, devices remembered after a restart, QR code, finding hosts on the LAN.
8. **Always on.** Start at login, prevent sleep, wake the display, Wake-on-LAN.
9. **App.** *(Control window built 2026-12-27, `.deb` package 2027-01-01.)* `start`, `stop` and `status` commands, translations, copyable diagnostics, update checks.
10. **Hard Linux extras.** *(KDE Plasma, and view only on Sway and Hyprland, built 2026-12-27.)* Unlocking a locked GNOME session, HDR10, mouse and keyboard on Sway and Hyprland, NVIDIA, ARM64, H.265, 120 fps. Most of these need hardware or desktops beyond the current test laptop.

## Separate projects, not in this plan
- Windows host, macOS host, and native iPad, Android and desktop apps. Each needs its own capture, input and signing work, plus hardware to test on.

## Risks
- File transfer, clipboard and Tailscale give a paired device more reach. Each gets its own off switch, and uploads stay inside one folder.
- The programs will grow past today's 7 MB.
