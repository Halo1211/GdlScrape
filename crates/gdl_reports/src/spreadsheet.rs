//! Spreadsheet/template export helpers.
//!
//! Reports.py itself exports a CSV error summary (see `reports`), while the
//! database templates below port the non-GUI spreadsheet writers exercised
//! by `tests/test_spreadsheet_exports.py` (openpyxl in Python, replaced by
//! `rust_xlsxwriter` here). Every cell is written as a literal string —
//! never as a formula — so values such as `--no-check-certificate` or a
//! `=not-a-formula` command survive Excel and round-trip through the
//! importer unchanged.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use gdl_core::{
    TextEncoding, atomic_write_text, atomic_write_text_with, sanitize_spreadsheet_cell,
};
use rust_xlsxwriter::{Format, FormatAlign, Workbook, Worksheet};

use crate::reports::ReportMessage;

/// Header + example rows for CSV/XLSX database templates.
///
/// Column names match the importer (`build_raw_command_from_columns` /
/// `row_value` in `gdl_core`) so an exported template round-trips cleanly
/// on re-import. Seven columns (A-G) align with the documented importer
/// schema and the width map used for the XLSX sheet. All values are neutral
/// placeholders.
pub fn sample_csv_rows() -> Vec<Vec<String>> {
    [
        [
            "URL",
            "Destination",
            "Extra Args",
            "Enabled",
            "Tag",
            "Notes",
            "Command",
        ],
        [
            "https://example.com/user/artist-one",
            "downloads/ArtistOne",
            "",
            "yes",
            "ArtistOne",
            "",
            "",
        ],
        [
            "https://example.com/user/artist-two",
            "downloads/ArtistTwo",
            "--no-check-certificate",
            "yes",
            "ArtistTwo",
            "",
            "",
        ],
        [
            "https://example.com/user/disabled-row",
            "",
            "",
            "no",
            "ArtistThree",
            "Disabled example",
            "",
        ],
        [
            "",
            "",
            "",
            "yes",
            "Full command example",
            "",
            "gallery-dl -d \"downloads/ArtistFour\" https://example.com/user/artist-four",
        ],
    ]
    .iter()
    .map(|row| row.iter().map(|cell| (*cell).to_owned()).collect())
    .collect()
}

/// Example .txt database showing the supported plain-text formats:
/// `#tag` section headers, bare URLs, and full gallery-dl commands.
/// All values are neutral placeholders.
pub fn sample_txt_database() -> String {
    "# Example gallery-dl database (plain text)\n\
     # Lines starting with '#' set a tag for the rows that follow.\n\
     # Each row may be a bare URL or a full gallery-dl command.\n\
     # Blank lines are ignored.\n\
     \n\
     #ArtistOne\n\
     https://example.com/user/artist-one\n\
     gallery-dl -d \"downloads/ArtistOne\" https://example.com/gallery/artist-one\n\
     \n\
     #ArtistTwo\n\
     gallery-dl -d \"downloads/ArtistTwo\" https://example.com/user/artist-two --no-check-certificate\n\
     gallery-dl -d \"downloads/ArtistTwo\" https://example.com/gallery/artist-two\n\
     \n\
     #ArtistThree\n\
     https://example.com/user/artist-three\n"
        .to_owned()
}

/// CSV text for template rows, with every cell spreadsheet-sanitized so
/// formula triggers (`--no-check-certificate` included) are escaped with a
/// leading quote and un-escaped again by the importer.
pub fn csv_template_text(rows: &[Vec<String>]) -> String {
    let mut writer = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .flexible(true)
        .from_writer(Vec::new());
    for row in rows {
        let sanitized: Vec<String> = row
            .iter()
            .map(|cell| sanitize_spreadsheet_cell(cell))
            .collect();
        let _ = writer.write_record(&sanitized);
    }
    String::from_utf8_lossy(&writer.into_inner().unwrap_or_default()).into_owned()
}

fn to_row_num(value: usize) -> Result<u32, String> {
    u32::try_from(value).map_err(|_| "spreadsheet row index out of range".to_owned())
}

fn to_col_num(value: usize) -> Result<u16, String> {
    u16::try_from(value).map_err(|_| "spreadsheet column index out of range".to_owned())
}

