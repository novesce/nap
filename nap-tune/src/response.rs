//! Optional device error relative to a chosen target, measured before NAP.
use std::fs::File;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, ensure};

pub(crate) struct Response(Vec<(f32, f32)>);

impl Response {
    pub(crate) fn read(path: &Path) -> Result<Self> {
        const MAX_BYTES: u64 = 2 * 1024 * 1024;
        let mut text = String::new();
        let file = File::open(path).context("opening response CSV")?;
        ensure!(
            file.metadata()?.is_file(),
            "response must be a regular file"
        );
        file.take(MAX_BYTES + 1).read_to_string(&mut text)?;
        ensure!(text.len() as u64 <= MAX_BYTES, "response exceeds 2 MiB");
        let response = Self::parse(&text)?;
        ensure!(
            crate::probe::TONES
                .iter()
                .any(|&hz| response.error(hz).is_some()),
            "response must span at least one probe tone from 36 to 11990 Hz"
        );
        Ok(response)
    }

    fn parse(text: &str) -> Result<Self> {
        let mut points = Vec::new();
        let mut first = true;
        for (n, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (hz, db) = line
                .split_once(',')
                .with_context(|| format!("row {} must contain Hz,error_db", n + 1))?;
            let (hz, db) = (hz.trim(), db.trim());
            let header =
                first && hz.eq_ignore_ascii_case("hz") && db.eq_ignore_ascii_case("error_db");
            first = false;
            if header {
                continue;
            }
            let hz: f32 = hz
                .parse()
                .with_context(|| format!("invalid Hz at row {}", n + 1))?;
            let db: f32 = db
                .parse()
                .with_context(|| format!("invalid error_db at row {}", n + 1))?;
            ensure!(
                (20.0..=20_000.0).contains(&hz) && (-40.0..=40.0).contains(&db),
                "row {} must be 20–20000 Hz and −40…40 dB",
                n + 1
            );
            ensure!(
                points.last().is_none_or(|&(prev, _)| hz > prev),
                "frequencies must increase at row {}",
                n + 1
            );
            points.push((hz, db));
        }
        ensure!(points.len() >= 2, "provide at least two response points");
        Ok(Self(points))
    }

    // Interpolate in octaves. Do not extend a measured error across unmeasured bands.
    fn error(&self, hz: f32) -> Option<f32> {
        let i = self.0.partition_point(|&(f, _)| f < hz);
        let &(hi, y) = self.0.get(i)?;
        if hz == hi {
            return Some(y);
        }
        let &(lo, x) = self.0.get(i.checked_sub(1)?)?;
        Some(x + (y - x) * (hz / lo).log2() / (hi / lo).log2())
    }

    // Smooth across ±1/3 octave. Partially invert the deviation, avoiding
    // boosts into a deep null or outside a small speaker's useful range.
    pub(crate) fn correction(&self, hz: f32, min_boost_hz: f32) -> f32 {
        let Some(db) = self.error(hz) else { return 0.0 };
        let step = 2f32.powf(1.0 / 3.0);
        let smoothed =
            (self.error(hz / step).unwrap_or(db) + 2.0 * db + self.error(hz * step).unwrap_or(db))
                / 4.0;
        let max_boost = if hz < min_boost_hz { 0.0 } else { 3.0 };
        (-0.6 * smoothed).clamp(-3.0, max_boost)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn correction_is_smoothed_bounded_and_band_limited() -> Result<()> {
        let response = Response::parse("# example\nHz,error_db\n40,-20\n160,20\n320,20")?;
        assert_eq!(response.error(80.), Some(0.));
        assert_eq!(response.correction(40., 0.), 3.);
        assert_eq!(response.correction(40., 120.), 0.);
        assert_eq!(response.correction(160., 0.), -3.);
        assert_eq!(response.correction(1000., 0.), 0.);
        let spike = Response::parse("50,0\n99,0\n100,4\n101,0\n160,0")?;
        assert_eq!(spike.correction(100., 0.), -1.2);
        Ok(())
    }

    #[test]
    fn rejects_invalid_csv() {
        for text in [
            "",
            "10,0\n160,2",
            "100,0",
            "100,0\n100,1",
            "100,0\n98,1",
            "100,0\n200,NaN",
            "100,0\n200,42",
            "100,0\n200,2,4",
        ] {
            assert!(Response::parse(text).is_err(), "accepted {text}");
        }
    }
}
