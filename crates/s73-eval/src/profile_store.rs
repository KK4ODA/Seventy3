//! Saved NR profiles: `Documents/Seventy3/Profiles/<id>.json`, with every
//! earlier revision kept under `.history/<id>/` so any change can be rolled
//! back (and a rollback is itself a new revision, so it can be undone).

use std::path::{Path, PathBuf};

use s73_dsp::params::{Issue, Params, Severity};
use s73_dsp::profile::{self, Profile};

use crate::time::Utc;

pub fn default_dir() -> PathBuf {
    crate::recording::data_dir().join("Profiles")
}

/// A profile on disk (or built in).
#[derive(Debug, Clone)]
pub struct Stored {
    pub profile: Profile,
    pub params: Params,
    /// None for factory profiles.
    pub path: Option<PathBuf>,
    pub issues: Vec<Issue>,
}

impl Stored {
    pub fn is_factory(&self) -> bool {
        self.path.is_none()
    }

    pub fn nr_mode(&self) -> &str {
        self.params.str("chain.nr.mode")
    }
}

fn file_name(id: &str) -> String {
    let safe: String = id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' })
        .collect();
    format!("{safe}.json")
}

fn history_dir(dir: &Path, id: &str) -> PathBuf {
    dir.join(".history").join(file_name(id).trim_end_matches(".json"))
}

/// Factory profiles first, then the user's, by name. Files that fail
/// validation come back as errors.
pub fn list(dir: &Path) -> (Vec<Stored>, Vec<(PathBuf, String)>) {
    let mut out: Vec<Stored> = profile::factory()
        .into_iter()
        .filter_map(|p| profile::parse(&p.to_json()).ok())
        .map(|v| Stored { profile: v.profile, params: v.params, path: None, issues: v.issues })
        .collect();
    let mut errors = Vec::new();
    let mut user = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if !p.extension().is_some_and(|x| x == "json") {
                continue;
            }
            match load(&p) {
                Ok(s) => user.push(s),
                Err(e) => errors.push((p, e)),
            }
        }
    }
    user.sort_by_key(|s| s.profile.name.to_lowercase());
    out.extend(user);
    (out, errors)
}

