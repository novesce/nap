//! Native presets and EasyEffects output conversion, all performed off the audio thread.

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// A single EQ magnitude response. The engine combines these at its graph rate.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EqBand {
    /// "both", "mid", "side", "left" or "right".
    pub channel: String,
    /// "bell", "low_shelf", "high_shelf", "low_pass", "high_pass" or "notch".
    pub kind: String,
    /// Center or cutoff frequency in Hz.
    pub hz: f32,
    /// Boost or cut in dB for bells and shelves.
    pub gain_db: f32,
    /// Quality factor controlling bandwidth or resonance.
    pub q: f32,
}

/// A linked stereo compressor covering a half-open frequency interval.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CompressorBand {
    /// Inclusive lower crossover in Hz.
    pub start_hz: f32,
    /// Exclusive upper crossover in Hz.
    pub end_hz: f32,
    /// Level in dBFS above which compression applies.
    pub threshold_db: f32,
    /// Input to output ratio above threshold. Unity disables reduction.
    pub ratio: f32,
    /// Gain reduction time constant in milliseconds.
    pub attack_ms: f32,
    /// Gain recovery time constant in milliseconds.
    pub release_ms: f32,
    /// Fixed gain applied to this interval in dB.
    #[serde(default)]
    pub makeup_db: f32,
}

/// Validated by the loader before any allocation or coefficient generation in the DSP.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default = "neutral", deny_unknown_fields)]
pub struct NapParams {
    /// Display name of the tuning.
    pub name: String,
    /// Keep the streaming delay and skip all effects.
    pub bypass: bool,
    /// Trim before dynamics in dB.
    pub input_db: f32,
    /// Trim before the final limiter in dB.
    pub output_db: f32,
    /// Linear stereo factor, with unity preserving the original width.
    pub width: f32,
    /// Frequency below which the two channels collapse to mono. Zero disables.
    pub mono_bass_hz: f32,
    /// Attack enhancement amount, 0 to 1.
    pub transient: f32,
    /// High-frequency share of transient enhancement, 0 to 1.
    pub sharpness: f32,
    /// Generated sub-octave level, 0 to 1.
    pub sub_bass: f32,
    /// Strength of perceptual band leveling, 0 to 1.
    pub leveler: f32,
    /// Strength of the slow, stereo-linked Music target follower, 0 to 1.
    pub music_eq: f32,
    /// How strongly the adaptive EQ discounts short-lived sounds, 0 to 1.
    pub eq_persistence: f32,
    /// Control predicted bass peaks before they reach the full-band limiter, 0 to 1.
    pub bass_headroom: f32,
    /// Lift quiet stereo detail under a stronger center in the same band, 0 to 1.
    pub spatial_detail: f32,
    /// Focus speech-band energy when both channels share a strong center, 0 to 1.
    pub dialogue: f32,
    /// Level-dependent midrange and stereo detail lift, 0 to 1.
    pub clarity: f32,
    /// Hold the clarity, presence and stereo detail contours independent of level.
    pub static_contour: bool,
    /// Follow the original stereo program's K-weighted level before peak limiting.
    pub bypass_loudness: bool,
    /// Default gain reduction time constant in milliseconds.
    pub attack_ms: f32,
    /// Default gain recovery time constant in milliseconds.
    pub release_ms: f32,
    /// Single-range bass threshold in dBFS.
    pub compressor_threshold_db: f32,
    /// Single-range bass compression ratio.
    pub compressor_ratio: f32,
    /// Upper edge of the bass compressor in Hz. Zero disables it.
    pub compressor_end_hz: f32,
    /// Ordered, non-overlapping ranges overriding the single-range bass settings.
    pub compressor_bands: Vec<CompressorBand>,
    /// Strength of harmonic enhancement, 0 to 1.
    pub exciter: f32,
    /// Adaptive upper-midrange contour in dB.
    pub presence_db: f32,
    /// True-peak ceiling in dBTP, at most −1.
    pub ceiling_db: f32,
    /// Limiter recovery time constant in milliseconds.
    pub limiter_release_ms: f32,
    /// Time to hold reduction after a peak, before exponential recovery.
    pub limiter_hold_ms: f32,
    /// Early reflection intensity, 0 to 1.
    pub room: f32,
    /// Optional azimuth for the side-only headphone timing cue.
    pub headphone_angle_deg: Option<f32>,
    /// Mix the embedded Tactile Spatial stereo difference kernel into the direct signal.
    pub tactile_spatial: bool,
    /// Side-only oadec virtual speaker scene and hard-pan protection, 0 to 1.
    pub oadec_scene: f32,
    /// Virtual source distance in meters.
    pub distance_m: f32,
    /// Optional WAV, IRS or SOFA measurement, relative to the preset or absolute.
    pub ir: Option<PathBuf>,
    /// Wet impulse gain, 0 to 1.
    pub ir_mix: f32,
    /// Independent direct gain for additive spatial difference kernels, 0 to 1.
    pub ir_dry: f32,
    /// Unit orientation quaternion, ordered w, x, y, z.
    pub orientation: [f32; 4],
    /// Per-channel magnitude filters combined before playback.
    pub eq: Vec<EqBand>,
}

