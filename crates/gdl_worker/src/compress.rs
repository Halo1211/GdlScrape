//! Post-processing ported from `DownloadWorker.maybe_compress`.
//!
//! PNG -> WebP conversion (quality 90, through a private sibling temp file
//! plus atomic replace so a failed save never leaves a partial `.webp`),
//! ZIP archives written through the same temp-file discipline, and the
//! external `7z` path (including the cbz/cb7/cbr type mapping, the
//! linked-tree rejection before spawning, and interruption handling).
//! Post-processing requires an explicit per-job destination: the worker's
//! shared fallback output must never be rewritten concurrently.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use gdl_core::{
    DownloadJob, copy_until_cancelled, is_link_or_reparse, iter_tree_entries, safe_expand_path,
};

use crate::download::WorkerInner;
use crate::process::{
    ChildHolder, spawn_child, spawn_pipe_collector, wait_for_child_or_stop, which_command,
};

/// Reserve a private, collision-resistant sibling path for atomic output,
/// mirroring `tempfile.mkstemp(prefix=".{name}.", suffix=".tmp")`: the file
/// is created empty with owner-only permissions (0600 on POSIX) so no other
/// local user can pre-create or read it.
pub fn secure_temporary_path(target: &Path) -> io::Result<PathBuf> {
    use std::fs::OpenOptions;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty());
    let directory = parent.map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let name = target
        .file_name()
        .map_or_else(|| "file".to_owned(), |n| n.to_string_lossy().into_owned());
    for _ in 0..128 {
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let candidate = directory.join(format!(".{name}.{}.{serial}.tmp", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&candidate) {
            Ok(_) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not reserve temporary file",
    ))
}

/// `Path.resolve()` approximation for identity comparisons: canonicalize
/// when possible, otherwise absolutize against the current directory.
fn resolved_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = fs::canonicalize(path) {
        return strip_windows_prefix(canonical);
    }
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
    }
}

