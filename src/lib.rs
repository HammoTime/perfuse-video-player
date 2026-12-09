//! Perfuse's media model and compiled-in media source plugins.

pub mod channels;
pub mod downloads;
pub mod media;
pub mod metadata;
pub mod plugins;

mod cache;
mod http;
pub use http::unencrypted_remote;
#[cfg(test)]
#[path = "plugins/http_fixture.rs"]
mod http_fixture;

pub fn trim_artwork_cache() {
    if let Some(dir) = cache::dir() {
        cache::trim(&dir);
    }
}

pub fn prepare_artwork_cache() {
    trim_artwork_cache();
    if let Some(dir) = cache::dir() {
        cache::thumbnails::restore(&dir);
    }
}
