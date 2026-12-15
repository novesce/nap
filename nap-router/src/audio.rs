//! PulseAudio-compatible device metadata and explicit PipeWire FL/FR links.
use std::collections::BTreeSet;

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;

use crate::run;

pub const VIRTUAL: &str = "pw-gpudap-sink";
type Links = BTreeSet<(String, String)>;

#[derive(Clone, Debug, Serialize)]
pub struct Output {
    pub id: String,
    pub name: String,
    pub kind: &'static str,
    pub profile: &'static str,
    pub port: String,
    pub port_name: String,
    #[serde(skip)]
    pub sink: String,
    #[serde(skip)]
    node: String,
    #[serde(skip)]
    index: u64,
    #[serde(skip)]
    pub priority: u64,
}

/// Connected Bluetooth devices which cannot accept NAP's stereo route.
/// Keep them separate so a voice sink cannot be selected by the router.
#[derive(Debug, Serialize)]
pub struct Unavailable {
    id: String,
    name: String,
    reason: &'static str,
    codec: String,
}

fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

// Keep punctuation in UCM names unambiguous in device IDs and EnvironmentFile.
fn encoded(value: &str) -> String {
    let mut id = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"_-.:+".contains(&b) {
            id.push(b as char);
        } else {
            id.push_str(&format!("%{b:02X}"));
        }
    }
    id
}

fn bluetooth_id(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stable, suffix))
            if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()) =>
        {
            encoded(stable)
        }
        _ => encoded(name),
    }
}

fn bluetooth_call(s: &Value) -> bool {
    let props = &s["properties"];
    let codec = string(&props["api.bluez5.codec"]);
    codec.eq_ignore_ascii_case("msbc")
        || codec.eq_ignore_ascii_case("cvsd")
        || string(&s["active_port"]).ends_with("-hf-output")
        || [
            "api.bluez5.profile",
            "bluez5.profile",
            "device.profile.name",
        ]
        .iter()
        .any(|key| {
            let profile = string(&props[*key]).to_ascii_lowercase();
            ["headset-", "handsfree-", "hfp", "hsp"]
                .iter()
                .any(|prefix| profile.starts_with(prefix))
        })
}

impl Unavailable {
    fn from_sink(s: &Value) -> Option<Self> {
        let name = s["name"].as_str()?;
        let props = &s["properties"];
        if !name.starts_with("bluez_output.")
            || !matches!(string(&props["device.api"]), "" | "bluez5")
            || matches!(string(&props["device.class"]), "filter" | "monitor")
        {
            return None;
        }
        let reason = if bluetooth_call(s) {
            "call-mode"
        } else if string(&s["channel_map"]) != "front-left,front-right" {
            "not-stereo"
        } else {
            return None;
        };
        let codec = string(&props["api.bluez5.codec"]);
        Some(Self {
            id: bluetooth_id(name),
            name: s["description"]
                .as_str()
                .unwrap_or("Bluetooth audio")
                .to_owned(),
            reason,
            codec: if codec.eq_ignore_ascii_case("msbc") {
                "mSBC".to_owned()
            } else {
                codec.to_ascii_uppercase()
            },
        })
    }
}

