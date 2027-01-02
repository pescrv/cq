//! The station's location (QTH) for `serve`, from the command line or the config file.
//!
//! There is no default: unset means unset. Messages never repeat the values given.

use std::path::Path;

use serde::Serialize;

use crate::watch::FileConfig;

/// Where the receiver is, as `engine.getState` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Station {
    pub lat_deg: f64,
    pub lon_deg: f64,
}

/// A location as typed: a latitude and longitude, or a Maidenhead locator.
#[derive(Debug, Default, Clone)]
pub struct Location {
    pub lat_deg: Option<f64>,
    pub lon_deg: Option<f64>,
    pub locator: Option<String>,
}

impl Location {
    fn station(&self) -> Result<Option<Station>, String> {
        let station = match (self.lat_deg, self.lon_deg, self.locator.as_deref()) {
            (None, None, None) => return Ok(None),
            (None, None, Some(locator)) => from_locator(locator).ok_or(
                "not a Maidenhead locator: four or six characters, such as JN58 or JN58td",
            )?,
            (Some(lat_deg), Some(lon_deg), None) => {
                if !(-90.0..=90.0).contains(&lat_deg) {
                    return Err("latitude must be between -90 and 90 degrees".to_string());
                }
                if !(-180.0..=180.0).contains(&lon_deg) {
                    return Err("longitude must be between -180 and 180 degrees".to_string());
                }
                Station { lat_deg, lon_deg }
            }
            (_, _, Some(_)) => {
                return Err("give a locator or latitude and longitude, not both".to_string())
            }
            _ => return Err("latitude and longitude must be given together".to_string()),
        };
        Ok(Some(station))
    }
}

/// Centre of a four or six character locator.
fn from_locator(locator: &str) -> Option<Station> {
    let c = locator.trim().to_ascii_uppercase().into_bytes();
    if c.len() != 4 && c.len() != 6 {
        return None;
    }
    let digit = |i: usize, first: u8, last: u8| {
        (first..=last)
            .contains(&c[i])
            .then(|| f64::from(c[i] - first))
    };
    let lon = -180.0 + digit(0, b'A', b'R')? * 20.0 + digit(2, b'0', b'9')? * 2.0;
    let lat = -90.0 + digit(1, b'A', b'R')? * 10.0 + digit(3, b'0', b'9')?;
    let (east, north) = if c.len() == 6 {
        (
            (digit(4, b'A', b'X')? + 0.5) / 12.0,
            (digit(5, b'A', b'X')? + 0.5) / 24.0,
        )
    } else {
        (1.0, 0.5)
    };
    Some(Station {
        lat_deg: lat + north,
        lon_deg: lon + east,
    })
}

/// The location given on the command line, else the one in the config file. The file is
/// checked either way.
pub fn resolve(command_line: &Location, config: Option<&Path>) -> Result<Option<Station>, String> {
    let file = match config {
        Some(path) => {
            let file = FileConfig::load(path)?;
            Location {
                lat_deg: file.latitude,
                lon_deg: file.longitude,
                locator: file.locator,
            }
            .station()
            .map_err(|e| format!("invalid config '{}': {e}", path.display()))?
        }
        None => None,
    };
    Ok(command_line.station()?.or(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coords(lat_deg: f64, lon_deg: f64) -> Location {
        Location {
            lat_deg: Some(lat_deg),
            lon_deg: Some(lon_deg),
            locator: None,
        }
    }

    fn locator(text: &str) -> Location {
        Location {
            locator: Some(text.to_string()),
            ..Location::default()
        }
    }

    fn config(name: &str, text: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("cq-station-{}-{name}", std::process::id()));
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn there_is_no_default() {
        assert_eq!(resolve(&Location::default(), None), Ok(None));
        let path = config("empty.toml", "device = \"sim\"\n");
        assert_eq!(resolve(&Location::default(), Some(&path)), Ok(None));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn ranges_are_checked_and_values_are_not_repeated() {
        for bad in [
            coords(90.5, 0.0),
            coords(0.0, -180.5),
            coords(f64::NAN, 0.0),
            coords(0.0, f64::INFINITY),
        ] {
            let err = bad.station().unwrap_err();
            assert!(err.contains("must be between"), "{err}");
            assert!(!err.contains("90.5") && !err.contains("180.5"), "{err}");
        }
        assert!(coords(-90.0, 180.0).station().is_ok());
        let half = Location {
            lat_deg: Some(1.0),
            ..Location::default()
        };
        assert!(half.station().unwrap_err().contains("together"));
        let both = Location {
            locator: Some("JN58".to_string()),
            ..coords(1.0, 2.0)
        };
        assert!(both.station().unwrap_err().contains("not both"));
    }

    #[test]
    fn locators_give_the_centre_of_their_square() {
        assert_eq!(
            locator("jj00").station(),
            Ok(Some(Station {
                lat_deg: 0.5,
                lon_deg: 1.0
            }))
        );
        // Munich.
        let at = locator("JN58td").station().unwrap().unwrap();
        assert!((at.lat_deg - 48.146).abs() < 0.021 && (at.lon_deg - 11.625).abs() < 0.001);
        for bad in ["", "JN5", "JN58t", "ZZ00", "JN5xtd", "JN58zz", "JN58td99"] {
            assert!(locator(bad).station().is_err(), "{bad}");
        }
    }

    #[test]
    fn the_command_line_wins_over_the_file() {
        let toml = config("station.toml", "latitude = 10\nlongitude = 20.5\n");
        let json = config("station.json", r#"{"locator": "JJ00"}"#);
        let from = |cli: &Location, path: &Path| resolve(cli, Some(path)).unwrap().unwrap();
        assert!((from(&Location::default(), &toml).lon_deg - 20.5).abs() < 1e-9);
        assert!((from(&Location::default(), &json).lat_deg - 0.5).abs() < 1e-9);
        assert!((from(&coords(-5.0, 6.0), &toml).lat_deg + 5.0).abs() < 1e-9);
        assert!((from(&locator("JJ00"), &toml).lon_deg - 1.0).abs() < 1e-9);
        for path in [toml, json] {
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn a_bad_file_is_an_error_even_if_the_command_line_has_a_location() {
        let half = config("half.toml", "latitude = 10\n");
        let err = resolve(&coords(1.0, 2.0), Some(&half)).unwrap_err();
        assert!(
            err.contains("half.toml") && err.contains("together"),
            "{err}"
        );
        assert!(resolve(&Location::default(), Some(Path::new("/nonexistent.toml"))).is_err());
        let _ = std::fs::remove_file(half);
    }
}