// A partial user file or imported EQ must not inherit the default preset's processing.
fn neutral() -> NapParams {
    NapParams {
        name: "Custom".to_owned(),
        bypass: false,
        input_db: 0.0,
        output_db: 0.0,
        width: 1.0,
        mono_bass_hz: 120.0,
        transient: 0.0,
        sharpness: 0.0,
        sub_bass: 0.0,
        leveler: 0.0,
        music_eq: 0.0,
        eq_persistence: 0.0,
        bass_headroom: 0.0,
        spatial_detail: 0.0,
        dialogue: 0.0,
        clarity: 0.0,
        static_contour: false,
        bypass_loudness: false,
        attack_ms: 10.0,
        release_ms: 150.0,
        compressor_threshold_db: -2.5,
        compressor_ratio: 1.0,
        compressor_end_hz: 0.0,
        compressor_bands: Vec::new(),
        exciter: 0.0,
        presence_db: 0.0,
        ceiling_db: -1.0,
        limiter_release_ms: 50.0,
        limiter_hold_ms: 0.0,
        room: 0.0,
        headphone_angle_deg: None,
        tactile_spatial: false,
        oadec_scene: 0.,
        distance_m: 1.0,
        ir: None,
        ir_mix: 1.0,
        ir_dry: 0.0,
        orientation: [1.0, 0.0, 0.0, 0.0],
        eq: Vec::new(),
    }
}

const BALANCED: &str = include_str!("../../presets/tactile-spatial-balanced.json");
const BUILTINS: [(&str, &str); 15] = [
    (
        "apex-clarity-deep",
        include_str!("../../presets/apex-clarity-deep.json"),
    ),
    (
        "apex-horizon",
        include_str!("../../presets/apex-horizon.json"),
    ),
    (
        "apex-reference",
        include_str!("../../presets/apex-reference.json"),
    ),
    ("apex-movie", include_str!("../../presets/apex-movie.json")),
    ("apex-voice", include_str!("../../presets/apex-voice.json")),
    ("movie", include_str!("../../presets/movie.json")),
    ("voice", include_str!("../../presets/voice.json")),
    (
        "apex-clarity-deep-original",
        include_str!("../../presets/apex-clarity-deep-original.json"),
    ),
    ("apex", include_str!("../../presets/apex.json")),
    ("tactile-spatial-balanced", BALANCED),
    (
        "samsung-music-tactile",
        include_str!("../../presets/samsung-music-tactile.json"),
    ),
    ("dap-music", include_str!("../../presets/dap-music.json")),
    (
        "dap-dynamic",
        include_str!("../../presets/dap-dynamic.json"),
    ),
    (
        "rich-spatial",
        include_str!("../../presets/rich-spatial.json"),
    ),
    ("bypass", include_str!("../../presets/bypass.json")),
];

/// A selectable preset and its display controls, excluding paths to local files.
#[derive(Debug, Serialize)]
pub struct PresetInfo {
    pub curve_db: Vec<f32>,
    pub id: String,
    pub name: String,
    pub built_in: bool,
    pub bypass: bool,
    pub sub_bass: f32,
    pub width: f32,
    pub music_eq: f32,
    pub spatial_detail: f32,
    pub dialogue: f32,
    /// Level-dependent midrange and stereo detail lift, 0 to 1.
    pub clarity: f32,
    pub bass_headroom: f32,
    pub ceiling_db: f32,
    pub tactile_spatial: bool,
    pub oadec_scene: f32,
    pub eq: Vec<EqBand>,
}

impl PresetInfo {
    /// Discover valid native tunings by ID without starting the audio engine.
    pub fn list() -> Vec<Self> {
        PresetPaths::discover().list()
    }
}

impl Default for NapParams {
    fn default() -> Self {
        serde_json::from_str(BALANCED).unwrap_or_else(|_| neutral())
    }
}

fn checked(key: &str, value: f32, min: f32, max: f32) -> Result<()> {
    ensure!(
        (min..=max).contains(&value),
        "{key} must be in {min}..={max}, got {value}"
    );
    Ok(())
}

impl NapParams {
    /// Load a path, a native name or an EasyEffects file stem or unique tuning name.
    pub fn load(name: &str) -> Result<Self> {
        let paths = PresetPaths::discover();
        paths.load(name)
    }

    /// Bound user input before transferring any parameters to the device.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.name.trim().is_empty(),
            "preset name must not be empty"
        );
        for (key, amount) in [
            ("transient", self.transient),
            ("sharpness", self.sharpness),
            ("sub_bass", self.sub_bass),
            ("leveler", self.leveler),
            ("music_eq", self.music_eq),
            ("eq_persistence", self.eq_persistence),
            ("bass_headroom", self.bass_headroom),
            ("spatial_detail", self.spatial_detail),
            ("dialogue", self.dialogue),
            ("clarity", self.clarity),
            ("exciter", self.exciter),
            ("room", self.room),
            ("oadec_scene", self.oadec_scene),
            ("ir_mix", self.ir_mix),
            ("ir_dry", self.ir_dry),
        ] {
            checked(key, amount, 0.0, 1.0)?;
        }
        checked("input_db", self.input_db, -120.0, 48.0)?;
        checked("output_db", self.output_db, -120.0, 48.0)?;
        checked("width", self.width, 0.0, 2.0)?;
        checked("mono_bass_hz", self.mono_bass_hz, 0.0, 500.0)?;
        checked("attack_ms", self.attack_ms, 0.01, 5000.0)?;
        checked("release_ms", self.release_ms, 0.1, 10000.0)?;
        checked(
            "compressor_threshold_db",
            self.compressor_threshold_db,
            -120.0,
            24.0,
        )?;
        checked("compressor_ratio", self.compressor_ratio, 1.0, 100.0)?;
        checked("compressor_end_hz", self.compressor_end_hz, 0.0, 96000.0)?;
        let mut end_hz = 0.0;
        for (i, band) in self.compressor_bands.iter().enumerate() {
            band.validate(end_hz)
                .with_context(|| format!("compressor band {i}"))?;
            end_hz = band.end_hz;
        }
        checked("presence_db", self.presence_db, -12.0, 12.0)?;
        checked("ceiling_db", self.ceiling_db, -60.0, -1.0)?;
        checked("limiter_release_ms", self.limiter_release_ms, 0.1, 10000.0)?;
        checked("limiter_hold_ms", self.limiter_hold_ms, 0.0, 100.0)?;
        checked("distance_m", self.distance_m, 0.1, 100.0)?;
        ensure!(
            self.ir.is_none() || (!self.tactile_spatial && self.oadec_scene == 0.),
            "choose either built-in spatial processing or an external IR"
        );
        if let Some(angle) = self.headphone_angle_deg {
            checked("headphone_angle_deg", angle, 0., 90.)?;
        }
        let norm = self.orientation.iter().map(|x| x * x).sum::<f32>();
        ensure!(
            (0.998..=1.002).contains(&norm),
            "orientation must be a unit quaternion [w,x,y,z]"
        );
        ensure!(self.eq.len() <= 1024, "at most 1024 EQ bands are supported");
        for (i, band) in self.eq.iter().enumerate() {
            band.validate().with_context(|| format!("EQ band {i}"))?;
        }
        Ok(())
    }
}