impl Output {
    pub fn from_sink(s: &Value) -> Option<Self> {
        let props = &s["properties"];
        let name = s["name"].as_str()?;
        let api = string(&props["device.api"]);
        let bt = name.starts_with("bluez_output.");
        let alsa = name.starts_with("alsa_output.");
        // Skip monitor/filter sinks, voice profiles, surround and pro-audio
        // layouts. Do not change card profiles or guess at a channel mix.
        if !(bt || alsa)
            || !matches!(api, "" | "bluez5" | "alsa")
            || string(&s["channel_map"]) != "front-left,front-right"
            || matches!(string(&props["device.class"]), "filter" | "monitor")
            || (bt && bluetooth_call(s))
        {
            return None;
        }

        let port = s["active_port"]
            .as_str()
            .unwrap_or_else(|| string(&s["active_port"]["name"]));
        let port_name = s["ports"]
            .as_array()
            .and_then(|ports| {
                ports
                    .iter()
                    .find(|p| p["name"] == port)
                    .and_then(|p| p["description"].as_str())
            })
            .or_else(|| s["ports"][port]["description"].as_str())
            .unwrap_or_default();
        let description = s["description"].as_str().unwrap_or(name);
        let text = format!(
            "{name} {description} {port} {port_name} {} {}",
            string(&props["device.form_factor"]),
            string(&props["device.profile.name"])
        )
        .to_lowercase();
        let kind = if bt {
            "Bluetooth"
        } else if text.contains("hdmi") || text.contains("displayport") {
            "HDMI"
        } else if string(&props["device.bus"]) == "usb" || name.starts_with("alsa_output.usb-") {
            "USB"
        } else if matches!(string(&props["device.bus"]), "pci" | "platform")
            || name.starts_with("alsa_output.pci-")
        {
            "Built-in"
        } else {
            "Audio"
        };
        // A codec's generic description can mention both headphones and
        // speakers. For a shared analog PCM the active jack takes precedence.
        let jack = format!("{port} {port_name}").to_lowercase();
        let profile = if alsa && jack.contains("speaker") && kind == "Built-in" {
            "laptop"
        } else if alsa && jack.contains("speaker") {
            "speakers"
        } else if [
            "earbud",
            "in-ear",
            "in ear",
            "earphone",
            "true wireless",
            "tws",
            "buds",
        ]
        .iter()
        .any(|key| text.contains(key))
        {
            "earbuds"
        } else if text.contains("headphone") || text.contains("headset") {
            "headphones"
        } else if kind == "Built-in" && text.contains("speaker") {
            "laptop"
        } else if kind == "HDMI"
            || text.contains("speaker")
            || text.contains("lineout")
            || text.contains("line out")
        {
            "speakers"
        } else {
            "unknown"
        };
        let mut id = if bt {
            bluetooth_id(name)
        } else {
            encoded(name)
        };
        if !bt && !port.is_empty() && kind != "HDMI" {
            // A single analog PCM may alternate between speakers and the jack.
            id.push('@');
            id.push_str(&encoded(port));
        }
        let display = if !port_name.is_empty() && !description.contains(port_name) {
            format!("{description} · {port_name}")
        } else {
            description.to_owned()
        };
        let priority = props["priority.session"]
            .as_u64()
            .or_else(|| string(&props["priority.session"]).parse().ok())
            .unwrap_or(0);
        Some(Self {
            id,
            name: display,
            kind,
            profile,
            port: port.to_owned(),
            port_name: port_name.to_owned(),
            sink: name.to_owned(),
            node: props["node.name"].as_str().unwrap_or(name).to_owned(),
            index: s["index"].as_u64()?,
            priority,
        })
    }

    pub fn matches(&self, id: &str) -> bool {
        self.id == id || self.sink == id
    }

    pub fn is_accessory(&self) -> bool {
        matches!(self.kind, "USB" | "Bluetooth") || matches!(self.profile, "earbuds" | "headphones")
    }

    fn links<'a>(&self, ports: impl Iterator<Item = &'a str> + Clone) -> Option<Links> {
        let mut required = Links::new();
        for ch in ["FL", "FR"] {
            let target = ports.clone().find(|p| {
                p.rsplit_once(':').is_some_and(|(node, port)| {
                    (node == self.node || node == self.sink)
                        && (port == ch
                            || port == format!("playback_{ch}")
                            || port == format!("input_{ch}"))
                })
            })?;
            required.insert((format!("pw-gpudap:output_{ch}"), target.to_owned()));
            required.insert((
                format!("{VIRTUAL}:monitor_{ch}"),
                format!("pw-gpudap:input_{ch}"),
            ));
        }
        Some(required)
    }

    pub fn move_playback(&self) -> Result<()> {
        for stream in list("sink-inputs")? {
            if stream["sink"].as_u64() == Some(self.index)
                && let Some(index) = stream["index"].as_u64()
                && let Err(error) = run("pactl", &["move-sink-input", &index.to_string(), VIRTUAL])
            {
                // Players may have closed in the meantime.
                eprintln!("Moving playback stream {index}: {error:#}");
            }
        }
        Ok(())
    }
}

fn list(kind: &str) -> Result<Vec<Value>> {
    serde_json::from_str(&run("pactl", &["-f", "json", "list", kind])?)
        .context("reading pactl JSON")
}

