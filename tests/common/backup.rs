// SPDX-License-Identifier: BUSL-1.1

//! Backup zips for restore tests: edit a part, and restore with the storage rows confirmed.
use serde_json::{json, Value};

/// `zip` with `edit` applied to the named parts and the manifest hashes made
/// again: a backup that Phase A accepts.
pub fn edited_backup(zip: &[u8], edit: impl Fn(&str, Vec<u8>) -> Vec<u8>) -> Vec<u8> {
    rebuilt_backup(zip, |name, bytes| Some(edit(name, bytes)))
}

/// `zip` without the part `drop` (and its manifest entry).
pub fn backup_without(zip: &[u8], drop: &str) -> Vec<u8> {
    rebuilt_backup(zip, |name, bytes| (name != drop).then_some(bytes))
}

fn rebuilt_backup(zip: &[u8], edit: impl Fn(&str, Vec<u8>) -> Option<Vec<u8>>) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Write};
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip.to_vec())).unwrap();
    let mut parts = Vec::new();
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).unwrap();
        let name = f.name().unwrap().to_string();
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes).unwrap();
        if let Some(bytes) = edit(&name, bytes) {
            parts.push((name, bytes));
        }
    }
    let hashes: std::collections::BTreeMap<String, String> = parts
        .iter()
        .map(|(n, b)| (n.clone(), hex::encode(Sha256::digest(b))))
        .collect();
    let mut out = Vec::new();
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(&mut out));
    let opts = zip::write::SimpleFileOptions::default();
    for (name, bytes) in parts {
        let bytes = if name == "manifest.json" {
            let mut m: Value = serde_json::from_slice(&bytes).unwrap();
            let files = m["files"].as_array_mut().unwrap();
            files.retain(|e| hashes.contains_key(e["name"].as_str().unwrap()));
            for entry in files {
                let n = entry["name"].as_str().unwrap().to_string();
                entry["sha256"] = json!(hashes[&n]);
            }
            serde_json::to_vec(&m).unwrap()
        } else {
            bytes
        };
        writer.start_file(name, opts).unwrap();
        writer.write_all(&bytes).unwrap();
    }
    writer.finish().unwrap();
    out
}

/// POST `zip` to `url` (a `/_/api/admin/backup` URL); a 422 that lists storage rows is
/// sent again with its `storage_confirm_all`, as the GUI does after the ticks.
pub async fn restore_confirmed(
    client: &reqwest::Client,
    url: &str,
    zip: impl Into<Vec<u8>>,
) -> reqwest::Response {
    let zip = zip.into();
    let send = |confirm: Option<String>| {
        let mut req = client
            .post(url)
            .header("content-type", "application/zip")
            .body(zip.clone());
        if let Some(all) = confirm {
            req = req.header("x-dgp-confirm-storage-change", all);
        }
        req.send()
    };
    let resp = send(None).await.unwrap();
    if resp.status() != reqwest::StatusCode::UNPROCESSABLE_ENTITY {
        return resp;
    }
    let body: Value = resp.json().await.unwrap();
    let all = body["storage_confirm_all"]
        .as_str()
        .unwrap_or_else(|| panic!("a 422 restore without storage rows: {body}"))
        .to_string();
    send(Some(all)).await.unwrap()
}
