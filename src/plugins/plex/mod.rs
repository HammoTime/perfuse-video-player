pub mod auth;

use super::{OpenOptions, Plugin, ServerKind, SignInMethod, token_only};
use crate::{
    cache::Artwork,
    http,
    media::{
        Browse, Capabilities, EpisodeParents, Item, Kind, Library, LibraryKind, MediaSource,
        PAGE_SIZE, Page, Playback, PlaybackState, Progress, SourceError, SourceResult, Stream,
        Version, newest_released,
    },
};
use reqwest::{Url, blocking::Client, header};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};

pub static PLUGIN: Plugin = Plugin {
    kind: ServerKind::Plex,
    id: "plex",
    name: "Plex",
    default_address: "http://localhost:32400",
    address_example: "https://192.168.1.20:32400",
    description: "Movies and TV. Sign in with your Plex account.",
    libraries: &[LibraryKind::Movies, LibraryKind::Shows],
    // Account sign-in runs in the browser and discovers servers through plex.tv.
    sign_in: &[SignInMethod::Account, SignInMethod::Token],
    authenticate: token_only,
    open: |credentials, options: OpenOptions| {
        Ok(Arc::new(Plex::new(
            &credentials.server,
            credentials.token.fixed()?,
            &credentials.client_id,
            options.cache_artwork,
        )?))
    },
};

// Intentionally no Debug: the client owns an authentication token.
struct Plex {
    base: Url,
    token: String,
    http: Client,
    artwork: Artwork,
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PlexItem {
    #[serde(default)]
    rating_key: String,
    #[serde(rename = "librarySectionID")]
    library_section_id: Option<serde_json::Value>,
    last_viewed_at: Option<u64>,
    #[serde(default)]
    title: String,
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default, rename = "Genre")]
    genres: Vec<Genre>,
    year: Option<u32>,
    /// Release or air date as `YYYY-MM-DD`.
    originally_available_at: Option<String>,
    index: Option<u32>,
    parent_index: Option<u32>,
    parent_rating_key: Option<String>,
    grandparent_rating_key: Option<String>,
    parent_title: Option<String>,
    grandparent_title: Option<String>,
    #[serde(default)]
    summary: String,
    thumb: Option<String>,
    art: Option<String>,
    duration: Option<u64>,
    view_offset: Option<u64>,
    #[serde(default)]
    view_count: u32,
    #[serde(default, rename = "Media")]
    media: Vec<Media>,
}

#[derive(Clone, Deserialize)]
struct Genre {
    tag: String,
}

fn kind(value: &str) -> Kind {
    match value {
        "movie" => Kind::Movie,
        "show" => Kind::Series,
        "season" => Kind::Season,
        "episode" => Kind::Episode,
        _ => Kind::Other,
    }
}

impl From<PlexItem> for Item {
    fn from(item: PlexItem) -> Self {
        let kind = kind(&item.kind);
        Self {
            id: item.rating_key,
            book: Default::default(),
            library_id: item.library_section_id.and_then(|v| match v {
                serde_json::Value::String(s) => Some(s),
                serde_json::Value::Number(n) => Some(n.to_string()),
                _ => None,
            }),
            last_viewed_at: item.last_viewed_at,
            title: item.title,
            kind,
            genres: item.genres.into_iter().map(|genre| genre.tag).collect(),
            year: item.year,
            release_date: item.originally_available_at,
            index: item.index,
            season_number: item.parent_index,
            episode_parents: EpisodeParents::from_ids(
                kind,
                item.parent_rating_key,
                item.grandparent_rating_key,
            ),
            series_title: if item.kind == "season" {
                item.parent_title
            } else {
                item.grandparent_title
            },
            summary: item.summary,
            thumb: item.thumb,
            art: item.art,
            duration_ms: item.duration,
            resume_ms: item.view_offset,
            watched: item.view_count > 0,
            versions: item.media.into_iter().map(Version::from).collect(),
        }
    }
}

#[derive(Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Media {
    video_codec: Option<String>,
    audio_codec: Option<String>,
    video_resolution: Option<String>,
    container: Option<String>,
    #[serde(default, rename = "Part")]
    parts: Vec<Part>,
}

