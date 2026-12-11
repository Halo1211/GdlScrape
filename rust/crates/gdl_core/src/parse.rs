use crate::{DownloadJob, is_gallery_dl_invocation, split_command, strip_gallery_dl_invocation};

pub fn parse_url_meta(url: &str) -> (String, String) {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return ("-".into(), "-".into());
    }
    let after = match url.find("://") {
        Some(i) => &url[i + 3..],
        None => return ("-".into(), "-".into()),
    };
    let host = after
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let host = host.trim_end_matches('.');
    if host.is_empty() {
        return ("-".into(), "-".into());
    }
    let path = after
        .find('/')
        .map_or("", |i| after[i..].split(['?', '#']).next().unwrap_or(""));
    let normalized = host.strip_prefix("www.").unwrap_or(host);
    let service = if ["x.com", "twitter.com"]
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
    {
        "twitter"
    } else if host == "reddit.com" || host.ends_with(".reddit.com") {
        "reddit"
    } else if host == "pixiv.net" || host.ends_with(".pixiv.net") {
        "pixiv"
    } else if host == "instagram.com" || host.ends_with(".instagram.com") {
        "instagram"
    } else if host == "deviantart.com" || host.ends_with(".deviantart.com") {
        "deviantart"
    } else {
        normalized.split('.').next().unwrap_or("-")
    };
    let ident = path
        .split('/')
        .rfind(|s| s.len() >= 3 && s.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or("-");
    (service.into(), ident.into())
}
pub fn extract_destination(tokens: &[String]) -> String {
    let mut found = None;
    let mut i = 0;
    while i < tokens.len() {
        let t = &tokens[i];
        if t == "--" {
            break;
        }
        if ["-d", "--destination", "-D", "--directory"].contains(&t.as_str())
            && i + 1 < tokens.len()
        {
            found = Some(tokens[i + 1].clone());
            i += 2;
            continue;
        }
        for prefix in ["--destination=", "--directory=", "-d=", "-D="] {
            if let Some(v) = t.strip_prefix(prefix) {
                found = Some(v.to_owned());
            }
        }
        if let Some(v) = t.strip_prefix("-D").filter(|v| !v.is_empty()) {
            found = Some(v.into());
        } else if let Some(v) = t.strip_prefix("-d").filter(|v| !v.is_empty()) {
            found = Some(v.into());
        }
        i += 1;
    }
    found.unwrap_or_else(|| "-".into())
}
pub fn parse_line(line: &str, tag: &str, notes: &str) -> Option<DownloadJob> {
    let text = line.trim();
    if text.is_empty() || text.starts_with('#') {
        return None;
    }
    let tokens = split_command(text);
    if tokens.is_empty() {
        return None;
    }
    let command = is_gallery_dl_invocation(&tokens);
    let args = if command {
        strip_gallery_dl_invocation(&tokens)
    } else {
        tokens.clone()
    };
    let url = args
        .iter()
        .find(|s| {
            s.starts_with("http://")
                || s.starts_with("https://")
                || s.contains(':') && !s.starts_with('-')
        })
        .cloned()
        .unwrap_or_else(|| text.to_owned());
    if command && url == text && args.iter().all(|a| a.starts_with('-')) {
        return None;
    }
    let (service, ident) = parse_url_meta(&url);
    let dest = extract_destination(&args);
    let mut job = DownloadJob::new(text, command, url);
    job.service = service;
    job.ident = ident;
    job.dest = dest;
    job.tag = tag.into();
    job.notes = notes.into();
    Some(job)
}
pub fn parse_text_database(text: &str) -> Result<Vec<DownloadJob>, String> {
    const MAX: usize = 20_000;
    let mut jobs = Vec::new();
    let (mut tag, mut notes) = (String::new(), String::new());
    for (i, line) in text.lines().enumerate() {
        if i >= MAX * 4 {
            return Err("Queue source exceeds safety limit.".into());
        }
        if line.len() > 64 * 1024 {
            return Err("One queue row exceeds safety limit.".into());
        }
        let row = line.trim();
        if row.is_empty() {
            continue;
        }
        if let Some(n) = row.strip_prefix("#@notes ") {
            notes = n.trim().into();
            continue;
        }
        if row.starts_with('#') {
            tag = row.trim_start_matches('#').trim().into();
            notes.clear();
            continue;
        }
        if let Some(job) = parse_line(row, &tag, &notes) {
            jobs.push(job);
            if jobs.len() > MAX {
                return Err("Queue exceeds safety limit.".into());
            }
        }
        notes.clear();
    }
    Ok(jobs)
}
pub fn find_exact_duplicate_groups(jobs: &[DownloadJob]) -> Vec<Vec<usize>> {
    let mut groups: Vec<(String, String, String, Vec<usize>)> = Vec::new();
    for (i, j) in jobs.iter().enumerate() {
        let key = (j.raw.clone(), j.tag.clone(), j.notes.clone());
        if let Some(g) = groups.iter_mut().find(|g| {
            (g.0.as_str(), g.1.as_str(), g.2.as_str())
                == (key.0.as_str(), key.1.as_str(), key.2.as_str())
        }) {
            g.3.push(i);
        } else {
            groups.push((key.0, key.1, key.2, vec![i]));
        }
    }
    groups
        .into_iter()
        .filter_map(|g| (g.3.len() > 1).then_some(g.3))
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn detects_domain_alias_and_id() {
        assert_eq!(
            parse_url_meta("https://mobile.twitter.com/a/status/123456"),
            ("twitter".into(), "123456".into())
        );
    }
    #[test]
    fn parses_tagged_queue() {
        let j =
            parse_text_database("# Project\n#@notes keep\nhttps://example.com/a").expect("parse");
        assert_eq!(j[0].tag, "Project");
        assert_eq!(j[0].notes, "keep");
    }
    #[test]
    fn destination_is_extracted() {
        assert_eq!(
            extract_destination(&split_command("gallery-dl -d 'My Dir' url")),
            "My Dir"
        );
    }
}