/// Write database rows so Excel never misreads them:
///
/// 1. Every cell is a literal string, so a leading `-`, `=` or `@` (for
///    example `--no-check-certificate`) is data, never a formula.
/// 2. The header row gets the solid `1F4E78` fill, white bold font and
///    centered alignment; data cells use the Text (`@`) number format at
///    cell level, which keeps styles simple and Excel-safe.
/// 3. Columns A-G get widths 62/32/24/12/22/32/70 and panes freeze at A2.
pub fn write_xlsx_database_sheet(
    worksheet: &mut Worksheet,
    rows: &[Vec<String>],
) -> Result<(), String> {
    let header_format = Format::new()
        .set_bold()
        .set_font_color("FFFFFF")
        .set_background_color("1F4E78")
        .set_align(FormatAlign::Center);
    let data_format = Format::new().set_num_format("@");
    for (row_index, row) in rows.iter().enumerate() {
        let format = if row_index == 0 {
            &header_format
        } else {
            &data_format
        };
        for (col_index, value) in row.iter().enumerate() {
            worksheet
                .write_string_with_format(
                    to_row_num(row_index)?,
                    to_col_num(col_index)?,
                    value.clone(),
                    format,
                )
                .map_err(|error| error.to_string())?;
        }
    }
    for (col_index, width) in [62.0, 32.0, 24.0, 12.0, 22.0, 32.0, 70.0]
        .iter()
        .enumerate()
    {
        worksheet
            .set_column_width(to_col_num(col_index)?, *width)
            .map_err(|error| error.to_string())?;
    }
    worksheet
        .set_freeze_panes(1, 0)
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Write plain text into a worksheet, one literal string cell per line.
pub fn write_xlsx_text_sheet(worksheet: &mut Worksheet, text: &str) -> Result<(), String> {
    for (row_index, line) in text.lines().enumerate() {
        worksheet
            .write_string(to_row_num(row_index)?, 0, line.to_owned())
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Build the template workbook: `database` sheet plus `README_EN` and
/// `README_ID` help sheets (column A width 110), all literal text.
pub fn build_template_workbook() -> Result<Workbook, String> {
    let mut workbook = Workbook::new();
    {
        let worksheet = workbook.add_worksheet();
        worksheet
            .set_name("database")
            .map_err(|error| error.to_string())?;
        write_xlsx_database_sheet(worksheet, &sample_csv_rows())?;
    }
    {
        let worksheet = workbook.add_worksheet();
        worksheet
            .set_name("README_EN")
            .map_err(|error| error.to_string())?;
        write_xlsx_text_sheet(worksheet, DATABASE_HELP_TEXT_EN)?;
        worksheet
            .set_column_width(0, 110.0)
            .map_err(|error| error.to_string())?;
    }
    {
        let worksheet = workbook.add_worksheet();
        worksheet
            .set_name("README_ID")
            .map_err(|error| error.to_string())?;
        write_xlsx_text_sheet(worksheet, DATABASE_HELP_TEXT_ID)?;
        worksheet
            .set_column_width(0, 110.0)
            .map_err(|error| error.to_string())?;
    }
    Ok(workbook)
}

static XLSX_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn xlsx_temp_path_for(target: &Path) -> PathBuf {
    let counter = XLSX_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.subsec_nanos());
    let name = target
        .file_name()
        .and_then(|file_name| file_name.to_str())
        .unwrap_or("workbook.xlsx");
    target.with_file_name(format!(
        ".{name}.{}.{nanos}.{counter}.tmp",
        std::process::id()
    ))
}

/// Save a workbook atomically: write to a unique temporary file in the same
/// folder and replace the target only after a successful save, so an
/// interrupted save (or a target locked by Excel) never leaves a truncated
/// file behind.
pub fn xlsx_save_atomic(workbook: &mut Workbook, target: &Path) -> Result<(), String> {
    if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let temporary = xlsx_temp_path_for(target);
    let saved = workbook.save(&temporary).map_err(|error| error.to_string());
    let result =
        saved.and_then(|()| fs::rename(&temporary, target).map_err(|error| error.to_string()));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Write the XLSX database template to `path`.
pub fn write_xlsx_template(path: &Path) -> Result<ReportMessage, ReportMessage> {
    let result =
        build_template_workbook().and_then(|mut workbook| xlsx_save_atomic(&mut workbook, path));
    match result {
        Ok(()) => Ok(ReportMessage::info(
            "XLSX Template",
            format!("XLSX template exported:\n{}", path.display()),
        )),
        Err(error) => Err(ReportMessage::error("XLSX export failed", error)),
    }
}

/// Write the CSV database template to `path` (UTF-8 BOM, untranslated
/// `\r\n` line endings, like the Python export).
pub fn write_csv_template(path: &Path) -> Result<ReportMessage, ReportMessage> {
    let text = csv_template_text(&sample_csv_rows());
    match atomic_write_text_with(path, &text, TextEncoding::Utf8Bom, Some(""), None) {
        Ok(()) => Ok(ReportMessage::info(
            "CSV Template",
            format!("CSV template exported:\n{}", path.display()),
        )),
        Err(error) => Err(ReportMessage::error("CSV export failed", error.to_string())),
    }
}

/// Write the TXT example database to `path`.
pub fn write_txt_template(path: &Path) -> Result<ReportMessage, ReportMessage> {
    match atomic_write_text(path, &sample_txt_database()) {
        Ok(()) => Ok(ReportMessage::info(
            "TXT Example",
            format!("TXT example exported:\n{}", path.display()),
        )),
        Err(error) => Err(ReportMessage::error("TXT export failed", error.to_string())),
    }
}

/// Export the whole template pack (TXT example, CSV template, both README
/// help files, and the XLSX template) into `folder`. An XLSX failure only
/// downgrades that one line of the success message, matching the Python
/// pack export.
pub fn export_template_pack(folder: &Path) -> Result<ReportMessage, ReportMessage> {
    let failure = |error: String| ReportMessage::error("Template pack export failed", error);
    fs::create_dir_all(folder).map_err(|error| failure(error.to_string()))?;
    let txt_path = folder.join("gallery_dl_database_example.txt");
    let csv_path = folder.join("gallery_dl_database_template.csv");
    let readme_en = folder.join("README_database_format_EN.md");
    let readme_id = folder.join("README_database_format_ID.md");
    atomic_write_text(&txt_path, &sample_txt_database())
        .map_err(|error| failure(error.to_string()))?;
    atomic_write_text_with(
        &csv_path,
        &csv_template_text(&sample_csv_rows()),
        TextEncoding::Utf8Bom,
        Some(""),
        None,
    )
    .map_err(|error| failure(error.to_string()))?;
    atomic_write_text(&readme_en, DATABASE_HELP_TEXT_EN)
        .map_err(|error| failure(error.to_string()))?;
    atomic_write_text(&readme_id, DATABASE_HELP_TEXT_ID)
        .map_err(|error| failure(error.to_string()))?;

    let xlsx_path = folder.join("gallery_dl_database_template.xlsx");
    let xlsx_msg = match build_template_workbook()
        .and_then(|mut workbook| xlsx_save_atomic(&mut workbook, &xlsx_path))
    {
        Ok(()) => "\n- gallery_dl_database_template.xlsx".to_owned(),
        Err(error) => format!("\n- XLSX skipped (export error: {error})"),
    };
    Ok(ReportMessage::info(
        "Template Pack",
        format!(
            "Template pack exported:\n- {}\n- {}\n- {}\n- {}{}\n\nFolder:\n{}",
            txt_path
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
            csv_path
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
            readme_en
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
            readme_id
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned()),
            xlsx_msg,
            folder.display(),
        ),
    ))
}

/// Help text for the database formats: Indonesian when `language` is
/// `"Indonesia"`, English otherwise.
pub fn database_help_text(language: Option<&str>) -> &'static str {
    if language == Some("Indonesia") {
        DATABASE_HELP_TEXT_ID
    } else {
        DATABASE_HELP_TEXT_EN
    }
}

/// English database help text (README sheets and pack READMEs).
pub const DATABASE_HELP_TEXT_EN: &str = r##"GdlScrape Help Center
=====================

1) Core idea
------------
This GUI is a batch launcher for gallery-dl. It does not import gallery-dl as a Python library. Downloads still run through a gallery-dl subprocess.

