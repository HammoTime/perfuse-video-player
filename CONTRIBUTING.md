# Contributing to Perfuse

Perfuse is a native Windows x64 app written in Rust. Its egui interface and embedded libmpv player are shared across Plex, Jellyfin and Audiobookshelf. You can build it and exercise the library screens with the local Plex fixture. To report a problem, include the Perfuse version, the server type, what you did and what happened. Keep account tokens and passwords out of reports. [Report an issue](https://github.com/HammoTime/perfuse-video-player/issues)

## Build on Windows

Install Rust 1.88 or newer and the Visual Studio C++ build tools for the x64 MSVC target. Close any running copy of Perfuse, then run this from the repository root. [Install Rust](https://www.rust-lang.org/tools/install)

```powershell
.\tools\build-windows.ps1
```

Launch `target\windows\perfuse.exe`. The script puts a copy of the licence alongside it. Use `.\tools\build-windows.ps1 -RunTests` to run the standard tests before building, or `.\tools\build-windows.ps1 -DebugBuild` for a debug executable. When Cargo is absent from `PATH`, the script can use the project-local GNU toolchain under `.tools`. With a system toolchain you can also build and launch directly with `cargo run --locked --release`.

### Playback libraries

The installer contains the Perfuse executable and licence. On first launch, review the licences and choose **Accept and download** to install the playback libraries. If the libraries are already present, choose **Accept and continue**. **Decline and exit** closes Perfuse. The app records acceptance for your Windows account in `%LOCALAPPDATA%\Perfuse\playback-license.accepted`.

After you approve the download, Perfuse verifies the release SHA-256 digests for the Windows x64 libmpv and graphics packages. It uses the built-in `tar.exe` (Windows 10 version 1803 or newer) to extract the libraries and keeps them with their source and licence notices under `%LOCALAPPDATA%\Perfuse\Runtime`. Open **Servers & settings → Updates & about**. Under **3rd party libraries**, you can see the installed versions, choose **Check for Updates** and review an update before installing it. Perfuse keeps the current runtime until it verifies and activates its replacement. [Upstream Windows builds](https://github.com/shinchiro/mpv-winbuild-cmake/releases)

To start a build without downloading the runtime, place `libmpv-2.dll` and its companion files beside the executable. To use a specific development build, set `PERFUSE_LIBMPV` to the absolute DLL path. The override disables managed runtime installation and updates. To test playback with a *media server* offline, first save a title through Perfuse, then play it from **Downloads**. [mpv installation guide](https://mpv.io/installation/) · [Downloads and offline playback](https://github.com/HammoTime/perfuse-video-player/wiki/Downloads)

## Run the checks

Run these checks for code changes. Documentation-only changes do not require app tests.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

The tests use synthetic fixtures for all three services. The UI harness runs the eframe update loop without opening a window or reading saved credentials. Use a Windows app build for native video output, hardware decoding and real-server sign-in.

### Screenshot baselines

When changing a screen covered by the prototype, open `docs/design/multi-server/index.html` from your checkout in a browser. Exercise the navigation, focus, menus and responsive layout. Compare the native screen at the same width, including the minimum window size. [Prototype files](docs/design/multi-server/index.html) · [Design handoff](docs/design/multi-server/handoff/HANDOFF.md)

On Windows, run the offscreen snapshot suites with DirectX 12.

```powershell
$env:WGPU_BACKEND = 'dx12'
cargo test --locked ui_tests::login_snapshots -- --ignored
cargo test --locked ui_tests::library_snapshots -- --ignored
```

The suites cover login, download permission, settings and library screens at several window sizes and display scales. Inspect the rendered images in `.artifacts/ui/` and any `.new.png` or `.diff.png` files in `tests/snapshots/`. For an intentional change, set `$env:UPDATE_SNAPSHOTS = 'true'`, rerun the affected suite, then run `Remove-Item Env:UPDATE_SNAPSHOTS` and compare again. Commit the reviewed PNGs. Windows CI compares the baselines and uploads the rendered images on success and failure.

### Local Plex fixture

```sh
python3 tools/demo_server.py
```

On Windows with the Python launcher, use `py -3 tools/demo_server.py`. Leave the fixture running. In Perfuse, choose **Plex**, expand **Connect manually with an address and token**, enter `http://127.0.0.1:32499` and use the fixture token `demo`. You can browse synthetic films and TV episodes, see their artwork and play generated audio. The fixture holds progress in memory until you stop it.

With the fixture running and libmpv available, `cargo test --locked embedded_playback_and_cache -- --ignored` checks in-process playback and the 300-second disk-backed read-ahead. This integration test is optional.

### Protocol and playback tests

| Change under test | Command | Coverage |
| --- | --- | --- |
| Jellyfin | `cargo test --locked --lib plugins::jellyfin` | Sign-in, Quick Connect, libraries, Home, artwork, version selection and progress on a loopback server |
| Audiobookshelf | `cargo test --locked --lib plugins::audiobookshelf` | Protocol fixtures, including positions and bookmarks measured from the start of a multi-file book |
| Native audiobook playback | `cargo test --locked native_book_resume_seek_and_finish -- --ignored` | Two short audio files served on loopback, resume, cross-file seeking and end-of-book progress with null audio output |
| Offline playback on Windows | `cargo test --locked native_download -- --ignored` | A downloaded Jellyfin episode and two-file Audiobookshelf book play after their servers stop. Checks completion, cross-file playback and locally saved progress. |

Both native playback commands require libmpv. When changing shutdown, keep the Win32 video surface alive until the worker flushes progress and the app joins the worker.

## How Perfuse works with media servers

### Remembered servers and search

For a development connection to your own Plex server, `PLEX_URL` and `PLEX_TOKEN` can override remembered Plex values or prefill the manual form. All three services take an HTTP or HTTPS server origin without a path prefix. **Remember me on this computer** stores tokens in Windows Credential Manager. Library lists, Continue rows and Home snapshots live under `%LOCALAPPDATA%\Perfuse\Metadata` and contain no credentials. Perfuse restores these snapshots before the first refresh. Servers refresh every 15 minutes or when you choose **Refresh** on a server’s Home.

Removing a server in **Servers & settings → Servers** clears its saved sign-in, preferences and snapshots. For Jellyfin and Audiobookshelf it also attempts to revoke the sign-in on the server. Downloaded media stays on the PC until you remove it in **Downloads**.

Global search builds an in-memory title index one library page at a time and saves it under `Metadata` for remembered sign-ins. After a 450 ms typing pause, the same request queue checks the query against the servers. A completed library check replaces its cached matches, so renamed or removed titles drop out. Unreachable libraries can still contribute saved titles. The search dropdown shows when coverage is incomplete.

Search and library browsing share an artwork cache. A startup worker restores small previews and prepares cached posters so the first search can display them. Search keeps up to 64 MiB of thumbnail pixels in memory, loads covers for visible results and nearby rows, and can show saved covers while a server is offline.

TV and Radio use the same title index. On a fresh setup, a guide can start playing from its first usable page as the rest of the index fills. For each Audiobookshelf library, Radio fetches missing or changed timings in batches of up to 12 books, with one second between batches. Remembered sign-ins keep these timings alongside the index. Tuning still fetches playback details from the selected server.

### Media source plugins

The Perfuse library exposes `media::MediaSource` and shared types for libraries, items, versions and playback progress. The compiled-in plugins in `src/plugins/plex/`, `src/plugins/jellyfin/` and `src/plugins/audiobookshelf/` translate server responses into those types and supply authenticated direct-play requests, one track at a time. Plugin registration lives in `src/plugins/mod.rs`.

- Each `Plugin` describes its sign-in methods, library types and copy.
- Each source reports optional features through `capabilities()`.
- A typed `SourceError` lets callers handle an expired sign-in (`Unauthorized`) separately from an unreachable server (`Unreachable`).
- Shared credentials, including Audiobookshelf's rotating pair, live in `src/plugins/credentials.rs`. Token exchanges never hold the lock that readers use.

Shared screens use the plugin descriptions for their labels and available sign-in methods. Service icons and the Plex account server picker are specific to each service.

## Package a release

To package a local installer, use Inno Setup 6.7.3. With Cargo and `ISCC.exe` on your path, run these commands from the repository root. They build the release executable and use the package version from Cargo.

```powershell
.\tools\build-windows.ps1
$manifest = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
$version = ($manifest.packages | Where-Object name -eq 'perfuse').version
ISCC.exe "/DPerfuseVersion=$version" installer/perfuse.iss
```

The installer appears at `dist\Perfuse-v<version>-windows-x64-setup.exe`. The **Release Perfuse** workflow builds the x64 MSVC executable and publishes the installer to GitHub Releases. [Release workflow](.github/workflows/release.yml)

- **Release a specific version.** Update the Perfuse package version in `Cargo.toml` and `Cargo.lock`, regenerate and review `tests/snapshots/login-libraries.png` using the login snapshot suite, and commit all three. Create a lightweight tag on that commit and push it. The supported tag forms are `vX.Y.Z`, `vX.Y.Z-alpha.N` and `vX.Y.Z-beta.N`. Preview numbering starts at 1. Stable tags must point to a commit on `main` or `master`.
- **Let the workflow choose the next version.** Run **Release Perfuse** on a branch and choose **normal**, **alpha** or **beta**. Leave the commit field blank to release the branch tip, or supply a full commit SHA from that branch. Use `main` or `master` for a normal release. The workflow increments the patch from the higher of the manifest version and the highest stable tag. Alpha and beta numbers advance independently.

Stable clients receive stable updates. Beta clients also receive betas, and alpha clients receive both preview families. The app verifies the installer digest before running an update.

## Licensing

Perfuse is licensed under the GNU Affero General Public License version 3 only. Copyright © 2026 Perfuse contributors. [Perfuse licence](LICENSE)

The managed playback libraries have their own terms.

- libmpv uses GPL in the upstream Windows build. [mpv copyright and licensing](https://github.com/mpv-player/mpv/blob/master/Copyright)
- The upstream FFmpeg build enables GPL components. [FFmpeg licensing](https://ffmpeg.org/legal.html)
- libass uses the ISC licence. [libass licence](https://github.com/libass/libass/blob/master/COPYING)
- libplacebo uses the LGPL. [libplacebo licence](https://github.com/haasn/libplacebo/blob/master/LICENSE)
- subrandr uses MPL 2.0. [subrandr licence](https://github.com/afishhh/subrandr/blob/master/LICENSE)
- The Direct3D shader compiler is a Microsoft component. [Microsoft Windows SDK terms](https://github.com/microsoft/win32metadata/blob/main/licenses/sdk_license.txt)

See the upstream build recipes for the additional dependencies compiled into the runtime. [Build recipes and dependency list](https://github.com/shinchiro/mpv-winbuild-cmake)
