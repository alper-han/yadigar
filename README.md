# Yadigar

A clipboard manager for Wayland and X11, built with Rust and GTK 4. Search your history, preview an item, and copy it again. **By default, only starred items survive a restart.**

<p align="center"><img src="docs/preview.gif" alt="Yadigar tour: browse images, turn a link into a QR code, preview files, star a note, search text and pause recording" width="800"></p>

- Search across text, images, links, files and favorites.
- Copy plain text by default, or choose **Copy formatted** to keep HTML when available.
- Preview code, images and media, generate QR codes, or copy file paths.
- Choose English or Turkish, follow your desktop theme, and set how long to keep history.

## Get started

Download one package from [Releases](https://github.com/alper-han/yadigar/releases), plus `SHA256SUMS` and `SHA256SUMS.sig`, to an empty directory. Choose `amd64` / `x86_64` for Intel or AMD, or `arm64` / `aarch64` for 64-bit ARM.

Save the [Ed25519 public key](yadigar.pub) as `yadigar.pub` in the same directory. On first use, confirm its SHA-256 fingerprint with the maintainer through a separate channel. Keep the verified key for future releases.

```sh
openssl pkey -pubin -in yadigar.pub -outform DER | sha256sum
```

Verify the signed manifest and the package before installing:

```sh
openssl pkeyutl -verify -rawin -pubin -inkey yadigar.pub -in SHA256SUMS -sigfile SHA256SUMS.sig
sha256sum --check --strict --ignore-missing SHA256SUMS
```

Check that **your exact file** is listed as `OK`. Run only the matching command:

```sh
sudo apt install ./yadigar_*.deb               # Debian 13 / Ubuntu 26.04
sudo dnf install ./yadigar-*.fc*.rpm           # Fedora
sudo zypper install --allow-unsigned-rpm ./yadigar-*.tw.*.rpm  # Tumbleweed
sudo pacman -U ./yadigar-*.pkg.tar.zst         # Arch Linux / Arch Linux ARM
chmod +x ./yadigar-*.AppImage && ./yadigar-*.AppImage show
```

With Nix, run this from the project directory:

```sh
nix profile add .
yadigar show
```

Bind **Super+V** (or any shortcut you like) to `yadigar toggle` in your desktop settings. To record from login, add `yadigar daemon` to your desktop’s startup apps. Systemd is optional.

<details>
<summary>Home Manager</summary>

Add `inputs.yadigar.url = "path:/absolute/path/to/yadigar";` to your flake and pass `inputs` to your Home Manager module:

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

## Everyday use

Start typing to search. Use **Tab** to switch categories and the **arrow keys** to select an item. Press **Space** with an empty search to preview, or **Enter** to copy and close. Paste in the destination app with **Ctrl+V**. Right-click an item for more actions.

**Ctrl+P** pauses or resumes recording. **Ctrl+R** changes how long items stay in history. **Clear** removes unstarred items without changing the system clipboard.

**Privacy:** History stays in memory. By default, stars are saved locally **without encryption**. Choose **Settings → Favorites → This session only** to hide saved stars and keep new ones in memory until Yadigar quits. Switching back restores saved stars without saving temporary ones; they become ordinary history. To enforce session-only mode, set `favorites=session` under `[yadigar]` in `~/.config/yadigar/config.ini`.

Pause before copying passwords. Pausing doesn’t erase existing history or stop other clipboard managers.

<details>
<summary>Missing items or previews?</summary>

- Run `yadigar status` to check recording. On some Wayland desktops, including GNOME, background capture may be limited. `focus-only` means Yadigar only sees changes while focused.
- History holds up to 750 unstarred items or 128 MiB. Temporary favorites have a separate limit of the same size. Items over 32 MiB are skipped.
- Video frames and audio waveforms require FFmpeg with `fd:` support.

</details>

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE). Icons: [Material Symbols](data/icons/NOTICE).
