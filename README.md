# lightweight-workspace *(working name)*

A small Rust host that turns a Linux laptop's screen into a wireless mirrored or extra display, viewed and controlled from a browser.

## Prototype

Mirrors a monitor on GNOME Wayland, or adds a 1920x1080 virtual one, and streams it over HTTPS to a browser on another device in the same network. Click the picture to send mouse and keyboard input; switching to another window stops it.

**Full screen** also sends system keys such as Alt+Tab and the Windows key, in Chrome and Edge. Hold Esc to leave. Windows never hands over Ctrl+Alt+Del or Win+L.

**Data saver** shows 30 frames per second instead of up to 60, which eases the work for the viewing device.

```sh
cargo build --release                                    # see Building
./target/release/lightweight-workspace                   # see below, then open the printed URL
./target/release/lightweight-workspace --extend          # extra virtual display instead of a mirror
./target/release/lightweight-workspace --test-pattern    # moving ball, no dialog
```

In the GNOME dialog, pick the monitor to mirror and switch on **Allow Remote Interaction** before approving. Without that switch the display is view only.

On the other device, open the printed `https://` URL and accept the certificate warning once. The certificate is self-signed, so do this on a network you trust, or compare its SHA-256 fingerprint with the one in the terminal first. Then type the pairing code. A code works once, and pairing lasts until the host stops.

`--no-pairing` skips the code. Anyone on the same network can then see the screen, and control it if remote interaction is on. Use it only for testing on a network you trust.

The key and certificate are kept in `~/.local/share/lightweight-workspace/`.

Needs GStreamer with the `pipewiresrc` and `vah264enc` elements, and a GPU with VA-API H.264 encoding.

### Building

Needs Rust 1.92 or newer, and the GStreamer headers:

```sh
sudo apt install libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev
```

This builds two programs that must stay in the same folder. `lightweight-workspace` talks to the network. It starts `lightweight-workspace-encoder`, which captures and encodes the screen.

## Next steps

See [PLAN.md](PLAN.md).
