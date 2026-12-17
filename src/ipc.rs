use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::config::AppConfig;
use crate::engine::{EngineSnapshot, RecorderEngine};
use crate::match_detector::SupportedGameInfo;
use crate::storage::RecordingItem;
use crate::watcher::WindowProcess;

#[derive(Serialize, Deserialize)]
struct IpcEnvelope {
    secret: String,
    req: IpcRequest,
}

#[derive(Serialize, Deserialize)]
enum IpcRequest {
    Snapshot,
    Recordings,
    Processes,
    StartManual {
        label: Option<String>,
        hwnd: Option<isize>,
    },
    Stop,
    RefreshRecordings,
    RefreshProcesses,
    UpdateConfig(AppConfig),
    AddWatch(String),
    RemoveWatch(String),
    SupportedGames,
    RescanGames,
    DetectNow,
}

#[derive(Serialize, Deserialize)]
enum IpcResponse {
    Snapshot(EngineSnapshot),
    Recordings(Vec<RecordingItem>),
    Processes(Vec<WindowProcess>),
    SupportedGames(Vec<SupportedGameInfo>),
    DetectStatus(Option<String>),
    Ok,
    Err(String),
}

/// Start a lightweight localhost-only IPC server in the tray host process.
/// Returns `(port, secret)`.
pub fn start_ipc_server(engine: RecorderEngine) -> Result<(u16, String), String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("绑定本地 IPC 端口失败: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("获取 IPC 端口失败: {e}"))?
        .port();

    let secret = format!(
        "{:x}{:x}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let srv_secret = secret.clone();

    thread::Builder::new()
        .name("cliplite-ipc".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let eng = engine.clone();
                let sec = srv_secret.clone();
                // Handle each IPC request concurrently so slow operations (e.g. MP4 Finalize on Stop)
                // never block UI Snapshot polling.
                let _ = thread::Builder::new()
                    .name("cliplite-ipc-req".into())
                    .spawn(move || {
                        let _ = handle_conn(stream, &eng, &sec);
                    });
            }
        })
        .map_err(|e| format!("启动 IPC 线程失败: {e}"))?;

    Ok((port, secret))
}

fn handle_conn(mut stream: TcpStream, engine: &RecorderEngine, expected_secret: &str) -> Result<(), ()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(stream.try_clone().map_err(|_| ())?);
    let mut line = String::new();
    reader.read_line(&mut line).map_err(|_| ())?;

    let resp = match serde_json::from_str::<IpcEnvelope>(&line) {
        Ok(env) if env.secret == expected_secret => match env.req {
            IpcRequest::Snapshot => IpcResponse::Snapshot(engine.snapshot()),
            IpcRequest::Recordings => IpcResponse::Recordings(engine.recordings()),
            IpcRequest::Processes => IpcResponse::Processes(engine.processes()),
            IpcRequest::StartManual { label, hwnd } => match engine.start_manual(label, hwnd) {
                Ok(()) => IpcResponse::Ok,
                Err(e) => IpcResponse::Err(e),
            },
            IpcRequest::Stop => {
                engine.stop_recording();
                IpcResponse::Ok
            }
            IpcRequest::RefreshRecordings => {
                engine.refresh_recordings();
                IpcResponse::Ok
            }
            IpcRequest::RefreshProcesses => {
                engine.refresh_processes();
                IpcResponse::Ok
            }
            IpcRequest::UpdateConfig(cfg) => match engine.update_config(cfg) {
                Ok(()) => IpcResponse::Ok,
                Err(e) => IpcResponse::Err(e),
            },
            IpcRequest::AddWatch(exe) => match engine.add_watchlist_game(exe) {
                Ok(()) => IpcResponse::Ok,
                Err(e) => IpcResponse::Err(e),
            },
            IpcRequest::RemoveWatch(exe) => match engine.remove_watchlist_game(&exe) {
                Ok(()) => IpcResponse::Ok,
                Err(e) => IpcResponse::Err(e),
            },
            IpcRequest::SupportedGames => IpcResponse::SupportedGames(engine.supported_games()),
            IpcRequest::RescanGames => IpcResponse::SupportedGames(engine.rescan_supported_games()),
            IpcRequest::DetectNow => {
                IpcResponse::DetectStatus(engine.detect_and_start_if_in_game())
            }
        },
        _ => IpcResponse::Err("unauthorized".into()),
    };

    if let Ok(mut out) = serde_json::to_string(&resp) {
        out.push('\n');
        let _ = stream.write_all(out.as_bytes());
    }
    Ok(())
}