pub struct Sinks {
    pub outputs: Vec<Output>,
    pub unavailable: Vec<Unavailable>,
    pub virtual_present: bool,
}

impl Sinks {
    pub fn read() -> Result<Self> {
        Ok(Self::from_list(&list("sinks")?))
    }

    fn from_list(sinks: &[Value]) -> Self {
        let outputs: Vec<_> = sinks.iter().filter_map(Output::from_sink).collect();
        let unavailable = sinks
            .iter()
            .filter_map(Unavailable::from_sink)
            // The previous profile may linger briefly while switching back.
            .filter(|device| !outputs.iter().any(|out| out.id == device.id))
            .collect();
        Self {
            virtual_present: sinks.iter().any(|s| s["name"] == VIRTUAL),
            outputs,
            unavailable,
        }
    }

    pub fn active(&self) -> Result<Option<&Output>> {
        if !self.virtual_present {
            return Ok(None);
        }
        let actual = connected()?;
        Ok(self.outputs.iter().find(|out| {
            out.links(actual.iter().map(|(_, target)| target.as_str()))
                .is_some_and(|required| required.is_subset(&actual))
        }))
    }
}

pub fn default_sink() -> Result<String> {
    run("pactl", &["get-default-sink"])
}

fn parse_links(text: &str) -> Links {
    let mut out = "";
    let mut result = Links::new();
    for line in text.lines() {
        if let Some(target) = line.trim_start().strip_prefix("|-> ") {
            result.insert((out.to_owned(), target.trim_end().to_owned()));
        } else if !line.starts_with(char::is_whitespace) {
            out = line.trim_end();
        }
    }
    result
}

fn connected() -> Result<Links> {
    Ok(parse_links(&run("pw-link", &["-l"])?))
}

pub fn required_links(out: &Output) -> Result<Option<Links>> {
    let ports = run("pw-link", &["-io"])?;
    Ok(out.links(ports.lines()).filter(|links| {
        links
            .iter()
            .all(|(a, b)| ports.lines().any(|p| p == a) && ports.lines().any(|p| p == b))
    }))
}

