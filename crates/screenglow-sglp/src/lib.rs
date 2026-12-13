//! The embedded SGLP listener of ScreenGlow.
//!
//! [`GameServer`] runs [`sglp_server::Server`] inside the ScreenGlow process on its own thread
//! with a current-thread Tokio runtime, so network handling never blocks the interface, screen
//! capture, audio analysis, the lighting engine or device drivers. It is idle until the user
//! enables game integration, binds only to IPv4 loopback, authenticates games with a bearer
//! token kept in a user-only file, applies the user's per-game permissions, and shuts down
//! gracefully (GOODBYE to every session).
//!
//! The engine reads sessions through [`SglpLink`], an implementation of
//! [`screenglow_core::engine::backend::GameLink`]: it takes a bounded snapshot under the
//! server's short lock and never awaits. The controller wakes the engine only on structural
//! changes (sessions, freshness, events); new frames are read at the engine's own cadence.
//!
//! The protocol itself (framing, validation, heartbeats, latest-state delivery, event limits)
//! is entirely `sglp-server`; nothing here re-implements it.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use screenglow_core::engine::backend::GameLink;
use screenglow_core::game::{FieldShape, GameEvent, GameFrame, GameSession};
use screenglow_core::model::GameSettings;
use sglp_core::{EventLimits, Token};
use sglp_server::{Config, Server, SessionSnapshot};
use tokio::sync::Notify;

/// Connection attempts remembered for the permissions list.
const SEEN_CAPACITY: usize = 32;
/// Queued one-shot requests (revocations, rotations).
const REQUEST_CAPACITY: usize = 32;
/// How long a graceful shutdown waits for the engine to drop its brief server references.
const SHUTDOWN_WAIT: Duration = Duration::from_millis(200);

/// A callback run on the controller thread; it must return promptly.
pub type Notifier = Arc<dyn Fn() + Send + Sync>;

/// Listener state for the interface.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ServerState {
    /// Game integration is off; no socket is open.
    #[default]
    Disabled,
    /// Listening on the loopback endpoint.
    Listening(SocketAddrV4),
    /// The listener could not start (the message never contains the credential).
    Failed(String),
}

/// Outcome of a game's connection attempt as seen by the permission check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// The game was allowed to connect.
    Allowed,
    /// The game is blocked by the user.
    Blocked,
    /// The game is unknown and the user asked to approve new games first.
    AwaitingApproval,
}

/// A game that authenticated recently (self-declared metadata).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenApplication {
    /// Self-declared application ID.
    pub id: String,
    /// Self-declared application name.
    pub name: String,
    /// The last decision.
    pub admission: Admission,
    /// When it last tried to connect.
    pub at: Instant,
}

#[derive(Debug, Clone, PartialEq)]
struct Desired {
    enabled: bool,
    port: u16,
    allow_lighting: bool,
    allow_events: bool,
}

#[derive(Debug, Default)]
struct Policy {
    ask_new: bool,
    applications: BTreeMap<String, bool>,
    allow_events: bool,
}

impl Policy {
    fn admission(&self, application: &str) -> Admission {
        match self.applications.get(application) {
            Some(false) => Admission::Blocked,
            None if self.ask_new => Admission::AwaitingApproval,
            Some(true) | None => Admission::Allowed,
        }
    }
}

#[derive(Debug)]
enum Request {
    Revoke(String),
    Rotate,
}

struct Shared {
    desired: Mutex<Desired>,
    policy: Mutex<Policy>,
    requests: Mutex<VecDeque<Request>>,
    state: Mutex<ServerState>,
    seen: Mutex<Vec<SeenApplication>>,
    server: Mutex<Option<Arc<Server>>>,
    stop: Mutex<bool>,
    wake: Notify,
    token_path: PathBuf,
    credential_io: Mutex<()>,
    rotation: Mutex<Option<Result<(), String>>>,
    on_engine: Notifier,
    on_status: Notifier,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Shared")
            .field("token_path", &self.token_path)
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().expect("SGLP controller lock poisoned")
}