impl From<Media> for Version {
    fn from(media: Media) -> Self {
        let stream = match media.parts.len() {
            0 => Stream::Unavailable,
            1 => media
                .parts
                .into_iter()
                .next()
                .and_then(|part| part.key)
                .map_or(Stream::Unavailable, Stream::Direct),
            _ => Stream::Multipart,
        };
        Self {
            video_codec: media.video_codec,
            audio_codec: media.audio_codec,
            video_resolution: media.video_resolution,
            container: media.container,
            stream,
        }
    }
}

#[derive(Clone, Deserialize, Default)]
struct Part {
    key: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct Section {
    key: String,
    title: String,
    #[serde(rename = "type")]
    kind: String,
}

// Directory entries describe libraries only on /library/sections. On a show's
// children endpoint they can be navigation shortcuts, e.g. "All episodes".
#[derive(Deserialize)]
struct Sections {
    #[serde(default, rename = "Directory")]
    directories: Vec<Section>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Container {
    #[serde(default, rename = "Metadata")]
    items: Vec<PlexItem>,
    total_size: Option<usize>,
    offset: Option<usize>,
}

#[derive(Deserialize)]
struct Response<T = Container> {
    #[serde(rename = "MediaContainer")]
    container: T,
}

impl Plex {
    fn new(
        server: &str,
        token: &str,
        client_id: &str,
        cache_artwork: bool,
    ) -> Result<Self, String> {
        let base = http::base_url(server)?;
        let token = token.trim();
        if token.is_empty() {
            return Err("Enter your Plex token.".into());
        }
        let mut headers = header::HeaderMap::new();
        let mut secret = header::HeaderValue::from_str(token)
            .map_err(|_| "The token contains invalid header characters.".to_owned())?;
        secret.set_sensitive(true);
        headers.insert("X-Plex-Token", secret);
        headers.insert(
            "X-Plex-Product",
            header::HeaderValue::from_static("Perfuse"),
        );
        headers.insert(
            "X-Plex-Version",
            header::HeaderValue::from_static(env!("CARGO_PKG_VERSION")),
        );
        headers.insert(
            "X-Plex-Client-Identifier",
            header::HeaderValue::from_str(client_id)
                .map_err(|_| "Invalid client identifier.".to_owned())?,
        );
        headers.insert(
            header::ACCEPT,
            header::HeaderValue::from_static("application/json"),
        );
        Ok(Self {
            base,
            token: token.to_owned(),
            http: http::client(headers)?,
            artwork: Artwork::new(cache_artwork),
        })
    }

    fn url(&self, path: &str) -> Result<Url, String> {
        let url = self
            .base
            .join(path)
            .map_err(|_| "Plex returned an invalid media path.".to_owned())?;
        if url.origin() != self.base.origin()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err("Plex returned a path outside the connected server.".into());
        }
        Ok(url)
    }

    fn request<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
        offset: Option<usize>,
    ) -> SourceResult<T> {
        let mut request = self.http.get(self.url(path)?).query(query);
        if let Some(offset) = offset {
            request = request
                .header("X-Plex-Container-Start", offset)
                .header("X-Plex-Container-Size", PAGE_SIZE);
        }
        http::json::<Response<T>>(http::send(request, "Plex")?, "Plex").map(|r| r.container)
    }

    fn require_download_permission(&self) -> SourceResult<()> {
        // Plex's original-file Save File operation is for the server owner.
        // Only that account's token may read this endpoint on the connected PMS.
        let account = http::send(self.http.get(self.url("/myplex/account")?), "Plex")?;
        let owner_required = SourceError::Forbidden(
            "Sign in with the account that owns this Plex server to download originals.".into(),
        );
        if matches!(
            account.status(),
            reqwest::StatusCode::FORBIDDEN | reqwest::StatusCode::NOT_FOUND
        ) {
            return Err(owner_required);
        }
        http::check_status(account.status(), "Plex")?;
        let account: serde_json::Value =
            http::json(account, "Plex").map_err(|_| owner_required.clone())?;
        if account["MyPlex"]["signInState"] == "ok"
            && account["MyPlex"]["username"]
                .as_str()
                .is_some_and(|name| !name.trim().is_empty())
        {
            return Ok(());
        }
        Err(owner_required)
    }
}