pub fn issues_text(issues: &[Issue]) -> String {
    issues
        .iter()
        .filter(|i| i.severity != Severity::Info)
        .map(|i| format!("{}: {}", i.at, i.message))
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn load(path: &Path) -> Result<Stored, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() as usize > profile::MAX_BYTES {
        return Err("too large for a profile".into());
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let v = profile::parse(&text).map_err(|i| issues_text(&i))?;
    Ok(Stored { profile: v.profile, params: v.params, path: Some(path.to_path_buf()), issues: v.issues })
}

/// Saves a user profile. If one with the same id exists, it moves to the
/// history and the new one gets the next revision.
pub fn save(dir: &Path, mut p: Profile) -> Result<PathBuf, String> {
    if p.id.starts_with("factory:") {
        return Err("factory profiles can't be changed; save under a new name".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(file_name(&p.id));
    let now = Utc::now().iso();
    if let Ok(old) = load(&path) {
        let h = history_dir(dir, &p.id);
        std::fs::create_dir_all(&h).map_err(|e| format!("{}: {e}", h.display()))?;
        let rev = old.profile.revision;
        std::fs::copy(&path, h.join(format!("{rev:05}.json"))).map_err(|e| e.to_string())?;
        p.revision = rev.max(revisions(dir, &p.id).last().map_or(0, |r| r.0)) + 1;
        p.created_utc = old.profile.created_utc.or(p.created_utc);
    } else if p.created_utc.is_none() {
        p.created_utc = Some(now.clone());
    }
    p.modified_utc = Some(now);
    // Validate what we write, so a bad profile never lands on disk.
    profile::parse(&p.to_json()).map_err(|i| issues_text(&i))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, p.to_json()).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Earlier revisions: (revision, file), oldest first.
pub fn revisions(dir: &Path, id: &str) -> Vec<(u32, PathBuf)> {
    let mut v: Vec<(u32, PathBuf)> = std::fs::read_dir(history_dir(dir, id))
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let p = e.path();
                    let n = p.file_stem()?.to_str()?.parse::<u32>().ok()?;
                    Some((n, p))
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Brings back an earlier revision (as a new revision).
pub fn restore(dir: &Path, id: &str, revision: u32) -> Result<PathBuf, String> {
    let (_, path) = revisions(dir, id).into_iter().find(|(r, _)| *r == revision).ok_or("no such revision")?;
    let old = load(&path)?;
    save(dir, old.profile)
}

/// Deletes a user profile; it stays in the history.
pub fn delete(dir: &Path, id: &str) -> Result<(), String> {
    let path = dir.join(file_name(id));
    let old = load(&path)?;
    let h = history_dir(dir, id);
    std::fs::create_dir_all(&h).map_err(|e| e.to_string())?;
    std::fs::copy(&path, h.join(format!("{:05}.json", old.profile.revision))).map_err(|e| e.to_string())?;
    std::fs::remove_file(&path).map_err(|e| e.to_string())
}

/// A fresh id from a name: `user:<slug>`, unique in `dir`.
pub fn new_id(dir: &Path, name: &str) -> String {
    let slug: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    let slug = if slug.is_empty() { "profile".to_string() } else { slug.chars().take(60).collect() };
    let mut id = format!("user:{slug}");
    let mut n = 2;
    while dir.join(file_name(&id)).exists() {
        id = format!("user:{slug}-{n}");
        n += 1;
    }
    id
}

/// Imports a profile file (from another station, an AI tool, `s73
/// optimise`): validated first; a clash with an existing id or a factory id
/// gets a new id. Returns the saved profile and any warnings.
pub fn import(dir: &Path, src: &Path) -> Result<(Stored, Vec<Issue>), String> {
    let meta = std::fs::metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
    if meta.len() as usize > profile::MAX_BYTES {
        return Err(format!("{}: too large for a profile", src.display()));
    }
    let text = std::fs::read_to_string(src).map_err(|e| format!("{}: {e}", src.display()))?;
    let v = profile::parse(&text).map_err(|i| issues_text(&i))?;
    let mut p = v.profile;
    if p.id.starts_with("factory:") || dir.join(file_name(&p.id)).exists() {
        p.id = new_id(dir, &p.name);
    }
    p.revision = 1;
    let path = save(dir, p)?;
    let stored = load(&path)?;
    Ok((stored, v.issues))
}

/// The user's profile meant for this band and mode, if any says so: both
/// matching beats one, and a profile that names neither is never picked.
/// Factory profiles are never picked (they name every voice mode).
pub fn auto_pick<'a>(all: &'a [Stored], band: Option<&str>, mode: Option<&str>) -> Option<&'a Stored> {
    let matches = |list: &[String], v: Option<&str>| -> Option<bool> {
        if list.is_empty() {
            return None;
        }
        Some(v.is_some_and(|v| list.iter().any(|x| x.eq_ignore_ascii_case(v))))
    };
    all.iter()
        .filter(|s| !s.is_factory())
        .filter_map(|s| {
            let a = &s.profile.applies_to;
            let (b, m) = (matches(&a.bands, band), matches(&a.modes, mode));
            if b == Some(false) || m == Some(false) || (b.is_none() && m.is_none()) {
                return None;
            }
            Some((u8::from(b == Some(true)) + u8::from(m == Some(true)), s))
        })
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.profile.modified_utc.cmp(&b.1.profile.modified_utc)))
        .map(|(_, s)| s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join("s73-store-tests").join(name);
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn save_history_restore_delete() {
        let d = dir("hist");
        let base = profile::factory_by_id("factory:ssb-nr2").unwrap();
        let id = new_id(&d, "80 m nights!");
        assert_eq!(id, "user:80-m-nights");
        let mut p = Profile { id: id.clone(), name: "80 m nights".into(), ..base.clone() };
        save(&d, p.clone()).unwrap();
        p.params.insert("nr2.floor_db".into(), serde_json::json!(-25.0));
        save(&d, p.clone()).unwrap();
        let now = load(&d.join(file_name(&id))).unwrap();
        assert_eq!(now.profile.revision, 2);
        assert_eq!(now.params.f64("nr2.floor_db"), -25.0);
        assert_eq!(revisions(&d, &id).len(), 1);
        restore(&d, &id, 1).unwrap();
        let back = load(&d.join(file_name(&id))).unwrap();
        assert_eq!(back.profile.revision, 3);
        assert_ne!(back.params.f64("nr2.floor_db"), -25.0);
        // Factory ids are refused.
        assert!(save(&d, base).is_err());
        delete(&d, &id).unwrap();
        assert!(list(&d).0.iter().all(|s| s.profile.id != id));
        assert_eq!(revisions(&d, &id).len(), 3);
    }

    #[test]
    fn import_validates_and_renames_clashes() {
        let d = dir("import");
        let src = d.with_extension("src.json");
        let _ = std::fs::create_dir_all(src.parent().unwrap());
        std::fs::write(&src, profile::factory_by_id("factory:ssb-nr4").unwrap().to_json()).unwrap();
        let (s, _) = import(&d, &src).unwrap();
        assert!(s.profile.id.starts_with("user:"), "{}", s.profile.id);
        let (s2, _) = import(&d, &src).unwrap();
        assert_ne!(s.profile.id, s2.profile.id);
        std::fs::write(&src, "{\"format\":\"seventy3.nr-profile\",\"format_version\":1}").unwrap();
        assert!(import(&d, &src).is_err());
    }

    #[test]
    fn picks_by_band_and_mode() {
        let mk = |id: &str, bands: &[&str], modes: &[&str]| {
            let mut p = profile::factory_by_id("factory:ssb-nr2").unwrap();
            p.id = id.into();
            p.applies_to.bands = bands.iter().map(|s| s.to_string()).collect();
            p.applies_to.modes = modes.iter().map(|s| s.to_string()).collect();
            let v = profile::parse(&p.to_json()).unwrap();
            Stored { profile: v.profile, params: v.params, path: Some(PathBuf::new()), issues: vec![] }
        };
        let mut all =
            vec![mk("a", &["80m"], &[]), mk("b", &["80m"], &["LSB"]), mk("c", &["40m"], &["LSB"]), mk("d", &[], &[])];
        let mut f = mk("factory:x", &["20m"], &["USB"]);
        f.path = None;
        all.push(f);
        assert_eq!(auto_pick(&all, Some("80m"), Some("LSB")).unwrap().profile.id, "b");
        assert_eq!(auto_pick(&all, Some("80m"), Some("CW")).unwrap().profile.id, "a");
        assert!(auto_pick(&all, Some("20m"), Some("USB")).is_none(), "never a factory profile");
    }
}
