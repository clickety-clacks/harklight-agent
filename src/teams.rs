//! Caller address books, scoped to the enrolled Server and connection.
use crate::{Cli, device_identity, fail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Map {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    organization_id: Option<String>,
    #[serde(default)]
    users: BTreeMap<String, String>,
    #[serde(default)]
    groups: BTreeMap<String, String>,
}
fn path(cli: &Cli, name: &str) -> std::path::PathBuf {
    identity_path(&device_identity(cli), name)
}
fn identity_path(
    identity: &harklight_agent::config::EnrolledIdentity,
    name: &str,
) -> std::path::PathBuf {
    identity
        .directory
        .join("teams")
        .join(identity.server_binding())
        .join(format!("{}.json", hex::encode(name.as_bytes())))
}
pub(crate) fn command(cli: &Cli, name: &str, input: Option<&str>) {
    let path = path(cli, name);
    let map = if let Some(input) = input {
        let map: Map = serde_json::from_str(input).unwrap_or_else(|e| fail(e.to_string(), 2));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap_or_else(|e| fail(e.to_string(), 1));
        let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        std::fs::write(&temporary, serde_json::to_vec(&map).unwrap())
            .unwrap_or_else(|e| fail(e.to_string(), 1));
        std::fs::rename(temporary, path).unwrap_or_else(|e| fail(e.to_string(), 1));
        map
    } else {
        load(cli, name)
    };
    println!("{}", serde_json::to_value(map).unwrap());
}
pub(crate) fn load_identity(
    identity: &harklight_agent::config::EnrolledIdentity,
    name: &str,
) -> Result<Map, Box<dyn std::error::Error>> {
    Ok(serde_json::from_slice(&std::fs::read(identity_path(
        identity, name,
    ))?)?)
}
fn load(cli: &Cli, name: &str) -> Map {
    let bytes = std::fs::read(path(cli, name))
        .unwrap_or_else(|e| fail(format!("Address book {name}: {e}"), 2));
    serde_json::from_slice(&bytes).unwrap_or_else(|e| fail(e.to_string(), 2))
}
pub(crate) fn read_map(cli: &Cli, name: Option<&str>) -> Option<Map> {
    name.map(|n| load(cli, n))
}
pub(crate) fn aliases(cli: &Cli, name: Option<&str>) -> Option<Map> {
    name.and_then(|name| load_identity(&device_identity(cli), name).ok())
}
pub(crate) struct Audience {
    pub people: Vec<String>,
    pub group: Option<String>,
    pub organization: Option<String>,
}
pub(crate) fn resolve(cli: &Cli, name: Option<&str>, keys: &[String]) -> Option<Audience> {
    let map = read_map(cli, name)?;
    let mut result = Audience {
        people: vec![],
        group: None,
        organization: map.organization_id,
    };
    let mut missing = vec![];
    for key in keys {
        if let Some(id) = key.strip_prefix("user:").and_then(|k| map.users.get(k)) {
            result.people.push(id.clone());
        } else if let Some(id) = key.strip_prefix("group:").and_then(|k| map.groups.get(k)) {
            if result.group.is_some() {
                fail("Choose one group per send".into(), 2);
            }
            result.group = Some(id.clone());
        } else {
            missing.push(key.clone());
        }
    }
    if !missing.is_empty() {
        fail(format!("Missing audience keys: {}", missing.join(", ")), 2);
    }
    if keys.is_empty() || (result.group.is_some() && !result.people.is_empty()) {
        fail("Choose named users or one group".into(), 2);
    }
    Some(result)
}
pub(crate) fn attribute(value: &Value, map: Option<&Map>) -> Value {
    let mut value = value.clone();
    if let Some(map) = map {
        let Some(data) = value.get_mut("data").and_then(Value::as_object_mut) else {
            return value;
        };
        let speaker = data
            .get("speaker")
            .filter(|s| s.is_object())
            .or_else(|| data.get("terminal").and_then(|t| t.get("speaker")));
        let Some(speaker) = speaker else {
            return value;
        };
        if speaker["kind"] != "person" {
            return value;
        }
        if let Some(id) = speaker["id"].as_str() {
            let mut keys = map.users.iter().filter(|(_, person)| person.as_str() == id);
            if let Some((key, _)) = keys.next() {
                if keys.next().is_none() {
                    data.insert("caller_user".into(), key.clone().into());
                }
            }
        }
    }
    value
}
