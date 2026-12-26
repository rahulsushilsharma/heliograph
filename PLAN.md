# Plan

**Already working:** mirror and extra display, mouse and keyboard, touch as left click, 60 fps H.264, HTTPS, pairing codes, keyframe recovery.

## Phases, each tested on a Windows device before the next
1. **Foundation.** *(Done 2026-12-25.)* Replace `gst-launch` with a small helper process of our own, so bitrate, size and monitor can change while streaming. GStreamer's C code stays out of the network process.
2. **Smooth on weak Wi-Fi.** *(Bitrate, pacing, reconnect and sharp text built 2026-12-26, not yet tested on the Windows device. The rest is open.)* Bitrate that follows the network, paced sending, automatic reconnect, H.265 with H.264 and software fallback, 120 fps, "best quality" and "data saver" modes, sharp text once motion stops.
3. **Sound.** Stereo Opus, with a mute button.
4. **Clipboard and files.** Text, images and rich text both ways. Files and folders by drag and drop, with progress.
5. **Displays.** Switch monitors live, match the viewer's screen size, and remember GNOME's approval.
6. **Input.** Instant local cursor, system shortcuts in fullscreen, Ctrl/Cmd swap, on-screen and non-English keyboards, right click, two-finger scroll, pinch zoom.
7. **Connecting.** Tailscale mode for different networks, devices remembered after a restart, QR code, finding hosts on the LAN, custom port.
8. **Always on.** Start at login, prevent sleep, wake the display, Wake-on-LAN.
9. **App.** `start`, `stop` and `status` commands, a control window, translations, copyable diagnostics, a `.deb` package, update checks.
10. **Hard Linux extras.** Unlocking a locked GNOME session, HDR10, KDE, Sway, Hyprland, NVIDIA, ARM64. Most of these need hardware or desktops beyond the current test laptop.

## Separate projects, not in this plan
- Windows host, macOS host, and native iPad, Android and desktop apps. Each needs its own capture, input and signing work, plus hardware to test on.

## Risks
- File transfer, clipboard and Tailscale give a paired device more reach. Each gets its own off switch, and uploads stay inside one folder.
- The program will grow past today's 6 MB.
