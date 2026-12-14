#[cfg(any(target_os = "android", target_os = "ios"))]
fn main() {}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn main() -> std::process::ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(id) = args.next().filter(|s| {
        !s.is_empty()
            && s.len() <= 16
            && s.bytes().all(|b| b.is_ascii_digit())
            && args.next().is_none()
    }) else {
        eprintln!("Usage: rustdesk-headless <numeric-peer-id>   (JSON lines on stdin/stdout, approval required)");
        return std::process::ExitCode::from(2);
    };
    match librustdesk::headless::run(id) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::FAILURE
        }
    }
}