impl CompressorBand {
    fn validate(&self, previous_end: f32) -> Result<()> {
        checked("start_hz", self.start_hz, previous_end, 96000.0)?;
        checked("end_hz", self.end_hz, 0.0, 96000.0)?;
        ensure!(self.start_hz < self.end_hz, "band must have positive width");
        checked("threshold_db", self.threshold_db, -120.0, 24.0)?;
        checked("ratio", self.ratio, 1.0, 100.0)?;
        checked("attack_ms", self.attack_ms, 0.01, 5000.0)?;
        checked("release_ms", self.release_ms, 0.1, 10000.0)?;
        checked("makeup_db", self.makeup_db, -60.0, 60.0)
    }
}

impl EqBand {
    fn validate(&self) -> Result<()> {
        ensure!(
            matches!(
                self.channel.as_str(),
                "both" | "left" | "right" | "mid" | "side"
            ),
            "unknown channel {}",
            self.channel
        );
        ensure!(
            matches!(
                self.kind.as_str(),
                "bell" | "low_shelf" | "high_shelf" | "high_pass" | "low_pass" | "notch"
            ),
            "unknown EQ kind {}",
            self.kind
        );
        checked("hz", self.hz, 1.0, 96000.0)?;
        checked("gain_db", self.gain_db, -60.0, 60.0)?;
        checked("q", self.q, 0.01, 100.0)
    }
}

// Keep discovery local to each request, including after an XDG directory change.
#[derive(Default)]
struct PresetPaths {
    native: Vec<PathBuf>,
    effects: Vec<PathBuf>,
}

impl PresetPaths {
    fn discover() -> Self {
        let mut paths = Self::default();
        let home = env::var_os("HOME").map(PathBuf::from);
        for (variable, suffix) in [
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_CONFIG_HOME", ".config"),
        ] {
            let xdg = env::var_os(variable)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute());
            let fallback = home.as_ref().map(|h| h.join(suffix));
            for base in xdg.into_iter().chain(fallback) {
                if variable == "XDG_CONFIG_HOME" {
                    paths.native.push(base.join("nap/presets"));
                    paths.native.push(base.join("gpudap/presets"));
                }
                let dir = base.join("easyeffects");
                if !paths.effects.contains(&dir) {
                    paths.effects.push(dir);
                }
            }
        }
        paths.native.push(PathBuf::from("presets"));
        paths
    }

    fn list(&self) -> Vec<PresetInfo> {
        let mut custom = BTreeSet::new();
        for dir in &self.native {
            let Ok(entries) = fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let filename = entry.file_name();
                let Some(id) = filename.to_str().and_then(|s| s.strip_suffix(".json")) else {
                    continue;
                };
                // Only advertise IDs usable as single control arguments and filenames.
                if !id.is_empty()
                    && !id.starts_with(['.', '-'])
                    && !id.ends_with(".json")
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                {
                    custom.insert(id.to_owned());
                }
            }
        }
        let mut ids = Vec::new();
        for (id, _) in BUILTINS {
            custom.remove(id);
            ids.push(id.to_owned());
        }
        ids.into_iter()
            .chain(custom)
            .filter_map(|id| {
                // A malformed override must not advertise an unreachable built-in.
                let (p, built_in) = self.native_preset(&id).ok()??;
                Some(PresetInfo {
                    curve_db: crate::design::preview(&p),
                    id,
                    name: p.name,
                    built_in,
                    bypass: p.bypass,
                    sub_bass: p.sub_bass,
                    width: p.width,
                    music_eq: p.music_eq,
                    spatial_detail: p.spatial_detail,
                    dialogue: p.dialogue,
                    clarity: p.clarity,
                    bass_headroom: p.bass_headroom,
                    ceiling_db: p.ceiling_db,
                    tactile_spatial: p.tactile_spatial,
                    oadec_scene: p.oadec_scene,
                    eq: p.eq,
                })
            })
            .collect()
    }

    fn native_preset(&self, stem: &str) -> Result<Option<(NapParams, bool)>> {
        let embedded = BUILTINS
            .iter()
            .find(|(id, _)| *id == stem)
            .map(|(_, contents)| *contents);
        let file = format!("{stem}.json");
        for dir in &self.native {
            let path = dir.join(&file);
            if path.is_file() {
                // In a source checkout ./presets also contains the embedded files.
                if dir == Path::new("presets")
                    && let Some(contents) = embedded
                    && fs::read(&path)? == contents.as_bytes()
                {
                    break;
                }
                return Ok(Some((self.read(&path)?, false)));
            }
        }
        let Some(contents) = embedded else {
            return Ok(None);
        };
        let params: NapParams = serde_json::from_str(contents)?;
        params.validate()?;
        Ok(Some((params, true)))
    }

    fn load(&self, name: &str) -> Result<NapParams> {
        ensure!(
            !name.trim().is_empty(),
            "provide a preset name or JSON path"
        );
        let direct = Path::new(name);
        if direct.is_file() || direct.components().count() > 1 {
            return self.read(direct);
        }
        let stem = name.strip_suffix(".json").unwrap_or(name);
        if let Some((params, _)) = self.native_preset(stem)? {
            return Ok(params);
        }
        let file = format!("{stem}.json");
        for root in &self.effects {
            let path = root.join("output").join(&file);
            if path.is_file() {
                return self.read(&path);
            }
        }
        if let Some(path) = self.find_tuning(stem)? {
            return self.read(&path);
        }
        bail!("unknown preset {name:?}; supply a native or EasyEffects output file")
    }

    // Some EasyEffects presets have a device prefix. A short name is safe only
    // when it selects one tuning, or the same filename in both EE directories.
    fn find_tuning(&self, name: &str) -> Result<Option<PathBuf>> {
        let mut found: Option<PathBuf> = None;
        for root in &self.effects {
            let entries = match fs::read_dir(root.join("output")) {
                Ok(entries) => entries,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            for entry in entries {
                let path = entry?.path();
                let Some(stem) = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .and_then(|s| s.strip_suffix(".json"))
                else {
                    continue;
                };
                let tuning = stem.rsplit_once(" · ").map_or(stem, |(_, suffix)| suffix);
                if !tuning.eq_ignore_ascii_case(name) || !path.is_file() {
                    continue;
                }
                if let Some(prev) = &found {
                    ensure!(
                        prev.file_name() == path.file_name(),
                        "ambiguous tuning {name:?}; supply the full EasyEffects preset name"
                    );
                } else {
                    found = Some(path);
                }
            }
        }
        Ok(found)
    }

    fn read(&self, path: &Path) -> Result<NapParams> {
        let bytes = fs::read(path).with_context(|| format!("reading preset {}", path.display()))?;
        self.parse(&bytes, path)
            .with_context(|| format!("loading preset {}", path.display()))
    }

    fn parse(&self, bytes: &[u8], path: &Path) -> Result<NapParams> {
        let doc: Value = serde_json::from_slice(bytes)?;
        let mut params = match doc.get("output") {
            Some(output) => import_effects(output, path)?,
            None => serde_json::from_value(doc)?,
        };
        if let Some(ir) = &params.ir {
            params.ir = Some(self.resolve_ir(path, ir)?);
        }
        params.validate()?;
        Ok(params)
    }

    fn resolve_ir(&self, path: &Path, ir: &Path) -> Result<PathBuf> {
        ensure!(ir.file_name().is_some(), "empty impulse response path");
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let local = [dir.to_path_buf(), dir.join("irs"), dir.join("../irs")];
        let roots = local
            .into_iter()
            .chain(self.effects.iter().map(|root| root.join("irs")));
        for root in roots {
            let raw = root.join(ir);
            for suffix in ["", ".irs", ".wav", ".sofa"] {
                let mut filename = raw.as_os_str().to_owned();
                filename.push(suffix);
                let candidate = PathBuf::from(filename);
                if candidate.is_file() {
                    // A converted preset may be written to an unrelated directory.
                    return Ok(candidate.canonicalize()?);
                }
            }
        }
        bail!("cannot locate impulse response {}", ir.display())
    }
}

