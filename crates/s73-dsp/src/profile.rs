//! NR profiles: versioned, declarative JSON documents holding a complete
//! parameter set (docs/adr/0004). Profiles are data only: nothing in one is
//! ever executed, fetched or followed.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::params::{self, ALGORITHMS, Apply, ENGINE_VERSION, Issue, Kind, Params, REGISTRY, Severity, Tier};

pub const FORMAT: &str = "seventy3.nr-profile";
pub const FORMAT_VERSION: u32 = 1;
/// Largest profile file accepted, bytes.
pub const MAX_BYTES: usize = 1 << 20;
const MAX_NAME: usize = 100;
const MAX_NOTES: usize = 10_000;
const MAX_TAGS: usize = 64;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DspInfo {
    /// `params::ENGINE_VERSION` of the engine that made the profile.
    pub engine: u32,
    /// Algorithm implementation versions (`params::ALGORITHMS`).
    #[serde(default)]
    pub algorithms: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AppliesTo {
    pub radios: Vec<String>,
    pub stations: Vec<String>,
    pub antennas: Vec<String>,
    /// Band names as Seventy3 uses them ("80m", "40m", ...).
    pub bands: Vec<String>,
    /// "USB", "LSB", "CW", "AM", "FM", "DATA", ...
    pub modes: Vec<String>,
    pub environment: Vec<String>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivedFrom {
    pub id: String,
    #[serde(default)]
    pub revision: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppInfo {
    pub product: String,
    pub version: String,
}

/// An NR profile document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub format: String,
    pub format_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub revision: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_utc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_utc: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_from: Option<DerivedFrom>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<AppInfo>,
    pub dsp: DspInfo,
    #[serde(default)]
    pub applies_to: AppliesTo,
    /// The complete parameter set (`params::REGISTRY` ids).
    pub params: BTreeMap<String, Value>,
    /// How the profile was made (dataset, method, metrics). Stored and shown,
    /// never acted on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<Value>,
    #[serde(default)]
    pub notes: String,
}

impl Profile {
    /// A profile holding `params`, stamped with this engine's versions.
    pub fn new(id: &str, name: &str, params: &Params) -> Profile {
        Profile {
            format: FORMAT.into(),
            format_version: FORMAT_VERSION,
            id: id.into(),
            name: name.into(),
            revision: 1,
            created_utc: None,
            modified_utc: None,
            derived_from: None,
            app: Some(AppInfo { product: "seventy3".into(), version: env!("CARGO_PKG_VERSION").into() }),
            dsp: current_dsp_info(),
            applies_to: AppliesTo::default(),
            params: params.map().clone(),
            provenance: None,
            notes: String::new(),
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
}

pub fn current_dsp_info() -> DspInfo {
    DspInfo {
        engine: ENGINE_VERSION,
        algorithms: ALGORITHMS.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
    }
}

/// A profile that passed validation, with its complete parameters.
#[derive(Debug, Clone)]
pub struct Validated {
    pub profile: Profile,
    pub params: Params,
    /// Warnings and notes (no errors).
    pub issues: Vec<Issue>,
}

/// Parses and validates a profile document. On failure, every problem found
/// is returned (at least one error).
pub fn parse(text: &str) -> Result<Validated, Vec<Issue>> {
    let err = |at: &str, m: String| vec![Issue::new(Severity::Error, at, m)];
    if text.len() > MAX_BYTES {
        return Err(err("file", format!("{} bytes; the limit is {MAX_BYTES}", text.len())));
    }
    let v: Value = serde_json::from_str(text).map_err(|e| err("file", format!("not valid JSON: {e}")))?;
    if v.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return Err(err("format", format!("not a Seventy3 NR profile (format must be \"{FORMAT}\")")));
    }
    match v.get("format_version").and_then(Value::as_u64) {
        Some(n) if n as u32 <= FORMAT_VERSION && n >= 1 => {}
        Some(n) => return Err(err("format_version", format!("version {n} needs a newer Seventy3"))),
        None => return Err(err("format_version", "missing".into())),
    }
    let profile: Profile = serde_json::from_value(v).map_err(|e| err("file", e.to_string()))?;
    let mut issues = Vec::new();
    let e = |issues: &mut Vec<Issue>, at: &str, m: String| issues.push(Issue::new(Severity::Error, at, m));
    if profile.id.is_empty()
        || profile.id.len() > MAX_NAME
        || !profile.id.chars().all(|c| c.is_ascii_alphanumeric() || ":._-".contains(c))
    {
        e(&mut issues, "id", "must be 1-100 characters of letters, digits and : . _ -".into());
    }
    if profile.name.trim().is_empty() || profile.name.chars().count() > MAX_NAME {
        e(&mut issues, "name", format!("must be 1-{MAX_NAME} characters"));
    }
    if profile.notes.chars().count() > MAX_NOTES {
        e(&mut issues, "notes", format!("longer than {MAX_NOTES} characters"));
    }
    let a = &profile.applies_to;
    for (field, list) in [
        ("applies_to.radios", &a.radios),
        ("applies_to.stations", &a.stations),
        ("applies_to.antennas", &a.antennas),
        ("applies_to.bands", &a.bands),
        ("applies_to.modes", &a.modes),
        ("applies_to.environment", &a.environment),
        ("applies_to.tags", &a.tags),
    ] {
        if list.len() > MAX_TAGS || list.iter().any(|s| s.chars().count() > MAX_NAME) {
            e(&mut issues, field, format!("at most {MAX_TAGS} entries of up to {MAX_NAME} characters"));
        }
    }
    if profile.dsp.engine > ENGINE_VERSION {
        e(
            &mut issues,
            "dsp.engine",
            format!("made by a newer Seventy3 (DSP engine {} > {ENGINE_VERSION})", profile.dsp.engine),
        );
    }
    for (alg, ver) in ALGORITHMS {
        match profile.dsp.algorithms.get(*alg) {
            Some(v) if v != ver => issues.push(Issue::new(
                Severity::Warning,
                format!("dsp.algorithms.{alg}"),
                format!("made with {alg} {v}; this version has {ver} and may sound different"),
            )),
            _ => {}
        }
    }
    if let Some(p) = &profile.provenance
        && serde_json::to_string(p).map(|s| s.len()).unwrap_or(0) > MAX_BYTES / 2
    {
        e(&mut issues, "provenance", "too large".into());
    }
    let (params, mut pi) = params::resolve(&profile.params);
    issues.append(&mut pi);
    if issues.iter().any(|i| i.severity == Severity::Error) {
        issues.retain(|i| i.severity != Severity::Info);
        return Err(issues);
    }
    Ok(Validated { profile, params, issues })
}

/// The factory profiles: compiled in, read-only. Each is the app's default
/// chain with a different noise reducer.
pub fn factory() -> Vec<Profile> {
    let make = |id: &str, name: &str, notes: &str, f: &dyn Fn(&mut BTreeMap<String, Value>)| {
        let mut m = Params::defaults().into_map();
        f(&mut m);
        let (p, _) = params::resolve(&m);
        let mut prof = Profile::new(&format!("factory:{id}"), name, &p);
        prof.notes = notes.into();
        prof.applies_to.modes = vec!["USB".into(), "LSB".into(), "AM".into()];
        prof
    };
    vec![
        make(
            "ssb-nr2",
            "SSB (NR2)",
            "Spectral NR tuned on real 80 m SSB: smooth background, about 18 dB less noise.",
            &|m| {
                m.insert("chain.nr.mode".into(), json!("nr2"));
            },
        ),
        make("ssb-nr4", "SSB gentle (NR4)", "libspecbleach at 10 dB: lighter, natural.", &|m| {
            m.insert("chain.nr.mode".into(), json!("nr4"));
        }),
        make(
            "ssb-nr3",
            "SSB neural (NR3 + voice guard)",
            "RNNoise, with NR2 filling in where it misses a voice.",
            &|m| {
                m.insert("chain.nr.mode".into(), json!("nr3"));
            },
        ),
        make("ssb-nr2-thetis", "SSB, Thetis NR2", "NR2 with WDSP's own constants, exactly as Thetis.", &|m| {
            m.insert("chain.nr.mode".into(), json!("nr2"));
            m.insert("nr2.tuning".into(), json!("wdsp"));
        }),
        make("bypass", "Bypass", "No processing at all: the audio as the radio sends it.", &|m| {
            m.insert("chain.filter.enabled".into(), json!(false));
        }),
    ]
}

pub fn factory_by_id(id: &str) -> Option<Profile> {
    factory().into_iter().find(|p| p.id == id)
}

/// The JSON Schema (draft 2020-12) of profile documents, from the registry.
pub fn json_schema() -> Value {
    let mut props = serde_json::Map::new();
    for d in REGISTRY {
        let mut s = serde_json::Map::new();
        match d.kind {
            Kind::Bool => {
                s.insert("type".into(), json!("boolean"));
            }
            Kind::Int => {
                s.insert("type".into(), json!("integer"));
            }
            Kind::Float => {
                s.insert("type".into(), json!("number"));
            }
            Kind::Enum(names) => {
                s.insert("enum".into(), json!(names));
            }
        }
        if let Some((lo, hi)) = d.limits {
            s.insert("minimum".into(), params::num(lo));
            s.insert("maximum".into(), params::num(hi));
        }
        if !d.choices.is_empty() {
            s.insert("enum".into(), json!(d.choices.iter().map(|c| params::num(*c)).collect::<Vec<_>>()));
        }
        s.insert("default".into(), d.default.to_value());
        s.insert("description".into(), json!(d.effect));
        s.insert("x-s73".into(), def_json(d));
        props.insert(d.id.into(), Value::Object(s));
    }
    let strings = json!({"type": "array", "maxItems": MAX_TAGS, "items": {"type": "string", "maxLength": MAX_NAME}});
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "https://github.com/KK4ODA/Seventy3/schemas/nr-profile-1.json",
        "title": "Seventy3 NR profile",
        "type": "object",
        "additionalProperties": false,
        "required": ["format", "format_version", "id", "name", "dsp", "params"],
        "properties": {
            "format": {"const": FORMAT},
            "format_version": {"const": FORMAT_VERSION},
            "id": {"type": "string", "pattern": "^[A-Za-z0-9:._-]{1,100}$"},
            "name": {"type": "string", "minLength": 1, "maxLength": MAX_NAME},
            "revision": {"type": "integer", "minimum": 0},
            "created_utc": {"type": "string"},
            "modified_utc": {"type": "string"},
            "derived_from": {"type": "object", "additionalProperties": false, "required": ["id"],
                "properties": {"id": {"type": "string"}, "revision": {"type": "integer"}}},
            "app": {"type": "object", "additionalProperties": false, "required": ["product", "version"],
                "properties": {"product": {"type": "string"}, "version": {"type": "string"}}},
            "dsp": {"type": "object", "additionalProperties": false, "required": ["engine"],
                "properties": {"engine": {"type": "integer", "maximum": ENGINE_VERSION},
                    "algorithms": {"type": "object", "additionalProperties": {"type": "string"}}}},
            "applies_to": {"type": "object", "additionalProperties": false, "properties": {
                "radios": strings, "stations": strings, "antennas": strings, "bands": strings,
                "modes": strings, "environment": strings, "tags": strings}},
            "params": {"type": "object", "additionalProperties": false, "properties": props},
            "provenance": {"type": "object"},
            "notes": {"type": "string", "maxLength": MAX_NOTES}
        }
    })
}

fn tier_name(t: Tier) -> &'static str {
    match t {
        Tier::Basic => "basic",
        Tier::Advanced => "advanced",
        Tier::Expert => "expert",
    }
}

