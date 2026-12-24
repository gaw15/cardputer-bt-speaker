use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

const DEFAULT_ALIAS: &str = "CardputerZero-Speaker";
const VOLUME_MAX: u32 = 150;

/// Everything needed to undo speaker mode.
///
/// It is written to disk as soon as it is captured and whenever it changes, so
/// that if the app dies while the mode is on, the next ON/OFF can still roll
/// back to the user's original settings.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SavedState {
    pub powered: Option<bool>,
    pub discoverable: Option<bool>,
    pub pairable: Option<bool>,
    pub discoverable_timeout: Option<u32>,
    pub alias: Option<String>,
    /// We changed the adapter alias and must put `alias` back.
    pub alias_changed: bool,
    pub dacl: Option<u32>,
    pub dacr: Option<u32>,
    pub speaker_switch: Option<bool>,
}

/// State the UI reads every frame. Kept apart from `Inner` so that reading it
/// never waits for a slow ON/OFF operation.
struct Shared {
    status: Mutex<String>,
    active: AtomicBool,
    log_file: PathBuf,
}

impl Shared {
    fn set_status(&self, msg: &str) {
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = msg.to_string();
        log_line(&self.log_file, msg);
    }
}

#[derive(Clone)]
pub struct Backend {
    inner: Arc<Mutex<Inner>>,
    shared: Arc<Shared>,
}

struct Router {
    stop: Arc<AtomicBool>,
    thread: thread::JoinHandle<()>,
    modules: Arc<Mutex<Vec<String>>>,
}

/// Owned by whoever runs an ON/OFF operation; held for its whole duration.
struct Inner {
    shared: Arc<Shared>,
    saved: Option<SavedState>,
    agent_proc: Option<Child>,
    bluealsa_proc: Option<Child>,
    bluealsa_aplay_proc: Option<Child>,
    router: Option<Router>,
    state_file: PathBuf,
}

impl Backend {
    pub fn new() -> Self {
        let state_dir = state_dir();
        let _ = fs::create_dir_all(&state_dir);
        let shared = Arc::new(Shared {
            status: Mutex::new("Ready. Press ON to enable speaker mode.".to_string()),
            active: AtomicBool::new(false),
            log_file: state_dir.join("bt-speaker.log"),
        });
        let state_file = state_dir.join("bluetooth_state.json");
        if state_file.is_file() {
            shared.set_status("Previous session did not exit cleanly. Press OFF to restore settings.");
        }
        Self {
            inner: Arc::new(Mutex::new(Inner {
                shared: shared.clone(),
                saved: None,
                agent_proc: None,
                bluealsa_proc: None,
                bluealsa_aplay_proc: None,
                router: None,
                state_file,
            })),
            shared,
        }
    }

