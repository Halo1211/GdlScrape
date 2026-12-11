# Konversi GdlScrape ke Rust: tim dan alur kerja

## Peran

| Peran | Siapa | Tugas |
| --- | --- | --- |
| Ketua | Claude Code | Merencanakan urutan port, menulis spesifikasi tiap tugas, memutuskan hasil review, verifikasi akhir |
| Penulis | opencode agent `writer` (`openai/gpt-6-luna`) | Menulis kode Rust + test |
| Penulis tambahan | `writer2` (`opencode/muse-ember-1.1-free`), `writer3` (`opencode/subq-savant-1.4-free`) , `writer4` (`opencode/flint-v1.1-free`), `writer5` (`opencode/mimo-v2.6-flash-free`), `writer6` (`opencode/big-pickle`) | Tugas paralel yang tidak saling bersentuhan (modul/crate berbeda); tugas inti tetap ke `writer` |
| Reviewer pembantu | `reviewer2` (`opencode/deepseek-v4.1-flash-free`) | Review paralel area lain dan deteksi bug, baca-saja |
| Reviewer | opencode agent `reviewer` (`opencode-go/deepseek-v4-pro`) | Review baca-saja, vonis APPROVE / REQUEST_CHANGES |

Konfigurasi agent: `opencode.jsonc` di root proyek.

## Siklus per tugas

1. Ketua menulis spesifikasi tugas (modul Python sumber, target crate/modul Rust, kriteria selesai).
2. Penulis:
   `opencode run --agent writer "<spesifikasi>"`
3. Reviewer:
   `opencode run --agent reviewer "Review perubahan untuk tugas <X>; sumber Python: <file>. Lihat git diff."`
4. Ketua menilai temuan. Jika REQUEST_CHANGES, temuan yang valid dikirim kembali ke penulis (langkah 2).
5. Ketua memverifikasi: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo nextest run`, lalu commit.

## Urutan port yang diusulkan (dari yang tanpa GUI)

1. `core.py`, `feature_logic.py`, `models.py`: parsing, redaksi, kebijakan bersama
2. `config_helper.py`, `config_maker.py`, `postprocessor_config.py`, `config_examples.py`
3. `url_builder.py`, `link_builder.py`
4. `feature_store.py` (SQLite), `secure_vault.py` (keyring / DPAPI), `oauth_flow.py`
5. `workers.py`, `queue_controller.py`: subprocess gallery-dl, progress, pembatalan
6. `reports.py`
7. GUI (PySide6 -> framework Rust; belum diputuskan)

gallery-dl tetap program Python eksternal yang dipanggil sebagai subprocess.

## Keputusan

- GUI: **Slint**, meniru tampilan PySide6 semirip mungkin (tata letak, urutan panel, teks,
  tema terang/gelap dari `themes.py`, aset dari `gallery_dl_app/assets/`).
- gallery-dl tetap dipanggil sebagai subprocess eksternal.

## Fase akhir: bug-fix menyeluruh

Setelah semua modul ter-port: `reviewer` dan para penulis ditugaskan mendeteksi bug di
seluruh kode Rust (per area, paralel), plus `cargo audit`. Ketua (Claude Code) memutuskan
temuan mana yang valid dan **memperbaikinya sendiri**, lalu verifikasi ulang penuh.

## Catatan untuk fase bug-fix (dikumpulkan selama port)

- ~~`gdl_core::extract_destination`~~ sudah diperbaiki (paritas lulus).
- `gdl_config`: validasi sintaks filter hanya struktural (Python memakai `ast`); katalog extractor
  dan daftar modul postprocessor disederhanakan. Perlu fixture paritas dari Python.
- `gdl_store::feature_store`: test belum mencakup seluruh `tests/test_management.py`; tambahkan paritas DB.
- `gdl_core::command`: ada duplikat fungsi berawalan `_` dan alias tanpa `_`; rapikan.
- `gdl_store::secure_vault`: non-Windows memakai crate `keyring`; atribut Secret Service mungkin
  berbeda dari python-keyring.
- `gdl_core::timestamp_slug` memakai UTC; Python memakai waktu lokal. Samakan (crate chrono/time).
- `gdl_core::open_path` di Windows memakai `explorer.exe`; Python memakai `os.startfile`.
- GUI: judul/versi tampil `v0.0.0`; harus memakai versi publik dari `core.py`/pyproject.
- GUI: grafik aktivitas menampilkan data palsu saat throughput 0; harus kosong/riil.
- GUI: tabel Transfers terpotong di bawah jendela; pastikan scroll/ukuran sesuai Python.
- GUI: bandingkan screenshot berdampingan dengan aplikasi PySide6 asli (warna, ukuran, spasi).