type Object = Map<String, Value>;

fn number(obj: &Object, key: &str, fallback: f32) -> Result<f32> {
    let Some(value) = obj.get(key) else {
        return Ok(fallback);
    };
    let number = value
        .as_f64()
        .with_context(|| format!("{key} must be numeric"))? as f32;
    ensure!(number.is_finite(), "non-finite value for {key}");
    Ok(number)
}

fn flag(obj: &Object, key: &str, fallback: bool) -> Result<bool> {
    match obj.get(key) {
        Some(value) => value
            .as_bool()
            .with_context(|| format!("{key} must be boolean")),
        None => Ok(fallback),
    }
}

fn import_effects(value: &Value, path: &Path) -> Result<NapParams> {
    let output = value
        .as_object()
        .context("EasyEffects output must be an object")?;
    let mut p = neutral();
    p.name = path
        .file_stem()
        .context("output file has no name")?
        .to_string_lossy()
        .into_owned();
    let order = match output.get("plugins_order") {
        Some(v) => serde_json::from_value::<Vec<String>>(v.clone()).context("plugins_order")?,
        None => output
            .iter()
            .filter(|(_, v)| v.is_object())
            .map(|(k, _)| k.clone())
            .collect(),
    };
    for key in order {
        let effect = output
            .get(&key)
            .and_then(Value::as_object)
            .with_context(|| format!("missing settings for {key}"))?;
        if flag(effect, "bypass", false)? {
            continue;
        }
        let kind = key.split_once('#').map_or(key.as_str(), |(kind, _)| kind);
        apply_effect(&mut p, kind, effect).with_context(|| format!("importing {key}"))?;
    }
    Ok(p)
}