impl Shared {
    fn server(&self) -> Option<Arc<Server>> {
        lock(&self.server).clone()
    }

    fn set_state(&self, state: ServerState) {
        let changed = {
            let mut current = lock(&self.state);
            let changed = *current != state;
            *current = state;
            changed
        };
        if changed {
            (self.on_status)();
        }
    }

    /// The host's connection policy; runs on the I/O task and only takes short locks.
    fn authorize(&self, id: &str, name: &str) -> bool {
        let admission = lock(&self.policy).admission(id);
        {
            let mut seen = lock(&self.seen);
            seen.retain(|entry| entry.id != id);
            if seen.len() >= SEEN_CAPACITY {
                seen.remove(0);
            }
            seen.push(SeenApplication {
                id: id.to_owned(),
                name: name.chars().take(128).collect(),
                admission,
                at: Instant::now(),
            });
        }
        tracing::info!(application = id, policy_decision = ?admission, "game authorization policy evaluated");
        (self.on_status)();
        admission == Admission::Allowed
    }
}

/// The embedded SGLP listener and its controller thread.
///
/// Prefer [`GameServer::shutdown`]; dropping the handle also stops the listener and joins the
/// thread.
#[derive(Debug)]
pub struct GameServer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl GameServer {
    /// Starts the controller thread; nothing listens until [`GameServer::configure`] enables it.
    ///
    /// `token_path` is the user-only credential file (created on first enable).
    /// `on_engine` wakes the engine after structural session changes; `on_status` asks the
    /// interface to repaint after listener or permission changes.
    pub fn start(token_path: PathBuf, on_engine: Notifier, on_status: Notifier) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            desired: Mutex::new(Desired {
                enabled: false,
                port: 0,
                allow_lighting: false,
                allow_events: false,
            }),
            policy: Mutex::new(Policy::default()),
            requests: Mutex::new(VecDeque::new()),
            state: Mutex::new(ServerState::Disabled),
            seen: Mutex::new(Vec::new()),
            server: Mutex::new(None),
            stop: Mutex::new(false),
            wake: Notify::new(),
            token_path,
            credential_io: Mutex::new(()),
            rotation: Mutex::new(None),
            on_engine,
            on_status,
        });
        let worker = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("screenglow-sglp".to_owned())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
                match runtime {
                    Ok(runtime) => runtime.block_on(control(&worker)),
                    Err(error) => worker.set_state(ServerState::Failed(format!("runtime: {error}"))),
                }
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Applies the user's game settings: enables, disables or rebinds the listener and
    /// updates permissions. Sessions of games that became blocked are revoked.
    pub fn configure(&self, settings: &GameSettings) {
        *lock(&self.shared.desired) = Desired {
            enabled: settings.enabled,
            port: settings.port,
            allow_lighting: settings.allow_lighting,
            allow_events: settings.allow_events,
        };
        {
            let mut policy = lock(&self.shared.policy);
            policy.ask_new = settings.ask_new_games;
            policy.allow_events = settings.allow_events;
            policy.applications = settings
                .applications
                .iter()
                .map(|(id, application)| (id.clone(), application.allowed))
                .collect();
        }
        self.shared.wake.notify_one();
    }

    /// The engine's view of the listener.
    pub fn link(&self) -> SglpLink {
        SglpLink {
            shared: Arc::clone(&self.shared),
        }
    }

    /// The listener state.
    pub fn state(&self) -> ServerState {
        lock(&self.shared.state).clone()
    }

    /// Games that tried to connect recently, newest last.
    pub fn seen(&self) -> Vec<SeenApplication> {
        lock(&self.shared.seen).clone()
    }

    /// Closes one session; the game may reconnect unless the user blocks it.
    pub fn revoke_session(&self, id: &str) {
        self.request(Request::Revoke(id.to_owned()));
    }

    /// Replaces the credential: every session closes and games need the new token.
    pub fn rotate_credential(&self) {
        *lock(&self.shared.rotation) = None;
        self.request(Request::Rotate);
    }

    /// The result of the last completed rotation, with no credential contents.
    pub fn rotation_result(&self) -> Option<Result<(), String>> {
        lock(&self.shared.rotation).clone()
    }

    /// The user-only credential file games are paired with.
    pub fn token_path(&self) -> &Path {
        &self.shared.token_path
    }

    /// Reads the current credential for an explicit user action (for example, copying it to
    /// pair a game). Creates it if it does not exist yet. Never log the result.
    pub fn credential(&self) -> io::Result<Token> {
        let _credential = lock(&self.shared.credential_io);
        load_or_create(&self.shared.token_path)
    }

    fn request(&self, request: Request) {
        {
            let mut requests = lock(&self.shared.requests);
            if requests.len() < REQUEST_CAPACITY {
                requests.push_back(request);
            }
        }
        self.shared.wake.notify_one();
    }

    /// Stops the listener gracefully and joins the controller thread.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        *lock(&self.shared.stop) = true;
        self.shared.wake.notify_one();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("SGLP controller thread panicked");
        }
    }
}