fn apply_name(a: Apply) -> &'static str {
    match a {
        Apply::Live => "live",
        Apply::ResetState => "reset-state",
        Apply::Rebuild => "rebuild",
    }
}

/// Everything the registry says about one parameter, as JSON.
pub fn def_json(d: &params::ParamDef) -> Value {
    json!({
        "id": d.id,
        "type": match d.kind { Kind::Bool => "bool", Kind::Int => "int", Kind::Float => "float", Kind::Enum(_) => "enum" },
        "values": match d.kind { Kind::Enum(n) => json!(n), _ => Value::Null },
        "choices": if d.choices.is_empty() { Value::Null } else { json!(d.choices) },
        "unit": d.unit.label(),
        "default": d.default.to_value(),
        "recommended": d.recommended.map(|(a, b)| json!([a, b])),
        "limits": d.limits.map(|(a, b)| json!([a, b])),
        "scale": match d.scale { params::Scale::Linear => "linear", params::Scale::Log => "log" },
        "step": if d.step > 0.0 { json!(d.step) } else { Value::Null },
        "tier": tier_name(d.tier),
        "optimisable": d.optimisable,
        "requires": d.requires.iter().map(|c| json!({"param": c.param, "any_of": c.any_of})).collect::<Vec<_>>(),
        "apply": apply_name(d.apply),
        "latency": d.latency,
        "cost": d.cost,
        "effect": d.effect,
    })
}

