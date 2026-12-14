mod frame;

use crate::{
    client::{LoginConfigHandler, QualityStatus, KEY_MAP},
    common::{encode64, init_sodium},
    input::{
        MOUSE_BUTTON_LEFT, MOUSE_BUTTON_RIGHT, MOUSE_TYPE_DOWN, MOUSE_TYPE_UP, MOUSE_TYPE_WHEEL,
    },
    ui_session_interface::{io_loop, InvokeUiSession, Session},
};
use base::message_proto::*;
use frame::Display;
use hbb_common::rendezvous_proto::ConnType;
use scrap::{ImageFormat, ImageRgb};
use serde_derive::Deserialize;
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, Read, Write},
    sync::{mpsc, Arc, Mutex, RwLock},
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
struct State {
    secured: bool,
    approved: bool,
    display: usize,
    bounds: Display,
    frame: Option<Arc<ImageRgb>>,
    error: Option<String>,
}

#[derive(Clone, Default)]
struct Handler {
    state: Arc<Mutex<State>>,
    login: Arc<RwLock<LoginConfigHandler>>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Status,
    Screenshot,
    Move {
        x: i32,
        y: i32,
    },
    Click {
        x: i32,
        y: i32,
        #[serde(default)]
        right: bool,
    },
    Scroll {
        delta: i32,
    },
    Text {
        text: String,
    },
    Key {
        key: String,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        alt: bool,
        #[serde(default)]
        shift: bool,
        #[serde(default)]
        meta: bool,
    },
    Close,
}

fn execute(session: &Session<Handler>, cmd: Command) -> Result<Value, &'static str> {
    let (frame, bounds) = {
        let state = session.ui_handler.state.lock().unwrap();
        if !state.secured || !state.approved || state.error.is_some() {
            return Err("not_approved");
        }
        (
            state.frame.clone().ok_or("waiting_for_frame")?,
            state.bounds,
        )
    };
    let can_input = *session.server_keyboard_enabled.read().unwrap()
        && !session.lc.read().unwrap().get_toggle_option("view-only");
    let size = (frame.w, frame.h);
    let mouse = |mask, x, y| session.send_mouse(mask, x, y, false, false, false, false);
    match cmd {
        Command::Status => {
            return Ok(json!({"ok":true,"width":frame.w,"height":frame.h,"input":can_input}))
        }
        Command::Screenshot => {
            let bgra = match frame.fmt {
                ImageFormat::ARGB => true,
                ImageFormat::ABGR => false,
                _ => return Err("unsupported_pixels"),
            };
            let pixels = frame::rgba(&frame.raw, frame.w, frame.h, frame.align, bgra)
                .ok_or("invalid_frame")?;
            let mut png = Vec::new();
            repng::encode(&mut png, frame.w as u32, frame.h as u32, &pixels)
                .map_err(|_| "png_failed")?;
            return Ok(json!({"ok":true,"width":frame.w,"height":frame.h,"png":encode64(png)}));
        }
        Command::Close => return Ok(json!({"ok":true})),
        _ if !can_input => return Err("input_denied"),
        Command::Move { x, y } | Command::Click { x, y, .. } => {
            let (x, y) = bounds.point(size, x, y).ok_or("outside_display")?;
            mouse(0, x, y);
            if let Command::Click { right, .. } = cmd {
                let button = if right {
                    MOUSE_BUTTON_RIGHT
                } else {
                    MOUSE_BUTTON_LEFT
                };
                mouse((button << 3) | MOUSE_TYPE_DOWN, 0, 0);
                mouse((button << 3) | MOUSE_TYPE_UP, 0, 0);
            }
        }
        Command::Scroll { delta } if (-1200..=1200).contains(&delta) => {
            mouse(MOUSE_TYPE_WHEEL, 0, delta)
        }
        Command::Text { text } if !text.is_empty() && text.len() <= 8192 => {
            session.input_string(&text)
        }
        Command::Key {
            key,
            ctrl,
            alt,
            shift,
            meta,
        } if KEY_MAP.contains_key(key.as_str()) => {
            session.input_key(&key, false, true, alt, ctrl, shift, meta)
        }
        _ => return Err("invalid_argument"),
    }
    Ok(json!({"ok":true}))
}

