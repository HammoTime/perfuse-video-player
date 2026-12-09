use super::radio_catalog;
use crate::{
    http_fixture::{fixture, ok},
    media::{Book, CHAPTER_BATCH_SIZE, Item, Kind, Library, LibraryKind},
    metadata::{Store, search::Title},
    plugins::{Credentials, OpenOptions, ServerKind},
};
use serde_json::{Value, json};
use std::{cell::Cell, fs};

fn detail(id: &str, revision: u64, label: &str) -> Value {
    json!({
        "id": id, "libraryId":"books", "mediaType":"book", "updatedAt":revision,
        "media":{
            "metadata":{"title":id}, "numTracks":1, "numChapters":1,
            "tracks":[{"ino":"1","duration":10.0}],
            "chapters":[{"title":label,"start":0.0,"end":10.0}]
        }
    })
}

fn credentials(server: String) -> Credentials {
    Credentials {
        kind: ServerKind::Audiobookshelf,
        server,
        token: "test-token".into(),
        client_id: "radio-cache-test".into(),
    }
}

fn library() -> Library {
    Library {
        id: "books".into(),
        title: "Books".into(),
        kind: LibraryKind::Audiobooks,
    }
}

fn indexed(id: &str, revision: u64) -> Title {
    Title::from(Item {
        id: id.into(),
        title: id.into(),
        kind: Kind::Audiobook,
        duration_ms: Some(10_000),
        book: Book {
            updated_at: Some(revision),
            num_chapters: Some(1),
            ..Book::default()
        },
        ..Item::default()
    })
}

#[test]
fn cold_radio_can_play_a_preview_before_fetching_the_remaining_books() {
    let titles: Vec<_> = (0..=CHAPTER_BATCH_SIZE)
        .map(|i| indexed(&format!("book-{i}"), 1))
        .collect();
    let chapters: Vec<_> = titles[..CHAPTER_BATCH_SIZE]
        .iter()
        .map(|t| detail(&t.id, 1, "Opening"))
        .collect();
    let (server, requests) = fixture(vec![ok(
        "POST /api/items/batch/get",
        json!({"libraryItems":chapters}),
    )]);
    let session = credentials(server);
    let source = (session.kind.plugin().open)(&session, OpenOptions::default()).unwrap();
    let cancelled = Cell::new(false);
    let result = radio_catalog(
        source.as_ref(),
        &library(),
        &titles,
        None,
        false,
        || cancelled.get(),
        |preview| {
            assert_eq!(preview.len(), CHAPTER_BATCH_SIZE);
            assert!(
                preview
                    .iter()
                    .all(|book| book.book.chapters[0].end_ms == 10_000)
            );
            cancelled.set(true);
        },
    );
    assert!(cancelled.get());
    assert!(result.err().unwrap().to_string().contains("cancelled"));
    let requests = requests.join().unwrap();
    assert_eq!(
        requests[0].body["libraryItemIds"].as_array().unwrap().len(),
        CHAPTER_BATCH_SIZE
    );
}

#[test]
fn radio_restores_chapters_and_fetches_only_books_that_changed() {
    let mut no_timings = detail("no-timings", 0, "");
    no_timings["media"]["chapters"] = json!([]);
    let (server, requests) = fixture(vec![
        ok(
            "POST /api/items/batch/get",
            json!({"libraryItems":[
                detail("unchanged", 1, "Introduction"),
                detail("revised", 1, "First edition"),
                detail("retired", 1, "Previous volume"),
                no_timings,
            ]}),
        ),
        ok(
            "POST /api/items/batch/get",
            json!({"libraryItems":[
                detail("revised", 2, "Second edition")
            ]}),
        ),
    ]);
    let session = credentials(server);
    let source = (session.kind.plugin().open)(&session, OpenOptions::default()).unwrap();
    let library = library();
    let mut chapterless = indexed("chapterless", 1);
    chapterless.num_chapters = Some(0);
    let mut unknown = indexed("no-timings", 0);
    unknown.num_chapters = None;
    unknown.updated_at = None;
    let titles = vec![
        indexed("unchanged", 1),
        indexed("revised", 1),
        indexed("retired", 1),
        chapterless,
        unknown,
    ];
    let (books, cold) = radio_catalog(
        source.as_ref(),
        &library,
        &titles,
        None,
        false,
        || false,
        |_| {},
    )
    .unwrap();
    assert_eq!(books.len(), 3);

    let root = std::env::temp_dir().join(format!("perfuse-chapter-cache-{}", std::process::id()));
    let store = Store::in_dir(Some(root.clone()), "audiobookshelf", &session.server);
    let file = store.search_file(&session, &library).unwrap();
    file.save_chapters(&cold);
    let disk = file.load_chapters().unwrap();
    let (books, warm) = radio_catalog(
        source.as_ref(),
        &library,
        &titles,
        Some(&disk),
        false,
        || false,
        |_| {},
    )
    .unwrap();
    assert_eq!(books.len(), 3);

    let titles = vec![indexed("unchanged", 1), indexed("revised", 2)];
    let (books, latest) = radio_catalog(
        source.as_ref(),
        &library,
        &titles,
        Some(&warm),
        true,
        || false,
        |_| {},
    )
    .unwrap();
    assert_eq!(books.len(), 2);
    let revised = books.iter().find(|b| b.id == "revised").unwrap();
    assert_eq!(revised.book.chapters[0].title, "Second edition");
    let requests = requests.join().unwrap();
    assert_eq!(
        requests[0].body["libraryItemIds"].as_array().unwrap().len(),
        4
    );
    assert_eq!(requests[1].body, json!({"libraryItemIds":["revised"]}));
    file.save_chapters(&latest);
    let bytes = fs::read_to_string(file.chapter_path()).unwrap();
    assert!(!bytes.contains("retired"));
    assert!(!bytes.contains("test-token"));
    fs::write(file.chapter_path(), b"truncated").unwrap();
    assert!(file.load_chapters().is_none());
    file.save_chapters(&latest);
    file.remove();
    assert!(file.load_chapters().is_none());
    store.forget();
    let _ = fs::remove_dir(root);
}
