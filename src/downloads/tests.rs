use super::Downloads;
use crate::{
    http_fixture::{Reply, fixture},
    media::{AudioTrack, Item, Kind, PlaybackState, Progress, Source, Stream, Version},
    plugins::{Credentials, OpenOptions, ServerKind},
};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::PathBuf,
    sync::mpsc,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

struct TestFolder(PathBuf);

impl TestFolder {
    fn new() -> Self {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "perfuse-offline-{}-{timestamp}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for TestFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn book() -> Item {
    Item {
        id: "book".into(),
        title: "Test book".into(),
        kind: Kind::Audiobook,
        duration_ms: Some(120_000),
        thumb: Some("https://example.invalid/cover?token=fixture-cover-secret".into()),
        versions: vec![Version {
            stream: Stream::Audiobook(vec![
                AudioTrack {
                    file: "part1".into(),
                    start_ms: 0,
                },
                AudioTrack {
                    file: "part2".into(),
                    start_ms: 60_000,
                },
            ]),
            ..Version::default()
        }],
        ..Item::default()
    }
}

fn source(origin: &str) -> Source {
    let kind = ServerKind::Audiobookshelf;
    (kind.plugin().open)(
        &Credentials {
            kind,
            server: origin.into(),
            token: "test-token".into(),
            client_id: "test-device".into(),
        },
        OpenOptions::default(),
    )
    .unwrap()
}

fn replies(second_status: u16) -> Vec<Reply> {
    vec![
        (
            "GET /api/items/book/file/part1/download",
            200,
            b"first file".to_vec(),
        ),
        (
            "GET /api/items/book/file/part2/download",
            second_status,
            b"second file".to_vec(),
        ),
    ]
}

fn finish(downloads: &mut Downloads) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(result) = downloads.poll() {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "Timed out waiting for the download"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn saves_all_tracks_and_resumes_locally_after_restart() {
    let folder = TestFolder::new();
    let mut downloads = Downloads::open(folder.0.clone());
    let book = book();
    let scope = "https://fixture.invalid/private-account";
    let (origin, requests) = fixture(replies(200));
    downloads
        .start(scope, "Books", source(&origin), &book, 0)
        .unwrap();
    finish(&mut downloads).unwrap();
    requests.join().unwrap();

    let saved = &downloads.saved()[0];
    let paths = saved.paths().unwrap();
    assert_eq!(paths.len(), 2);
    assert_eq!(fs::read(&paths[0]).unwrap(), b"first file");
    assert_eq!(fs::read(&paths[1]).unwrap(), b"second file");
    assert_eq!(saved.bytes, 21);
    assert_eq!(saved.server_label, "Books");
    let Stream::Audiobook(tracks) = &saved.item.versions[0].stream else {
        panic!("Expected book tracks");
    };
    assert_eq!(tracks[1].start_ms, 60_000);
    let key = saved.key.clone();
    saved
        .save_progress(&Progress {
            state: PlaybackState::Stopped,
            position_ms: 72_000,
            duration_ms: 120_000,
        })
        .unwrap();
    drop(downloads);

    let mut downloads = Downloads::open(folder.0.clone());
    assert_eq!(downloads.saved().len(), 1);
    assert_eq!(downloads.saved()[0].key, key);
    assert_eq!(downloads.saved()[0].resume_item().resume_ms, Some(72_000));
    let manifest = fs::read_to_string(paths[0].with_file_name(super::MANIFEST)).unwrap();
    for private_field in [
        "fixture-cover-secret",
        scope,
        "test-token",
        "part1",
        "part2",
    ] {
        assert!(!manifest.contains(private_field));
    }

    let (origin, requests) = fixture(replies(200));
    downloads
        .start("another account", "Books", source(&origin), &book, 0)
        .unwrap();
    finish(&mut downloads).unwrap();
    requests.join().unwrap();
    assert_eq!(downloads.saved().len(), 2);
    downloads.remove(&key).unwrap();
    assert!(paths.iter().all(|path| !path.exists()));
    let downloads = Downloads::open(folder.0.clone());
    assert_eq!(downloads.saved().len(), 1);
    assert_ne!(downloads.saved()[0].key, key);
    assert!(downloads.saved()[0].paths().is_ok());
}

#[test]
fn damaged_manifest_remains_removable_and_the_same_version_can_be_downloaded_again() {
    let folder = TestFolder::new();
    let book = book();
    let key = super::key("same account", &book, 0);
    let entry = folder.0.join(&key);
    fs::create_dir(&entry).unwrap();
    fs::write(entry.join(super::MANIFEST), b"{").unwrap();
    fs::write(entry.join("track-0"), b"old bytes").unwrap();

    let mut downloads = Downloads::open(folder.0.clone());
    assert_eq!(downloads.saved().len(), 1);
    assert_eq!(downloads.saved()[0].key, key);
    assert!(downloads.saved()[0].paths().is_err());
    downloads.remove(&key).unwrap();
    assert!(!entry.exists());

    let (origin, requests) = fixture(replies(200));
    downloads
        .start("same account", "Books", source(&origin), &book, 0)
        .unwrap();
    finish(&mut downloads).unwrap();
    requests.join().unwrap();
    let downloads = Downloads::open(folder.0.clone());
    assert_eq!(downloads.saved().len(), 1);
    assert_eq!(downloads.saved()[0].key, key);
    assert_eq!(downloads.saved()[0].paths().unwrap().len(), 2);
}

#[test]
fn refused_second_track_leaves_no_partial_book_and_can_retry() {
    let folder = TestFolder::new();
    let mut downloads = Downloads::open(folder.0.clone());
    let book = book();
    for status in [403, 200] {
        let (origin, requests) = fixture(replies(status));
        downloads
            .start("same account", "Books", source(&origin), &book, 0)
            .unwrap();
        let result = finish(&mut downloads);
        assert_eq!(result.is_ok(), status == 200);
        assert_eq!(requests.join().unwrap().len(), 2);
        assert_eq!(downloads.saved().len(), usize::from(status == 200));
        downloads = Downloads::open(folder.0.clone());
        assert_eq!(downloads.saved().len(), usize::from(status == 200));
    }
}

#[test]
fn concurrent_transfers_cannot_replace_a_published_copy() {
    let folder = TestFolder::new();
    let book = book();
    let mut first = Downloads::open(folder.0.clone());
    let mut second = Downloads::open(folder.0.clone());
    let (origin, requests) = fixture(replies(200));
    first
        .start("shared", "Books", source(&origin), &book, 0)
        .unwrap();
    let mut other_files = replies(200);
    other_files[0].2 = b"other first".to_vec();
    other_files[1].2 = b"other second".to_vec();
    let (other_origin, other_requests) = fixture(other_files);
    let second_start = second.start("shared", "Books", source(&other_origin), &book, 0);
    let first_finished = finish(&mut first);
    let second_finished = second_start.and_then(|()| finish(&mut second));
    assert_ne!(first_finished.is_ok(), second_finished.is_ok());
    let reloaded = Downloads::open(folder.0.clone());
    assert_eq!(reloaded.saved().len(), 1);
    let paths = reloaded.saved()[0].paths().unwrap();
    let (left, right) = if first_finished.is_ok() {
        requests.join().unwrap();
        ("first file", "second file")
    } else {
        other_requests.join().unwrap();
        ("other first", "other second")
    };
    assert_eq!(fs::read_to_string(&paths[0]).unwrap(), left);
    assert_eq!(fs::read_to_string(&paths[1]).unwrap(), right);
}

#[test]
fn cancelled_and_truncated_responses_never_reach_offline_playback() {
    let folder = TestFolder::new();
    let mut book = book();
    let Stream::Audiobook(tracks) = &mut book.versions[0].stream else {
        unreachable!()
    };
    tracks.truncate(1);
    for cancel in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (arrived, request) = mpsc::channel();
        let (release, waiting) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut headers = BufReader::new(&socket);
            let mut line = String::new();
            while headers.read_line(&mut line).unwrap() != 0 && line != "\r\n" {
                line.clear();
            }
            arrived.send(()).unwrap();
            waiting.recv_timeout(Duration::from_secs(5)).unwrap();
            let _ = socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nx");
            if cancel {
                let _ = socket.write_all(b"xxxx");
            }
        });
        let mut downloads = Downloads::open(folder.0.clone());
        downloads
            .start("books", "Books", source(&origin), &book, 0)
            .unwrap();
        request.recv_timeout(Duration::from_secs(5)).unwrap();
        if cancel {
            downloads.cancel();
        }
        release.send(()).unwrap();
        assert!(finish(&mut downloads).is_err());
        server.join().unwrap();
        assert!(downloads.saved().is_empty());
        assert!(Downloads::open(folder.0.clone()).saved().is_empty());
    }
}
