//! First-paint search previews. The UI only reads prepared pixels; a worker
//! restores small raw tiles and converts artwork cached by earlier releases.
use image::{RgbaImage, imageops};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    io::Read,
    path::Path,
    sync::{Arc, LazyLock, Mutex},
    time::SystemTime,
};

const WIDTH: u32 = 54;
const HEIGHT: u32 = 60;
const BYTES: usize = WIDTH as usize * HEIGHT as usize * 4;
const MAX_TILES: usize = 64 * 1024 * 1024 / BYTES;

#[derive(Default)]
struct Tiles {
    images: HashMap<u64, Arc<RgbaImage>>,
    order: VecDeque<u64>,
}

static TILES: LazyLock<Mutex<Tiles>> = LazyLock::new(Mutex::default);

impl Tiles {
    fn insert(&mut self, key: u64, image: RgbaImage, restoring: bool) {
        if restoring && (self.images.len() >= MAX_TILES || self.images.contains_key(&key)) {
            return;
        }
        if self.images.insert(key, Arc::new(image)).is_some() {
            return;
        }
        if restoring {
            self.order.push_front(key);
        } else {
            self.order.push_back(key);
        }
        if self.images.len() > MAX_TILES
            && let Some(oldest) = self.order.pop_front()
        {
            self.images.remove(&oldest);
        }
    }
}

pub(crate) fn get(origin: &str, path: &str) -> Option<Arc<RgbaImage>> {
    TILES
        .lock()
        .unwrap()
        .images
        .get(&super::key(origin, path))
        .cloned()
}

fn cropped(image: &RgbaImage) -> RgbaImage {
    let (w, h) = image.dimensions();
    let cw = w.min((h * WIDTH / HEIGHT).max(1));
    let ch = h.min((w * HEIGHT / WIDTH).max(1));
    let crop = imageops::crop_imm(image, (w - cw) / 2, (h - ch) / 2, cw, ch);
    imageops::thumbnail(&*crop, WIDTH, HEIGHT)
}

fn save(path: &Path, image: &RgbaImage) {
    let partial = path.with_extension(format!(
        "{}-{:?}.tile-part",
        std::process::id(),
        std::thread::current().id()
    ));
    if fs::write(&partial, image.as_raw())
        .and_then(|()| fs::rename(&partial, path))
        .is_err()
    {
        let _ = fs::remove_file(partial);
    }
}

pub(super) fn remember(path: &Path, key: u64, image: &RgbaImage) {
    let tile = cropped(image);
    save(&path.with_extension("tile"), &tile);
    TILES.lock().unwrap().insert(key, tile, false);
}

fn load_or_convert(dir: &Path, key: u64) -> Option<RgbaImage> {
    let tile = dir.join(format!("{key:016x}.tile"));
    if let Ok(file) = fs::File::open(&tile) {
        let mut bytes = Vec::with_capacity(BYTES);
        if file
            .take((BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .is_ok()
            && bytes.len() == BYTES
        {
            return RgbaImage::from_raw(WIDTH, HEIGHT, bytes);
        }
    }
    let mut bytes = Vec::new();
    const MAX_ENCODED: u64 = 8 * 1024 * 1024;
    fs::File::open(tile.with_extension("img"))
        .ok()?
        .take(MAX_ENCODED + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_ENCODED {
        return None;
    }
    let image = cropped(&super::decode(&bytes).ok()?);
    save(&tile, &image);
    Some(image)
}

pub(crate) fn restore(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files = HashMap::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("img" | "tile")
        ) {
            continue;
        }
        let Some(key) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| u64::from_str_radix(s, 16).ok())
        else {
            continue;
        };
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let known = files.entry(key).or_insert((false, modified));
        known.0 |= path.extension().is_some_and(|s| s == "tile");
        known.1 = known.1.max(modified);
    }
    let mut files: Vec<_> = files.into_iter().collect();
    // Pick recent artwork within the memory budget, then restore ready-made
    // tiles first so a legacy poster conversion never holds up a saved tile.
    files.sort_unstable_by_key(|&(_, (_, time))| std::cmp::Reverse(time));
    files.truncate(MAX_TILES);
    files.sort_by_key(|&(_, (prepared, _))| !prepared);
    for (key, _) in files {
        let present = TILES.lock().unwrap().images.contains_key(&key);
        if !present && let Some(image) = load_or_convert(dir, key) {
            TILES.lock().unwrap().insert(key, image, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_art_is_prepared_locally_and_the_tile_restores_without_the_poster() {
        let dir = std::env::temp_dir().join(format!("perfuse-tile-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let origin = "http://cached-fixture.invalid";
        let path = "/poster/17";
        let key = super::super::key(origin, path);
        let file = super::super::file(&dir, origin, path);
        let poster = RgbaImage::from_pixel(128, 50, image::Rgba([10, 20, 30, 255]));
        poster
            .save_with_format(&file, image::ImageFormat::Png)
            .unwrap();
        restore(&dir);
        let first = get(origin, path).unwrap();
        assert_eq!(first.dimensions(), (WIDTH, HEIGHT));
        assert_eq!(first.get_pixel(0, 0), poster.get_pixel(0, 0));
        assert!(get("http://other-fixture.invalid", path).is_none());
        fs::remove_file(&file).unwrap();
        {
            let mut tiles = TILES.lock().unwrap();
            tiles.images.remove(&key);
            tiles.order.retain(|k| *k != key);
        }
        restore(&dir);
        assert_eq!(get(origin, path).as_deref(), Some(first.as_ref()));
        fs::remove_file(file.with_extension("tile")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