fn apply_effect(p: &mut NapParams, kind: &str, obj: &Object) -> Result<()> {
    p.input_db += number(obj, "input-gain", 0.0)?;
    let gain = number(obj, "output-gain", 0.0)?;
    // The limiter's output trim belongs after dynamics, all previous trims feed them.
    if kind == "limiter" {
        p.output_db += gain;
    } else {
        p.input_db += gain;
    }
    match kind {
        "equalizer" | "midside_equalizer" => read_eq(p, obj, kind == "midside_equalizer")?,
        "stereo_tools" => {
            let base = number(obj, "stereo-base", 0.0)?;
            let mid = number(obj, "mlev", 0.0)?;
            let db = number(obj, "slev", 0.0)? - mid;
            p.input_db += mid;
            p.width = (p.width * (1.0 + base) * 10.0_f32.powf(db / 20.0)).clamp(0.0, 2.0);
        }
        "bass_enhancer" => {
            let amount = number(obj, "amount", 0.0)?;
            p.sub_bass = (10.0_f32.powf(amount / 20.0) * 0.25).min(1.0);
            p.exciter = p
                .exciter
                .max((number(obj, "harmonics", 0.0)? / 40.0).clamp(0.0, 1.0));
        }
        "crystalizer" => {
            let mut total = 0.0;
            let mut count = 0;
            for (_, band) in numbered_bands(obj)? {
                if !flag(band, "bypass", false)? && !flag(band, "mute", false)? {
                    total += number(band, "intensity", 0.0)?;
                    count += 1;
                }
            }
            let amount = if count > 0 {
                total / count as f32
            } else {
                number(obj, "intensity", 0.0)?
            };
            p.transient = (amount / 32.0).clamp(0.0, 1.0);
            p.sharpness = p.transient;
        }
        "multiband_compressor" => read_compressor(p, obj)?,
        "convolver" => {
            ensure!(p.ir.is_none(), "multiple live convolvers are unsupported");
            let kernel = ["kernel-name", "kernel-path", "ir-path"]
                .iter()
                .filter_map(|k| obj.get(*k)?.as_str())
                .find(|name| !name.is_empty())
                .context("missing kernel-name")?;
            p.ir = Some(PathBuf::from(kernel));
            let wet = number(obj, "wet", 0.0)?;
            let dry = number(obj, "dry", -80.01)?;
            // Keep the two linear weights bounded while retaining positive dB boosts.
            let extra = wet.max(dry).max(0.0);
            p.ir_mix = ir_gain(wet, extra);
            p.ir_dry = ir_gain(dry, extra);
            p.output_db += extra;
        }
        "limiter" => {
            p.ceiling_db = (number(obj, "threshold", -1.0)? + gain).min(-1.0);
            p.limiter_release_ms = number(obj, "release", 50.0)?;
        }
        "level_meter" => {}
        _ => eprintln!("NAP: only gain trims imported from unsupported effect {kind}"),
    }
    Ok(())
}

fn ir_gain(db: f32, extra: f32) -> f32 {
    if db <= -80.0 {
        0.0
    } else {
        10.0_f32.powf((db - extra) / 20.0)
    }
}

// Numeric ordering matters for crossovers: band10 follows band9, not band1.
fn numbered_bands(obj: &Object) -> Result<Vec<(usize, &Object)>> {
    let mut result = Vec::new();
    for (key, value) in obj {
        let Some(index) = key
            .strip_prefix("band")
            .and_then(|n| n.parse::<usize>().ok())
        else {
            continue;
        };
        result.push((
            index,
            value
                .as_object()
                .with_context(|| format!("invalid {key}"))?,
        ));
    }
    result.sort_unstable_by_key(|(index, _)| *index);
    Ok(result)
}

fn read_eq(p: &mut NapParams, obj: &Object, ms: bool) -> Result<()> {
    let (first, second) = if ms {
        ("mid", "side")
    } else {
        ("left", "right")
    };
    let split = flag(obj, "split-channels", ms || obj.contains_key(second))?;
    let count = match obj.get("num-bands") {
        Some(n) => n.as_u64().context("invalid num-bands")?,
        None => u64::MAX,
    };
    for key in [first, second] {
        let Some(bank) = obj.get(key) else { continue };
        let channel = if split { key } else { "both" };
        for (index, b) in numbered_bands(bank.as_object().context("invalid EQ bank")?)? {
            if index as u64 >= count || flag(b, "mute", false)? || flag(b, "bypass", false)? {
                continue;
            }
            let kind = match b.get("type").and_then(Value::as_str).unwrap_or("Bell") {
                "Off" => continue,
                "Bell" | "Peak" => "bell",
                "Lo-shelf" | "Low-shelf" => "low_shelf",
                "Hi-shelf" | "High-shelf" => "high_shelf",
                "Lo-pass" | "Low-pass" => "low_pass",
                "Hi-pass" | "High-pass" => "high_pass",
                "Notch" => "notch",
                other => bail!("unsupported EQ type {other}"),
            };
            p.eq.push(EqBand {
                channel: channel.to_owned(),
                kind: kind.to_owned(),
                hz: number(b, "frequency", 0.0)?,
                gain_db: number(b, "gain", 0.0)?,
                q: number(b, "q", std::f32::consts::FRAC_1_SQRT_2)?,
            });
        }
        if !split {
            break;
        }
    }
    Ok(())
}

