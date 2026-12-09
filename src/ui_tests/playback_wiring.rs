use super::*;
use serde_json::json;
use std::{
    io::{BufRead, BufReader, ErrorKind, Write},
    net::TcpListener,
};

#[test]
fn radio_dock_keeps_station_controls_visible_at_minimum_width() {
    let mut harness = library([860.0, 620.0], "movies");
    let app = harness.state_mut();
    let (player, commands) = player::Player::test_with_commands();
    app.playback.player = Some(player);
    app.playback.live = Some(player::LiveProgram {
        station: "History Radio".into(),
        position_ms: 60_000,
        end_ms: 120_000,
        ends_at_unix_ms: u64::MAX,
    });
    app.playback.playing_title = "The Long Voyage · The Crossing".into();
    harness.run_steps(3);
    harness.get_by_label("History Radio");
    harness.get_by_label("The Long Voyage · The Crossing");
    assert!(harness.query_by_label("Pause").is_none());
    let stop = harness.get_by_label("Stop radio").rect();
    assert!(harness.ctx.content_rect().contains_rect(stop));
    harness.get_by_label("Volume").click();
    harness.run_steps(2);
    harness.get_by_label("Radio volume");
    harness.key_press(egui::Key::Escape);
    harness.run_steps(2);
    harness.get_by_label("Stop radio").click();
    harness.run_steps(3);
    assert!(harness.state().playback.live.is_none());
    assert!(commands.try_iter().any(|c| c == player::Control::Stop));
}

#[test]
fn hovering_next_chapter_sends_nothing_and_one_click_sends_one_command() {
    for fullscreen in [false, true] {
        let mut harness = playback([860.0, 620.0]);
        let (player, commands) = player::Player::test_with_commands();
        harness.state_mut().playback.player = Some(player);
        harness.state_mut().playback.fullscreen = fullscreen;
        harness.run_steps(3);

        let next = harness.get_by_label("Next chapter").rect().center();
        harness.hover_at(next);
        harness.run_steps(60); // Allow the tooltip to appear while the pointer rests.
        assert_eq!(commands.try_recv(), Err(mpsc::TryRecvError::Empty));
        harness.drag_at(next);
        harness.run_steps(3);
        assert_eq!(commands.try_recv(), Err(mpsc::TryRecvError::Empty));
        harness.drop_at(next);
        harness.run_steps(10);
        assert_eq!(
            commands.try_iter().collect::<Vec<_>>(),
            [player::Control::Chapter(1)]
        );
    }
}

// Hold each server reply until the test has checked the overlay's pending state.
fn reply(listener: &TcpListener, path: &str, items: serde_json::Value) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            result => panic!("Expected a request for {path}, got {result:?}"),
        }
    };
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut lines = BufReader::new(&socket).lines().map(Result::unwrap);
    let request = lines.next().unwrap();
    let target = request.split_whitespace().nth(1).unwrap();
    assert_eq!(target.split('?').next(), Some(path));
    for line in lines {
        if line.is_empty() {
            break;
        }
    }
    let body = json!({"MediaContainer": {"Metadata": items}}).to_string();
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

fn episode_fixture(
    current: &str,
    fullscreen: bool,
) -> (
    Harness<'static, App>,
    TcpListener,
    Receiver<player::Control>,
) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let source = fixture_source(&format!("http://{}", server.local_addr().unwrap()));
    let mut harness = playback([860.0, 620.0]);
    let app = harness.state_mut();
    let (player, commands) = player::Player::test_with_commands();
    let item = Item {
        id: current.into(),
        kind: Kind::Episode,
        episode_parents: Some(Box::new(media::EpisodeParents {
            season_id: "season".into(),
            series_id: None,
        })),
        ..Default::default()
    };
    app.detail = Some(item.clone());
    app.source = Some(source.clone());
    app.playback.episodes = Some(EpisodeNavigation::new(source, item));
    app.playback.player = Some(player);
    app.playback.fullscreen = fullscreen;
    (harness, server, commands)
}

