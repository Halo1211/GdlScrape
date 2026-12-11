# Konversi GdlScrape ke Rust: tim dan alur kerja

## Peran

| Peran | Siapa | Tugas |
| --- | --- | --- |
| Ketua | Claude Code | Merencanakan urutan port, menulis spesifikasi tiap tugas, memutuskan hasil review, verifikasi akhir |
| Penulis | opencode agent `writer` (`openai/gpt-6-luna`) | Menulis kode Rust + test |
| Penulis tambahan | `writer2` (`opencode-go/muse-ember-1.1-free`), `writer3` (`opencode-go/subq-savant-1.4-free`) | Tugas paralel yang tidak saling bersentuhan (modul/crate berbeda); tugas inti tetap ke `writer` |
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

## Keputusan yang masih terbuka

- Framework GUI Rust (misalnya Slint, egui/eframe, Tauri, atau Qt binding).
- Bentuk distribusi gallery-dl (saat ini dibundel di `GdlScrape.exe`).