    fn lock_inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn status(&self) -> String {
        self.shared.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn is_active(&self) -> bool {
        self.shared.active.load(Ordering::SeqCst)
    }

    pub fn turn_on(&self) -> Result<(), String> {
        let mut inner = self.lock_inner();
        if self.is_active() {
            return Ok(());
        }
        if !has_cmd("bluetoothctl") {
            inner.set_status("bluetoothctl not found. Install bluez.");
            return Err("bluetoothctl not found".into());
        }

        inner.set_status("Saving Bluetooth state...");
        inner.capture_saved_state();

        inner.set_status("Powering on Bluetooth adapter...");
        let (code, _, err) = run_cmd(inner.log(), &["rfkill", "unblock", "bluetooth"], 4, false);
        if code != 0 {
            log_line(inner.log(), &format!("rfkill unblock failed (needs root or rfkill group?): {err}"));
        }
        run_cmd(inner.log(), &["bluetoothctl", "power", "on"], 8, false);

        if read_bt_state(inner.log()).powered != Some(true) {
            inner.restore();
            inner.set_status("Bluetooth adapter did not power on. See log.");
            return Err("adapter did not power on".into());
        }

        inner.set_status(&format!("Setting name: {DEFAULT_ALIAS}"));
        run_cmd(inner.log(), &["bluetoothctl", "system-alias", DEFAULT_ALIAS], 6, false);
        inner.update_saved(|s| s.alias_changed = true);

        run_cmd(inner.log(), &["bluetoothctl", "pairable", "on"], 6, false);
        run_cmd(inner.log(), &["bluetoothctl", "discoverable-timeout", "0"], 6, false);
        run_cmd(inner.log(), &["bluetoothctl", "discoverable", "on"], 6, false);

        inner.start_agent();
        match sound_server(inner.log()) {
            Some(SoundServer::PipeWire) => {
                // WirePlumber links Bluetooth A2DP input to the default sink by
                // itself; an extra loopback would play the audio twice.
                log_line(inner.log(), "PipeWire detected; WirePlumber handles Bluetooth routing.");
            }
            Some(SoundServer::PulseAudio) => {
                inner.set_status("PulseAudio detected, configuring routing...");
                inner.start_pulse_router();
            }
            None if has_cmd("bluealsa") => inner.start_bluealsa(),
            None => log_line(inner.log(), "PipeWire/PulseAudio/BlueALSA not found. Audio may not work."),
        }

        inner.boost_es8389();

        self.shared.active.store(true, Ordering::SeqCst);
        inner.set_status("Bluetooth speaker mode enabled. Device is discoverable.");
        Ok(())
    }

    pub fn turn_off(&self) -> Result<(), String> {
        let mut inner = self.lock_inner();
        self.turn_off_locked(&mut inner);
        Ok(())
    }

    fn turn_off_locked(&self, inner: &mut Inner) {
        if !self.is_active() && inner.saved.is_none() {
            match load_saved_state(&inner.state_file) {
                Some(state) => {
                    inner.set_status("Restoring settings from previous session...");
                    inner.saved = Some(state);
                }
                None => {
                    inner.stop_processes();
                    inner.set_status("Speaker mode is already off.");
                    return;
                }
            }
        } else {
            inner.set_status("Turning off Bluetooth speaker mode...");
        }

        inner.restore();
        self.shared.active.store(false, Ordering::SeqCst);
        inner.set_status("Mode off. Settings restored.");
    }

    /// Called on exit: undo speaker mode if it is on, and stop child processes.
    pub fn cleanup(&self) {
        let mut inner = self.lock_inner();
        if self.is_active() {
            self.turn_off_locked(&mut inner);
        } else {
            inner.stop_processes();
        }
    }

    pub fn get_volume(&self) -> Option<u32> {
        get_volume_impl(&self.shared.log_file)
    }

    pub fn change_volume(&self, delta: i32) -> Option<u32> {
        change_volume_impl(&self.shared.log_file, delta)
    }
}

impl Default for Backend {
    fn default() -> Self {
        Self::new()
    }
}

impl Inner {
    fn log(&self) -> &Path {
        &self.shared.log_file
    }

    fn set_status(&self, msg: &str) {
        self.shared.set_status(msg);
    }

    /// Take the snapshot to restore later. A snapshot left by a crashed session
    /// wins over the current adapter state, which is already modified.
    fn capture_saved_state(&mut self) {
        if self.saved.is_some() {
            return;
        }
        if let Some(state) = load_saved_state(&self.state_file) {
            log_line(self.log(), "Found saved state from previous session; keeping it.");
            self.saved = Some(state);
            return;
        }
        let state = read_bt_state(self.log());
        self.saved = Some(state);
        self.persist_saved();
    }

    fn update_saved(&mut self, f: impl FnOnce(&mut SavedState)) {
        if let Some(s) = self.saved.as_mut() {
            f(s);
        }
        self.persist_saved();
    }

    fn persist_saved(&self) {
        let Some(state) = self.saved.as_ref() else { return };
        if let Ok(json) = serde_json::to_string_pretty(state) {
            if let Err(e) = fs::write(&self.state_file, json) {
                log_line(self.log(), &format!("Could not write state file: {e}"));
            }
        }
    }

    fn stop_processes(&mut self) {
        self.stop_router();
        self.stop_bluealsa();
        self.stop_agent();
    }

