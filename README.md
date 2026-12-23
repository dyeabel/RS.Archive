<p align="center"><img src=".github/assets/logo.png" width="104" alt="RustyRAR logo"></p>

<h1 align="center">RustyRAR</h1>

<p align="center"><b>A fast, memory-safe archive manager for Windows and Linux.</b><br>
Written in Rust. <a href="#linux">Build the native Linux app</a>.</p>

<p align="center">Based on <a href="https://github.com/Sujalx77/Rustyrar">RustyRAR by Sujalx7</a>, continued here with fixes for data loss and crashes.</p>

<p align="center">
  <a href="https://github.com/dyeabel/Rustyrar/releases/latest"><img src="https://img.shields.io/github/v/release/dyeabel/Rustyrar?label=version&color=c2410c" alt="Latest release"></a>
  <a href="https://github.com/dyeabel/Rustyrar/releases"><img src="https://img.shields.io/github/downloads/dyeabel/Rustyrar/total?label=downloads&color=c2410c" alt="Total downloads"></a>
  <a href="https://github.com/dyeabel/Rustyrar/stargazers"><img src="https://img.shields.io/github/stars/dyeabel/Rustyrar?style=flat&label=stars&color=c2410c" alt="GitHub stars"></a>
  <img src="https://img.shields.io/badge/Windows-10%20%7C%2011-c2410c" alt="Windows 10 and 11">
  <img src="https://img.shields.io/badge/Rust-Tauri%20v2-c2410c" alt="Built with Rust and Tauri v2">
  <img src="https://img.shields.io/badge/license-MIT-c2410c" alt="MIT license">
</p>

<p align="center">
  <img src=".github/assets/hero.png" alt="RustyRAR browsing a ZIP archive with compression ratios, archive scope filters, and action toolbar">
</p>

<div align="center">

### Download

