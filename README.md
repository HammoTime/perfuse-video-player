# Perfuse

Perfuse is an open-source Windows player for movies and TV from Plex and Jellyfin, and audiobooks from Audiobookshelf. Browse your libraries and play your original files directly on your PC.

**[Download for Windows x64](https://github.com/HammoTime/perfuse-video-player/releases/latest)**

![Perfuse Home with Continue Watching and Recently Added](tests/snapshots/home-desktop.png)

## Features

- Connect several servers and pick up a film, episode or audiobook from Home.
- Press **Ctrl+K** to search movies, shows, episodes and audiobooks across your visible libraries. Perfuse shows local title matches immediately and checks connected servers after a short typing pause.
- Browse movie and TV libraries with poster art, synopses, seasons and episodes.
- Open **TV** in the sidebar to see what's on now and next. Genre channels mix movies and episodes from your visible Plex and Jellyfin libraries. Tune in mid-programme and the channel plays its next scheduled selection automatically.
- Open **Radio** for audiobook chapters from your visible Audiobookshelf libraries. The guide shows the book and chapter before you tune in. TV and Radio keep your personal playback progress intact.
- Each series, movie or audiobook has one channel in the current lineup, so two channels cannot air it at the same time. A channel plays every distinct programme in its rotation before looping.
- Use the previous and next buttons to switch TV episodes. When an episode finishes, Perfuse automatically plays the next one in the series, including across seasons.
- Listen while you browse with the docked audiobook player. Use its speaker button to adjust volume or mute. Perfuse remembers your volume across playback sessions and app restarts. The full player also has volume, chapter navigation, bookmarks, playback speed and a sleep timer.
- Play the original file inside Perfuse with libmpv and FFmpeg. Choose a media version, audio track or embedded subtitle.
- In **Settings → Playback**, choose which original resolution to prefer when several files are available, switch to software decoding, or select the compatibility DirectX 11 renderer.
- Sync your playback position with the server that holds the film, episode or book.
- Seek within buffered video and read ahead up to five minutes, depending on your connection.

![Perfuse movie details with playback controls](tests/snapshots/details-desktop.png)

On first launch, review the licences and approve any playback library download, then choose your server.

- **Plex** opens a browser for sign-in and lets you choose which servers to add.
- **Jellyfin** accepts your server address, username and password. You can also choose **Use Quick Connect** and enter the code on a signed-in Jellyfin device.
- **Audiobookshelf** accepts your server address and the username and password for your local Audiobookshelf account.

After connecting, you can name the server and open your libraries. To add another later, open **Settings → Servers → Add server**.

[Build and contribute](CONTRIBUTING.md) · [AGPL-3.0-only](LICENSE)
