//! Opt-in, per-binding credentials. All destination and file choices belong to the operator.
use super::{Binding, Error, Result, Settings};
use crate::trusted::Destination;
use axum::{
    body::Body,
    http::{HeaderValue, Request, StatusCode},
};
use gateway_control::{admin::ProviderAccess, store::Tenant};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::Path,
    sync::Arc,
};
use uuid::Uuid;

const BAD: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;
const OFFLINE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
const STALE: StatusCode = StatusCode::PRECONDITION_FAILED;
#[derive(Deserialize, Serialize)]
pub(super) struct Record {
    identity: Value,
    version: i64,
    pub enabled: bool,
    pub timeout: u64,
    pub credential: String,
}
fn identity(b: &Binding) -> Value {
    json!({"provider":b.provider,"origin":b.origin,"model":b.model,"adapter":b.adapter,"ref":b.secret_ref})
}
pub(super) fn validate(cfg: &Settings) -> std::result::Result<(), &'static str> {
    for b in cfg.bindings.iter().filter(|b| b.managed) {
        if !cfg!(unix)
            || !b.key_file.is_absolute()
            || b.storage_deployment.is_some()
            || b.hosted.enabled()
            || !b.reviewed_reads.is_empty()
            || cfg
                .bindings
                .iter()
                .filter(|o| o.key_file == b.key_file)
                .count()
                != 1
            || !(1..=300).contains(&b.timeout_secs)
            || !matches!(
                b.adapter.as_str(),
                "openai_compatible" | "gemini" | "anthropic"
            )
            || b.origin.parse::<axum::http::Uri>().ok().is_none_or(|url| {
                url.scheme_str() != Some("https")
                    || url.path() != "/"
                    || url.query().is_some()
                    || url.host().is_none()
                    || b.origin.contains(['@', '#', '\\'])
            })
        {
            return Err("invalid managed binding");
        }
    }
    Ok(())
}
pub(super) fn header(b: &Binding, secret: &str) -> Result<HeaderValue> {
    if secret.is_empty() || secret.len() > 4096 || !secret.bytes().all(|c| c.is_ascii_graphic()) {
        return Err(Error::Invalid);
    }
    let mut value = if b.adapter == "openai_compatible" {
        HeaderValue::from_str(&format!("Bearer {secret}"))
    } else {
        HeaderValue::from_str(secret)
    }
    .map_err(|_| Error::Invalid)?;
    value.set_sensitive(true);
    Ok(value)
}
pub(super) fn read(b: &Binding) -> Result<Option<Record>> {
    let raw = match fs::read(&b.key_file) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Error::Offline),
    };
    let r: Record = serde_json::from_slice(&raw).map_err(|_| Error::Invalid)?;
    if r.identity != identity(b) || r.version < 1 || !(1..=300).contains(&r.timeout) {
        return Err(Error::Invalid);
    }
    header(b, &r.credential)?;
    Ok(Some(r))
}
fn save(b: &Binding, r: &Record) -> std::result::Result<(), StatusCode> {
    let dir = File::open(b.key_file.parent().ok_or(BAD)?).map_err(|_| OFFLINE)?;
    dir.try_lock().map_err(|_| STALE)?;
    if read(b).map_err(|_| OFFLINE)?.map_or(0, |v| v.version) != r.version - 1 {
        return Err(STALE);
    }
    let tmp = b
        .key_file
        .with_file_name(format!(".{}.tmp", Uuid::new_v4()));
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .create_new(true)
        .write(true)
        .open(&tmp)
        .map_err(|_| OFFLINE)?;
    let bytes = serde_json::to_vec(r).map_err(|_| OFFLINE)?;
    if file
        .write_all(&bytes)
        .and_then(|_| file.sync_all())
        .and_then(|_| fs::rename(&tmp, &b.key_file))
        .is_err()
    {
        let _ = fs::remove_file(tmp);
        return Err(OFFLINE);
    }
    dir.sync_all().map_err(|_| OFFLINE)
}
async fn check(b: &Binding, token: HeaderValue) -> bool {
    let url = format!(
        "{}{}",
        b.origin.trim_end_matches('/'),
        if b.adapter == "gemini" {
            "/v1beta/models"
        } else {
            "/v1/models"
        }
    );
    let Ok(destination) = Destination::new(&url, &b.ca_file) else {
        return false;
    };
    let req = Request::get("/");
    let req = match b.adapter.as_str() {
        "gemini" => req.header("x-goog-api-key", token),
        "anthropic" => req
            .header("x-api-key", token)
            .header("anthropic-version", "2023-06-01"),
        _ => req.header("authorization", token),
    };
    let Ok(request) = req.body(Body::empty()) else {
        return false;
    };
    matches!(
        destination.exchange(request, 0).await,
        Ok((StatusCode::OK, _))
    )
}
async fn handle(
    slots: &[Binding],
    input: Option<(Value, i64)>,
) -> std::result::Result<Value, StatusCode> {
    let Some((v, version)) = input else {
        let mut data = vec![];
        for (slot, b) in slots.iter().enumerate() {
            let r = read(b).map_err(|_| OFFLINE)?;
            data.push(json!({"slot":slot,"provider":b.provider,"model":b.model,"adapter":b.adapter,"origin":b.origin,
                "version":r.as_ref().map_or(0,|r|r.version),"configured":r.is_some(),
                "enabled":r.as_ref().is_some_and(|r|r.enabled),"timeout":r.as_ref().map_or(b.timeout_secs,|r|r.timeout)}));
        }
        return Ok(json!({"data":data}));
    };
    let b = slots
        .get(usize::try_from(v["slot"].as_u64().ok_or(BAD)?).map_err(|_| BAD)?)
        .ok_or(STALE)?;
    let current = read(b).map_err(|_| OFFLINE)?;
    if v["provider"] != b.provider
        || v["origin"] != b.origin
        || v["adapter"] != b.adapter
        || v["model"] != b.model
        || current.as_ref().map_or(0, |r| r.version) != version
    {
        return Err(STALE);
    }
    let credential = match v["credential"].as_str().ok_or(BAD)? {
        "" => current.ok_or(BAD)?.credential,
        s => s.to_owned(),
    };
    let token = header(b, &credential).map_err(|_| BAD)?;
    let r = Record {
        identity: identity(b),
        version: version.checked_add(1).ok_or(BAD)?,
        credential,
        enabled: v["enabled"].as_bool().ok_or(BAD)?,
        timeout: v["timeout"]
            .as_u64()
            .filter(|n| (1..=300).contains(n))
            .ok_or(BAD)?,
    };
    if (v["operation"] == "test" || r.enabled) && !check(b, token).await {
        return Ok(json!({"ok":false}));
    }
    if v["operation"] == "save" {
        save(b, &r)?
    }
    Ok(json!({"ok":true}))
}
pub(crate) fn access(
    path: &Path,
    tenant: Tenant,
) -> std::result::Result<ProviderAccess, &'static str> {
    let cfg: Settings =
        serde_json::from_slice(&fs::read(path).map_err(|_| "missing upstream settings")?)
            .map_err(|_| "invalid upstream settings")?;
    if cfg.org != tenant.org || cfg.project != tenant.project {
        return Err("wrong upstream scope");
    }
    validate(&cfg)?;
    let slots = Arc::new(
        cfg.bindings
            .into_iter()
            .filter(|b| b.managed)
            .collect::<Vec<_>>(),
    );
    Ok(ProviderAccess(Arc::new(move |input| {
        let slots = slots.clone();
        Box::pin(async move { handle(&slots, input).await })
    })))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[tokio::test]
    async fn managed_slot_rejects_stale_or_retargeted_edits_and_never_echoes() {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let mut slots:[Binding;1]=serde_json::from_value(json!([{"managed":true,"model":"test","provider":"demo","rate_id":"test","origin":"https://example.invalid","key_file":dir.join("record"),"secret_ref":"vault://demo","ca_file":"fixture","timeout_secs":30,"input_ceiling":10,"output_ceiling":16}])).unwrap();
        let mut v = identity(&slots[0]);
        v.as_object_mut().unwrap().extend(json!({"slot":0,"operation":"save","timeout":21,"enabled":false,"credential":"local-marker"}).as_object().unwrap().clone());
        assert!(handle(&slots, Some((v.clone(), 0))).await.unwrap()["ok"] == true);
        assert_eq!(handle(&slots, Some((v.clone(), 0))).await, Err(STALE));
        v["credential"] = json!("");
        handle(&slots, Some((v, 1))).await.unwrap();
        let result = handle(&slots, None).await.unwrap();
        assert_eq!(result["data"][0]["version"], 2);
        assert!(!result.to_string().contains("local-marker"));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&slots[0].key_file)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        slots[0].origin = "https://other.invalid".into();
        assert!(read(&slots[0]).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
