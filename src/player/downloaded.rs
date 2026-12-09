use perfuse::{
    downloads::Saved,
    media::{
        Browse, Capabilities, Item, Library, MediaSource, Page, Playback, Progress, Source,
        SourceError, SourceResult, Version,
    },
};
use reqwest::Url;
use std::sync::Arc;

/// The player uses the same chapter timeline and progress pipeline for a local copy.
/// Only validated, store-owned track files are reachable from this source.
pub(crate) struct DownloadedSource {
    saved: Saved,
    tracks: Vec<Url>,
}

impl DownloadedSource {
    pub(crate) fn open(saved: &Saved) -> Result<Source, String> {
        let mut tracks = Vec::new();
        for path in saved.paths()? {
            let url = Url::from_file_path(&path)
                .map_err(|_| "Could not open the downloaded file on this device.")?;
            if url.host().is_some() {
                return Err("Downloaded files must be on a local drive.".into());
            }
            tracks.push(url);
        }
        Ok(Arc::new(Self {
            saved: saved.clone(),
            tracks,
        }))
    }
}

impl MediaSource for DownloadedSource {
    fn address(&self) -> &str {
        ""
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn libraries(&self) -> SourceResult<Vec<Library>> {
        Ok(Vec::new())
    }

    fn browse(&self, _: &Browse, _: &str, _: usize) -> SourceResult<Page> {
        Ok(Page::default())
    }

    fn item(&self, id: &str) -> SourceResult<Item> {
        if id != self.saved.item.id {
            return Err(SourceError::Failed(
                "This title is not in the download.".into(),
            ));
        }
        Ok(self.saved.resume_item())
    }

    fn cached_artwork(&self, _: &str) -> Option<image::RgbaImage> {
        None
    }

    fn artwork(&self, _: &str) -> SourceResult<image::RgbaImage> {
        Err(SourceError::Unsupported(
            "Artwork is unavailable for this download.".into(),
        ))
    }

    fn playback(&self, _: &Item, _: &Version, track: usize) -> SourceResult<Playback> {
        Ok(Playback {
            url: self
                .tracks
                .get(track)
                .cloned()
                .ok_or("The download is missing a media file.")?,
            headers: Vec::new(),
        })
    }

    fn report(&self, _: &Item, _: &Version, progress: Progress) -> SourceResult<()> {
        self.saved
            .save_progress(&progress)
            .map_err(SourceError::Failed)
    }
}