pub fn connect(required: &Links) -> Result<bool> {
    let actual = connected()?;
    let mut changed = false;
    // Disconnect the previous hardware first. Explicitly avoid a transient
    // second output and leave every link outside NAP's filter untouched.
    for (a, b) in actual.difference(required) {
        if a.starts_with("pw-gpudap:output_") || b.starts_with("pw-gpudap:input_") {
            run("pw-link", &["-d", a, b])?;
            changed = true;
        }
    }
    for (a, b) in required.difference(&actual) {
        run("pw-link", &["-P", a, b])?;
        changed = true;
    }
    if changed {
        ensure!(required.is_subset(&connected()?), "incomplete stereo route");
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture(name: &str) -> Value {
        json!({"name":name, "index":53, "channel_map":"front-left,front-right"})
    }

    #[test]
    fn bluetooth_identity_survives_reconnection() {
        let mut sink = fixture("bluez_output.00_01_02_03_04_05.2");
        sink["description"] = json!("Wireless Earbuds");
        sink["active_port"] = json!("headphone-output");
        let out = Output::from_sink(&sink).unwrap();
        assert_eq!(out.id, "bluez_output.00_01_02_03_04_05");
        assert_eq!((out.kind, out.profile), ("Bluetooth", "earbuds"));
        sink["name"] = json!("bluez_output.00_01_02_03_04_05.14");
        assert_eq!(out.id, Output::from_sink(&sink).unwrap().id);
    }

    #[test]
    fn call_mode_is_reported_without_becoming_routable() {
        let mut call = fixture("bluez_output.00_01_02_03_04_05.1");
        call["description"] = json!("Wireless Headset");
        call["channel_map"] = json!("mono");
        call["active_port"] = json!("headphone-hf-output");
        call["properties"] = json!({
            "device.api":"bluez5", "api.bluez5.profile":"headset-head-unit", "api.bluez5.codec":"msbc"
        });
        let mut sinks = Sinks::from_list(std::slice::from_ref(&call));
        assert!(sinks.outputs.is_empty());
        assert_eq!(
            json!(sinks.unavailable),
            json!([{
                "id":"bluez_output.00_01_02_03_04_05", "name":"Wireless Headset",
                "reason":"call-mode", "codec":"mSBC"
            }])
        );
        // A stale voice endpoint must not hide the restored stereo device.
        let stereo = fixture("bluez_output.00_01_02_03_04_05.2");
        sinks = Sinks::from_list(&[call, stereo]);
        assert_eq!(sinks.outputs.len(), 1);
        assert!(sinks.unavailable.is_empty());
    }

    #[test]
    fn distinguish_voice_profiles_from_other_mono_outputs() {
        let mut bt = fixture("bluez_output.00_01_02_03_04_05.1");
        for props in [
            json!({"api.bluez5.codec":"mSBC"}),
            json!({"device.profile.name":"hfp-hf"}),
        ] {
            bt["properties"] = props;
            assert!(Output::from_sink(&bt).is_none());
            assert_eq!(Unavailable::from_sink(&bt).unwrap().reason, "call-mode");
        }
        bt["properties"] = json!({});
        bt["channel_map"] = json!("mono");
        assert_eq!(Unavailable::from_sink(&bt).unwrap().reason, "not-stereo");
        bt["properties"] = json!({"device.class":"monitor"});
        assert!(Unavailable::from_sink(&bt).is_none());
    }

    #[test]
    fn separate_presets_can_follow_the_same_card_across_jack_changes() {
        let mut sink = fixture("alsa_output.pci-test.analog-stereo");
        sink["description"] = json!("Built-in Headphones/Speakers");
        sink["ports"] = json!([
            {"name":"analog-output-speaker", "description":"Speakers"},
            {"name":"[Out] Headphones", "description":"Wired Headphones"}
        ]);
        sink["active_port"] = json!("analog-output-speaker");
        let internal = Output::from_sink(&sink).unwrap();
        assert_eq!(internal.profile, "laptop");
        assert_eq!(internal.port_name, "Speakers");
        sink["active_port"] = json!("[Out] Headphones");
        let wired = Output::from_sink(&sink).unwrap();
        assert_eq!(wired.profile, "headphones");
        assert_eq!(wired.sink, internal.sink);
        assert_ne!(wired.id, internal.id);
        assert!(wired.id.ends_with("@%5BOut%5D%20Headphones"));
        assert!(wired.name.contains("Wired Headphones"));
    }

    #[test]
    fn only_stereo_hardware_is_eligible() {
        for name in [
            VIRTUAL,
            "easyeffects_sink",
            "alsa_input.fake",
            "unnamed",
            "null",
        ] {
            assert!(Output::from_sink(&fixture(name)).is_none());
        }
        let mut voice = fixture("bluez_output.00_01_02_03_04_05.1");
        voice["properties"] = json!({"api.bluez5.profile":"headset-head-unit"});
        assert!(Output::from_sink(&voice).is_none());
        for channels in ["mono", "front-left,front-right,rear-left,rear-right"] {
            let mut sink = fixture("alsa_output.usb-test");
            sink["channel_map"] = json!(channels);
            assert!(Output::from_sink(&sink).is_none());
        }
    }

    #[test]
    fn require_both_channels_from_the_exact_output() {
        let device = Output::from_sink(&fixture("alsa_output.usb-dac")).unwrap();
        assert_eq!(device.kind, "USB");
        let wrong = [
            "alsa_output.usb-dac:playback_FL",
            "alsa_output.usb-dac2:playback_FR",
        ];
        assert!(device.links(wrong.into_iter()).is_none());
        let links = parse_links(
            "pw-gpudap:output_FL\n  |-> alsa_output.usb-dac:input_FL\n\
            pw-gpudap:output_FR\n  |-> alsa_output.usb-dac:input_FR\n\
            pw-gpudap-sink:monitor_FL\n  |-> pw-gpudap:input_FL\n\
            pw-gpudap-sink:monitor_FR\n  |-> pw-gpudap:input_FR\n\
            pw-gpudap:input_FR\n  |<- pw-gpudap-sink:monitor_FR",
        );
        assert_eq!(links.len(), 4);
        assert_eq!(
            device.links(links.iter().map(|(_, p)| p.as_str())).unwrap(),
            links
        );
    }
}
