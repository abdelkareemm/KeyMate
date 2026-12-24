//! Single-profile export/import (port of `ProfilePortability`). Imported profiles never carry device assignments.
use crate::config::PROFILE;
use crate::error::{Error, Result};
use crate::json::{canonicalize, parse_strict, Shape};
use crate::model::{is_blank, KeyMateConfig, UserProfile};
use serde::Serialize;
use serde_json::Value;

pub const FORMAT: &str = "keymate-profile";
pub const FORMAT_VERSION: i32 = 1;
/// Maximum profile file length in UTF-16 code units.
pub const MAX_PROFILE_CHARS: usize = 1024 * 1024;

const ENVELOPE: Shape = Shape::Object(&[
    ("Format", Shape::Leaf),
    ("Version", Shape::Leaf),
    ("Profile", PROFILE),
]);

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct Envelope<'a> {
    format: &'a str,
    version: i32,
    profile: &'a UserProfile,
}

/// The profile as an indented `keymate-profile` JSON document (byte-identical to the C# export).
pub fn export(profile: &UserProfile) -> String {
    crate::json::to_net_pretty(&Envelope {
        format: FORMAT,
        version: FORMAT_VERSION,
        profile,
    })
    .unwrap_or_default()
}

/// Adds the profile in `json` to `config`. On an id collision it replaces the existing profile (when
/// `replace_existing`) or gets a fresh `user-N` id. The result is validated; on failure `config` is unchanged.
pub fn import(
    config: &mut KeyMateConfig,
    json: &str,
    replace_existing: bool,
) -> Result<UserProfile> {
    if crate::model::utf16_len(json) > MAX_PROFILE_CHARS {
        return Err(Error::invalid("Profile file is too large."));
    }
    let not_json = || Error::invalid("Profile file is not valid JSON.");
    let not_profile = || Error::invalid("Not a KeyMate profile file.");
    let mut root =
        parse_strict(json.as_bytes(), crate::config::MAX_DEPTH).map_err(|_| not_json())?;
    if root.is_null() {
        return Err(Error::invalid("Empty profile file."));
    }
    if !root.is_object() {
        return Err(not_json());
    }
    canonicalize(&mut root, ENVELOPE);
    let Value::Object(mut obj) = root else {
        return Err(not_json());
    };
    let format = match obj.remove("Format") {
        None => String::new(),
        Some(Value::String(s)) => s,
        Some(_) => return Err(not_json()),
    };
    let version = match obj.remove("Version") {
        None => 0,
        Some(Value::Number(n)) => n
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(not_json)?,
        Some(_) => return Err(not_json()),
    };
    let mut profile: Option<UserProfile> = match obj.remove("Profile") {
        None | Some(Value::Null) => None,
        Some(v) => Some(serde_json::from_value(v).map_err(|_| not_json())?),
    };
    if format != FORMAT || !(1..=FORMAT_VERSION).contains(&version) {
        return Err(not_profile());
    }
    let Some(mut profile) = profile.take() else {
        return Err(not_profile());
    };
    let existing = config.profiles.iter().position(|p| p.id == profile.id);
    let snapshot = config.profiles.clone();
    match existing {
        Some(i) if replace_existing => config.profiles[i] = profile.clone(),
        _ => {
            if existing.is_some() || is_blank(&profile.id) {
                let mut n = config.profiles.len() + 1;
                while config.profiles.iter().any(|p| p.id == format!("user-{n}")) {
                    n += 1;
                }
                profile.id = format!("user-{n}");
            }
            config.profiles.push(profile.clone());
        }
    }
    if let Err(e) = config.validate() {
        config.profiles = snapshot;
        return Err(e);
    }
    Ok(profile)
}