Accepted input:
- One plain URL per line.
- One full gallery-dl command per line.
- TXT database.
- CSV database.
- XLSX database when openpyxl is installed.

2) TXT database format
----------------------
Use one URL or one full gallery-dl command per line.
Blank lines are ignored.
Lines starting with # are treated as a tag/group label for following rows.

Neutral example:
# Group A
https://example.com/user/123456
https://example.com/post/789012

# Full commands are allowed
gallery-dl -d "D:\Rips\Creator A" https://example.com/user/123456 --no-check-certificate
gallery-dl --destination "D:\Rips\Creator B" https://example.com/post/111
gallery-dl --destination="D:\Rips\Creator C" https://example.com/post/222

Notes:
- example.com is only a placeholder.
- Replace it with a real URL supported by gallery-dl.
- Quote destination folders that contain spaces.

3) CSV database format
----------------------
Recommended header:
url,destination,extra_args,enabled,tag,notes

Column meaning:
- url: plain URL or full gallery-dl command.
- destination: target folder. The GUI adds -d when url contains a plain URL.
- extra_args: extra gallery-dl args, for example --range 1-10.
- enabled: true/false. False rows are skipped during import.
- tag: group label, for example Creator A, Batch 01, Project X.
- notes: free user notes.

Supported aliases:
- url, URL, Link, link
- destination, Destination, Folder, folder
- extra_args, Extra Args, Args, args