/// The registry as a machine-readable document.
pub fn parameters_json() -> Value {
    json!({
        "format": "seventy3.nr-parameters",
        "format_version": 1,
        "engine": ENGINE_VERSION,
        "algorithms": ALGORITHMS.iter().map(|(k, v)| (k.to_string(), json!(v))).collect::<serde_json::Map<_, _>>(),
        "parameters": REGISTRY.iter().map(def_json).collect::<Vec<_>>(),
        "rules": params::RULES.iter().map(|r| json!({"id": r.id, "message": r.message})).collect::<Vec<_>>(),
        "excluded": params::EXCLUDED.iter().map(|(what, why)| json!({"what": what, "why": why})).collect::<Vec<_>>(),
    })
}

/// The parameter reference in Markdown (docs/nr-parameters.md).
pub fn parameters_markdown() -> String {
    let mut s = String::new();
    s.push_str("# NR parameters\n\n");
    s.push_str("Generated by `s73 schema --format markdown` from the parameter registry\n");
    s.push_str("(`crates/s73-dsp/src/params.rs`); do not edit by hand. ");
    s.push_str(&format!("DSP engine version {ENGINE_VERSION}.\n\n"));
    s.push_str("*Apply*: **live** takes effect at once; **reset-state** restarts the component (its noise\n");
    s.push_str("estimate re-converges over a few seconds); **rebuild** recreates it and may change the latency.\n\n");
    s.push_str("| Parameter | Type | Default | Recommended | Limits | Tier | Apply | Effect |\n");
    s.push_str("|---|---|---|---|---|---|---|---|\n");
    for d in REGISTRY {
        let ty = match d.kind {
            Kind::Bool => "bool".to_string(),
            Kind::Int => format!("int {}", d.unit.label()).trim().to_string(),
            Kind::Float => format!("number {}", d.unit.label()).trim().to_string(),
            Kind::Enum(n) => n.join(" / "),
        };
        let ty = if d.choices.is_empty() {
            ty
        } else {
            let c: Vec<String> = d.choices.iter().map(|c| c.to_string()).collect();
            format!("{} ({})", ty, c.join(", "))
        };
        let range = |r: Option<(f64, f64)>| r.map(|(a, b)| format!("{a} to {b}")).unwrap_or_default();
        let mut effect = d.effect.to_string();
        if !d.requires.is_empty() {
            let c: Vec<String> = d.requires.iter().map(|c| format!("{} = {}", c.param, c.any_of.join("/"))).collect();
            effect.push_str(&format!(" *Used when {}.*", c.join(" and ")));
        }
        if d.latency != "none" {
            effect.push_str(&format!(" *Latency: {}.*", d.latency));
        }
        s.push_str(&format!(
            "| `{}` | {} | {} | {} | {} | {} | {} | {} |\n",
            d.id,
            ty,
            d.default.to_value(),
            range(d.recommended),
            range(d.limits),
            tier_name(d.tier),
            apply_name(d.apply),
            effect.replace('|', "\\|"),
        ));
    }
    s.push_str("\n## Rules\n\n");
    for r in params::RULES {
        s.push_str(&format!("- `{}`: {}\n", r.id, r.message));
    }
    s.push_str("\n## Not exposed, and why\n\n");
    for (what, why) in params::EXCLUDED {
        s.push_str(&format!("- {what}: {why}\n"));
    }
    s
}