    /// Undo everything speaker mode changed, using the saved snapshot.
    fn restore(&mut self) {
        self.stop_processes();
        let saved = self.saved.take().or_else(|| load_saved_state(&self.state_file));
        if let Some(state) = saved.as_ref() {
            self.restore_es8389(state);
        }
        disconnect_connected_devices(self.log());

        run_cmd(self.log(), &["bluetoothctl", "discoverable", "off"], 6, false);
        run_cmd(self.log(), &["bluetoothctl", "pairable", "off"], 6, false);

        if let Some(state) = saved {
            if state.alias_changed {
                if let Some(alias) = state.alias.as_ref() {
                    run_cmd(self.log(), &["bluetoothctl", "system-alias", alias], 6, false);
                }
            }
            if let Some(t) = state.discoverable_timeout {
                run_cmd(self.log(), &["bluetoothctl", "discoverable-timeout", &t.to_string()], 6, false);
            }
            if state.discoverable == Some(true) {
                run_cmd(self.log(), &["bluetoothctl", "discoverable", "on"], 6, false);
            }
            if state.pairable == Some(true) {
                run_cmd(self.log(), &["bluetoothctl", "pairable", "on"], 6, false);
            }
            if let Some(v) = state.powered {
                run_cmd(self.log(), &["bluetoothctl", "power", if v { "on" } else { "off" }], 8, false);
            }
        }
        let _ = fs::remove_file(&self.state_file);
    }