Enabled values:
- true, yes, 1, on = imported.
- false, no, 0, off = skipped.

Example CSV:
url,destination,extra_args,enabled,tag,notes
https://example.com/post/123,D:\Rips\Creator A,--range 1-10,true,Creator A,first batch
https://example.com/post/456,D:\Rips\Creator B,,true,Creator B,no extra args
https://example.com/post/789,,,false,Skipped,this row will not be imported

If the CSV has no recognized header, the app tries to use the first column as URL/command fallback.

4) XLSX database format
-----------------------
Use the same columns as CSV in the first worksheet:
url | destination | extra_args | enabled | tag | notes

Rules:
- The first row must contain headers.
- Each next row is one database entry.
- If openpyxl is missing, install it with:
  pip install openpyxl

5) Full command format
----------------------
Full command lines are preserved. The GUI strips the leading gallery-dl executable and then runs the remaining arguments through the selected gallery-dl command.

Examples:
gallery-dl -d "D:\Rips\Creator A" https://example.com/post/123
gallery-dl --destination "D:\Rips\Creator B" https://example.com/post/456
gallery-dl --destination="D:\Rips\Creator C" https://example.com/post/789
python -m gallery_dl -d "D:\Rips\Creator D" https://example.com/post/999

6) Output folder rule
---------------------
The GUI field named Output dir is the GUI default output folder.
It is used only when a line does not already include:
- -d
- --destination
- --destination=...

Plain URL:
https://example.com/post/123

Runs approximately as:
gallery-dl -d ./downloads https://example.com/post/123

This command keeps its own destination:
gallery-dl -d "D:\Rips\Creator" https://example.com/post/123

7) Safe practical workflow
--------------------------
1. Click Help > Export Pack or Run > Templates.
2. Edit the CSV/XLSX/TXT template.
3. Import the database.
4. Use Import Preview for large files.
5. Use Command Preview before Start.
6. Run Health Check after changing gallery-dl path, config, or output folder.
7. Start with 1 to 3 workers first.
8. Use Retry Failed after fixing cookies, config, network, or path problems.

8) Notes
--------
- Check gallery-dl Version only checks the installed gallery-dl version. It does not update gallery-dl or the GUI.
- gallery-dl archive is separate from GUI session files.
- ZIP compression uses Python standard library.
- 7z/7za/7zz is required for external archive formats.
- Convert PNG to WebP requires Pillow.
"##;

/// Indonesian database help text (README sheets and pack READMEs).
pub const DATABASE_HELP_TEXT_ID: &str = r##"Pusat Bantuan GdlScrape
=======================

1) Fungsi utama aplikasi
------------------------
Aplikasi ini adalah launcher batch untuk gallery-dl. Aplikasi tidak mengimpor gallery-dl sebagai library Python. Semua download tetap dijalankan lewat subprocess gallery-dl.

Input yang diterima:
- Satu URL per baris.
- Satu command gallery-dl lengkap per baris.
- Database TXT.
- Database CSV.
- Database XLSX jika openpyxl terpasang.

2) Format database TXT
----------------------
Gunakan satu URL atau satu command gallery-dl lengkap per baris.
Baris kosong diabaikan.
Baris yang diawali # dipakai sebagai tag/grup untuk baris setelahnya.