/// Thin drop-in client used by the on-demand GPUI `--ui` child process.
#[derive(Clone)]
pub struct RemoteEngine {
    port: u16,
    secret: String,
}

impl RemoteEngine {
    pub fn from_env() -> Option<Self> {
        let port = std::env::var("CLIPLITE_IPC_PORT").ok()?.parse::<u16>().ok()?;
        let secret = std::env::var("CLIPLITE_IPC_SECRET").ok()?;
        Some(Self { port, secret })
    }

    fn call(&self, req: IpcRequest) -> Result<IpcResponse, String> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port))
            .map_err(|e| format!("无法连接常驻后台引擎: {e}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

        let mut payload = serde_json::to_string(&IpcEnvelope {
            secret: self.secret.clone(),
            req,
        })
        .map_err(|e| e.to_string())?;
        payload.push('\n');
        stream
            .write_all(payload.as_bytes())
            .map_err(|e| format!("发送指令失败: {e}"))?;

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|e| format!("读取引擎响应失败: {e}"))?;
        serde_json::from_str(&line).map_err(|e| format!("解析响应失败: {e}"))
    }

    pub fn try_snapshot(&self) -> Option<EngineSnapshot> {
        match self.call(IpcRequest::Snapshot) {
            Ok(IpcResponse::Snapshot(s)) => Some(s),
            _ => None,
        }
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        self.try_snapshot().unwrap_or_default()
    }

    pub fn recordings(&self) -> Vec<RecordingItem> {
        match self.call(IpcRequest::Recordings) {
            Ok(IpcResponse::Recordings(v)) => v,
            _ => Vec::new(),
        }
    }

    pub fn processes(&self) -> Vec<WindowProcess> {
        match self.call(IpcRequest::Processes) {
            Ok(IpcResponse::Processes(v)) => v,
            _ => Vec::new(),
        }
    }

    pub fn start_manual(&self, label: Option<String>, hwnd: Option<isize>) -> Result<(), String> {
        match self.call(IpcRequest::StartManual { label, hwnd })? {
            IpcResponse::Ok => Ok(()),
            IpcResponse::Err(e) => Err(e),
            _ => Err("意外响应".into()),
        }
    }

    pub fn stop_recording(&self) {
        let _ = self.call(IpcRequest::Stop);
    }

    pub fn refresh_recordings(&self) {
        let _ = self.call(IpcRequest::RefreshRecordings);
    }

    pub fn refresh_processes(&self) {
        let _ = self.call(IpcRequest::RefreshProcesses);
    }

    pub fn update_config(&self, cfg: AppConfig) -> Result<(), String> {
        match self.call(IpcRequest::UpdateConfig(cfg))? {
            IpcResponse::Ok => Ok(()),
            IpcResponse::Err(e) => Err(e),
            _ => Err("意外响应".into()),
        }
    }

    pub fn add_watchlist_game(&self, exe: String) -> Result<(), String> {
        match self.call(IpcRequest::AddWatch(exe))? {
            IpcResponse::Ok => Ok(()),
            IpcResponse::Err(e) => Err(e),
            _ => Err("意外响应".into()),
        }
    }

    pub fn remove_watchlist_game(&self, exe: &str) -> Result<(), String> {
        match self.call(IpcRequest::RemoveWatch(exe.to_string()))? {
            IpcResponse::Ok => Ok(()),
            IpcResponse::Err(e) => Err(e),
            _ => Err("意外响应".into()),
        }
    }

    pub fn supported_games(&self) -> Vec<SupportedGameInfo> {
        match self.call(IpcRequest::SupportedGames) {
            Ok(IpcResponse::SupportedGames(v)) => v,
            _ => Vec::new(),
        }
    }

    pub fn rescan_supported_games(&self) -> Vec<SupportedGameInfo> {
        match self.call(IpcRequest::RescanGames) {
            Ok(IpcResponse::SupportedGames(v)) => v,
            _ => Vec::new(),
        }
    }

    pub fn detect_and_start_if_in_game(&self) -> Option<String> {
        match self.call(IpcRequest::DetectNow) {
            Ok(IpcResponse::DetectStatus(msg)) => msg,
            _ => None,
        }
    }
}
