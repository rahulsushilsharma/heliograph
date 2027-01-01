# ![Heliograph](assets/header.svg)

Use any device with a browser as a wireless screen for your Linux laptop, and control the laptop from it. The other device needs no app. Heliograph is a small Rust program that streams over your own network, with no account and no cloud.

Website: [heliograph.rahulsharma.app](https://heliograph.rahulsharma.app). Article: [98% of my screen stream was padding](https://heliograph.rahulsharma.app/padding).

- Mirrors a monitor, or adds a virtual one as extra space.
- Sends mouse, keyboard and touch back to the laptop.
- Shares copied text both ways.
- Moves the mouse pointer without delay, on GNOME with PipeWire 1.6 or later.
- H.264 at up to 60 frames per second, encoded on the GPU, or on the CPU if the GPU cannot.
- Follows the speed of your Wi-Fi, reconnects by itself, and sharpens text as soon as the picture stands still.
- Encrypted, with one-time pairing codes.

**Early version.** It is tested on one laptop with AMD graphics, and Chrome on Windows as the viewer. There is no sound or file transfer yet. See [PLAN.md](PLAN.md).

## Requirements

A 64-bit x86 Linux from 2024 or later, with a Wayland desktop. X11 does not work.

| Desktop | Mirror | Add a display | Mouse and keyboard | Tested with |
|---|---|---|---|---|
| GNOME | yes | yes | yes | GNOME 50, in daily use |
| KDE Plasma 6.1 or later | yes | yes | yes | Plasma 6.6, in a test session |
| Sway | yes | no | no | Sway 1.11, in a test session |
| Hyprland | yes | no | no | Hyprland 0.53, in a test session |
| COSMIC | should | unknown | should | not tested |

Plasma 6.6 mirrors all monitors together as one picture if there are several.

On GNOME with one monitor, you can unplug that monitor while you mirror it. The picture stays, and everything open moves along. Elsewhere, or with several monitors, unplugging the mirrored one ends the picture until you share again.

Heliograph also needs a few GStreamer packages, which capture and encode the screen. The `.deb` package [below](#download) installs them by itself:

```sh
# Ubuntu 26.04
sudo apt install gstreamer1.0-pipewire gstreamer1.0-plugins-base gstreamer1.0-plugins-bad gstreamer1.0-plugins-extra

# Ubuntu 24.04, Linux Mint 22, Debian 13
sudo apt install gstreamer1.0-pipewire gstreamer1.0-plugins-base gstreamer1.0-plugins-bad

# Fedora
sudo dnf install --allowerasing pipewire-gstreamer gstreamer1-plugins-base gstreamer1-plugins-bad-free gstreamer1-plugin-openh264 openh264

# Arch Linux
sudo pacman -S gst-plugin-pipewire gst-plugins-base gst-plugins-bad gst-plugin-va
```

The desktop app uses GTK 4, which GNOME brings along. On other desktops, install it: `libgtk-4-1` on Ubuntu, Mint and Debian, `gtk4` on Fedora and Arch Linux.

Without a GPU that can encode H.264 through VA-API, Heliograph uses the CPU. NVIDIA cards and a standard Fedora are such cases.

## Download

### Ubuntu 24.04 or later, Linux Mint 22, Debian 13

```sh
curl -LO https://github.com/rahulsushilsharma/heliograph/releases/latest/download/heliograph-linux-x86_64.deb
sudo apt install ./heliograph-linux-x86_64.deb
```

Then open Heliograph from the app list. It does not update by itself: run the same commands again for a new version. `sudo apt remove heliograph` removes it. If you added an older download to the app list before, delete it first, because it would still start instead:

```sh
rm -f ~/.local/bin/heliograph{,-encoder,-app} ~/.local/share/applications/heliograph.desktop
```

### Other distributions

With the packages above installed:

```sh
curl -LO https://github.com/rahulsushilsharma/heliograph/releases/latest/download/heliograph-linux-x86_64.tar.gz
tar xzf heliograph-linux-x86_64.tar.gz
cd heliograph-linux-x86_64
./heliograph-app
```

To add it to the app list, from the same folder:

```sh
install -Dt ~/.local/bin heliograph heliograph-encoder heliograph-app
install -Dm644 -t ~/.local/share/applications heliograph.desktop
install -Dm644 -t ~/.local/share/icons/hicolor/scalable/apps heliograph.svg
```

If it does not appear or start, log out and in once, so the desktop finds `~/.local/bin`.

## Build

Needs Rust from [rustup](https://rustup.rs), which picks the right version by itself, and the GStreamer and PipeWire headers. On Ubuntu and Debian:

```sh
sudo apt install libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev libpipewire-0.3-dev libclang-dev
cargo build --release
```

This builds two programs that must stay in the same folder. `heliograph` talks to the network. It starts `heliograph-encoder`, which captures and encodes the screen.

### Desktop app

The app in `app/` is a window around the same program, so you need no terminal. It is optional, and needs the GTK 4 headers:

```sh
sudo apt install libgtk-4-dev
cargo build --release --workspace
```

This puts `heliograph-app` next to the other two programs. To add it to the app list:

```sh
install -Dt ~/.local/bin target/release/heliograph target/release/heliograph-encoder target/release/heliograph-app
install -Dm644 -t ~/.local/share/applications assets/heliograph.desktop
install -Dm644 assets/icon.svg ~/.local/share/icons/hicolor/scalable/apps/heliograph.svg
```

If it does not appear or start, log out and in once, so the desktop finds `~/.local/bin`.

## Use

Open Heliograph from the app list, or run it in a terminal:

```sh
./target/release/heliograph
```

1. In your desktop's dialog, pick the monitor if it asks for one, and allow remote control. On GNOME that is the switch **Allow Remote Interaction**. Without it the display is view only.
2. On the other device, in the same network, open the printed `https://` address.
3. Accept the certificate warning. See [Security](#security) for why it appears.
4. Type the pairing code, then click the picture to take control. Switching to another window gives control back.

**Full screen** also sends system keys such as Alt+Tab and the Windows key, in Chrome and Edge. Hold Esc to leave. Windows never hands over Ctrl+Alt+Del or Win+L.

**Clipboard:** text you copy on the laptop can be pasted on the other device, and the other way round with Ctrl+V while you control the laptop. Pasting from a menu with the mouse uses the text from the last Ctrl+V. Only plain text up to 256 KB is shared, not pictures or files. It needs mouse and keyboard access, and on GNOME the switch **Allow Clipboard Access**, which is on by default.

**Data saver** shows 30 frames per second instead of up to 60.

One device can watch at a time. A new one takes over.

| Option | Effect |
|---|---|
| `--extend` | Adds a 1920x1080 virtual display instead of mirroring |
| `--software` | Encodes on the CPU, for when the GPU driver misbehaves |
| `--port PORT` | Uses another port than 8471 |
| `--test-pattern` | Streams a moving ball, without asking for the screen |
| `--no-clipboard` | Keeps the clipboards apart |
| `--no-pairing` | Lets everyone on the network in. Only for testing |
| `--control` | For the desktop app: prints one event per line, and stops when its input closes |

If the page does not open or stays on "Connecting", check the laptop's firewall. The page uses TCP port 8471, and the video a random UDP port.

## Security

A paired device can see your screen and, if you allowed it, type on your laptop. While it watches, it also gets the text you copy, except from password managers that mark it as secret. `--no-clipboard` turns that off. So use Heliograph only on networks you trust.

- The certificate is self-signed, because no authority signs one for a private address. To rule out someone in between, compare the SHA-256 fingerprint in the browser with the one in the terminal or the app before you accept it.
- A pairing code works once. Pairing lasts until Heliograph stops.
- The key and certificate are kept in `~/.local/share/heliograph/`.
- All code that faces the network is Rust, apart from the cryptography in `ring` and `aws-lc`. GStreamer, which is C, runs in the separate encoder program.

Report security problems privately through the **Security** tab on GitHub, not in a public issue.

## Test

```sh
cargo test --workspace                       # everything with the app, encoding on the CPU
GPU=1 cargo test -p heliograph-encoder       # the encoder tests on the GPU
```

## License

[MIT](LICENSE).