impl Drop for GameServer {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.stop();
        }
    }
}

/// The engine's link to the embedded listener.
#[derive(Debug, Clone)]
pub struct SglpLink {
    shared: Arc<Shared>,
}

impl GameLink for SglpLink {
    fn sessions(&mut self, out: &mut Vec<GameSession>) {
        out.clear();
        let Some(server) = self.shared.server() else {
            return;
        };
        let now = tokio::time::Instant::now();
        out.extend(server.sessions().into_iter().map(|session| convert(session, now)));
    }

    fn select(&mut self, session: Option<&str>) {
        if let Some(server) = self.shared.server()
            && server.select_source(session).is_err()
        {
            // The session ended between the snapshot and the selection; the next poll
            // re-arbitrates.
            let _ = server.select_source(None);
        }
    }
}

fn convert(session: SessionSnapshot, now: tokio::time::Instant) -> GameSession {
    let fresh = session.fresh_field().is_some();
    let field = session.welcome.field.as_ref().map(|grant| FieldShape {
        width: grant.width,
        height: grant.height,
    });
    GameSession {
        id: session.welcome.session_id.clone(),
        application_id: session.application_id,
        application_name: session.application_name,
        field,
        max_fps: session.welcome.field.as_ref().map_or(0, |grant| grant.max_fps),
        frame: session.field.map(|frame| GameFrame {
            sequence: frame.sequence,
            rgb: frame.rgb,
            fresh,
            fresh_for: if fresh {
                now.saturating_duration_since(frame.eligible_since).as_secs_f64()
            } else {
                0.0
            },
        }),
        fields_received: session.fields_received,
        events_granted: session.welcome.event_limits.is_some(),
        events: session
            .events
            .into_iter()
            .map(|event| GameEvent {
                remaining: event.expires_at.saturating_duration_since(now).as_secs_f64(),
                trigger: event.trigger,
            })
            .collect(),
    }
}