/// Parameters that differ between two profiles: (id, a, b).
pub fn diff(a: &Params, b: &Params) -> Vec<(String, Value, Value)> {
    REGISTRY
        .iter()
        .filter(|d| a.get(d.id) != b.get(d.id))
        .map(|d| (d.id.to_string(), a.get(d.id).clone(), b.get(d.id).clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_profiles_round_trip_and_validate() {
        for p in factory() {
            let text = p.to_json();
            let v = parse(&text).unwrap_or_else(|e| panic!("{}: {e:?}", p.id));
            assert_eq!(v.profile, p);
            assert!(v.issues.iter().all(|i| i.severity != Severity::Error));
            // Profile -> settings -> profile is exact.
            assert_eq!(Params::from_settings(&v.params.to_settings()), v.params);
        }
    }

    #[test]
    fn hostile_profiles_are_refused() {
        let good = factory()[0].to_json();
        let with = |f: &dyn Fn(&mut Value)| {
            let mut v: Value = serde_json::from_str(&good).unwrap();
            f(&mut v);
            serde_json::to_string(&v).unwrap()
        };
        let cases: Vec<(&str, String)> = vec![
            ("not json", "{".to_string()),
            ("other format", with(&|v| v["format"] = json!("something.else"))),
            ("future format", with(&|v| v["format_version"] = json!(99))),
            ("future engine", with(&|v| v["dsp"]["engine"] = json!(ENGINE_VERSION + 1))),
            ("unknown top-level key", with(&|v| v["script"] = json!("rm -rf /"))),
            ("unknown parameter", with(&|v| v["params"]["nr2.exec"] = json!("calc.exe"))),
            ("wrong type", with(&|v| v["params"]["nr2.floor_db"] = json!("-21"))),
            ("outside limits", with(&|v| v["params"]["nr2.floor_db"] = json!(5))),
            ("huge number", with(&|v| v["params"]["chain.nb.threshold"] = json!(1e308))),
            ("bad id", with(&|v| v["id"] = json!("../../etc/passwd"))),
            ("empty name", with(&|v| v["name"] = json!(" "))),
            ("long name", with(&|v| v["name"] = json!("x".repeat(500)))),
            ("too many tags", with(&|v| v["applies_to"]["tags"] = json!(vec!["t"; 1000]))),
            ("huge file", format!("{{\"pad\":\"{}\"}}", "x".repeat(MAX_BYTES + 1))),
            ("deep nesting", format!("{}{}", "[".repeat(10_000), "]".repeat(10_000))),
        ];
        for (what, text) in cases {
            assert!(parse(&text).is_err(), "{what} was accepted");
        }
    }

    #[test]
    fn older_algorithm_versions_warn_but_load() {
        let mut v: Value = serde_json::from_str(&factory()[0].to_json()).unwrap();
        v["dsp"]["algorithms"]["nr2"] = json!("wdsp-emnr+s73.1");
        let ok = parse(&serde_json::to_string(&v).unwrap()).unwrap();
        assert!(ok.issues.iter().any(|i| i.severity == Severity::Warning && i.at == "dsp.algorithms.nr2"));
    }

    #[test]
    fn schema_lists_every_parameter() {
        let s = json_schema();
        let props = s["properties"]["params"]["properties"].as_object().unwrap();
        assert_eq!(props.len(), REGISTRY.len());
        assert_eq!(props["nr2.floor_db"]["minimum"], json!(-40));
    }

    #[test]
    fn parameter_reference_is_current() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/nr-parameters.md");
        // A Windows checkout may have CRLF line endings.
        let committed = std::fs::read_to_string(path).unwrap_or_default().replace("\r\n", "\n");
        assert!(
            committed == parameters_markdown(),
            "docs/nr-parameters.md is out of date: run `cargo run -p s73-cli -- schema --format markdown > docs/nr-parameters.md`"
        );
    }
}