    fn start_agent(&mut self) {
        self.stop_agent();
        if has_cmd("bt-agent") {
            self.set_status("Starting bt-agent...");
            match Command::new("bt-agent")
                .arg("--capability=NoInputNoOutput")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(child) => {
                    self.agent_proc = Some(child);
                    return;
                }
                Err(e) => log_line(self.log(), &format!("bt-agent failed: {e}")),
            }
        }
        self.set_status("Starting bluetoothctl agent...");
        match Command::new("bluetoothctl")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(mut child) => {
                let stdin = child.stdin.take();
                let stdout = child.stdout.take();
                let stderr = child.stderr.take();

                if let (Some(mut stdin), Some(stdout)) = (stdin, stdout) {
                    let _ = stdin.write_all(b"agent NoInputNoOutput\ndefault-agent\n");
                    let _ = stdin.flush();
                    spawn_agent_responder(stdout, stdin, self.log().to_path_buf());
                }
                // Drain stderr so the child never blocks on a full pipe.
                if let Some(stderr) = stderr {
                    thread::spawn(move || {
                        for _ in BufReader::new(stderr).lines() {}
                    });
                }
                self.agent_proc = Some(child);
            }
            Err(e) => log_line(self.log(), &format!("bluetoothctl agent failed: {e}")),
        }
    }

    fn stop_agent(&mut self) {
        kill_child(&mut self.agent_proc);
    }

    fn start_bluealsa(&mut self) {
        self.stop_bluealsa();
        self.set_status("Starting BlueALSA A2DP sink...");
        match Command::new("bluealsa")
            .args(["-p", "a2dp-sink"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => self.bluealsa_proc = Some(child),
            Err(e) => {
                log_line(self.log(), &format!("bluealsa failed: {e}"));
                return;
            }
        }
        thread::sleep(Duration::from_millis(500));
        if has_cmd("bluealsa-aplay") {
            match Command::new("bluealsa-aplay")
                .arg("00:00:00:00:00:00")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(child) => self.bluealsa_aplay_proc = Some(child),
                Err(e) => log_line(self.log(), &format!("bluealsa-aplay failed: {e}")),
            }
        }
    }

    fn stop_bluealsa(&mut self) {
        kill_child(&mut self.bluealsa_aplay_proc);
        kill_child(&mut self.bluealsa_proc);
    }

    fn start_pulse_router(&mut self) {
        self.stop_router();
        let stop = Arc::new(AtomicBool::new(false));
        let modules = Arc::new(Mutex::new(Vec::new()));
        let (stop_t, modules_t) = (stop.clone(), modules.clone());
        let log_file = self.log().to_path_buf();

        let thread = thread::spawn(move || {
            while !stop_t.load(Ordering::Relaxed) {
                if let Some(sink) = default_sink(&log_file) {
                    for source in bluez_sources(&log_file) {
                        ensure_loopback(&log_file, &modules_t, &source, &sink);
                    }
                }
                for _ in 0..30 {
                    if stop_t.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        });
        self.router = Some(Router { stop, thread, modules });
    }

    fn stop_router(&mut self) {
        let Some(router) = self.router.take() else { return };
        router.stop.store(true, Ordering::Relaxed);
        let _ = router.thread.join();
        let ids = std::mem::take(&mut *router.modules.lock().unwrap_or_else(|e| e.into_inner()));
        for id in ids {
            run_cmd(self.log(), &["pactl", "unload-module", &id], 4, false);
        }
    }

    fn boost_es8389(&mut self) {
        let Some(card) = find_es8389_card(self.log()) else { return };
        let log = self.log().to_path_buf();
        let dacl = get_amixer_percent(&log, &card, "DACL");
        let dacr = get_amixer_percent(&log, &card, "DACR");
        let speaker = get_amixer_switch(&log, &card, "Speaker");
        // Keep values from an earlier (crashed) session: they are the originals.
        self.update_saved(|s| {
            s.dacl = s.dacl.or(dacl);
            s.dacr = s.dacr.or(dacr);
            s.speaker_switch = s.speaker_switch.or(speaker);
        });
        log_line(&log, &format!("Boosting ES8389 (card {card}) DACL/DACR to 100%"));
        run_cmd(&log, &["amixer", "-c", &card, "sset", "DACL", "100%"], 4, false);
        run_cmd(&log, &["amixer", "-c", &card, "sset", "DACR", "100%"], 4, false);
        run_cmd(&log, &["amixer", "-c", &card, "sset", "Speaker", "on"], 4, false);
    }

    fn restore_es8389(&self, state: &SavedState) {
        if state.dacl.is_none() && state.dacr.is_none() && state.speaker_switch.is_none() {
            return;
        }
        let Some(card) = find_es8389_card(self.log()) else { return };
        for (control, value) in [("DACL", state.dacl), ("DACR", state.dacr)] {
            if let Some(v) = value {
                log_line(self.log(), &format!("Restoring ES8389 {control} to {v}%"));
                run_cmd(self.log(), &["amixer", "-c", &card, "sset", control, &format!("{v}%")], 4, false);
            }
        }
        if let Some(on) = state.speaker_switch {
            run_cmd(self.log(), &["amixer", "-c", &card, "sset", "Speaker", if on { "on" } else { "off" }], 4, false);
        }
    }
}

fn kill_child(slot: &mut Option<Child>) {
    if let Some(mut child) = slot.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Answer bluetoothctl agent prompts. They end without a newline
/// ("Confirm passkey 123456 (yes/no): "), so scan raw output, not lines.
fn spawn_agent_responder(mut stdout: ChildStdout, mut stdin: ChildStdin, log_file: PathBuf) {
    thread::spawn(move || {
        let mut buf = [0u8; 512];
        let mut pending = String::new();
        loop {
            let n = match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            pending.push_str(&String::from_utf8_lossy(&buf[..n]).to_lowercase());
            let reply: Option<&[u8]> = if pending.contains("(yes/no)") {
                Some(b"yes\n")
            } else if pending.contains("enter pin code") || pending.contains("enter passkey") {
                Some(b"0000\n")
            } else {
                None
            };
            if let Some(reply) = reply {
                log_line(&log_file, "Auto-answering bluetooth pairing prompt");
                let _ = stdin.write_all(reply);
                let _ = stdin.flush();
                pending.clear();
                continue;
            }
            // Keep only the unfinished last line.
            if let Some(pos) = pending.rfind('\n') {
                pending.drain(..=pos);
            }
            if pending.len() > 4096 {
                pending.clear();
            }
        }
    });
}

fn state_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_STATE_HOME") {
        return PathBuf::from(xdg).join("bt-speaker");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".local/state/bt-speaker");
    }
    PathBuf::from(".bt-speaker")
}

