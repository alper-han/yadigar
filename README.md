# Yadigar

A clipboard manager for Wayland and X11, built with Rust and GTK 4. Search your history, preview an item, and copy it again. **By default, only starred items survive a restart.**

<p align="center"><img src="docs/preview.gif" alt="Yadigar tour: browse images, turn a link into a QR code, preview files, star a note, search text and pause recording" width="800"></p>

- Search across text, images, links, files and favorites.
- Copy plain text by default, or choose **Copy formatted** to keep HTML when available.
- Preview code, images and media, generate QR codes, or copy file paths.
- Choose English or Turkish, follow your desktop theme, and set how long to keep history.

## Get started

### 1. Install

Download **one package** from the [latest release](https://github.com/alper-han/yadigar/releases/latest). Choose `x86_64` / `amd64` for Intel or AMD, or `aarch64` / `arm64` for 64-bit ARM. Not sure? Run `uname -m`.

Open a terminal in the folder containing your download and run the command for your system.

| System | Download | Install |
| --- | --- | --- |
| Debian 13, Ubuntu 26.04 | `.deb` | `sudo apt install ./yadigar_*.deb` |
| Fedora 44 or 45 | `.fc44` or `.fc45` RPM matching your version | `sudo dnf install ./yadigar-*.fc*.rpm` |
| openSUSE Tumbleweed | `.tw.` RPM | `sudo zypper install --allow-unsigned-rpm ./yadigar-*.tw.*.rpm` |
| Arch Linux, Arch Linux ARM | `.pkg.tar.zst` | `sudo pacman -U ./yadigar-*.pkg.tar.zst` |

**Prefer a portable app?** Download the `.AppImage` instead. Keep it in a permanent folder and run:

```sh
chmod +x ./yadigar-*.AppImage
./yadigar-*.AppImage show
```

<details>
<summary>Verify your download before installing</summary>

Download `SHA256SUMS` and `SHA256SUMS.sig` from the same release into the folder with your package.

Save the [Ed25519 public key](yadigar.pub) as `yadigar.pub` in the same directory. On first use, confirm its SHA-256 fingerprint with the maintainer through a separate channel. Keep the verified key for future releases.

```sh
openssl pkey -pubin -in yadigar.pub -outform DER | sha256sum
```

Verify the signed manifest and the package before installing:

```sh
openssl pkeyutl -verify -rawin -pubin -inkey yadigar.pub -in SHA256SUMS -sigfile SHA256SUMS.sig
sha256sum --check --strict --ignore-missing SHA256SUMS
```

Check that the signature is valid and **your exact file** is listed as `OK`.

</details>

<details>
<summary>Nix and Home Manager</summary>

To install with Nix, run:

```sh
nix profile add github:alper-han/yadigar
```

For Home Manager, add `inputs.yadigar.url = "github:alper-han/yadigar";` to your flake and pass `inputs` to your Home Manager module:

```nix
{ inputs, ... }: {
  imports = [ inputs.yadigar.homeManagerModules.default ];
  programs.yadigar.enable = true;
  # Optional: never read or write saved favorites.
  programs.yadigar.settings.favorites = "session";
}
```

The module starts Yadigar with your session when systemd user services are enabled. For desktop autostart instead, set `programs.yadigar.autostart = true;`. Don’t add a second startup command.

</details>

### 2. Open Yadigar

Launch **Yadigar** from your app menu or run `yadigar show`. If you started the AppImage above, you’re ready to go.

Copy some text, open Yadigar again and press **Enter** to copy the selected item. Paste it into another app with **Ctrl+V**.

### 3. Set up a shortcut

- Bind **Super+V** to `yadigar toggle` in your desktop’s keyboard settings.
- To start recording at login, add `yadigar daemon` to your startup apps. Systemd is optional.

If you use the AppImage, replace `yadigar` in these commands with the full path to your `.AppImage` file.

## Everyday use

| Action | Shortcut |
| --- | --- |
| Search history | Start typing |
| Switch categories | **Tab** |
| Select an item | **Arrow keys** |
| Preview an item | **Space** with an empty search |
| Copy and close | **Enter** |
| Pause or resume recording | **Ctrl+P** |
| Change how long to keep history | **Ctrl+R** |

Right-click an item for more actions. **Clear** removes unstarred items without changing the system clipboard.

<details>
<summary>Missing items or previews?</summary>

- Run `yadigar status` to check recording. On some Wayland desktops, including GNOME, background capture may be limited. `focus-only` means Yadigar only sees changes while focused.
- If the panel says **New copies aren’t being saved**, Yadigar lost its clipboard connection and is reconnecting. Items copied in the meantime are not added.
- History holds up to 750 unstarred items or 128 MiB. Temporary favorites have a separate limit of the same size. Items over 32 MiB are skipped.
- Video frames and audio waveforms require FFmpeg with `fd:` support.

</details>

## Privacy

History stays in memory. By default, starred items are saved locally **without encryption**. To keep favorites in memory only, choose **Settings → Favorites → This session only**.

Pause before copying passwords. Pausing doesn’t erase existing history or stop other clipboard managers.

<details>
<summary>What happens to saved favorites in session-only mode?</summary>

Saved favorites stay on disk but are hidden. New favorites are kept in memory until Yadigar quits. Switching back restores saved favorites and turns temporary ones into ordinary history without saving them.

To enforce session-only mode, set `favorites=session` under `[yadigar]` in `~/.config/yadigar/config.ini`.

</details>

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE). Icons: [Material Symbols](data/icons/NOTICE).
