use chrono::{DateTime, Utc};
use quick_xml::Reader;
use quick_xml::escape::resolve_predefined_entity;
use quick_xml::events::Event;
use vantage_core::{Result, error};

/// One object as the store reports it. `content_type` is `None` in a
/// listing, which doesn't carry it.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectMeta {
    pub key: String,
    pub size: u64,
    pub content_type: Option<String>,
    pub etag: String,
    pub modified: DateTime<Utc>,
}

/// One page of a listing. `next` is the store's continuation token,
/// `None` on the last page.
#[derive(Clone, Debug)]
pub struct ListPage {
    pub objects: Vec<ObjectMeta>,
    pub next: Option<String>,
}

#[derive(Default)]
struct Partial {
    key: Option<String>,
    size: Option<String>,
    etag: Option<String>,
    modified: Option<String>,
}

/// Parses a ListObjectsV2 response body.
pub fn parse_list(xml: &str) -> Result<ListPage> {
    let mut reader = Reader::from_str(xml);
    let mut path: Vec<String> = Vec::new();
    let mut text = String::new();
    let mut objects = Vec::new();
    let mut current: Option<Partial> = None;
    let mut truncated = false;
    let mut next = None;

    loop {
        let event = reader
            .read_event()
            .map_err(|e| error!("Object listing is not valid XML", detail = e))?;
        match event {
            Event::Start(e) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).into_owned();
                if name == "Contents" && path.len() == 1 {
                    current = Some(Partial::default());
                }
                path.push(name);
                text.clear();
            }
            Event::Text(t) => {
                let s = t
                    .decode()
                    .map_err(|e| error!("Object listing text is not UTF-8", detail = e))?;
                text.push_str(&s);
            }
            Event::GeneralRef(r) => match r
                .resolve_char_ref()
                .map_err(|e| error!("Object listing has a bad character reference", detail = e))?
            {
                Some(c) => text.push(c),
                None => {
                    let name = r
                        .decode()
                        .map_err(|e| error!("Object listing text is not UTF-8", detail = e))?;
                    let s = resolve_predefined_entity(&name).ok_or_else(|| {
                        error!("Unknown XML entity in object listing", entity = name)
                    })?;
                    text.push_str(s);
                }
            },
            Event::CData(t) => text.push_str(&String::from_utf8_lossy(t.as_ref())),
            Event::End(_) => {
                let name = path.pop().unwrap_or_default();
                let value = std::mem::take(&mut text);
                match (path.len(), name.as_str()) {
                    (1, "IsTruncated") => truncated = value.trim() == "true",
                    (1, "NextContinuationToken") => next = Some(value),
                    (1, "Contents") => {
                        if let Some(p) = current.take() {
                            objects.push(finish(p)?);
                        }
                    }
                    (2, field) => {
                        if let Some(p) = current.as_mut() {
                            match field {
                                "Key" => p.key = Some(value),
                                "Size" => p.size = Some(value),
                                "ETag" => p.etag = Some(value),
                                "LastModified" => p.modified = Some(value),
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    if truncated && next.is_none() {
        return Err(error!(
            "Object listing is truncated but has no continuation token"
        ));
    }
    Ok(ListPage {
        objects,
        next: if truncated { next } else { None },
    })
}

fn finish(p: Partial) -> Result<ObjectMeta> {
    let key = p
        .key
        .ok_or_else(|| error!("Object listing entry has no Key"))?;
    let size = p
        .size
        .as_deref()
        .unwrap_or("")
        .trim()
        .parse()
        .map_err(|_| error!("Object listing entry has no valid Size", key = key))?;
    let modified = p
        .modified
        .as_deref()
        .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
        .ok_or_else(|| error!("Object listing entry has no valid LastModified", key = key))?
        .with_timezone(&Utc);
    Ok(ObjectMeta {
        etag: unquote(p.etag.as_deref().unwrap_or("")),
        key,
        size,
        content_type: None,
        modified,
    })
}

/// ETags arrive quoted; the quotes are not part of the value.
pub(crate) fn unquote(etag: &str) -> String {
    etag.trim().trim_matches('"').to_string()
}
