//! Zero-Tauri runtime primitives for HiveDock's native WebUI server.
//!
//! Provides lightweight replacements for the small set of runtime traits and
//! handles that backend commands previously imported from `tauri`:
//! - `AppHandle` (shared typed state registry + SSE broadcast channel)
//! - `State<'_, T>` (borrowed reference to managed state)
//! - `Emitter` (broadcasts JSON events to connected WebUI SSE clients)
//! - `Manager` (accesses/registers managed state on `AppHandle`)
//! - `async_runtime` (Tokio spawn / spawn_blocking / block_on helpers)
//! - `ipc::Channel<T>` (streams command progress over the same SSE channel)

use serde::Serialize;
use serde_json::Value;
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::{Arc, RwLock};
use tokio::sync::{broadcast, watch};

const EVENT_CHANNEL_CAPACITY: usize = 256;

/// Event broadcast over `/api/events` (Server-Sent Events) to every connected browser tab.
#[derive(Clone, Debug, Serialize)]
pub struct ServerEvent {
    pub event: String,
    pub payload: Value,
}

struct AppStateInner {
    managed: RwLock<HashMap<TypeId, Box<dyn Any + Send + Sync>>>,
    events: broadcast::Sender<ServerEvent>,
    shutdown_tx: watch::Sender<Option<i32>>,
    shutdown_rx: watch::Receiver<Option<i32>>,
}

/// Shared application handle passed to background schedulers and commands.
#[derive(Clone)]
pub struct AppHandle {
    inner: Arc<AppStateInner>,
}

impl Default for AppHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl AppHandle {
    pub fn new() -> Self {
        let (events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let (shutdown_tx, shutdown_rx) = watch::channel(None);
        Self {
            inner: Arc::new(AppStateInner {
                managed: RwLock::new(HashMap::new()),
                events,
                shutdown_tx,
                shutdown_rx,
            }),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ServerEvent> {
        self.inner.events.subscribe()
    }

    pub fn shutdown_receiver(&self) -> watch::Receiver<Option<i32>> {
        self.inner.shutdown_rx.clone()
    }

    pub fn emit_raw(&self, event: &str, payload: Value) {
        // Ignore SendError when no browser client is currently connected.
        let _ = self.inner.events.send(ServerEvent {
            event: event.to_string(),
            payload,
        });
    }

    pub fn exit(&self, code: i32) {
        let _ = self.inner.shutdown_tx.send(Some(code));
    }
}

/// Borrowed view of a managed singleton state value.
///
/// Mirrors Tauri's `State<'_, T>` ergonomics (`Deref<Target = T>` + `.inner()`).
/// Stored inside `AppHandle`'s map as an immutable `Box<dyn Any + Send + Sync>`
/// and never removed while the server is running; callers that store `State`
/// values created via `web_dispatch` own an `Arc<T>` guard indirectly through
/// the `'a` lifetime bound on `AppHandle`.
pub struct State<'a, T: Send + Sync + 'static> {
    value: &'a T,
}

impl<'a, T: Send + Sync + 'static> State<'a, T> {
    pub fn from_ref(value: &'a T) -> Self {
        Self { value }
    }

    pub fn inner(&self) -> &'a T {
        self.value
    }
}

impl<T: Send + Sync + 'static> Deref for State<'_, T> {
    type Target = T;
    fn deref(&self) -> &Self::Target {
        self.value
    }
}

/// Emit real-time events to all connected WebUI SSE clients.
pub trait Emitter {
    fn emit<S: Serialize + Clone>(&self, event: &str, payload: S) -> Result<(), String>;
}

impl Emitter for AppHandle {
    fn emit<S: Serialize + Clone>(&self, event: &str, payload: S) -> Result<(), String> {
        let value = serde_json::to_value(payload).map_err(|e| e.to_string())?;
        self.emit_raw(event, value);
        Ok(())
    }
}

/// Access and register singleton state values on `AppHandle`.
pub trait Manager {
    fn manage<T: Send + Sync + 'static>(&self, state: T) -> bool;
    fn state<T: Send + Sync + 'static>(&self) -> State<'_, T>;
    fn try_state<T: Send + Sync + 'static>(&self) -> Option<State<'_, T>>;
}

impl Manager for AppHandle {
    fn manage<T: Send + Sync + 'static>(&self, state: T) -> bool {
        let Ok(mut map) = self.inner.managed.write() else {
            return false;
        };
        let type_id = TypeId::of::<T>();
        if map.contains_key(&type_id) {
            return false;
        }
        // Box once and keep forever (never replaced/removed) so references
        // handed out via `state::<T>()` remain valid for the lifetime of `self`.
        map.insert(type_id, Box::new(state));
        true
    }