impl MediaSource for Plex {
    fn address(&self) -> &str {
        self.base.as_str()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            recently_released: true,
            children: true,
            downloads: true,
            ..Capabilities::default()
        }
    }

    fn libraries(&self) -> SourceResult<Vec<Library>> {
        Ok(self
            .request::<Sections>("/library/sections", &[], None)?
            .directories
            .into_iter()
            .filter_map(|s| {
                let kind = match s.kind.as_str() {
                    "movie" => LibraryKind::Movies,
                    "show" => LibraryKind::Shows,
                    _ => return None,
                };
                Some(Library {
                    id: s.key,
                    title: s.title,
                    kind,
                })
            })
            .collect())
    }

    fn browse(&self, scope: &Browse, search: &str, offset: usize) -> SourceResult<Page> {
        let search = search.trim();
        let mut query = Vec::new();
        let path = match scope {
            Browse::RecentlyAdded => "/library/recentlyAdded".to_owned(),
            Browse::ContinueWatching => "/library/onDeck".to_owned(),
            Browse::Library(library) if !search.is_empty() => {
                let media_type = if library.kind == LibraryKind::Shows {
                    "2"
                } else {
                    "1"
                };
                query.push(("type", media_type.to_owned()));
                query.push(("query", search.to_owned()));
                section_path(&library.id, "search")?
            }
            Browse::Library(library) => section_path(&library.id, "all")?,
            Browse::Children(id) => {
                query.push(("excludeAllLeaves", "1".to_owned()));
                format!("{}/children", metadata_path(id)?)
            }
        };
        let result: Container = self.request(&path, &query, Some(offset))?;
        if offset > 0 && result.offset.unwrap_or(0) != offset {
            return Err(
                "Plex did not honor the requested page. Refresh the library to start again.".into(),
            );
        }
        Ok(Page::new(
            result.items.into_iter().map(Item::from).collect(),
            result.offset.unwrap_or(0),
            result.total_size,
        ))
    }

    fn index_page(
        &self,
        library: &Library,
        search: &str,
        episodes: bool,
        offset: usize,
    ) -> SourceResult<Page> {
        let kind = if episodes {
            "4"
        } else if library.kind == LibraryKind::Shows {
            "2"
        } else {
            "1"
        };
        let mut request = self
            .http
            .get(self.url(&section_path(&library.id, "all")?)?)
            .query(&[
                ("type", kind),
                ("sort", "titleSort:asc"),
                ("includeOptionalElements", "Genre"),
            ])
            .header("X-Plex-Container-Start", offset)
            .header("X-Plex-Container-Size", crate::media::INDEX_PAGE_SIZE);
        if !search.is_empty() {
            request = request.query(&[("title", search)]);
        }
        let result = http::json::<Response>(http::send(request, "Plex")?, "Plex")?.container;
        if result.offset.unwrap_or(0) != offset {
            return Err("Plex did not honor the requested index page.".into());
        }
        let count = result.items.len();
        let items = result
            .items
            .into_iter()
            .map(|entry| {
                metadata_path(&entry.rating_key)?;
                let mut item = Item::from(entry);
                // Only the local path is used by the image transcoder or stored in search.
                for image in [&mut item.thumb, &mut item.art] {
                    *image = image
                        .as_deref()
                        .and_then(|path| self.url(path).ok().map(|url| url.path().to_owned()));
                }
                if item.library_id.as_ref().is_some_and(|id| id != &library.id) {
                    return Err("Plex returned an item from a different library.".into());
                }
                Ok(item)
            })
            .collect::<SourceResult<_>>()?;
        Page::index(items, offset, count, result.total_size)
    }

    /// Newest movies and episodes by release date across the given libraries.
    fn recently_released(&self, sections: &[Library]) -> SourceResult<Vec<Item>> {
        let mut items = vec![];
        for section in sections {
            // Episodes rather than shows, so new episodes of older series appear.
            let kind = if section.kind == LibraryKind::Shows {
                "4"
            } else {
                "1"
            };
            let query = [
                ("type", kind.to_owned()),
                ("sort", "originallyAvailableAt:desc".to_owned()),
            ];
            let result: Container =
                self.request(&section_path(&section.id, "all")?, &query, Some(0))?;
            items.extend(result.items.into_iter().map(Item::from));
        }
        Ok(newest_released(items))
    }

    fn item(&self, id: &str) -> SourceResult<Item> {
        let entry = self
            .request::<Container>(&metadata_path(id)?, &[], None)?
            .items
            .into_iter()
            .next()
            .ok_or("This item is no longer available.")?;
        if entry.rating_key != id {
            return Err("Plex returned a different item than requested.".into());
        }
        Ok(Item::from(entry))
    }

    /// Artwork from the local disk cache only, without a network request.
    fn prepared_thumbnail(&self, path: &str) -> Option<std::sync::Arc<image::RgbaImage>> {
        // Search stores the canonical local path used by the transcoder.
        self.artwork.prepared(self.address(), path)
    }

    fn cached_artwork(&self, path: &str) -> Option<image::RgbaImage> {
        self.artwork
            .cached(self.address(), self.url(path).ok()?.path())
    }

    /// Fetches artwork from the server and stores it in the disk cache.
    fn artwork(&self, path: &str) -> SourceResult<image::RgbaImage> {
        let source = self.url(path)?;
        let backdrop = source.path().split('/').any(|part| part == "art");
        let request = self.http.get(self.url("/photo/:/transcode")?).query(&[
            ("url", source.path()),
            ("width", if backdrop { "1280" } else { "360" }),
            ("height", if backdrop { "720" } else { "540" }),
            ("minSize", "1"),
        ]);
        self.artwork.fetch(self.address(), source.path(), request)
    }

    fn playback(&self, _: &Item, version: &Version, track: usize) -> SourceResult<Playback> {
        if track != 0 {
            return Err("Plex versions have a single playable file.".into());
        }
        let url = self.url(version.stream.direct_file()?)?;
        if !url.path().starts_with("/library/parts/")
            || url
                .query_pairs()
                .any(|(key, _)| key.eq_ignore_ascii_case("X-Plex-Token"))
        {
            return Err("Plex did not return a library media file.".into());
        }
        Ok(Playback {
            url,
            headers: vec![Playback::header("x-plex-token", &self.token)?],
        })
    }

    fn download(
        &self,
        item: &Item,
        version: &Version,
        track: usize,
    ) -> SourceResult<reqwest::blocking::Response> {
        if track != 0 || !matches!(item.kind, Kind::Movie | Kind::Episode) {
            return Err(SourceError::Unsupported(
                "Choose a single-file Plex movie or episode to download.".into(),
            ));
        }
        let url = self.url(version.stream.direct_file()?)?;
        let path = url.path();
        let lower_path = path.to_ascii_lowercase();
        let fields: Vec<_> = path.splitn(6, '/').collect();
        if url.query().is_some()
            || ["%2f", "%5c", "%25", "%00"]
                .iter()
                .any(|s| lower_path.contains(s))
            || !matches!(fields.as_slice(), ["", "library", "parts", part, stamp, name]
            if part.parse::<u64>().is_ok() && stamp.parse::<u64>().is_ok()
                && !name.is_empty() && !name.contains('/'))
        {
            return Err("Plex did not return a downloadable library part.".into());
        }
        self.require_download_permission()?;
        // PMS enforces the server owner's download permission in download mode.
        let request = self.http.get(url).query(&[("download", 1)]);
        http::download_response(http::send(request, "Plex")?, "Plex")
    }

    fn report(&self, item: &Item, _: &Version, progress: Progress) -> SourceResult<()> {
        let state = match progress.state {
            PlaybackState::Started => return Ok(()),
            PlaybackState::Playing => "playing",
            PlaybackState::Paused => "paused",
            PlaybackState::Stopped => "stopped",
        };
        let response = self
            .http
            .get(self.url("/:/timeline")?)
            .timeout(Duration::from_secs(4))
            .query(&[
                ("ratingKey", item.id.clone()),
                ("key", metadata_path(&item.id)?),
                ("state", state.to_owned()),
                ("time", progress.position_ms.to_string()),
                ("duration", progress.duration_ms.to_string()),
            ])
            .send()
            .map_err(|_| {
                SourceError::Unreachable("Playback progress could not reach Plex.".into())
            })?;
        http::check_status(response.status(), "Plex")
    }
}