Contoh netral:
# Group A
https://example.com/user/123456
https://example.com/post/789012

# Full commands are allowed
gallery-dl -d "D:\Rips\Creator A" https://example.com/user/123456 --no-check-certificate
gallery-dl --destination "D:\Rips\Creator B" https://example.com/post/111
gallery-dl --destination="D:\Rips\Creator C" https://example.com/post/222

Catatan:
- Contoh memakai example.com hanya sebagai placeholder.
- Ganti example.com dengan URL asli yang didukung gallery-dl.
- Jika folder mengandung spasi, gunakan tanda kutip.

3) Format database CSV
----------------------
Header yang disarankan:
url,destination,extra_args,enabled,tag,notes

Arti kolom:
- url: URL biasa atau full command gallery-dl.
- destination: folder tujuan. GUI akan menambah -d jika url berisi URL biasa.
- extra_args: argumen tambahan gallery-dl, contoh --range 1-10.
- enabled: true/false. Jika false, baris tidak diimpor.
- tag: label grup, contoh Creator A, Batch 01, Project X.
- notes: catatan bebas untuk user.

Alias kolom yang didukung:
- url, URL, Link, link
- destination, Destination, Folder, folder
- extra_args, Extra Args, Args, args

Nilai enabled:
- true, yes, 1, on = diimpor.
- false, no, 0, off = dilewati.

Contoh CSV:
url,destination,extra_args,enabled,tag,notes
https://example.com/post/123,D:\Rips\Creator A,--range 1-10,true,Creator A,batch pertama
https://example.com/post/456,D:\Rips\Creator B,,true,Creator B,tanpa argumen tambahan
https://example.com/post/789,,,false,Skipped,baris ini tidak diimpor

Jika CSV tidak memiliki header yang dikenali, aplikasi mencoba membaca kolom pertama sebagai URL/command.

4) Format database XLSX
-----------------------
Gunakan kolom yang sama seperti CSV di worksheet pertama:
url | destination | extra_args | enabled | tag | notes

Aturan:
- Baris pertama harus berisi header.
- Setiap baris berikutnya adalah satu entry database.
- Jika openpyxl belum tersedia, install dengan:
  pip install openpyxl

5) Format full command
----------------------
Full command dipertahankan. GUI akan melepas awalan executable gallery-dl, lalu menjalankan argumen tersebut memakai path gallery-dl yang dipilih di GUI.

Contoh:
gallery-dl -d "D:\Rips\Creator A" https://example.com/post/123
gallery-dl --destination "D:\Rips\Creator B" https://example.com/post/456
gallery-dl --destination="D:\Rips\Creator C" https://example.com/post/789
python -m gallery_dl -d "D:\Rips\Creator D" https://example.com/post/999

6) Aturan Output dir
--------------------
Field Output dir adalah folder output default milik GUI.
Folder ini hanya dipakai jika baris input belum memiliki:
- -d
- --destination
- --destination=...

Contoh URL biasa:
https://example.com/post/123

Akan dijalankan kira-kira menjadi:
gallery-dl -d ./downloads https://example.com/post/123

Tetapi command ini tetap memakai foldernya sendiri:
gallery-dl -d "D:\Rips\Creator" https://example.com/post/123

7) Workflow aman yang disarankan
--------------------------------
1. Klik Help > Export Pack atau Run > Templates.
2. Edit template CSV/XLSX/TXT.
3. Import database.
4. Jalankan Import Preview jika memakai file besar.
5. Cek Command Preview sebelum Start.
6. Jalankan Health Check setelah mengubah path gallery-dl, config, atau output folder.
7. Mulai dengan 1 sampai 3 worker dulu.
8. Gunakan Retry Failed setelah masalah cookies, config, network, atau path diperbaiki.

