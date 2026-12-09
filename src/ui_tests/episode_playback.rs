use super::*;

#[test]
#[ignore = "requires native libmpv and tools/demo_server.py on loopback"]
fn native_episode_buttons_and_autoplay_switch_and_save_progress() {
    fn wait_for(harness: &mut Harness<'_, App>, ready: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            harness.step();
            let app = harness.state();
            assert!(app.error.is_none(), "{:?}", app.error);
            if ready(app) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "Timed out playing {} at {}s, notice: {:?}",
                app.playback.playing_title,
                app.playback.playing_seconds,
                app.notice
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    let source = session::open(&session::Session {
        kind: ServerKind::Plex,
        server: "http://127.0.0.1:32499".into(),
        token: "demo".into(),
        client_id: "episode-playback-test".into(),
    })
    .unwrap();
    let first = source.item("102").unwrap();
    let second = source.item("103").unwrap();
    for (item, position_ms) in [(&first, 0), (&second, 8000)] {
        source
            .report(
                item,
                &item.versions[0],
                media::Progress {
                    state: media::PlaybackState::Stopped,
                    position_ms,
                    duration_ms: item.duration_ms.unwrap(),
                },
            )
            .unwrap();
    }

    let mut harness = app_harness([860.0, 620.0], 1.0 / 60.0);
    let ctx = harness.ctx.clone();
    let app = harness.state_mut();
    app.source = Some(source.clone());
    app.detail = Some(first.clone());
    app.resume = false;
    app.start_item(
        &ctx,
        first.clone(),
        source.clone(),
        None,
        StartMode::Library,
    );
    wait_for(&mut harness, |app| app.playback.playing_seconds > 0.25);

    harness.get_by_label("Next episode").click();
    wait_for(&mut harness, |app| {
        app.playback.playing_title == second.title && app.playback.playing_seconds > 8.25
    });
    let saved_first = source.item(&first.id).unwrap().resume_ms.unwrap();
    assert!((250..8000).contains(&saved_first));
    harness.get_by_label("Pause").click();
    wait_for(&mut harness, |app| app.playback.paused);

    harness.get_by_label("Previous episode").click();
    wait_for(&mut harness, |app| {
        app.playback.playing_title == first.title
            && app.playback.playing_seconds > saved_first as f64 / 1000.0 + 0.25
    });
    let saved_second = source.item(&second.id).unwrap().resume_ms.unwrap();
    assert!(saved_second > 8250);

    // Run through both file endings so the real worker decides when to autoplay.
    harness.state().playback.player.as_ref().unwrap().speed(3.0);
    wait_for(&mut harness, |app| {
        app.playback.playing_title == second.title
            && app.playback.playing_seconds > saved_second as f64 / 1000.0 + 0.25
    });
    assert!(source.item(&first.id).unwrap().watched);
    harness.state().playback.player.as_ref().unwrap().speed(3.0);
    wait_for(&mut harness, |app| app.playback.player.is_none());
    assert!(source.item(&second.id).unwrap().watched);
    assert!(harness.state().notice.is_none());
}