fn log_line(log_file: &Path, msg: &str) {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let line = format!("[{ts}] {msg}");
    println!("{line}");
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(log_file) {
        let _ = writeln!(f, "{line}");
    }
}

fn has_cmd(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths)
                .any(|p| p.join(name).is_file() || p.join(format!("{name}.exe")).is_file())
        })
        .unwrap_or(false)
}

fn run_cmd(log_file: &Path, cmd: &[&str], timeout_secs: u64, quiet: bool) -> (i32, String, String) {
    if !quiet {
        log_line(log_file, &format!("$ {}", cmd.join(" ")));
    }
    let mut command = Command::new(cmd[0]);
    command
        .args(&cmd[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            if !quiet {
                log_line(log_file, &format!("  command error: {e}"));
            }
            return (127, String::new(), e.to_string());
        }
    };

    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let output = child.wait_with_output().unwrap_or_else(|_| std::process::Output {
                    status,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                });
                let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                if !quiet {
                    if !stdout.is_empty() {
                        log_line(log_file, &format!("  stdout: {stdout}"));
                    }
                    if !stderr.is_empty() {
                        log_line(log_file, &format!("  stderr: {stderr}"));
                    }
                }
                return (output.status.code().unwrap_or(1), stdout, stderr);
            }
            Ok(None) => {
                if start.elapsed() > Duration::from_secs(timeout_secs) {
                    let _ = child.kill();
                    let _ = child.wait();
                    if !quiet {
                        log_line(log_file, "  timeout");
                    }
                    return (124, String::new(), "timeout".into());
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                if !quiet {
                    log_line(log_file, &format!("  wait error: {e}"));
                }
                return (1, String::new(), e.to_string());
            }
        }
    }
}

fn read_bt_state(log_file: &Path) -> SavedState {
    let (_, out, _) = run_cmd(log_file, &["bluetoothctl", "show"], 6, true);
    let mut state = SavedState::default();
    for line in out.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("Powered:") {
            state.powered = Some(v.trim().eq_ignore_ascii_case("yes"));
        } else if let Some(v) = line.strip_prefix("DiscoverableTimeout:") {
            state.discoverable_timeout = parse_bt_number(v);
        } else if let Some(v) = line.strip_prefix("Discoverable:") {
            state.discoverable = Some(v.trim().eq_ignore_ascii_case("yes"));
        } else if let Some(v) = line.strip_prefix("Pairable:") {
            state.pairable = Some(v.trim().eq_ignore_ascii_case("yes"));
        } else if let Some(v) = line.strip_prefix("Alias:") {
            state.alias = Some(v.trim().to_string());
        }
    }
    state
}

/// Parses "0x000000b4 (180)", "0x000000b4" or "180".
fn parse_bt_number(s: &str) -> Option<u32> {
    let s = s.trim();
    if let (Some(a), Some(b)) = (s.find('('), s.find(')')) {
        if a < b {
            return s[a + 1..b].trim().parse().ok();
        }
    }
    if let Some(hex) = s.strip_prefix("0x") {
        return u32::from_str_radix(hex, 16).ok();
    }
    s.parse().ok()
}

fn load_saved_state(path: &Path) -> Option<SavedState> {
    let data = fs::read_to_string(path).ok()?;
    serde_json::from_str(&data).ok()
}

enum SoundServer {
    PipeWire,
    PulseAudio,
}

fn sound_server(log_file: &Path) -> Option<SoundServer> {
    if !has_cmd("pactl") {
        return None;
    }
    let (code, out, _) = run_cmd(log_file, &["pactl", "info"], 4, true);
    if code != 0 {
        return None;
    }
    // PipeWire's pactl reports "Server Name: PulseAudio (on PipeWire x.y.z)".
    if out.contains("PipeWire") {
        Some(SoundServer::PipeWire)
    } else {
        Some(SoundServer::PulseAudio)
    }
}