fn read_compressor(p: &mut NapParams, obj: &Object) -> Result<()> {
    // EE enables a crossover separately from compression in the interval above it.
    // Keep inactive compressors as boundaries so a neighboring band cannot leak in.
    let mut splits = Vec::new();
    for (index, band) in numbered_bands(obj)? {
        if !flag(band, "enable-band", true)? {
            continue;
        }
        let start = if index == 0 {
            0.0
        } else {
            let hz = number(band, "split-frequency", 0.0)?;
            checked("split-frequency", hz, 1.0, 20000.0)?;
            hz
        };
        splits.push((start, band));
    }
    splits.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (i, &(start_hz, band)) in splits.iter().enumerate() {
        if !flag(band, "compressor-enable", true)? || flag(band, "mute", false)? {
            continue;
        }
        let end_hz = splits.get(i + 1).map_or(20000.0, |next| next.0);
        p.compressor_bands.push(CompressorBand {
            start_hz,
            end_hz,
            threshold_db: number(band, "attack-threshold", -2.5)?,
            ratio: number(band, "ratio", 1.0)?,
            attack_ms: number(band, "attack-time", 10.0)?.max(0.01),
            release_ms: number(band, "release-time", 150.0)?.max(0.1),
            makeup_db: number(band, "makeup", 0.0)?,
        });
    }
    p.compressor_bands
        .sort_by(|a, b| a.start_hz.total_cmp(&b.start_hz));
    if let Some(first) = p.compressor_bands.first() {
        p.compressor_end_hz = first.end_hz;
        p.compressor_ratio = first.ratio;
        p.compressor_threshold_db = first.threshold_db;
        p.attack_ms = first.attack_ms;
        p.release_ms = first.release_ms;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_work_without_a_user_profile() -> Result<()> {
        let paths = PresetPaths::default();
        assert!(!neutral().bypass_loudness);
        for (name, _) in BUILTINS {
            let p = paths.load(name)?;
            assert_eq!(p.bypass, name == "bypass");
            assert_eq!(p.bypass_loudness, name == "apex-horizon", "{name}");
            assert!(p.ir.is_none());
            assert_eq!(paths.load(&format!("{name}.json"))?, p);
        }
        assert_eq!(
            paths.load("tactile-spatial-balanced")?,
            NapParams::default()
        );
        Ok(())
    }

    #[test]
    fn dialogue_defaults_to_off_and_voice_has_more_focus_than_movie() -> Result<()> {
        let paths = PresetPaths::default();
        let movie = paths.load("movie")?;
        let voice = paths.load("voice")?;
        assert!(movie.dialogue > 0. && voice.dialogue > movie.dialogue);
        assert_eq!(paths.load("apex-clarity-deep-original")?.dialogue, 0.);
        let p: NapParams = serde_json::from_str(r#"{"name":"Legacy"}"#)?;
        assert_eq!((p.dialogue, p.clarity), (0., 0.));
        for (standard, apex) in [(movie, "apex-movie"), (voice, "apex-voice")] {
            let enhanced = paths.load(apex)?;
            assert!(enhanced.dialogue >= standard.dialogue);
            assert!(enhanced.sub_bass > standard.sub_bass);
        }
        for dialogue in [f32::NAN, f32::INFINITY, -0.01, 1.01] {
            let bad = NapParams {
                dialogue,
                ..p.clone()
            };
            assert!(bad.validate().is_err());
            let bad = NapParams {
                clarity: dialogue,
                ..p.clone()
            };
            assert!(bad.validate().is_err());
        }
        Ok(())
    }

    #[test]
    fn clarity_deep_embeds_the_spatial_and_three_band_bass_controls() -> Result<()> {
        let paths = PresetPaths::default();
        let p = paths.load("apex-clarity-deep-original")?;
        assert_eq!(p.name, "NAP Apex Clarity Deep Original");
        assert!(p.tactile_spatial && p.ir.is_none());
        assert_eq!((p.ir_mix, p.sub_bass, p.music_eq), (0.91, 0.19, 0.335));
        assert_eq!((p.width, p.bass_headroom, p.ceiling_db), (1.16, 1.0, -1.5));
        assert_eq!(p.eq.len(), 12);
        assert!(p.eq.iter().any(|b| b.hz == 79.0 && b.gain_db == 10.65));
        let ranges: Vec<_> = p
            .compressor_bands
            .iter()
            .map(|b| (b.start_hz, b.end_hz))
            .collect();
        assert_eq!(ranges, [(0., 58.), (58., 126.), (126., 200.)]);
        let entries = paths.list();
        let first = entries.first().context("empty catalog")?;
        assert!(first.built_in);
        assert_eq!(first.id, "apex-clarity-deep");
        let current = paths.load(&first.id)?;
        assert_eq!(first.eq, current.eq);
        assert_eq!(first.name, "NAP Apex Clarity Deep");
        assert!(current.tactile_spatial && current.sub_bass > 0.);
        assert_eq!((p.clarity, current.clarity), (0., 1.));
        assert_eq!(current.sub_bass, p.sub_bass);
        assert_eq!(current.compressor_bands, p.compressor_bands);
        Ok(())
    }

    #[test]
    fn horizon_keeps_deep_eq_with_one_lower_mid_adjustment_and_its_own_scene() -> Result<()> {
        let paths = PresetPaths::default();
        let deep = paths.load("apex-clarity-deep")?;
        let mut horizon = paths.load("apex-horizon")?;
        assert_eq!(deep.oadec_scene, 0.);
        assert_eq!(horizon.oadec_scene, 1.);
        let entries = paths.list();
        assert_eq!(entries[1].id, "apex-horizon");
        assert_eq!(entries[1].oadec_scene, horizon.oadec_scene);
        assert_eq!(entries[1].name, horizon.name);
        for invalid in [-0.01, 1.01, f32::NAN] {
            horizon.oadec_scene = invalid;
            assert!(horizon.validate().is_err());
        }
        let external: NapParams = serde_json::from_str(r#"{"oadec_scene":0.5,"ir":"head.sofa"}"#)?;
        assert!(external.validate().is_err());
        let mut expected = deep.eq;
        expected.insert(
            5,
            EqBand {
                channel: "both".into(),
                kind: "bell".into(),
                hz: 230.,
                gain_db: 4.,
                q: 1.85,
            },
        );
        assert_eq!(expected, horizon.eq);
        assert_eq!(deep.width, horizon.width);
        assert_eq!(deep.clarity, horizon.clarity);
        assert_eq!(deep.spatial_detail, horizon.spatial_detail);
        assert_eq!(deep.ir_mix, horizon.ir_mix);
        assert!(!deep.static_contour && deep.limiter_hold_ms == 0.);
        for mut p in [paths.load("apex")?, paths.load("apex-horizon")?] {
            assert!(p.static_contour && p.tactile_spatial && p.limiter_hold_ms > 0.);
            assert_eq!(
                (p.leveler, p.transient, p.exciter, p.sub_bass),
                (0., 0., 0., 0.)
            );
            assert!(p.compressor_bands.is_empty() && p.compressor_ratio == 1.);
            assert_eq!((p.music_eq, p.bass_headroom), (0., 0.));
            for hold in [-0.01, 101., f32::NAN] {
                p.limiter_hold_ms = hold;
                assert!(p.validate().is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn catalog_uses_load_precedence_and_filters_invalid_controls_and_ids() -> Result<()> {
        let root = env::temp_dir().join(format!("nap-catalog-{}", std::process::id()));
        fs::create_dir(&root)?;
        let other = root.join("other");
        fs::create_dir(&other)?;
        fs::write(root.join("apex.json"), r#"{"name":"My Apex","width":1.4}"#)?;
        fs::write(other.join("apex.json"), r#"{"name":"Shadowed"}"#)?;
        fs::write(root.join("bypass.json"), r#"{"width":8}"#)?;
        for id in [
            "Custom_1.a-b",
            "-flag",
            ".hidden",
            "unsafe name",
            "twice.json",
        ] {
            fs::write(root.join(format!("{id}.json")), r#"{"name":"My sound"}"#)?;
        }
        let paths = PresetPaths {
            native: vec![root.clone(), other],
            effects: Vec::new(),
        };
        let list = paths.list();
        let loaded = paths.load("apex")?;
        let invalid = paths.load("bypass");
        fs::remove_dir_all(&root)?;
        assert!(invalid.is_err());
        assert!(!list.iter().any(|p| p.id == "bypass"));
        let custom: Vec<_> = list
            .iter()
            .filter(|p| !p.built_in)
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(custom, ["apex", "Custom_1.a-b"]);
        let apex = list
            .iter()
            .find(|p| p.id == "apex")
            .context("missing Apex")?;
        assert_eq!(apex.name, loaded.name);
        assert_eq!(apex.width, 1.4);
        assert_eq!(list.len(), BUILTINS.len());
        assert!(!serde_json::to_string(&list)?.contains(root.to_string_lossy().as_ref()));
        Ok(())
    }

    #[test]
    fn convert_easy_effects_and_reload_outside_its_source_tree() -> Result<()> {
        let root = env::temp_dir().join(format!("gpudap-preset-{}", std::process::id()));
        fs::create_dir(&root)?;
        let result = check_conversion(&root);
        fs::remove_dir_all(&root)?;
        result
    }

    fn check_conversion(root: &Path) -> Result<()> {
        let ee = root.join("easyeffects");
        fs::create_dir_all(ee.join("output"))?;
        fs::create_dir(ee.join("irs"))?;
        let impulse = ee.join("irs/Spatial v1.2.irs");
        fs::write(&impulse, [])?;
        let path = ee.join("output/AirPods Max 2 · Tactile Spatial Balanced.json");
        let doc = serde_json::json!({"output": {
            "plugins_order": ["midside_equalizer#0","equalizer#1","equalizer#2",
                "multiband_compressor#2","convolver#0","limiter#0","level_meter#0"],
            "midside_equalizer#0": {
                "input-gain": -3.5, "output-gain": 2.39, "split-channels": true,
                "mid": {"band0":{"type":"Hi-pass","frequency":24,"q":0.5}},
                "side": {"band24":{"type":"Bell","frequency":2400,"gain":1,"q":1.5}}
            },
            "equalizer#1": {"split-channels":false,"num-bands":2,
                "left":{"band0":{"type":"Off"},"band1":{"type":"Bell","frequency":285,"gain":3},
                        "band2":{"type":"Bell","frequency":700}},
                "right":{"band0":{"type":"Bell","frequency":1500}}},
            "equalizer#2":{"bypass":true,"input-gain":20},
            "multiband_compressor#2": {
                "band0":{"attack-threshold":-2.5,"ratio":20,"attack-time":0.3,"release-time":25},
                "band1":{"enable-band":true,"compressor-enable":false,"split-frequency":200}
            },
            "convolver#0":{"kernel-name":"Spatial v1.2","dry":0,"wet":0},
            "limiter#0":{"threshold":-0.5,"output-gain":-1,"release":10},
            "level_meter#0":{},
            "stereo_tools#3":{"input-gain":25}
        }});
        fs::write(&path, serde_json::to_vec(&doc)?)?;
        let paths = PresetPaths {
            native: vec![root.to_path_buf()],
            effects: vec![ee],
        };
        let imported = paths.load("AirPods Max 2 · Tactile Spatial Balanced")?;
        assert_eq!(paths.load("Tactile Spatial Balanced")?, imported);
        fs::copy(
            &path,
            path.with_file_name("Universal · Tactile Spatial Balanced.json"),
        )?;
        assert!(paths.load("Tactile Spatial Balanced").is_err());
        assert_eq!(imported.eq.len(), 3);
        let mut bands = imported.eq.iter();
        assert_eq!(bands.next().map(|b| b.channel.as_str()), Some("mid"));
        assert_eq!(bands.next().map(|b| b.channel.as_str()), Some("side"));
        assert_eq!(bands.next().map(|b| b.channel.as_str()), Some("both"));
        assert_eq!(imported.ir, Some(impulse.canonicalize()?));
        assert_eq!((imported.ir_dry, imported.ir_mix), (1.0, 1.0));
        assert!((imported.input_db + 1.11).abs() < 0.0001);
        assert_eq!(imported.output_db, -1.0);
        assert_eq!(imported.compressor_threshold_db, -2.5);
        assert_eq!(imported.compressor_ratio, 20.0);
        assert_eq!(imported.compressor_end_hz, 200.0);
        assert_eq!(imported.compressor_bands.len(), 1);
        assert_eq!(imported.ceiling_db, -1.5);
        assert_eq!(imported.limiter_release_ms, 10.0);
        fs::write(
            root.join("converted.json"),
            serde_json::to_vec_pretty(&imported)?,
        )?;
        assert_eq!(paths.load("converted")?, imported);
        Ok(())
    }

    #[test]
    fn compressor_splits_keep_unprocessed_gaps_and_skip_disabled_crossovers() -> Result<()> {
        let doc = serde_json::json!({"output":{"multiband_compressor#3": {
            "band0":{"compressor-enable":false},
            "band1":{"split-frequency":110,"attack-threshold":-16,"ratio":4,
                "attack-time":5,"release-time":80,"makeup":1.5},
            "band2":{"split-frequency":230,"enable-band":false},
            "band3":{"split-frequency":360,"compressor-enable":false},
            "band4":{"split-frequency":1700,"attack-threshold":-9,"ratio":2,
                "attack-time":8,"release-time":120,"makeup":-1},
            "band5":{"split-frequency":3500,"mute":true},
            "band6":{"split-frequency":5300,"ratio":1.6}
        }}});
        let path = Path::new("multiband.json");
        let paths = PresetPaths::default();
        let p = paths.parse(&serde_json::to_vec(&doc)?, path)?;
        let ranges: Vec<_> = p
            .compressor_bands
            .iter()
            .map(|band| (band.start_hz, band.end_hz))
            .collect();
        assert_eq!(
            ranges,
            [(110.0, 360.0), (1700.0, 3500.0), (5300.0, 20000.0)]
        );
        let voice = p
            .compressor_bands
            .get(1)
            .context("missing voice compressor")?;
        assert_eq!(
            (voice.ratio, voice.threshold_db, voice.makeup_db),
            (2.0, -9.0, -1.0)
        );
        assert_eq!((voice.attack_ms, voice.release_ms), (8.0, 120.0));
        assert_eq!(
            (
                p.compressor_end_hz,
                p.compressor_ratio,
                p.compressor_threshold_db
            ),
            (360.0, 4.0, -16.0)
        );
        assert_eq!((p.attack_ms, p.release_ms), (5.0, 80.0));
        assert_eq!(p, paths.parse(&serde_json::to_vec(&p)?, path)?);
        Ok(())
    }

    #[test]
    fn compressor_validation_requires_ordered_nonempty_ranges_and_finite_controls() -> Result<()> {
        let band: CompressorBand = serde_json::from_str(
            r#"{
            "start_hz":100, "end_hz":200, "threshold_db":-12,
            "ratio":2, "attack_ms":4, "release_ms":80
        }"#,
        )?;
        let mut p = neutral();
        let second = CompressorBand {
            start_hz: 200.0,
            end_hz: 400.0,
            ..band.clone()
        };
        p.compressor_bands = vec![band.clone(), second.clone()];
        p.validate()?;
        for invalid in [
            CompressorBand {
                start_hz: 199.0,
                ..second.clone()
            },
            CompressorBand {
                end_hz: 200.0,
                ..second.clone()
            },
            CompressorBand {
                threshold_db: f32::NEG_INFINITY,
                ..second.clone()
            },
            CompressorBand {
                ratio: 0.0,
                ..second.clone()
            },
            CompressorBand {
                attack_ms: -1.0,
                ..second.clone()
            },
            CompressorBand {
                release_ms: f32::NAN,
                ..second.clone()
            },
            CompressorBand {
                makeup_db: 90.0,
                ..second
            },
        ] {
            p.compressor_bands = vec![band.clone(), invalid];
            assert!(p.validate().is_err());
        }
        Ok(())
    }

    #[test]
    fn legacy_instances_and_band_effects() -> Result<()> {
        let doc = serde_json::json!({"output":{
            "stereo_tools":{"stereo-base":0.25},
            "bass_enhancer":{"amount":3,"harmonics":6},
            "crystalizer":{"band0":{"intensity":16},"band1":{"bypass":true,"intensity":0}},
            "equalizer":{"split-channels":true,
                "left":{"band2":{"type":"Lo-shelf","frequency":160,"gain":1.5}},
                "right":{"band0":{"type":"Hi-shelf","frequency":4400,"gain":-1}}},
            "limiter":{"threshold":0}
        }});
        let p = PresetPaths::default().parse(&serde_json::to_vec(&doc)?, Path::new("old.json"))?;
        assert_eq!(p.width, 1.25);
        assert!(p.sub_bass > 0.0 && p.exciter > 0.0);
        assert_eq!(p.transient, 0.5);
        assert_eq!(p.ceiling_db, -1.0);
        assert!(
            p.eq.iter()
                .any(|b| b.channel == "right" && b.kind == "high_shelf")
        );
        assert!(
            p.eq.iter()
                .any(|b| b.channel == "left" && b.kind == "low_shelf")
        );
        Ok(())
    }

    #[test]
    fn malformed_presets_fail_before_processing() {
        let paths = PresetPaths::default();
        for value in [
            r#"{"width":3}"#,
            r#"{"widht":1}"#,
            r#"{"bass_headroom":-0.01}"#,
            r#"{"spatial_detail":1.01}"#,
            r#"{"eq_persistence":2}"#,
            r#"{"ceiling_db":0}"#,
            r#"{"orientation":[0,0,0,0]}"#,
            r#"{"output":{"plugins_order":["convolver#2"]}}"#,
            r#"{"output":{"convolver#0":{"kernel-name":"missing-gpudap-test"}}}"#,
            r#"{"output":{"equalizer#0":{"left":{"band0":{"frequency":"wrong"}}}}}"#,
        ] {
            assert!(
                paths
                    .parse(value.as_bytes(), Path::new("bad.json"))
                    .is_err(),
                "{value}"
            );
        }
        let mut bad = neutral();
        bad.input_db = f32::NAN;
        assert!(bad.validate().is_err());
    }
}