8) Catatan penting
------------------
- Check gallery-dl Version hanya mengecek versi gallery-dl yang terpasang. Fitur ini tidak melakukan update.
- Archive gallery-dl berbeda dari session GUI.
- ZIP compression memakai library standar Python.
- Format 7z membutuhkan 7z/7za/7zz di PATH.
- Convert PNG to WebP membutuhkan Pillow.
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use gdl_core::{build_raw_command_from_columns, parse_text_database, row_value};
    use std::collections::BTreeMap;
    use std::io::Read as _;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gdl-reports-xlsx-{name}-{}-{}",
            std::process::id(),
            XLSX_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn zip_entry_text(xlsx_path: &Path, entry_name: &str) -> String {
        let file = fs::File::open(xlsx_path).expect("open xlsx");
        let mut archive = zip::ZipArchive::new(file).expect("read xlsx zip");
        let mut entry = archive.by_name(entry_name).expect("zip entry");
        let mut text = String::new();
        entry.read_to_string(&mut text).expect("read entry");
        text
    }

    fn assert_no_formula_cells(xlsx_path: &Path) {
        for sheet in [
            "xl/worksheets/sheet1.xml",
            "xl/worksheets/sheet2.xml",
            "xl/worksheets/sheet3.xml",
        ] {
            let xml = zip_entry_text(xlsx_path, sheet);
            assert!(!xml.contains("<f>"), "{sheet} contains a formula element");
            assert!(!xml.contains("<f "), "{sheet} contains a formula element");
        }
    }

    /// Simulate the Python `read_csv_as_commands` schema path with the
    /// `gdl_core` column builder (the full CSV reader lives with the
    /// queue-controller port).
    fn commands_from_csv_text(text: &str) -> String {
        let mut reader = csv::Reader::from_reader(text.as_bytes());
        let headers = reader.headers().expect("csv headers").clone();
        let mut output: Vec<String> = Vec::new();
        let mut current_tag = String::new();
        for record in reader.records() {
            let record = record.expect("csv record");
            let row: BTreeMap<String, String> = headers
                .iter()
                .zip(record.iter())
                .map(|(header, value)| (header.to_owned(), value.to_owned()))
                .collect();
            if let Some(command) = build_raw_command_from_columns(&row) {
                let tag = row_value(&row, &["tag", "group", "label"]);
                let notes = row_value(&row, &["notes", "note", "comment", "comments"]);
                if tag != current_tag {
                    output.push(if tag.is_empty() {
                        "#".to_owned()
                    } else {
                        format!("# {tag}")
                    });
                    current_tag = tag;
                }
                if !notes.is_empty() {
                    output.push(format!("#@notes {notes}"));
                }
                output.push(command);
            }
        }
        output.join("\n")
    }

    #[test]
    fn xlsx_atomic_save_uses_distinct_temporary_files_per_call() {
        let target = PathBuf::from("template.xlsx");
        assert_ne!(xlsx_temp_path_for(&target), xlsx_temp_path_for(&target));

        let dir = temp_root("atomic");
        let path = dir.join("template.xlsx");
        for _ in 0..2 {
            let mut workbook = build_template_workbook().expect("workbook");
            xlsx_save_atomic(&mut workbook, &path).expect("atomic save");
            let bytes = fs::read(&path).expect("read xlsx");
            assert!(bytes.starts_with(b"PK\x03\x04"));
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn csv_template_escapes_formula_triggers_and_round_trips() {
        let text = csv_template_text(&sample_csv_rows());
        assert!(text.contains("\r\n"));
        assert!(!text.replace("\r\n", "").contains('\n'));
        let mut reader = csv::Reader::from_reader(text.as_bytes());
        let headers = reader.headers().expect("headers").clone();
        let records: Vec<_> = reader
            .records()
            .map(|record| record.expect("record"))
            .collect();
        assert_eq!(
            headers.iter().collect::<Vec<_>>(),
            [
                "URL",
                "Destination",
                "Extra Args",
                "Enabled",
                "Tag",
                "Notes",
                "Command"
            ]
        );
        let extra_args_index = headers
            .iter()
            .position(|header| *header == *"Extra Args")
            .expect("extra args column");
        assert_eq!(&records[1][extra_args_index], "'--no-check-certificate");

        let imported = commands_from_csv_text(&text);
        let jobs = parse_text_database(&imported).expect("parse imported");
        assert_eq!(jobs.len(), 3);
        assert!(jobs[1].raw.contains("--no-check-certificate"));
        assert!(
            !jobs
                .iter()
                .any(|job| job.raw.contains("'--no-check-certificate"))
        );
    }

    #[test]
    fn csv_export_preserves_rows_with_different_column_counts() {
        let rows = [
            vec!["URL".to_owned(), "Notes".to_owned()],
            vec!["https://example.com/a".to_owned()],
        ];
        let output = csv_template_text(&rows);
        assert_eq!(output, "URL,Notes\r\nhttps://example.com/a\r\n");
    }

    #[test]
    fn csv_template_file_starts_with_bom() {
        let dir = temp_root("csv-bom");
        let path = dir.join("gallery_dl_database_template.csv");
        let message = write_csv_template(&path).expect("write csv template");
        assert_eq!(message.level, "info");
        let raw = fs::read(&path).expect("read csv");
        assert!(raw.starts_with(&[0xef, 0xbb, 0xbf]));
        let content = String::from_utf8_lossy(&raw[3..]);
        assert!(content.contains("\r\n"));
        assert!(!content.replace("\r\n", "").contains('\n'));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn template_pack_exports_excel_safe_round_trip_files() {
        let dir = temp_root("pack");
        let message = export_template_pack(&dir).expect("template pack");
        assert_eq!(message.level, "info");
        assert!(
            message
                .message
                .contains("- gallery_dl_database_template.xlsx")
        );

        let csv_path = dir.join("gallery_dl_database_template.csv");
        let xlsx_path = dir.join("gallery_dl_database_template.xlsx");
        assert!(dir.join("gallery_dl_database_example.txt").is_file());
        assert!(dir.join("README_database_format_EN.md").is_file());
        assert!(dir.join("README_database_format_ID.md").is_file());
        assert_no_formula_cells(&xlsx_path);

        let csv_text = fs::read_to_string(&csv_path).expect("read csv");
        let csv_jobs =
            parse_text_database(&commands_from_csv_text(&csv_text)).expect("parse csv jobs");
        assert_eq!(csv_jobs.len(), 3);
        assert!(csv_jobs[1].raw.contains("--no-check-certificate"));

        // The XLSX reader port belongs to the queue-controller crate; here
        // the shared strings table carries the same literal values.
        let shared = zip_entry_text(&xlsx_path, "xl/sharedStrings.xml");
        assert!(shared.contains("--no-check-certificate"));
        assert!(shared.contains("https://example.com/user/artist-two"));
        assert!(shared.contains("gallery-dl -d"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn xlsx_database_writer_keeps_equals_prefixed_cells_literal() {
        let dir = temp_root("literal");
        let path = dir.join("literal.xlsx");
        let mut workbook = Workbook::new();
        {
            let worksheet = workbook.add_worksheet();
            write_xlsx_database_sheet(
                worksheet,
                &[
                    vec!["command".to_owned()],
                    vec!["=not-a-formula".to_owned()],
                ],
            )
            .expect("write sheet");
        }
        xlsx_save_atomic(&mut workbook, &path).expect("save");
        let sheet = zip_entry_text(&path, "xl/worksheets/sheet1.xml");
        assert!(!sheet.contains("<f>"));
        let shared = zip_entry_text(&path, "xl/sharedStrings.xml");
        assert!(shared.contains("=not-a-formula"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn xlsx_template_help_is_literal_text_not_formulas() {
        let dir = temp_root("help-literal");
        let path = dir.join("gallery_dl_database_template.xlsx");
        let message = write_xlsx_template(&path).expect("write xlsx template");
        assert_eq!(message.level, "info");
        assert_no_formula_cells(&path);
        let shared = zip_entry_text(&path, "xl/sharedStrings.xml");
        assert!(shared.contains("https://example.com/user/artist-two"));
        assert!(shared.contains("pip install openpyxl"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn sample_rows_and_txt_database_match_python_shape() {
        let rows = sample_csv_rows();
        assert_eq!(rows.len(), 5);
        assert_eq!(
            rows[0],
            [
                "URL",
                "Destination",
                "Extra Args",
                "Enabled",
                "Tag",
                "Notes",
                "Command"
            ]
        );
        assert_eq!(rows[2][2], "--no-check-certificate");
        let txt = sample_txt_database();
        assert!(txt.starts_with("# Example gallery-dl database (plain text)\n"));
        assert!(txt.contains("#ArtistTwo\n"));
        assert!(txt.ends_with("https://example.com/user/artist-three\n"));
        assert!(database_help_text(Some("Indonesia")).starts_with("Pusat Bantuan GdlScrape"));
        assert!(database_help_text(None).starts_with("GdlScrape Help Center"));
        assert!(
            database_help_text(Some("English"))
                .ends_with("- Convert PNG to WebP requires Pillow.\n")
        );
    }
}
