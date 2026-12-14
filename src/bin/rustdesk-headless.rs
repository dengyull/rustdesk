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
    match protocol::output().and_then(|out| librustdesk::headless::run(id, out)) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod protocol {
    use std::{fs::File, io};

    // Reserve the caller's original pipe before any RustDesk or native library starts.
    pub fn output() -> io::Result<File> {
        #[cfg(unix)]
        use std::os::unix::io::AsFd;
        #[cfg(windows)]
        use std::os::windows::io::{AsHandle, AsRawHandle};

        #[cfg(windows)]
        let out = File::from(io::stdout().as_handle().try_clone_to_owned()?);
        #[cfg(unix)]
        let out = File::from(io::stdout().as_fd().try_clone_to_owned()?);

        // Redirect CRT/POSIX stdout as well as the Win32 handle used by Rust.
        if unsafe { hbb_common::libc::dup2(2, 1) } < 0 {
            return Err(io::Error::last_os_error());
        }
        #[cfg(windows)]
        unsafe {
            use winapi::um::{processenv::SetStdHandle, winbase::STD_OUTPUT_HANDLE};
            if SetStdHandle(STD_OUTPUT_HANDLE, io::stderr().as_raw_handle().cast()) == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(out)
    }

    #[cfg(test)]
    #[test]
    fn headless_stdout_is_json_only() {
        use std::{io::Write, process::Command};

        const CHILD: &str = "RUSTDESK_STDIO_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let mut protocol = output().unwrap();
            println!("rust-diagnostic");
            unsafe {
                hbb_common::libc::puts(b"native-diagnostic\0".as_ptr().cast());
                hbb_common::libc::fflush(std::ptr::null_mut());
            }
            writeln!(protocol, "{}", serde_json::json!({"ok":true})).unwrap();
            return;
        }
        let child = Command::new(std::env::current_exe().unwrap())
            .env(CHILD, "1")
            .args(["--nocapture", "headless_stdout_is_json_only"])
            .output()
            .unwrap();
        assert!(child.status.success());
        let out = String::from_utf8(child.stdout).unwrap();
        let err = String::from_utf8(child.stderr).unwrap();
        assert!(out.contains(r#"{"ok":true}"#));
        assert!(!out.contains("diagnostic"));
        assert!(err.contains("rust-diagnostic"));
        assert!(err.contains("native-diagnostic"));
    }
}