#[test]
fn episode_buttons_switch_once_on_click_and_keep_playing_at_the_boundary() {
    for (fullscreen, label, current, target) in [
        (false, "Next episode", "20", Some("30")),
        (true, "Previous episode", "20", Some("10")),
        (false, "Next episode", "30", None),
    ] {
        let (mut harness, server, commands) = episode_fixture(current, fullscreen);
        harness.run_steps(3);
        let button = harness.get_by_label(label).rect().center();
        harness.hover_at(button);
        harness.run_steps(60);
        harness.drag_at(button);
        harness.run_steps(2);
        assert_eq!(server.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
        assert_eq!(commands.try_recv(), Err(mpsc::TryRecvError::Empty));

        harness.drop_at(button);
        harness.run_steps(2);
        for label in ["Previous episode", "Next episode"] {
            assert!(harness.get_by_label(label).accesskit_node().is_disabled());
        }
        reply(
            &server,
            "/library/metadata/season/children",
            json!([
                {"ratingKey":"10","type":"episode"}, {"ratingKey":"20","type":"episode"},
                {"ratingKey":"30","type":"episode"}
            ]),
        );
        if let Some(id) = target {
            reply(
                &server,
                &format!("/library/metadata/{id}"),
                json!([{
                    "ratingKey":id, "type":"episode", "title":"Adjacent episode",
                    "Media":[{}, {"Part":[{"key":"/library/parts/1/file.mkv"}]}]
                }]),
            );
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut sent = Vec::new();
        loop {
            harness.step();
            sent.extend(commands.try_iter());
            if !sent.is_empty() || harness.state().notice.is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "Episode click timed out");
            thread::sleep(Duration::from_millis(5));
        }
        harness.run_steps(3);
        sent.extend(commands.try_iter());
        if let Some(id) = target {
            assert_eq!(sent, [player::Control::Stop]);
            let queued = harness
                .state_mut()
                .playback
                .episodes
                .take()
                .unwrap()
                .into_target()
                .unwrap();
            assert_eq!(queued.1.id, id);
            assert_eq!(queued.2, 1);
        } else {
            assert!(sent.is_empty());
            assert!(harness.state().playback.player.is_some());
            assert_eq!(
                harness.state().notice.as_deref(),
                Some("There is no next episode.")
            );
            assert!(
                harness
                    .get_by_label("Next episode")
                    .accesskit_node()
                    .is_disabled()
            );
            assert!(
                !harness
                    .get_by_label("Previous episode")
                    .accesskit_node()
                    .is_disabled()
            );
        }
        assert_eq!(harness.state().detail.as_ref().unwrap().id, current);
        assert_eq!(server.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    }
}

#[test]
fn eof_waits_for_the_episode_lookup_and_close_discards_a_late_reply() {
    for (manual_previous, close) in [(true, false), (false, false), (false, true)] {
        let (mut harness, server, _) = episode_fixture("20", false);
        let (events, rx) = mpsc::channel();
        harness.state_mut().playback.player.as_mut().unwrap().events = rx;
        harness.run_steps(3);
        if manual_previous {
            harness.get_by_label("Previous episode").click();
            harness.run_steps(2);
        }
        events.send(player::Event::EpisodeEnded).unwrap();
        events.send(player::Event::Finished(Ok(()))).unwrap();
        harness.run_steps(3);
        assert!(harness.state().playback.player.is_some());
        assert_eq!(harness.state().detail.as_ref().unwrap().id, "20");

        if close {
            harness
                .get_by_label("Close player and save progress")
                .click();
            harness.run_steps(3);
            assert!(harness.state().playback.episodes.is_none());
            assert!(harness.state().playback.player.is_none());
        }
        let mut items = vec![json!({"ratingKey":"20","type":"episode"})];
        if manual_previous || close {
            items.push(json!({"ratingKey":"30","type":"episode"}));
        }
        reply(&server, "/library/metadata/season/children", json!(items));
        if close {
            reply(
                &server,
                "/library/metadata/30",
                json!([{
                    "ratingKey":"30","type":"episode","Media":[{"Part":[{"key":"/parts/30.mkv"}]}]
                }]),
            );
        }
        // Once only the app owns the source, the lookup worker has sent its reply.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Arc::strong_count(harness.state().source.as_ref().unwrap()) > 1 {
            assert!(Instant::now() < deadline, "Episode lookup still active");
            harness.step();
            thread::sleep(Duration::from_millis(5));
        }
        harness.run_steps(2);
        assert!(harness.state().playback.player.is_none());
        assert!(harness.state().detail.is_none());
        assert_eq!(
            harness.state().notice.as_deref(),
            manual_previous.then_some("There is no previous episode.")
        );
        assert_eq!(server.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    }
}

#[test]
fn stopping_or_failing_an_episode_does_not_request_another() {
    for close in [true, false] {
        let (mut harness, server, _) = episode_fixture("20", false);
        let (events, rx) = mpsc::channel();
        harness.state_mut().playback.player.as_mut().unwrap().events = rx;
        harness.run_steps(3);
        let result = if close {
            harness
                .get_by_label("Close player and save progress")
                .click();
            harness.run_steps(2);
            Ok(())
        } else {
            Err("Stream interrupted.".into())
        };
        events.send(player::Event::Finished(result)).unwrap();
        harness.run_steps(3);
        assert!(harness.state().playback.player.is_none());
        assert!(harness.state().playback.episodes.is_none());
        assert_eq!(server.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    }
}
