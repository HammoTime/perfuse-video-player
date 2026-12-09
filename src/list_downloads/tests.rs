use super::*;
use serde_json::json;
use std::fs;

#[path = "../plugins/http_fixture.rs"]
mod http_fixture;
use http_fixture::{fixture, ok};

fn finish(run: &mut Run, store: &mut Downloads) -> Result<(), String> {
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(8);
    while !run.poll(store, &ctx)? {
        assert!(Instant::now() < deadline, "episode download timed out");
        thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[test]
fn retrying_a_season_keeps_the_completed_episode_and_downloads_only_the_rest() {
    let episode = |id, name| {
        json!({
            "Id": id, "Name": name, "Type": "Episode", "SeasonId": "season",
            "MediaSources": [{"Id": id, "Container": "mp4", "SupportsDirectPlay": true}]
        })
    };
    let first = episode("a", "Pilot");
    let second = episode("b", "Finale");
    let unavailable = json!({"Id":"extra","Name":"Bonus","Type":"Episode","SeasonId":"season"});
    let listing = ok(
        "GET /Items",
        json!({"Items": [&first, &unavailable, &second], "TotalRecordCount": 3}),
    );
    let first = ok("GET /Items/a", first);
    let second = ok("GET /Items/b", second);
    let unavailable = ok("GET /Items/extra", unavailable);
    let (server, requests) = fixture(vec![
        listing.clone(),
        first.clone(),
        ("GET /Items/a/Download", 200, b"pilot".to_vec()),
        unavailable.clone(),
        second.clone(),
        ("GET /Items/b/Download", 403, vec![]),
        listing.clone(),
        first.clone(),
        unavailable,
        second,
        ("GET /Items/b/Download", 200, b"finale".to_vec()),
        listing,
        first,
    ]);
    let source = session::open(&session::Session {
        kind: ServerKind::Jellyfin,
        server,
        token: "test-token".into(),
        client_id: "episode-download-fixture".into(),
    })
    .unwrap();
    let season = || {
        Run::new(
            Target {
                source: source.clone(),
                scope: "fixture".into(),
                server_name: "TV".into(),
                resolution: prefs::Resolution::Server,
            },
            Item {
                id: "season".into(),
                title: "Season 1".into(),
                kind: Kind::Season,
                ..Item::default()
            },
        )
    };
    let root = std::env::temp_dir().join(format!(
        "perfuse-season-batch-{}-{}",
        std::process::id(),
        perfuse::channels::now_ms()
    ));
    fs::create_dir(&root).unwrap();
    let mut store = Downloads::open(root.clone());
    let mut first_try = season();
    assert!(finish(&mut first_try, &mut store).is_err());
    assert_eq!(
        (first_try.saved, first_try.skipped, first_try.unavailable),
        (1, 0, 1)
    );
    assert_eq!(store.saved().len(), 1);
    assert_eq!(
        fs::read(&store.saved()[0].paths().unwrap()[0]).unwrap(),
        b"pilot"
    );

    let mut retry = season();
    finish(&mut retry, &mut store).unwrap();
    assert_eq!(retry.total, Some(3));
    assert_eq!((retry.saved, retry.skipped, retry.unavailable), (1, 1, 1));
    let mut files: Vec<_> = store
        .saved()
        .iter()
        .map(|entry| fs::read(&entry.paths().unwrap()[0]).unwrap())
        .collect();
    files.sort();
    assert_eq!(files, [b"finale".to_vec(), b"pilot".to_vec()]);
    let pilot = store
        .saved()
        .iter()
        .find(|entry| entry.item.title == "Pilot")
        .unwrap();
    fs::remove_file(&pilot.paths().unwrap()[0]).unwrap();
    let mut damaged = season();
    let error = finish(&mut damaged, &mut store).unwrap_err();
    assert!(error.contains("incomplete"), "{error}");
    assert_eq!((damaged.saved, damaged.skipped), (0, 0));
    let requests = requests.join().unwrap();
    assert!(
        requests
            .iter()
            .all(|r| r.headers.contains("test-token") && r.body.is_null())
    );
    assert_eq!(requests[0].query("parentId").as_deref(), Some("season"));
    fs::remove_dir_all(root).unwrap();
}
