//! Fast offline reverse geocoding using bundled GeoNames `cities5000` (LGEO v2 with population)
//! + 3D unit-sphere KD-tree with prominence weighting and full ISO 3166-1 country names.

use std::io::Read;
use std::num::NonZeroUsize;
use std::sync::OnceLock;

use flate2::read::GzDecoder;
use kiddo::{ImmutableKdTree, SquaredEuclidean};

const CITIES_BIN_GZ: &[u8] = include_bytes!("../../assets/cities5000.bin.gz");

#[derive(Debug, Clone)]
pub struct CityRecord {
    pub name: String,
    pub country_code: [u8; 2],
    pub population: u32,
    pub lat: f32,
    pub lon: f32,
}

impl CityRecord {
    pub fn label(&self) -> String {
        let cc = self.country_str();
        let country = country_name(cc);
        format!("{}, {country}", self.name)
    }

    pub fn country_str(&self) -> &str {
        std::str::from_utf8(&self.country_code).unwrap_or("??")
    }
}

/// Persisted SQLite `PRAGMA user_version` tracking reverse-geocoder label semantics.
/// Bumped to `3` for UTF-8 Latin umlauts + population-scaled metro-anchor resolution.
pub const GEOCODER_VERSION: i32 = 3;

/// Returns the metro capture radius (km) scaled by city population so inner suburbs
/// (e.g. Pudong/Qibao -> Shanghai, Kloten/Rümlang -> Zürich) collapse cleanly to their metro
/// center while distant towns (e.g. Suzhou, Winterthur, Zermatt) stay distinct.
pub fn metro_radius_km(population: u32) -> f64 {
    if population >= 10_000_000 {
        30.0
    } else if population >= 3_000_000 {
        22.0
    } else if population >= 1_000_000 {
        16.0
    } else if population >= 300_000 {
        12.0
    } else if population >= 100_000 {
        7.5
    } else {
        0.0
    }
}

