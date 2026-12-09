//! The TUI's connection to the daemon: requests plus a live event stream
//! read by a background thread.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use crate::ipc::{Client, DaemonStatus, Event, Request, Response};
use crate::paths::Paths;

pub trait DaemonLink {
    /// Send a request; `autostart` starts the daemon if it is not running.
    fn request(&mut self, req: Request, autostart: bool) -> Result<Response, String>;
    /// Updates since the last call: a full status after (re)connecting, then events.
    fn poll(&mut self) -> Vec<Update>;
    fn connected(&self) -> bool;
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum Update {
    Snapshot(DaemonStatus),
    Event(Event),
    Disconnected,
}

pub struct RealLink {
    paths: Paths,
    library: PathBuf,
    client: Option<Client>,
    events: Option<Receiver<Update>>,
    connected: bool,
    /// Throttle reconnect attempts while the daemon is down.
    next_try: std::time::Instant,
}

impl RealLink {
    pub fn new(paths: Paths, library: PathBuf) -> Self {
        Self {
            paths,
            library,
            client: None,
            events: None,
            connected: false,
            next_try: std::time::Instant::now(),
        }
    }

    fn subscribe(&mut self) {
        // An event stream may stay quiet for hours: no read timeout here.
        let Ok(mut sub) = Client::connect_timeout(&self.paths.daemon_socket(), None) else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            // The answer to Subscribe is a full snapshot; events follow.
            match sub.request(&Request::Subscribe) {
                Ok(Response::Status(s)) => {
                    if tx.send(Update::Snapshot(s)).is_err() {
                        return;
                    }
                }
                _ => {
                    let _ = tx.send(Update::Disconnected);
                    return;
                }
            }
            loop {
                match sub.read_response() {
                    Ok(Response::Event(e)) => {
                        if tx.send(Update::Event(e)).is_err() {
                            return;
                        }
                    }
                    Ok(Response::Status(s)) => {
                        if tx.send(Update::Snapshot(s)).is_err() {
                            return;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => {
                        let _ = tx.send(Update::Disconnected);
                        return;
                    }
                }
            }
        });
        self.events = Some(rx);
        self.connected = true;
    }
}

impl DaemonLink for RealLink {
    fn request(&mut self, req: Request, autostart: bool) -> Result<Response, String> {
        if self.client.is_none() {
            match crate::ipc::connect_or_spawn(&self.paths, &self.library, autostart) {
                Ok(Some((c, _))) => self.client = Some(c),
                Ok(None) => return Err(t!("демон не запущен", "the daemon is not running").into()),
                Err(e) => return Err(format!("{e:#}")),
            }
        }
        // Just started the daemon? Listen at once: its first event may be a question for us.
        if self.events.is_none() {
            self.next_try = std::time::Instant::now();
        }
        let client = self.client.as_mut().expect("connected");
        match client.request(&req) {
            Ok(r) => Ok(r),
            Err(e) => {
                self.client = None;
                Err(tf!(
                    "связь с демоном потеряна: {e:#}",
                    "lost the daemon connection: {e:#}"
                ))
            }
        }
    }

    fn poll(&mut self) -> Vec<Update> {
        let mut out = Vec::new();
        if self.events.is_none() && std::time::Instant::now() >= self.next_try {
            self.next_try = std::time::Instant::now() + std::time::Duration::from_secs(1);
            if self.client.is_none() {
                self.client = Client::connect(&self.paths.daemon_socket()).ok();
            }
            if self.client.is_some() {
                self.subscribe();
            }
        }
        if let Some(rx) = &self.events {
            loop {
                match rx.try_recv() {
                    Ok(Update::Disconnected) | Err(TryRecvError::Disconnected) => {
                        self.events = None;
                        self.client = None;
                        self.connected = false;
                        out.push(Update::Disconnected);
                        break;
                    }
                    Ok(u) => out.push(u),
                    Err(TryRecvError::Empty) => break,
                }
            }
        }
        out
    }

    fn connected(&self) -> bool {
        self.connected
    }
}
