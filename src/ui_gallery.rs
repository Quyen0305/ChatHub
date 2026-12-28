use chat_hub::secure;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
};

const MAX_BYTES: usize = 768 * 1024;
const MAX_CONVERSATIONS: usize = 64;

pub fn cache_path(root: &Path, platform: &str, account: &str, thread: &str) -> Option<PathBuf> {
    let valid = |id: &str| {
        !id.is_empty()
            && id.len() <= 80
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    (matches!(platform, "messenger" | "zalo") && valid(account) && valid(thread)).then(|| {
        root.join("gallery-v1")
            .join(format!("{platform}.{account}.{thread}.cache"))
    })
}

pub fn read(path: &Path) -> Vec<Value> {
    if !path
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES as u64)
    {
        return Vec::new();
    }
    secure::load(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn cached_url(value: &Value) -> &str {
    let url = value.as_str().unwrap_or("");
    if (url.starts_with("https://") && url.len() <= 8192)
        || (url.starts_with("data:image/jpeg;base64,") && url.len() <= 17_000)
    {
        url
    } else {
        ""
    }
}

pub fn merge(path: &Path, updates: &[Value]) -> io::Result<()> {
    if updates.is_empty() {
        return Ok(());
    }
    let mut messages = HashMap::new();
    for item in read(path) {
        if let Some(id) = item["id"].as_str() {
            messages.insert(id.to_owned(), item);
        }
    }
    let mut changed = false;
    for item in updates {
        let Some(id) = item["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 200)
        else {
            continue;
        };
        let old = messages.get(id);
        let recalled = item["recalled"] == true;
        if old.is_some_and(|m| m["recalled"] == true) {
            continue;
        }
        let attachments: Vec<_> = item["attachments"]
            .as_array()
            .into_iter()
            .flatten()
            .take(12)
            .map(|a| {
                let previous = old
                    .and_then(|row| row["attachments"].as_array())
                    .and_then(|rows| {
                        rows.iter()
                            .find(|x| x["index"] == a["index"] && x["kind"] == a["kind"])
                    });
                let url = |field| {
                    let current = cached_url(&a[field]);
                    if current.is_empty() {
                        previous.map(|a| cached_url(&a[field])).unwrap_or("")
                    } else {
                        current
                    }
                };
                json!({"index": a["index"], "kind": a["kind"], "url": url("url"),
                    "preview_url": url("preview_url"),
                    "name": a["name"].as_str().unwrap_or("").chars().take(250).collect::<String>()})
            })
            .collect();
        let next = json!({"id":id, "timestamp":item["timestamp"], "recalled":recalled,
            "text":if recalled { String::new() } else {item["text"].as_str().unwrap_or("").chars().take(4000).collect()},
            "attachments":if recalled { Vec::new() } else { attachments }});
        if old != Some(&next) {
            messages.insert(id.to_owned(), next);
            changed = true;
        }
    }
    if !changed {
        return Ok(());
    }
    let mut messages: Vec<_> = messages.into_values().collect();
    messages.sort_unstable_by(|a, b| {
        b["timestamp"]
            .as_i64()
            .cmp(&a["timestamp"].as_i64())
            .then_with(|| b["id"].as_str().cmp(&a["id"].as_str()))
    });
    let mut data = vec![b'['];
    for item in messages.iter().take(2500) {
        let entry = serde_json::to_vec(item)?;
        if data.len() + entry.len() > MAX_BYTES - 4096 {
            continue;
        }
        if data.len() > 1 {
            data.push(b',');
        }
        data.extend(entry);
    }
    data.push(b']');
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("Gallery cache path has no parent"))?;
    fs::create_dir_all(dir)?;
    secure::save_limited(path, &data, MAX_BYTES)?;
    let mut files: Vec<_> = fs::read_dir(dir)?
        .flatten()
        .filter_map(|entry| {
            let file = entry.path();
            if file == path || file.extension().and_then(|s| s.to_str()) != Some("cache") {
                return None;
            }
            Some((entry.metadata().ok()?.modified().ok()?, file))
        })
        .collect();
    if files.len() >= MAX_CONVERSATIONS {
        files.sort_unstable();
        let excess = files.len() + 1 - MAX_CONVERSATIONS;
        for (_, file) in files.into_iter().take(excess) {
            let _ = fs::remove_file(file);
        }
    }
    Ok(())
}

pub fn clear_platform(root: &Path, platform: &str) -> io::Result<()> {
    let entries = match fs::read_dir(root.join("gallery-v1")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let prefix = format!("{platform}.");
    for entry in entries {
        let entry = entry?;
        if entry
            .file_name()
            .to_str()
            .is_some_and(|s| s.starts_with(&prefix) && s.ends_with(".cache"))
        {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_gallery_keeps_stable_previews_and_drops_recalled_rows_per_platform() {
        let root = std::env::temp_dir().join(secure::random_token_hex(12).unwrap());
        let path = cache_path(&root, "messenger", "1", "42").unwrap();
        let other = cache_path(&root, "zalo", "1", "42").unwrap();
        let thumb = "data:image/jpeg;base64,/9j/2Q==";
        let photo = json!({"id":"p","timestamp":10,"attachments":[{"kind":"image","index":0,
            "url":"http://127.0.0.1:12345/private-token","preview_url":thumb}]});
        let file = json!({"id":"f","timestamp":20,"attachments":[{"kind":"file","index":0,
            "url":"https://example.test/file","name":"document.pdf"}]});
        merge(&path, &[photo.clone(), file.clone()]).unwrap();
        merge(&other, &[file]).unwrap();
        let cached = read(&path);
        assert_eq!(cached[0]["id"], "f");
        assert_eq!(cached[1]["attachments"][0]["url"], "");
        assert_eq!(cached[1]["attachments"][0]["preview_url"], thumb);
        assert!(!String::from_utf8_lossy(&fs::read(&path).unwrap()).contains(thumb));
        merge(&path, &[json!({"id":"p","recalled":true,"timestamp":10})]).unwrap();
        merge(&path, &[photo]).unwrap();
        assert_eq!(read(&path)[1]["recalled"], true);
        assert_eq!(read(&path)[1]["attachments"], json!([]));
        assert!(cache_path(&root, "messenger", "1", "../42").is_none());
        clear_platform(&root, "messenger").unwrap();
        assert!(read(&path).is_empty());
        assert_eq!(read(&other).len(), 1);
        fs::remove_dir_all(root).unwrap();
    }
}
