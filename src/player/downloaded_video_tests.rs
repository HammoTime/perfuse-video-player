use super::*;
use crate::session;
use perfuse::{downloads::Downloads, media::Version, plugins::ServerKind};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
};

#[test]
#[ignore = "requires a native libmpv runtime"]
fn native_downloaded_video_plays_after_its_server_stops() {
    // Two seconds of changing luma, 16 x 16 YUV420, with no audio track.
    let mut video = b"YUV4MPEG2 W16 H16 F10:1 Ip A1:1 C420jpeg\n".to_vec();
    for frame in 0..20 {
        video.extend_from_slice(b"FRAME\n");
        video.extend_from_slice(&[16 + frame * 10; 16 * 16]);
        video.extend_from_slice(&[128; 2 * 8 * 8]);
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let source = session::open(&session::Session {
        kind: ServerKind::Jellyfin,
        server: format!("http://{}", listener.local_addr().unwrap()),
        token: "test-token".into(),
        client_id: "offline-video-test".into(),
    })
    .unwrap();
    let worker = thread::spawn(move || {
        let (mut client, _) = listener.accept().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut lines = BufReader::new(&client).lines().map(Result::unwrap);
        assert_eq!(
            lines.next().unwrap(),
            "GET /Items/edition/Download HTTP/1.1"
        );
        let headers: Vec<_> = lines.take_while(|line| !line.is_empty()).collect();
        assert!(headers.iter().any(|line| {
            line.to_ascii_lowercase()
                .starts_with("authorization: mediabrowser ")
                && line.contains("Token=\"test-token\"")
        }));
        write!(client, "HTTP/1.1 200 OK\r\nContent-Type: video/yuv4mpeg\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", video.len()).unwrap();
        client.write_all(&video).unwrap();
    });
    let root = std::env::temp_dir().join(format!(
        "Perfuse offline video {}-{}",
        std::process::id(),
        perfuse::channels::now_ms()
    ));
    fs::create_dir(&root).unwrap();
    let mut downloads = Downloads::open(root.clone());
    let episode = Item {
        id: "episode".into(),
        title: "Synthetic episode".into(),
        kind: Kind::Episode,
        versions: vec![Version {
            stream: Stream::Direct("edition".into()),
            ..Version::default()
        }],
        ..Item::default()
    };
    downloads
        .start("fixture", "Jellyfin", source, &episode, 0)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(result) = downloads.poll() {
            result.unwrap();
            break;
        }
        assert!(Instant::now() < deadline, "video download timed out");
        thread::sleep(Duration::from_millis(10));
    }
    worker.join().unwrap();
    drop(downloads);

    let reopened = Downloads::open(root.clone());
    let saved = &reopened.saved()[0];
    let local = DownloadedSource::open(saved).unwrap();
    let player = Player::start(
        None,
        local,
        saved.resume_item(),
        StartOptions {
            version: 0,
            resume: false,
            volume: 25.0,
            preferences: Default::default(),
            live: None,
        },
    );
    let mut played_video = false;
    let mut episode_ended = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match player
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            Event::Playing {
                seconds, duration, ..
            } => {
                // Both values come from libmpv. The fixture has no server duration.
                played_video |= seconds >= 0.5 && (duration - 2.0).abs() < 0.1;
            }
            Event::EpisodeEnded => episode_ended = true,
            Event::Warning(message) => panic!("{message}"),
            Event::Finished(result) => {
                result.unwrap();
                break;
            }
            _ => {}
        }
    }
    assert!(
        played_video && episode_ended,
        "the local video did not play to completion"
    );
    assert!(saved.resume_item().watched);
    fs::remove_dir_all(root).unwrap();
}