fn metadata_path(id: &str) -> Result<String, String> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("Plex returned an invalid item identifier.".into());
    }
    Ok(format!("/library/metadata/{id}"))
}

fn section_path(id: &str, listing: &str) -> Result<String, String> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err("Plex returned an invalid library identifier.".into());
    }
    Ok(format!("/library/sections/{id}/{listing}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn adjacent_episode_crosses_pages_and_empty_seasons_in_show_order() {
        use crate::http_fixture::{fixture, ok};
        use crate::media::adjacent_episode;
        use serde_json::json;

        let entry = |id: &str, kind: &str| json!({"ratingKey":id, "type":kind});
        let listing = |offset, total, items| json!({"MediaContainer":{"offset":offset, "totalSize":total, "Metadata":items}});
        let detail = ok(
            "GET /library/metadata/e3",
            json!({"MediaContainer":{"Metadata":[{
                "ratingKey":"e3", "type":"episode", "parentRatingKey":"s1", "grandparentRatingKey":"show"
            }]}}),
        );
        let first = ok(
            "GET /library/metadata/s1/children",
            listing(0, 2, vec![entry("e1", "episode")]),
        );
        let second = ok(
            "GET /library/metadata/s1/children",
            listing(1, 2, vec![entry("e3", "episode")]),
        );
        let seasons = ok(
            "GET /library/metadata/show/children",
            listing(
                0,
                3,
                vec![
                    entry("s1", "season"),
                    entry("empty", "season"),
                    entry("s4", "season"),
                ],
            ),
        );
        let empty = ok(
            "GET /library/metadata/empty/children",
            listing(0, 0, vec![]),
        );
        let last = ok(
            "GET /library/metadata/s4/children",
            listing(0, 1, vec![entry("finale", "episode")]),
        );
        let (address, requests) = fixture(vec![
            detail,
            first.clone(),
            second.clone(),
            seasons.clone(),
            empty.clone(),
            last.clone(),
            last.clone(),
            seasons.clone(),
            empty,
            first,
            second,
            last,
            seasons,
        ]);
        let source = Plex::new(&address, "test-token", "test-device", false).unwrap();
        let penultimate = source.item("e3").unwrap();
        assert_eq!(
            adjacent_episode(&source, &penultimate, true)
                .unwrap()
                .as_deref(),
            Some("finale")
        );
        let finale = Item {
            id: "finale".into(),
            episode_parents: EpisodeParents::from_ids(
                Kind::Episode,
                Some("s4".into()),
                Some("show".into()),
            ),
            ..penultimate
        };
        assert_eq!(
            adjacent_episode(&source, &finale, false)
                .unwrap()
                .as_deref(),
            Some("e3")
        );
        assert_eq!(adjacent_episode(&source, &finale, true).unwrap(), None);
        let requests = requests.join().unwrap();
        assert!(
            requests[2]
                .headers
                .to_ascii_lowercase()
                .contains("x-plex-container-start: 1")
        );
    }

    #[test]
    fn index_search_pages_episode_titles_and_rejects_other_sections() {
        use crate::http_fixture::{fixture, ok};
        use serde_json::json;
        let body = |section: u32| {
            json!({"MediaContainer":{"offset":200,"totalSize":202,"Metadata":[
            {"ratingKey":"42","librarySectionID":section,"title":"Pilot","type":"episode","duration":3600000,
             "Genre":[{"tag":"Drama"}],"parentRatingKey":"2","grandparentRatingKey":"1",
             "thumb":"/library/metadata/42/thumb/1?X-Plex-Token=fixture"}]}})
        };
        let (address, requests) = fixture(vec![
            ok("GET /library/sections/7/all", body(7)),
            ok("GET /library/sections/7/all", body(9)),
        ]);
        let source = Plex::new(&address, "test-token", "test-device", false).unwrap();
        let shows = Library {
            id: "7".into(),
            title: "Shows".into(),
            kind: LibraryKind::Shows,
        };
        let page = source.index_page(&shows, "pilot", true, 200).unwrap();
        assert_eq!(page.next, Some(201));
        assert_eq!(page.items[0].genres, ["Drama"]);
        assert_eq!(page.items[0].duration_ms, Some(3_600_000));
        assert_eq!(
            page.items[0]
                .episode_parents
                .as_ref()
                .unwrap()
                .series_id
                .as_deref(),
            Some("1")
        );
        assert_eq!(
            page.items[0].thumb.as_deref(),
            Some("/library/metadata/42/thumb/1")
        );
        assert!(source.index_page(&shows, "pilot", true, 200).is_err());
        let requests = requests.join().unwrap();
        assert_eq!(requests[0].query("title").as_deref(), Some("pilot"));
        assert_eq!(requests[0].query("type").as_deref(), Some("4"));
        assert_eq!(
            requests[0].query("includeOptionalElements").as_deref(),
            Some("Genre")
        );
        assert!(
            requests[0]
                .headers
                .to_lowercase()
                .contains("x-plex-container-start: 200")
        );
    }

    #[test]
    fn season_keeps_its_show_and_season_titles() {
        let season: PlexItem =
            serde_json::from_str(r#"{"type":"season","parentTitle":"Loot","title":"Season 1"}"#)
                .unwrap();
        let item = Item::from(season);
        assert_eq!(item.series_title.as_deref(), Some("Loot"));
        assert_eq!(item.title, "Season 1");
    }

    #[test]
    fn tv_catalog_inherits_genres_from_indexed_series() {
        use crate::http_fixture::{fixture, ok};
        use crate::metadata::search::Title;
        use serde_json::json;

        let shows = json!({"MediaContainer":{"totalSize":3, "Metadata":[
            {"type":"show","ratingKey":"10","title":"Ghosts","Genre":[{"tag":"Comedy"}],"art":"/library/metadata/10/art/1"},
            {"type":"show","ratingKey":"20","title":"Ghosts","Genre":[{"tag":"Documentary"}]},
            {"type":"show","ratingKey":"30","title":"Coast","Genre":[{"tag":"Drama"}],"art":"/library/metadata/30/art/1?X-Plex-Token=fixture"}
        ]}});
        let episodes = json!({"MediaContainer":{"totalSize":5, "Metadata":[
            {"type":"episode","ratingKey":"11","title":"Pilot","duration":1800000,
             "grandparentRatingKey":"10","parentRatingKey":"12","thumb":"/library/metadata/11/thumb/1"},
            {"type":"episode","ratingKey":"12","title":"Special","duration":900000,"grandparentTitle":"Ghosts"},
            {"type":"episode","ratingKey":"31","title":"The bay","duration":1800000,"grandparentTitle":"Coast"},
            {"type":"episode","ratingKey":"32","title":"Preview","grandparentTitle":"Coast"},
            {"type":"episode","ratingKey":"33","title":"The inlet","duration":1800000,
             "grandparentTitle":"An older series title","grandparentRatingKey":"30","parentRatingKey":"35"}
        ]}});
        let (address, requests) = fixture(vec![
            ok("GET /library/sections/7/all", shows),
            ok("GET /library/sections/7/all", episodes),
            ok(
                "GET /library/metadata/11",
                json!({"MediaContainer":{"Metadata":[{"ratingKey":"44"}]}}),
            ),
        ]);
        let source = Plex::new(&address, "test-token", "test-device", false).unwrap();
        let library = Library {
            id: "7".into(),
            title: "TV".into(),
            kind: LibraryKind::Shows,
        };
        let mut titles = Vec::new();
        for episodes in [false, true] {
            let page = source.index_page(&library, "", episodes, 0).unwrap();
            titles.extend(page.items.into_iter().map(Title::from));
        }
        let items = crate::media::tv_catalog(&library, &titles).unwrap();
        assert_eq!(items[0].series_title.as_deref(), Some("Ghosts"));
        assert_eq!(items.len(), 4);
        assert_eq!(items[3].series_title.as_deref(), Some("Coast"));
        assert_eq!(items[0].genres, ["Comedy"]);
        assert_eq!(items[0].id, "11");
        assert_eq!(
            items[0].thumb.as_deref(),
            Some("/library/metadata/11/thumb/1")
        );
        assert!(items[0].art.is_none());
        assert!(items[1].genres.is_empty());
        assert!(items[1].art.is_none());
        assert_eq!(items[2].genres, ["Drama"]);
        assert_eq!(items[2].art.as_deref(), Some("/library/metadata/30/art/1"));
        assert!(source.item(&items[0].id).is_err());
        let requests = requests.join().unwrap();
        assert_eq!(requests[0].query("type").as_deref(), Some("2"));
        assert_eq!(requests[1].query("type").as_deref(), Some("4"));
    }

    #[test]
    fn validates_trust_boundaries_and_decodes_plex() {
        let plex = Plex::new("http://localhost:32400", "secret", "test-client", false).unwrap();
        assert!(plex.url("/library/parts/1/file.mkv").is_ok());
        for path in [
            "https://evil.test/file",
            "//evil.test/file",
            "http://user@localhost:32400/file",
        ] {
            assert!(plex.url(path).is_err());
        }
        assert!(Plex::new("file:///tmp/test", "secret", "test", false).is_err());
        assert!(
            Plex::new(
                "http://localhost:32400/?token=secret",
                "secret",
                "test",
                false
            )
            .is_err()
        );
        assert!(
            Plex::new(
                "http://localhost:32400",
                "bad\r\nHeader: value",
                "test",
                false
            )
            .is_err()
        );
        assert!(metadata_path("../1").is_err());
        assert!(section_path("1?token=x", "all").is_err());
        let response: Response = serde_json::from_str(r#"{"MediaContainer":{"offset":36,"totalSize":80,"Metadata":[{"ratingKey":"42","title":"Test","type":"movie","Media":[{"videoCodec":"hevc","Part":[{"key":"/library/parts/4/file.mkv"}]}]}]}}"#).unwrap();
        let page = Page::new(
            response
                .container
                .items
                .into_iter()
                .map(Item::from)
                .collect(),
            36,
            Some(80),
        );
        assert!(page.items[0].playable());
        assert_eq!(
            page.items[0].versions[0].stream.direct_file(),
            Ok("/library/parts/4/file.mkv")
        );
        assert!(page.has_next());
        assert!(http::read_limited(&b"1234"[..], 3).is_err());
    }

    #[test]
    fn downloads_ask_plex_for_an_authorised_original() {
        use crate::http_fixture::{fixture, ok};
        use serde_json::json;

        let route = "GET /library/parts/7/123/Film%20Part%201.mkv";
        let check = "GET /myplex/account";
        let owner = ok(
            check,
            json!({"MyPlex":{"signInState":"ok","username":"owner"}}),
        );
        let (origin, server) = fixture(vec![
            owner.clone(),
            (route, 200, b"video file".to_vec()),
            (check, 403, vec![]),
            ok(check, json!({"MediaContainer":{"allowSync":true}})),
            (check, 401, vec![]),
            owner,
            (route, 403, vec![]),
        ]);
        let plex = Plex::new(&origin, "test-token", "test-client", false).unwrap();
        let item = Item {
            kind: Kind::Movie,
            ..Item::default()
        };
        let mut version = Version::default();
        for path in [
            "/library/parts/7/123/file.mkv?download=0",
            "/library/parts/7/123/../../sessions",
            "/library/parts/7/123/%2fother",
            "https://other.invalid/library/parts/7/123/file.mkv",
        ] {
            version.stream = Stream::Direct(path.into());
            assert!(plex.download(&item, &version, 0).is_err());
        }
        version.stream = Stream::Direct("/library/parts/7/123/Film%20Part%201.mkv".into());
        assert!(plex.download(&item, &version, 1).is_err());
        let response = plex.download(&item, &version, 0).unwrap();
        assert_eq!(response.bytes().unwrap().as_ref(), b"video file");
        for _ in 0..2 {
            assert!(matches!(plex.download(&item, &version, 0),
                Err(SourceError::Forbidden(ref message)) if message.contains("owns this Plex server")));
        }
        assert!(matches!(
            plex.download(&item, &version, 0),
            Err(SourceError::Unauthorized(_))
        ));
        assert!(matches!(
            plex.download(&item, &version, 0),
            Err(SourceError::Forbidden(_))
        ));
        for request in server.join().unwrap() {
            if request.url.path() == "/myplex/account" {
                assert!(request.url.query().is_none());
                assert!(
                    request
                        .headers
                        .to_ascii_lowercase()
                        .contains("accept: application/json")
                );
            } else {
                assert_eq!(request.url.query(), Some("download=1"));
            }
            assert!(
                request
                    .headers
                    .to_ascii_lowercase()
                    .contains("x-plex-token: test-token")
            );
        }
    }

    #[test]
    fn http_auth_pagination_and_redirects() {
        use std::{io::Write, net::TcpListener, thread};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for index in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    assert_eq!(stream.read(&mut byte).unwrap(), 1);
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap().to_lowercase();
                assert!(request.contains("x-plex-token: test-secret\r\n"));
                assert!(request.contains("x-plex-client-identifier: integration\r\n"));
                assert!(!request.lines().next().unwrap().contains("test-secret"));
                if index == 0 {
                    assert!(
                        request
                            .starts_with("get /library/sections/1/search?type=2&query=the+chosen ")
                    );
                    assert!(request.contains("x-plex-container-start: 36\r\n"));
                    assert!(request.contains("x-plex-container-size: 36\r\n"));
                    let body = r#"{"MediaContainer":{"offset":36,"totalSize":37,"Metadata":[{"ratingKey":"37","title":"The Chosen","type":"show"}]}}"#;
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                } else if index == 1 {
                    write!(stream, "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/leak\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                } else {
                    write!(stream, "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                }
            }
        });
        let plex = Plex::new(
            &format!("http://{address}"),
            "test-secret",
            "integration",
            false,
        )
        .unwrap();
        let library = Library {
            id: "1".into(),
            title: "TV Shows".into(),
            kind: LibraryKind::Shows,
        };
        let page = plex
            .browse(&Browse::Library(library), " The Chosen ", 36)
            .unwrap();
        assert_eq!(page.offset, 36);
        assert_eq!(page.items[0].title, "The Chosen");
        assert!(!page.has_next());
        assert!(
            plex.libraries()
                .unwrap_err()
                .message()
                .contains("redirected")
        );
        assert!(plex.libraries().unwrap_err().is_unauthorized());
        server.join().unwrap();
    }

    #[test]
    fn recently_released_merges_libraries_by_date() {
        use std::{io::Write, net::TcpListener, thread};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for expected in [
                "get /library/sections/1/all?type=1&sort=originallyavailableat%3adesc ",
                "get /library/sections/2/all?type=4&sort=originallyavailableat%3adesc ",
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    assert_eq!(stream.read(&mut byte).unwrap(), 1);
                    request.push(byte[0]);
                }
                let request = String::from_utf8(request).unwrap().to_lowercase();
                assert!(request.starts_with(expected), "{request}");
                let body = if expected.contains("/1/") {
                    r#"{"MediaContainer":{"Metadata":[{"ratingKey":"1","title":"New Film","type":"movie","originallyAvailableAt":"2026-11-01"},{"ratingKey":"2","title":"Undated","type":"movie"}]}}"#
                } else {
                    r#"{"MediaContainer":{"Metadata":[{"ratingKey":"3","title":"Newer Episode","type":"episode","originallyAvailableAt":"2026-11-20"}]}}"#
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let plex = Plex::new(
            &format!("http://{address}"),
            "test-secret",
            "integration",
            false,
        )
        .unwrap();
        let sections =
            [("1", LibraryKind::Movies), ("2", LibraryKind::Shows)].map(|(id, kind)| Library {
                id: id.into(),
                title: String::new(),
                kind,
            });
        let titles: Vec<_> = plex
            .recently_released(&sections)
            .unwrap()
            .into_iter()
            .map(|item| item.title)
            .collect();
        assert_eq!(titles, ["Newer Episode", "New Film"]);
        server.join().unwrap();
    }
}
