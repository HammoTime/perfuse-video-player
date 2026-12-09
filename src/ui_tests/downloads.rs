use super::*;
use perfuse::downloads::Downloads;
use std::{
    fs,
    io::{BufRead, BufReader, ErrorKind, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
};

pub(super) struct TestFolder(PathBuf);

impl TestFolder {
    pub(super) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("perfuse-download-ui-{}-{n}", std::process::id()));
            match fs::create_dir(&dir) {
                Ok(()) => return Self(dir),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("could not create fixture folder: {error}"),
            }
        }
    }
}

impl Drop for TestFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn start_selected_version(
    size: [f32; 2],
    folder: &TestFolder,
    kind: Kind,
) -> (Harness<'static, App>, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let session = session::Session {
        kind: ServerKind::Jellyfin,
        server: format!("http://{}", listener.local_addr().unwrap()),
        token: "synthetic".into(),
        client_id: "download-ui-test".into(),
    };
    let source = session::open(&session).unwrap();
    let mut harness = library(size, "details");
    let app = harness.state_mut();
    app.downloads = Downloads::open(folder.0.clone());
    app.servers[0] = Server::new(session, source.clone(), app.sections.clone(), false);
    app.servers[0].prefs.name = "Living Room".into();
    app.source = Some(source);
    let item = app.detail.as_mut().unwrap();
    item.kind = kind;
    item.versions = [("4k", "large"), ("720p", "small")]
        .map(|(resolution, id)| Version {
            video_resolution: Some(resolution.into()),
            video_codec: Some("h264".into()),
            stream: Stream::Direct(id.into()),
            ..Version::default()
        })
        .into();
    app.version = 1;
    harness.run_steps(4);
    harness.get_by_label("Download").scroll_to_me();
    harness.run_steps(4);
    harness.get_by_label("Download").click();
    harness.run_steps(2);
    assert!(harness.state().downloads.active().is_some());
    (harness, listener)
}

fn read_download_request(listener: TcpListener) -> TcpStream {
    let deadline = Instant::now() + Duration::from_secs(5);
    let socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(error) if error.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("missing download request: {error}"),
        }
    };
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut lines = BufReader::new(&socket).lines().map(Result::unwrap);
    assert_eq!(lines.next().unwrap(), "GET /Items/small/Download HTTP/1.1");
    for line in lines {
        if line.is_empty() {
            break;
        }
    }
    socket
}

fn reply_with_video(mut socket: TcpStream) {
    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nContent-Type: video/mp4\r\nConnection: close\r\n\r\nclip").unwrap();
}

fn wait_for_download(harness: &mut Harness<'_, App>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while harness.state().downloads.active().is_some() {
        assert!(Instant::now() < deadline, "download did not finish");
        thread::sleep(Duration::from_millis(5));
        harness.step();
    }
}

pub(super) fn offline_collection(size: [f32; 2], folder: &TestFolder) -> Harness<'static, App> {
    let (mut online, listener) = start_selected_version(size, folder, Kind::Movie);
    reply_with_video(read_download_request(listener));
    wait_for_download(&mut online);
    let saved = &online.state().downloads.saved()[0];
    assert_eq!(
        saved.item.versions[0].video_resolution.as_deref(),
        Some("720p")
    );
    assert_eq!(fs::read(&saved.paths().unwrap()[0]).unwrap(), b"clip");
    drop(online);

    // No remembered server, active source, or network is available after this restart.
    let mut offline = login(size);
    offline.state_mut().downloads = Downloads::open(folder.0.clone());
    offline.run_steps(4);
    let open = offline.get_by_label("Open downloads");
    open.scroll_to_me();
    offline.run_steps(3);
    offline.get_by_label("Open downloads").focus();
    offline.run_steps(1);
    offline.key_press(egui::Key::Enter);
    offline.run_steps(4);
    assert!(offline.state().downloads_open);
    offline
}

#[test]
fn a_downloaded_version_reopens_offline_and_removal_requires_confirmation() {
    for size in [[860.0, 620.0], [1440.0, 900.0]] {
        let folder = TestFolder::new();
        let mut harness = offline_collection(size, &folder);
        let title = harness.state().downloads.saved()[0].item.title.clone();
        harness.get_by_label(&title);
        for button in ["Play", "Remove"] {
            assert!(
                harness
                    .ctx
                    .content_rect()
                    .contains_rect(harness.get_by_label(button).rect())
            );
        }
        harness.get_by_label("Remove").click();
        harness.run_steps(3);
        harness.get_by_label("Cancel").click();
        harness.run_steps(3);
        assert_eq!(harness.state().downloads.saved().len(), 1);
        harness.get_by_label("Remove").click();
        harness.run_steps(3);
        harness.get_by_label("Remove download").click();
        harness.run_steps(3);
        harness.get_by_label("No downloads yet");
        assert!(Downloads::open(folder.0.clone()).saved().is_empty());
    }
}

#[test]
fn cancelling_an_episode_download_leaves_no_offline_copy() {
    let folder = TestFolder::new();
    let (mut harness, listener) = start_selected_version([860.0, 620.0], &folder, Kind::Episode);
    let request = read_download_request(listener);
    harness.get_by_label("720P · H264");
    harness.get_by_label("Cancel download").click();
    harness.run_steps(2);
    reply_with_video(request);
    wait_for_download(&mut harness);
    harness.get_by_label("No downloads yet");
    assert!(Downloads::open(folder.0.clone()).saved().is_empty());
}

#[test]
fn a_playable_audiobook_offers_a_download() {
    let mut harness = book_detail([860.0, 620.0]);
    harness.run_steps(4);
    harness.get_by_label("Download").scroll_to_me();
    harness.run_steps(4);
    assert!(
        harness
            .ctx
            .content_rect()
            .contains_rect(harness.get_by_label("Download").rect())
    );
}
