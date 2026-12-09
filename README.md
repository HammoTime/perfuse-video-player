# <img src="assets/brand/perfuse-mark.svg" width="26" alt=""> Perfuse

Perfuse is a native Windows media player for **Plex, Jellyfin and Audiobookshelf**. Tune into a TV channel made from your own films and shows, or a radio station playing chapters from your books. When you have a particular title in mind, one search covers all your visible libraries.

**[Download for Windows x64](https://github.com/HammoTime/perfuse-video-player/releases/latest)** · [User guide](https://github.com/HammoTime/perfuse-video-player/wiki)

You’ll need a Windows x64 PC and access to at least one supported server. Under **Assets** on the release page, choose the installer ending in `windows-x64-setup.exe`.

![Perfuse’s TV guide with Big Buck Bunny on Comedy, ten minutes left, and Caminandes: Llamigos up next](docs/screenshots/tv.png)

*In this demo library, Comedy has ten minutes of Big Buck Bunny left. Tune in now and stay for Caminandes, or open the film in your library to watch from the beginning.*

## Connect your servers

1. Run the installer and open Perfuse. Review the playback licences. Choose **Accept and download** if the playback libraries are missing, or **Accept and continue** if they’re already installed.
2. Choose **Plex** for browser sign-in, **Jellyfin** for an account or Quick Connect, or **Audiobookshelf** for a local account. If you choose to remember the connection, Perfuse stores the sign-in token in Windows Credential Manager. [Connection instructions for each service](https://github.com/HammoTime/perfuse-video-player/wiki/Getting-started#connect-your-first-server)
3. Choose **Continue to Perfuse**, open a library in the sidebar and select a title to **Play** or **Resume**. To add a second service later, open **Servers & settings → Servers → Add server**.

## Watch a film or follow a series

Press **Ctrl+K** and type part of a title. Each result names its server, so you can tell two copies of the same film apart. Perfuse plays the selected single-file original on your PC with libmpv and FFmpeg. It can read up to five minutes ahead on disk to cover short Wi-Fi interruptions. [Video playback](https://github.com/HammoTime/perfuse-video-player/wiki/Video-playback)

Switch audio or subtitles, pin the player above another window, or let the next episode start across a season break. When you close the player, your position goes back to the server you played it from.

## Listen to a book or sample a chapter

Resume an Audiobookshelf book and collapse the player to keep listening while you browse. Even a book split across several files has one timeline. You can bookmark a passage or set the sleep timer for the end of the chapter. [Audiobook controls](https://github.com/HammoTime/perfuse-video-player/wiki/Audiobooks)

Open **Radio** and a station might be halfway through *A Christmas Carol*. Like TV, Radio follows the clock. Drop in for a chapter and your personal listening position stays where you left it. [How TV and Radio choose programmes](https://github.com/HammoTime/perfuse-video-player/wiki/TV-and-Radio)

![Perfuse’s Radio guide showing the current and upcoming chapters from three audiobook stations](docs/screenshots/radio.png)

## Take a title offline

Before a trip, use the download arrow beside a film, episode or audiobook, or save a whole season at once. When **Play** appears in **Downloads**, the copy is ready to watch or listen to offline, even after restarting Perfuse. Your offline position stays on that PC. Plex downloads require the server owner’s account. On Jellyfin and Audiobookshelf, your account needs download permission. [Downloads and offline playback](https://github.com/HammoTime/perfuse-video-player/wiki/Downloads)

[Is Perfuse a fit for my setup?](https://github.com/HammoTime/perfuse-video-player/wiki/Choosing-Perfuse-on-Windows) · [Troubleshooting](https://github.com/HammoTime/perfuse-video-player/wiki/Troubleshooting) · [Report an issue](https://github.com/HammoTime/perfuse-video-player/issues) · [Build and contribute](CONTRIBUTING.md) · [AGPL-3.0-only licence](LICENSE) · [Screenshot credits](docs/screenshots/CREDITS.md)
