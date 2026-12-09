# <img src="assets/brand/perfuse-mark.svg" width="26" alt=""> Perfuse

**Turn your own media collection into TV and radio stations.**

Perfuse is a native, open-source Windows player for Plex, Jellyfin and Audiobookshelf. Pick a film for tonight, carry on with a book, or open the guide and take a chance on whatever’s playing.

**[Download for Windows x64](https://github.com/HammoTime/perfuse-video-player/releases/latest)** · [User guide](https://github.com/HammoTime/perfuse-video-player/wiki) · [Connect your servers](#connect-your-servers) · [Build from source](CONTRIBUTING.md#build-on-windows)

![A Plex server in Perfuse, with Big Buck Bunny, Spring and Elephants Dream on the Continue Watching shelf](docs/screenshots/home.png)

## See what’s on TV

That comedy you haven’t watched in years could be on right now. Perfuse takes the films and episodes in your visible Plex and Jellyfin libraries and programmes them into genre channels. The guide shows what’s on, how many minutes are left and what’s coming up. Tune in halfway through a film and stay for the next one.

![Perfuse TV guide with Big Buck Bunny on Comedy and Caminandes: Llamigos up next](docs/screenshots/tv.png)

Each film or series belongs to one channel at a time. A channel plays through its rotation before it repeats a programme. Drop in for five minutes and your personal Continue Watching position stays right where you left it.

## Tune the radio to your bookshelf

Radio builds stations from the timed chapters in your Audiobookshelf collection. Check the book and chapter on air, then tune in. You can spend lunch down the rabbit hole and still come back to your own saved place in *Alice* that evening.

![Perfuse Radio guide showing chapters from A Christmas Carol, The Wonderful Wizard of Oz and Alice’s Adventures in Wonderland](docs/screenshots/radio.png)

Listening to a particular book? The docked player keeps it going while you browse. Expand it to jump between chapters, bookmark a passage, change the narration speed or set a sleep timer for the end of the chapter. Multi-file books share one timeline, and the docked and full players remember the same volume.

## Pick exactly what to play

- **Find a title across servers.** Press **Ctrl+K** to search films, shows, episodes and audiobooks across your visible libraries. Cached matches appear as you type, followed by results from your connected servers.
- **Play the original file.** Watch films and shows from Plex and Jellyfin in one Windows player. Perfuse plays the video on your PC, so your server can skip transcoding. Choose the file version, audio track and embedded subtitles you want.
- **Settle in for the series.** Jump to the previous or next episode, or let the next one start automatically, even across seasons. On-demand playback saves your position to the server the title came from.
- **Make room on your desktop.** Go fullscreen or resize the video to a compact player and pin it above other windows. Perfuse can buffer up to five minutes of video on disk so you can seek through what’s already loaded.

## Take a title offline

Before you leave Wi-Fi, use the download arrow beside a film, episode or audiobook in your library or search results. Each episode has its own arrow. To save a whole show or season, choose its arrow and confirm **Download show** or **Download season**. Multi-file audiobooks keep their chapter timeline.

The arrow uses your **Preferred original file** setting for video. To save a particular version, open the title, choose it under **Playback → Version** and select **Download**.

When the transfer finishes, open **Downloads** and choose **Play**. Saved titles work after restarting Perfuse with the server offline. If you reach the sign-in screen, choose **Open downloads**. Offline playback saves your position on this PC. Use **Remove** in Downloads to free the space.

Plex supports single-file movies and episodes when you sign in as the server owner. Jellyfin and Audiobookshelf use the download permissions your server administrator has given your account. Saved copies stay on this Windows account until you remove them, even if you sign out of the server.

## Connect your servers

Install Perfuse on Windows x64. On first launch, review the licences and approve the download if you need the playback libraries. Then choose a service.

| Service | What you can play | How to connect |
| --- | --- | --- |
| **Plex** | Movies and TV, including libraries on several servers | Sign in through your browser and choose the servers to add, or connect with a server address and token. |
| **Jellyfin** | Movies and TV from your own server | Enter your server address and account details, or use Quick Connect with a signed-in device. |
| **Audiobookshelf** | Audiobooks with chapters, bookmarks and listening progress | Enter the server address and sign in with your local Audiobookshelf account. |

Add another connection at any time under **Settings → Servers → Add server**. Give each server a name, reorder the sidebar and choose which libraries to show. Perfuse stores remembered sign-ins in Windows Credential Manager.

[Build and contribute](CONTRIBUTING.md) · [Screenshot artwork and credits](docs/screenshots/CREDITS.md) · [Perfuse licence (AGPL-3.0-only)](LICENSE)