    fn try_state<T: Send + Sync + 'static>(&self) -> Option<State<'_, T>> {
        let map = self.inner.managed.read().ok()?;
        let boxed = map.get(&TypeId::of::<T>())?;
        let ptr = boxed.downcast_ref::<T>()? as *const T;
        // SAFETY: entries are insert-only and pinned inside their heap `Box`,
        // living inside `Arc<AppStateInner>` for at least `'self`.
        Some(unsafe { State::from_ref(&*ptr) })
    }

    fn state<T: Send + Sync + 'static>(&self) -> State<'_, T> {
        self.try_state::<T>().unwrap_or_else(|| {
            panic!("state not managed for type {}", std::any::type_name::<T>())
        })
    }
}

/// Progress channel abstraction replacing `tauri::ipc::Channel<T>`.
///
/// The WebUI client generates a unique `channel_id`, listens for SSE
/// `ipc-channel` events matching that id, and passes `{ "__channel_id": id }`
/// as the command argument.
pub mod ipc {
    use super::*;

    pub const IPC_CHANNEL_EVENT: &str = "ipc-channel";

    #[derive(Clone)]
    pub struct Channel<T: Serialize + Send + 'static> {
        app: Option<AppHandle>,
        id: String,
        _marker: PhantomData<fn(T)>,
    }

    impl<T: Serialize + Send + 'static> Channel<T> {
        pub fn new(app: AppHandle, id: impl Into<String>) -> Self {
            Self {
                app: Some(app),
                id: id.into(),
                _marker: PhantomData,
            }
        }

        pub fn noop() -> Self {
            Self {
                app: None,
                id: String::new(),
                _marker: PhantomData,
            }
        }

        pub fn send(&self, value: T) -> Result<(), String> {
            let Some(app) = &self.app else {
                return Ok(());
            };
            let payload = serde_json::to_value(value).map_err(|e| e.to_string())?;
            app.emit_raw(
                IPC_CHANNEL_EVENT,
                serde_json::json!({
                    "channel_id": self.id,
                    "payload": payload,
                }),
            );
            Ok(())
        }
    }
}

/// Async task spawning utilities backed by Tokio.
pub mod async_runtime {
    use std::future::Future;
    use tokio::task::JoinHandle;

    pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        tokio::spawn(future)
    }

    pub fn spawn_blocking<F, R>(func: F) -> JoinHandle<R>
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        tokio::task::spawn_blocking(func)
    }

    /// Run a future to completion from a synchronous context (tests or blocking workers).
    pub fn block_on<F: Future>(future: F) -> F::Output {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            match handle.runtime_flavor() {
                tokio::runtime::RuntimeFlavor::MultiThread => {
                    tokio::task::block_in_place(|| handle.block_on(future))
                }
                _ => {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("create temporary tokio runtime");
                    rt.block_on(future)
                }
            }
        } else {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("create tokio runtime");
            rt.block_on(future)
        }
    }
}

/// Helper for command handlers taking `State<'_, T>`.
pub fn state_value<T: Send + Sync + Clone + 'static>(app: &AppHandle) -> Result<T, String> {
    app.try_state::<T>()
        .map(|s| s.inner().clone())
        .ok_or_else(|| format!("Server state unavailable: {}", std::any::type_name::<T>()))
}

/// Helper for extracting a JSON argument accepting either `snake_case` or `camelCase`.
pub fn get_arg<'a>(args: &'a Value, snake: &str, camel: &str) -> Option<&'a Value> {
    args.as_object()
        .and_then(|map| map.get(snake).or_else(|| map.get(camel)))
}

pub fn decode_required<T: serde::de::DeserializeOwned>(
    args: &Value,
    snake: &str,
    camel: &str,
) -> Result<T, String> {
    let val = get_arg(args, snake, camel)
        .ok_or_else(|| format!("Missing required argument '{camel}' (or '{snake}')"))?;
    serde_json::from_value(val.clone())
        .map_err(|e| format!("Invalid argument '{camel}': {e}"))
}

pub fn decode_optional<T: serde::de::DeserializeOwned>(
    args: &Value,
    snake: &str,
    camel: &str,
) -> Result<Option<T>, String> {
    match get_arg(args, snake, camel) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => serde_json::from_value(val.clone())
            .map(Some)
            .map_err(|e| format!("Invalid argument '{camel}': {e}")),
    }
}

pub fn decode_channel<T: Serialize + Send + 'static>(
    app: &AppHandle,
    args: &Value,
    snake: &str,
    camel: &str,
) -> ipc::Channel<T> {
    let id = get_arg(args, snake, camel)
        .and_then(|v| v.as_str().or_else(|| v.get("__channel_id").and_then(|c| c.as_str())));
    match id {
        Some(id) if !id.is_empty() => ipc::Channel::new(app.clone(), id),
        _ => ipc::Channel::noop(),
    }
}