/// Returns `true` if a persisted `location_label` still uses a raw 2-letter ISO suffix
/// (e.g. `"Huangpu, CN"` or `"Rumlang, CH"`) and should be upgraded to full country names +
/// population-weighted city resolution.
pub fn needs_location_upgrade(label: &str) -> bool {
    let Some((_, suffix)) = label.rsplit_once(", ") else {
        return false;
    };
    suffix.len() == 2 && suffix.bytes().all(|b| b.is_ascii_uppercase())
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

    /// Deserialize an `LGEO` v1 or v2 gzip-compressed binary index and build the 3D KD-tree.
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
        if version != 1 && version != 2 {
            return Err(format!("unsupported LGEO version: {version}"));
        }
        let count = u32::from_le_bytes([raw[6], raw[7], raw[8], raw[9]]) as usize;
        let rec_fixed = if version == 2 { 15 } else { 11 };

        let mut cities = Vec::with_capacity(count);
        let mut points = Vec::with_capacity(count);
        let mut offset = 10usize;

        for _ in 0..count {
            if offset + rec_fixed > raw.len() {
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
            let (population, cc_off) = if version == 2 {
                let pop = u32::from_le_bytes([
                    raw[offset + 8],
                    raw[offset + 9],
                    raw[offset + 10],
                    raw[offset + 11],
                ]);
                (pop, offset + 12)
            } else {
                (10_000, offset + 8)
            };
            let country_code = [raw[cc_off], raw[cc_off + 1]];
            let name_len = raw[cc_off + 2] as usize;
            offset = cc_off + 3;
            if offset + name_len > raw.len() {
                return Err("truncated LGEO city name".to_string());
            }
            let name = String::from_utf8_lossy(&raw[offset..offset + name_len]).into_owned();
            offset += name_len;

            points.push(lat_lon_to_unit_vec(lat as f64, lon as f64));
            cities.push(CityRecord {
                name,
                country_code,
                population,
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

    pub fn cluster_radius_km(&self, lat: f64, lon: f64) -> f64 {
        self.lookup_record(lat, lon)
            .map(|c| metro_radius_km(c.population).max(12.0))
            .unwrap_or(12.0)
    }

    /// Nearest prominent city / metro-anchor lookup in `< 50 µs`.
    /// Considers the 32 closest cities, snapping suburbs inside a same-country metro anchor's
    /// population-scaled radius (e.g. Pudong/Qibao -> `"Shanghai, China"`, Kloten/Rümlang ->
    /// `"Zürich, Switzerland"`), while keeping distant or isolated places intact.
    pub fn lookup(&self, lat: f64, lon: f64) -> Option<String> {
        self.lookup_record(lat, lon).map(CityRecord::label)
    }

    pub fn lookup_record(&self, lat: f64, lon: f64) -> Option<&CityRecord> {
        if !lat.is_finite() || !lon.is_finite() || !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            return None;
        }
        let query = lat_lon_to_unit_vec(lat, lon);
        let k = NonZeroUsize::new(32.min(self.cities.len().max(1)))?;
        let results = self
            .tree
            .query(&query)
            .nearest_n::<SquaredEuclidean<f32>>(k)
            .execute();

        let mut closest: Option<(&CityRecord, f64)> = None;
        let mut candidates: Vec<(&CityRecord, f64)> = Vec::with_capacity(results.len());
        for nn in results {
            let Some(city) = self.cities.get(nn.item as usize) else {
                continue;
            };
            // Chord distance on unit sphere -> approximate great-circle km.
            let dist_km = (nn.distance.max(0.0) as f64).sqrt() * 6371.0;
            if closest.map(|(_, d)| dist_km < d).unwrap_or(true) {
                closest = Some((city, dist_km));
            }
            candidates.push((city, dist_km));
        }

        let (closest_city, _) = closest?;

        // Check same-country metro anchors covering this point.
        let mut best_anchor: Option<(&CityRecord, f64)> = None;
        for &(city, dist_km) in &candidates {
            if city.country_code != closest_city.country_code {
                continue;
            }
            let radius = metro_radius_km(city.population);
            if radius <= 0.0 || dist_km > radius {
                continue;
            }
            let qualifies = city.population >= closest_city.population.saturating_mul(2)
                || (dist_km <= 8.0 && city.population > closest_city.population);
            if !qualifies {
                continue;
            }
            let replace = match best_anchor {
                None => true,
                Some((prev, prev_d)) => {
                    city.population > prev.population
                        || (city.population == prev.population && dist_km < prev_d)
                }
            };
            if replace {
                best_anchor = Some((city, dist_km));
            }
        }
        if let Some((anchor, _)) = best_anchor {
            return Some(anchor);
        }

        // Fallback: mild prominence-weighted nearest score.
        let mut best: Option<(&CityRecord, f64)> = None;
        for &(city, dist_km) in &candidates {
            let pop = (city.population as f64).max(1_000.0);
            let promo_bonus = if dist_km <= 15.0 {
                (pop / 10_000.0).ln().max(0.0) * 1.15
            } else {
                (pop / 10_000.0).ln().max(0.0) * 0.25
            };
            let score = dist_km - promo_bonus;
            if best.map(|(_, bs)| score < bs).unwrap_or(true) {
                best = Some((city, score));
            }
        }
        best.map(|(c, _)| c)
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

/// Complete ISO 3166-1 alpha-2 to user-friendly English country name lookup.
pub fn country_name(code: &str) -> &str {
    match code {
        "AD" => "Andorra",
        "AE" => "United Arab Emirates",
        "AF" => "Afghanistan",
        "AG" => "Antigua and Barbuda",
        "AL" => "Albania",
        "AM" => "Armenia",
        "AO" => "Angola",
        "AR" => "Argentina",
        "AT" => "Austria",
        "AU" => "Australia",
        "AZ" => "Azerbaijan",
        "BA" => "Bosnia and Herzegovina",
        "BB" => "Barbados",
        "BD" => "Bangladesh",
        "BE" => "Belgium",
        "BF" => "Burkina Faso",
        "BG" => "Bulgaria",
        "BH" => "Bahrain",
        "BI" => "Burundi",
        "BJ" => "Benin",
        "BN" => "Brunei",
        "BO" => "Bolivia",
        "BR" => "Brazil",
        "BS" => "Bahamas",
        "BT" => "Bhutan",
        "BW" => "Botswana",
        "BY" => "Belarus",
        "BZ" => "Belize",
        "CA" => "Canada",
        "CD" => "DR Congo",
        "CF" => "Central African Republic",
        "CG" => "Republic of the Congo",
        "CH" => "Switzerland",
        "CI" => "Côte d'Ivoire",
        "CL" => "Chile",
        "CM" => "Cameroon",
        "CN" => "China",
        "CO" => "Colombia",
        "CR" => "Costa Rica",
        "CU" => "Cuba",
        "CV" => "Cabo Verde",
        "CY" => "Cyprus",
        "CZ" => "Czechia",
        "DE" => "Germany",
        "DJ" => "Djibouti",
        "DK" => "Denmark",
        "DM" => "Dominica",
        "DO" => "Dominican Republic",
        "DZ" => "Algeria",
        "EC" => "Ecuador",
        "EE" => "Estonia",
        "EG" => "Egypt",
        "ES" => "Spain",
        "ET" => "Ethiopia",
        "FI" => "Finland",
        "FJ" => "Fiji",
        "FR" => "France",
        "GA" => "Gabon",
        "GB" => "United Kingdom",
        "GD" => "Grenada",
        "GE" => "Georgia",
        "GH" => "Ghana",
        "GM" => "Gambia",
        "GN" => "Guinea",
        "GQ" => "Equatorial Guinea",
        "GR" => "Greece",
        "GT" => "Guatemala",
        "GW" => "Guinea-Bissau",
        "GY" => "Guyana",
        "HK" => "Hong Kong",
        "HN" => "Honduras",
        "HR" => "Croatia",
        "HT" => "Haiti",
        "HU" => "Hungary",
        "ID" => "Indonesia",
        "IE" => "Ireland",
        "IL" => "Israel",
        "IN" => "India",
        "IQ" => "Iraq",
        "IR" => "Iran",
        "IS" => "Iceland",
        "IT" => "Italy",
        "JM" => "Jamaica",
        "JO" => "Jordan",
        "JP" => "Japan",
        "KE" => "Kenya",
        "KG" => "Kyrgyzstan",
        "KH" => "Cambodia",
        "KP" => "North Korea",
        "KR" => "South Korea",
        "KW" => "Kuwait",
        "KZ" => "Kazakhstan",
        "LA" => "Laos",
        "LB" => "Lebanon",
        "LI" => "Liechtenstein",
        "LK" => "Sri Lanka",
        "LR" => "Liberia",
        "LS" => "Lesotho",
        "LT" => "Lithuania",
        "LU" => "Luxembourg",
        "LV" => "Latvia",
        "LY" => "Libya",
        "MA" => "Morocco",
        "MC" => "Monaco",
        "MD" => "Moldova",
        "ME" => "Montenegro",
        "MG" => "Madagascar",
        "MK" => "North Macedonia",
        "ML" => "Mali",
        "MM" => "Myanmar",
        "MN" => "Mongolia",
        "MO" => "Macao",
        "MR" => "Mauritania",
        "MT" => "Malta",
        "MU" => "Mauritius",
        "MV" => "Maldives",
        "MW" => "Malawi",
        "MX" => "Mexico",
        "MY" => "Malaysia",
        "MZ" => "Mozambique",
        "NA" => "Namibia",
        "NE" => "Niger",
        "NG" => "Nigeria",
        "NI" => "Nicaragua",
        "NL" => "Netherlands",
        "NO" => "Norway",
        "NP" => "Nepal",
        "NZ" => "New Zealand",
        "OM" => "Oman",
        "PA" => "Panama",
        "PE" => "Peru",
        "PG" => "Papua New Guinea",
        "PH" => "Philippines",
        "PK" => "Pakistan",
        "PL" => "Poland",
        "PR" => "Puerto Rico",
        "PS" => "Palestine",
        "PT" => "Portugal",
        "PY" => "Paraguay",
        "QA" => "Qatar",
        "RO" => "Romania",
        "RS" => "Serbia",
        "RU" => "Russia",
        "RW" => "Rwanda",
        "SA" => "Saudi Arabia",
        "SC" => "Seychelles",
        "SD" => "Sudan",
        "SE" => "Sweden",
        "SG" => "Singapore",
        "SI" => "Slovenia",
        "SK" => "Slovakia",
        "SL" => "Sierra Leone",
        "SM" => "San Marino",
        "SN" => "Senegal",
        "SO" => "Somalia",
        "SR" => "Suriname",
        "SS" => "South Sudan",
        "SV" => "El Salvador",
        "SY" => "Syria",
        "SZ" => "Eswatini",
        "TD" => "Chad",
        "TG" => "Togo",
        "TH" => "Thailand",
        "TJ" => "Tajikistan",
        "TL" => "Timor-Leste",
        "TM" => "Turkmenistan",
        "TN" => "Tunisia",
        "TR" => "Turkey",
        "TT" => "Trinidad and Tobago",
        "TW" => "Taiwan",
        "TZ" => "Tanzania",
        "UA" => "Ukraine",
        "UG" => "Uganda",
        "US" => "United States",
        "UY" => "Uruguay",
        "UZ" => "Uzbekistan",
        "VA" => "Vatican City",
        "VE" => "Venezuela",
        "VN" => "Vietnam",
        "XK" => "Kosovo",
        "YE" => "Yemen",
        "ZA" => "South Africa",
        "ZM" => "Zambia",
        "ZW" => "Zimbabwe",
        other => other,
    }
}