fn default_sink(log_file: &Path) -> Option<String> {
    let (code, out, _) = run_cmd(log_file, &["pactl", "get-default-sink"], 4, true);
    if code == 0 && !out.trim().is_empty() {
        return Some(out.trim().to_string());
    }
    let (code, out, _) = run_cmd(log_file, &["pactl", "info"], 4, true);
    if code == 0 {
        for line in out.lines() {
            if let Some(v) = line.trim().strip_prefix("Default Sink:") {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

fn bluez_sources(log_file: &Path) -> Vec<String> {
    let (code, out, _) = run_cmd(log_file, &["pactl", "list", "sources", "short"], 4, true);
    if code != 0 {
        return vec![];
    }
    out.lines()
        .filter_map(|line| {
            let name = line.split_whitespace().nth(1)?;
            name.starts_with("bluez_source").then(|| name.to_string())
        })
        .collect()
}

fn ensure_loopback(log_file: &Path, modules: &Arc<Mutex<Vec<String>>>, source: &str, sink: &str) {
    let source_arg = format!("source={source}");
    let (code, out, _) = run_cmd(log_file, &["pactl", "list", "modules", "short"], 4, true);
    if code == 0
        && out
            .lines()
            .any(|l| l.contains("module-loopback") && l.split_whitespace().any(|t| t == source_arg))
    {
        return;
    }
    log_line(log_file, &format!("Routing {source} -> {sink}"));
    let sink_arg = format!("sink={sink}");
    let args = [
        "pactl",
        "load-module",
        "module-loopback",
        source_arg.as_str(),
        sink_arg.as_str(),
        "latency_msec=60",
        "source_dont_move=true",
        "sink_dont_move=true",
    ];
    let (code, out, _) = run_cmd(log_file, &args, 6, false);
    let id = out.trim();
    if code == 0 && !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
        let mut mods = modules.lock().unwrap_or_else(|e| e.into_inner());
        if !mods.iter().any(|m| m == id) {
            mods.push(id.to_string());
        }
    }
}

fn get_volume_impl(log_file: &Path) -> Option<u32> {
    if has_cmd("pactl") {
        let (code, out, _) = run_cmd(log_file, &["pactl", "get-sink-volume", "@DEFAULT_SINK@"], 4, true);
        if code == 0 {
            if let Some(vol) = parse_percent(&out) {
                return Some(vol);
            }
        }
    }
    if has_cmd("wpctl") {
        let (code, out, _) = run_cmd(log_file, &["wpctl", "get-volume", "@DEFAULT_AUDIO_SINK@"], 4, true);
        if code == 0 {
            // "Volume: 0.35" or "Volume: 0.35 [MUTED]"
            for tok in out.split_whitespace() {
                if let Ok(v) = tok.parse::<f32>() {
                    return Some((v * 100.0).round().max(0.0) as u32);
                }
            }
        }
    }
    if has_cmd("amixer") {
        let (code, out, _) = run_cmd(log_file, &["amixer", "get", "Master"], 4, true);
        if code == 0 {
            if let Some(vol) = parse_percent(&out) {
                return Some(vol);
            }
        }
    }
    None
}

fn change_volume_impl(log_file: &Path, delta: i32) -> Option<u32> {
    let delta = delta.clamp(-20, 20);
    let max_arg = format!("{VOLUME_MAX}%");
    let (set_cmd, step): (&[&str], String) = if has_cmd("pactl") {
        let sign = if delta >= 0 { "+" } else { "" };
        (&["pactl", "set-sink-volume", "@DEFAULT_SINK@"], format!("{sign}{delta}%"))
    } else if has_cmd("wpctl") {
        let sign = if delta >= 0 { "+" } else { "-" };
        (&["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@"], format!("{}%{sign}", delta.abs()))
    } else if has_cmd("amixer") {
        // ALSA's hardware range already tops out at 100%.
        let sign = if delta >= 0 { "+" } else { "-" };
        (&["amixer", "set", "Master"], format!("{}%{sign}", delta.abs()))
    } else {
        return None;
    };

    let mut args = set_cmd.to_vec();
    args.push(&step);
    run_cmd(log_file, &args, 4, false);
    let vol = get_volume_impl(log_file);
    if matches!(vol, Some(v) if v > VOLUME_MAX) {
        let mut args = set_cmd.to_vec();
        args.push(&max_arg);
        run_cmd(log_file, &args, 4, false);
        return Some(VOLUME_MAX);
    }
    vol
}

/// First percentage in the text: "50%" (pactl) or "[50%]" (amixer).
fn parse_percent(s: &str) -> Option<u32> {
    s.split_whitespace()
        .filter_map(|tok| tok.trim_matches(|c| c == '[' || c == ']' || c == ',').strip_suffix('%'))
        .find_map(|num| num.parse::<u32>().ok())
}

fn find_es8389_card(log_file: &Path) -> Option<String> {
    if !has_cmd("amixer") {
        return None;
    }
    ["1", "0", "2", "3"].into_iter().find_map(|card| {
        let (code, out, _) = run_cmd(log_file, &["amixer", "-c", card, "scontrols"], 4, true);
        (code == 0 && out.contains("'DACL'") && out.contains("'DACR'")).then(|| card.to_string())
    })
}

fn get_amixer_percent(log_file: &Path, card: &str, control: &str) -> Option<u32> {
    let (code, out, _) = run_cmd(log_file, &["amixer", "-c", card, "sget", control], 4, true);
    if code != 0 {
        return None;
    }
    parse_percent(&out)
}

fn get_amixer_switch(log_file: &Path, card: &str, control: &str) -> Option<bool> {
    let (code, out, _) = run_cmd(log_file, &["amixer", "-c", card, "sget", control], 4, true);
    if code != 0 {
        return None;
    }
    if out.contains("[on]") {
        Some(true)
    } else if out.contains("[off]") {
        Some(false)
    } else {
        None
    }
}

fn disconnect_connected_devices(log_file: &Path) {
    let parse_macs = |out: &str| -> Vec<String> {
        out.lines()
            .filter_map(|line| {
                let mut parts = line.split_whitespace();
                (parts.next() == Some("Device")).then(|| parts.next().map(str::to_string)).flatten()
            })
            .collect()
    };

    let (code, out, _) = run_cmd(log_file, &["bluetoothctl", "devices", "Connected"], 6, false);
    let mut macs = if code == 0 { parse_macs(&out) } else { Vec::new() };
    if macs.is_empty() {
        // Older bluez has no "devices Connected" filter: check each device.
        let (code, out, _) = run_cmd(log_file, &["bluetoothctl", "devices"], 6, true);
        if code == 0 {
            macs = parse_macs(&out)
                .into_iter()
                .filter(|mac| {
                    let (c, info, _) = run_cmd(log_file, &["bluetoothctl", "info", mac], 4, true);
                    c == 0 && info.lines().any(|l| l.trim().eq_ignore_ascii_case("Connected: yes"))
                })
                .collect();
        }
    }
    for mac in macs {
        log_line(log_file, &format!("Disconnecting {mac}"));
        run_cmd(log_file, &["bluetoothctl", "disconnect", &mac], 8, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_from_pactl() {
        let out = "Volume: front-left: 32768 /  50% / -18.06 dB,   front-right: 32768 /  50% / -18.06 dB";
        assert_eq!(parse_percent(out), Some(50));
    }

    #[test]
    fn percent_from_amixer() {
        let out = "Simple mixer control 'DACL',0\n  Mono: Playback 190 [81%] [-11.50dB]";
        assert_eq!(parse_percent(out), Some(81));
    }

    #[test]
    fn percent_above_100_not_clamped() {
        assert_eq!(parse_percent("front-left: 1 / 160% / 1 dB"), Some(160));
    }

    #[test]
    fn bt_numbers() {
        assert_eq!(parse_bt_number(" 0x000000b4 (180)"), Some(180));
        assert_eq!(parse_bt_number("0x000000b4"), Some(180));
        assert_eq!(parse_bt_number("0"), Some(0));
    }

    #[test]
    fn old_state_file_still_loads() {
        let old = r#"{"powered":true,"discoverable":false,"pairable":true,"alias":"pi"}"#;
        let s: SavedState = serde_json::from_str(old).unwrap();
        assert_eq!(s.alias.as_deref(), Some("pi"));
        assert!(!s.alias_changed);
        assert_eq!(s.dacl, None);
    }
}
