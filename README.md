# ![Heliograph](assets/header.svg)

Use any device with a browser as a wireless screen for your Linux laptop, and control the laptop from it. The other device needs no app. Heliograph is a small Rust program that streams over your own network, with no account and no cloud.

Website: [heliograph.rahulsharma.app](https://heliograph.rahulsharma.app)

- Mirrors a monitor, or adds a virtual one as extra space.
- Sends mouse, keyboard and touch back to the laptop.
- H.264 at up to 60 frames per second, encoded on the GPU, or on the CPU if the GPU cannot.
- Follows the speed of your Wi-Fi, reconnects by itself, and sharpens text as soon as the picture stands still.
- Encrypted, with one-time pairing codes.

**Early version.** It is tested on one laptop (Ubuntu 26.04, GNOME 50, AMD graphics) with Chrome on Windows as the viewer. There is no sound, clipboard or file transfer yet. See [PLAN.md](PLAN.md).

## Requirements

- GNOME on Wayland. Other desktops and X11 do not work yet.
- GStreamer 1.28 is what it is tested with. On Ubuntu 26.04:

```sh
sudo apt install gstreamer1.0-pipewire gstreamer1.0-plugins-base gstreamer1.0-plugins-bad gstreamer1.0-plugins-extra
```

The last package holds the VA-API encoder for the GPU. Without it, or without a GPU that can encode H.264, Heliograph uses the CPU.

## Download

For Ubuntu 26.04 on x86-64, with the packages above installed:

```sh
curl -LO https://github.com/rahulsushilsharma/heliograph/releases/latest/download/heliograph-linux-x86_64.tar.gz
tar xzf heliograph-linux-x86_64.tar.gz
cd heliograph-linux-x86_64
./heliograph-app
```

To add it to the GNOME app list, from the same folder:

```sh
install -Dt ~/.local/bin heliograph heliograph-encoder heliograph-app
install -Dm644 -t ~/.local/share/applications heliograph.desktop
install -Dm644 -t ~/.local/share/icons/hicolor/scalable/apps heliograph.svg
```

If it does not appear or start, log out and in once, so GNOME finds `~/.local/bin`.

## Build

Needs Rust from [rustup](https://rustup.rs), which picks the right version by itself, and the GStreamer headers:

```sh
sudo apt install libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev
cargo build --release
```

This builds two programs that must stay in the same folder. `heliograph` talks to the network. It starts `heliograph-encoder`, which captures and encodes the screen.

### Desktop app

The app in `app/` is a window around the same program, so you need no terminal. It is optional and built on its own, because its [GPUI](https://gpui.rs) toolkit is large:

```sh
sudo apt install libfontconfig-dev libwayland-dev libxkbcommon-dev
cd app && cargo build --release && cd ..
```

This puts `heliograph-app` next to the other two programs. To add it to the GNOME app list:

```sh
install -Dt ~/.local/bin target/release/heliograph target/release/heliograph-encoder target/release/heliograph-app
install -Dm644 -t ~/.local/share/applications assets/heliograph.desktop
install -Dm644 assets/icon.svg ~/.local/share/icons/hicolor/scalable/apps/heliograph.svg
```

If it does not appear or start, log out and in once, so GNOME finds `~/.local/bin`.

## Use

Open Heliograph from the app list, or run it in a terminal:

```sh
./target/release/heliograph
```

1. In the GNOME dialog, pick the monitor and switch on **Allow Remote Interaction**. Without that switch the display is view only.
2. On the other device, in the same network, open the printed `https://` address.
3. Accept the certificate warning. See [Security](#security) for why it appears.
4. Type the pairing code, then click the picture to take control. Switching to another window gives control back.

**Full screen** also sends system keys such as Alt+Tab and the Windows key, in Chrome and Edge. Hold Esc to leave. Windows never hands over Ctrl+Alt+Del or Win+L.

**Data saver** shows 30 frames per second instead of up to 60.

One device can watch at a time. A new one takes over.

| Option | Effect |
|---|---|
| `--extend` | Adds a 1920x1080 virtual display instead of mirroring |
| `--software` | Encodes on the CPU, for when the GPU driver misbehaves |
| `--port PORT` | Uses another port than 8471 |
| `--test-pattern` | Streams a moving ball, without asking GNOME for the screen |
| `--no-pairing` | Lets everyone on the network in. Only for testing |
| `--control` | For the desktop app: prints one event per line, and stops when its input closes |

If the page does not open or stays on "Connecting", check the laptop's firewall. The page uses TCP port 8471, and the video a random UDP port.

## Security

A paired device can see your screen and, if you allowed it, type on your laptop. So use Heliograph only on networks you trust.

- The certificate is self-signed, because no authority signs one for a private address. To rule out someone in between, compare the SHA-256 fingerprint in the browser with the one in the terminal or the app before you accept it.
- A pairing code works once. Pairing lasts until Heliograph stops.
- The key and certificate are kept in `~/.local/share/heliograph/`.
- All code that faces the network is Rust, apart from the cryptography in `ring`. GStreamer, which is C, runs in the separate encoder program.

Report security problems privately through the **Security** tab on GitHub, not in a public issue.

## Test

```sh
cargo test --workspace                       # everything, encoding on the CPU
GPU=1 cargo test -p heliograph-encoder       # the encoder tests on the GPU
cd app && cargo test                         # the desktop app
```

## License

[MIT](LICENSE). The Geist fonts in `app/fonts` are under the [SIL Open Font License](app/fonts/OFL.txt).
