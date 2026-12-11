#![allow(clippy::unwrap_used)]
slint::include_modules!();

use std::process::{Command, ExitCode};

fn engine_mode(args: &[String]) -> bool {
    args.first()
        .is_some_and(|arg| arg == gdl_core::GDL_ENGINE_FLAG)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if engine_mode(&args) {
        let forwarded: Vec<String> = args.into_iter().skip(1).collect();
        return match Command::new("gallery-dl").args(forwarded).status() {
            Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
            Err(error) => {
                eprintln!("Unable to start gallery-dl: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if let Err(error) = run_gui() {
        eprintln!("Unable to start GdlScrape: {error}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn run_gui() -> Result<(), slint::PlatformError> {
    let window = MainWindow::new()?;
    let weak = window.as_weak();
    window.on_toggle_theme(move || {
        if let Some(window) = weak.upgrade() {
            let dark = window.global::<Theme>().get_dark();
            window.global::<Theme>().set_dark(!dark);
        }
    });
    let weak = window.as_weak();
    window.on_navigate(move |page| {
        if let Some(window) = weak.upgrade() {
            window.set_active_page(page);
        }
    });
    window.run()
}

#[cfg(test)]
mod tests {
    use super::engine_mode;

    #[test]
    fn identifies_engine_flag_only_as_first_argument() {
        assert!(engine_mode(&["--gallery-dl".into(), "--version".into()]));
        assert!(!engine_mode(&["--version".into(), "--gallery-dl".into()]));
        assert!(!engine_mode(&[]));
    }
}
