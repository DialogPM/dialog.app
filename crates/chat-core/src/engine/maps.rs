//! Map tiles for shared locations, through our own server (server-rs tiles.rs, docs/API.md
//! "Map tiles"), never straight from a public tile server.
//!
//! A public tile server asked directly would learn the user's IP address together with the
//! area on screen, which is where the shared location is. Here the tiles come from
//! `GET /v1/tiles/{z}/{x}/{y}.png` on the account's server: anonymous (no token, a connection
//! pool of its own, see api.rs `map_tile`), cached by the server, so the upstream only ever
//! sees the server. The server sees the tiles and the IP address, not the account.
//!
//! What is asked for is kept coarse where the app can choose: the small map of a location
//! message shows the four zoom-15 tiles of the zoom-14 tile the point is in (`bubble_block`),
//! with the point wherever it falls in them, so the tiles say "somewhere in these ~2 km", not
//! where the point is. Interactive maps (opened by the user) load what is on screen, as any
//! map does, up to the server's `max_zoom` (the apps enlarge beyond it).
//!
//! A small cache in memory (shared by every profile: tiles are not account data) spares the
//! server repeated requests while a chat is scrolled.

use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Mutex;

use serde::Serialize;

use super::Inner;
use crate::error::{CoreError, Result};

/// Highest zoom any app asks for (servers announce their own, at most this).
pub const MAX_ZOOM: u8 = 19;
const CACHE_TILES: usize = 256;
/// Zoom of the small map of a location message; its tiles are the 2x2 block of the tile of
/// the point one level up.
pub const BUBBLE_ZOOM: u8 = 15;

static CACHE: Mutex<VecDeque<((u8, u32, u32), Vec<u8>)>> = Mutex::new(VecDeque::new());

/// Whether z/x/y names a tile.
pub fn valid_tile(z: u8, x: u32, y: u32) -> bool {
    z <= MAX_ZOOM && (x as u64) < (1u64 << z) && (y as u64) < (1u64 << z)
}

/// The tile (x, y) at zoom `z` that contains a point (Web Mercator, as every tile server).
pub fn tile_of(lat: f64, lng: f64, z: u8) -> (u32, u32) {
    let n = (1u64 << z) as f64;
    let lat = lat.clamp(-85.051_128, 85.051_128).to_radians();
    let x = ((lng + 180.0) / 360.0 * n).floor().clamp(0.0, n - 1.0);
    let y = ((1.0 - (lat.tan() + 1.0 / lat.cos()).ln() / std::f64::consts::PI) / 2.0 * n).floor().clamp(0.0, n - 1.0);
    (x as u32, y as u32)
}

/// The tiles the small map of a location message may show: the 2x2 block at `BUBBLE_ZOOM`
/// that makes up the tile of the point at `BUBBLE_ZOOM - 1` (first x, first y; the block spans
/// x..=x+1, y..=y+1). The apps place their view inside it, so nothing outside is asked for.
pub fn bubble_block(lat: f64, lng: f64) -> (u32, u32) {
    let (x, y) = tile_of(lat, lng, BUBBLE_ZOOM - 1);
    (x * 2, y * 2)
}

#[derive(Debug, Clone, Serialize)]
pub struct MapInfo {
    /// The server serves tiles: without them the apps show no map (coordinates only).
    pub available: bool,
    pub max_zoom: u8,
    pub attribution: String,
}

impl Inner {
    /// What the server says about its tiles (`tiles` of /v1/info).
    pub async fn map_info(self: &Rc<Self>) -> Result<MapInfo> {
        let info = self.session()?.api.info().await?;
        Ok(match info.tiles {
            Some(t) => MapInfo { available: true, max_zoom: t.max_zoom.min(MAX_ZOOM), attribution: t.attribution },
            None => MapInfo { available: false, max_zoom: 0, attribution: String::new() },
        })
    }

    /// One map tile (PNG bytes) through the server.
    pub async fn map_tile(self: &Rc<Self>, z: u8, x: u32, y: u32) -> Result<Vec<u8>> {
        if !valid_tile(z, x, y) {
            return Err(CoreError::invalid("no such tile"));
        }
        if let Some(hit) = CACHE.lock().ok().and_then(|c| c.iter().find(|(k, _)| *k == (z, x, y)).map(|(_, v)| v.clone())) {
            return Ok(hit);
        }
        let bytes = self.session()?.api.map_tile(z, x, y).await?;
        if let Ok(mut c) = CACHE.lock() {
            c.retain(|(k, _)| *k != (z, x, y));
            c.push_back(((z, x, y), bytes.clone()));
            while c.len() > CACHE_TILES {
                c.pop_front();
            }
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_are_checked() {
        assert!(valid_tile(0, 0, 0));
        assert!(!valid_tile(0, 1, 0));
        assert!(valid_tile(15, 32767, 32767));
        assert!(!valid_tile(15, 32768, 0));
        assert!(!valid_tile(20, 0, 0));
    }

    #[test]
    fn tile_of_a_point() {
        // Berlin at zoom 15 (the formula of the OSM wiki, "Slippy map tilenames").
        assert_eq!(tile_of(52.5200, 13.4050, 15), (17604, 10746));
        assert_eq!(tile_of(0.0, 0.0, 1), (1, 1));
        assert_eq!(tile_of(-89.0, -180.0, 3), (0, 7), "clamped to the map");
        // The block of the small map holds the point's own tile.
        let (bx, by) = bubble_block(52.5200, 13.4050);
        let (tx, ty) = tile_of(52.5200, 13.4050, BUBBLE_ZOOM);
        assert!((bx..=bx + 1).contains(&tx) && (by..=by + 1).contains(&ty));
        assert_eq!((bx % 2, by % 2), (0, 0));
    }
}
