//! Fast offline reverse geocoding using bundled GeoNames `cities5000` + 3D unit-sphere KD-tree.

use std::io::Read;
use std::sync::OnceLock;

use flate2::read::GzDecoder;
use kiddo::{ImmutableKdTree, SquaredEuclidean};

const CITIES_BIN_GZ: &[u8] = include_bytes!("../../assets/cities5000.bin.gz");

#[derive(Debug, Clone)]
pub struct CityRecord {
    pub name: String,
    pub country_code: [u8; 2],
    pub lat: f32,
    pub lon: f32,
}

impl CityRecord {
    pub fn label(&self) -> String {
        let cc = std::str::from_utf8(&self.country_code).unwrap_or("??");
        format!("{}, {cc}", self.name)
    }

    pub fn country_str(&self) -> &str {
        std::str::from_utf8(&self.country_code).unwrap_or("??")
    }
}

pub struct ReverseGeocoder {
    cities: Vec<CityRecord>,
    tree: ImmutableKdTree<f32, 3>,
}

impl ReverseGeocoder {
    /// Get the process-wide singleton geocoder (lazy-initialized once from embedded assets).
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<ReverseGeocoder> = OnceLock::new();
        INSTANCE.get_or_init(|| Self::from_gzip_bytes(CITIES_BIN_GZ).expect("valid cities5000 index"))
    }

    /// Deserialize the `LGEO` gzip-compressed binary index and construct the 3D KD-tree.
    pub fn from_gzip_bytes(bytes: &[u8]) -> Result<Self, String> {
        let mut decoder = GzDecoder::new(bytes);
        let mut raw = Vec::new();
        decoder
            .read_to_end(&mut raw)
            .map_err(|e| format!("decompress cities5000: {e}"))?;

        if raw.len() < 10 || &raw[0..4] != b"LGEO" {
            return Err("invalid LGEO header".to_string());
        }
        let version = u16::from_le_bytes([raw[4], raw[5]]);
        if version != 1 {
            return Err(format!("unsupported LGEO version: {version}"));
        }
        let count = u32::from_le_bytes([raw[6], raw[7], raw[8], raw[9]]) as usize;

        let mut cities = Vec::with_capacity(count);
        let mut points = Vec::with_capacity(count);
        let mut offset = 10usize;

        for _ in 0..count {
            if offset + 11 > raw.len() {
                return Err("truncated LGEO record".to_string());
            }
            let lat = f32::from_le_bytes([
                raw[offset],
                raw[offset + 1],
                raw[offset + 2],
                raw[offset + 3],
            ]);
            let lon = f32::from_le_bytes([
                raw[offset + 4],
                raw[offset + 5],
                raw[offset + 6],
                raw[offset + 7],
            ]);
            let country_code = [raw[offset + 8], raw[offset + 9]];
            let name_len = raw[offset + 10] as usize;
            offset += 11;
            if offset + name_len > raw.len() {
                return Err("truncated LGEO city name".to_string());
            }
            let name = String::from_utf8_lossy(&raw[offset..offset + name_len]).into_owned();
            offset += name_len;

            points.push(lat_lon_to_unit_vec(lat as f64, lon as f64));
            cities.push(CityRecord {
                name,
                country_code,
                lat,
                lon,
            });
        }

        let tree = ImmutableKdTree::new_from_slice(&points)
            .map_err(|e| format!("build kdtree: {e:?}"))?;
        Ok(Self { cities, tree })
    }

    pub fn city_count(&self) -> usize {
        self.cities.len()
    }

    pub fn has_country(&self, cc: &str) -> bool {
        self.cities.iter().any(|c| c.country_str() == cc)
    }

    /// Nearest city lookup in `< 50 µs`.
    pub fn lookup(&self, lat: f64, lon: f64) -> Option<String> {
        self.lookup_record(lat, lon).map(CityRecord::label)
    }

    pub fn lookup_record(&self, lat: f64, lon: f64) -> Option<&CityRecord> {
        if !lat.is_finite() || !lon.is_finite() || lat < -90.0 || lat > 90.0 || lon < -180.0 || lon > 180.0 {
            return None;
        }
        let query = lat_lon_to_unit_vec(lat, lon);
        let nearest = self
            .tree
            .query(&query)
            .nearest_one::<SquaredEuclidean<f32>>()
            .execute();
        self.cities.get(nearest.item as usize)
    }
}

#[inline]
fn lat_lon_to_unit_vec(lat_deg: f64, lon_deg: f64) -> [f32; 3] {
    let lat = lat_deg.to_radians();
    let lon = lon_deg.to_radians();
    let cos_lat = lat.cos();
    [
        (cos_lat * lon.cos()) as f32,
        (cos_lat * lon.sin()) as f32,
        lat.sin() as f32,
    ]
}