fn serve(
    session: &Session<Handler>,
    worker: &thread::JoinHandle<()>,
    mut out: impl Write,
) -> io::Result<()> {
    let mut reply = |value: Value| -> io::Result<()> {
        writeln!(out, "{value}")?;
        out.flush()
    };
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let mut line = String::new();
            match input.by_ref().take(65537).read_line(&mut line) {
                Ok(0) => break,
                Ok(_) if line.len() <= 65536 => {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
                _ => break,
            }
        }
    });
    reply(json!({"event":"waiting_for_approval"}))?;
    let mut ready = false;
    let mut deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let (error, has_frame) = {
            let state = session.ui_handler.state.lock().unwrap();
            (
                state.error.clone(),
                state.approved && state.secured && state.frame.is_some(),
            )
        };
        if let Some(error) = error {
            reply(json!({"event":"error","error":error}))?;
            return Err(io::Error::other("session failed"));
        }
        if worker.is_finished() {
            reply(json!({"event":"disconnected"}))?;
            return Err(io::Error::other("session ended"));
        }
        if Instant::now() >= deadline {
            reply(json!({"event":"timeout"}))?;
            return Err(io::Error::other("session timeout"));
        }
        if !ready && has_frame {
            ready = true;
            deadline = Instant::now() + Duration::from_secs(300);
            reply(json!({"event":"ready"}))?;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                let cmd = serde_json::from_str::<Command>(&line);
                if matches!(cmd, Ok(Command::Close)) {
                    return reply(json!({"ok":true}));
                }
                let result = match cmd {
                    Err(_) => Err("invalid_command"),
                    Ok(_) if !ready => Err("not_ready"),
                    Ok(cmd) => execute(session, cmd),
                };
                if result.is_ok() {
                    deadline = Instant::now() + Duration::from_secs(300);
                }
                reply(result.unwrap_or_else(|error| json!({"ok":false,"error":error})))?;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

fn restrict_session(lc: &mut LoginConfigHandler) {
    let cfg = lc.get_config();
    cfg.options.remove("auto-login");
    cfg.options.remove("trust-this-device");
    cfg.disable_audio.v = true;
    cfg.disable_clipboard.v = true;
    cfg.enable_file_copy_paste.v = false;
    cfg.lock_after_session_end.v = false;
}

fn new_session() -> Session<Handler> {
    let ui_handler = Handler::default();
    Session {
        lc: ui_handler.login.clone(),
        ui_handler,
        ..Default::default()
    }
}

pub fn run(id: String, out: impl Write) -> io::Result<()> {
    init_sodium();
    let session = new_session();
    *session.server_keyboard_enabled.write().unwrap() = true;
    {
        let mut lc = session.lc.write().unwrap();
        lc.initialize(
            id,
            ConnType::DEFAULT_CONN,
            None,
            false,
            None,
            None,
            None,
            "request-approval",
        );
        if !lc.skips_saved_password() {
            return Err(io::Error::other("approval unavailable"));
        }
        restrict_session(&mut lc);
    }
    let round = session.connection_round_state.lock().unwrap().new_round();
    let remote = session.clone();
    let worker = thread::spawn(move || io_loop(remote, round));
    let result = serve(&session, &worker, out);
    session.close();
    for _ in 0..50 {
        if worker.is_finished() {
            worker
                .join()
                .map_err(|_| io::Error::other("session thread failed"))?;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    result
}

impl InvokeUiSession for Handler {
    fn set_connection_type(&self, secured: bool, _: bool, _: &str) {
        let mut s = self.state.lock().unwrap();
        s.secured = secured;
        if !secured {
            s.error = Some("insecure_connection".into());
        }
    }
    fn set_peer_info(&self, pi: &PeerInfo) {
        // handle_peer_info reloads saved settings before this callback.
        restrict_session(&mut self.login.write().unwrap());
        let mut s = self.state.lock().unwrap();
        s.display = pi.current_display as usize;
        s.approved = true;
    }
    fn set_display(&self, x: i32, y: i32, width: i32, height: i32, _: bool, _: f64) {
        let mut s = self.state.lock().unwrap();
        s.bounds = Display {
            x,
            y,
            width,
            height,
        };
        s.frame = None;
    }
    fn switch_display(&self, d: &SwitchDisplay) {
        self.set_current_display(d.display);
    }
    fn set_current_display(&self, display: i32) {
        let mut s = self.state.lock().unwrap();
        s.display = display as usize;
        s.frame = None;
    }
    fn on_rgba(&self, display: usize, rgba: &mut ImageRgb) {
        let mut s = self.state.lock().unwrap();
        if s.secured && s.approved && s.display == display && rgba.w > 0 && rgba.h > 0 {
            if let Some(previous) = s.frame.as_mut().and_then(Arc::get_mut) {
                previous.raw.clone_from(&rgba.raw);
                previous.w = rgba.w;
                previous.h = rgba.h;
                previous.align = rgba.align;
                previous.fmt = rgba.fmt;
            } else {
                s.frame = Some(Arc::new(rgba.clone()));
            }
        }
    }
    fn msgbox(&self, kind: &str, _: &str, text: &str, _: &str, _: bool) {
        if kind == "input-password" {
            return;
        }
        if kind.contains("error") || kind.contains("password") || kind.contains("2fa") {
            self.state.lock().unwrap().error = Some(format!("{kind}: {text}"));
        }
    }
    fn get_rgba(&self, _: usize) -> *const u8 {
        std::ptr::null()
    }
    #[cfg(feature = "flutter")]
    fn is_multi_ui_session(&self) -> bool {
        false
    }
    #[cfg(all(feature = "vram", feature = "flutter"))]
    fn on_texture(&self, _: usize, _: *mut std::ffi::c_void) {
        self.state.lock().unwrap().error = Some("software_decode_required".into());
    }
    fn update_record_status(&self, _: bool) {}
    fn set_cursor_data(&self, _: CursorData) {}
    fn set_cursor_id(&self, _: String) {}
    fn set_cursor_position(&self, _: CursorPosition) {}
    fn set_displays(&self, _: &Vec<DisplayInfo>) {}
    fn set_platform_additions(&self, _: &str) {}
    fn on_connected(&self, _: ConnType) {}
    fn update_privacy_mode(&self) {}
    fn set_permission(&self, _: &str, _: bool) {}
    fn close_success(&self) {}
    fn update_quality_status(&self, _: QualityStatus) {}
    fn set_fingerprint(&self, _: String) {}
    fn job_error(&self, _: i32, _: String, _: i32) {}
    fn job_done(&self, _: i32, _: i32) {}
    fn clear_all_jobs(&self) {}
    fn new_message(&self, _: String) {}
    fn update_transfer_list(&self) {}
    fn load_last_job(&self, _: i32, _: &str, _: bool) {}
    fn confirm_delete_files(&self, _: i32, _: i32, _: String) {}
    fn update_block_input_state(&self, _: bool) {}
    fn job_progress(&self, _: i32, _: i32, _: f64, _: f64) {}
    fn adapt_size(&self) {}
    fn cancel_msgbox(&self, _: &str) {}
    fn switch_back(&self, _: &str) {}
    fn portable_service_running(&self, _: bool) {}
    fn on_voice_call_started(&self) {}
    fn on_voice_call_closed(&self, _: &str) {}
    fn on_voice_call_waiting(&self) {}
    fn on_voice_call_incoming(&self) {}
    fn set_multiple_windows_session(&self, _: Vec<WindowsSession>) {}
    fn printer_request(&self, _: i32, _: String) {}
    fn handle_screenshot_resp(&self, _: String, _: String) {}
    fn handle_terminal_response(&self, _: TerminalResponse) {}

    fn update_folder_files(&self, _: i32, _: &Vec<FileEntry>, _: String, _: bool, _: bool) {}
    fn override_file_confirm(&self, _: i32, _: i32, _: String, _: bool, _: bool) {}
    fn next_rgba(&self, _: usize) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_and_permission_are_independent() {
        let session = new_session();
        let ui = &session.ui_handler;
        ui.set_connection_type(true, false, "TCP");
        let mut frame = ImageRgb::new(ImageFormat::ABGR, 1);
        frame.w = 1;
        frame.h = 1;
        frame.raw = vec![0, 0, 0, 255];
        ui.on_rgba(0, &mut frame);
        assert_eq!(
            execute(&session, Command::Screenshot).unwrap_err(),
            "not_approved"
        );
        ui.set_peer_info(&PeerInfo::default());
        assert_eq!(
            execute(&session, Command::Screenshot).unwrap_err(),
            "waiting_for_frame"
        );
        ui.on_rgba(0, &mut frame);
        assert!(execute(&session, Command::Screenshot).unwrap()["png"]
            .as_str()
            .unwrap()
            .starts_with("iVBOR"));
        *session.server_keyboard_enabled.write().unwrap() = true;
        session.lc.write().unwrap().get_config().view_only.v = false;
        assert_eq!(execute(&session, Command::Status).unwrap()["input"], true);
        *session.server_keyboard_enabled.write().unwrap() = false;
        assert_eq!(
            execute(&session, Command::Text { text: "a".into() }).unwrap_err(),
            "input_denied"
        );
        assert!(serde_json::from_str::<Command>(r#"{"op":"login","password":"invalid"}"#).is_err());
    }
}