/// A hash of what the engine must react to promptly: sessions, freshness, status and events.
fn structure(sessions: &[SessionSnapshot]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for session in sessions {
        session.welcome.session_id.hash(&mut hasher);
        session.fresh_field().is_some().hash(&mut hasher);
        let state: u8 = match session.status.state {
            sglp_core::SourceState::Active => 0,
            sglp_core::SourceState::Standby => 1,
            sglp_core::SourceState::Stale => 2,
            sglp_core::SourceState::Disabled => 3,
        };
        state.hash(&mut hasher);
        for event in &session.events {
            event.trigger.id.hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// The controller loop: reconciles the desired listener, serves requests and watches changes.
async fn control(shared: &Arc<Shared>) {
    let mut running: Option<(Arc<Server>, Desired)> = None;
    let mut changes: Option<tokio::sync::watch::Receiver<u64>> = None;
    let mut last_structure = 0_u64;
    let mut woken = true;
    loop {
        if *lock(&shared.stop) {
            break;
        }
        if woken {
            reconcile(shared, &mut running, &mut changes).await;
        }
        let changed = async {
            match changes.as_mut() {
                Some(receiver) => receiver.changed().await.is_ok(),
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = shared.wake.notified() => woken = true,
            alive = changed => {
                woken = false;
                if !alive {
                    changes = None;
                }
                if let Some((server, _)) = &running {
                    let current = structure(&server.sessions());
                    if current != last_structure {
                        last_structure = current;
                        (shared.on_engine)();
                    }
                }
            }
        }
    }
    if let Some((server, _)) = running.take() {
        stop_server(shared, server).await;
    }
    shared.set_state(ServerState::Disabled);
}

/// Brings the listener to the desired state and serves queued user requests.
async fn reconcile(
    shared: &Arc<Shared>,
    running: &mut Option<(Arc<Server>, Desired)>,
    changes: &mut Option<tokio::sync::watch::Receiver<u64>>,
) {
    {
        let desired = lock(&shared.desired).clone();
        let rebind = match running.as_ref() {
            Some((_, previous)) => *previous != desired,
            None => desired.enabled,
        };
        if rebind {
            if let Some((server, _)) = running.take() {
                *changes = None;
                stop_server(shared, server).await;
                (shared.on_engine)();
            }
            if desired.enabled {
                match bind(shared, &desired).await {
                    Ok(server) => {
                        let server = Arc::new(server);
                        *changes = Some(server.changes());
                        *lock(&shared.server) = Some(Arc::clone(&server));
                        shared.set_state(ServerState::Listening(server.local_addr()));
                        tracing::info!(endpoint = %server.local_addr(), "SGLP listener enabled");
                        *running = Some((server, desired));
                    }
                    Err(error) => {
                        tracing::warn!(port = desired.port, %error, "SGLP listener failed");
                        shared.set_state(ServerState::Failed(describe(&error, desired.port)));
                    }
                }
            } else {
                shared.set_state(ServerState::Disabled);
            }
        }
    }
    serve_requests(shared, running.as_ref().map(|(server, _)| server.as_ref()));
    if let Some((server, _)) = running.as_ref() {
        revoke_blocked(shared, server);
    }
}

async fn bind(shared: &Arc<Shared>, desired: &Desired) -> io::Result<Server> {
    let token = {
        let _credential = lock(&shared.credential_io);
        load_or_create(&shared.token_path)?
    };
    let mut config = Config::new(SocketAddrV4::new(Ipv4Addr::LOCALHOST, desired.port), token);
    config.directional = desired.allow_lighting;
    config.events = desired.allow_events.then(EventLimits::default);
    let policy = Arc::clone(shared);
    config.authorize = Some(Arc::new(move |id: &str, name: &str| policy.authorize(id, name)));
    let events = Arc::clone(shared);
    config.admit_event = Some(Arc::new(
        move |_session: &str, _event: &sglp_core::EventTrigger| lock(&events.policy).allow_events,
    ));
    Server::bind(config).await
}

async fn stop_server(shared: &Arc<Shared>, server: Arc<Server>) {
    lock(&shared.server).take();
    let deadline = Instant::now() + SHUTDOWN_WAIT;
    let mut server = server;
    loop {
        match Arc::try_unwrap(server) {
            Ok(owned) => {
                if let Err(error) = owned.shutdown().await {
                    tracing::warn!(%error, "SGLP listener stopped with an error");
                }
                break;
            }
            Err(shared_server) if Instant::now() < deadline => {
                server = shared_server;
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            // The engine still holds a reference: dropping the last one stops the listener.
            Err(_) => break,
        }
    }
    tracing::info!("SGLP listener disabled");
}

fn serve_requests(shared: &Arc<Shared>, server: Option<&Server>) {
    let requests: Vec<Request> = lock(&shared.requests).drain(..).collect();
    if requests.is_empty() {
        return;
    }
    for request in requests {
        match request {
            Request::Revoke(id) => {
                tracing::info!("SGLP session revoked by the user");
                if let Some(server) = server {
                    server.revoke_session(&id);
                }
            }
            Request::Rotate => {
                let _credential = lock(&shared.credential_io);
                let result = create(&shared.token_path)
                    .and_then(|token| server.map_or(Ok(()), |server| server.replace_credential(Some(token))));
                *lock(&shared.rotation) = Some(result.map_err(|error| error.to_string()));
                (shared.on_status)();
            }
        }
    }
    (shared.on_engine)();
}

/// Revokes sessions of games the user has blocked since they connected.
fn revoke_blocked(shared: &Arc<Shared>, server: &Server) {
    let blocked: Vec<String> = {
        let policy = lock(&shared.policy);
        server
            .sessions()
            .into_iter()
            .filter(|session| policy.admission(&session.application_id) != Admission::Allowed)
            .map(|session| session.welcome.session_id)
            .collect()
    };
    for id in blocked {
        server.revoke_session(&id);
    }
}

fn describe(error: &io::Error, port: u16) -> String {
    match error.kind() {
        io::ErrorKind::AddrInUse => format!("Port {port} is in use (another ScreenGlow instance?)"),
        io::ErrorKind::PermissionDenied => "The credential file is not private or not readable".to_owned(),
        _ => format!("Could not listen on 127.0.0.1:{port}: {error}"),
    }
}

/// Reads the credential, creating it on first use.
fn load_or_create(path: &Path) -> io::Result<Token> {
    match sglp_discovery::read_token_file(path) {
        Ok(token) => Ok(token),
        Err(error) if error.kind() == io::ErrorKind::NotFound => create(path),
        Err(error) => Err(error),
    }
}

/// Generates a new 256-bit credential and stores it with user-only permissions.
fn create(path: &Path) -> io::Result<Token> {
    use std::io::Write;

    let token = sglp_server::generate_token()?;
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "credential path has no directory"))?;
    std::fs::create_dir_all(directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(token.expose_secret().as_bytes())?;
    temporary.write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_games_follow_the_users_policy() {
        let mut policy = Policy::default();
        assert_eq!(policy.admission("org.example.game"), Admission::Allowed);
        policy.ask_new = true;
        assert_eq!(policy.admission("org.example.game"), Admission::AwaitingApproval);
        policy.applications.insert("org.example.game".to_owned(), true);
        assert_eq!(policy.admission("org.example.game"), Admission::Allowed);
        policy.applications.insert("org.example.game".to_owned(), false);
        policy.ask_new = false;
        assert_eq!(policy.admission("org.example.game"), Admission::Blocked);
    }

    #[test]
    fn the_credential_file_is_private_and_reused() {
        let directory = std::env::temp_dir().join(format!("screenglow-sglp-test-{}", std::process::id()));
        let path = directory.join("sglp-token");
        let _ = std::fs::remove_dir_all(&directory);
        let first = load_or_create(&path).expect("created");
        let again = load_or_create(&path).expect("read back");
        assert_eq!(first.expose_secret(), again.expose_secret());
        assert_eq!(first.expose_secret().len(), 64);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("metadata").permissions().mode();
            assert_eq!(mode & 0o077, 0, "group and others have no access");
        }
        let rotated = create(&path).expect("rotated");
        assert_ne!(rotated.expose_secret(), first.expose_secret());
        assert!(!format!("{rotated:?}").contains(rotated.expose_secret()));
        let _ = std::fs::remove_dir_all(&directory);
    }
}
