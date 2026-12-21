//! Lightweight Unix domain socket IPC for Hyprland keybinds, Noctalia hooks & CLI control.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::thread;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use smithay_client_toolkit::reexports::calloop::channel::{self, Channel};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum IpcCommand {
    Toggle,
    Open { tab: Option<String> },
    Close,
    Hide,
    Show,
    ToggleHide,
    Tab { target: String },
    Mode { style: String },
    Settings,
    ToggleTab { tab: String },
    Opacity { percent: u8 },
    LowProfile { mode: String },
    TopOffset { pixels: u8 },
    ShelfAdd { paths: Vec<String> },
    ShelfClear,
    ShelfList,
    Timer { action: String },
    PlayerList,
    PlayerSet { target: String },
    IgnoreBrowsers { enabled: bool },
    LyricsSource { provider: String },
    LyricsClearCache,
    ReloadTheme,
    ReloadConfig,
    Status,
    Quit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    pub message: String,
}

pub fn socket_path() -> PathBuf {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(runtime).join("rustxia-island.sock")
}

pub fn spawn_ipc_server() -> Result<Channel<(IpcCommand, UnixStream)>> {
    let path = socket_path();
    if path.exists() {
        let _ = fs::remove_file(&path);
    }

    let listener = UnixListener::bind(&path)
        .with_context(|| format!("Failed to bind IPC socket {}", path.display()))?;
    let (tx, rx) = channel::channel::<(IpcCommand, UnixStream)>();

    thread::Builder::new()
        .name("rustxia-ipc".into())
        .spawn(move || {
            for incoming in listener.incoming() {
                let Ok(stream) = incoming else {
                    continue;
                };
                let Ok(reader_stream) = stream.try_clone() else {
                    continue;
                };
                let mut reader = BufReader::new(reader_stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_ok() {
                    if let Ok(cmd) = serde_json::from_str::<IpcCommand>(line.trim()) {
                        let _ = tx.send((cmd, stream));
                    }
                }
            }
        })
        .context("Failed to spawn IPC listener thread")?;

    Ok(rx)
}

pub fn send_response(mut stream: UnixStream, resp: &IpcResponse) {
    if let Ok(mut json) = serde_json::to_string(resp) {
        json.push('\n');
        let _ = stream.write_all(json.as_bytes());
    }
}

pub fn send_command(cmd: &IpcCommand) -> Result<IpcResponse> {
    let path = socket_path();
    let mut stream = UnixStream::connect(&path).with_context(|| {
        format!(
            "Could not connect to rustxia-island daemon at {} (is `rustxia-island daemon` running?)",
            path.display()
        )
    })?;

    let mut payload = serde_json::to_string(cmd)?;
    payload.push('\n');
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;

    let resp: IpcResponse = serde_json::from_str(line.trim())
        .with_context(|| format!("Invalid response from daemon: {}", line.trim()))?;
    Ok(resp)
}