fn strip_windows_prefix(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

fn zip_entry_name(relative: &Path) -> String {
    let name = relative.to_string_lossy().into_owned();
    if cfg!(windows) {
        name.replace('\\', "/")
    } else {
        name
    }
}

fn remove_quietly(path: &Path) {
    let _ = fs::remove_file(path);
}

/// Decode one PNG and re-encode it as WebP into `temp`.
///
/// Encode lossy WebP at the same quality as the Pillow implementation.
fn convert_png_to_webp(png: &Path, temp: &Path) -> Result<(), String> {
    // libwebp rejects each side above 16383; the checked encoder would
    // otherwise panic the worker thread and wedge the whole run.
    const WEBP_MAX_DIMENSION: u32 = 16_383;
    let decoded = image::open(png).map_err(|error| error.to_string())?;
    let rgba = decoded.to_rgba8();
    let (width, height) = (rgba.width(), rgba.height());
    if width > WEBP_MAX_DIMENSION || height > WEBP_MAX_DIMENSION {
        return Err(format!(
            "image is too large for WebP ({width}x{height}; max {WEBP_MAX_DIMENSION} per side)"
        ));
    }
    let encoded = webp::Encoder::from_rgba(rgba.as_raw(), width, height)
        .encode_simple(false, 90.0)
        .map_err(|error| format!("WebP encode failed: {error:?}"))?;
    fs::write(temp, &*encoded).map_err(|error| error.to_string())
}

impl WorkerInner {
    /// `maybe_compress`: PNG->WebP conversion and/or archive creation for
    /// one finished job. Returns the human-readable outcome appended to
    /// the job's `[post]` log line, `""` when nothing was requested.
    pub fn maybe_compress(&self, job: &DownloadJob) -> String {
        if !self.compress_enabled && !self.convert_png_webp {
            return String::new();
        }
        if self.postprocessing_interrupted() {
            return "post-processing stopped".to_owned();
        }
        // The fallback output is shared by every worker: recursive
        // conversion/compression there would race, so post-processing
        // requires a per-job destination.
        if job.dest.is_empty() || job.dest == "-" {
            return "post-processing skipped: set an explicit per-job destination to avoid shared-output races"
                .to_owned();
        }
        let target = &job.dest;
        if target.is_empty() {
            return "post-processing skipped: destination unknown".to_owned();
        }
        let folder = safe_expand_path(target);
        if !folder.exists() || !folder.is_dir() {
            return format!(
                "compression skipped: folder not found: {}",
                folder.display()
            );
        }

        let mut conversion_errors: Vec<String> = Vec::new();
        if self.convert_png_webp {
            match self.convert_tree_to_webp(&folder) {
                Ok(errors) => conversion_errors = errors,
                Err(exc) => {
                    // Import error or folder-level failure (e.g. a linked
                    // destination root rejected by the tree walker).
                    self.log_text(format!("[post] PNG to WebP skipped: {exc}"));
                    conversion_errors.push(format!("conversion failed: {exc}"));
                }
            }
        }

        if !self.compress_enabled {
            return conversion_errors.join("; ");
        }
        if self.postprocessing_interrupted() {
            return "post-processing stopped".to_owned();
        }

        let fmt = self.compress_format.to_lowercase();
        if fmt == "zip" {
            return self.compress_zip(&folder, &conversion_errors);
        }
        self.compress_with_7z(&folder, &fmt, &conversion_errors)
    }

    fn convert_tree_to_webp(&self, folder: &Path) -> Result<Vec<String>, String> {
        let mut converted = 0_usize;
        let mut failed = 0_usize;
        let mut skipped_existing = 0_usize;
        let entries = iter_tree_entries(folder)?;
        for entry in entries {
            if self.postprocessing_interrupted() {
                self.log_text("[post] PNG to WebP stopped");
                break;
            }
            let (png, metadata) = entry?;
            let is_png = png
                .extension()
                .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("png"));
            if is_link_or_reparse(&metadata) || !metadata.is_file() || !is_png {
                continue;
            }
            let webp = png.with_extension("webp");
            // Retries/shared destinations hit the same folder repeatedly;
            // never redo finished conversions.
            if webp.exists() {
                skipped_existing += 1;
                continue;
            }
            let mut temporary: Option<PathBuf> = None;
            let outcome: Result<(), String> = (|| {
                // Per-file guard: one corrupt PNG must not abort the whole
                // pass, and a failed save must not leave a partial .webp.
                let temp = secure_temporary_path(&webp).map_err(|e| e.to_string())?;
                temporary = Some(temp.clone());
                convert_png_to_webp(&png, &temp)?;
                if self.postprocessing_interrupted() {
                    return Err(String::new());
                }
                fs::rename(&temp, &webp).map_err(|e| e.to_string())?;
                temporary = None;
                Ok(())
            })();
            match outcome {
                Ok(()) => converted += 1,
                Err(exc) if exc.is_empty() => {
                    // Interrupted after encoding: Python removes the temp
                    // and breaks out of the loop.
                    if let Some(temp) = &temporary {
                        remove_quietly(temp);
                    }
                    break;
                }
                Err(exc) => {
                    failed += 1;
                    if let Some(temp) = &temporary {
                        remove_quietly(temp);
                    }
                    let name = png.file_name().map_or("", |n| n.to_str().unwrap_or(""));
                    self.log_text(format!("[post] PNG to WebP failed for {name}: {exc}"));
                }
            }
        }
        if converted > 0 || failed > 0 || skipped_existing > 0 {
            self.log_text(format!(
                "[post] PNG to WebP: converted {converted}, failed {failed}, already done {skipped_existing}"
            ));
        }
        let mut errors = Vec::new();
        if failed > 0 {
            errors.push(format!(
                "conversion failed: {failed} PNG file(s) could not be converted"
            ));
        }
        Ok(errors)
    }

    fn compress_zip(&self, folder: &Path, conversion_errors: &[String]) -> String {
        // Full folder name as archive base: `with_suffix` would corrupt
        // dotted names ("Creator.v2" -> "Creator.zip" instead of
        // "Creator.v2.zip").
        let parent = folder
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let folder_name = folder.file_name().map_or_else(
            || "archive".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        let archive = parent.join(format!("{folder_name}.zip"));
        let mut temporary: Option<PathBuf> = None;
        let outcome: Result<(), String> = (|| {
            let temp = secure_temporary_path(&archive).map_err(|e| e.to_string())?;
            temporary = Some(temp.clone());
            let file = File::create(&temp).map_err(|e| e.to_string())?;
            let mut writer = zip::ZipWriter::new(file);
            let archive_resolved = resolved_path(&archive);
            let temp_resolved = resolved_path(&temp);
            for entry in iter_tree_entries(folder)? {
                if self.postprocessing_interrupted() {
                    return Err("post-processing stopped".to_owned());
                }
                let (file_path, metadata) = entry?;
                // Never include the archive being written, and never
                // follow links/junctions out of the destination.
                if !is_link_or_reparse(&metadata)
                    && metadata.is_file()
                    && resolved_path(&file_path) != archive_resolved
                    && resolved_path(&file_path) != temp_resolved
                {
                    let relative = file_path
                        .strip_prefix(&parent)
                        .unwrap_or(file_path.as_path());
                    // ZIP64 only when this entry can exceed 4 GiB; zip
                    // otherwise aborts with "Large file option has not
                    // been set" mid-archive.
                    let options = zip::write::SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated)
                        .large_file(metadata.len() >= u64::from(u32::MAX));
                    writer
                        .start_file(zip_entry_name(relative), options)
                        .map_err(|e| e.to_string())?;
                    let source = File::open(&file_path).map_err(|e| e.to_string())?;
                    copy_until_cancelled(source, &mut writer, || self.postprocessing_interrupted())
                        .map_err(|error| error.to_string())?;
                }
            }
            if self.postprocessing_interrupted() {
                return Err("post-processing stopped".to_owned());
            }
            writer.finish().map_err(|e| e.to_string())?;
            if self.postprocessing_interrupted() {
                return Err("post-processing stopped".to_owned());
            }
            fs::rename(&temp, &archive).map_err(|e| e.to_string())?;
            temporary = None;
            Ok(())
        })();
        match outcome {
            Ok(()) => {
                let mut parts: Vec<String> = conversion_errors.to_vec();
                parts.push(format!("compressed: {}", archive.display()));
                parts.join("; ")
            }
            Err(exc) => {
                if let Some(temp) = &temporary {
                    remove_quietly(temp);
                }
                if self.postprocessing_interrupted() {
                    return "post-processing stopped".to_owned();
                }
                let mut parts: Vec<String> = conversion_errors.to_vec();
                parts.push(format!("compression failed: {exc}"));
                parts.join("; ")
            }
        }
    }

    fn compress_with_7z(&self, folder: &Path, fmt: &str, conversion_errors: &[String]) -> String {
        let Some(sevenz) =
            (which_command("7z").or_else(|| which_command("7za"))).or_else(|| which_command("7zz"))
        else {
            let mut parts: Vec<String> = conversion_errors.to_vec();
            parts.push("compression failed: 7z/7za/7zz not found".to_owned());
            return parts.join("; ");
        };
        // Comic-book formats are ordinary archives with a renamed
        // extension; map to the real 7-Zip type but keep the .cb* name.
        let archive_type = match fmt {
            "cbz" | "cbr" => "zip",
            "cb7" => "7z",
            other => other,
        };
        // Build from parent + file name, like the ZIP branch: `display()`
        // keeps a trailing separator, which would put `Media/.7z` inside
        // the folder being archived instead of `Media.7z` beside it.
        let parent = folder
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let folder_name = folder.file_name().map_or_else(
            || "archive".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let archive_path = parent.join(format!("{folder_name}.{fmt}"));
        let mut temporary: Option<PathBuf> = None;

        // A dedicated outcome keeps the Python control flow: the linked
        // tree check can return "post-processing stopped" directly.
        enum Flow {
            Done(String),
        }
        let flow: Result<Flow, String> = (|| {
            // The external archiver controls recursion itself: reject
            // linked trees before spawning, since it may follow junctions.
            let entries = iter_tree_entries(folder)?;
            for entry in entries {
                if self.postprocessing_interrupted() {
                    return Ok(Flow::Done("post-processing stopped".to_owned()));
                }
                let (_file, metadata) = entry?;
                if is_link_or_reparse(&metadata) {
                    return Err(
                        "destination contains links or reparse points; use ZIP to skip them"
                            .to_owned(),
                    );
                }
            }
            // Reserve a private random name, then remove the placeholder:
            // 7-Zip expects to create the archive itself.
            let temp = secure_temporary_path(&archive_path).map_err(|e| e.to_string())?;
            temporary = Some(temp.clone());
            remove_quietly(&temp);
            let argv: Vec<String> = vec![
                sevenz.to_string_lossy().into_owned(),
                "a".to_owned(),
                format!("-t{archive_type}"),
                temp.to_string_lossy().into_owned(),
                folder.to_string_lossy().into_owned(),
            ];
            let env: Vec<(std::ffi::OsString, std::ffi::OsString)> = Vec::new();
            let child = spawn_child(&argv, &env).map_err(|e| e.to_string())?;
            let holder = Arc::new(ChildHolder::new(child));
            self.set_current_child(Some(Arc::clone(&holder)));
            let (stdout_text, stderr_text) = self.communicate_7z(&holder);
            // `communicate` semantics: the exit status is only final once
            // the archiver has actually exited, not merely closed its pipes.
            let rc = wait_for_child_or_stop(&holder, || self.postprocessing_interrupted())
                .map_or(-1, crate::process::normalize_exit_status);
            if self.postprocessing_interrupted() {
                return Ok(Flow::Done("post-processing stopped".to_owned()));
            }
            if rc == 0 {
                fs::rename(&temp, &archive_path).map_err(|e| e.to_string())?;
                temporary = None;
                let mut parts: Vec<String> = conversion_errors.to_vec();
                parts.push(format!("compressed: {}", archive_path.display()));
                return Ok(Flow::Done(parts.join("; ")));
            }
            remove_quietly(&temp);
            let tail_source = if stderr_text.is_empty() {
                stdout_text.as_str()
            } else {
                stderr_text.as_str()
            };
            let tail: String = tail_source
                .chars()
                .rev()
                .take(300)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let mut parts: Vec<String> = conversion_errors.to_vec();
            parts.push(format!("compression failed rc={rc}: {tail}"));
            Ok(Flow::Done(parts.join("; ")))
        })();

        let result = match flow {
            Ok(Flow::Done(text)) => text,
            Err(exc) => {
                let mut parts: Vec<String> = conversion_errors.to_vec();
                parts.push(format!("compression failed: {exc}"));
                parts.join("; ")
            }
        };
        if let Some(temp) = &temporary {
            remove_quietly(temp);
        }
        result
    }

    /// `Popen.communicate(timeout=0.25)` loop: collect both pipes while
    /// polling interruption and terminating the archiver when needed.
    fn communicate_7z(&self, holder: &Arc<ChildHolder>) -> (String, String) {
        let (sender, receiver) = mpsc::channel::<(bool, Vec<u8>)>();
        if let Some(stdout) = holder.take_stdout() {
            spawn_pipe_collector(stdout, true, sender.clone());
        }
        if let Some(stderr) = holder.take_stderr() {
            spawn_pipe_collector(stderr, false, sender.clone());
        }
        drop(sender);
        let mut stdout_buf: Vec<u8> = Vec::new();
        let mut stderr_buf: Vec<u8> = Vec::new();
        let mut finished = 0_usize;
        while finished < 2 && !self.postprocessing_interrupted() {
            match receiver.recv_timeout(Duration::from_millis(250)) {
                Ok((true, data)) => {
                    stdout_buf = data;
                    finished += 1;
                }
                Ok((false, data)) => {
                    stderr_buf = data;
                    finished += 1;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if holder.try_wait().is_some() {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        (
            String::from_utf8_lossy(&stdout_buf).into_owned(),
            String::from_utf8_lossy(&stderr_buf).into_owned(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::test_helpers;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "gdl-worker-compress-{}-{label}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn write_png(path: &Path) {
        use image::ImageEncoder as _;
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([200_u8, 30, 40, 255]));
        let file = File::create(path).expect("create png");
        image::codecs::png::PngEncoder::new(file)
            .write_image(image.as_raw(), 2, 2, image::ExtendedColorType::Rgba8)
            .expect("encode png");
    }

    #[test]
    fn png_conversion_uses_lossy_quality_ninety_webp() {
        use image::ImageEncoder as _;
        let dir = temp_dir("webp-q90");
        let png = dir.join("noise.png");
        let webp = dir.join("noise.webp");
        let rgba = image::RgbaImage::from_fn(64, 64, |x, y| {
            let value = x.wrapping_mul(73).wrapping_add(y.wrapping_mul(151));
            image::Rgba([
                (value.wrapping_mul(37) & 0xff) as u8,
                (value.wrapping_mul(91) & 0xff) as u8,
                (value.wrapping_mul(173) & 0xff) as u8,
                255,
            ])
        });
        let file = File::create(&png).expect("png file");
        image::codecs::png::PngEncoder::new(file)
            .write_image(rgba.as_raw(), 64, 64, image::ExtendedColorType::Rgba8)
            .expect("png encoding");
        convert_png_to_webp(&png, &webp).expect("webp q90");
        assert!(
            fs::metadata(&webp).expect("webp metadata").len()
                < fs::metadata(&png).expect("png metadata").len()
        );
        let decoded = image::open(&webp).expect("decode webp").to_rgba8();
        assert_ne!(decoded.as_raw(), rgba.as_raw(), "quality 90 is lossy");
        let _ = fs::remove_dir_all(dir);
    }

    fn job_with_dest(dest: &Path) -> DownloadJob {
        let mut job = DownloadJob::new(
            "gallery-dl https://example.com/a",
            true,
            "https://example.com/a",
        );
        job.dest = dest.to_string_lossy().into_owned();
        job
    }

    #[test]
    fn secure_temporary_paths_do_not_collide() {
        let dir = temp_dir("secure-temp");
        let target = dir.join("archive.zip");
        let first = secure_temporary_path(&target).expect("first");
        let second = secure_temporary_path(&target).expect("second");
        assert_ne!(first, second);
        assert_eq!(first.parent(), Some(dir.as_path()));
        assert!(first.exists() && second.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&first).expect("metadata").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn disabled_postprocessing_returns_empty() {
        let (worker, _receiver) = test_helpers::make_worker(|_| {});
        let job = job_with_dest(Path::new("somewhere"));
        assert_eq!(worker.maybe_compress(&job), "");
    }

    #[test]
    fn shared_fallback_destination_is_skipped() {
        let (worker, _receiver) = test_helpers::make_worker(|c| {
            c.compress_enabled = true;
            c.convert_webp = true;
        });
        let mut job = DownloadJob::new("https://example.com/a", false, "https://example.com/a");
        job.dest = "-".to_owned();
        assert!(
            worker
                .maybe_compress(&job)
                .contains("explicit per-job destination")
        );
    }

    #[test]
    fn missing_folder_is_reported() {
        let dir = temp_dir("missing");
        let (worker, _receiver) = test_helpers::make_worker(|c| c.compress_enabled = true);
        let missing = dir.join("nope");
        let result = worker.maybe_compress(&job_with_dest(&missing));
        assert!(result.contains("folder not found"), "{result}");
    }

    #[test]
    fn zip_archive_uses_full_dotted_folder_name_and_skips_itself() {
        let dir = temp_dir("zip");
        let folder = dir.join("Creator.v2");
        fs::create_dir_all(folder.join("sub")).expect("mkdir");
        fs::write(folder.join("own.txt"), "own").expect("write");
        fs::write(folder.join("sub/nested.txt"), "nested").expect("write");
        let (worker, _receiver) = test_helpers::make_worker(|c| c.compress_enabled = true);
        let result = worker.maybe_compress(&job_with_dest(&folder));
        assert!(result.contains("compressed:"), "{result}");
        let archive_path = dir.join("Creator.v2.zip");
        assert!(archive_path.is_file(), "archive at {archive_path:?}");
        let file = File::open(&archive_path).expect("open zip");
        let mut archive = zip::ZipArchive::new(file).expect("read zip");
        let mut names: Vec<String> = (0..archive.len())
            .map(|i| {
                archive
                    .by_index(i)
                    .expect("entry")
                    .name()
                    .expect("entry name")
                    .into_owned()
            })
            .collect();
        names.sort();
        assert_eq!(names, ["Creator.v2/own.txt", "Creator.v2/sub/nested.txt"]);
        // No temp residue beside the archive.
        let residue: Vec<_> = fs::read_dir(&dir)
            .expect("list")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(residue.is_empty(), "{residue:?}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn zip_failure_preserves_existing_archive_without_temp_residue() {
        // Port of test_failed_zip_postprocess_preserves_existing_archive:
        // a directory squatting on the archive path makes the final
        // atomic replace fail; the pre-existing destination must survive
        // untouched and no temp file may be left behind.
        let dir = temp_dir("zip-fail");
        let folder = dir.join("creator");
        fs::create_dir_all(&folder).expect("mkdir");
        fs::write(folder.join("image.jpg"), b"image").expect("write");
        let archive = dir.join("creator.zip");
        fs::create_dir_all(&archive).expect("blocking archive dir");
        let (worker, _receiver) = test_helpers::make_worker(|c| c.compress_enabled = true);
        let result = worker.maybe_compress(&job_with_dest(&folder));
        assert!(result.contains("compression failed"), "{result}");
        assert!(archive.is_dir(), "existing destination preserved");
        let residue: Vec<_> = fs::read_dir(&dir)
            .expect("list")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(residue.is_empty(), "{residue:?}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn png_to_webp_converts_once_and_skips_existing() {
        let dir = temp_dir("webp");
        let folder = dir.join("gallery");
        fs::create_dir_all(&folder).expect("mkdir");
        write_png(&folder.join("image.png"));
        let (worker, receiver) = test_helpers::make_worker(|c| c.convert_webp = true);
        let job = job_with_dest(&folder);
        assert_eq!(worker.maybe_compress(&job), "");
        assert!(folder.join("image.webp").is_file());
        assert!(
            folder.join("image.png").is_file(),
            "source png kept (Python parity)"
        );
        // Second pass: already done, no error, no new temp residue.
        assert_eq!(worker.maybe_compress(&job), "");
        let mut logs = Vec::new();
        while let Ok(event) = receiver.try_recv() {
            if let gdl_queue::QueueWorkerEvent::Log { text, .. } = event {
                logs.push(text);
            }
        }
        assert!(
            logs.iter().any(|line| line.contains("converted 1")),
            "{logs:?}"
        );
        assert!(
            logs.iter().any(|line| line.contains("already done 1")),
            "{logs:?}"
        );
        let residue: Vec<_> = fs::read_dir(&folder)
            .expect("list")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(residue.is_empty(), "{residue:?}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn corrupt_png_counts_as_conversion_failure() {
        let dir = temp_dir("webp-bad");
        let folder = dir.join("gallery");
        fs::create_dir_all(&folder).expect("mkdir");
        fs::write(folder.join("broken.png"), b"not a png").expect("write");
        let (worker, _receiver) = test_helpers::make_worker(|c| c.convert_webp = true);
        let result = worker.maybe_compress(&job_with_dest(&folder));
        assert!(result.contains("conversion failed: 1 PNG"), "{result}");
        assert!(!folder.join("broken.webp").exists());
        let residue: Vec<_> = fs::read_dir(&folder)
            .expect("list")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(residue.is_empty(), "{residue:?}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn interrupted_postprocessing_stops_before_work() {
        let dir = temp_dir("interrupted");
        let folder = dir.join("gallery");
        fs::create_dir_all(&folder).expect("mkdir");
        fs::write(folder.join("a.txt"), "a").expect("write");
        let (worker, _receiver) = test_helpers::make_worker(|c| c.compress_enabled = true);
        worker.context_flags().set_stop();
        assert_eq!(
            worker.maybe_compress(&job_with_dest(&folder)),
            "post-processing stopped"
        );
        assert!(!dir.join("gallery.zip").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn seven_z_missing_reports_not_found() {
        // Only meaningful on hosts without 7z; when 7z exists the run
        // creates a real archive instead -- assert either coherent outcome.
        let dir = temp_dir("sevenz");
        let folder = dir.join("gallery");
        fs::create_dir_all(&folder).expect("mkdir");
        fs::write(folder.join("a.txt"), "a").expect("write");
        let (worker, _receiver) = test_helpers::make_worker(|c| {
            c.compress_enabled = true;
            c.archive_format = "7z".to_owned();
        });
        let result = worker.maybe_compress(&job_with_dest(&folder));
        if which_command("7z").is_none()
            && which_command("7za").is_none()
            && which_command("7zz").is_none()
        {
            assert!(result.contains("7z/7za/7zz not found"), "{result}");
            assert!(!dir.join("gallery.7z").exists());
        } else {
            assert!(
                result.contains("compressed:") || result.contains("compression failed"),
                "{result}"
            );
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    #[ignore = "mutates process environment; run with --ignored --test-threads=1"]
    fn postprocessing_expands_destination_environment_variables() {
        // Port of test_postprocessing_expands_destination_environment_variables
        // (test_audit_round3).
        let dir = temp_dir("envdest");
        let folder = dir.join("gallery");
        fs::create_dir_all(&folder).expect("mkdir");
        fs::write(folder.join("own.txt"), "own").expect("write");
        let saved = std::env::var_os("GDL_WORKER_OUTPUT_ROOT");
        // SAFETY: this test is #[ignore]d; when run explicitly with
        // --test-threads=1 no other thread can read the environment, and the
        // previous value is restored below.
        unsafe { std::env::set_var("GDL_WORKER_OUTPUT_ROOT", &dir) };
        let dest = if cfg!(windows) {
            "%GDL_WORKER_OUTPUT_ROOT%/gallery".to_owned()
        } else {
            "$GDL_WORKER_OUTPUT_ROOT/gallery".to_owned()
        };
        let mut job = job_with_dest(Path::new(&dest));
        job.dest = dest;
        let (worker, _receiver) = test_helpers::make_worker(|c| c.compress_enabled = true);
        let result = worker.maybe_compress(&job);
        // SAFETY: restore the previous environment.
        unsafe {
            match saved {
                Some(value) => std::env::set_var("GDL_WORKER_OUTPUT_ROOT", value),
                None => std::env::remove_var("GDL_WORKER_OUTPUT_ROOT"),
            }
        }
        assert!(result.contains("compressed:"), "{result}");
        assert!(dir.join("gallery.zip").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(any(windows, unix))]
    fn make_linked_dir(link: &Path, target: &Path) {
        #[cfg(windows)]
        {
            // Mirrors the Python fixture (mklink /J) -- test setup only;
            // production code never spawns a shell.
            let status = std::process::Command::new("cmd")
                .args([
                    "/c",
                    "mklink",
                    "/J",
                    &link.to_string_lossy(),
                    &target.to_string_lossy(),
                ])
                .status()
                .expect("mklink");
            assert!(status.success(), "mklink /J failed");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).expect("symlink");
        }
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn postprocessing_does_not_follow_linked_destination_root() {
        // Port of test_postprocessing_does_not_follow_a_linked_destination_root
        // (test_audit_execution_safety): zip, convert and 7z modes must
        // leave the previous archive and the outside tree untouched.
        for mode in ["zip", "convert", "7z"] {
            let dir = temp_dir(&format!("linked-{mode}"));
            let outside = dir.join("outside");
            fs::create_dir_all(&outside).expect("mkdir outside");
            write_png(&outside.join("image.png"));
            let link = dir.join("destination");
            make_linked_dir(&link, &outside);
            let archive = dir.join("destination.zip");
            fs::write(&archive, b"previous archive").expect("seed archive");
            let (worker, _receiver) = test_helpers::make_worker(|c| {
                c.compress_enabled = mode != "convert";
                c.convert_webp = mode == "convert";
                c.archive_format = if mode == "7z" {
                    "7z".to_owned()
                } else {
                    "zip".to_owned()
                };
            });
            let outcome = worker.maybe_compress(&job_with_dest(&link));
            assert!(
                outcome.contains("failed")
                    || outcome.contains("skipped")
                    || outcome.contains("not found"),
                "{mode}: {outcome}"
            );
            assert_eq!(
                fs::read(&archive).expect("archive bytes"),
                b"previous archive",
                "{mode}"
            );
            assert!(
                !outside.join("image.webp").exists(),
                "{mode}: conversion escaped the linked root"
            );
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn unknown_archive_format_uses_extension_as_type() {
        // fmt "rar" has no cb mapping: 7z is probed with -trar. On hosts
        // without 7z this is the not-found branch; either way no temp
        // residue may remain.
        let dir = temp_dir("fmt");
        let folder = dir.join("gallery");
        fs::create_dir_all(&folder).expect("mkdir");
        fs::write(folder.join("a.txt"), "a").expect("write");
        let (worker, _receiver) = test_helpers::make_worker(|c| {
            c.compress_enabled = true;
            c.archive_format = "rar".to_owned();
        });
        let result = worker.maybe_compress(&job_with_dest(&folder));
        assert!(!result.is_empty(), "{result}");
        let residue: Vec<_> = fs::read_dir(&dir)
            .expect("list")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(residue.is_empty(), "{residue:?}");
        let _ = fs::remove_dir_all(dir);
    }
}