Get the installer or the portable ZIP from the **[latest release](https://github.com/dyeabel/Rustyrar/releases/latest)**.

</div>

> [!IMPORTANT]
> RustyRAR is published only here on [GitHub Releases](https://github.com/dyeabel/Rustyrar/releases). The installer runs per-user without requiring administrator privileges, adds Start Menu shortcuts, registers **"Open with RustyRAR"** in Windows Explorer, and updates itself. The portable ZIP runs from any folder: unpack it and start `rustyrar-desktop.exe`. It updates itself too, and its settings stay in the `data` folder beside it.

<table align="center">
  <tr>
    <td align="center" width="25%"><h3>8+</h3>archive formats<br><sub>ZIP, RAR, 7Z, TAR, GZ, ZST</sub></td>
    <td align="center" width="25%"><h3>1 MB</h3>buffered ZIP I/O<br><sub>+ Rayon &amp; multi-threaded Zstd</sub></td>
    <td align="center" width="25%"><h3>AES-256</h3>encrypted archives<br><sub>create &amp; extract safely</sub></td>
    <td align="center" width="25%"><h3>0</h3>ads, popups, or telemetry<br><sub>free and open source</sub></td>
  </tr>
</table>

## Standalone Extraction Box

Select files, folders, or archives in Windows Explorer, right-click them, and use the **RustyRAR** menu: **Add to .zip Archive** packs the whole selection into one archive, and **Extract Here** or **Extract to Folder** extracts every selected archive. That launches a compact, WinRAR-style progress box without opening the full window — complete with **Elapsed time**, **Time left (ETA)**, live **Speed**, **Background**, **Pause / Resume**, and **Cancel**.

<p align="center">
  <img src=".github/assets/extract-box.png" width="44%" alt="RustyRAR standalone compact extraction progress window">
  &nbsp;&nbsp;
  <img src=".github/assets/extract-done.png" width="44%" alt="RustyRAR standalone extraction completed window">
</p>

## Why RustyRAR

- **Clean, non-freezing UI.** Compression, extraction, previews, and integrity checks run off the UI thread with instant **Pause / Resume** and cooperative **Cancel**.
- **Built-in updates.** RustyRAR downloads a new version in the background and installs it when you click **Restart to Update**. If the installation fails, the previous version stays. You can turn automatic downloads off in **Settings**.
- **Edit archives in place.** Add, delete, rename, and move entries in ZIP, 7Z, and TAR archives without repacking them by hand. The changed archive is checked before it replaces the original.
- **Split archives.** Cut ZIP and 7Z archives into parts for e-mail or FAT32 (`name.zip.001`, `name.zip.002`, ...). Open any part to work with the whole archive; 7-Zip reads them too.
- **Checked after packing.** New archives are read back and compared with the files. If you want, the originals then go to the Recycle Bin, and only those that are safely in the archive.
- **Several archives at once.** Drop them on the window: each is extracted into a new folder, and failed ones can be tried again.
- **Open and edit files in the archive.** Double click opens a file in its usual program, **Open With...** in any other, and **F4** in the text editor from the settings. When you save the file there, RustyRAR offers to put it back into the archive.
- **Archives in archives.** An archive inside another one opens in the same window, however deep, and what you change in it can go back into the outer one. **Open as Archive** does the same with files such as `.docx` or `.jar`.
- **Nothing gets overwritten unasked.** When extracted files already exist, replace them, skip them, or keep both.
- **Folders, sorting, and details.** Walk through the folders of an archive or switch to a flat view, sort by any column, and see everything about the archive and the selection in the **Info** pane.
- **Checksums.** CRC-32 and SHA-256 of any files, from the Tools menu or from Explorer.
- **Supported archives only.** The disk browser hides unrelated files (images, videos, etc.) so folders stay focused on archives you can open and extract.
- **Quick Look preview.** Inspect text, source code, images, or binary hex dumps right inside an archive before extracting.
- **Drag and drop both ways.** Drop archives to open them, drop files or folders to compress them or add them to the open archive, or drag selected entries straight out to Windows Explorer.
- **Zip-Slip protection.** Every extracted path is strictly sanitized against `..`, drive letters, UNC paths, NUL bytes, Windows reserved device names, and escaping symlinks.
- **Native Windows shell integration.** Reversible per-user (HKCU) **RustyRAR** right-click menu that handles a selection of any size as one (**Open Archive**, **Extract Files...**, **Extract Here**, **Extract to Folder**, **Test Archive**, **Add to Archive...**, **Add to .7z Archive**, **Add to .zip Archive**, **CRC-32 and SHA-256**) plus registration inside Windows' native **Open with...** dialog. **Settings → Open archives by double click** makes RustyRAR the default app for archives.

## Supported Formats

| Format | Browse & Preview | Extract | Create | Edit | AES-256 Encryption |
| --- | :---: | :---: | :---: | :---: | :---: |
| `.zip` | Yes | Yes | Yes | Yes | Create & Extract |
| `.7z` | Yes | Yes | Yes | Yes | Create & Extract |
| `.rar` | Yes | Yes | Extract-only* | - | Extract |
| `.tar` | Yes | Yes | Yes | Yes | - |
| `.tar.gz` / `.tgz` | Yes | Yes | Yes | Yes | - |
| `.tar.zst` / `.tzst` | Yes | Yes | Yes | Yes | - |
| `.tar.xz` / `.txz` | Yes | Yes | Yes | Yes | - |
| `.tar.bz2` / `.tbz2` | Yes | Yes | Yes | Yes | - |
| `.gz`, `.xz`, `.bz2`, `.zst` (one file) | Yes | Yes | Yes | - | - |

<sub>*RAR creation uses a proprietary format; use `.7z` or `.zip` when creating archives.</sub>

## Desktop vs CLI

Both executables share the same Rust engine (`rustyrar-core`):

- **`rustyrar-desktop.exe`** — Visual desktop explorer, preview pane, drag-and-drop, standalone extraction box, themes (Light / Dark / Soft Gray), and built-in updater.
- **`rustyrar.exe`** — Fast, zero-dependency terminal CLI for scripts and automation.

```powershell
rustyrar.exe list bundle.zip
rustyrar.exe create backup.zip .\folder --level maximum --password "secret"
rustyrar.exe extract bundle.7z --to-folder
rustyrar.exe extract bundle.rar --here
rustyrar.exe extract bundle.zip --here --keep-both
rustyrar.exe test bundle.zip
rustyrar.exe create backup.7z .\folder --volume-size 25M --verify
rustyrar.exe add bundle.zip .\notes.txt --folder docs
rustyrar.exe rename bundle.zip docs/notes.txt docs/readme.txt
rustyrar.exe delete bundle.zip docs/old
```

## Workspace Layout

```text
crates/rustyrar-core   Standalone Rust archive, encryption & security engine
crates/rustyrar-cli    Standalone command-line tool (rustyrar.exe)
crates/rustyrar-native Native GUI in egui (the released rustyrar-desktop.exe)
desktop/               Alternative GUI: Tauri v2 + React + TypeScript + Tailwind + shadcn/ui + GSAP GUI
scripts/               NSIS Windows installer & Linux desktop entry
design-system/         Color, spacing, and typography tokens
docs/                  Brand guidelines
```

## Building from Source

### Linux

The native desktop app uses eframe on Wayland or X11. It has its own Cargo
workspace. Build it from the repository root with stable Rust, a C/C++ toolchain,
pkg-config and the development files for bzip2 and xkbcommon. At runtime use
an OpenGL driver and xdg-desktop-portal with a file chooser backend (e.g.
xdg-desktop-portal-kde on Plasma). Windows Explorer integration and
updates are unavailable on Linux.

```sh
cargo build --release --locked --manifest-path crates/rustyrar-native/Cargo.toml
cargo build --release --locked -p rustyrar-cli
crates/rustyrar-native/target/release/rustyrar-desktop
```

For optional desktop integration, ensure `~/.local/bin` is on your desktop
session's PATH. These commands add a launcher and an **Open With** entry.

```sh
install -Dm755 crates/rustyrar-native/target/release/rustyrar-desktop ~/.local/bin/rustyrar-desktop
install -Dm755 target/release/rustyrar ~/.local/bin/rustyrar
install -Dm644 desktop/src-tauri/icons/128x128.png ~/.local/share/icons/hicolor/128x128/apps/dev.rustyrar.app.png
install -Dm644 scripts/dev.rustyrar.app.desktop ~/.local/share/applications/dev.rustyrar.app.desktop
update-desktop-database ~/.local/share/applications
```

Run the core tests and, in a graphical session, the native ZIP round-trip test.
The latter opens and closes two progress windows.

```sh
cargo test --locked -p rustyrar-core -p rustyrar-cli
cargo test --release --locked --manifest-path crates/rustyrar-native/Cargo.toml --test linux -- --ignored
```

### Windows

Requires Windows 10/11, stable Rust with the MSVC toolchain, and NSIS 3.x for the installer:

```powershell
cargo test --locked -p rustyrar-core -p rustyrar-cli
cargo build --release --locked -p rustyrar-cli
cargo build --release --locked --manifest-path crates/rustyrar-native/Cargo.toml
makensis scripts\installer.nsi
```

The alternative Tauri GUI in `desktop/` also needs Node.js: run `npm ci` and `npm run build` there, then `cargo build --release -p rustyrar-desktop`.

## Releasing

1. Set the new version in `Cargo.toml`, `crates/rustyrar-native/Cargo.toml`, `desktop/package.json`, `desktop/src-tauri/tauri.conf.json`, and `scripts/installer.nsi`.
2. Push a tag such as `v0.4.0`. The **Release** workflow tests, builds, and publishes it.

Each release contains `windows-x64-portable.json` with the version, the address of the portable ZIP, and its SHA-256 hash. The app reads this file from the latest release over HTTPS and installs the ZIP only when the hash matches. The files are not signed, so anyone who can publish releases here can update every installed copy. Protect the GitHub account with two-factor authentication.

To rehearse an update, set `RUSTYRAR_UPDATE_FEED` to a feed file on `http://127.0.0.1:<port>`. Only debug builds read it, and they accept no other address.

## Privacy

RustyRAR runs 100% offline with zero accounts, analytics, or telemetry. It connects only to `github.com/dyeabel/Rustyrar` to check for a new version and download it. With **Download updates automatically** turned off, it connects only when you click **Check now**.

## Acknowledgements

UI structure, spacing rhythm, and surface tokens are inspired by [Arke](https://github.com/Koimsurai/Arke). Built with Rust, Tauri v2, React, Tailwind CSS, shadcn/ui, GSAP, `zip`, `flate2`, `tar`, `sevenz-rust2`, `zstd`, `unrar`, and `rayon`.

## Author & License

- **Original author:** [Sujalx7](https://github.com/Sujalx77) — [Sujalx77/Rustyrar](https://github.com/Sujalx77/Rustyrar)
- **This version:** [dyeabel](https://github.com/dyeabel)
- **License:** MIT, see [LICENSE](LICENSE)
- RAR extraction uses the UnRAR source by Alexander Roshal. Its license forbids using it to re-create the RAR compression algorithm.
