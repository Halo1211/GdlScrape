use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadJob {
    pub raw: String,
    pub is_command: bool,
    pub url: String,
    pub service: String,
    pub ident: String,
    pub dest: String,
    pub tag: String,
    pub notes: String,
    pub enabled: bool,
}

impl DownloadJob {
    pub fn new(raw: impl Into<String>, is_command: bool, url: impl Into<String>) -> Self {
        Self {
            raw: raw.into(),
            is_command,
            url: url.into(),
            service: "-".into(),
            ident: "-".into(),
            dest: "-".into(),
            tag: String::new(),
            notes: String::new(),
            enabled: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct JobResult {
    pub idx: usize,
    pub status: String,
    pub rc: Option<i32>,
    pub downloaded: usize,
    pub skipped: usize,
    pub errors: usize,
    pub warnings: usize,
    pub message: String,
    pub started_at: f64,
    pub finished_at: f64,
}

impl JobResult {
    pub fn new(idx: usize, status: impl Into<String>) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64());
        Self {
            idx,
            status: status.into(),
            rc: None,
            downloaded: 0,
            skipped: 0,
            errors: 0,
            warnings: 0,
            message: String::new(),
            started_at: now,
            finished_at: now,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn job_defaults_match_python() {
        let job = DownloadJob::new("url", false, "url");
        assert_eq!(job.dest, "-");
        assert!(job.enabled);
    }
    #[test]
    fn result_defaults_match_python() {
        let result = JobResult::new(2, "done");
        assert_eq!(result.idx, 2);
        assert_eq!(result.rc, None);
    }
}
